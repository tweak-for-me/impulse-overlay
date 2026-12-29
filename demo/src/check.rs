//! The whole way at once: a game that runs already, hosts one after another, resizes, a mark in the world, and the pixels on the
//! screen.

pub mod bench;
pub mod gpu;
pub mod input;
pub mod marks;
pub mod over;
pub mod preview;
pub mod regions;
pub mod sdk;
pub mod world;

use std::{
    env,
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread::sleep,
    time::{Duration, Instant},
};

use windows::{
    Win32::Foundation::HWND,
    Win32::UI::WindowsAndMessaging::FindWindowW,
    core::{HSTRING, PCWSTR},
};

use crate::{
    Result, built,
    game::{self, Kind},
    picture,
    shot::Shot,
};

const HOST_SECONDS: u64 = 2;
const SHOTS: usize = 20;

pub fn run(kind: Kind) -> Result<()> {
    let name = kind.name();
    let mut game = Running(built::game()?.args([name, "14"]).stdout(Stdio::piped()).spawn()?);
    let pid = game.0.id();
    let [_, thing] = game.addresses()?;
    let window = until(Duration::from_secs(5), "the game's window", || find(&game::title(pid)))?;
    let side = until(Duration::from_secs(5), "the small window", || find(&game::side_title(pid)))?;
    until(Duration::from_secs(5), "the game's frame", || clear(window)).map_err(|error| format!("{error}, {}", seen(window)))?;

    for turn in ["first", "second"] {
        let mut command = Command::new(env::current_exe()?);
        if turn == "second" && kind.api().supports_pixels() {
            command.env("IMPULSE_PIXELS", "1");
        }
        let mut host = Running(command.args(["attach", &pid.to_string(), &HOST_SECONDS.to_string()]).spawn()?);
        until(Duration::from_secs(4), &format!("the {turn} host's picture"), || drawn(window))
            .map_err(|error| format!("{error}, {}", seen(window)))?;
        let started = Instant::now();
        let x = until(Duration::from_secs(1), "the moving square", || square(window))?;
        until(Duration::from_secs(1), "an updated square", || square(window).filter(|&next| next != x))?;
        // Past a resize of the game.
        sleep(Duration::from_millis(1200).saturating_sub(started.elapsed()));
        until(Duration::from_secs(1), "the picture after a resize", || drawn(window))?;
        empty(side).ok_or("the picture is in the small window too")?;
        if !host.0.wait()?.success() {
            return Err(format!("the {turn} host failed").into());
        }
        until(Duration::from_secs(1), "the game's own frame after the host", || clear(window))
            .map_err(|error| format!("{error}, {}", seen(window)))?;
    }
    let mark = ["mark", &pid.to_string(), "5", name, &thing.to_string()];
    let mut host = Running(Command::new(env::current_exe()?).args(mark).spawn()?);
    settled(window)?;
    let off: Vec<f32> = (0..SHOTS).filter_map(|_| on_target(window)).collect();
    println!("{name}: the mark's distance from its target, pixels: {off:.1?}");
    if off.len() < SHOTS / 2 || off.iter().any(|&off| off > 1.5) {
        return Err(format!("the mark does not stay on its target, {}", seen(window)).into());
    }
    if !host.0.wait()?.success() {
        return Err("the host of the mark failed".into());
    }

    if !game.0.wait()?.success() {
        return Err("the game failed".into());
    }
    println!("{name}: ok");
    Ok(())
}

fn connect(kind: Kind, pid: u32) -> Result<(crate::host::Host, HWND)> {
    let limit = Duration::from_secs(5);
    let window = until(limit, "stand-in", || find(&game::title(pid)))?;
    until(limit, "stand-in pixels", || clear(window))?;
    let host = crate::host::attach(pid)?;
    host.wait_until_ready(limit)?;
    until(limit, "renderer", || (host.api() == Some(kind.api())).then_some(()))?;
    Ok((host, window))
}

fn find(title: &HSTRING) -> Option<HWND> {
    // SAFETY: the title lives through the call.
    unsafe { FindWindowW(PCWSTR::null(), title) }.ok()
}

/// The picture in the middle, the game around it.
fn drawn(window: HWND) -> Option<()> {
    let shot = Shot::take(window).ok()?;
    let [blue, green, red, _] = picture::BAND;
    (shot.at(shot.width / 2, shot.height / 2) == [blue, green, red] && is_clear(shot.at(20, 20))).then_some(())
}

/// The top half distinguishes a vertically flipped import. Old pixels must not leave a trail.
fn square(window: HWND) -> Option<i32> {
    let shot = Shot::take(window).ok()?;
    let (width, height) = picture::SIZE;
    let left = (shot.width - width as i32) / 2;
    let top = (shot.height - height as i32) / 2;
    if left < 0 || top < 0 {
        return None;
    }
    let mut white = (3..width as i32 - 3).filter(|&x| shot.at(left + x, top + 50) == [255; 3]);
    let first = white.next()?;
    let last = white.next_back()?;
    (last - first == 39 && white.count() == 38).then_some(first)
}

fn settled(window: HWND) -> Result<()> {
    until(Duration::from_secs(8), "a mark", || on_target(window)).map_err(|error| format!("{error}, {}", seen(window)))?;
    if ::gpu::wine() {
        // There the DLL hears the game ask for its frames only a moment later.
        sleep(Duration::from_secs(1));
    }
    Ok(())
}

/// How far the mark is from the thing it marks, where the picture shows both.
fn on_target(window: HWND) -> Option<f32> {
    let [mark, target] = mark_and_target(&Shot::take(window).ok()?);
    let (mark, target) = (mark?, target?);
    Some((mark[0] - target[0]).hypot(mark[1] - target[1]))
}

fn mark_and_target(shot: &Shot) -> [Option<[f32; 2]>; 2] {
    let [blue, green, red, _] = picture::DISC_COLOUR;
    [[blue, green, red], [0, 255, 0]].map(|colour| shot.middle_of(colour))
}

/// For a failure: what is on the screen now.
fn seen(window: HWND) -> String {
    match Shot::take(window) {
        Ok(shot) => {
            format!("mark and target at {:?}, corner {:?}, {}x{}", mark_and_target(&shot), shot.at(20, 20), shot.width, shot.height)
        }
        Err(error) => format!("no shot: {error}"),
    }
}

fn clear(window: HWND) -> Option<()> {
    let shot = Shot::take(window).ok()?;
    (is_clear(shot.at(shot.width / 2, shot.height / 2)) && is_clear(shot.at(20, 20))).then_some(())
}

/// The picture would cover its far corner.
fn empty(side: HWND) -> Option<()> {
    let shot = Shot::take(side).ok()?;
    is_clear(shot.at(shot.width - 8, shot.height - 4)).then_some(())
}

fn is_clear([blue, green, red]: [u8; 3]) -> bool {
    [red, green, blue].iter().zip(game::CLEAR).all(|(&byte, colour)| (byte as f32 - colour * 255.0).abs() <= 2.0)
}

fn until<T>(limit: Duration, what: &str, mut probe: impl FnMut() -> Option<T>) -> Result<T> {
    let started = Instant::now();
    loop {
        if let Some(found) = probe() {
            return Ok(found);
        }
        if started.elapsed() > limit {
            return Err(format!("{what}: not in {limit:?}").into());
        }
        sleep(Duration::from_millis(50));
    }
}

/// A failed check leaves nothing running.
struct Running(Child);

impl Running {
    /// The stand-in's first line: where its camera and its thing are.
    fn addresses(&mut self) -> Result<[u64; 2]> {
        let pipe = self.0.stdout.take().ok_or("no pipe to the stand-in")?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || tx.send(BufReader::new(pipe).lines().next()));
        let line = rx.recv_timeout(Duration::from_secs(5))?.ok_or("the stand-in said nothing")??;
        let (matrix, thing) = line.split_once(' ').ok_or("not two addresses")?;
        Ok([matrix.parse()?, thing.parse()?])
    }

    fn finish_load(&mut self) -> Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{
            Foundation::{HANDLE, WAIT_OBJECT_0},
            System::Threading::WaitForSingleObject,
        };
        drop(self.0.stdin.take());
        // SAFETY: the child handle stays open until Running is dropped.
        if unsafe { WaitForSingleObject(HANDLE(self.0.as_raw_handle()), 10_000) } != WAIT_OBJECT_0 {
            return Err("stand-in did not finish the load report".into());
        }
        if !self.0.wait()?.success() {
            return Err("load capture failed".into());
        }
        Ok(())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}
