//! The two functions of dxgi.dll every D3D10, 11 and 12 frame goes through. Hooked in its code, so a proxy swap chain (Streamline,
//! FSR) between the game and DXGI does not matter.

mod space;

use std::{
    cell::Cell,
    ffi::c_void,
    sync::{Mutex, OnceLock, PoisonError},
};

use windows::{
    Win32::{
        Foundation::E_FAIL,
        Graphics::Dxgi::{DXGI_PRESENT_TEST, IDXGISwapChain},
    },
    core::{HRESULT, Interface},
};

use crate::{
    draw::Target,
    error::Result,
    overlay,
    process::{
        detour::{enable, put_behind},
        library::lies_in,
        probe::{DXGI, d3d11_chain, d3d12_chain},
    },
};

type Present = unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT;
type Present1 = unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void) -> HRESULT;

static PRESENT: OnceLock<Present> = OnceLock::new();
static PRESENT1: OnceLock<Present1> = OnceLock::new();

thread_local! {
    static IN_PRESENT: Cell<bool> = const { Cell::new(false) };
}

/// Once per game, whatever the number of hosts.
pub fn install(d3d11: bool) -> Result<()> {
    static DONE: Mutex<bool> = Mutex::new(false);
    let mut done = DONE.lock().unwrap_or_else(PoisonError::into_inner);
    if !*done {
        let chain = if d3d11 { d3d11_chain()? } else { d3d12_chain()?.0 };
        let table = chain.vtable();
        let (target, target1) = (table.base__.Present as *mut c_void, table.Present1 as *mut c_void);
        for target in [target, target1] {
            lies_in(DXGI, target as usize)?;
        }
        // SAFETY: functions of dxgi.dll with these signatures.
        unsafe {
            put_behind(target, present as Present, &PRESENT)?;
            put_behind(target1, present1 as Present1, &PRESENT1)?;
        }
        space::install(&chain);
        enable()?;
        *done = true;
    }
    Ok(())
}

unsafe extern "system" fn present(chain: *mut c_void, interval: u32, flags: u32) -> HRESULT {
    around(chain, flags, || match PRESENT.get() {
        // SAFETY: the game's own arguments.
        Some(original) => unsafe { original(chain, interval, flags) },
        None => E_FAIL,
    })
}

unsafe extern "system" fn present1(chain: *mut c_void, interval: u32, flags: u32, parameters: *const c_void) -> HRESULT {
    around(chain, flags, || match PRESENT1.get() {
        // SAFETY: the game's own arguments.
        Some(original) => unsafe { original(chain, interval, flags, parameters) },
        None => E_FAIL,
    })
}

/// One picture per frame, even where one Present calls the other.
fn around(chain: *mut c_void, flags: u32, original: impl FnOnce() -> HRESULT) -> HRESULT {
    if IN_PRESENT.replace(true) {
        return original();
    }
    #[cfg(feature = "depth")]
    if flags & DXGI_PRESENT_TEST.0 == 0 {
        crate::draw::depth::presenting(chain as usize);
    }
    if flags & DXGI_PRESENT_TEST.0 == 0
        && overlay::connected()
        // SAFETY: the game's own swap chain, alive for its Present.
        && let Some((chain, desc)) = unsafe { IDXGISwapChain::from_raw_borrowed(&chain).and_then(|chain| Some((chain, chain.GetDesc().ok()?))) }
    {
        overlay::draw(&Target::Dxgi(chain, desc, space::of(chain, desc.BufferDesc.Format)));
    }
    let result = original();
    #[cfg(feature = "depth")]
    if flags & DXGI_PRESENT_TEST.0 == 0 {
        crate::draw::depth::presented(result.0 == 0);
    }
    // The game makes a new device right after.
    if result.is_err() && overlay::connected() {
        overlay::leave(|renderer| renderer.lost());
    }
    IN_PRESENT.set(false);
    result
}
