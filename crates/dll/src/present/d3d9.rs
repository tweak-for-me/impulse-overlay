//! Direct3D 9: the functions of d3d9.dll that show a frame, and those by which a game takes its device apart. Hooked in its code,
//! the same for every device.

mod devices;

use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Mutex, OnceLock, PoisonError},
};

use windows::{
    Win32::{
        Foundation::{E_FAIL, HWND},
        Graphics::Direct3D9::*,
    },
    core::{HRESULT, Interface},
};

use crate::{
    draw::{
        Frame, Source, Target,
        d3d9::{Cache, Image},
    },
    error::Result,
    overlay,
    process::{
        detour::{enable, put_before, put_behind},
        library::lies_in,
        probe::{D3D9, d3d9_device},
    },
};

type Present = unsafe extern "system" fn(*mut c_void, *const c_void, *const c_void, HWND, *const c_void) -> HRESULT;
/// The device's of 9Ex and a swap chain's.
type PresentEx = unsafe extern "system" fn(*mut c_void, *const c_void, *const c_void, HWND, *const c_void, u32) -> HRESULT;
type Reset = unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT;
type ResetEx = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> HRESULT;
type Release = unsafe extern "system" fn(*mut c_void) -> u32;

static PRESENT: OnceLock<Present> = OnceLock::new();
static PRESENT_EX: OnceLock<PresentEx> = OnceLock::new();
static PRESENT_CHAIN: OnceLock<PresentEx> = OnceLock::new();
static RESET: OnceLock<Reset> = OnceLock::new();
static RESET_EX: OnceLock<ResetEx> = OnceLock::new();
static RELEASE: OnceLock<Release> = OnceLock::new();

thread_local! {
    static IN_PRESENT: Cell<bool> = const { Cell::new(false) };
}

/// Once per game, when d3d9.dll is loaded.
pub fn install() -> Result<()> {
    static DONE: Mutex<bool> = Mutex::new(false);
    let mut done = DONE.lock().unwrap_or_else(PoisonError::into_inner);
    if !*done {
        let (device, chain) = d3d9_device()?;
        let (ex, base) = (device.vtable(), &device.vtable().base__);
        let (present_at, present_ex_at) = (base.Present as *mut c_void, ex.PresentEx as *mut c_void);
        let (reset_at, reset_ex_at) = (base.Reset as *mut c_void, ex.ResetEx as *mut c_void);
        let release_at = base.base__.Release as *mut c_void;
        let chain_at = chain.as_ref().map(|chain| chain.vtable().Present as *mut c_void);
        for target in [present_at, present_ex_at, reset_at, reset_ex_at, release_at].into_iter().chain(chain_at) {
            lies_in(D3D9, target as usize)?;
        }
        // SAFETY: functions of d3d9.dll with these signatures.
        unsafe {
            put_before(release_at, release as Release, &RELEASE)?;
            put_before(reset_at, reset as Reset, &RESET)?;
            put_before(reset_ex_at, reset_ex as ResetEx, &RESET_EX)?;
            put_behind(present_at, present as Present, &PRESENT)?;
            put_behind(present_ex_at, present_ex as PresentEx, &PRESENT_EX)?;
            if let Some(chain_at) = chain_at {
                put_behind(chain_at, present_chain as PresentEx, &PRESENT_CHAIN)?;
            }
        }
        enable()?;
        *done = true;
    }
    Ok(())
}

unsafe extern "system" fn present(
    device: *mut c_void,
    from: *const c_void,
    to: *const c_void,
    window: HWND,
    dirty: *const c_void,
) -> HRESULT {
    // SAFETY: the game's own device, alive for its Present.
    around(
        window,
        0,
        || (unsafe { device_at(&device) }, None),
        || match PRESENT.get() {
            // SAFETY: the game's own arguments.
            Some(original) => unsafe { original(device, from, to, window, dirty) },
            None => E_FAIL,
        },
    )
}

unsafe extern "system" fn present_ex(
    device: *mut c_void,
    from: *const c_void,
    to: *const c_void,
    window: HWND,
    dirty: *const c_void,
    flags: u32,
) -> HRESULT {
    // SAFETY: the game's own device, alive for its Present.
    around(
        window,
        flags,
        || (unsafe { device_at(&device) }, None),
        || match PRESENT_EX.get() {
            // SAFETY: the game's own arguments.
            Some(original) => unsafe { original(device, from, to, window, dirty, flags) },
            None => E_FAIL,
        },
    )
}

unsafe extern "system" fn present_chain(
    chain: *mut c_void,
    from: *const c_void,
    to: *const c_void,
    window: HWND,
    dirty: *const c_void,
    flags: u32,
) -> HRESULT {
    let shown = || {
        // SAFETY: the game's own swap chain, alive for its Present.
        let chain = unsafe { IDirect3DSwapChain9::from_raw_borrowed(&chain) };
        // SAFETY: the same.
        (chain.and_then(|chain| unsafe { chain.GetDevice() }.ok()), chain)
    };
    around(window, flags, shown, || match PRESENT_CHAIN.get() {
        // SAFETY: the game's own arguments.
        Some(original) => unsafe { original(chain, from, to, window, dirty, flags) },
        None => E_FAIL,
    })
}

unsafe extern "system" fn reset(device: *mut c_void, parameters: *mut c_void) -> HRESULT {
    devices::leave(device as usize, true);
    match RESET.get() {
        // SAFETY: the game's own arguments.
        Some(original) => unsafe { original(device, parameters) },
        None => E_FAIL,
    }
}

unsafe extern "system" fn reset_ex(device: *mut c_void, parameters: *mut c_void, mode: *mut c_void) -> HRESULT {
    devices::leave(device as usize, true);
    match RESET_EX.get() {
        // SAFETY: the game's own arguments.
        Some(original) => unsafe { original(device, parameters, mode) },
        None => E_FAIL,
    }
}

/// Every call of a game to a texture or a buffer comes here too: it has to cost nothing.
unsafe extern "system" fn release(device: *mut c_void) -> u32 {
    match RELEASE.get() {
        // SAFETY: the game's own argument.
        Some(original) => devices::released(device as usize, || unsafe { original(device) }),
        None => 0,
    }
}

/// With a reference of its own.
///
/// # Safety
/// Null or a live device.
unsafe fn device_at(device: &*mut c_void) -> Option<IDirect3DDevice9> {
    // SAFETY: the caller's promise.
    unsafe { IDirect3DDevice9::from_raw_borrowed(device) }.cloned()
}

/// One picture per frame, even where one Present calls the other. `shown`: the device with one reference, and the chain unless it is
/// the device's own.
fn around<'a>(
    window: HWND,
    flags: u32,
    shown: impl FnOnce() -> (Option<IDirect3DDevice9>, Option<&'a IDirect3DSwapChain9>),
    original: impl FnOnce() -> HRESULT,
) -> HRESULT {
    if IN_PRESENT.replace(true) {
        return original();
    }
    // Without a flip the same frame comes again.
    if flags & D3DPRESENT_DONOTFLIP as u32 == 0 && (overlay::connected() || devices::any()) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if let (Some(device), chain) = shown() {
                before(&device, chain, window);
            }
        }));
    }
    let result = original();
    IN_PRESENT.set(false);
    result
}

fn before(device: &IDirect3DDevice9, chain: Option<&IDirect3DSwapChain9>, window: HWND) {
    if !overlay::connected() {
        return devices::leave(device.as_raw() as usize, false);
    }
    devices::draw(device, |cache| {
        let image = match chain {
            Some(chain) => image(device, chain, window, cache),
            // SAFETY: a live device.
            None => unsafe { device.GetSwapChain(0) }.ok().and_then(|chain| image(device, &chain, window, cache)),
        };
        if let Some(image) = image {
            overlay::draw(&Target::D3D9(&image));
        }
    });
}

/// `None` when the device is lost or nothing shows. `window`: the Present's own, or null.
fn image<'a>(device: &IDirect3DDevice9, chain: &IDirect3DSwapChain9, window: HWND, cache: &'a RefCell<Cache>) -> Option<Image<'a>> {
    // SAFETY: a live swap chain of the game's, every out pointer is ours.
    unsafe {
        let window = if window.0.is_null() {
            let mut params = D3DPRESENT_PARAMETERS::default();
            chain.GetPresentParameters(&mut params).ok()?;
            params.hDeviceWindow
        } else {
            window
        };
        if let Ok(ex) = device.cast::<IDirect3DDevice9Ex>() {
            if (ex.vtable().CheckDeviceState)(ex.as_raw(), window).0 != 0 {
                return None;
            }
        } else {
            device.TestCooperativeLevel().ok()?;
        }
        let mut desc = D3DSURFACE_DESC::default();
        let buffer = chain.GetBackBuffer(0, D3DBACKBUFFER_TYPE_MONO).ok()?;
        buffer.GetDesc(&mut desc).ok()?;
        let (width, height) = (desc.Width, desc.Height);
        let source = Source::D3D9(chain.as_raw() as usize);
        let frame = Frame { source, window, width, height, format: desc.Format.0, own: true };
        (width > 0 && height > 0).then_some(Image { frame, buffer, device: device.clone(), cache })
    }
}
