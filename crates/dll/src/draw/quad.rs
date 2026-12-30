//! A rectangle with a part of a picture, and the shaders that draw it, the same in every API.

use std::mem::offset_of;

use protocol::{MAX_MARKS, MAX_REGIONS};
use windows::core::{PCSTR, s};

/// For Direct3D 12.
pub static VERTEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/vs_5_0.dxbc"));
pub static PIXEL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ps_5_0.dxbc"));
/// For Direct3D 11: a game may ask for a device of level 10, and one of Direct3D 10 has no other.
pub static VERTEX_10: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/vs_4_0.dxbc"));
pub static PIXEL_10: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ps_4_0.dxbc"));

/// Of an aim's ring, twice: its edge below and the line over it.
pub const DOTS: usize = 72;
/// Of how far it is.
pub const DIGITS: usize = 6;
/// The host's UI, every mark and an aim: its ring, the dot in the middle and the number on its plate.
pub const MAX_QUADS: usize = MAX_MARKS + MAX_REGIONS + 2 * DOTS + 1 + DIGITS + 2;

/// As the shader takes it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Quad {
    pub place: [f32; 4],
    pub part: [f32; 4],
    /// Times the picture's colour. Direct3D 9 does without: nothing fades there.
    pub tint: [f32; 4],
}

/// Four floats each, in the order the shader takes them.
pub const INPUTS: [u32; 3] = [offset_of!(Quad, place) as u32, offset_of!(Quad, part) as u32, offset_of!(Quad, tint) as u32];
/// Of an input in Direct3D, with its number.
pub const INPUT: PCSTR = s!("LOC");

impl Quad {
    /// `extent` pixels of a `picture` from `from`, with the corner at pixel `at` of the frame; `None` outside of it.
    pub fn seen(at: [f32; 2], extent: [f32; 2], frame: [f32; 2], from: [f32; 2], picture: [f32; 2]) -> Option<Self> {
        let inside = (0..2).all(|i| at[i] < frame[i] && at[i] + extent[i] > 0.);
        inside.then(|| Self {
            place: [at[0] / frame[0] * 2. - 1., 1. - at[1] / frame[1] * 2., extent[0] / frame[0] * 2., extent[1] / frame[1] * 2.],
            part: Self::cut(from, extent, picture),
            tint: [1.; 4],
        })
    }

    /// A part of a picture, as the shaders take it.
    pub fn cut(from: [f32; 2], extent: [f32; 2], picture: [f32; 2]) -> [f32; 4] {
        [from[0] / picture[0], from[1] / picture[1], extent[0] / picture[0], extent[1] / picture[1]]
    }

    pub fn lit(self, light: f32) -> Self {
        Self { tint: [light; 4], ..self }
    }
}
