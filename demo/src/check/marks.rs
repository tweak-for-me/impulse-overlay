//! A point picked once and a fixed grid, seen by a moving camera.

use camera::Depth;

use overlay_host::{MAX_MARKS, Mark, Rect, WorldCopy};
use std::{
    array::from_fn,
    process::Stdio,
    thread,
    time::{Duration, Instant},
};
use windows::Win32::Foundation::HWND;

use super::{Running, connect, until};
use crate::{
    Result, built,
    game::{AT, Kind, pick::along},
    host::Host,
    measure::distribution,
    picture,
    shot::Shot,
};

const LIMIT: Duration = Duration::from_secs(4);

pub fn depth(kind: Kind) -> Result<()> {
    let mut game = Running(built::game()?.args([kind.name(), "15", "depth"]).stdout(Stdio::piped()).spawn()?);
    let [matrix, _] = game.addresses()?;
    let (mut host, window) = connect(kind, game.0.id())?;
    let (width, height) = host.size();
    let aspect = width as f32 / height as f32;

    let (raw, uv, sample) = crate::game::depth_sample(aspect);
    let view = Depth::of(&raw, aspect, false).ok_or("no depth projection")?;
    let at = view.pick(uv, sample).ok_or("no surface")?;
    let pixels = picture::atlas();
    let marks = vec![Mark { at, sprite: picture::DISC, ..Mark::default() }];
    host.show(&WorldCopy { matrix, marks, ..Default::default() })?;

    let (mut left, mut right, mut worst) = (false, false, 0f32);
    until(LIMIT, "a fixed mark on both sides of the screen", || {
        if let Err(error) = host.update_atlas((picture::ATLAS, picture::ATLAS), None, &pixels) {
            return Some(Err(error));
        }
        let [mark, target] = super::mark_and_target(&Shot::take(window).ok()?);
        let ([x, y], [tx, ty]) = (mark?, target?);
        worst = worst.max((x - tx).hypot(y - ty));
        left |= tx < width as f32 / 3.;
        right |= tx > width as f32 * 2. / 3.;
        (left && right).then_some(Ok(()))
    })??;
    println!("{}: picked {at:?}, at most {worst:.2} px off", kind.name());
    if worst > 1.5 {
        return Err("the mark moved off the surface".into());
    }
    Ok(())
}

fn answer(host: &Host) -> Result<overlay_host::Pick> {
    let start = Instant::now();
    loop {
        if let Some(result) = host.picked() {
            return Ok(result);
        }
        let left = LIMIT.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Err(format!("pick timed out: {}", host.note()).into());
        }
        host.wait_for_input(left);
    }
}

pub fn pick(mode: &crate::game::pick::Mode) -> Result<()> {
    use crate::game::{POINT, pick::PIXEL};
    use overlay_host::Pick;

    let how = mode.name;
    let mut game = Running(built::game()?.args(["pick", "30", how]).stdout(Stdio::piped()).spawn()?);
    let [matrix, _] = game.addresses()?;
    let (mut host, window) = connect(mode.kind, game.0.id())?;
    host.pick(PIXEL)?;
    if answer(&host)? != Pick::NoCamera {
        return Err("picked without a camera".into());
    }
    let mut world = WorldCopy { matrix, flip: mode.upside_down, ..Default::default() };
    host.show(&world)?;
    host.pick([1, 1])?;
    let empty = answer(&host)?;
    if empty != Pick::Clear {
        return Err(format!("cleared corner: {empty:?}").into());
    }

    let trace = host.timings();
    trace.select(1);
    let (mut times, mut latency) = (Vec::new(), Vec::new());
    let mut at = [0.; 3];
    let mut worst = 0f32;
    for _ in 0..64 {
        let start = Instant::now();
        host.pick(PIXEL)?;
        let pick = answer(&host)?;
        latency.push(start.elapsed().as_nanos() as u64);
        let Pick::Point(point) = pick else { return Err(format!("no point: {pick:?}").into()) };
        at = point;
        worst = worst.max(camera::length([0, 1, 2].map(|i| point[i] - POINT[i])));
        times.extend(trace.drain().map(|sample| sample.ns));
    }
    trace.select(0);
    // The first of several samples is not in the pixel's middle.
    let most = if mode.samples > 1 { 0.05 } else { 0.001 };
    if worst > most || times.is_empty() || trace.lost() != 0 || host.counters().drawn != 0 {
        return Err(format!("pick without UI: {at:?}, worst {worst}, frames {}", times.len()).into());
    }
    println!("{how}, 64 picks, worst {worst:.6} units, {} Presents, CPU us mean p50 p95 p99 max {}", times.len(), distribution(times));
    println!("Request to reply, us mean p50 p95 p99 max {}", distribution(latency));
    let pixels = picture::atlas();
    world.marks.push(Mark { at, sprite: picture::DISC, ..Mark::default() });
    host.show(&world)?;
    until(LIMIT, "picked point on the triangle", || {
        if let Err(error) = host.update_atlas((picture::ATLAS, picture::ATLAS), None, &pixels) {
            return Some(Err(error));
        }
        super::on_target(window).filter(|&off| off <= 1.5).map(Ok)
    })??;
    host.pick([0, 0])?;
    host.pick(PIXEL)?;
    if !matches!(answer(&host)?, Pick::Point(_)) {
        return Err("new click did not supersede the previous one".into());
    }
    walls(&mut host, world)
}

/// What it costs to tell which marks stand behind the surface.
fn walls(host: &mut Host, mut world: WorldCopy) -> Result<()> {
    const PLACES: i32 = 60;
    for (phase, slack) in [(1, 0.), (2, 1.), (3, 0.), (4, 1.)] {
        let place = |at: i32| [0., at as f32 % 10. * -3., (at / 10) as f32 * -3.];
        let mark = |at| Mark { at: from_fn(|i| along(5.)[i] + place(at)[i]), sprite: picture::DISC, slack, ..Mark::default() };
        world.marks = (0..PLACES).flat_map(|at| [mark(at); 4]).collect();
        host.show(&world)?;
        thread::sleep(Duration::from_millis(500));
        let trace = host.timings();
        trace.drain().for_each(drop);
        trace.select(phase);
        thread::sleep(Duration::from_millis(1500));
        trace.select(0);
        let times: Vec<_> = trace.drain().filter(|sample| sample.phase == phase).map(|sample| sample.ns).collect();
        if times.len() < 100 {
            return Err(format!("{} Presents of marks", times.len()).into());
        }
        println!(
            "{} marks, slack {slack}, {} Presents, CPU us mean p50 p95 p99 max {}",
            world.marks.len(),
            times.len(),
            distribution(times)
        );
    }
    Ok(())
}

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
                Mark { at: [AT[0] + 20., AT[1] + x as f32 * scale, AT[2] - y as f32 * scale], sprite: picture::DISC, ..Mark::default() }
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
