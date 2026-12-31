//! The easy way, the same in a game and over it: pixels and a texture of the app, their places, the input, and every end.

use std::{
    process,
    process::Stdio,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use gpu::{Completion, Sheet};
use overlay_sdk::{Dll, Error, Event, InputEvent, Layer, Overlay, Pixels, Rect, Shader, Texture};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::WindowsAndMessaging::{
            FindWindowExW, GetWindowThreadProcessId, PostMessageW, WM_KEYDOWN, WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE,
        },
    },
    core::w,
};

use super::{Running, find, is_clear, until};
use crate::{
    Result, built,
    game::{self, Kind},
    shot::Shot,
};

const LIMIT: Duration = Duration::from_secs(8);
const CARD: (u32, u32) = (200, 100);
const BADGE: (u32, u32) = (40, 30);
/// Blue, green, red. Nothing of the game's.
const RED: [u8; 3] = [0, 0, 255];
const BLUE: [u8; 3] = [255, 0, 0];
const WHITE: [u8; 3] = [255; 3];

/// A colour, or `None` where no layer is.
type Points<'a> = &'a [([i32; 2], Option<[u8; 3]>)];

struct Stand {
    pid: u32,
    game: HWND,
    over: bool,
}

pub fn run(way: &str) -> Result<()> {
    let over = way == "over";
    let kind = if over { Kind::D3D11 } else { Kind::parse(way)? };
    let mut child = Running(built::game()?.args([kind.name(), "40"]).stdout(Stdio::null()).spawn()?);
    let pid = child.0.id();
    let stand = Stand { pid, over, game: until(LIMIT, "the game's window", || find(&game::title(pid)))? };

    let (overlay, events) = stand.open()?;
    let card = overlay.layer(1);
    card.show([20, 30], filled(CARD, RED, None));
    let adapter = heard(&events, "a frame", |event| match event {
        Event::Frame { adapter, .. } => Some(*adapter),
        _ => None,
    })?;
    stand.sees("a layer made before the first frame", &[([20, 30], Some(RED)), ([219, 129], Some(RED)), ([19, 30], None)])?;
    let device = gpu::d3d11(adapter)?;
    // SAFETY: the device is this thread's alone. A processor in place of a GPU, as in a container, shares no fences.
    let mut sheet = unsafe { Sheet::apart(&device, BADGE).or_else(|_| Sheet::new(&device, BADGE))? };
    sheet.paint(&filled(BADGE, BLUE, None).bgra, Rect::full(BADGE))?;
    // SAFETY: as above.
    unsafe { Completion::new(&device)?.finish(|_| Ok(()))? };
    let badge = overlay.layer(2);
    let types = sheet.layer([0; 2]);
    let picture = Texture { shared: types.texture, ready: types.ready };
    badge.show([50, 60], picture);
    stand.sees("a texture above it", &[([50, 60], Some(BLUE)), ([89, 89], Some(BLUE)), ([49, 60], Some(RED)), ([20, 30], Some(RED))])?;

    card.place([300, 200]);
    stand.sees("a move", &[([300, 200], Some(RED)), ([499, 299], Some(RED)), ([20, 30], None), ([50, 60], Some(BLUE))])?;
    let mut changed = filled(CARD, RED, Some(Rect(0, 0, 8, 1)));
    changed.bgra[..32].fill(255);
    card.show([310, 200], changed);
    stand.sees(
        "a small change",
        &[([310, 200], Some(WHITE)), ([317, 200], Some(WHITE)), ([318, 200], Some(RED)), ([310, 201], Some(RED))],
    )?;
    badge.hide();
    stand.sees("a layer hidden", &[([50, 60], None), ([318, 200], Some(RED))])?;
    badge.show([50, 60], picture);
    stand.sees("the same frame of it again", &[([50, 60], Some(BLUE)), ([318, 200], Some(RED))])?;
    if !over {
        stand.takes_input(&overlay, &card, &events)?;
        let (_second, events) = stand.open()?;
        ended(&events, Err(Error::Busy))?;
    }
    // Its small window shows frames all the while. A size comes again when only what the frame can show has changed.
    let mut sizes = Vec::new();
    while sizes.len() < 4 {
        sizes.push(heard(&events, "the game's sizes", |event| match event {
            Event::Frame { size, .. } => Some(*size),
            _ => None,
        })?);
        sizes.dedup();
    }
    if sizes.contains(&game::SIDE) || sizes[0] != sizes[2] {
        return Err(format!("the game's sizes: {sizes:?}").into());
    }
    drop(badge);
    stand.sees("a layer less", &[([50, 60], None), ([318, 200], Some(RED))])?;
    drop(overlay);
    ended(&events, Ok(()))?;
    card.place([0, 0]);

    let (overlay, events) = stand.open()?;
    let card = overlay.layer(0);
    card.show([5, 5], filled(CARD, BLUE, None));
    stand.sees("the next overlay", &[([5, 5], Some(BLUE)), ([310, 201], None)])?;
    child.0.kill()?;
    ended(&events, Err(Error::Gone))?;
    println!("sdk {way}: ok");
    Ok(())
}

fn filled(size: (u32, u32), [blue, green, red]: [u8; 3], damage: Option<Rect>) -> Pixels {
    Pixels { size, bgra: [blue, green, red, 255].repeat((size.0 * size.1) as usize), damage }
}

pub fn heard<T>(events: &Receiver<Event>, what: &str, mut pick: impl FnMut(&Event) -> Option<T>) -> Result<T> {
    let (started, mut others) = (Instant::now(), Vec::new());
    while let Ok(event) = events.recv_timeout(LIMIT.saturating_sub(started.elapsed())) {
        if let Some(found) = pick(&event) {
            return Ok(found);
        }
        others.push(event);
    }
    Err(format!("{what}: heard only {others:?}").into())
}

fn ended(events: &Receiver<Event>, expected: std::result::Result<(), Error>) -> Result<()> {
    let why = heard(events, &format!("the end {expected:?}"), |event| match event {
        Event::Closed(why) => Some(why.clone()),
        _ => None,
    })?;
    if why != expected {
        return Err(format!("it ended with {why:?}, not {expected:?}").into());
    }
    Ok(())
}

pub fn open(pid: u32, over: bool) -> Result<(Overlay, Receiver<Event>)> {
    let (tell, events) = mpsc::channel();
    let tell = move |event| drop(tell.send(event));
    if over {
        return Ok((Overlay::over(pid, tell)?, events));
    }
    let dll = Dll::at(built::file(built::DLL, false)?).shader(Shader::built(include_bytes!(concat!(env!("OUT_DIR"), "/body.shader"))));
    let dll = match built::file(built::DLL, true) {
        Ok(x86) => dll.or_x86(x86),
        Err(_) => dll,
    };
    Ok((Overlay::inside(pid, dll, tell)?, events))
}

/// Of this process, over a game.
pub fn own_window() -> Option<HWND> {
    let mut last = None;
    loop {
        // SAFETY: plain queries.
        unsafe {
            let window = FindWindowExW(None, last, w!("overlay-window"), None).ok()?;
            let mut owner = 0;
            GetWindowThreadProcessId(window, Some(&mut owner));
            if owner == process::id() {
                return Some(window);
            }
            last = Some(window);
        }
    }
}

impl Stand {
    fn open(&self) -> Result<(Overlay, Receiver<Event>)> {
        open(self.pid, self.over)
    }

    /// Where the layers are: the game's window, or this process's own over it.
    fn window(&self) -> Option<HWND> {
        if self.over { own_window() } else { Some(self.game) }
    }

    fn sees(&self, what: &str, points: Points) -> Result<()> {
        let mut last = Vec::new();
        until(LIMIT, what, || {
            let shot = Shot::take(self.window()?).ok()?;
            // Over the small window, before the large one is there.
            if points.iter().any(|&([x, y], _)| x >= shot.width || y >= shot.height) {
                return None;
            }
            last = points.iter().map(|&([x, y], _)| shot.at(x, y)).collect();
            let free = |seen: [u8; 3]| if self.over { seen == [0; 3] } else { is_clear(seen) };
            points.iter().zip(&last).all(|((_, colour), &seen)| colour.map_or(free(seen), |colour| seen == colour)).then_some(())
        })
        .map_err(|error| format!("{error}, {last:?}").into())
    }

    fn takes_input(&self, overlay: &Overlay, card: &Layer, events: &Receiver<Event>) -> Result<()> {
        let interactive = |on| heard(events, &format!("interactive {on}"), |event| (*event == Event::Interactive(on)).then_some(()));
        let post = |message, wparam, lparam| {
            // SAFETY: the stand-in's window.
            unsafe { PostMessageW(Some(self.game), message, WPARAM(wparam), LPARAM(lparam)) }
        };
        let hears = |what, layer, message, lparam| {
            let at = if layer == 1 { [310, 200] } else { [50, 60] };
            heard(events, what, |event| {
                let expected = matches!(event, Event::Input { layer: by, corner, event: InputEvent { message: is, lparam: place, .. } }
                    if (*by, *corner, *is, *place) == (layer, at, message, lparam));
                expected.then_some(())
            })
        };
        overlay.interactive(true);
        interactive(true)?;
        post(WM_KEYDOWN, 0x20, 0x39_0001)?;
        hears("a key for the front one", 2, WM_KEYDOWN, 0x39_0001)?;
        // The middle button: the release of one the user holds right now is the game's.
        for (message, button) in [(WM_MBUTTONDOWN, 0x10), (WM_MBUTTONUP, 0), (WM_MBUTTONDBLCLK, 0x10), (WM_MBUTTONUP, 0)] {
            post(message, button, 215 << 16 | 330)?;
            let heard = if message == WM_MBUTTONDBLCLK { WM_MBUTTONDOWN } else { message };
            hears("a double click on the card", 1, heard, 15 << 16 | 20)?;
        }
        post(WM_KEYDOWN, 0x20, 0x39_0001)?;
        hears("a key for the card", 1, WM_KEYDOWN, 0x39_0001)?;
        card.input(false);
        post(WM_MOUSEMOVE, 0, 65 << 16 | 55)?;
        hears("the mouse over the badge", 2, WM_MOUSEMOVE, 5 << 16 | 5)?;
        card.input(true);
        overlay.interactive(false);
        interactive(false)
    }
}
