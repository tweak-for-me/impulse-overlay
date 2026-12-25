//! What a window over a game costs the game, and how many pictures it shows. The stand-in covers the screen, in front: the first
//! key or move of the mouse ends it.

use std::{
    io::Write,
    process::Stdio,
    thread::sleep,
    time::{Duration, Instant},
};

use gpu::Sheet;
use overlay_window::{Game, GpuPriority, Layer, Rect, Window};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

use super::{LIMIT, WARMUP, probes};
use crate::{
    Result, built,
    check::{Running, find, until},
    game::{self, load::Config},
    measure::{distribution, frequency, now, ns},
};

/// `bare` and `hidden` are the same for the game: how far they differ is the noise of the rest. `realtime` leaves its mark on the
/// devices that lived in it: nothing painted comes after.
pub const PHASES: [&str; 7] = ["bare", "still", "moved", "painted", "together", "realtime", "hidden"];
/// Far apart, as panels are, and as large together as a card of 512x256.
const PANELS: [((u32, u32), [i32; 2]); 3] = [((256, 128), [60, 60]), ((256, 128), [1500, 80]), ((512, 128), [700, 900])];
const IDLE: Duration = Duration::from_millis(10);

pub fn run(duration: Duration, config: Config) -> Result<()> {
    if !(1..=30).contains(&duration.as_secs()) {
        return Err("use 1 to 30 seconds per phase".into());
    }
    let lifetime = (duration.as_secs() + 1) * PHASES.len() as u64 + 20;
    let mut command = built::game()?;
    command.args(["d3d11", &lifetime.to_string(), "front"]).args(config.args()).stdin(Stdio::piped());
    let mut game = Running(command.spawn()?);
    let pid = game.0.id();
    let main = until(LIMIT, "the stand-in", || find(&game::title(pid)))?;
    until(LIMIT, "the first game frame", || probes::ready(main, config))?;
    let mut window = Window::over(Game::of(pid)?, None)?;
    if !window.game().in_front() {
        return Err("the stand-in is not in front".into());
    }
    // One device for all, as an app has it, then the window's own.
    let device = gpu::d3d11(window.adapter())?;
    // SAFETY: the context is this thread's.
    let mut sheets = PANELS.iter().map(|&(size, _)| unsafe { Sheet::apart(&device, size) }).collect::<Result<Vec<_>>>()?;
    let touched = last_input();
    let hz = frequency()?;
    let mut tick = 0_u32;
    println!("three layers, 131072 pixels together; pictures a second, then us until one is taken: mean p50 p95 p99 max");
    for name in PHASES {
        let _priority = (name == "realtime").then(GpuPriority::realtime).transpose()?;
        let (begun, mut start, mut times) = (Instant::now(), None, Vec::new());
        let end = loop {
            let at = now()?;
            if start.is_none() && begun.elapsed() >= WARMUP {
                start = Some(at);
                times.clear();
            }
            if start.is_some_and(|start| ns((at - start) as u64, hz) >= duration.as_nanos() as u64) {
                break at;
            }
            if last_input() != touched || !window.game().in_front() {
                return Err("someone is at the computer".into());
            }
            if name == "together" && start.is_none() && times.is_empty() {
                let device = window.device()?;
                // SAFETY: as above.
                sheets = PANELS.iter().map(|&(size, _)| unsafe { Sheet::new(device, size) }).collect::<Result<_>>()?;
            }
            let changes = matches!(name, "moved" | "painted" | "together" | "realtime");
            let painted = changes && name != "moved" || tick == 0;
            let before = now()?;
            if painted {
                for (sheet, (size, _)) in sheets.iter_mut().zip(PANELS) {
                    let shade = tick as u8;
                    sheet.paint(&[shade, 160, 40, 255].repeat((size.0 * size.1) as usize), Rect::full(size))?;
                }
            }
            tick += 1;
            let shift = if name == "moved" { tick as i32 * 4 % 200 } else { 0 };
            let place = |(sheet, (_, [x, y])): (&Sheet, (_, [i32; 2]))| sheet.layer([x + shift, y]);
            let layers: Vec<Layer> = sheets.iter().zip(PANELS).map(place).collect();
            let shown = if matches!(name, "bare" | "hidden") { &[][..] } else { &layers };
            window.show_layers(shown, painted)?;
            if changes {
                window.wait_for_frame()?;
            }
            times.push(ns((now()? - before) as u64, hz));
            window.wait_for_input(if changes { Duration::ZERO } else { IDLE });
        };
        let start = start.ok_or("no capture")?;
        writeln!(game.0.stdin.as_mut().ok_or("no pipe to the stand-in")?, "{name} {start} {end}")?;
        println!("{name:8} {:4} {}", times.len() as u64 / duration.as_secs(), distribution(times));
    }
    drop(window);
    sleep(WARMUP);
    game.finish_load()
}

/// When a key or the mouse was touched last, by Windows' clock.
fn last_input() -> u32 {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: a local output of a told size.
    let _ = unsafe { GetLastInputInfo(&mut info) };
    info.dwTime
}
