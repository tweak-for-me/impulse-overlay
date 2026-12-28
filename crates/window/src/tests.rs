//! With windows past the screen's edge that never take the focus: nothing of it is seen.

use std::{
    sync::{Mutex, MutexGuard, PoisonError, mpsc},
    thread::JoinHandle,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, WPARAM},
        System::Threading::GetCurrentThreadId,
        UI::{Controls::WM_MOUSELEAVE, WindowsAndMessaging::*},
    },
    core::w,
};

use super::{place::above, *};

pub const FAR: i32 = -8000;

/// The tests' windows are all of one process.
pub fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A game's window, with a frame, on a thread of its own as a game's is.
pub struct Stand {
    pub window: HWND,
    thread: u32,
    runs: Option<JoinHandle<()>>,
}

impl Stand {
    pub fn new(size: (i32, i32)) -> Self {
        let (ready, made) = mpsc::channel();
        let runs = std::thread::spawn(move || {
            let mut message = MSG::default();
            // SAFETY: a window of a system class and its loop, on this thread alone.
            unsafe {
                let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
                let window = CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    w!("stand-in"),
                    style,
                    FAR,
                    FAR,
                    size.0,
                    size.1,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                ready.send((window.0 as usize, GetCurrentThreadId())).unwrap();
                while GetMessageW(&mut message, None, 0, 0).as_bool() {
                    DispatchMessageW(&message);
                }
                let _ = DestroyWindow(window);
            }
        });
        let (window, thread) = made.recv().unwrap();
        let stand = Self { window: HWND(window as _), thread, runs: Some(runs) };
        stand.set(Some(HWND_BOTTOM), SWP_NOMOVE | SWP_NOSIZE);
        stand
    }

    fn set(&self, after: Option<HWND>, flags: SET_WINDOW_POS_FLAGS) {
        // SAFETY: our own window.
        unsafe { SetWindowPos(self.window, after, 0, 0, 0, 0, SWP_NOACTIVATE | flags) }.unwrap();
    }

    pub fn show(&self, command: SHOW_WINDOW_CMD) {
        // SAFETY: as above.
        let _ = unsafe { ShowWindow(self.window, command) };
    }
}

impl Drop for Stand {
    fn drop(&mut self) {
        // SAFETY: ends the loop above.
        let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        self.runs.take().map(JoinHandle::join);
    }
}

fn on_top(window: HWND) -> bool {
    // SAFETY: a plain query.
    WINDOW_EX_STYLE(unsafe { GetWindowLongW(window, GWL_EXSTYLE) } as u32).contains(WS_EX_TOPMOST)
}

#[test]
fn a_window_lies_right_above_a_game_that_is_not_in_front() -> Result<()> {
    let _alone = alone();
    let (stand, cover) = (Stand::new((300, 200)), Stand::new((300, 200)));
    let window = Window::over(Game::at(stand.window)?, None)?;
    let ours = window.handle();
    let area = window.game().area().ok_or("no area")?;
    let settle = || assert!(place::over(ours, stand.window, area));
    settle();
    assert_eq!((above(stand.window), on_top(ours)), (Some(ours), false));
    // What covers the game covers ours.
    cover.set(Some(ours), SWP_NOMOVE | SWP_NOSIZE);
    assert_eq!(above(stand.window), Some(cover.window));
    settle();
    assert_eq!((above(stand.window), above(ours)), (Some(ours), Some(cover.window)));
    // Only moved, it keeps its place among them.
    cover.set(Some(ours), SWP_NOMOVE | SWP_NOSIZE);
    assert!(place::at(ours, area));
    assert_eq!(above(cover.window), Some(ours));
    // As it was with the game in front.
    assert!(place::raise(ours, area) && on_top(ours));
    settle();
    assert_eq!((above(stand.window), on_top(ours)), (Some(ours), false));

    stand.set(Some(HWND_TOPMOST), SWP_NOMOVE | SWP_NOSIZE);
    settle();
    assert_eq!((above(stand.window), on_top(ours)), (Some(ours), true));
    // The first of the windows below the topmost ones.
    stand.set(Some(HWND_NOTOPMOST), SWP_NOMOVE | SWP_NOSIZE);
    settle();
    assert_eq!((above(stand.window), on_top(ours)), (Some(ours), false));
    Ok(())
}

#[test]
fn marks_alone_lie_right_above_the_game() -> Result<()> {
    let _alone = alone();
    let (stand, cover) = (Stand::new((300, 200)), Stand::new((300, 200)));
    let mut window = Window::over(Game::at(stand.window)?, None)?;
    // SAFETY: the device is this thread's.
    let sheet = unsafe { gpu::Sheet::new(window.device()?, (8, 8))? };
    let atlas = Atlas { size: (8, 8), bgra: &[255; 256], damage: None };
    let place = |x| ([x, 5.], Sprite { corner: [0; 2], size: [8; 2], anchor: [4; 2] });
    assert!(window.show_marks(Some((atlas, &[place(5.), place(20.)])))?);
    assert!(!window.show_marks(Some((atlas, &[place(5.), place(20.)])))? && window.show_marks(Some((atlas, &[place(5.5)])))?);
    window.show_layers(&[sheet.layer([0, 0])], true)?;
    // As with the game in front: over all its windows.
    cover.set(Some(HWND_TOPMOST), SWP_NOMOVE | SWP_NOSIZE);
    let area = window.game().area().ok_or("no area")?;
    assert!(place::last_on_top(window.handle(), stand.window, area));
    window.show_layers(&[], false)?;
    assert_eq!((above(stand.window), on_top(window.handle())), (Some(window.handle()), false));
    // With the game in front only a topmost one is seen, and the app's panels still cover it.
    for _ in 0..2 {
        assert!(place::last_on_top(window.handle(), stand.window, area) && on_top(window.handle()));
        let above_ours: Vec<_> = place::all_above(window.handle()).collect();
        assert!(above_ours.contains(&cover.window) && !above_ours.contains(&stand.window));
    }
    window.show_marks(None)?;
    assert!(window.follow().is_none(), "nothing shows");
    Ok(())
}

#[test]
fn a_game_that_puts_itself_on_top_does_not_cover_it() -> Result<()> {
    let _alone = alone();
    let stand = Stand::new((300, 200));
    let mut window = Window::over(Game::at(stand.window)?, None)?;
    // SAFETY: the device is this thread's.
    let sheet = unsafe { gpu::Sheet::new(window.device()?, (8, 8))? };
    window.show_layers(&[sheet.layer([0, 0])], true)?;
    assert_eq!(above(stand.window), Some(window.handle()));
    // The second time it is topmost already.
    for _ in 0..2 {
        stand.set(Some(HWND_TOPMOST), SWP_NOMOVE | SWP_NOSIZE);
        assert_ne!(above(stand.window), Some(window.handle()));
        assert!(window.follow().is_some());
        assert_eq!((above(stand.window), on_top(window.handle())), (Some(window.handle()), true));
    }
    Ok(())
}

#[test]
fn messages_come_as_the_game_would_get_them() -> Result<()> {
    let _alone = alone();
    let stand = Stand::new((300, 200));
    let mut window = Window::over(Game::at(stand.window)?, None)?;
    let Area { left, top, .. } = window.game().area().ok_or("no area")?;
    let ours = window.handle();
    // SAFETY: our own window.
    unsafe { SetWindowPos(ours, None, left, top, 100, 100, SWP_NOACTIVATE | SWP_NOZORDER)? };
    let point = |x: i32, y: i32| x as u16 as isize | (y as u16 as isize) << 16;
    let post = |message, wparam, lparam| {
        // SAFETY: messages without pointers to our own window.
        unsafe { PostMessageW(Some(ours), message, WPARAM(wparam), LPARAM(lparam)) }
    };
    post(WM_MOUSEMOVE, 0, point(5, 7))?;
    post(WM_MOUSEWHEEL, 120 << 16, point(left + 30, top + 40))?;
    post(WM_KEYDOWN, 0x41, 0x1E_0001)?;
    post(WM_CLOSE, 0, 0)?;
    window.wait_for_input(Duration::from_secs(5));
    let events: Vec<_> = std::iter::from_fn(|| window.input()).map(|event| (event.message, event.wparam, event.lparam)).collect();
    assert_eq!(events[0], (WM_MOUSEMOVE, 0, point(5, 7) as u64));
    assert_eq!(events[1], (WM_MOUSEWHEEL, 120 << 16, point(30, 40) as u64));
    assert_eq!(events[2], (WM_KEYDOWN, 0x41, 0x1E_0001));
    // The real mouse is elsewhere. The letter depends on the keys someone holds meanwhile.
    assert!(events[3..].iter().any(|event| event.0 == WM_MOUSELEAVE), "{events:?}");
    assert!(events[3..].iter().all(|event| [WM_CHAR, WM_MOUSELEAVE].contains(&event.0)), "{events:?}");
    // SAFETY: a plain query.
    assert!(unsafe { IsWindow(Some(ours)) }.as_bool(), "Alt+F4 closed it");
    Ok(())
}

/// What came with the making and the last change. Not for silence: someone may work at the computer meanwhile.
fn hear(window: &mut Window) {
    for _ in 0..10 {
        window.wait_for_input(Duration::from_millis(20));
    }
}

#[test]
fn a_waker_or_the_game_ends_the_wait() -> Result<()> {
    let _alone = alone();
    let stand = Stand::new((300, 200));
    let mut window = Window::over(Game::at(stand.window)?, None)?;
    let waker = window.waker();
    let mut ends = |what: &str, end: &dyn Fn()| {
        hear(&mut window);
        end();
        let started = Instant::now();
        window.wait_for_input(Duration::from_secs(20));
        assert!(started.elapsed().as_secs() < 5, "{what}");
    };
    ends("a waker", &|| {
        let waker = waker.clone();
        std::thread::spawn(move || waker.wake());
    });
    for command in [SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, SW_HIDE] {
        // On the game's own thread: a call that waits for it here would take the event in.
        ends("the game", &|| {
            // SAFETY: the stand-in's window.
            let _ = unsafe { ShowWindowAsync(stand.window, command) };
        });
    }
    Ok(())
}

#[test]
fn a_loop_around_ours_hears_that_its_thread_has_to_end() -> Result<()> {
    let _alone = alone();
    let stand = Stand::new((300, 200));
    let mut window = Window::over(Game::at(stand.window)?, None)?;
    let mut message = MSG::default();
    // SAFETY: a message to this thread and a local output.
    unsafe {
        PostQuitMessage(7);
        window.wait_for_input(Duration::from_secs(20));
        assert!(PeekMessageW(&mut message, None, WM_QUIT, WM_QUIT, PM_REMOVE).as_bool());
    }
    assert_eq!((message.message, message.wParam.0), (WM_QUIT, 7));
    Ok(())
}

#[test]
fn the_mouse_goes_through_until_the_input_is_taken() -> Result<()> {
    let _alone = alone();
    let stand = Stand::new((300, 200));
    let window = Window::over(Game::at(stand.window)?, None)?;
    let area = window.game().area().ok_or("no area")?;
    place::over(window.handle(), stand.window, area);
    // SAFETY: a plain query.
    let under = || unsafe { WindowFromPoint(POINT { x: area.left + 10, y: area.top + 10 }) };
    assert_eq!(under(), stand.window);
    place::passive(window.handle(), false);
    assert_eq!(under(), window.handle());
    place::passive(window.handle(), true);
    assert_eq!(under(), stand.window);
    Ok(())
}

#[test]
fn a_window_of_the_app_goes_behind_the_game_and_off_the_screen() -> Result<()> {
    let _alone = alone();
    let (game, own) = (Stand::new((300, 200)), Stand::new((300, 200)));
    own.set(Some(HWND_TOPMOST), SWP_NOMOVE | SWP_NOSIZE);
    place::behind(own.window, Some(game.window));
    assert_eq!((above(own.window), on_top(own.window)), (Some(game.window), false));
    // Never topmost because the game is.
    game.set(Some(HWND_TOPMOST), SWP_NOMOVE | SWP_NOSIZE);
    place::behind(own.window, Some(game.window));
    assert!(!on_top(own.window));

    let cloaked = || Game::at(own.window).map(|game| game.window().is_none());
    assert!(place::cloak(own.window, true) && cloaked()?);
    assert!(place::cloak(own.window, false) && !cloaked()?);
    let monitor = place::monitor(own.window).ok_or("no monitor")?;
    assert!(monitor.scale >= 1. && monitor.area.width > 0);
    Ok(())
}
