//! Time the first use of each atlas revision by the loaded stand-in.

use std::{
    thread,
    time::{Duration, Instant},
};

use demo::{Preview, Result};
use gpui_renderer_d3d11::D3D11Session;
use overlay_host::Region;

use super::{
    Update,
    scene::{self, Fixture, HEIGHTS, WIDTH, positions, tiles},
};

const WINDOW: Duration = Duration::from_secs(4);

#[derive(Default)]
struct Counts {
    accepted: usize,
    clipped: usize,
}

fn capture(
    preview: &mut Preview,
    surface: &mut Fixture,
    partial: bool,
    update: Update,
    duration: Duration,
    counts: &mut Counts,
) -> Result<()> {
    let start = Instant::now();
    let mut next = 0;
    loop {
        let idle = preview.poll()?;
        let elapsed = start.elapsed();
        let tick = elapsed.as_nanos() * 60 / 1_000_000_000;
        if elapsed >= duration {
            if idle {
                return Ok(());
            }
            if elapsed >= duration + Duration::from_secs(2) {
                return Err("unfinished atlas paint".into());
            }
        } else if tick >= next {
            next = tick + 1;
            let change = if counts.accepted.is_multiple_of(2) { update } else { Update::Static };
            let scene = &surface.scenes[change as usize];
            preview.request()?;
            let accepted = scene::draw(&mut surface.renderer, scene, |frame| {
                // SAFETY: GPUI shares this context only with our single-threaded producer and poll loop.
                unsafe {
                    if partial {
                        let snapshot = tiles(update, counts.accepted as u64 + 1);
                        preview.write_tiles(frame.device, frame.size, &snapshot, |target, damage| {
                            counts.clipped += usize::from(scene::repaint(frame, target, damage)?);
                            Ok(())
                        })
                    } else {
                        preview.write(frame.device, frame.size, |target| Ok(frame.write(target)?))
                    }
                }
            })?;
            counts.accepted += usize::from(accepted);
        }
        thread::sleep(Duration::from_millis(1));
    }
}

pub fn run(session: &D3D11Session, api: &str, mode: &str, change: &str) -> Result<()> {
    let partial = match mode {
        "partial" => true,
        "full" => false,
        _ => return Err("choose full or partial".into()),
    };
    let update = match change {
        "map" => Update::Map,
        "bar" => Update::Bar,
        _ => return Err("choose map or bar".into()),
    };
    let mut preview = Preview::new(api, true)?;
    let (w, h) = preview.size();
    let mut surface = Fixture::atlas(session, [w, h])?;
    let panes = positions([w, h]);
    let bounds = tiles(Update::Static, 0);
    let regions: [_; HEIGHTS.len()] = std::array::from_fn(|i| Region { source: bounds[i].bounds, at: panes[i].map(|n| n as i32) });
    preview.regions((WIDTH, HEIGHTS.iter().sum()), &regions)?;
    let mut counts = Counts::default();
    capture(&mut preview, &mut surface, partial, update, Duration::from_secs(1), &mut counts)?;
    let warmup = counts.accepted;
    counts.clipped = 0;
    preview.begin(false, WINDOW)?;
    capture(&mut preview, &mut surface, partial, update, WINDOW, &mut counts)?;
    println!("{api} {mode} {change}: {} callbacks, {} clipped", preview.callbacks(), counts.clipped);
    if partial && (counts.clipped == 0 || counts.clipped != counts.accepted - warmup) {
        return Err("not every timed write was clipped".into());
    }
    preview.finish()
}
