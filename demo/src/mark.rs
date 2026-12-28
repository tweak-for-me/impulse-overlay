//! Marks in a game's world, by its own camera. Those made here come back with the next start: whether the game's places outlive it.

use std::{
    env, fs,
    io::Write,
    path::PathBuf,
    thread::{sleep, spawn},
    time::{Duration, Instant},
};

use camera::{Vec3, upward};
use overlay_host::{Mark, Pick, WorldCopy};
use overlay_scan::{Memory, Path};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VIRTUAL_KEY, VK_F5, VK_F6, VK_F7, VK_F8};

use crate::{Report, Result, game::Kind, host::Host, picture};

/// Points of the grid on each side of the camera, and between them, in the world's units.
const REACH: i32 = 6;
const STEP: f32 = 2.;
/// The grid lies this far under the camera: a person's height in metres.
const DOWN: f32 = 1.7;
const AHEAD: f32 = 5.;
/// What F5 picks, in quarters of the screen. The centre alone would not tell depth that lies upside down.
const CLICKS: [[u32; 2]; 3] = [[2, 2], [1, 3], [3, 1]];

/// In a game a grid, in a stand-in the one thing of its world, by the address of its place.
pub fn run(game: &str, time: Duration, stand_in: Option<(Kind, u64)>) -> Result<()> {
    let pid = crate::pid(game)?;
    let mut host = crate::host::attach(pid)?;
    println!("{:?}", host.wait_until_ready(Duration::from_secs(15))?);
    // Before the long search: this DLL may draw no marks.
    host.show(&WorldCopy::default())?;
    let pixels = picture::atlas();
    host.update_atlas((picture::ATLAS, picture::ATLAS), None, &pixels)?;

    let (memory, started) = (Memory::of(pid)?, Instant::now());
    let aspect = |host: &Host| {
        let (width, height) = host.size();
        width as f32 / height as f32
    };
    let [kept, made] = ["camera", "marks"].map(|what| env::temp_dir().join(format!("overlay-{what}-{game}.txt")));
    println!("turn the camera");
    let shape = || (started.elapsed() < time).then(|| aspect(&host));
    let found = memory.find_camera(&paths(&kept), shape, || true).ok_or("no live camera")?;
    let mut matrix = found[0];
    println!("camera at {matrix:x} after {:.1?}", started.elapsed());
    if stand_in.is_none() && memory.camera_along(&paths(&kept), aspect(&host)) != Some(matrix) {
        let kept = kept.clone();
        // Seconds long: the host would fall silent.
        spawn(move || match keep(pid, &found, &kept) {
            Ok(count) => println!("{count} paths to the camera kept in {}", kept.display()),
            Err(error) => println!("no paths to the camera: {error}"),
        });
    }

    let marks: Vec<Mark> = if stand_in.is_none() { places(&made) } else { Vec::new() };
    println!("{} marks of the last time in {}", marks.len(), made.display());
    let mut world = WorldCopy { matrix: matrix as u64, marks, ..Default::default() };
    let (mut up, mut keys, mut report) = ([0.; 3], [false; 4], Report::new(&host));
    let (mut clicks, mut picking, mut asked) = (Vec::new(), None, Instant::now());
    while started.elapsed() < time {
        host.update_atlas((picture::ATLAS, picture::ATLAS), None, &pixels)?;
        let before = world.clone();
        if let Some(camera) = memory.camera(matrix, aspect(&host)) {
            up = std::array::from_fn(|i| up[i] + camera.up[i]);
            let (upward, flip) = upward(up);
            world.flip = flip;
            if let Some(at) = camera.at {
                if world.marks.is_empty() {
                    world.marks = stand_in.map_or_else(|| grid(at, upward), |(_, from)| vec![Mark { from, ..mark([0.; 3]) }]);
                }
                if pressed(VK_F6, &mut keys[0]) {
                    let at = std::array::from_fn(|i| at[i] + camera.forward[i] * AHEAD);
                    world.marks.push(mark(at));
                    remember(&made, at)?;
                }
            }
        }
        // A game may move its camera and leave the old one as it was.
        if asked.elapsed() > Duration::from_secs(1) {
            asked = Instant::now();
            if let Some(moved) = memory.camera_along(&paths(&kept), aspect(&host)).filter(|&now| now != matrix) {
                println!("the camera moved to {moved:x}");
                (matrix, world.matrix) = (moved, moved as u64);
            }
        }
        if pressed(VK_F7, &mut keys[1]) {
            world.lag = world.lag.saturating_sub(1);
        }
        if pressed(VK_F8, &mut keys[2]) {
            world.lag += 1;
        }
        if let Some(click) = picking
            && let Some(result) = host.picked()
        {
            picking = None;
            let eye = memory.camera(matrix, aspect(&host)).and_then(|camera| camera.at);
            let far = |at: Vec3| eye.map(|eye| camera::length([0, 1, 2].map(|i| at[i] - eye[i])));
            if let Pick::Point(at) = result {
                println!("surface at {click:?}: {at:?}, {:.1?} away", far(at));
                world.marks.push(mark(at));
                remember(&made, at)?;
            } else {
                println!("surface at {click:?}: {result:?}");
            }
        }
        if world != before {
            println!("{} marks, lag {}, flip {}", world.marks.len(), world.lag, world.flip);
            host.show(&world)?;
        }
        if stand_in.is_none() && pressed(VK_F5, &mut keys[3]) {
            clicks.extend(CLICKS);
        }
        if picking.is_none()
            && let Some(click) = clicks.pop()
        {
            let (width, height) = host.size();
            match host.pick([width * click[0] / 4, height * click[1] / 4]) {
                Ok(()) => picking = Some(click),
                Err(error) => println!("{error}"),
            }
        }
        report.tick(&host);
        sleep(Duration::from_millis(16));
    }
    // A driver may show Vulkan's frames through DXGI: a picture there says nothing about ours. Wine shows Direct3D's through Vulkan.
    if let Some((kind, _)) = stand_in
        && !gpu::wine()
        && host.api() != Some(kind.api())
    {
        return Err(format!("drawn through {:?}", host.api()).into());
    }
    Ok(())
}

fn paths(kept: &PathBuf) -> Vec<Path> {
    fs::read_to_string(kept).unwrap_or_default().lines().filter_map(|line| line.parse().ok()).collect()
}

fn keep(pid: u32, camera: &[usize], to: &PathBuf) -> Result<usize> {
    let paths: Vec<String> = Memory::of(pid)?.paths_to(camera)?.iter().map(Path::to_string).collect();
    // What was kept may lead to it again.
    if !paths.is_empty() {
        fs::write(to, paths.join("\n"))?;
    }
    Ok(paths.len())
}

fn places(made: &PathBuf) -> Vec<Mark> {
    let place = |line: &str| line.split(' ').filter_map(|part| part.parse().ok()).collect::<Vec<_>>().try_into().ok().map(mark);
    fs::read_to_string(made).unwrap_or_default().lines().filter_map(place).collect()
}

fn remember(made: &PathBuf, [x, y, z]: Vec3) -> Result<()> {
    Ok(writeln!(fs::File::options().create(true).append(true).open(made)?, "{x} {y} {z}")?)
}

fn mark(at: Vec3) -> Mark {
    Mark { at, from: 0, sprite: picture::DISC }
}

fn grid(camera: Vec3, upward: usize) -> Vec<Mark> {
    let [a, b] = [(upward + 1) % 3, (upward + 2) % 3];
    let point = |i: i32, j: i32| {
        let mut at = camera;
        at[upward] -= DOWN;
        at[a] += i as f32 * STEP;
        at[b] += j as f32 * STEP;
        mark(at)
    };
    (-REACH..=REACH).flat_map(|i| (-REACH..=REACH).map(move |j| point(i, j))).collect()
}

pub fn pressed(key: VIRTUAL_KEY, held: &mut bool) -> bool {
    // SAFETY: a plain query.
    let now = unsafe { GetAsyncKeyState(key.0.into()) } < 0;
    !std::mem::replace(held, now) && now
}
