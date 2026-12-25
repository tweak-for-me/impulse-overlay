//! MinHook stops every thread of the game and asks where it is, and a thread answers itself. One that gets no processor beside a busy
//! game would hold the whole game for five seconds, so each goes before all others for its answer.

use std::{arch::global_asm, ffi::c_void, ptr::null_mut, sync::OnceLock};

use windows::{
    Wdk::System::Threading::{NtQueryInformationThread, NtSetInformationThread, ThreadBasicInformation, ThreadPriority},
    Win32::{
        Foundation::HANDLE,
        System::Threading::{GetThreadId, OpenThread, THREAD_QUERY_LIMITED_INFORMATION, THREAD_SET_INFORMATION},
    },
    core::{BOOL, Owned},
};

use super::library::function;
use crate::error::Result;

type GetContext = unsafe extern "system" fn(HANDLE, *mut c_void) -> BOOL;
static GET_CONTEXT: OnceLock<GetContext> = OnceLock::new();

/// The highest without a privilege.
const HIGHEST: i32 = 15;

// The import MinHook's code calls through: the linker finds ours before the system's.
macro_rules! import {
    ($name:literal, $address:literal) => {
        global_asm!(
            ".section .rdata,\"dr\"",
            concat!(".globl ", $name),
            ".p2align 3",
            concat!($name, ":"),
            concat!($address, " {}"),
            ".text",
            sym get_context,
        );
    };
}
#[cfg(target_arch = "x86_64")]
import!("__imp_GetThreadContext", ".quad");
#[cfg(target_arch = "x86")]
import!("__imp__GetThreadContext@8", ".long");

/// Before MinHook stops the threads: one of them may hold the lock a look-up needs.
pub fn prepare() -> Result<()> {
    let original = function("kernel32.dll", c"GetThreadContext")?;
    // SAFETY: the function has the type its name says.
    let _ = GET_CONTEXT.set(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, GetContext>(original) });
    Ok(())
}

unsafe extern "system" fn get_context(thread: HANDLE, context: *mut c_void) -> BOOL {
    let Some(original) = GET_CONTEXT.get() else { return false.into() };
    // SAFETY: MinHook's own arguments.
    let answer = || unsafe { original(thread, context) };
    // SAFETY: plain calls. MinHook's handle may not change a priority.
    match unsafe { OpenThread(THREAD_QUERY_LIMITED_INFORMATION | THREAD_SET_INFORMATION, false, GetThreadId(thread)) } {
        // SAFETY: ours to close.
        Ok(own) => first(*unsafe { Owned::new(own) }, answer),
        Err(_) => answer(),
    }
}

/// `work`, with `thread` before all others. Only its current priority changes, never the base one: Windows takes back what we miss.
pub fn first<T>(thread: HANDLE, work: impl FnOnce() -> T) -> T {
    // Audio may have a higher one, and it would not get that back.
    let before = priority(thread).filter(|&before| before < HIGHEST);
    if before.is_some() {
        set(thread, HIGHEST);
    }
    let done = work();
    if let Some(before) = before {
        set(thread, before);
    }
    done
}

/// Now, with what Windows added for a while.
fn priority(thread: HANDLE) -> Option<i32> {
    #[repr(C)]
    #[derive(Default)]
    struct Basic {
        status: i32,
        block: usize,
        client: [usize; 2],
        affinity: usize,
        priority: i32,
        base: i32,
    }
    let mut basic = Basic::default();
    let size = size_of::<Basic>() as u32;
    // SAFETY: a local output of the told size.
    let status = unsafe { NtQueryInformationThread(thread, ThreadBasicInformation, (&raw mut basic).cast(), size, null_mut()) };
    status.is_ok().then_some(basic.priority)
}

fn set(thread: HANDLE, priority: i32) {
    // SAFETY: a local input of the told size.
    let _ = unsafe { NtSetInformationThread(thread, ThreadPriority, (&raw const priority).cast(), size_of::<i32>() as u32) };
}

#[cfg(test)]
mod tests {
    use std::{
        os::windows::io::AsRawHandle,
        sync::atomic::{AtomicBool, Ordering::Relaxed},
        thread,
        time::{Duration, Instant},
    };

    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadAffinityMask, SetThreadPriority, THREAD_PRIORITY_IDLE, THREAD_PRIORITY_NORMAL,
    };

    use super::*;
    use crate::process::detour::{enable, put_before};

    type Next = unsafe extern "system" fn(u64) -> u64;

    #[inline(never)]
    unsafe extern "system" fn next(value: u64) -> u64 {
        std::hint::black_box(value) + 1
    }

    #[test]
    fn a_thread_without_a_processor_does_not_hold_the_game() {
        static ORIGINAL: OnceLock<Next> = OnceLock::new();
        static DONE: AtomicBool = AtomicBool::new(false);
        unsafe extern "system" fn after_next(value: u64) -> u64 {
            // SAFETY: the caller's own argument.
            unsafe { ORIGINAL.get().map_or(0, |original| original(value) + 1) }
        }
        // All on one core, where only the last has a turn. MinHook stops it after the others.
        let mut levels = [THREAD_PRIORITY_IDLE; 5];
        levels[4] = THREAD_PRIORITY_NORMAL;
        let busy = levels.map(|level| {
            thread::spawn(move || {
                // SAFETY: this thread's own settings.
                unsafe {
                    SetThreadAffinityMask(GetCurrentThread(), 1);
                    let _ = SetThreadPriority(GetCurrentThread(), level);
                }
                while !DONE.load(Relaxed) {
                    std::hint::spin_loop();
                }
            })
        });
        thread::sleep(Duration::from_millis(100));
        let idle = HANDLE(busy[0].as_raw_handle());
        let before = priority(idle);
        // SAFETY: functions of the type given.
        let hooked = unsafe { put_before(next as *mut _, after_next as Next, &ORIGINAL) };
        let started = Instant::now();
        let took = hooked.and_then(|()| enable()).map(|()| started.elapsed());
        let after = priority(idle);
        DONE.store(true, Relaxed);
        for thread in busy {
            assert!(thread.join().is_ok());
        }
        assert!(took.as_ref().is_ok_and(|took| took.as_secs() == 0), "{took:?}");
        assert!(before.is_some_and(|before| before < 4) && after == before, "{before:?}, {after:?}");
        // SAFETY: a function of this test.
        assert_eq!(unsafe { next(1) }, 3);
    }
}
