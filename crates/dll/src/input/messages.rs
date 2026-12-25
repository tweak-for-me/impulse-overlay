//! The game's window messages as the host gets them.

use protocol::InputEvent;
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{ClientToScreen, ScreenToClient},
    UI::{
        Input::{
            KeyboardAndMouse::{VK_LBUTTON, VK_MBUTTON, VK_RBUTTON, VK_XBUTTON1, VK_XBUTTON2},
            Pointer::{GetPointerInfo, POINTER_INFO},
        },
        WindowsAndMessaging::*,
    },
};

pub fn is_input(message: u32) -> bool {
    matches!(message, WM_KEYFIRST..=WM_KEYLAST | WM_MOUSEFIRST..=WM_MOUSELAST) || is_pointer(message)
}

/// A game may ask for its mouse as a pointer (`EnableMouseInPointer`, as Unity 6 does): then no mouse message comes at all. All of
/// them, though the host needs only a few: Unity reads the buttons out of `WM_POINTERCAPTURECHANGED` too.
pub fn is_pointer(message: u32) -> bool {
    matches!(message, WM_POINTERUPDATE..=WM_POINTERHWHEEL)
}

/// `None` for what has no place in the host's terms.
pub fn event(message: &MSG, surface: HWND, frame: (u32, u32)) -> Option<InputEvent> {
    let (id, wparam, lparam) = (message.message, message.wParam.0 as u64, message.lParam.0 as u64);
    let event = InputEvent { message: single(id), wparam, lparam };
    if id <= WM_KEYLAST {
        return Some(event);
    }
    let (id, wparam, on_screen) = if is_pointer(id) {
        let mut info = POINTER_INFO::default();
        // SAFETY: the pointer of the message at hand.
        unsafe { GetPointerInfo(low(wparam), &mut info) }.ok()?;
        let (id, wparam) = mouse(id, wparam, info.pointerFlags.0, info.ButtonChangeType.0, info.dwKeyStates)?;
        (id, wparam, true)
    } else {
        (event.message, wparam, matches!(id, WM_MOUSEWHEEL | WM_MOUSEHWHEEL))
    };
    let [x, y] = event.point();
    let mut at = POINT { x, y };
    let mut area = RECT::default();
    // SAFETY: plain calls; a window that is gone makes them fail.
    unsafe {
        if !on_screen && message.hwnd != surface {
            ClientToScreen(message.hwnd, &mut at).ok().ok()?;
        }
        if on_screen || message.hwnd != surface {
            ScreenToClient(surface, &mut at).ok().ok()?;
        }
        GetClientRect(surface, &mut area).ok()?;
    }
    let place = [scaled(at.x, area.right, frame.0)?, scaled(at.y, area.bottom, frame.1)?];
    Some(InputEvent { message: id, wparam, lparam }.at(place))
}

/// The class of the game's window decides whether a second press comes as a double click, and the host does not know it.
fn single(message: u32) -> u32 {
    match message {
        WM_LBUTTONDBLCLK => WM_LBUTTONDOWN,
        WM_RBUTTONDBLCLK => WM_RBUTTONDOWN,
        WM_MBUTTONDBLCLK => WM_MBUTTONDOWN,
        WM_XBUTTONDBLCLK => WM_XBUTTONDOWN,
        _ => message,
    }
}

/// The key or button an event lets go of.
pub fn released(event: &InputEvent) -> Option<u8> {
    let key = match event.message {
        WM_KEYUP | WM_SYSKEYUP => return Some(event.wparam as u8),
        WM_LBUTTONUP => VK_LBUTTON,
        WM_RBUTTONUP => VK_RBUTTON,
        WM_MBUTTONUP => VK_MBUTTON,
        WM_XBUTTONUP if high(event.wparam) == 1 => VK_XBUTTON1,
        WM_XBUTTONUP => VK_XBUTTON2,
        _ => return None,
    };
    Some(key.0 as u8)
}

/// A pointer's message in the mouse's terms: its number and `wparam`. `change` is a `POINTER_BUTTON_CHANGE_TYPE`.
fn mouse(message: u32, wparam: u64, flags: u32, change: i32, modifiers: u32) -> Option<(u32, u64)> {
    /// `POINTER_FLAG_*BUTTON` to `MK_*`: left, right, middle and the two side ones.
    const BUTTONS: [(u32, u32); 5] = [(0x10, 0x1), (0x20, 0x2), (0x40, 0x10), (0x80, 0x20), (0x100, 0x40)];
    // Shift and Ctrl have the same bits in both.
    let keys = BUTTONS.iter().filter(|(flag, _)| flags & flag != 0).fold(modifiers & 0xc, |keys, (_, key)| keys | key) as u64;
    let wheel = keys | (high(wparam) as u64) << 16;
    match message {
        WM_POINTERWHEEL => return Some((WM_MOUSEWHEEL, wheel)),
        WM_POINTERHWHEEL => return Some((WM_MOUSEHWHEEL, wheel)),
        WM_POINTERUPDATE | WM_POINTERDOWN | WM_POINTERUP => {}
        _ => return None,
    }
    Some(match change {
        0 => (WM_MOUSEMOVE, keys),
        1 => (WM_LBUTTONDOWN, keys),
        2 => (WM_LBUTTONUP, keys),
        3 => (WM_RBUTTONDOWN, keys),
        4 => (WM_RBUTTONUP, keys),
        5 => (WM_MBUTTONDOWN, keys),
        6 => (WM_MBUTTONUP, keys),
        7 => (WM_XBUTTONDOWN, keys | 1 << 16),
        8 => (WM_XBUTTONUP, keys | 1 << 16),
        9 => (WM_XBUTTONDOWN, keys | 2 << 16),
        10 => (WM_XBUTTONUP, keys | 2 << 16),
        _ => return None,
    })
}

/// A game may draw a frame of another size than its window.
fn scaled(at: i32, window: i32, frame: u32) -> Option<i32> {
    (at as i64 * frame as i64).checked_div(window as i64)?.try_into().ok()
}

fn low(value: u64) -> u32 {
    value as u32 & 0xffff
}

fn high(value: u64) -> u32 {
    value as u32 >> 16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pointer_reads_as_a_mouse() {
        // Left goes down with Ctrl, right joins as a plain update, left goes up.
        assert_eq!(mouse(WM_POINTERDOWN, 0, 0x10, 1, 8), Some((WM_LBUTTONDOWN, 0x9)));
        assert_eq!(mouse(WM_POINTERUPDATE, 0, 0x30, 3, 0), Some((WM_RBUTTONDOWN, 0x3)));
        assert_eq!(mouse(WM_POINTERUPDATE, 0, 0x20, 2, 0), Some((WM_LBUTTONUP, 0x2)));
        assert_eq!(mouse(WM_POINTERUP, 0, 0, 8, 0), Some((WM_XBUTTONUP, 1 << 16)));
        assert_eq!(mouse(WM_POINTERCAPTURECHANGED, 0, 0x10, 1, 0), None);
        assert_eq!(mouse(WM_POINTERWHEEL, 0xff88_0001, 0, 0, 4), Some((WM_MOUSEWHEEL, 0xff88_0004)));
    }

    /// Windows lets no one post these: only a real mouse shows more than this.
    #[test]
    fn no_pointer_message_is_left_to_the_game() {
        assert!((WM_POINTERUPDATE..=WM_POINTERHWHEEL).chain([WM_LBUTTONDOWN, WM_CHAR]).all(is_input));
        assert!(![WM_INPUT, WM_SETCURSOR, WM_NCLBUTTONDOWN].into_iter().any(is_input));
    }

    #[test]
    fn a_double_click_is_a_press() {
        assert_eq!([WM_LBUTTONDBLCLK, WM_XBUTTONDBLCLK, WM_LBUTTONUP].map(single), [WM_LBUTTONDOWN, WM_XBUTTONDOWN, WM_LBUTTONUP]);
    }

    #[test]
    fn a_place_in_a_stretched_frame() {
        assert_eq!(scaled(960, 1920, 1280), Some(640));
        assert_eq!(scaled(-10, 1920, 1920), Some(-10));
        assert_eq!(scaled(5, 0, 1920), None);
    }

    #[test]
    fn what_an_event_lets_go_of() {
        let event = |message, wparam| InputEvent { message, wparam, lparam: 0 };
        assert_eq!(released(&event(WM_KEYUP, 0x57)), Some(0x57));
        assert_eq!(released(&event(WM_XBUTTONUP, 2 << 16)), Some(6));
        assert_eq!(released(&event(WM_LBUTTONDOWN, 1)), None);
    }
}
