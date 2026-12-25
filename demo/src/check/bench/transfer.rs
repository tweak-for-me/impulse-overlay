//! Compare the two D3D11 CPU upload paths on the same producer clock.

use std::time::Duration;

use overlay_host::Rect;

use super::{LIMIT, probes, until};
use crate::{
    Result,
    check::{connect, gpu},
    game::{Kind, load::Config},
    host::Host,
    picture::{self, Card},
};

pub fn run(mode: &str, phase: &str, duration: Duration, config: Config) -> Result<()> {
    if !matches!(mode, "sync" | "async") || !matches!(phase, "sparse" | "full") || !(2..=60).contains(&duration.as_secs()) {
        return Err("upload <sync|async> <sparse|full> [2-60 seconds] [passes] [size]".into());
    }
    let sync = mode == "sync";
    let kind = Kind::D3D11;
    let mut game = gpu::configured(kind, false, config)?;
    let (mut host, window) = connect(kind, game.0.id())?;
    let size @ (width, height) = config.ui();
    let (w, h) = host.size();
    if (w, h) != config.target() {
        return Err("unexpected render target".into());
    }
    host.place(((w - width) / 2) as i32, ((h - height) / 2) as i32);
    let mut card = Card::new(size);
    let submit = |host: &mut Host, damage, pixels: &[u8]| {
        if sync { host.update(size, Some(damage), pixels) } else { host.submit_pixels(size, damage, pixels) }
    };
    for frame in [20, if size == picture::SIZE { 100 } else { (width - 100) / 3 }, 21, 22] {
        let square = card.square(frame);
        let (damage, pixels) = card.paint(frame);
        if !submit(&mut host, damage.unwrap_or(Rect::full(size)), pixels)? || host.copy_queue() {
            return Err("unexpected D3D11 warmup upload".into());
        }
        if !sync {
            host.wait()?.ok_or("warmup did not publish")?;
        }
        until(LIMIT, "uploaded square", || probes::square(window, size, square).then_some(()))?;
    }
    until(LIMIT, "card pixels", || probes::visible(window, size))?;
    let capture = gpu::paced(&mut host, duration, sync, |capture, host, tick| {
        let (damage, pixels) = card.paint(tick as u32 + 23);
        if let Some(patch) = if phase == "full" { Some(Rect::full(size)) } else { damage } {
            capture.submit(host, |host| submit(host, patch, pixels))?;
        }
        Ok(())
    })?;
    capture.finish(&host, kind, &mut game)
}
