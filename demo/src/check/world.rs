//! Marks and picks the easy way: the SDK finds the camera by itself, once by its turns and once by the ways to it.

use std::{process::Stdio, sync::mpsc::Receiver, time::Duration};

use overlay_scan::Memory;
use overlay_sdk::{Event, Mark, Path, Pick, Sight, Start, World};
use windows::Win32::Foundation::HWND;

use super::{
    Running, clear, find, mark_and_target, on_target,
    sdk::{heard, open, own_window},
    until,
};
use crate::{
    Result, built,
    game::{
        self, FIXED, Kind, POINT,
        pick::{Mode, PIXEL},
    },
    picture,
    shot::Shot,
};

const LIMIT: Duration = Duration::from_secs(8);
const SHOTS: usize = 40;

pub fn run(kind: Kind) -> Result<()> {
    let name = kind.name();
    let mut game = Running(built::game()?.args([name, "50", "depth"]).stdout(Stdio::piped()).spawn()?);
    let [matrix, _] = game.addresses()?;
    let pid = game.0.id();
    let window = until(LIMIT, "the stand-in", || find(&game::title(pid)).filter(|&window| clear(window).is_some()))?;
    let (overlay, events) = open(pid, false)?;

    let world = overlay.world(Vec::new(), Start::Now)?;
    mark(&world);
    sight(&events, "a turn is asked for", |sight| (*sight == Sight::Turn).then_some(()))?;
    let paths = stays(&world, &events, window)?;
    let paths = match paths {
        Some(paths) => paths,
        None => sight(&events, "the ways to it", |sight| if let Sight::Paths(paths) = sight { Some(paths.clone()) } else { None })?,
    };
    // The first of the next world is still answered.
    picked(&world, &events, PIXEL)?;
    drop(world);
    until(LIMIT, "no mark after its world", || mark_and_target(&Shot::take(window).ok()?)[0].is_none().then_some(()))?;

    let world = overlay.world(paths, Start::InPlay)?;
    mark(&world);
    let first = sight(&events, "the camera by the ways to it", |sight| Some(sight.clone()))?;
    if first != Sight::Found {
        return Err(format!("{first:?} though the ways were known").into());
    }
    stays(&world, &events, window)?;
    if Memory::of(pid)?.camera(matrix as usize, FIXED.0 as f32 / FIXED.1 as f32).is_none() {
        return Err("the stand-in has no camera".into());
    }
    // It draws nothing with depth.
    let never = !matches!(kind.api(), overlay_host::Api::D3D11 | overlay_host::Api::D3D12 | overlay_host::Api::Vulkan);
    match picked(&world, &events, PIXEL)? {
        Pick::Unsupported if never => {}
        Pick::Missed(_) if !never => {}
        other => return Err(format!("{name}: picked {other:?}").into()),
    }
    println!("world {name}: ok");
    Ok(())
}

pub fn pick(mode: &Mode) -> Result<()> {
    let mut game = Running(built::game()?.args(["pick", "30", mode.name]).stdout(Stdio::piped()).spawn()?);
    let [matrix, _] = game.addresses()?;
    let (overlay, events) = open(game.0.id(), false)?;
    // Its camera never turns.
    let world = overlay.world(Memory::of(game.0.id())?.paths_to(&[matrix as usize])?, Start::InPlay)?;
    let point = until(LIMIT, "a point of the scene", || match picked(&world, &events, PIXEL) {
        Ok(Pick::Point(at)) => Some(at),
        _ => None,
    })?;
    let off = camera::length([0, 1, 2].map(|i| point[i] - POINT[i]));
    let corner = until(LIMIT, "the sky", || picked(&world, &events, [1, 1]).ok().filter(|pick| *pick == Pick::Sky));
    println!("world pick {}: {off:.3} off", mode.name);
    if off > 0.1 { Err(format!("{point:?} is not {POINT:?}").into()) } else { corner.map(drop) }
}

/// In a window over the game: no DLL, and nothing to pick a point with.
pub fn over() -> Result<()> {
    let mut game = Running(built::game()?.args(["pick", "30", "d3d11"]).stdout(Stdio::piped()).spawn()?);
    let [matrix, _] = game.addresses()?;
    let (overlay, events) = open(game.0.id(), true)?;
    let world = overlay.world(Memory::of(game.0.id())?.paths_to(&[matrix as usize])?, Start::InPlay)?;
    sight(&events, "the camera", |sight| (*sight == Sight::Found).then_some(()))?;
    mark(&world);
    let marked = || mark_and_target(&Shot::take(own_window()?).ok()?)[0];
    // The camera walks on between a look at the mark and one at the camera.
    let on = |point| {
        let mut way = Vec::new();
        until(LIMIT, "a mark on its point", || {
            way.push(world.view()?.pixel(point)?);
            let seen = marked()?;
            way.iter().any(|at| (seen[0] - at[0]).hypot(seen[1] - at[1]) < 1.5).then_some(())
        })
    };
    on(POINT)?;
    let other = [POINT[0], POINT[1] + 3., POINT[2] - 2.];
    world.marks([Mark { at: other, sprite: picture::DISC }]);
    on(other)?;
    if picked(&world, &events, PIXEL)? != Pick::Unsupported {
        return Err("picked over the game".into());
    }
    if world.frame() != overlay_window::Game::of(game.0.id())?.area().map(|area| (area.width, area.height)) {
        return Err(format!("the game's frame is not {:?}", world.frame()).into());
    }
    let card = overlay.layer(0);
    card.show([0, 0], overlay_sdk::Pixels { size: (4, 4), bgra: vec![255; 64], damage: None });
    on(other)?;
    drop(world);
    until(LIMIT, "no mark after its world", || marked().is_none().then_some(()))?;
    println!("world over: ok");
    Ok(())
}

fn mark(world: &World) {
    world.atlas((picture::ATLAS, picture::ATLAS), picture::atlas());
    world.marks([Mark { at: POINT, sprite: picture::DISC }]);
}

/// On its point while the camera turns and moves. Gives the ways to it if they were told meanwhile.
fn stays(world: &World, events: &Receiver<Event>, window: HWND) -> Result<Option<Vec<Path>>> {
    until(LIMIT, "a mark", || on_target(window))?;
    let off: Vec<f32> = (0..SHOTS).filter_map(|_| on_target(window)).collect();
    let worst = off.iter().copied().fold(0., f32::max);
    if off.len() < SHOTS / 2 || worst > 1.5 {
        return Err(format!("the mark does not stay on its target: {off:.1?}").into());
    }
    let view = world.view().ok_or("no view")?;
    let [x, y] = view.pixel(POINT).ok_or("the point is behind the camera")?;
    if view.up != 2 || !(0. ..FIXED.0 as f32).contains(&x) || !(0. ..FIXED.1 as f32 / 2.).contains(&y) {
        return Err(format!("{view:?}, the point at {x}, {y}").into());
    }
    let paths = events.try_iter().find_map(|event| if let Event::Sight(Sight::Paths(paths)) = event { Some(paths) } else { None });
    Ok(paths)
}

fn sight<T>(events: &Receiver<Event>, what: &str, mut take: impl FnMut(&Sight) -> Option<T>) -> Result<T> {
    heard(events, what, |event| if let Event::Sight(sight) = event { take(sight) } else { None })
}

fn picked(world: &World, events: &Receiver<Event>, pixel: [u32; 2]) -> Result<Pick> {
    world.pick(pixel);
    heard(events, "a pick", |event| match event {
        Event::Picked { at, pick } if *at == pixel => Some(pick.clone()),
        _ => None,
    })
}
