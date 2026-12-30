//! Scenes to pick from: the camera jumps along the ray of one pixel every frame, so that depth and camera of two frames never fit.

use std::{
    io::Write,
    time::{Duration, Instant},
};

use camera::Pose;
use windows::Win32::Foundation::{HWND, RECT};

use super::{FIXED, Kind, POINT, d3d11, d3d12, pump, title, vulkan, window};
use crate::Result;

/// The texel under its centre has the same centre in a view of `LESS`.
pub const PIXEL: [u32; 2] = [FIXED.0 * 3 / 4 + 2, FIXED.1 / 4 + 2];
const LESS: (u32, u32) = (FIXED.0 / 5 * 3, FIXED.1 / 5 * 3);
const HALF: i32 = 28;

pub struct Mode {
    pub name: &'static str,
    pub kind: Kind,
    /// Cleared for an interface before the Present.
    pub(super) cleared: bool,
    /// Its depth is no shader's to read.
    pub(super) copied: bool,
    /// With the barriers D3D12 got later, or without the passes older than Vulkan 1.3.
    pub(super) newer: bool,
    /// The view lies in the corner of a larger texture.
    pub(super) corner: bool,
    /// The same with dynamic resolution: the texture is as large as the screen.
    pub(super) dynamic: bool,
    pub samples: u32,
    /// Every other frame is generated: nothing is drawn with depth.
    pub(super) generated: bool,
    /// The camera draws it so, as Unity's does in Direct3D.
    pub upside_down: bool,
    /// Its matrix tells of a depth that grows the other way than the one it draws.
    pub(super) backwards: bool,
}

const fn of(name: &'static str, kind: Kind) -> Mode {
    let old = matches!(kind, Kind::D3D11);
    Mode {
        name,
        kind,
        cleared: !old,
        copied: !old,
        newer: false,
        corner: false,
        dynamic: false,
        samples: 1,
        generated: false,
        upside_down: false,
        backwards: false,
    }
}

pub const MODES: [Mode; 18] = [
    of("d3d11", Kind::D3D11),
    Mode { copied: true, ..of("d3d11-copy", Kind::D3D11) },
    Mode { cleared: true, ..of("d3d11-clear", Kind::D3D11) },
    Mode { cleared: true, copied: true, ..of("d3d11-clear-copy", Kind::D3D11) },
    Mode { cleared: true, corner: true, ..of("d3d11-corner", Kind::D3D11) },
    Mode { cleared: true, dynamic: true, ..of("d3d11-dynamic", Kind::D3D11) },
    Mode { cleared: true, samples: 4, ..of("d3d11-samples", Kind::D3D11) },
    Mode { cleared: true, upside_down: true, ..of("d3d11-upside-down", Kind::D3D11) },
    of("d3d12", Kind::D3D12),
    Mode { newer: true, ..of("d3d12-enhanced", Kind::D3D12) },
    Mode { corner: true, ..of("d3d12-corner", Kind::D3D12) },
    Mode { dynamic: true, ..of("d3d12-dynamic", Kind::D3D12) },
    Mode { generated: true, ..of("d3d12-generated", Kind::D3D12) },
    Mode { newer: true, ..of("vulkan", Kind::Vulkan) },
    of("vulkan-passes", Kind::Vulkan),
    Mode { corner: true, ..of("vulkan-corner", Kind::Vulkan) },
    Mode { newer: true, dynamic: true, ..of("vulkan-dynamic", Kind::Vulkan) },
    Mode { backwards: true, ..of("vulkan-backwards", Kind::Vulkan) },
];

impl Mode {
    pub(super) fn texture(&self) -> (u32, u32) {
        (FIXED.0, if self.corner { FIXED.0 } else { FIXED.1 })
    }

    pub(super) fn view(&self) -> (u32, u32) {
        if self.dynamic { LESS } else { FIXED }
    }

    /// A slope around the pixel, in the view, row after row: how much of the pixel's depth each has.
    pub(super) fn slope(&self) -> impl Iterator<Item = (RECT, f32)> {
        let (width, height) = self.view();
        let square = around([PIXEL[0] * width / FIXED.0, PIXEL[1] * height / FIXED.1]);
        (-HALF..=HALF)
            .zip(square.top..)
            .map(move |(down, top)| (RECT { top, bottom: top + 1, ..square }, 1. + 2. * down as f32 / height as f32))
    }

    pub fn names() -> String {
        MODES.map(|mode| mode.name).join("|")
    }

    pub fn parse(name: &str) -> Result<&'static Self> {
        MODES.iter().find(|mode| mode.name == name).ok_or_else(|| format!("{name}: {}", Self::names()).into())
    }
}

/// The camera's matrix, as the overlay reads it, and the point behind it, for a shader.
pub(super) struct Walk {
    camera: Box<[f32; 20]>,
    ahead: f32,
    /// Its near plane.
    near: f32,
    upside_down: bool,
    backwards: bool,
    start: Instant,
    time: Duration,
}

impl Walk {
    fn new(time: Duration, mode: &Mode) -> Result<Self> {
        let mut camera = Box::new([0.; 20]);
        camera[16..19].copy_from_slice(&POINT);
        super::scene::known(camera.as_ptr());
        writeln!(std::io::stdout(), "{} 0", camera.as_ptr() as u64)?;
        std::io::stdout().flush()?;
        let &Mode { upside_down, backwards, .. } = mode;
        // Told the wrong way only what is ten times farther looks wrong.
        let near = if backwards { 1. } else { 10. };
        Ok(Self { camera, ahead: 20., near, upside_down, backwards, start: Instant::now(), time })
    }

    /// The next frame's, until the time is over.
    pub fn step(&mut self) -> Option<&[f32; 20]> {
        pump(false);
        // A two-frame cycle could hide a two-frame readback lag.
        self.ahead = if self.ahead >= 20. { 16. } else { self.ahead + 0.25 };
        let mut matrix = Pose { at: along(-self.ahead), turn: [0.; 3], fov: 90. }.matrix(FIXED.0 as f32 / FIXED.1 as f32);
        if self.upside_down {
            matrix.iter_mut().skip(1).step_by(4).for_each(|y| *y = -*y);
        }
        matrix[14] = self.near;
        if self.backwards {
            matrix.as_chunks_mut::<4>().0.iter_mut().for_each(|row| row[2] = row[3] - row[2]);
        }
        self.camera[..16].copy_from_slice(&matrix);
        std::hint::black_box(&self.camera);
        (self.start.elapsed() < self.time).then_some(&self.camera)
    }

    /// Of the point.
    pub fn depth(&self) -> f32 {
        self.near / self.ahead
    }
}

/// Under the pixel wherever the camera is, that much deeper than `POINT`.
pub fn along(deeper: f32) -> [f32; 3] {
    let ([x, y], [w, h]) = (PIXEL.map(|v| v as f32), [FIXED.0, FIXED.1].map(|v| v as f32));
    let ray = [1., (2. * x + 1. - w) / w, (h - 2. * y - 1.) / w];
    [0, 1, 2].map(|i| POINT[i] + deeper * ray[i])
}

/// Around the pixel.
pub(super) fn square() -> RECT {
    around(PIXEL)
}

fn around(at: [u32; 2]) -> RECT {
    let [x, y] = at.map(|v| v as i32);
    RECT { left: x - HALF, top: y - HALF, right: x + HALF + 1, bottom: y + HALF + 1 }
}

pub fn run(time: Duration, mode: &Mode) -> Result<()> {
    let window: HWND = window(FIXED, &title(std::process::id()))?;
    let walk = Walk::new(time, mode)?;
    match mode.kind {
        Kind::D3D12 => d3d12::pick::run(window, walk, mode),
        Kind::Vulkan => vulkan::pick::run(window, walk, mode),
        _ => d3d11::pick::run(window, walk, mode),
    }
}
