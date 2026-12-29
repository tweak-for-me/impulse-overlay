//! A key goes up while the host has the keyboard: a game that reads raw input would never know and walk on. It gets a `WM_INPUT` of
//! ours that says so, and asks us what is in it.

use std::{
    ffi::c_void,
    sync::{Mutex, OnceLock, PoisonError},
};

use windows::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, HWND, LPARAM, SetLastError, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::{
        Input::{
            KeyboardAndMouse::{
                GetFocus, MAPVK_VK_TO_VSC_EX, MapVirtualKeyW, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_MENU, VK_RCONTROL, VK_RMENU,
                VK_RSHIFT, VK_SHIFT,
            },
            RAW_INPUT_DATA_COMMAND_FLAGS, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RAWKEYBOARD, RAWMOUSE, RID_HEADER, RID_INPUT,
            RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
        },
        WindowsAndMessaging::{PostMessageW, RI_KEY_BREAK, RI_KEY_E0, WM_INPUT, WM_KEYUP, WM_SYSKEYUP},
    },
};

use super::button;
use crate::{
    error::Result,
    process::{detour::detour, memory},
};

struct Pending {
    thread: u32,
    handle: isize,
    buffered: bool,
}

static PENDING: Mutex<Vec<Pending>> = Mutex::new(Vec::new());

pub fn reset() {
    PENDING.lock().unwrap_or_else(PoisonError::into_inner).clear();
}

pub fn buffered_already(handle: isize) -> bool {
    PENDING.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|p| p.handle == handle && p.buffered)
}

/// Of a packet from `GetRawInputBuffer`: a 32-bit game gets it as 64-bit code does.
pub const BUFFERED_HEADER: usize = 24;

/// The first reader wins: a WM_INPUT query or a buffered read on the target thread.
pub unsafe fn fill(data: *mut RAWINPUT, size: *mut u32, capacity: u32) -> u32 {
    // SAFETY: a plain query.
    let thread = unsafe { GetCurrentThreadId() };
    let (mut count, mut bytes) = (0, 0);
    let mut pending = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
    for item in pending.iter_mut().filter(|item| item.thread == thread && !item.buffered) {
        let packet = event(item.handle);
        let body = packet.header.dwSize as usize - HEADER;
        let needed = (BUFFERED_HEADER + body) as u32;
        // SAFETY: Windows checked the size pointer; each packet must fit the caller's buffer.
        unsafe {
            if data.is_null() {
                size.write_unaligned(needed);
                return 0;
            }
            if needed > capacity - bytes {
                if count != 0 {
                    break;
                }
                size.write_unaligned(needed);
                SetLastError(ERROR_INSUFFICIENT_BUFFER);
                return u32::MAX;
            }
            let to = data.cast::<u8>().add(bytes as usize);
            to.cast::<[u32; BUFFERED_HEADER / 4]>().write_unaligned([packet.header.dwType, needed, 0, 0, 0, 0]);
            to.add(BUFFERED_HEADER).copy_from_nonoverlapping((&raw const packet.data).cast(), body);
        }
        bytes += needed;
        count += 1;
        item.buffered = true;
    }
    count
}

type GetData = unsafe extern "system" fn(isize, RAW_INPUT_DATA_COMMAND_FLAGS, *mut c_void, *mut u32, u32) -> u32;

static GET_DATA: OnceLock<GetData> = OnceLock::new();

/// With the buttons that go up in the low bits, as `RI_MOUSE_*_UP`; else a virtual key.
const MOUSE: u16 = 1 << 12;
/// A button's virtual key and its `RI_MOUSE_*_UP`.
pub const BUTTONS: [(usize, u16); 5] = [(1, 0x2), (2, 0x8), (4, 0x20), (5, 0x80), (6, 0x200)];
const HEADER: usize = size_of::<RAWINPUTHEADER>();

/// Of one of Windows' own the lower half is a row in its table, never the first.
pub fn ours(handle: isize) -> bool {
    handle != 0 && handle as u16 == 0
}

fn handle_of(what: u16) -> isize {
    (what as isize) << 16
}

pub fn install() -> Result<()> {
    detour("user32.dll", c"GetRawInputData", get_data as GetData, &GET_DATA)
}

/// To where `device` sent its input, on the window's thread.
pub fn post(device: &RAWINPUTDEVICE, window: HWND, held: &[bool; 256]) {
    // SAFETY: plain calls.
    let target = [device.hwndTarget, unsafe { GetFocus() }].into_iter().find(|window| !window.is_invalid()).unwrap_or(window);
    // SAFETY: only the target's thread drains its raw buffer.
    let thread = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(target, None) };
    let send = |what| {
        let handle = handle_of(what);
        PENDING.lock().unwrap_or_else(PoisonError::into_inner).push(Pending { thread, handle, buffered: false });
        // SAFETY: a plain call.
        let _ = unsafe { PostMessageW(Some(target), WM_INPUT, WPARAM(0), LPARAM(handle)) };
    };
    match device.usUsage {
        2 => {
            let up = BUTTONS.iter().filter(|(key, _)| held[*key]).fold(0, |up, (_, flag)| up | flag);
            if up != 0 {
                send(MOUSE | up);
            }
        }
        6 => (8..held.len()).filter(|&key| held[key] && !matches!(key, 0x10..=0x12)).for_each(|key| send(key as u16)),
        _ => {}
    }
}

pub fn scan(key: u16) -> (u16, bool) {
    // SAFETY: a plain query.
    let scan = unsafe { MapVirtualKeyW(key.into(), MAPVK_VK_TO_VSC_EX) };
    // Windows gives the arrows and navigation keys the keypad's codes.
    let extended = scan >> 8 == 0xe0 || matches!(key, 0x21..=0x28 | 0x2d | 0x2e | 0x6f);
    (scan as u16 & 0xff, extended)
}

fn event(handle: isize) -> RAWINPUT {
    let what = (handle >> 16) as u16;
    let mut event = RAWINPUT::default();
    if what & MOUSE != 0 {
        event.header.dwType = RIM_TYPEMOUSE.0;
        event.header.dwSize = (HEADER + size_of::<RAWMOUSE>()) as u32;
        event.data.mouse.Anonymous.Anonymous.usButtonFlags = what & !MOUSE;
        return event;
    }
    let key = what;
    let (scan, extended) = scan(key);
    let of = |keys: [u16; 2]| keys.contains(&key);
    // Raw input tells left from right by the scan code only.
    let plain = match key {
        _ if of([VK_LSHIFT.0, VK_RSHIFT.0]) => VK_SHIFT.0,
        _ if of([VK_LCONTROL.0, VK_RCONTROL.0]) => VK_CONTROL.0,
        _ if of([VK_LMENU.0, VK_RMENU.0]) => VK_MENU.0,
        key => key,
    };
    event.header.dwType = RIM_TYPEKEYBOARD.0;
    event.header.dwSize = (HEADER + size_of::<RAWKEYBOARD>()) as u32;
    event.data.keyboard = RAWKEYBOARD {
        MakeCode: scan,
        Flags: (RI_KEY_BREAK | if extended { RI_KEY_E0 } else { 0 }) as u16,
        VKey: plain,
        Message: if plain == VK_MENU.0 { WM_SYSKEYUP } else { WM_KEYUP },
        ..Default::default()
    };
    event
}

unsafe extern "system" fn get_data(
    handle: isize,
    command: RAW_INPUT_DATA_COMMAND_FLAGS,
    data: *mut c_void,
    size: *mut u32,
    header: u32,
) -> u32 {
    if !ours(handle) || size.is_null() {
        let Some(original) = GET_DATA.get() else { return u32::MAX };
        // SAFETY: the game's own arguments, and a whole packet once Windows says so.
        return unsafe {
            let bytes = original(handle, command, data, size, header);
            if button::hides() && command == RID_INPUT && !data.is_null() && !matches!(bytes, 0 | u32::MAX) {
                button::sift(data.cast(), HEADER);
            }
            bytes
        };
    }
    let event = event(handle);
    let needed = if command == RID_HEADER { HEADER as u32 } else { event.header.dwSize };
    // SAFETY: the game's own place for the size, and as many bytes of data as that says.
    unsafe {
        if data.is_null() {
            size.write(needed);
            return 0;
        }
        let Some(capacity) = memory::read_u32(size as usize) else { return u32::MAX };
        size.write_unaligned(needed);
        if capacity < needed {
            SetLastError(ERROR_INSUFFICIENT_BUFFER);
            return u32::MAX;
        }
        if command != RID_HEADER {
            let mut pending = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(at) = pending.iter().position(|item| item.handle == handle) {
                if pending[at].buffered {
                    return u32::MAX;
                }
                pending.swap_remove(at);
            }
        }
        std::ptr::copy_nonoverlapping((&raw const event).cast::<u8>(), data.cast(), needed as usize);
    }
    needed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_and_the_buttons_go_up() {
        // SAFETY: the kind is known.
        let key = |what| unsafe { event(handle_of(what)).data.keyboard };
        let (w, right) = (key(b'W'.into()), key(VK_RCONTROL.0));
        assert_eq!((w.VKey, w.Flags, w.Message), (b'W'.into(), 1, WM_KEYUP));
        assert_eq!((right.VKey, right.Flags, right.MakeCode), (VK_CONTROL.0, 3, 0x1d));
        let mouse = event(handle_of(MOUSE | 0x2 | 0x8));
        assert_eq!((mouse.header.dwType, mouse.header.dwSize as usize), (0, HEADER + 24));
        // SAFETY: a mouse's.
        assert_eq!(unsafe { mouse.data.mouse.Anonymous.Anonymous.usButtonFlags }, 0xa);
    }

    #[test]
    fn arrows_are_not_the_keypad() {
        // SAFETY: the kind is known.
        let flags = |key: u16| unsafe { event(handle_of(key)).data.keyboard }.Flags;
        assert_eq!([0x21, 0x25, 0x28, 0x2d, 0x2e, 0x5b, 0x6f, 0xa5].map(flags), [3; 8]);
        assert_eq!([0x64, 0x6a, 0xa4].map(flags), [1; 3]);
    }

    #[test]
    fn a_buffered_release_is_not_delivered_again_by_message() {
        let handle = handle_of(b'Q'.into());
        assert!(ours(handle) && !ours(0) && !ours(0x97_099f));
        // SAFETY: the packets and the size belong to this test thread.
        unsafe {
            let thread = GetCurrentThreadId();
            PENDING.lock().unwrap_or_else(PoisonError::into_inner).push(Pending { thread, handle, buffered: false });
            let mut size = 0;
            assert_eq!(fill(std::ptr::null_mut(), &mut size, 0), 0);
            assert_eq!(size, 40);
            let mut data = [0u16; 20];
            let to = data.as_mut_ptr().cast();
            assert_eq!(fill(to, &mut size, 32), u32::MAX);
            assert_eq!(fill(to, &mut size, 40), 1);
            assert_eq!((data[0], data[2], data[BUFFERED_HEADER / 2 + 3]), (1, 40, b'Q'.into()));
            assert!(buffered_already(handle));
            assert_eq!(fill(to, &mut size, 40), 0);
            reset();
        }
    }

    #[test]
    fn asked_for_as_windows_answers() {
        let (mut size, mut data) = (0, [0u64; 6]);
        let handle = handle_of(b'W'.into());
        let (header, whole) = (HEADER as u32, HEADER as u32 + 16);
        // SAFETY: the sizes are the buffers'.
        unsafe {
            let rid_input = RAW_INPUT_DATA_COMMAND_FLAGS(0x1000_0003);
            assert_eq!((get_data(handle, rid_input, std::ptr::null_mut(), &mut size, header), size), (0, whole));
            size = 8;
            assert_eq!(get_data(handle, rid_input, data.as_mut_ptr().cast(), &mut size, header), u32::MAX);
            size = 48;
            assert_eq!(get_data(handle, rid_input, data.as_mut_ptr().cast(), &mut size, header), whole);
            size = 48;
            assert_eq!(get_data(handle, RID_HEADER, data.as_mut_ptr().cast(), &mut size, header), header);
        }
    }
}
