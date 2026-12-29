//! The mouse button the host hides from the game. A hook of the host's takes its messages, but raw input goes past any hook.

use std::sync::atomic::{
    AtomicU16,
    Ordering::{AcqRel, Relaxed},
};

use windows::Win32::UI::Input::{RAWMOUSE, RIM_TYPEMOUSE};

use super::release::BUTTONS;

static HIDDEN: Hidden = Hidden { now: AtomicU16::new(0), gone: AtomicU16::new(0) };

/// As `RI_MOUSE_*_DOWN`.
struct Hidden {
    now: AtomicU16,
    /// Went down unseen by the game, so their releases are not for it either.
    gone: AtomicU16,
}

impl Hidden {
    fn any(&self) -> bool {
        self.now.load(Relaxed) | self.gone.load(Relaxed) != 0
    }

    /// What the game sees of a packet's `usButtonFlags`.
    fn sift(&self, flags: u16) -> u16 {
        let now = self.now.load(Relaxed);
        let down = flags & now;
        // The game read no release meanwhile, as in another app: this press is its own.
        self.gone.fetch_and(!(flags & !now), AcqRel);
        let up = flags & (self.gone.fetch_or(down, AcqRel) | down) << 1;
        self.gone.fetch_and(!(up >> 1), AcqRel);
        flags & !(down | up)
    }
}

/// By its virtual key, 0 for none.
pub fn hide(key: u8) {
    let up = BUTTONS.iter().find(|(button, _)| *button == key.into()).map_or(0, |(_, up)| *up);
    HIDDEN.now.store(up >> 1, Relaxed);
}

pub fn hides() -> bool {
    HIDDEN.any()
}

/// # Safety
/// `packet` is one Windows has just written, `header` its header's size.
pub unsafe fn sift(packet: *mut u8, header: usize) {
    // SAFETY: the kind comes first, and a mouse's packet has a whole `RAWMOUSE`.
    unsafe {
        if packet.cast::<u32>().read_unaligned() == RIM_TYPEMOUSE.0 {
            let flags = &raw mut (*packet.add(header).cast::<RAWMOUSE>()).Anonymous.Anonymous.usButtonFlags;
            flags.write_unaligned(HIDDEN.sift(flags.read_unaligned()));
        }
    }
}

#[test]
fn a_hidden_button_goes_with_its_release_and_one_held_before_comes_up() {
    let hidden = Hidden { now: AtomicU16::new(0), gone: AtomicU16::new(0) };
    // The right one is held as the hiding begins.
    assert_eq!(hidden.sift(0x4), 0x4);
    hidden.now.store(0x4, Relaxed);
    assert_eq!(hidden.sift(0x8), 0x8);
    // With a left press in one packet, then with the wheel.
    assert_eq!(hidden.sift(0x4 | 0x1), 0x1);
    hidden.now.store(0, Relaxed);
    assert!(hidden.any());
    assert_eq!(hidden.sift(0x8 | 0x400), 0x400);
    assert!(!hidden.any());
    assert_eq!([hidden.sift(0x4), hidden.sift(0x8)], [0x4, 0x8]);
    hidden.gone.store(0x4, Relaxed);
    assert_eq!([hidden.sift(0x4), hidden.sift(0x8)], [0x4, 0x8]);
}

#[test]
fn it_is_found_in_a_mouse_packet_and_no_other() {
    use windows::Win32::UI::Input::{RAWINPUT, RAWINPUTHEADER, RIM_TYPEKEYBOARD};
    let pass = |kind, flags| {
        let mut packet = RAWINPUT::default();
        packet.header.dwType = kind;
        packet.data.mouse.Anonymous.Anonymous.usButtonFlags = flags;
        // SAFETY: a whole packet, and any numbers are a mouse's.
        unsafe {
            sift((&raw mut packet).cast(), size_of::<RAWINPUTHEADER>());
            packet.data.mouse.Anonymous.Anonymous.usButtonFlags
        }
    };
    hide(2);
    assert!(hides());
    assert_eq!([(RIM_TYPEKEYBOARD.0, 0x4), (0, 0x5)].map(|(kind, flags)| pass(kind, flags)), [0x4, 0x1]);
    hide(0);
    assert_eq!(pass(0, 0x8), 0);
    assert!(!hides());
}
