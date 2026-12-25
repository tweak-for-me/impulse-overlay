//! GPUI offscreen writes and SDR composition on one D3D11 immediate context.

mod clock;
mod compose;
mod first;
mod game;
mod scene;

use demo::Result;
use gpui_renderer_d3d11::D3D11Session;
use windows::{
    Win32::Graphics::{
        Direct3D11::*,
        Dxgi::{
            Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
            IDXGIDevice,
        },
    },
    core::Interface,
};

use clock::{Clock, Samples};
use compose::Blend;
use game::Game;
use scene::Surface;

const SLOTS: usize = 3;
type Extent = [u32; 2];

fn texture([width, height]: Extent) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Layout {
    Screen,
    Separate,
    Atlas,
    Partial,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Update {
    Static,
    Map,
    All,
    Bar,
    Split,
}

impl Update {
    const CASES: [Self; 5] = [Self::Static, Self::Map, Self::All, Self::Bar, Self::Split];

    fn redraw(self, index: usize) -> bool {
        match self {
            Self::Static => false,
            Self::Map => index == 0,
            Self::All => true,
            Self::Bar => index == 1,
            Self::Split => index == 1 || index == 3,
        }
    }
}

struct Trial {
    layout: Layout,
    surfaces: Vec<Surface>,
    blend: Blend,
}

impl Trial {
    fn new(session: &D3D11Session, layout: Layout, screen: Extent) -> Result<Self> {
        let count = if layout == Layout::Separate { scene::HEIGHTS.len() } else { 1 };
        let surfaces = (0..count).map(|i| Surface::new(session, layout, screen, i)).collect::<Result<Vec<_>>>()?;
        let blend = Blend::new(&surfaces[0].device()?, screen, &surfaces)?;
        Ok(Self { layout, surfaces, blend })
    }

    fn seed(&mut self, game: &Game) -> Result<()> {
        for surface in &mut self.surfaces {
            surface.write(0, Update::Static)?;
        }
        game.drain()
    }

    fn draw(&mut self, game: &Game, update: Update, slot: usize, alternate: bool) -> Result<()> {
        for (i, surface) in self.surfaces.iter_mut().enumerate() {
            if update != Update::Static && (self.layout != Layout::Separate || update.redraw(i)) {
                surface.write(slot, if alternate { update } else { Update::Static })?;
            }
        }
        self.blend.draw(&game.ctx, &game.target, &self.surfaces);
        Ok(())
    }
}

fn median(data: &mut [f64]) -> f64 {
    data.sort_unstable_by(f64::total_cmp);
    (data[(data.len() - 1) / 2] + data[data.len() / 2]) * 0.5
}

#[derive(Default)]
struct ClockStats {
    medians: Vec<f64>,
    p95: Vec<f64>,
    p99: Vec<f64>,
    max: f64,
}

impl ClockStats {
    fn add(&mut self, mut values: Vec<f64>) {
        self.medians.push(median(&mut values));
        self.p95.push(values[(values.len() * 95).div_ceil(100) - 1]);
        self.p99.push(values[(values.len() * 99).div_ceil(100) - 1]);
        self.max = self.max.max(values[values.len() - 1]);
    }

    fn summary(&mut self) -> String {
        let mid = median(&mut self.medians);
        let (lo, hi) = (self.medians[0], self.medians[self.medians.len() - 1]);
        format!("{mid:.2} [{lo:.2},{hi:.2}] {:.2} {:.2} {:.2}", median(&mut self.p95), median(&mut self.p99), self.max)
    }
}

#[derive(Default)]
struct Report {
    gpu: ClockStats,
    cpu: ClockStats,
}

impl Report {
    fn add(&mut self, samples: Samples) {
        self.gpu.add(samples.gpu);
        self.cpu.add(samples.cpu);
    }

    fn print(&mut self, layout: Layout, update: Update) {
        println!("{update:6?} {layout:8?} GPU {} CPU {}", self.gpu.summary(), self.cpu.summary());
    }
}

fn run(session: &D3D11Session, screen: Extent, check: bool, partial: bool) -> Result<()> {
    use Layout::*;
    let layouts: &[Layout] = if partial { &[Atlas, Partial] } else { &[Screen, Separate, Atlas] };
    let mut trials = layouts.iter().map(|&layout| Trial::new(session, layout, screen)).collect::<Result<Vec<_>>>()?;
    let device = trials[0].surfaces[0].device()?;
    // SAFETY: querying the adapter of the live session.
    let name = unsafe { device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()?.Description };
    let game = Game::new(&device, screen)?;
    game.verify(&mut trials)?;
    println!("{} {}x{} pixels match", String::from_utf16_lossy(&name).trim_matches('\0'), screen[0], screen[1]);
    let clock = Clock::new(&device)?;
    let measure = |trial: &mut Trial, change, batches| {
        clock.measure(&game.ctx, batches, || game.reset(), |slot, alternate| trial.draw(&game, change, slot, alternate))
    };
    if !check {
        // The first layout otherwise starts at desktop GPU clocks.
        measure(&mut trials[0], Update::All, 500)?;
    }
    let changes: &[Update] = if partial { &Update::CASES } else { &[Update::Static, Update::Map, Update::All] };
    let mut reports: [[Report; 3]; Update::CASES.len()] = Default::default();
    let permutations = [[0, 1, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0], [1, 0, 2], [0, 2, 1]];
    for (round, order) in permutations.iter().enumerate() {
        for step in 0..changes.len() {
            let j = (round + step) % changes.len();
            for &i in order {
                let Some(&layout) = layouts.get(i) else { continue };
                // Compare both write modes on the same physical textures and renderer.
                let trial = if partial {
                    trials[0].surfaces[0].start_atlas(layout == Partial);
                    &mut trials[0]
                } else {
                    &mut trials[i]
                };
                trial.seed(&game)?;
                let samples = measure(trial, changes[j], if check { 2 } else { 100 })?;
                reports[j][i].add(samples);
            }
        }
        if check {
            return Ok(());
        }
    }
    for (row, &update) in reports.iter_mut().zip(changes) {
        for (report, trial) in row.iter_mut().zip(&trials) {
            report.print(trial.layout, update);
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let session = D3D11Session::new(true)?;
    let (check, partial) = match args.as_slice() {
        [] => (false, false),
        ["damage"] => (false, true),
        ["check"] => (true, false),
        ["damage", "check"] => (true, true),
        ["first", api, mode, change] => return first::run(&session, api, mode, change),
        _ => return Err("widgets [damage] [check] | first <api> <full|partial> <map|bar>".into()),
    };
    if partial {
        scene::verify_damage(&session)?;
    }
    if !check {
        println!("6 rounds x 300 frames, us/frame: median [range of medians] p95 p99 max");
    }
    for screen in [[1920, 1080], [2560, 1440], [3840, 2160]] {
        run(&session, screen, check, partial)?;
    }
    Ok(())
}
