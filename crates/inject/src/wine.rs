//! Under Wine one of the game's own threads makes the thread we start there, inside a signal. If that comes in the middle of its `malloc`,
//! it waits for itself, and the game stands for good. So a thread is held for it that has no lock.

use std::{
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::HANDLE,
        System::{
            Diagnostics::{
                Debug::{
                    CONTEXT, CONTEXT_CONTROL_AMD64, CONTEXT_CONTROL_X86, CONTEXT_FLAGS, GetThreadContext, WOW64_CONTEXT,
                    WOW64_CONTEXT_FLAGS, Wow64GetThreadContext,
                },
                ToolHelp::{CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next},
            },
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Threading::{OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT, THREAD_SUSPEND_RESUME},
        },
    },
    core::{Owned, Result, s, w},
};

/// A game may be in its driver with all its threads.
const WITHIN: Duration = Duration::from_secs(1);
/// Calls that only wait.
const WAITS: [&str; 5] =
    ["NtWaitForSingleObject", "NtWaitForMultipleObjects", "NtWaitForAlertByThreadId", "NtDelayExecution", "NtRemoveIoCompletion"];
/// `CONTEXT_EXCEPTION_REQUEST`: whether the thread is in a system call. Wine before 10 does not say.
const ASK: u32 = 0x4000_0000;
const SAID: u32 = 0x8000_0000;
const IN_CALL: u32 = 0x1000_0000;

/// A thread that goes on once this is gone.
pub struct Held(Owned<HANDLE>);

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: the thread we stopped.
        unsafe { ResumeThread(*self.0) };
    }
}

/// `None` on Windows, and where no such thread came in time.
pub fn hold(pid: u32, x64: bool) -> Option<Held> {
    // SAFETY: plain calls.
    unsafe { GetProcAddress(GetModuleHandleW(w!("ntdll.dll")).ok()?, s!("wine_get_version")) }?;
    let waits = super::places(pid, x64, "ntdll.dll", WAITS).unwrap_or_default();
    let started = Instant::now();
    while started.elapsed() < WITHIN {
        let held = threads(pid).ok()?.into_iter().find_map(|thread| Held::of(thread).filter(|held| held.is_free(x64, &waits)));
        if held.is_some() {
            return held;
        }
        thread::sleep(Duration::from_millis(1));
    }
    None
}

impl Held {
    fn of(thread: u32) -> Option<Self> {
        // SAFETY: plain calls; a thread that ended fails them.
        unsafe {
            let thread = Owned::new(OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT, false, thread).ok()?);
            (SuspendThread(*thread) != u32::MAX).then(|| Self(thread))
        }
    }

    /// It runs the game's own code, or waits.
    fn is_free(&self, x64: bool, waits: &[Option<usize>]) -> bool {
        #[repr(align(16))]
        #[derive(Default)]
        struct Aligned(CONTEXT);
        let mut context = Aligned::default();
        let mut x86 = WOW64_CONTEXT::default();
        // SAFETY: a thread we stopped, and local outputs.
        let (flags, at, stub) = unsafe {
            if x64 {
                context.0.ContextFlags = CONTEXT_CONTROL_AMD64 | CONTEXT_FLAGS(ASK);
                let read = GetThreadContext(*self.0, &mut context.0);
                #[cfg(target_arch = "x86_64")]
                let at = context.0.Rip as usize;
                // Only the demo's game is ever built so, and it loads nothing.
                #[cfg(target_arch = "x86")]
                let at = context.0.Eip as usize;
                (read.map(|()| context.0.ContextFlags.0), at, 32)
            } else {
                x86.ContextFlags = WOW64_CONTEXT_FLAGS(CONTEXT_CONTROL_X86.0 | ASK);
                let read = Wow64GetThreadContext(*self.0, &mut x86);
                (read.map(|()| x86.ContextFlags.0), x86.Eip as usize, 16)
            }
        };
        let waits = || waits.iter().flatten().any(|&wait| (wait..wait + stub).contains(&at));
        flags.is_ok_and(|flags| flags & (SAID | IN_CALL) == SAID || waits())
    }
}

fn threads(pid: u32) -> Result<Vec<u32>> {
    let mut found = Vec::new();
    let mut entry = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
    // SAFETY: a plain Toolhelp walk.
    unsafe {
        let snapshot = Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)?);
        let mut more = Thread32First(*snapshot, &mut entry);
        while more.is_ok() {
            if entry.th32OwnerProcessID == pid {
                found.push(entry.th32ThreadID);
            }
            more = Thread32Next(*snapshot, &mut entry);
        }
    }
    Ok(found)
}
