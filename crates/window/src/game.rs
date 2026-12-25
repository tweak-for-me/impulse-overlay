//! A game by its window: which one, where, in front or not. Asked anew each time, and Windows wakes the thread at a change.

#[cfg(test)]
mod tests;

use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use windows::{
    Wdk::Graphics::Direct3D::{
        D3DKMT_CHECKVIDPNEXCLUSIVEOWNERSHIP, D3DKMT_CLOSEADAPTER, D3DKMT_OPENADAPTERFROMGDIDISPLAYNAME, D3DKMTCheckVidPnExclusiveOwnership,
        D3DKMTCloseAdapter, D3DKMTOpenAdapterFromGdiDisplayName,
    },
    Win32::{
        Foundation::{HWND, LPARAM, NTSTATUS, POINT, RECT, STATUS_SUCCESS},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::{ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow},
        },
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            HiDpi::{DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
            WindowsAndMessaging::{
                EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, EnumWindows, GUI_INMOVESIZE,
                GUITHREADINFO, GW_OWNER, GetClientRect, GetForegroundWindow, GetGUIThreadInfo, GetWindow, GetWindowPlacement,
                GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible, WINDOWPLACEMENT, WINEVENT_OUTOFCONTEXT,
            },
        },
    },
    core::BOOL,
};

use crate::Result;

/// The answer about a monitor that another process owns.
const STATUS_GRAPHICS_PRESENT_OCCLUDED: NTSTATUS = NTSTATUS(0xC01E_0006_u32 as i32);

/// A rectangle on the screen, in its pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

/// For how long the largest window is taken for the largest.
const PICK: Duration = Duration::from_millis(500);

/// Belongs to a thread that takes its messages: a change of the game's window comes among them.
pub struct Game {
    pid: u32,
    window: Cell<HWND>,
    /// When it was found to be the largest. `None`: it was given.
    picked: Cell<Option<Instant>>,
    _events: [Events; 2],
}

impl Game {
    /// The largest window of a process, also one it opens later.
    pub fn of(pid: u32) -> Result<Self> {
        Self::new(pid, HWND::default(), Some(Instant::now()))
    }

    /// This window alone, of a process that has several.
    pub fn at(window: HWND) -> Result<Self> {
        Self::new(owner(window), window, None)
    }

    fn new(pid: u32, window: HWND, picked: Option<Instant>) -> Result<Self> {
        if pid == 0 {
            return Err("no such window".into());
        }
        let events = [
            // Also a window minimized, restored or dragged by its user.
            Events::new(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, 0)?,
            Events::new(EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, pid)?,
        ];
        Ok(Self { pid, window: Cell::new(window), picked: Cell::new(picked), _events: events })
    }

    /// How long its window may be left unasked. A game that moves its own is heard only among all moves of the mouse, and those
    /// would wake this thread a thousand times a second.
    pub(crate) fn beat(&self) -> Duration {
        let mut state = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        // SAFETY: a local output of a told size; any handle is a valid question.
        let known = unsafe { GetGUIThreadInfo(GetWindowThreadProcessId(self.window.get(), None), &mut state) }.is_ok();
        let dragged = known && state.flags.contains(GUI_INMOVESIZE);
        Duration::from_millis(if dragged { 4 } else { 250 })
    }

    /// `None`: closed or hidden, for now or for good. Whether the game still runs is for the app to know.
    pub fn window(&self) -> Option<HWND> {
        // A handle is given to another window once its own is gone.
        let shows = |window| owner(window) == self.pid && shows(window);
        let window = self.window.get();
        // A game that minimized itself stays the game.
        // SAFETY: any handle is a valid question.
        let old = |at: Instant| at.elapsed() > PICK && !unsafe { IsIconic(window) }.as_bool();
        if self.picked.get().is_some_and(|at| old(at) || !shows(window)) {
            self.window.set(largest(self.pid));
            self.picked.set(Some(Instant::now()));
        }
        Some(self.window.get()).filter(|&window| shows(window))
    }

    /// Where its frame is on the screen. `None` for a minimized one too.
    pub fn area(&self) -> Option<Area> {
        area(self.window()?)
    }

    pub fn in_front(&self) -> bool {
        // SAFETY: no arguments.
        self.window().is_some_and(|window| unsafe { GetForegroundWindow() } == window)
    }

    /// Whether some process owns the game's monitor alone: a window over the game is not seen then. `None`: Windows does not say.
    pub fn exclusive(&self) -> Option<bool> {
        let mut monitor = MONITORINFOEXW::default();
        monitor.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: the sizes are told and the outputs are local; the adapter is closed once.
        let status = unsafe {
            GetMonitorInfoW(MonitorFromWindow(self.window()?, MONITOR_DEFAULTTONEAREST), (&raw mut monitor).cast()).ok().ok()?;
            let mut open = D3DKMT_OPENADAPTERFROMGDIDISPLAYNAME { DeviceName: monitor.szDevice, ..Default::default() };
            D3DKMTOpenAdapterFromGdiDisplayName(&mut open).ok().ok()?;
            let source = D3DKMT_CHECKVIDPNEXCLUSIVEOWNERSHIP { hAdapter: open.hAdapter, VidPnSourceId: open.VidPnSourceId };
            let status = D3DKMTCheckVidPnExclusiveOwnership(&source);
            let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: open.hAdapter });
            status
        };
        match status {
            STATUS_SUCCESS => Some(false),
            STATUS_GRAPHICS_PRESENT_OCCLUDED => Some(true),
            _ => None,
        }
    }
}

/// Where the client area of `window` is on the screen. `None` for a minimized one.
pub fn area(window: HWND) -> Option<Area> {
    let (mut size, mut at) = (RECT::default(), POINT::default());
    let _aware = Aware::new();
    // SAFETY: local outputs; a window gone meanwhile fails the calls.
    let known =
        unsafe { !IsIconic(window).as_bool() && GetClientRect(window, &mut size).is_ok() && ClientToScreen(window, &mut at).as_bool() };
    let area = Area { left: at.x, top: at.y, width: size.right as u32, height: size.bottom as u32 };
    Some(area).filter(|area| known && area.width > 0 && area.height > 0)
}

/// One on another virtual desktop is cloaked, though it says it is visible.
fn shows(window: HWND) -> bool {
    let mut cloaked = 0_u32;
    // SAFETY: a local output of the told size; any handle is a valid question.
    unsafe {
        let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut cloaked).cast(), size_of::<u32>() as u32);
        IsWindowVisible(window).as_bool() && cloaked == 0
    }
}

/// 0 for a window that is gone.
fn owner(window: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: a local output; any handle is a valid question.
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    pid
}

/// Null without one.
fn largest(pid: u32) -> HWND {
    struct Found {
        pid: u32,
        window: HWND,
        size: i64,
    }
    unsafe extern "system" fn each(window: HWND, found: LPARAM) -> BOOL {
        // SAFETY: `found` is alive for the whole walk; the outputs are local.
        unsafe {
            let found = &mut *(found.0 as *mut Found);
            if owner(window) == found.pid && shows(window) && GetWindow(window, GW_OWNER).is_err() {
                let size = size(window);
                if size > found.size {
                    (found.window, found.size) = (window, size);
                }
            }
        }
        true.into()
    }
    let mut found = Found { pid, window: HWND::default(), size: 0 };
    // SAFETY: `found` outlives the walk, which is over on return.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&raw mut found as isize)) };
    found.window
}

/// In pixels; of a minimized one, once it is restored.
fn size(window: HWND) -> i64 {
    let mut place = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    let mut rect = RECT::default();
    // SAFETY: local outputs, one of a told size.
    unsafe {
        if IsIconic(window).as_bool() {
            let _ = GetWindowPlacement(window, &mut place);
            rect = place.rcNormalPosition;
        } else {
            let _ = GetWindowRect(window, &mut rect);
        }
    }
    i64::from(rect.right - rect.left) * i64::from(rect.bottom - rect.top)
}

/// Events of Windows on this thread. They only end its wait: what changed is asked anew.
struct Events(HWINEVENTHOOK);

impl Events {
    fn new(first: u32, last: u32, pid: u32) -> Result<Self> {
        unsafe extern "system" fn woken(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {}
        // SAFETY: the callback is ours and does nothing.
        let hook = unsafe { SetWinEventHook(first, last, None, Some(woken), pid, 0, WINEVENT_OUTOFCONTEXT) };
        if hook.is_invalid() { Err("Windows does not tell of the game's window".into()) } else { Ok(Self(hook)) }
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        // SAFETY: set on this thread, as `HWINEVENTHOOK` stays on it.
        let _ = unsafe { UnhookWinEvent(self.0) };
    }
}

/// Places in the screen's own pixels, whatever the app asked for.
pub(crate) struct Aware(DPI_AWARENESS_CONTEXT);

impl Aware {
    pub fn new() -> Self {
        // SAFETY: a constant of Windows.
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for Aware {
    fn drop(&mut self) {
        // SAFETY: what the thread had before.
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}
