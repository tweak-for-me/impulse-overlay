//! "Is it down?": nothing is, for the game.

use std::sync::{OnceLock, atomic::Ordering::Acquire};

use windows::{
    Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetKeyState},
    core::BOOL,
};

use super::TAKEN;
use crate::{error::Result, process::detour::detour};

type KeyState = unsafe extern "system" fn(i32) -> i16;
type KeyboardState = unsafe extern "system" fn(*mut [u8; 256]) -> BOOL;

static ASYNC_KEY_STATE: OnceLock<KeyState> = OnceLock::new();
static KEY_STATE: OnceLock<KeyState> = OnceLock::new();
static KEYBOARD_STATE: OnceLock<KeyboardState> = OnceLock::new();

pub fn install() -> Result<()> {
    detour("user32.dll", c"GetAsyncKeyState", async_key_state as KeyState, &ASYNC_KEY_STATE)?;
    detour("user32.dll", c"GetKeyState", key_state as KeyState, &KEY_STATE)?;
    detour("user32.dll", c"GetKeyboardState", keyboard_state as KeyboardState, &KEYBOARD_STATE)
}

/// By this thread's messages or, for a window in `front`, by the keyboard: a game with raw input alone may have no such messages.
/// Not while it is taken.
pub fn held(front: bool) -> [bool; 256] {
    // SAFETY: plain queries.
    std::array::from_fn(|key| unsafe { GetKeyState(key as i32) < 0 || front && GetAsyncKeyState(key as i32) < 0 })
}

/// What was pressed meanwhile: `GetAsyncKeyState` would tell the game of it at the first question.
pub fn forget() {
    for key in 0..256 {
        // SAFETY: a plain query.
        unsafe { GetAsyncKeyState(key) };
    }
}

unsafe extern "system" fn async_key_state(key: i32) -> i16 {
    // SAFETY: the game's own argument.
    ASYNC_KEY_STATE.get().filter(|_| !TAKEN.load(Acquire)).map_or(0, |original| unsafe { original(key) })
}

unsafe extern "system" fn key_state(key: i32) -> i16 {
    // SAFETY: the game's own argument.
    KEY_STATE.get().filter(|_| !TAKEN.load(Acquire)).map_or(0, |original| unsafe { original(key) })
}

unsafe extern "system" fn keyboard_state(keys: *mut [u8; 256]) -> BOOL {
    let Some(original) = KEYBOARD_STATE.get() else { return BOOL(0) };
    // SAFETY: the game's own argument, filled by Windows first: a bad pointer fails there.
    unsafe {
        let answer = original(keys);
        if answer.as_bool() && TAKEN.load(Acquire) {
            keys.write_bytes(0, 1);
        }
        answer
    }
}
