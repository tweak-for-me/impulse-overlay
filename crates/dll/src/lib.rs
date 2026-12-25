//! The DLL a game loads: it draws the host's picture into the game's own frame.

mod draw;
mod error;
mod input;
mod link;
mod overlay;
mod present;
mod process;
#[cfg(feature = "world")]
mod world;

use std::{
    ffi::c_void,
    sync::{Arc, Weak, mpsc::sync_channel},
};

use windows::{
    Win32::{
        Foundation::{HMODULE, HWND},
        System::SystemServices::DLL_PROCESS_ATTACH,
    },
    core::BOOL,
};

use crate::{
    draw::hdr,
    link::{Attach, Link},
    process::library,
};

#[unsafe(no_mangle)]
extern "system" fn DllMain(module: HMODULE, reason: u32, _: *mut c_void) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        let module = module.0 as usize;
        return std::thread::Builder::new().spawn(move || serve(module)).is_ok().into();
    }
    true.into()
}

/// Hosts come and go, the DLL stays: another overlay may have hooked over us, so taking our hooks out is never safe.
fn serve(module: usize) {
    library::pin(module);
    let Ok(attach) = Attach::new(&library::file_name(HMODULE(module as *mut c_void))) else { return };
    // A stuck graphics driver must not block the input watchdog or keep a host mapping alive.
    let (send, work) = sync_channel::<(Weak<Link>, isize)>(1);
    let worker = std::thread::Builder::new().spawn(move || {
        for (link, window) in work {
            if link.strong_count() != 0 {
                present::install(|why| {
                    if let Some(link) = link.upgrade() {
                        link.block().header.note.write(&why);
                    }
                });
                hdr::refresh(HWND(window as *mut _));
            }
        }
    });
    if worker.is_err() {
        return;
    }
    loop {
        while let Ok(link) = Link::open() {
            overlay::serve(link, &attach, |link, window| {
                let _ = send.try_send((Arc::downgrade(link), window));
            });
        }
        attach.wait();
    }
}
