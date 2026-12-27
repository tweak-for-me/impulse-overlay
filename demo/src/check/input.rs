//! The input goes to the host and comes back whole. Only posted messages: the user's own mouse and keyboard stay out of it.

use std::{
    env,
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    sync::mpsc::{Receiver, channel},
    thread::sleep,
    time::{Duration, Instant},
};

use overlay_host::InputEvent;
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{
        PostMessageW, WM_CHAR, WM_KEYDOWN, WM_KEYUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_POINTERCAPTURECHANGED, WM_POINTERDOWN,
        WM_POINTERUP, WM_POINTERUPDATE, WM_POINTERWHEEL, WM_RBUTTONUP,
    },
};

use super::{Running, clear, find, until};
use crate::{
    Result, built,
    game::{self, talk},
};

const GAMES: &str = "state raw 2:0,6:0 held true shown -1 notified false";
const HOSTS: &str = "state raw  held false shown -1 notified false";
/// What was held goes up for a game that reads raw input: it would walk on.
const RELEASE: &str = "raw 57 11 1";
/// The same character in any layout, whatever modifier the user holds.
const SPACE: usize = 0x20;
const ESCAPE: usize = 0x1b;
/// A key message of a key that was down.
const REPEAT: isize = 1 << 30;
const SECOND: Duration = Duration::from_secs(1);
/// Longer than the overlay bears a silent host.
const SILENCE: Duration = Duration::from_millis(4200);

pub fn run() -> Result<()> {
    let mut child = built::game()?.args(["d3d11", "30", "talk"]).stdout(Stdio::piped()).spawn()?;
    let (pid, output) = (child.id(), child.stdout.take().ok_or("no output")?);
    let _game = Running(child);
    let (tell, lines) = channel();
    std::thread::spawn(move || BufReader::new(output).lines().map_while(std::io::Result::ok).try_for_each(|line| tell.send(line)));
    let window = until(SECOND * 5, "the game's window", || find(&game::title(pid)))?;
    until(SECOND * 5, "the game's frame", || clear(window))?;
    let game = Game { window, lines };
    game.is(GAMES)?;

    let host = crate::host::attach(pid)?;
    host.wait_until_ready(SECOND * 5)?;
    game.post(WM_KEYDOWN, SPACE, 0)?;
    game.hears("message 100 20")?;
    game.hears("message 102 20")?;

    game.pointers("true")?;
    host.take_input(true)?;
    until(SECOND, "the input", || host.has_input().then_some(()))?;
    game.hears(RELEASE)?;
    game.pointers("false")?;
    game.is(HOSTS)?;
    game.post(WM_KEYDOWN, talk::HELD.into(), REPEAT)?;
    game.post(WM_KEYDOWN, ESCAPE, 0)?;
    // The release of a button the user holds right now is the game's: the least likely one.
    game.post(WM_MBUTTONDOWN, 0x10, 50 << 16 | 100)?;
    game.post(WM_MBUTTONUP, 0, 50 << 16 | 100)?;
    let event = |message, wparam, lparam| InputEvent { message, wparam, lparam };
    let expected = [
        event(WM_KEYDOWN, ESCAPE as u64, 0),
        event(WM_MBUTTONDOWN, 0x10, 50 << 16 | 100),
        event(WM_MBUTTONUP, 0, 50 << 16 | 100),
        event(WM_CHAR, ESCAPE as u64, 0),
    ];
    let mut events = Vec::new();
    until(SECOND, "the host's events", || {
        host.wait_for_input(Duration::from_millis(10));
        // The user's real cursor may pass over the window.
        events.extend(std::iter::from_fn(|| host.input()).filter(|event| event.message != WM_MOUSEMOVE));
        (events.len() >= expected.len()).then_some(())
    })?;
    // Of a key held since before, the host hears nothing: its release is the game's.
    if !expected.iter().all(|event| events.contains(event)) || events.iter().any(|event| event.wparam == talk::HELD.into()) {
        return Err(format!("the host got {events:x?}").into());
    }

    // What was held before goes up for the game, once.
    game.post(WM_KEYUP, talk::HELD.into(), 0)?;
    game.hears("message 101 57")?;
    game.post(WM_KEYUP, talk::HELD.into(), 0)?;
    game.post(WM_RBUTTONUP, 0, 0)?;
    game.post(talk::REGISTER, 0, 0)?;
    game.hears("register true")?;
    game.is(HOSTS)?;

    host.take_input(false)?;
    until(SECOND, "the input's return", || (!host.has_input()).then_some(()))?;
    let after = GAMES.replace("notified false", "notified true");
    game.is(&after)?;
    game.pointers("true")?;
    game.post(WM_KEYDOWN, SPACE, 0)?;
    game.hears("message 100 20")?;
    game.hears("message 102 20")?;

    // Taken while the game shows its cursor: its next single hide has to hide it.
    game.post(talk::SHOW, 1, 0)?;
    game.hears("show 0")?;
    host.take_input(true)?;
    until(SECOND, "the input again", || host.has_input().then_some(()))?;
    game.hears(RELEASE)?;
    host.take_input(false)?;
    until(SECOND, "the input's second return", || (!host.has_input()).then_some(()))?;
    game.post(talk::SHOW, 0, 0)?;
    game.hears("show -1")?;

    host.take_input(true)?;
    until(SECOND, "the input for a silent host", || host.has_input().then_some(()))?;
    game.hears(RELEASE)?;
    sleep(SILENCE);
    if host.has_input() {
        return Err("a host that hangs keeps the input".into());
    }
    game.is(&after)?;
    host.beat();
    until(SECOND, "the input after the silence", || host.has_input().then_some(()))?;
    game.hears(RELEASE)?;

    let has_input = || {
        host.beat();
        host.has_input()
    };
    game.post(talk::FREEZE, 1, 0)?;
    until(SILENCE, "the input of a game without frames", || (!has_input()).then_some(()))?;
    game.is(&after)?;
    game.post(talk::FREEZE, 0, 0)?;
    until(SECOND, "the input with new frames", || has_input().then_some(()))?;
    game.hears(RELEASE)?;
    drop(host);

    let other = Running(Command::new(env::current_exe()?).args(["hold", &pid.to_string()]).spawn()?);
    until(SECOND * 3, "the other host's input", || game.is(HOSTS).ok())?;
    drop(other);
    until(SECOND * 2, "the input of a dead host", || game.is(&after).ok())?;
    println!("input: ok");
    Ok(())
}

/// Takes the input and never lets go: a host to be killed.
pub fn hold(pid: u32) -> Result<()> {
    let host = crate::host::attach(pid)?;
    host.wait_until_ready(SECOND * 5)?;
    host.take_input(true)?;
    loop {
        host.beat();
        sleep(Duration::from_millis(200));
    }
}

struct Game {
    window: HWND,
    lines: Receiver<String>,
}

impl Game {
    fn post(&self, message: u32, wparam: usize, lparam: isize) -> Result<()> {
        // SAFETY: a plain call.
        unsafe { PostMessageW(Some(self.window), message, WPARAM(wparam), LPARAM(lparam))? };
        Ok(())
    }

    /// Unity 6 reads the buttons and the wheel out of these alone, and no hook of messages sees them.
    fn pointers(&self, reached: &str) -> Result<()> {
        [WM_POINTERUPDATE, WM_POINTERDOWN, WM_POINTERUP, WM_POINTERCAPTURECHANGED, WM_POINTERWHEEL].into_iter().try_for_each(|id| {
            self.post(talk::POINTER, id as usize, 0)?;
            self.hears(&format!("pointer {id:x} {reached}"))
        })
    }

    fn is(&self, state: &str) -> Result<()> {
        self.post(talk::REPORT, 0, 0)?;
        self.hears(state)
    }

    /// The very next line, but for a real mouse on its way over the window.
    fn hears(&self, expected: &str) -> Result<()> {
        let started = Instant::now();
        while let Ok(line) = self.lines.recv_timeout(SECOND.saturating_sub(started.elapsed())) {
            if line.starts_with("message 200 ") {
                continue;
            }
            return if line == expected { Ok(()) } else { Err(format!("the game says {line:?}, not {expected:?}").into()) };
        }
        Err(format!("the game does not say {expected:?}").into())
    }
}
