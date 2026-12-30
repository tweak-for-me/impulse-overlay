//! Marks and picks the easy way: the SDK finds the camera by itself, once by its turns and once by the ways to it.

use std::{process::Stdio, sync::mpsc::Receiver, time::Duration};

use overlay_scan::Memory;
use overlay_sdk::{Aim, Distance, Event, Mark, Path, Pick, Shape, Sight, Sprite, Stand, Start, World};
use windows::Win32::Foundation::HWND;

use super::{
    Running, clear, find, mark_and_target, on_target,
    sdk::{heard, open, own_window},
    settled, until,
};
use crate::{
    Result, built,
    game::{
        self, FIXED, Kind, POINT,
        pick::{Mode, PIXEL, along},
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
    if off > 0.1 {
        return Err(format!("{point:?} is not {POINT:?}").into());
    }
    corner?;
    let window = find(&game::title(game.0.id())).ok_or("no window")?;
    aimed(&world, window)?;
    behind(&world, window)?;
    stands(&world, window)?;
    println!("world pick {}: {off:.3} off, a ring lies there, a mark behind it fades, a body stands", mode.name);
    Ok(())
}

/// The ring is as wide as it ever is and flat: the slope goes away from the camera. It stays so though the camera jumps every frame.
fn aimed(world: &World, window: HWND) -> Result<()> {
    // Of the disc without its rim: a dot lies over the one before.
    let dot = Sprite { corner: [5; 2], size: [6; 2], anchor: [3; 2] };
    let distance = Some(Distance { ends: [dot; 2], digits: [dot; 10], from: [0.; 3], scale: [1.; 3] });
    let aim = |at| world.aim(Some(Aim { at, edge: dot, line: dot, middle: dot, distance, reach: 100. }));
    world.atlas((picture::ATLAS, picture::ATLAS), picture::atlas());
    aim(PIXEL);
    let seen = |at: [u32; 2]| {
        let shot = Shot::take(window).ok()?;
        let [blue, green, red, _] = picture::DISC_COLOUR;
        let [x, y] = at.map(|at| at as i32);
        // The last is the end of the number's plate.
        Some([(0, 0), (-11, 0), (11, 0), (0, -11), (0, 11), (24, 0)].map(|(left, down)| shot.at(x + left, y + down) == [blue, green, red]))
    };
    let lies = Some([true, true, true, false, false, true]);
    until(Duration::from_secs(3), "a ring", || (seen(PIXEL) == lies).then_some(()))
        .map_err(|error| format!("{error}: {:?}", seen(PIXEL)))?;
    let steady = (0..SHOTS).filter(|_| seen(PIXEL) == lies).count();
    if steady < SHOTS {
        return Err(format!("the ring lay still in {steady} looks of {SHOTS}: {:?}", seen(PIXEL)).into());
    }
    const SKY: [u32; 2] = [200, 400];
    let nothing = || [PIXEL, SKY].into_iter().all(|at| seen(at) == Some([false; 6])).then_some(());
    aim(SKY);
    until(LIMIT, "no ring in the sky", nothing)?;
    aim(PIXEL);
    until(LIMIT, "the ring again", || (seen(PIXEL) == lies).then_some(()))?;
    world.aim(None);
    until(LIMIT, "no ring without an aim", nothing)
}

/// How much shows behind the surface.
const DIM: f32 = 0.35;

/// The surface under the pixel is 16 to 20 away.
fn behind(world: &World, window: HWND) -> Result<()> {
    let [x, y] = PIXEL.map(|at| at as i32);
    let seen = || Shot::take(window).ok().map(|shot| shot.at(x, y));
    let [blue, green, red, _] = picture::DISC_COLOUR;
    let (full, bare) = ([blue, green, red], seen().ok_or("no shot")?);
    world.dim(DIM);
    let put = |deeper, slack| world.marks([Mark { at: along(deeper), sprite: picture::DISC, slack, ..Mark::default() }]);
    let dim = [0, 1, 2].map(|i| DIM * f32::from(full[i]) + (1. - DIM) * f32::from(bare[i]));
    let dimmed = |seen: [u8; 3]| (0..3).all(|i| (f32::from(seen[i]) - dim[i]).abs() < 3.);
    for (deeper, slack, fades) in [(5., 1., true), (5., 0., false), (5., 100., false), (5., 1., true), (0.5, 1., false)] {
        put(deeper, slack);
        let is = |seen: [u8; 3]| if fades { dimmed(seen) } else { seen == full };
        until(LIMIT, "a mark behind the surface", || seen().filter(|&seen| is(seen)).map(drop))
            .map_err(|error| format!("{error}, {deeper} deeper with {slack}: {:?} on {bare:?}", seen()))?;
        let steady = (0..SHOTS).filter(|_| seen().is_some_and(is)).count();
        if steady < SHOTS {
            return Err(format!("{deeper} deeper with {slack} it stayed so in {steady} looks of {SHOTS}: {:?}", seen()).into());
        }
    }
    world.marks([]);
    Ok(())
}

/// A disc with its icon and what lies over its head, before the surface and behind it.
fn stands(world: &World, window: HWND) -> Result<()> {
    if !world.draws_bodies() {
        return Err("no bodies in this API".into());
    }
    let above = Sprite { anchor: [picture::ATLAS as i16 / 2, 2 * picture::ATLAS as i16], ..picture::DISC };
    let full = picture::DISC_COLOUR.map(f32::from);
    let bare = until(LIMIT, "no mark", || Shot::take(window).ok().filter(|shot| mark_and_target(shot)[0].is_none()))?;
    // The surface is small: behind it stands a small one.
    for (deeper, light, life) in [(-6., 1., 2.), (5., DIM, 0.8)] {
        let mut shape = Shape { top: 1., middle: 0.6, life, least: 0.01, most: 0.5, ..Shape::default() };
        shape.numbers[..3].copy_from_slice(&[shape.middle, 0.4, 0.25]);
        let at = along(deeper);
        let mark = Mark { at, sprite: picture::DISC, slack: 1., stand: Stand::Body([60, 220, 160, 0]) };
        world.stand([mark, Mark { sprite: above, stand: Stand::Over, ..mark }], shape);
        let view = world.view().ok_or("no view")?;
        let [x, y] =
            view.body(at, &shape).and_then(|[middle, _]| view.pixel(middle)).ok_or("it stands behind the camera")?.map(|at| at as i32);
        // The icon in its middle, and the label somewhere over it.
        let seen = || {
            let shot = Shot::take(window).ok()?;
            let is = |up: &i32| {
                let [seen, bare] = [&shot, &bare].map(|shot| shot.at(x, y - up).map(f32::from));
                (0..3).all(|i| (seen[i] - light * full[i] - (1. - light) * bare[i]).abs() < 3.)
            };
            Some([0..1, 25..y.min(90)].map(|mut ups| ups.any(|up| is(&up))))
        };
        until(LIMIT, "a body with its icon and its label", || (seen() == Some([true; 2])).then_some(()))
            .map_err(|error| format!("{error}, {deeper} deeper: {:?} at {x}, {y}", seen()))?;
    }
    world.marks([]);
    Ok(())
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
    world.marks([Mark { at: other, sprite: picture::DISC, ..Mark::default() }]);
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
    world.marks([Mark { at: POINT, sprite: picture::DISC, ..Mark::default() }]);
}

/// On its point while the camera turns and moves. Gives the ways to it if they were told meanwhile.
fn stays(world: &World, events: &Receiver<Event>, window: HWND) -> Result<Option<Vec<Path>>> {
    settled(window)?;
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
