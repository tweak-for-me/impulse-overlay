//! Marks in a game's world, by its own camera.

use std::{
    thread::sleep,
    time::{Duration, Instant},
};

use camera::Vec3;
use overlay_host::{Mark, WorldCopy};
use overlay_scan::Memory;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VIRTUAL_KEY, VK_F6, VK_F7, VK_F8};

use crate::{Report, Result, game::Kind, host::Host, picture};

/// Points of the grid on each side of the camera, and between them, in the world's units.
const REACH: i32 = 6;
const STEP: f32 = 2.;
/// The grid lies this far under the camera: a person's height in metres.
const DOWN: f32 = 1.7;
const AHEAD: f32 = 5.;

/// In a game a grid, in a stand-in the one thing of its world, by the address of its place.
pub fn run(pid: u32, time: Duration, stand_in: Option<(Kind, u64)>) -> Result<()> {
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
    let matrix = memory.find_camera(|| aspect(&host), time, |found, took| println!("{found} matrices in {took:?}, turn the camera"))?;
    println!("camera at {matrix:x} after {:.1?}", started.elapsed());

    let mut world = WorldCopy { matrix: matrix as u64, ..Default::default() };
    let (mut up, mut keys, mut report) = ([0.; 3], [false; 3], Report::new(&host));
    while started.elapsed() < time {
        host.update_atlas((picture::ATLAS, picture::ATLAS), None, &pixels)?;
        let before = world.clone();
        if let Some(camera) = memory.camera(matrix, aspect(&host)) {
            // One frame looking down can mislead: over many the world's upward axis keeps its sign, the others cancel out.
            up = std::array::from_fn(|i| up[i] + camera.up[i]);
            let upward = (0..3).max_by(|&a, &b| f32::total_cmp(&up[a].abs(), &up[b].abs())).unwrap_or(2);
            world.flip = up[upward] < 0.;
            if let Some(at) = camera.at {
                if world.marks.is_empty() {
                    world.marks = stand_in.map_or_else(|| grid(at, upward), |(_, from)| vec![Mark { from, ..mark([0.; 3]) }]);
                }
                if pressed(VK_F6, &mut keys[0]) {
                    world.marks.push(mark(std::array::from_fn(|i| at[i] + camera.forward[i] * AHEAD)));
                }
            }
        }
        if pressed(VK_F7, &mut keys[1]) {
            world.lag = world.lag.saturating_sub(1);
        }
        if pressed(VK_F8, &mut keys[2]) {
            world.lag += 1;
        }
        if world != before {
            println!("{} marks, lag {}, flip {}", world.marks.len(), world.lag, world.flip);
            host.show(&world)?;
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
