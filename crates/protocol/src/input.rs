//! The game's mouse and keyboard, while the host wants them.

use std::sync::atomic::{
    AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

use types::InputEvent;

/// More than a person makes while the host is busy; what does not fit is lost.
const EVENTS: u32 = 256;

#[repr(C)]
pub struct Input {
    // Written by the host.
    /// `KEYS` optionally with `PADS`, and `hiding`. Release on a key-up: what is held then is the game's.
    pub wanted: AtomicU32,
    /// Changes at least once a second while `wanted`: a host that hangs loses the input, and its picture hides.
    pub beat: AtomicU32,
    /// `IDC_*`, 0 for the arrow.
    pub cursor: AtomicU32,
    read: AtomicU32,

    // Written by the DLL.
    /// Once it is 0 the host forgets what was pressed: it may never see it go up.
    pub taken: AtomicU32,
    written: AtomicU32,
    events: [[AtomicU64; 3]; EVENTS as usize],
}

impl Input {
    pub const KEYS: u32 = 1;
    pub const PADS: u32 = 2;
    const HIDDEN: u32 = 8;

    /// The mouse button, by its virtual key, that the game's raw input does not tell of. 0 for none.
    pub fn hiding(wanted: u32, button: u8) -> u32 {
        wanted & !(0xff << Self::HIDDEN) | u32::from(button) << Self::HIDDEN
    }

    pub fn hidden(wanted: u32) -> u8 {
        (wanted >> Self::HIDDEN) as u8
    }

    /// By the DLL. False when the host does not keep up.
    pub fn push(&self, event: InputEvent) -> bool {
        let written = self.written.load(Relaxed);
        if written.wrapping_sub(self.read.load(Acquire)) >= EVENTS {
            return false;
        }
        for (cell, value) in self.cell(written).iter().zip([event.message.into(), event.wparam, event.lparam]) {
            cell.store(value, Relaxed);
        }
        self.written.store(written.wrapping_add(1), Release);
        true
    }

    /// By the host.
    pub fn pop(&self) -> Option<InputEvent> {
        let read = self.read.load(Relaxed);
        if read == self.written.load(Acquire) {
            return None;
        }
        let [message, wparam, lparam] = self.cell(read).each_ref().map(|cell| cell.load(Relaxed));
        self.read.store(read.wrapping_add(1), Release);
        Some(InputEvent { message: message as u32, wparam, lparam })
    }

    fn cell(&self, index: u32) -> &[AtomicU64; 3] {
        &self.events[(index % EVENTS) as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_come_in_order_and_a_full_ring_takes_no_more() {
        // SAFETY: zeroed atomics are valid.
        let input: Box<Input> = unsafe { Box::new(std::mem::zeroed()) };
        let event = |n: u32| InputEvent { message: n, wparam: u64::MAX - n as u64, lparam: n as u64 };
        for round in 0..3 {
            assert!((0..EVENTS).all(|n| input.push(event(round * EVENTS + n))));
            assert!(!input.push(event(0)));
            assert!((0..EVENTS).all(|n| input.pop() == Some(event(round * EVENTS + n))));
            assert_eq!(input.pop(), None);
        }
    }

    #[test]
    fn a_hidden_button_and_the_taken_input_do_not_change_each_other() {
        let taken = Input::KEYS | Input::PADS;
        let both = Input::hiding(taken, 6);
        assert_eq!((both & taken, Input::hidden(both)), (taken, 6));
        assert_eq!(Input::hiding(both, 0), taken);
    }
}
