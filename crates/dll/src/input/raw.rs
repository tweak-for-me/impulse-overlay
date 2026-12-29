//! Raw input goes past every message filter, so the game's mouse and keyboard are unregistered. That also brings back the plain
//! messages a game may have turned off with `RIDEV_NOLEGACY`, and the host lives on them.

use std::sync::{
    Mutex, MutexGuard, OnceLock, PoisonError,
    atomic::{AtomicU32, Ordering::Relaxed},
};

use windows::{
    Win32::{
        Foundation::HWND,
        UI::{
            Input::{
                GetRawInputData, GetRegisteredRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_HEADER,
                RIDEV_DEVNOTIFY, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
            },
            WindowsAndMessaging::{DefWindowProcW, MSG},
        },
    },
    core::BOOL,
};

use super::{TAKEN, button, release};
use crate::{
    error::Result,
    process::{detour::detour, memory},
};

type Buffered = unsafe extern "system" fn(*mut RAWINPUT, *mut u32, u32) -> u32;
static BUFFERED: OnceLock<Buffered> = OnceLock::new();

type Register = unsafe extern "system" fn(*const RAWINPUTDEVICE, u32, u32) -> BOOL;

const SIZE: u32 = size_of::<RAWINPUTDEVICE>() as u32;

static REGISTER: OnceLock<Register> = OnceLock::new();
/// While taken: what to register afterwards. Never locked through a registration: another's hook there may come back to us.
static LATER: Mutex<Option<Devices>> = Mutex::new(None);

/// Usages the game wants to know the comings and goings of, a bit for each. Windows never tells of this flag, so one registered
/// before our hook is lost.
static NOTIFIED: AtomicU32 = AtomicU32::new(0);

struct Devices(Vec<RAWINPUTDEVICE>);

// SAFETY: numbers and a window's handle, which serves any thread.
unsafe impl Send for Devices {}

pub fn install() -> Result<()> {
    release::install()?;
    detour("user32.dll", c"GetRawInputBuffer", buffered as Buffered, &BUFFERED)?;
    detour("user32.dll", c"RegisterRawInputDevices", register as Register, &REGISTER)
}

fn suppressed(kind: u32) -> bool {
    kind == RIM_TYPEMOUSE.0 || kind == RIM_TYPEKEYBOARD.0
}

/// Packets queued before deregistration. Releases we posted must still reach the game.
pub fn pending(message: &MSG, removed: bool) -> bool {
    if release::ours(message.lParam.0) {
        return release::buffered_already(message.lParam.0);
    }
    let mut header = RAWINPUTHEADER::default();
    let mut size = size_of::<RAWINPUTHEADER>() as u32;
    let handle = HRAWINPUT(message.lParam.0 as *mut _);
    // SAFETY: only the header, and Windows validates the handle.
    unsafe {
        if GetRawInputData(handle, RID_HEADER, Some((&raw mut header).cast()), &mut size, size_of::<RAWINPUTHEADER>() as u32) != size
            || !suppressed(header.dwType)
        {
            return false;
        }
        if removed && message.wParam.0 == 0 {
            DefWindowProcW(message.hwnd, message.message, message.wParam, message.lParam);
        }
    }
    true
}

unsafe extern "system" fn buffered(data: *mut RAWINPUT, size: *mut u32, header: u32) -> u32 {
    let Some(original) = BUFFERED.get() else { return u32::MAX };
    let ours = header == size_of::<RAWINPUTHEADER>() as u32;
    let taken = ours && TAKEN.load(std::sync::atomic::Ordering::Acquire);
    let hides = ours && button::hides();
    let capacity = ((taken || hides) && !data.is_null()).then(|| memory::read_u32(size as usize)).flatten();
    // SAFETY: let Windows drain the queue and validate the buffer first.
    let count = unsafe { original(data, size, header) };
    if count == u32::MAX || size.is_null() {
        return count;
    }
    if !taken {
        for (at, ..) in packets(data.cast(), capacity.unwrap_or(0) as usize, count) {
            // SAFETY: a whole packet of the read.
            unsafe { button::sift(data.byte_add(at).cast(), release::BUFFERED_HEADER) };
        }
        return count;
    }
    // SAFETY: leave room for unrelated HID first. An empty read can supply synthetic releases.
    unsafe {
        if let Some(capacity) = capacity {
            let (kept, bytes) = keep_devices(data.cast(), capacity as usize, count);
            if kept == 0 {
                return release::fill(data, size, capacity);
            }
            // A pad may fill every read: the releases go behind its packets, or wait for the next.
            let released = release::fill(data.byte_add(bytes), &mut 0, capacity.saturating_sub(bytes as u32));
            return if released == u32::MAX { kept } else { kept + released };
        }
        if data.is_null() && memory::read_u32(size as usize) == Some(0) {
            return release::fill(data, size, 0);
        }
    }
    count
}

/// Of a buffered read: where each packet begins, its kind and its bytes.
fn packets(data: *const u8, capacity: usize, count: u32) -> impl Iterator<Item = (usize, u32, usize)> {
    let mut next = 0;
    (0..count).map_while(move |_| {
        let at = next;
        let [kind, bytes] = memory::pair(data as usize + at)?;
        let bytes = bytes as usize;
        // As between the packets for 64-bit code, see `BUFFERED_HEADER`.
        next += bytes.next_multiple_of(8);
        (bytes >= release::BUFFERED_HEADER && at + bytes <= capacity).then_some((at, kind, bytes))
    })
}

/// Keep HID packets in a mixed read: how many, and the bytes they take.
unsafe fn keep_devices(data: *mut u8, capacity: usize, count: u32) -> (u32, usize) {
    let (mut to, mut kept) = (0, 0);
    for (from, kind, bytes) in packets(data, capacity, count) {
        if !suppressed(kind) {
            if from != to {
                let mut scratch = [0; 1024];
                for offset in (0..bytes).step_by(scratch.len()) {
                    let n = (bytes - offset).min(scratch.len());
                    if memory::bytes(data as usize + from + offset, &mut scratch[..n]).is_none() {
                        return (kept, to);
                    }
                    // SAFETY: compact toward the start of the buffer Windows just filled.
                    unsafe { data.add(to + offset).copy_from_nonoverlapping(scratch.as_ptr(), n) };
                }
            }
            to += bytes.next_multiple_of(8);
            kept += 1;
        }
    }
    (kept, to)
}

/// On the window's thread. What is `held` goes up for the game first: it will not see it happen.
pub fn take(window: HWND, held: &[bool; 256]) {
    // What the game asks for from here on waits.
    *later() = Some(Devices(Vec::new()));
    release::reset();
    let mut devices = registered();
    devices.retain(|device| {
        let gone = RAWINPUTDEVICE { dwFlags: RIDEV_REMOVE, hwndTarget: HWND::default(), ..*device };
        is_ours(device) && real_register(&[gone])
    });
    for device in &mut devices {
        if NOTIFIED.load(Relaxed) & 1 << device.usUsage != 0 {
            device.dwFlags |= RIDEV_DEVNOTIFY;
        }
        release::post(device, window, held);
    }
    if let Some(later) = later().as_mut() {
        devices.retain(|device| later.0.iter().all(|newer| newer.usUsage != device.usUsage));
        later.0.append(&mut devices);
    }
}

pub fn give_back() {
    // One by one: a window may be gone, and the rest still counts. The game may ask for another meanwhile.
    let mut back = Vec::new();
    while let Some(device) = next(&back) {
        real_register(&[device]);
        back.push(device);
    }
}

/// The game has everything `back` when there is none.
fn next(back: &[RAWINPUTDEVICE]) -> Option<RAWINPUTDEVICE> {
    let mut later = later();
    let next = later.as_ref()?.0.iter().find(|device| !back.contains(device)).copied();
    if next.is_none() {
        *later = None;
    }
    next
}

fn registered() -> Vec<RAWINPUTDEVICE> {
    let mut count = 0;
    // SAFETY: the count is the buffer's, or asked for.
    unsafe {
        GetRegisteredRawInputDevices(None, &mut count, SIZE);
        let mut devices = vec![RAWINPUTDEVICE::default(); count as usize];
        let written = GetRegisteredRawInputDevices(Some(devices.as_mut_ptr()), &mut count, SIZE);
        devices.truncate(if written == u32::MAX { 0 } else { written as usize });
        devices
    }
}

/// A pointer, a mouse, a keyboard, a keypad.
fn is_ours(device: &RAWINPUTDEVICE) -> bool {
    device.usUsagePage == 1 && matches!(device.usUsage, 1 | 2 | 6 | 7)
}

fn note(device: &RAWINPUTDEVICE) {
    if is_ours(device) {
        let bit = 1 << device.usUsage;
        if device.dwFlags.contains(RIDEV_DEVNOTIFY) {
            NOTIFIED.fetch_or(bit, Relaxed);
        } else if device.dwFlags != RIDEV_REMOVE {
            NOTIFIED.fetch_and(!bit, Relaxed);
        }
    }
}

fn later() -> MutexGuard<'static, Option<Devices>> {
    LATER.lock().unwrap_or_else(PoisonError::into_inner)
}

fn real_register(devices: &[RAWINPUTDEVICE]) -> bool {
    // SAFETY: the count is the slice's.
    REGISTER.get().is_some_and(|original| unsafe { original(devices.as_ptr(), devices.len() as u32, SIZE) }.as_bool())
}

unsafe extern "system" fn register(devices: *const RAWINPUTDEVICE, count: u32, size: u32) -> BOOL {
    let Some(original) = REGISTER.get() else { return BOOL(0) };
    // SAFETY: only the original call sees unchecked arguments.
    let forward = || unsafe { original(devices, count, size) };
    if size != SIZE || devices.is_null() || count == 0 || count > 1024 {
        return forward();
    }
    let mut asked = vec![RAWINPUTDEVICE::default(); count as usize];
    // SAFETY: RAWINPUTDEVICE contains only numbers and an opaque window handle.
    let bytes = unsafe { std::slice::from_raw_parts_mut(asked.as_mut_ptr().cast(), size_of_val(asked.as_slice())) };
    if memory::bytes(devices as usize, bytes).is_none() {
        return forward();
    }
    let kept = later().as_mut().map(|later| {
        asked.retain(|device| {
            if !is_ours(device) {
                return true;
            }
            note(device);
            later.0.retain(|before| before.usUsage != device.usUsage);
            later.0.push(*device);
            false
        });
    });
    if kept.is_some() {
        return (asked.is_empty() || real_register(&asked)).into();
    }
    let answer = forward();
    if answer.as_bool() {
        asked.iter().for_each(note);
    }
    answer
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::Input::{RAWINPUTDEVICE_FLAGS, RIDEV_INPUTSINK, RIDEV_NOLEGACY};

    use super::*;

    #[test]
    fn what_the_game_asks_for_while_it_gets_its_devices_back_comes_last() {
        static SEEN: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        fn ask(flags: RAWINPUTDEVICE_FLAGS) {
            let mouse = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 2, dwFlags: flags, ..Default::default() };
            // SAFETY: one live device.
            assert!(unsafe { register(&mouse, 1, SIZE) }.as_bool());
        }
        unsafe extern "system" fn theirs(devices: *const RAWINPUTDEVICE, _: u32, _: u32) -> BOOL {
            // SAFETY: one live device, as below.
            let flags = unsafe { (*devices).dwFlags };
            SEEN.lock().unwrap_or_else(PoisonError::into_inner).push(flags.0);
            if flags == RIDEV_NOLEGACY {
                ask(RIDEV_INPUTSINK);
            }
            true.into()
        }
        let _ = REGISTER.set(theirs);
        let (done, waits) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            *later() = Some(Devices(Vec::new()));
            ask(RIDEV_NOLEGACY);
            give_back();
            done.send(())
        });
        assert!(waits.recv_timeout(std::time::Duration::from_secs(10)).is_ok(), "waits for itself");
        assert_eq!(*SEEN.lock().unwrap_or_else(PoisonError::into_inner), [RIDEV_NOLEGACY.0, RIDEV_INPUTSINK.0]);
        assert!(later().is_none());
    }

    #[test]
    fn buffered_input_keeps_unrelated_hid_packets() {
        // Type, size, the rest of the header, what tells one from another. A HID packet may have any length.
        let mut records = [[0u32; 8]; 4];
        for (at, kind) in [0, 2, 1, 2].into_iter().enumerate() {
            records[at] = [kind, if kind == 2 { 29 } else { 32 }, 0, 0, 0, 0, at as u32, 0];
        }
        // SAFETY: four full aligned records.
        let kept = unsafe { keep_devices(records.as_mut_ptr().cast(), size_of_val(&records), 4) };
        assert_eq!(kept, (2, 64));
        assert_eq!([records[0][6], records[1][6]], [1, 3]);
    }
}
