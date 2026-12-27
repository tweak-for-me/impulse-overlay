//! Our functions before those of the game's DLLs, by MinHook.

#[cfg_attr(target_arch = "x86", path = "detour/x86.rs")]
#[cfg_attr(target_arch = "x86_64", path = "detour/x64.rs")]
mod code;
mod others;

use std::{
    ffi::{CStr, c_void},
    mem::transmute_copy,
    sync::OnceLock,
};

use minhook::MinHook;
use windows::Win32::System::{
    Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree, VirtualProtect},
    Threading::GetCurrentThread,
};

use self::code::{STUB, stub, undo};
use super::{
    library::{function, on_disk},
    memory, threads,
};
use crate::error::{Error, Result};

/// What others replace at a function's beginning with a jump of theirs.
const PATCH: usize = 5;
type Code = [u8; PATCH];

/// `own` gets the calls of `name` after `enable`. `F` is the type the name says.
pub fn detour<F: Copy>(dll: &str, name: &CStr, own: F, original: &OnceLock<F>) -> Result<()> {
    // SAFETY: a function of the DLL; `own` has its signature.
    unsafe { put_before(function(dll, name)? as *mut c_void, own, original) }
}

pub fn enable() -> Result<()> {
    threads::prepare()?;
    // SAFETY: no arguments.
    let own = unsafe { GetCurrentThread() };
    // SAFETY: only hooks with a published original are queued.
    threads::first(own, || unsafe { MinHook::apply_queued() }).map_err(hook_error)
}

/// # Safety
/// `target` is a function of type `F`.
pub unsafe fn put_before<F: Copy>(target: *mut c_void, own: F, original: &OnceLock<F>) -> Result<()> {
    const { assert!(size_of::<F>() == size_of::<*mut c_void>()) };
    // A try before failed halfway.
    if original.get().is_none() {
        // SAFETY: `F` is a function pointer, as is what comes back.
        unsafe {
            let before = MinHook::create_hook(target, transmute_copy(&own)).map_err(hook_error)?;
            let _ = original.set(transmute_copy(&before));
            MinHook::queue_enable_hook(target).map_err(hook_error)?;
        }
    }
    Ok(())
}

/// Like `put_before`, but behind the bytes others replace, where the function allows it: a capture's hook there has its picture by
/// the time ours draws, whoever came first.
///
/// # Safety
/// As for `put_before`.
pub unsafe fn put_behind<F: Copy>(target: *mut c_void, own: F, original: &OnceLock<F>) -> Result<()> {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    if original.get().is_none()
        && let Some((code, undo)) = beginning(target as usize)
        // SAFETY: the caller's promise and whole instructions on both sides of the place.
        && unsafe { behind(target, code, undo, own, original) }.is_ok()
    {
        return Ok(());
    }
    // SAFETY: the caller's promise.
    unsafe { put_before(target, own, original) }
}

/// # Safety
/// `target` begins with `code`, `undo` takes that back.
unsafe fn behind<F: Copy>(target: *mut c_void, code: Code, undo: Code, own: F, original: &OnceLock<F>) -> Result<()> {
    // SAFETY: a fresh page that stays as the hook does. MinHook takes only what can run already.
    unsafe {
        let page = VirtualAlloc(None, 2 * STUB, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE).cast::<[u8; STUB]>();
        if page.is_null() {
            return Err(Error::from_thread());
        }
        // In: as at the first byte.
        page.write(stub(undo, transmute_copy(&own)));
        let place = target.byte_add(PATCH);
        let rest = MinHook::create_hook(place, page.cast()).map_err(|status| {
            let _ = VirtualFree(page.cast(), 0, MEM_RELEASE);
            hook_error(status)
        })?;
        // Out: what was undone, again.
        page.add(1).write(stub(code, rest as usize));
        let _ = VirtualProtect(page.cast(), 2 * STUB, PAGE_EXECUTE_READ, &mut Default::default());
        let _ = original.set(transmute_copy(&page.add(1)));
        MinHook::queue_enable_hook(place).map_err(hook_error)
    }
}

/// The first instructions of a function and what undoes them, where a hook fits behind them. By the module's file: another's jump
/// may stand there already, but a longer one than usual must not be cut in half, and it has to come back to where ours will be.
fn beginning(target: usize) -> Option<(Code, Code)> {
    let (mut now, mut file) = ([0; 3 * PATCH], [0; 3 * PATCH]);
    memory::bytes(target, &mut now)?;
    on_disk(target, &mut file)?;
    let code = [file[0], file[1], file[2], file[3], file[4]];
    let undo = undo(code)?;
    let whole = now[PATCH..] == file[PATCH..];
    let free = || now[..PATCH] == code || (now[0] == 0xe9 && others::go_on_at(target + PATCH));
    (whole && free()).then_some((code, undo))
}

fn hook_error(status: minhook::MH_STATUS) -> Error {
    Error::new(format!("{status:?}"))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use windows::{Win32::Graphics::Dxgi::DXGI_PRESENT_TEST, core::Interface};

    use super::*;

    type Sum = unsafe extern "system" fn(usize, usize, usize) -> usize;
    // In `code`.
    unsafe extern "system" {
        fn impulse_test_saves(a: usize, b: usize, c: usize) -> usize;
        fn impulse_test_pushes(a: usize, b: usize, c: usize) -> usize;
    }

    static CALLS: Mutex<Vec<&str>> = Mutex::new(Vec::new());

    fn called(who: &'static str) {
        CALLS.lock().unwrap().push(who);
    }

    fn calls() -> Vec<&'static str> {
        std::mem::take(&mut CALLS.lock().unwrap())
    }

    macro_rules! hook {
        ($name:ident, $original:ident, $who:literal) => {
            static $original: OnceLock<Sum> = OnceLock::new();
            unsafe extern "system" fn $name(a: usize, b: usize, c: usize) -> usize {
                called($who);
                // SAFETY: the caller's own arguments.
                unsafe { $original.get().unwrap()(a, b, c) }
            }
        };
    }
    hook!(ours_saves, OURS_SAVES, "ours");
    hook!(capture_saves, CAPTURE_SAVES, "capture");
    hook!(ours_pushes, OURS_PUSHES, "ours");
    hook!(capture_pushes, CAPTURE_PUSHES, "capture");

    fn is_behind(target: *mut c_void) -> bool {
        memory::read_u32(target as usize + PATCH).is_some_and(|code| code as u8 == 0xe9)
    }

    #[test]
    fn a_capture_at_the_first_byte_goes_before_us_whoever_came_first() -> Result<()> {
        let (saves, pushes) = (impulse_test_saves as *mut c_void, impulse_test_pushes as *mut c_void);
        // SAFETY: functions of the type given.
        unsafe {
            put_behind(saves, ours_saves as Sum, &OURS_SAVES)?;
            put_before(pushes, capture_pushes as Sum, &CAPTURE_PUSHES)?;
            enable()?;
            assert_eq!((impulse_test_saves(1, 10, 100), calls()), (121, vec!["ours"]));
            assert_eq!((impulse_test_pushes(1, 10, 100), calls()), (121, vec!["capture"]));
            assert!(is_behind(saves));
            put_before(saves, capture_saves as Sum, &CAPTURE_SAVES)?;
            put_behind(pushes, ours_pushes as Sum, &OURS_PUSHES)?;
            enable()?;
            assert!(is_behind(saves) && is_behind(pushes));
            for sum in [impulse_test_saves, impulse_test_pushes] {
                assert_eq!((sum(2, 20, 200), calls()), (242, vec!["capture", "ours"]));
            }
        }
        Ok(())
    }

    #[test]
    fn a_real_present_is_hooked_behind_its_beginning() -> Result<()> {
        type Present = unsafe extern "system" fn(*mut c_void, u32, u32) -> windows::core::HRESULT;
        static ORIGINAL: OnceLock<Present> = OnceLock::new();
        static SEEN: Mutex<Option<usize>> = Mutex::new(None);
        unsafe extern "system" fn present(chain: *mut c_void, interval: u32, flags: u32) -> windows::core::HRESULT {
            *SEEN.lock().unwrap() = Some(chain as usize);
            // SAFETY: the caller's own arguments.
            unsafe { ORIGINAL.get().unwrap()(chain, interval, flags) }
        }
        let chain = crate::process::probe::d3d11_chain()?;
        let target = chain.vtable().base__.Present as *mut c_void;
        // SAFETY: Present's signature; the chain is ours.
        unsafe {
            put_behind(target, present as Present, &ORIGINAL)?;
            enable()?;
            chain.Present(0, DXGI_PRESENT_TEST).ok()?;
        }
        assert!(is_behind(target), "an unknown dxgi.dll: hooked at its first byte");
        assert_eq!(*SEEN.lock().unwrap(), Some(chain.as_raw() as usize));
        Ok(())
    }
}
