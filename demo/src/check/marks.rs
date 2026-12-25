//! Timed draws of one static atlas and a moving stand-in camera, without UI uploads.

use overlay_host::{MAX_MARKS, Mark, Rect, WorldCopy};
use std::{
    process::Stdio,
    thread,
    time::{Duration, Instant},
};
use windows::Win32::Foundation::HWND;

use super::{Running, connect, until};
use crate::{
    Result, built,
    game::{AT, Kind},
    host::Host,
    measure::distribution,
    picture,
    shot::Shot,
};

const LIMIT: Duration = Duration::from_secs(4);

fn offset(index: usize) -> (i32, i32) {
    let i = index as i32;
    ((i % 32) * 20 - 310, (i / 32) * 16 - 248)
}

fn visible(window: HWND, count: usize) -> Option<()> {
    let shot = Shot::take(window).ok()?;
    if shot.width <= 620 || shot.height <= 496 {
        return None;
    }
    let [b, g, r, _] = picture::DISC_COLOUR;
    (0..MAX_MARKS)
        .all(|i| {
            let (x, y) = offset(i);
            let colour = shot.at(shot.width / 2 + x, shot.height / 2 + y);
            (i < count) == (colour == [b, g, r])
        })
        .then_some(())
}

pub fn run(kind: Kind) -> Result<()> {
    if !matches!(kind, Kind::D3D11 | Kind::D3D12 | Kind::Vulkan) {
        return Err("marks supports d3d11, d3d12 or vulkan".into());
    }
    let mut game = Running(built::game()?.args([kind.name(), "45", "grid"]).stdout(Stdio::piped()).spawn()?);
    let [matrix, _] = game.addresses()?;
    let (mut host, window) = connect(kind, game.0.id())?;
    let generation = host.generation();
    host.update_atlas((picture::ATLAS, picture::ATLAS), Some(Rect::full((picture::ATLAS, picture::ATLAS))), &picture::atlas())?;
    let mut world = WorldCopy { matrix, ..WorldCopy::default() };
    println!("{} marks, overlay CPU us: calls drawn skipped mean p50 p95 p99 max", kind.name());
    for (phase, count) in [1, 100, 500, MAX_MARKS, 100].into_iter().enumerate() {
        let scale = 40. / host.size().0 as f32;
        world.marks = (0..count)
            .map(|i| {
                let (x, y) = offset(i);
                Mark { at: [AT[0] + 20., AT[1] + x as f32 * scale, AT[2] - y as f32 * scale], from: 0, sprite: picture::DISC }
            })
            .collect();
        host.show(&world)?;
        until(LIMIT, "grid pixels", || visible(window, count))?;
        thread::sleep(Duration::from_millis(500));
        measure(&host, kind, count, phase as u8 + 1)?;
        if host.generation() != generation || host.timings().lost() != 0 || visible(window, count).is_none() {
            return Err("grid, renderer or sample loss during capture".into());
        }
    }
    Ok(())
}

fn measure(host: &Host, kind: Kind, count: usize, phase: u8) -> Result<()> {
    let mut times = Vec::new();
    let mut draws = 0;
    let trace = host.timings();
    trace.select(phase);
    let end = 255 - phase;
    let start = Instant::now();
    let mut stopped = false;
    loop {
        if !stopped && start.elapsed() >= Duration::from_secs(3) {
            trace.select(end);
            stopped = true;
        }
        if start.elapsed() > LIMIT || host.counters().shown as usize != count {
            return Err("grid lost or capture timed out".into());
        }
        for sample in trace.drain() {
            if sample.api != kind.api() as u8 {
                return Err("wrong marker renderer".into());
            }
            if sample.phase == phase {
                times.push(sample.ns);
                draws += usize::from(sample.drawn);
            } else if stopped && sample.phase == end {
                trace.select(0);
                if times.len() < 100 || draws == 0 {
                    return Err("not enough marker draws".into());
                }
                println!("{count:4} {:5} {draws:5} {:5} {}", times.len(), times.len() - draws, distribution(times));
                return Ok(());
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
}
