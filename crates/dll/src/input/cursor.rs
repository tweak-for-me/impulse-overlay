//! The cursor: free and visible for the host, while the game goes on asking and telling as if it still had it.

use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use windows::{
    Win32::{
        Foundation::{HWND, POINT, RECT},
        System::Threading::GetCurrentThreadId,
        UI::WindowsAndMessaging::{
            CURSOR_SHOWING, CURSOR_SUPPRESSED, CURSORINFO, CURSORINFO_FLAGS, GCLP_HCURSOR, GetClipCursor, GetForegroundWindow,
            GetWindowThreadProcessId, HCURSOR, IDC_ARROW, LoadCursorW,
        },
    },
    core::{BOOL, PCWSTR},
};

use crate::{
    error::Result,
    process::{detour::detour, memory},
};

type Shape = unsafe extern "system" fn() -> HCURSOR;
type Info = unsafe extern "system" fn(*mut CURSORINFO) -> BOOL;
type GetClip = unsafe extern "system" fn(*mut RECT) -> BOOL;
type Capture = unsafe extern "system" fn(HWND) -> HWND;
type Captured = unsafe extern "system" fn() -> HWND;
type Release = unsafe extern "system" fn() -> BOOL;

static SHAPE: OnceLock<Shape> = OnceLock::new();
static INFO: OnceLock<Info> = OnceLock::new();
static GET_CLIP: OnceLock<GetClip> = OnceLock::new();
static CAPTURE: OnceLock<Capture> = OnceLock::new();
static CAPTURED: OnceLock<Captured> = OnceLock::new();
static RELEASE: OnceLock<Release> = OnceLock::new();

type GetPos = unsafe extern "system" fn(*mut POINT) -> BOOL;
type SetPos = unsafe extern "system" fn(i32, i32) -> BOOL;
type Clip = unsafe extern "system" fn(*const RECT) -> BOOL;
type Show = unsafe extern "system" fn(BOOL) -> i32;
type Set = unsafe extern "system" fn(HCURSOR) -> HCURSOR;

static GET_POS: OnceLock<GetPos> = OnceLock::new();
static SET_POS: OnceLock<SetPos> = OnceLock::new();
static CLIP: OnceLock<Clip> = OnceLock::new();
static SHOW: OnceLock<Show> = OnceLock::new();
static SET: OnceLock<Set> = OnceLock::new();

/// A game that hides the cursor every frame is this far below zero after minutes.
const STEPS: usize = 1 << 16;

/// As the game believes it to be, while the host has it. Never locked through a call of the real functions: another overlay's hook
/// there may ask for the cursor and come back to us, as the EA app's does.
static GAME: Mutex<Option<Game>> = Mutex::new(None);

#[derive(Clone, Copy)]
struct Game {
    /// The window's: shape and visibility belong to a thread.
    thread: u32,
    at: POINT,
    /// Put there by the game meanwhile.
    moved: bool,
    clip: Option<RECT>,
    capture: Option<HWND>,
    /// Hidden below zero.
    shown: i32,
    shape: HCURSOR,
    /// The window class's own shape: Windows shows it by itself on a move.
    class: usize,
}

// SAFETY: numbers and handles that serve any thread.
unsafe impl Send for Game {}

pub fn install() -> Result<()> {
    let _ = detour("user32.dll", c"GetCursor", shape as Shape, &SHAPE);
    let _ = detour("user32.dll", c"GetCursorInfo", info as Info, &INFO);
    let _ = detour("user32.dll", c"GetClipCursor", get_clip as GetClip, &GET_CLIP);
    let _ = detour("user32.dll", c"GetCapture", captured as Captured, &CAPTURED);
    let _ = detour("user32.dll", c"SetCapture", capture as Capture, &CAPTURE);
    let _ = detour("user32.dll", c"ReleaseCapture", release as Release, &RELEASE);
    detour("user32.dll", c"GetCursorPos", get_pos as GetPos, &GET_POS)?;
    detour("user32.dll", c"SetCursorPos", set_pos as SetPos, &SET_POS)?;
    detour("user32.dll", c"ClipCursor", clip as Clip, &CLIP)?;
    detour("user32.dll", c"ShowCursor", show_cursor as Show, &SHOW)?;
    detour("user32.dll", c"SetCursor", set as Set, &SET)
}

/// On the window's thread.
pub fn take(window: HWND, shape: u32) {
    // SAFETY: plain calls.
    let (thread, front) = unsafe { (GetCurrentThreadId(), GetForegroundWindow() == window) };
    // Still there when the game hung through the last return.
    if game().is_some_and(|game| game.thread == thread) {
        show(window, shape);
        return;
    }
    let mut at = POINT::default();
    let _ = real_pos(&mut at);
    // In the background the clip is another program's.
    let clip = front.then(clipped).flatten();
    if front {
        let _ = real_clip(None);
    }
    let shown = real_show(true) - 1;
    count_to(shown.max(0));
    let (class, shape) = show(window, shape);
    let capture = if front && CAPTURED.get().is_some() && RELEASE.get().is_some() {
        // SAFETY: on the window thread. SetCapture may synchronously notify the previous window.
        CAPTURE.get().map(|original| unsafe { original(window) })
    } else {
        None
    };
    *game() = Some(Game { thread, at, moved: false, clip, capture, shown, shape, class });
}

/// On the window's thread: a shape of the host's. The class's and the thread's before it.
pub fn show(window: HWND, shape: u32) -> (usize, HCURSOR) {
    let shape = load(shape);
    (set_class(window, shape.0 as isize), real_set(shape))
}

fn set_class(window: HWND, shape: isize) -> usize {
    use windows::Win32::UI::WindowsAndMessaging as api;
    // SAFETY: the game's own window; a cursor is a number.
    unsafe {
        #[cfg(target_pointer_width = "64")]
        return api::SetClassLongPtrW(window, GCLP_HCURSOR, shape);
        #[cfg(target_pointer_width = "32")]
        return api::SetClassLongW(window, GCLP_HCURSOR, shape as i32) as usize;
    }
}

/// The window's thread is gone, and with it what only it could give back.
pub fn forget() {
    *game() = None;
}

/// On the window's thread.
pub fn give_back(window: HWND) {
    let Some(game) = *self::game() else { return };
    // SAFETY: plain calls.
    let front = unsafe {
        set_class(window, game.class as isize);
        GetForegroundWindow() == window
    };
    count_to(game.shown);
    real_set(game.shape);
    if front {
        // A hidden cursor steers a camera by its moves: found elsewhere, it would turn it.
        if game.moved || game.shown < 0 || game.shape.is_invalid() {
            let _ = real_move(game.at.x, game.at.y);
        }
        let _ = real_clip(game.clip.as_ref());
    }
    // What another thread has asked for meanwhile comes after.
    let late = self::game().take();
    if front && let Some(late) = late {
        if late.at != game.at {
            let _ = real_move(late.at.x, late.at.y);
        }
        if late.clip != game.clip {
            let _ = real_clip(late.clip.as_ref());
        }
    }
    if let Some(previous) = game.capture {
        // SAFETY: never reclaim capture from another window after a focus change.
        unsafe {
            if CAPTURED.get().is_some_and(|get| get() == window) {
                if front && GetWindowThreadProcessId(previous, None) == game.thread {
                    let _ = CAPTURE.get().map(|set| set(previous));
                } else if let Some(release) = RELEASE.get() {
                    let _ = release();
                }
            }
        }
    }
}

/// Exactly: the game's next single hide or show has to do.
fn count_to(goal: i32) {
    let mut now = real_show(true);
    for _ in 0..STEPS {
        if now == goal {
            break;
        }
        now = real_show(now < goal);
    }
}

fn clipped() -> Option<RECT> {
    let mut area = RECT::default();
    // SAFETY: a plain query.
    unsafe { GetClipCursor(&mut area) }.is_ok().then_some(area)
}

fn load(shape: u32) -> HCURSOR {
    let name = if shape == 0 { IDC_ARROW } else { PCWSTR((shape & 0xffff) as usize as *const u16) };
    // SAFETY: a system cursor by its number.
    unsafe { LoadCursorW(None, name).or_else(|_| LoadCursorW(None, IDC_ARROW)) }.unwrap_or_default()
}

fn game() -> MutexGuard<'static, Option<Game>> {
    GAME.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `at`: a place for the answer, the game's or ours.
fn real_pos(at: *mut POINT) -> BOOL {
    // SAFETY: Windows checks the place.
    GET_POS.get().map_or(BOOL(0), |original| unsafe { original(at) })
}

fn real_move(x: i32, y: i32) -> BOOL {
    // SAFETY: a plain call.
    SET_POS.get().map_or(BOOL(0), |original| unsafe { original(x, y) })
}

fn real_clip(area: Option<&RECT>) -> BOOL {
    // SAFETY: a live rectangle or null.
    CLIP.get().map_or(BOOL(0), |original| unsafe { original(area.map_or(std::ptr::null(), |area| area)) })
}

fn real_show(show: bool) -> i32 {
    // SAFETY: a plain call.
    SHOW.get().map_or(0, |original| unsafe { original(show.into()) })
}

fn real_set(shape: HCURSOR) -> HCURSOR {
    // SAFETY: a cursor of Windows' or the game's.
    SET.get().map_or(shape, |original| unsafe { original(shape) })
}

unsafe extern "system" fn captured() -> HWND {
    if let Some(window) = of_this_thread(&mut game()).and_then(|game| game.capture) {
        return window;
    }
    // SAFETY: a plain query.
    CAPTURED.get().map_or(HWND::default(), |original| unsafe { original() })
}

unsafe extern "system" fn capture(window: HWND) -> HWND {
    if let Some(saved) = of_this_thread(&mut game()).and_then(|game| game.capture.as_mut()) {
        return std::mem::replace(saved, window);
    }
    // SAFETY: the game's argument.
    CAPTURE.get().map_or(HWND::default(), |original| unsafe { original(window) })
}

unsafe extern "system" fn release() -> BOOL {
    if let Some(saved) = of_this_thread(&mut game()).and_then(|game| game.capture.as_mut()) {
        *saved = HWND::default();
        return BOOL(1);
    }
    // SAFETY: the original call on the caller's thread.
    RELEASE.get().map_or(BOOL(0), |original| unsafe { original() })
}

unsafe extern "system" fn shape() -> HCURSOR {
    if let Some(game) = of_this_thread(&mut game()) {
        return game.shape;
    }
    // SAFETY: a plain query.
    SHAPE.get().map_or(HCURSOR::default(), |original| unsafe { original() })
}

unsafe extern "system" fn info(out: *mut CURSORINFO) -> BOOL {
    // SAFETY: Windows checks the caller's structure and its size first.
    let ok = INFO.get().map_or(BOOL(0), |original| unsafe { original(out) });
    if ok.as_bool()
        && let Some(game) = *game()
        && let Some(flags) = memory::read_u32(out as usize + std::mem::offset_of!(CURSORINFO, flags))
    {
        let shown = if game.shown >= 0 && flags & CURSOR_SUPPRESSED.0 == 0 { CURSOR_SHOWING.0 } else { 0 };
        // SAFETY: the output Windows just filled, preserving CURSOR_SUPPRESSED.
        unsafe {
            (*out).flags = CURSORINFO_FLAGS((flags & !CURSOR_SHOWING.0) | shown);
            (*out).hCursor = game.shape;
            (*out).ptScreenPos = game.at;
        }
    }
    ok
}

unsafe extern "system" fn get_clip(out: *mut RECT) -> BOOL {
    // SAFETY: Windows checks the caller's rectangle.
    let ok = GET_CLIP.get().map_or(BOOL(0), |original| unsafe { original(out) });
    if ok.as_bool()
        && let Some(clip) = game().and_then(|game| game.clip)
    {
        // SAFETY: the output Windows just filled.
        unsafe { out.write_unaligned(clip) };
    }
    ok
}

unsafe extern "system" fn get_pos(at: *mut POINT) -> BOOL {
    // Windows fills it first: a bad pointer fails there.
    let answer = real_pos(at);
    if answer.as_bool()
        && let Some(game) = *game()
    {
        // SAFETY: just written to.
        unsafe { *at = game.at };
    }
    answer
}

unsafe extern "system" fn set_pos(x: i32, y: i32) -> BOOL {
    if let Some(game) = game().as_mut() {
        (game.at, game.moved) = (POINT { x, y }, true);
        return BOOL(1);
    }
    real_move(x, y)
}

unsafe extern "system" fn clip(area: *const RECT) -> BOOL {
    if let Some(game) = game().as_mut() {
        if area.is_null() {
            game.clip = None;
        } else {
            let mut rect = [0; size_of::<RECT>()];
            if memory::bytes(area as usize, &mut rect).is_none() {
                return BOOL(0);
            }
            // SAFETY: a RECT is four integers.
            game.clip = Some(unsafe { rect.as_ptr().cast::<RECT>().read_unaligned() });
        }
        return BOOL(1);
    }
    // SAFETY: let Windows validate the original argument.
    CLIP.get().map_or(BOOL(0), |original| unsafe { original(area) })
}

unsafe extern "system" fn show_cursor(show: BOOL) -> i32 {
    if let Some(game) = of_this_thread(&mut game()) {
        game.shown = game.shown.saturating_add(if show.as_bool() { 1 } else { -1 });
        return game.shown;
    }
    real_show(show.as_bool())
}

unsafe extern "system" fn set(shape: HCURSOR) -> HCURSOR {
    if let Some(game) = of_this_thread(&mut game()) {
        return std::mem::replace(&mut game.shape, shape);
    }
    real_set(shape)
}

fn of_this_thread(game: &mut Option<Game>) -> Option<&mut Game> {
    // SAFETY: a plain query.
    game.as_mut().filter(|game| game.thread == unsafe { GetCurrentThreadId() })
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        sync::{
            atomic::{AtomicI32, Ordering::SeqCst},
            mpsc::channel,
        },
        time::Duration,
    };

    use super::*;

    fn everything() {
        let (mut at, mut area) = (POINT::default(), RECT::default());
        let mut about = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        // SAFETY: outputs of the types asked for.
        unsafe {
            let _ = (shape(), info(&mut about), get_clip(&mut area), get_pos(&mut at), captured());
            let _ = (show_cursor(true.into()), show_cursor(false.into()));
            let _ = (set_pos(1, 2), clip(&area), set(HCURSOR::default()));
        }
    }

    /// From inside of ours.
    fn asks() {
        thread_local!(static ASKING: Cell<bool> = const { Cell::new(false) });
        if !ASKING.replace(true) {
            everything();
            ASKING.set(false);
        }
    }

    macro_rules! theirs {
        ($($slot:ident = fn($($name:ident: $type:ty),*) -> $answer:ty { $value:expr })*) => {
            $({
                unsafe extern "system" fn theirs($($name: $type),*) -> $answer {
                    asks();
                    $value
                }
                let _ = $slot.set(theirs);
            })*
        };
    }

    #[test]
    fn another_overlays_hook_may_ask_for_the_cursor_from_inside_of_ours() {
        fn count(by: i32) -> i32 {
            static SHOWN: AtomicI32 = AtomicI32::new(0);
            SHOWN.fetch_add(by, SeqCst) + by
        }
        theirs! {
            SHAPE = fn() -> HCURSOR { HCURSOR::default() }
            INFO = fn(_out: *mut CURSORINFO) -> BOOL { true.into() }
            GET_CLIP = fn(_out: *mut RECT) -> BOOL { true.into() }
            CAPTURED = fn() -> HWND { HWND::default() }
            GET_POS = fn(_at: *mut POINT) -> BOOL { true.into() }
            SET_POS = fn(_x: i32, _y: i32) -> BOOL { true.into() }
            CLIP = fn(_area: *const RECT) -> BOOL { true.into() }
            SHOW = fn(show: BOOL) -> i32 { count(if show.as_bool() { 1 } else { -1 }) }
            SET = fn(shape: HCURSOR) -> HCURSOR { shape }
        }
        let (done, waits) = channel();
        std::thread::spawn(move || {
            everything();
            take(HWND::default(), 0);
            everything();
            give_back(HWND::default());
            everything();
            done.send(())
        });
        assert!(waits.recv_timeout(Duration::from_secs(10)).is_ok(), "waits for itself");
        assert!(game().is_none());
    }
}
