//! Physical controllers remain connected. Only a host that uses them asks for neutral readings in the game.

use std::sync::{
    OnceLock,
    atomic::{
        AtomicBool, AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
    },
};

use windows::{
    Gaming::Input::{Gamepad, GamepadReading},
    Win32::{
        Foundation::{ERROR_EMPTY, ERROR_INVALID_FUNCTION, ERROR_SUCCESS, HMODULE},
        Media::Multimedia::{JOYCAPSW, JOYINFOEX},
        System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_PIN, GetModuleHandleExW, GetProcAddress},
        UI::Input::XboxController::{XINPUT_GAMEPAD, XINPUT_KEYSTROKE, XINPUT_STATE},
    },
    core::{HRESULT, Interface, PCSTR, PCWSTR, s, w},
};

use super::TAKEN;
use crate::{
    error::Result,
    process::{detour, memory},
};

static WANTED: AtomicBool = AtomicBool::new(false);

type State = unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32;
type Key = unsafe extern "system" fn(u32, u32, *mut XINPUT_KEYSTROKE) -> u32;
type Position = unsafe extern "system" fn(u32, *mut JOYINFOEX) -> u32;

struct Runtime {
    state: OnceLock<State>,
    extended: OnceLock<State>,
    key: OnceLock<Key>,
    installed: OnceLock<()>,
}

static XINPUT: [Runtime; 5] =
    [const { Runtime { state: OnceLock::new(), extended: OnceLock::new(), key: OnceLock::new(), installed: OnceLock::new() } }; 5];
static POSITION: OnceLock<Position> = OnceLock::new();
type Caps = unsafe extern "system" fn(usize, *mut JOYCAPSW, u32) -> u32;
static CAPS: OnceLock<Caps> = OnceLock::new();
static PACKETS: [AtomicU64; 4] = [const { AtomicU64::new(u64::MAX) }; 4];

pub fn follow(want: bool) -> Result<()> {
    if want && !WANTED.load(Acquire) {
        PACKETS.iter().for_each(|packet| packet.store(u64::MAX, Relaxed));
    }
    WANTED.store(want, Release);
    if !want {
        return Ok(());
    }
    let mut changed = gaming_input();
    if POSITION.get().is_none()
        && let Some(module) = loaded(w!("winmm.dll"))
    {
        // SAFETY: both WinMM functions have their SDK signatures and the module is pinned.
        unsafe {
            if let Some(caps) = GetProcAddress(module, s!("joyGetDevCapsW")) {
                let _ = CAPS.set(std::mem::transmute::<unsafe extern "system" fn() -> isize, Caps>(caps));
                changed |= hook(module, s!("joyGetPosEx"), position as Position, &POSITION);
            }
        }
    }
    changed |= install::<0>(w!("xinput1_4.dll"));
    changed |= install::<1>(w!("xinput1_3.dll"));
    changed |= install::<2>(w!("xinput1_2.dll"));
    changed |= install::<3>(w!("xinput1_1.dll"));
    changed |= install::<4>(w!("xinput9_1_0.dll"));
    if changed {
        detour::enable()?;
    }
    Ok(())
}

type Reading = unsafe extern "system" fn(*mut std::ffi::c_void, *mut GamepadReading) -> HRESULT;
static READING: OnceLock<Reading> = OnceLock::new();

fn gaming_input() -> bool {
    use windows::Win32::System::{
        LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT},
        WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    };
    if READING.get().is_some() {
        return false;
    }
    let Some(runtime) = loaded(w!("Windows.Gaming.Input.dll")) else { return false };
    // SAFETY: on our service thread. Release the probe before leaving its apartment.
    unsafe {
        if RoInitialize(RO_INIT_MULTITHREADED).is_err() {
            return false;
        }
        let method = Gamepad::Gamepads().and_then(|pads| pads.GetAt(0)).map(|pad| pad.vtable().GetCurrentReading);
        RoUninitialize();
        let Ok(target) = method else { return false };
        let mut owner = HMODULE::default();
        let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        GetModuleHandleExW(flags, PCWSTR(target as *const u16), &mut owner).is_ok()
            && owner == runtime
            && detour::put_before(target as *mut _, reading as Reading, &READING).is_ok()
    }
}

unsafe extern "system" fn reading(pad: *mut std::ffi::c_void, out: *mut GamepadReading) -> HRESULT {
    let Some(original) = READING.get() else { return windows::Win32::Foundation::E_FAIL };
    // SAFETY: the caller's arguments. Leave the timestamp of a successful reading intact.
    unsafe {
        let status = original(pad, out);
        if status.is_ok() && active() && !out.is_null() {
            let offset = std::mem::offset_of!(GamepadReading, Buttons);
            out.cast::<u8>().add(offset).write_bytes(0, size_of::<GamepadReading>() - offset);
        }
        status
    }
}

fn loaded(name: PCWSTR) -> Option<HMODULE> {
    let mut module = HMODULE::default();
    // SAFETY: the runtime must outlive its entry points.
    unsafe { GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_PIN, name, &mut module) }.ok()?;
    Some(module)
}

fn install<const I: usize>(name: PCWSTR) -> bool {
    let api = &XINPUT[I];
    if api.installed.get().is_some() {
        return false;
    }
    let Some(module) = loaded(name) else { return false };
    let _ = api.installed.set(());
    // SAFETY: XInput 1.3 and 1.4 also expose GetStateEx by ordinal 100.
    unsafe {
        let mut changed = hook(module, s!("XInputGetState"), state::<I, false> as State, &api.state);
        if I < 2 {
            changed |= hook(module, PCSTR(100 as *const u8), state::<I, true> as State, &api.extended);
        }
        changed | hook(module, s!("XInputGetKeystroke"), key::<I> as Key, &api.key)
    }
}

unsafe fn hook<F: Copy>(module: HMODULE, name: PCSTR, own: F, original: &OnceLock<F>) -> bool {
    // SAFETY: the module is pinned and the caller supplies the signature of the export.
    unsafe {
        let Some(target) = GetProcAddress(module, name) else { return false };
        detour::put_before(target as *mut _, own, original).is_ok()
    }
}

fn active() -> bool {
    TAKEN.load(Acquire) && WANTED.load(Acquire)
}

unsafe extern "system" fn state<const I: usize, const EX: bool>(user: u32, out: *mut XINPUT_STATE) -> u32 {
    let api = &XINPUT[I];
    let original = if EX { &api.extended } else { &api.state };
    let Some(original) = original.get() else { return ERROR_INVALID_FUNCTION.0 };
    // SAFETY: XInput validates the caller's output before we replace it.
    let status = unsafe { original(user, out) };
    // SAFETY: forward the return code and its corresponding output buffer.
    unsafe { mask(status, out, PACKETS.get(user as usize).filter(|_| active())) }
}

unsafe fn mask(status: u32, out: *mut XINPUT_STATE, slot: Option<&AtomicU64>) -> u32 {
    if status == ERROR_SUCCESS.0
        && let Some(slot) = slot
    {
        let mut number = slot.load(Relaxed);
        if number == u64::MAX {
            let Some(packet) = memory::read_u32(out as usize) else { return status };
            let first = u64::from(packet ^ 0x8000_0000);
            number = match slot.compare_exchange(u64::MAX, first, Relaxed, Relaxed) {
                Ok(_) => first,
                Err(existing) => existing,
            };
        }
        let neutral = XINPUT_STATE { dwPacketNumber: number as u32, Gamepad: XINPUT_GAMEPAD::default() };
        // SAFETY: a successful reading above.
        unsafe { out.write_unaligned(neutral) };
    }
    status
}

#[test]
fn only_a_connected_controller_goes_neutral_while_taken() {
    use windows::Win32::Foundation::ERROR_DEVICE_NOT_CONNECTED;
    let mut reading = XINPUT_STATE::default();
    reading.Gamepad.bLeftTrigger = 123;
    // SAFETY: a complete synthetic reading.
    unsafe {
        let gone = ERROR_DEVICE_NOT_CONNECTED.0;
        let slot = AtomicU64::new(u64::MAX);
        assert_eq!(mask(gone, &mut reading, Some(&slot)), gone);
        assert_eq!(reading.Gamepad.bLeftTrigger, 123);
        assert_eq!(mask(0, &mut reading, None), 0);
        assert_eq!(reading.Gamepad.bLeftTrigger, 123);
        assert_eq!(mask(0, &mut reading, Some(&slot)), 0);
        assert_eq!(reading.Gamepad.bLeftTrigger, 0);
        let captured = reading.dwPacketNumber;
        assert_ne!(captured, 0);
        reading.dwPacketNumber = 2;
        assert_eq!(mask(0, &mut reading, Some(&slot)), 0);
        assert_eq!(reading.dwPacketNumber, captured);
    }
}

unsafe extern "system" fn key<const I: usize>(user: u32, reserved: u32, out: *mut XINPUT_KEYSTROKE) -> u32 {
    let Some(original) = XINPUT[I].key.get() else { return ERROR_INVALID_FUNCTION.0 };
    // SAFETY: the game's arguments; consume a queued keystroke only when the game would.
    let status = unsafe { original(user, reserved, out) };
    if status == ERROR_SUCCESS.0 && active() {
        // SAFETY: XInput just filled this record.
        unsafe { out.write_unaligned(XINPUT_KEYSTROKE::default()) };
        return ERROR_EMPTY.0;
    }
    status
}

unsafe extern "system" fn position(id: u32, out: *mut JOYINFOEX) -> u32 {
    let Some(original) = POSITION.get() else { return ERROR_INVALID_FUNCTION.0 };
    // SAFETY: the game's arguments.
    let status = unsafe { original(id, out) };
    if status == 0
        && active()
        && let Some([size, flags]) = memory::pair(out as usize)
        && size == size_of::<JOYINFOEX>() as u32
    {
        use windows::Win32::Media::Multimedia::{JOY_RETURNBUTTONS, JOY_RETURNPOV, JOY_RETURNPOVCTS};
        let Some(get) = CAPS.get() else { return status };
        let mut caps = JOYCAPSW::default();
        // SAFETY: the caller supplied a full record. Only overwrite requested fields.
        unsafe {
            if get(id as usize, &mut caps, size_of::<JOYCAPSW>() as u32) != 0 {
                return status;
            }
            let axes = [
                (&raw mut (*out).dwXpos, caps.wXmin, caps.wXmax),
                (&raw mut (*out).dwYpos, caps.wYmin, caps.wYmax),
                (&raw mut (*out).dwZpos, caps.wZmin, caps.wZmax),
                (&raw mut (*out).dwRpos, caps.wRmin, caps.wRmax),
                (&raw mut (*out).dwUpos, caps.wUmin, caps.wUmax),
                (&raw mut (*out).dwVpos, caps.wVmin, caps.wVmax),
            ];
            for (bit, (axis, low, high)) in axes.into_iter().enumerate() {
                if flags & (1 << bit) != 0 {
                    axis.write_unaligned(low.midpoint(high));
                }
            }
            if flags & JOY_RETURNBUTTONS as u32 != 0 {
                (*out).dwButtons = 0;
                (*out).dwButtonNumber = 0;
            }
            if flags & (JOY_RETURNPOV | JOY_RETURNPOVCTS) as u32 != 0 {
                (*out).dwPOV = 0xffff;
            }
        }
    }
    status
}
