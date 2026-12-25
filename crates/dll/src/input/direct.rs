//! Modal DirectInput handoff. Acquisition and the cooperative level stay the game's.

mod probe;
#[cfg(test)]
mod tests;

use std::{
    cell::Cell,
    ffi::c_void,
    ptr::null_mut,
    sync::{
        Mutex, PoisonError,
        atomic::{
            AtomicU64,
            Ordering::{Acquire, Release},
        },
    },
};

use windows::{
    Win32::{Devices::HumanInterfaceDevice::*, Foundation::E_FAIL, System::SystemInformation::GetTickCount64},
    core::{HRESULT, Interface},
};

use super::{TAKEN, release};
use crate::process::memory;
pub use probe::install;

type State = unsafe extern "system" fn(*mut c_void, u32, *mut c_void) -> HRESULT;
type Data = unsafe extern "system" fn(*mut c_void, u32, *mut DIDEVICEOBJECTDATA, *mut u32, u32) -> HRESULT;
const FULL: u32 = size_of::<DIDEVICEOBJECTDATA>() as u32;
const OLD: u32 = size_of::<DIDEVICEOBJECTDATA_DX3>() as u32;
static CLOSED: AtomicU64 = AtomicU64::new(0);
static UP: Mutex<Option<Releases>> = Mutex::new(None);

thread_local! {
    // A legacy interface may forward to a newer one.
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Keyboard,
    Mouse,
}

struct Releases {
    time: u32,
    keys: Vec<u32>,
    buttons: Vec<u32>,
    devices: Vec<Queue>,
}

struct Queue {
    // Identity only, never used as a pointer.
    id: usize,
    kind: Kind,
    offsets: Vec<u32>,
    start: usize,
}

fn now() -> u64 {
    // SAFETY: a clock query.
    unsafe { GetTickCount64() }
}

pub fn take(held: &[bool; 256]) {
    let mut keys = Vec::new();
    for (key, &down) in held.iter().enumerate().skip(8) {
        if !down || matches!(key, 0x10..=0x12) {
            continue;
        }
        let (scan, extended) = release::scan(key as u16);
        let code = match key {
            0x13 => DIK_PAUSE,
            0x90 => DIK_NUMLOCK,
            0x2c => DIK_SYSRQ,
            _ if scan == 0 => continue,
            _ => u32::from(scan) | if extended { 0x80 } else { 0 },
        };
        if !keys.contains(&code) {
            keys.push(code);
        }
    }
    let buttons = release::BUTTONS.iter().enumerate().filter_map(|(i, &(key, _))| held[key].then_some(12 + i as u32)).collect();
    *UP.lock().unwrap_or_else(PoisonError::into_inner) = Some(Releases { time: now() as u32, keys, buttons, devices: Vec::new() });
}

pub fn give_back() {
    // A paused game may not have consumed its releases yet.
    CLOSED.store(now(), Release);
}

unsafe fn kind(this: *mut c_void) -> Option<Kind> {
    let mut caps = DIDEVCAPS { dwSize: size_of::<DIDEVCAPS>() as u32, ..Default::default() };
    // SAFETY: GetCapabilities is the first method after IUnknown in every A/W device interface.
    unsafe { IDirectInputDeviceW::from_raw_borrowed(&this)?.GetCapabilities(&mut caps).ok()? };
    match caps.dwDevType & 0xff {
        DI8DEVTYPE_KEYBOARD | DIDEVTYPE_KEYBOARD => Some(Kind::Keyboard),
        DI8DEVTYPE_MOUSE | DIDEVTYPE_MOUSE => Some(Kind::Mouse),
        _ => None,
    }
}

fn standard(kind: Kind, size: u32) -> bool {
    match kind {
        Kind::Keyboard => size == 256,
        Kind::Mouse => size as usize == size_of::<DIMOUSESTATE>() || size as usize == size_of::<DIMOUSESTATE2>(),
    }
}

unsafe extern "system" fn state<const I: usize>(this: *mut c_void, size: u32, out: *mut c_void) -> HRESULT {
    let Some(original) = probe::SLOTS[I].state.get() else { return E_FAIL };
    // SAFETY: the game's arguments. Only a successful read establishes a writable buffer.
    unsafe {
        let status = original(this, size, out);
        if status.is_ok() && !out.is_null() && TAKEN.load(Acquire) && kind(this).is_some_and(|k| standard(k, size)) {
            out.cast::<u8>().write_bytes(0, size as usize);
        }
        status
    }
}

unsafe extern "system" fn data<const I: usize>(
    this: *mut c_void,
    size: u32,
    out: *mut DIDEVICEOBJECTDATA,
    count: *mut u32,
    flags: u32,
) -> HRESULT {
    let Some(&original) = probe::SLOTS[I].data.get() else { return E_FAIL };
    // SAFETY: the caller supplies `count` records in its requested format, or a null buffer to count/discard.
    let pass = || unsafe { original(this, size, out, count, flags) };
    let active = TAKEN.load(Acquire);
    let closed = CLOSED.load(Acquire);
    if !active && (closed == 0 || now().saturating_sub(closed) > 1000)
        || !matches!(size, OLD | FULL)
        || flags & !DIGDD_PEEK != 0
        || count.is_null()
        || INSIDE.replace(true)
    {
        return pass();
    }
    // SAFETY: same live device as the call. No device is kept after the return.
    let result = unsafe {
        if let Some(kind) = kind(this)
            && let Some(limit) = memory::read_u32(count as usize)
        {
            let status = if active {
                let mut all = u32::MAX;
                original(this, size, null_mut(), &mut all, 0)
            } else {
                discard_stale(original, this, size, closed as u32)
            };
            if status.is_err() {
                status
            } else {
                let sent = emit(this as usize, kind, size, out, limit, flags, |offset| probe::accepts(this, kind, offset));
                count.write_unaligned(sent);
                if active || sent == limit || status.0 == DI_BUFFEROVERFLOW {
                    status
                } else {
                    let mut fresh = limit - sent;
                    let next = if out.is_null() { out } else { out.cast::<u8>().add((sent * size) as usize).cast() };
                    let result = original(this, size, next, &mut fresh, flags);
                    if result.is_ok() {
                        count.write_unaligned(sent.saturating_add(fresh));
                    }
                    result
                }
            }
        } else {
            pass()
        }
    };
    INSIDE.set(false);
    result
}

unsafe fn emit(
    id: usize,
    kind: Kind,
    size: u32,
    out: *mut DIDEVICEOBJECTDATA,
    limit: u32,
    flags: u32,
    accepts: impl Fn(u32) -> bool,
) -> u32 {
    let lock = || UP.lock().unwrap_or_else(PoisonError::into_inner);
    let same = |queue: &Queue| (queue.id, queue.kind) == (id, kind);
    let mut session = lock();
    let Some(up) = session.as_ref() else { return 0 };
    let time = up.time;
    if !up.devices.iter().any(same) {
        let mut offsets = if kind == Kind::Keyboard { up.keys.clone() } else { up.buttons.clone() };
        // Never hold the session lock across GetObjectInfo.
        drop(session);
        offsets.retain(|&offset| accepts(offset));
        session = lock();
        let Some(up) = session.as_mut().filter(|up| up.time == time) else { return 0 };
        if !up.devices.iter().any(same) {
            up.devices.push(Queue { id, kind, offsets, start: 0 });
        }
    }
    let Some(queue) = session.as_mut().and_then(|up| up.devices.iter_mut().find(|q| same(q))) else { return 0 };
    let events = queue.offsets.iter().enumerate().skip(queue.start).take(limit as usize);
    let count = events.len();
    if !out.is_null() {
        for (index, &offset) in events {
            let event = DIDEVICEOBJECTDATA { dwOfs: offset, dwTimeStamp: time, dwSequence: index as u32, ..Default::default() };
            let stride = size as usize;
            // SAFETY: DX3 is the prefix before uAppData. The caller allows `limit` records.
            unsafe { out.cast::<u8>().add((index - queue.start) * stride).copy_from_nonoverlapping((&raw const event).cast(), stride) };
        }
    }
    if flags & DIGDD_PEEK == 0 {
        queue.start += count;
    }
    count as u32
}

// A full stale batch says nothing about the next record. Never report an empty queue for it.
unsafe fn discard_stale(read: Data, this: *mut c_void, size: u32, closed: u32) -> HRESULT {
    const BATCH: u32 = 32;
    let mut buffer = [DIDEVICEOBJECTDATA::default(); BATCH as usize];
    for _ in 0..32 {
        let mut count = BATCH;
        // SAFETY: both layouts fit. Only the common timestamp field is inspected.
        unsafe {
            let status = read(this, size, buffer.as_mut_ptr(), &mut count, DIGDD_PEEK);
            if status.is_err() {
                return status;
            }
            let mut stale = 0;
            for i in 0..count.min(BATCH) {
                let record = buffer.as_ptr().cast::<u8>().add((i * size) as usize).cast::<DIDEVICEOBJECTDATA_DX3>();
                if (closed.wrapping_sub((*record).dwTimeStamp) as i32) < 0 {
                    break;
                }
                stale += 1;
            }
            if stale == 0 {
                return HRESULT(DI_OK);
            }
            let status = read(this, size, null_mut(), &mut stale, 0);
            if status.is_err() || stale < BATCH {
                return status;
            }
        }
    }
    HRESULT(DI_BUFFEROVERFLOW)
}
