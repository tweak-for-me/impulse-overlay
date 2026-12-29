//! Direct3D under Wine: its frames are drawn over in Vulkan, where they come later. Here the game asks for them, and their depth is found.

mod settle;

use std::{
    cell::Cell,
    ffi::c_void,
    sync::{Mutex, OnceLock, PoisonError},
};

use windows::{
    Win32::{
        Foundation::{E_FAIL, HWND, S_OK},
        Graphics::{
            Direct3D9::{D3DPRESENT_DONOTFLIP, D3DPRESENT_PARAMETERS, IDirect3DSwapChain9},
            Dxgi::{DXGI_PRESENT_TEST, IDXGISwapChain1},
        },
    },
    core::{HRESULT, Interface},
};

use crate::{
    error::{Error, Result},
    overlay,
    process::{
        detour::{enable, put_before},
        library::{lies_in, loaded},
        probe::{D3D9, DXGI, d3d9_device, d3d11_chain, d3d12_chain},
    },
    world::asked,
};

type Present = unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT;
type Present1 = unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void) -> HRESULT;
type Present9 = unsafe extern "system" fn(*mut c_void, *const c_void, *const c_void, HWND, *const c_void, u32) -> HRESULT;

static PRESENT: OnceLock<Present> = OnceLock::new();
static PRESENT1: OnceLock<Present1> = OnceLock::new();
/// A device's own Presents call its swap chain's.
static PRESENT9: OnceLock<Present9> = OnceLock::new();

thread_local! {
    static IN_PRESENT: Cell<bool> = const { Cell::new(false) };
}

/// Each library once: one that gives no device now is not asked again and again beside the game.
pub fn install() -> Result<()> {
    static DONE: Mutex<[bool; 2]> = Mutex::new([false; 2]);
    let mut done = DONE.lock().unwrap_or_else(PoisonError::into_inner);
    let d3d11 = loaded("d3d11.dll").is_some();
    if (d3d11 || loaded("d3d12.dll").is_some()) && !std::mem::replace(&mut done[0], true) {
        dxgi(d3d11)?;
    }
    if loaded(D3D9).is_some() && !std::mem::replace(&mut done[1], true) {
        d3d9()?;
    }
    Ok(())
}

fn dxgi(d3d11: bool) -> Result<()> {
    let chain = if d3d11 { d3d11_chain()? } else { d3d12_chain()?.0 };
    let table = chain.vtable();
    let (target, target1) = (table.base__.Present as *mut c_void, table.Present1 as *mut c_void);
    for target in [target, target1] {
        lies_in(DXGI, target as usize)?;
    }
    // SAFETY: functions of dxgi.dll with these signatures.
    unsafe {
        put_before(target, present as Present, &PRESENT)?;
        put_before(target1, present1 as Present1, &PRESENT1)?;
    }
    enable()
}

fn d3d9() -> Result<()> {
    let target = d3d9_device()?.1.ok_or_else(Error::empty)?.vtable().Present as *mut c_void;
    lies_in(D3D9, target as usize)?;
    // SAFETY: a function of d3d9.dll with this signature.
    unsafe { put_before(target, present9 as Present9, &PRESENT9)? };
    enable()
}

unsafe extern "system" fn present(chain: *mut c_void, interval: u32, flags: u32) -> HRESULT {
    around_dxgi(chain, flags, || match PRESENT.get() {
        // SAFETY: the game's own arguments.
        Some(original) => unsafe { original(chain, interval, flags) },
        None => E_FAIL,
    })
}

unsafe extern "system" fn present1(chain: *mut c_void, interval: u32, flags: u32, parameters: *const c_void) -> HRESULT {
    around_dxgi(chain, flags, || match PRESENT1.get() {
        // SAFETY: the game's own arguments.
        Some(original) => unsafe { original(chain, interval, flags, parameters) },
        None => E_FAIL,
    })
}

fn around_dxgi(chain: *mut c_void, flags: u32, original: impl FnOnce() -> HRESULT) -> HRESULT {
    // SAFETY: the game's own swap chain, alive for its Present.
    let window = |chain: &IDXGISwapChain1| unsafe { chain.GetHwnd() }.ok();
    around(chain, flags & DXGI_PRESENT_TEST.0 == 0, window, settle::dxgi, look, original)
}

#[cfg(feature = "depth")]
fn look(chain: &IDXGISwapChain1) {
    // SAFETY: the game's own swap chain, alive for its Present.
    if let Ok(desc) = unsafe { chain.GetDesc() } {
        overlay::look(&crate::draw::Target::Dxgi(chain, desc, Default::default()));
    }
}

#[cfg(not(feature = "depth"))]
fn look(_: &IDXGISwapChain1) {}

unsafe extern "system" fn present9(
    chain: *mut c_void,
    from: *const c_void,
    to: *const c_void,
    window: HWND,
    dirty: *const c_void,
    flags: u32,
) -> HRESULT {
    let shown = |chain: &IDirect3DSwapChain9| {
        let mut parameters = D3DPRESENT_PARAMETERS { hDeviceWindow: window, ..Default::default() };
        if window.is_invalid() {
            // SAFETY: the game's own swap chain, alive for its Present.
            unsafe { chain.GetPresentParameters(&mut parameters) }.ok()?;
        }
        Some(parameters.hDeviceWindow)
    };
    // Its depth is nobody's to read.
    let look = |_: &_| ();
    around(chain, flags & D3DPRESENT_DONOTFLIP as u32 == 0, shown, settle::d3d9, look, || match PRESENT9.get() {
        // SAFETY: the game's own arguments.
        Some(original) => unsafe { original(chain, from, to, window, dirty, flags) },
        None => E_FAIL,
    })
}

/// `shows`: a new frame. `window`: where. `settle`: until those before are shown. `look`: at its depth.
fn around<T: Interface>(
    chain: *mut c_void,
    shows: bool,
    window: impl FnOnce(&T) -> Option<HWND>,
    settle: impl FnOnce(&T) -> Result<()>,
    look: impl FnOnce(&T),
    original: impl FnOnce() -> HRESULT,
) -> HRESULT {
    if IN_PRESENT.replace(true) {
        return original();
    }
    #[cfg(feature = "depth")]
    if shows {
        crate::draw::depth::presenting(chain as usize);
    }
    // SAFETY: the game's own swap chain, alive for its Present.
    let own = unsafe { T::from_raw_borrowed(&chain) };
    let ours = own.filter(|own| shows && overlay::connected() && overlay::over(window(own).unwrap_or_default()));
    if let Some(own) = ours {
        // If it fails the count is a guess.
        asked::ask(|| _ = settle(own));
        look(own);
    }
    let result = original();
    if ours.is_some() && result != S_OK {
        asked::refused();
    }
    #[cfg(feature = "depth")]
    if shows {
        crate::draw::depth::presented(result == S_OK);
    }
    IN_PRESENT.set(false);
    result
}
