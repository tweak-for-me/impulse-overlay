//! One capture clock and workload for all backends. Only the stand-in waits for a free game buffer.

pub(crate) mod composition;
mod d3d11;
mod d3d12;
pub(super) mod frames;
mod raster;

use std::{
    io::Read,
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{LUID, RECT},
    Graphics::Dxgi::{DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT},
    UI::WindowsAndMessaging::{HWND_TOP, SWP_NOSIZE, SetWindowPos},
};

use super::{Kind, SIZES, chain_desc, pump, title, window};
use crate::{Result, measure, picture};
use frames::Frame;

const BUFFERS: u32 = 4;
const PRESETS: [(&str, (u32, u32)); 4] = [("card", SIZES[0]), ("1080p", (1920, 1080)), ("1440p", (2560, 1440)), ("2160p", (3840, 2160))];

#[derive(Clone, Copy)]
pub struct Config {
    passes: u32,
    preset: usize,
}

impl Config {
    pub fn parse(kind: Kind, args: &[&str]) -> Result<Self> {
        if !matches!(kind, Kind::D3D12 | Kind::D3D11 | Kind::Vulkan) {
            return Err("load supports d3d12, d3d11 or vulkan".into());
        }
        let passes = args.first().map_or(Ok(40), |s| s.parse())?;
        if !(1..=64).contains(&passes) {
            return Err("use 1 to 64 shader passes".into());
        }
        let name = args.get(1).copied().unwrap_or("card");
        let preset = PRESETS.iter().position(|&(n, _)| n == name).filter(|_| args.len() <= 2).ok_or("use card, 1080p, 1440p or 2160p")?;
        Ok(Self { passes, preset })
    }

    pub fn args(self) -> [String; 2] {
        [self.passes.to_string(), PRESETS[self.preset].0.to_owned()]
    }

    pub fn target(self) -> (u32, u32) {
        PRESETS[self.preset].1
    }

    pub fn ui(self) -> (u32, u32) {
        if self.preset == 0 { picture::SIZE } else { self.target() }
    }

    pub(super) fn iterations(self) -> u32 {
        let area = |(w, h)| u64::from(w) * u64::from(h);
        let pixels = area(self.target());
        ((u64::from(self.passes) * 192 * area(SIZES[0]) + pixels / 2) / pixels) as u32
    }

    pub(super) fn constants(self) -> [u32; 4] {
        let (width, height) = self.target();
        [self.iterations(), width, height, 0]
    }

    fn chain(self) -> DXGI_SWAP_CHAIN_DESC1 {
        let (width, height) = self.target();
        DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            BufferCount: BUFFERS,
            Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
            ..chain_desc()
        }
    }

    pub fn probes(self) -> [RECT; 2] {
        let (width, height) = self.target();
        let (x, y) = (width as i32 / 2, height as i32 / 2);
        let scale = width.div_ceil(SIZES[0].0) as i32;
        let margin = 4 * scale;
        [
            RECT { left: 0, top: 0, right: 32 * scale, bottom: 32 * scale },
            RECT { left: x - margin, top: y - margin, right: x + margin, bottom: y + margin },
        ]
    }
}

pub(super) trait Backend {
    fn media(&self) -> Option<windows::Win32::Graphics::Dxgi::IDXGISwapChainMedia> {
        None
    }
    /// The adapter the game renders on, or `None` when the backend cannot say.
    fn adapter(&self) -> Option<LUID> {
        None
    }
    fn frame(&mut self, frames: &mut [Frame], start: i64) -> Result<Frame>;
    fn drain(&mut self, frames: usize) -> Result<()>;
    fn finish(&self, frames: &mut [Frame]) -> Result<()>;
}

pub fn run(kind: Kind, limit: Duration, config: Config, mode: &str) -> Result<()> {
    if !(1..=400).contains(&limit.as_secs()) {
        return Err("invalid stand-in lifetime".into());
    }
    let front = mode == "front";
    let size = if kind == Kind::Vulkan || front { config.target() } else { SIZES[0] };
    let window = window(size, &title(std::process::id()))?;
    if front {
        // SAFETY: our own window.
        unsafe { SetWindowPos(window, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOSIZE)? };
        overlay_window::place::focus(window);
    }
    let mut game: Box<dyn Backend> = match kind {
        Kind::D3D12 => Box::new(d3d12::Game::new(window, config)?),
        Kind::D3D11 => Box::new(d3d11::Game::new(window, config)?),
        Kind::Vulkan => Box::new(super::vulkan::load::Game::new(window, config)?),
        _ => return Err("unsupported load API".into()),
    };
    let panel = (mode == "panel").then(|| composition::Panel::new(window, game.adapter())).transpose()?;
    let phases: &[&str] = match mode {
        "load" => &measure::Workload::NAMES,
        "front" => &crate::check::bench::over::PHASES,
        _ => &["producer"],
    };
    let single = phases.len() == 1;
    let mut modes = single.then(|| composition::Modes::new(game.media(), 16));
    println!(
        "load {}: {} reference passes, {} iterations/pixel, target {:?}, client {:?}",
        kind.name(),
        config.passes,
        config.iterations(),
        config.target(),
        size
    );
    // The parent closes stdin after sending all QPC intervals. No frame writes to a pipe.
    let ranges = thread::spawn(|| std::io::read_to_string(std::io::stdin().take(1024)));
    let started = Instant::now();
    let mut frames = Vec::with_capacity(32768);
    let capture = (|| -> Result<()> {
        let mut before = measure::now()?;
        while !ranges.is_finished() {
            if started.elapsed() > limit || frames.len() >= 500_000 {
                return Err("load capture exceeded its time or frame limit".into());
            }
            pump(false);
            if let Some(modes) = &mut modes {
                modes.sample(frames.len())?;
            }
            let frame = game.frame(&mut frames, before)?;
            before = frame.end;
            frames.push(frame);
        }
        Ok(())
    })();
    if let Err(error) = game.drain(frames.len()) {
        // A hung device may still reference these lists until the stand-in exits.
        std::mem::forget(game);
        return match capture {
            Ok(()) => Err(error),
            Err(frame) => Err(format!("{frame}; drain: {error}").into()),
        };
    }
    capture?;
    game.finish(&mut frames)?;
    let ranges = ranges.join().map_err(|_| "lost capture intervals")??;
    // Producer and panel runs have exactly one interval; game frames, panel and media all use it.
    if single {
        let (start, end) = frames::producer(&ranges)?;
        if let Some(panel) = panel {
            panel.finish(start, end)?;
        }
        if let Some(modes) = modes {
            modes.report("game", start, end);
        }
    }
    frames::report(&frames, &ranges, phases)
}

#[test]
fn fixed_work_budget_survives_the_child_arguments() -> Result<()> {
    let parse = |args: &[&str]| Config::parse(Kind::D3D12, args);
    let card = parse(&[])?;
    assert_eq!((card.target(), card.ui(), card.iterations()), (SIZES[0], picture::SIZE, 7680));
    for (name, target) in &PRESETS[1..] {
        let [passes, size] = parse(&["40", name])?.args();
        let config = parse(&[&passes, &size])?;
        assert_eq!((config.target(), config.ui()), (*target, *target));
        let area = u64::from(target.0 * target.1);
        let work = u64::from(config.iterations()) * area;
        assert!(work.abs_diff(7680 * 900 * 560) <= area / 2);
    }
    assert!(parse(&["0"]).is_err() && parse(&["65"]).is_err() && parse(&["40", "1081p"]).is_err());
    assert!(Config::parse(Kind::OpenGl, &[]).is_err());
    Ok(())
}
