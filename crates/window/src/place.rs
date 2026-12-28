//! A window of the app near a game's: this crate's own, or one the app draws itself. Call on the window's thread.

use windows::Win32::{
    Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM},
    Graphics::{
        Dwm::{DWM_CLOAKED_APP, DWMWA_CLOAK, DWMWA_CLOAKED, DwmGetWindowAttribute, DwmSetWindowAttribute},
        Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    },
    System::Threading::{AttachThreadInput, GetCurrentThreadId},
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, SendInput},
        WindowsAndMessaging::{
            GW_HWNDPREV, GWL_EXSTYLE, GetForegroundWindow, GetLayeredWindowAttributes, GetWindow, GetWindowLongW, GetWindowThreadProcessId,
            HWND_NOTOPMOST, HWND_TOPMOST, IsIconic, IsWindowVisible, LWA_ALPHA, SET_WINDOW_POS_FLAGS, SMTO_ABORTIFHUNG, SW_RESTORE,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SendMessageTimeoutW,
            SetForegroundWindow, SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowLongW, SetWindowPos, ShowWindowAsync,
            WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WINDOW_EX_STYLE, WM_NULL, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
        },
    },
};

pub use crate::game::area;
use crate::{Area, game::Aware};

/// Its whole area, and how many of its pixels Windows draws for one of an app.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Monitor {
    pub area: Area,
    pub scale: f32,
}

/// For the window in front to answer, in milliseconds.
const ANSWER: u32 = 200;

/// Clicks and keys go through `window` to what is under it, and it never takes the focus.
pub fn passive(window: HWND, on: bool) {
    let (before, through) = (style(window), WS_EX_TRANSPARENT | WS_EX_NOACTIVATE);
    // Only a layered window lets them through. It stays one: the app may have made it so.
    let style = if on { before | through | WS_EX_LAYERED } else { before & !through };
    // SAFETY: a window of ours.
    unsafe { SetWindowLongW(window, GWL_EXSTYLE, style.0 as i32) };
    if on && !before.contains(WS_EX_LAYERED) {
        // It shows nothing until it has an opacity.
        opacity(window, 255);
    }
}

/// Takes `window` off the screen while it goes on drawing, or puts it back. `false`: Windows did not, and the window is clear
/// instead, whatever opacity it had. Wine never does, though it may say so.
pub fn cloak(window: HWND, on: bool) -> bool {
    let (value, mut state) = (i32::from(on), 0_u32);
    let size = size_of::<u32>() as u32;
    // SAFETY: local values of the told size.
    unsafe {
        let _ = DwmSetWindowAttribute(window, DWMWA_CLOAK, (&raw const value).cast(), size);
        let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut state).cast(), size);
    }
    let cloaked = state & DWM_CLOAKED_APP != 0;
    if on && !cloaked {
        // SAFETY: a window of ours.
        unsafe { SetWindowLongW(window, GWL_EXSTYLE, (style(window) | WS_EX_LAYERED).0 as i32) };
        opacity(window, 0);
    } else if !on && clear(window) {
        opacity(window, 255);
    }
    cloaked == on
}

/// Screenshots, recordings and streams show what is behind `window` instead. Not before Windows 10 2004.
pub fn hide_from_capture(window: HWND, on: bool) {
    // SAFETY: a window of ours.
    let _ = unsafe { SetWindowDisplayAffinity(window, if on { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE }) };
}

fn clear(window: HWND) -> bool {
    let mut alpha = 255;
    // SAFETY: a local output; a window that is not layered fails the call.
    unsafe { GetLayeredWindowAttributes(window, None, Some(&mut alpha), None) }.is_ok() && alpha == 0
}

fn opacity(window: HWND, alpha: u8) {
    // SAFETY: a window of ours.
    let _ = unsafe { SetLayeredWindowAttributes(window, COLORREF(0), alpha, LWA_ALPHA) };
}

/// Moves `window` to `area`, in the order it is in. `false`: Windows refused.
pub fn at(window: HWND, area: Area) -> bool {
    set(window, None, area, SWP_NOZORDER)
}

/// Shows `window` at `area` without the focus: above all while the game or `window` is in front, else right above the game and
/// under what covers it. `false`: Windows refused, as when a window went meanwhile.
pub fn over(window: HWND, game: HWND, area: Area) -> bool {
    // SAFETY: no arguments.
    let front = unsafe { GetForegroundWindow() };
    if [window, game].contains(&front) { raise(window, area) } else { next_above(window, game, area) }
}

/// Shows `window` at `area` without the focus, right above the game and under what covers it. `false`: Windows refused.
pub fn upon(window: HWND, game: HWND, area: Area) -> bool {
    // SAFETY: no arguments.
    if unsafe { GetForegroundWindow() } == game { last_on_top(window, game, area) } else { next_above(window, game, area) }
}

/// Only a topmost window of another app may lie above the one in front: ours is the last of them.
pub(crate) fn last_on_top(window: HWND, game: HWND, area: Area) -> bool {
    // SAFETY: a plain query.
    let others = |&other: &HWND| other != window && style(other).contains(WS_EX_TOPMOST) && unsafe { IsWindowVisible(other) }.as_bool();
    raise(window, area) && all_above(game).find(others).is_none_or(|other| set(window, Some(other), area, SWP_SHOWWINDOW))
}

pub(crate) fn raise(window: HWND, area: Area) -> bool {
    set(window, Some(HWND_TOPMOST), area, SWP_SHOWWINDOW)
}

fn next_above(window: HWND, game: HWND, area: Area) -> bool {
    let set = |after, flags| set(window, Some(after), area, flags);
    // Windows does not make one topmost by its place alone.
    let topmost = style(game).contains(WS_EX_TOPMOST);
    let first = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
    if style(window).contains(WS_EX_TOPMOST) != topmost {
        set(first, SWP_NOMOVE | SWP_NOSIZE);
    }
    match above(game) {
        Some(above) if above == window => set(first, SWP_SHOWWINDOW | SWP_NOZORDER),
        above => set(above.unwrap_or(first), SWP_SHOWWINDOW),
    }
}

/// Out of the topmost windows and right behind `other`. Behind a topmost one that is where it lies already.
pub fn behind(window: HWND, other: Option<HWND>) {
    let after = |after| {
        // SAFETY: a window of ours; one of others gone meanwhile fails the call.
        let _ = unsafe { SetWindowPos(window, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
    };
    after(HWND_NOTOPMOST);
    // Behind a topmost one it would become topmost itself.
    if let Some(other) = other.filter(|&other| !style(other).contains(WS_EX_TOPMOST)) {
        after(other);
    }
}

/// The one `window` is on, or the nearest.
pub fn monitor(window: HWND) -> Option<Monitor> {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let (mut dpi, mut same) = (0, 0);
    let _aware = Aware::new();
    // SAFETY: local outputs, one of a told size.
    unsafe {
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info).ok().ok()?;
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut same).ok()?;
    }
    let RECT { left, top, right, bottom } = info.rcMonitor;
    let area = Area { left, top, width: (right - left) as u32, height: (bottom - top) as u32 };
    Some(Monitor { area, scale: dpi as f32 / 96. })
}

fn set(window: HWND, after: Option<HWND>, Area { left, top, width, height }: Area, flags: SET_WINDOW_POS_FLAGS) -> bool {
    let _aware = Aware::new();
    // Without the second flag Windows may leave a background app's window under the game and still answer that all went well.
    let flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER | flags;
    // SAFETY: a window of ours; one of others gone meanwhile fails the call.
    unsafe { SetWindowPos(window, after, left, top, width as i32, height as i32, flags) }.is_ok()
}

/// The next window that shows. Between lie hidden ones of Windows, and behind one of them ours would leave the topmost.
pub(crate) fn above(window: HWND) -> Option<HWND> {
    // SAFETY: a plain query.
    all_above(window).find(|window| unsafe { IsWindowVisible(*window) }.as_bool())
}

/// The nearest first. Bounded: the order may change under the walk.
pub(crate) fn all_above(window: HWND) -> impl Iterator<Item = HWND> {
    // SAFETY: a plain query.
    let next = |window: &HWND| unsafe { GetWindow(*window, GW_HWNDPREV) }.ok();
    std::iter::successors(next(&window), next).take(10_000)
}

/// Gives `window` the focus. `false`: Windows refused.
pub fn focus(window: HWND) -> bool {
    // SAFETY: plain calls; the two threads' input is parted again before the return.
    unsafe {
        // Only who had the last input may take the front, and a key seen by a hook is not ours. An empty one of our own is.
        SendInput(&[INPUT { r#type: INPUT_MOUSE, ..Default::default() }], size_of::<INPUT>() as i32);
        if !SetForegroundWindow(window).as_bool() {
            let front = GetForegroundWindow();
            let (ours, theirs) = (GetCurrentThreadId(), GetWindowThreadProcessId(front, None));
            // Attached to a thread that hangs, the second call would hang with it.
            let answers = SendMessageTimeoutW(front, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, ANSWER, None).0 != 0;
            if answers && theirs != ours && AttachThreadInput(ours, theirs, true).as_bool() {
                let _ = SetForegroundWindow(window);
                let _ = AttachThreadInput(ours, theirs, false);
            }
        }
        GetForegroundWindow() == window
    }
}

/// Gives the focus back to the game, which may have minimized itself without it.
pub fn give_back(game: HWND) {
    // SAFETY: plain calls; a window gone meanwhile fails them.
    unsafe {
        if IsIconic(game).as_bool() {
            // Never waits for a game that hangs.
            let _ = ShowWindowAsync(game, SW_RESTORE);
        }
        let _ = SetForegroundWindow(game);
    }
}

fn style(window: HWND) -> WINDOW_EX_STYLE {
    // SAFETY: any handle is a valid question.
    WINDOW_EX_STYLE(unsafe { GetWindowLongW(window, GWL_EXSTYLE) } as u32)
}
