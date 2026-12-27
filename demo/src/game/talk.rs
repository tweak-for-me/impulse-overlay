//! What the stand-in's code sees of its input, a line at a time. It asks as games do: messages, raw input, "is it down?", its
//! count of the cursor's shows. `notified`: Windows told of a mouse or a keyboard since the last line, as it does right after a
//! registration with `RIDEV_DEVNOTIFY`.

use std::{
    mem::size_of_val,
    sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::{
            Input::{
                GetRawInputData, GetRegisteredRawInputDevices, HRAWINPUT,
                KeyboardAndMouse::{GetKeyState, SetKeyboardState},
                RAWINPUT, RAWINPUTDEVICE, RAWINPUTDEVICE_FLAGS, RAWINPUTHEADER, RID_INPUT, RIDEV_DEVNOTIFY, RIM_TYPEKEYBOARD,
                RegisterRawInputDevices,
            },
            WindowsAndMessaging::{
                DispatchMessageW, MSG, ShowCursor, WM_APP, WM_INPUT, WM_INPUT_DEVICE_CHANGE, WM_KEYFIRST, WM_KEYLAST, WM_MOUSEFIRST,
                WM_MOUSELAST, WM_POINTERHWHEEL, WM_POINTERUPDATE,
            },
        },
    },
    core::Result,
};

/// Asks for a line with the state.
pub const REPORT: u32 = WM_APP + 1;
/// Asks to register the keyboard once more, with `RIDEV_DEVNOTIFY`.
pub const REGISTER: u32 = WM_APP + 2;
/// Asks to show the cursor once, or to hide it for 0.
pub const SHOW: u32 = WM_APP + 3;
/// Asks to dispatch a pointer message of that number, as if Windows had made it: no one may post one.
pub const POINTER: u32 = WM_APP + 4;
/// Asks to show no frames until it comes with 0.
pub const FREEZE: u32 = WM_APP + 5;
/// Down since the start.
pub const HELD: u8 = b'W';

static NOTIFIED: AtomicBool = AtomicBool::new(false);
static FROZEN: AtomicBool = AtomicBool::new(false);
static REACHED: AtomicU32 = AtomicU32::new(0);

const MOUSE: u16 = 2;
const KEYBOARD: u16 = 6;

pub fn start(window: HWND) -> Result<()> {
    let mut keys = [0; 256];
    keys[HELD as usize] = 0x80;
    // SAFETY: this thread's own keys and count.
    unsafe {
        SetKeyboardState(&keys)?;
        ShowCursor(false);
    }
    register(window, MOUSE, RAWINPUTDEVICE_FLAGS(0))?;
    register(window, KEYBOARD, RAWINPUTDEVICE_FLAGS(0))
}

pub fn hear(message: &MSG) {
    match message.message {
        REPORT => report(),
        WM_INPUT_DEVICE_CHANGE => NOTIFIED.store(true, Relaxed),
        REGISTER => println!("register {}", register(message.hwnd, KEYBOARD, RIDEV_DEVNOTIFY).is_ok()),
        // SAFETY: a plain call.
        SHOW => println!("show {}", unsafe { ShowCursor(message.wParam.0 != 0) }),
        POINTER => {
            let id = message.wParam.0 as u32;
            // SAFETY: a message for our own window.
            unsafe { DispatchMessageW(&MSG { message: id, wParam: WPARAM(1), lParam: LPARAM(0), ..*message }) };
            println!("pointer {id:x} {}", REACHED.swap(0, Relaxed) == id);
        }
        FREEZE => FROZEN.store(message.wParam.0 != 0, Relaxed),
        WM_INPUT => raw(message),
        id @ (WM_KEYFIRST..=WM_KEYLAST | WM_MOUSEFIRST..=WM_MOUSELAST) => {
            println!("message {id:x} {:x}", message.wParam.0)
        }
        _ => {}
    }
}

pub fn frozen() -> bool {
    FROZEN.load(Relaxed)
}

/// In the window procedure: the end of a message's way.
pub fn reached(message: u32) {
    if (WM_POINTERUPDATE..=WM_POINTERHWHEEL).contains(&message) {
        REACHED.store(message, Relaxed);
    }
}

/// Only of the key that is held: the user may type meanwhile.
fn raw(message: &MSG) {
    let mut input = RAWINPUT::default();
    let mut size = size_of_val(&input) as u32;
    let handle = HRAWINPUT(message.lParam.0 as *mut _);
    // SAFETY: the size is the place's; the kind is looked at first.
    let keyboard = unsafe {
        GetRawInputData(handle, RID_INPUT, Some((&raw mut input).cast()), &mut size, size_of::<RAWINPUTHEADER>() as u32);
        (input.header.dwType == RIM_TYPEKEYBOARD.0).then_some(input.data.keyboard)
    };
    if let Some(key) = keyboard.filter(|key| key.VKey == HELD.into()) {
        println!("raw {:x} {:x} {:x}", key.VKey, key.MakeCode, key.Flags);
    }
}

fn report() {
    let mut devices = [RAWINPUTDEVICE::default(); 8];
    let mut count = devices.len() as u32;
    // SAFETY: the count is the array's; the shows and hides are even.
    let (written, down, shown) = unsafe {
        let written = GetRegisteredRawInputDevices(Some(devices.as_mut_ptr()), &mut count, size_of::<RAWINPUTDEVICE>() as u32);
        ShowCursor(true);
        (written, GetKeyState(HELD.into()) < 0, ShowCursor(false))
    };
    // Wine tells of this one, Windows does not.
    let flags = |device: &RAWINPUTDEVICE| device.dwFlags.0 & !RIDEV_DEVNOTIFY.0;
    let raw: Vec<String> = devices.iter().take(written as usize).map(|device| format!("{}:{:x}", device.usUsage, flags(device))).collect();
    println!("state raw {} held {down} shown {shown} notified {}", raw.join(","), NOTIFIED.swap(false, Relaxed));
}

fn register(window: HWND, usage: u16, flags: RAWINPUTDEVICE_FLAGS) -> Result<()> {
    let device = RAWINPUTDEVICE { usUsagePage: 1, usUsage: usage, dwFlags: flags, hwndTarget: window };
    // SAFETY: a plain call.
    unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) }
}
