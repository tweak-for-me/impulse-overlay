//! Where a mark would go: a ring around the place under the aim, on the relief there, and how far it is. The camera of the very frame
//! draws them, so only what moved by itself since the relief was seen comes late.

#[cfg(test)]
mod tests;

use std::{array::from_fn, iter::once};

use camera::{Clip, Vec3, length};
use protocol::{Aim, Sprite};

use super::relief::Relief;
use crate::draw::{DIGITS, DOTS};

/// In halves of the picture's height.
const RADIUS: f32 = 0.04;
/// In radii. Farther from each other two places of the ring are not on one surface.
const TORN: f32 = 0.75;

#[derive(Default)]
pub struct Ring {
    aim: Option<Aim>,
    relief: Option<Relief>,
}

impl Ring {
    pub fn aim(&mut self, aim: Option<Aim>) {
        self.aim = aim;
        if aim.is_none() {
            self.relief = None;
        }
    }

    pub fn aimed(&self) -> Option<[u32; 2]> {
        Some(self.aim?.at.map(u32::from))
    }

    /// `None`: nothing is there.
    pub fn lies(&mut self, relief: Option<Relief>) {
        self.relief = relief;
    }

    /// Back to front, with their places in a frame of that `size`.
    pub fn sprites(&self, clip: Clip, flip: bool, size: [f32; 2]) -> Vec<(Sprite, [f32; 2])> {
        self.lying(clip, flip, size).unwrap_or_default()
    }

    fn lying(&self, clip: Clip, flip: bool, size: [f32; 2]) -> Option<Vec<(Sprite, [f32; 2])>> {
        let (aim, relief) = (self.aim.as_ref()?, self.relief.as_ref()?);
        let middle = aim.at.map(|at| f32::from(at) + 0.5);
        let (eye, way) = (clip.eye(), clip.way([middle[0] / size[0], middle[1] / size[1]], flip));
        let far = relief.meets(eye, way).filter(|far| far * length(way) <= aim.reach)?;
        let ring = relief.around(eye, way, far, RADIUS * clip.tall() * far)?.map(|off| {
            let off = off?;
            let [x, y] = clip.along(from_fn(|i| way[i] * far + off[i]), flip)?;
            Some([x * size[0], y * size[1]])
        });
        let radius = RADIUS * size[1] / 2.;
        let dots = evenly(&ring, TORN * radius);
        let [edge, line, dot] = aim.dots;
        let mut sprites = Vec::with_capacity(2 * DOTS + 1 + 2 + DIGITS);
        for sprite in [edge, line] {
            sprites.extend(dots.iter().map(|&at| (sprite, at)));
        }
        sprites.push((dot, middle));
        let mut at = [(middle[0] + radius).round(), middle[1].floor()];
        for piece in told(aim, from_fn(|i| eye[i] + way[i] * far)) {
            sprites.push((piece, at));
            at[0] += f32::from(piece.size[0]);
        }
        Some(sprites)
    }
}

/// `DOTS` places along the parts of the ring that are seen.
fn evenly(ring: &[Option<[f32; 2]>], torn: f32) -> Vec<[f32; 2]> {
    let parts: Vec<_> = (0..ring.len())
        .filter_map(|at| {
            let (from, to) = (ring[at]?, ring[(at + 1) % ring.len()]?);
            let by = [to[0] - from[0], to[1] - from[1]];
            Some((from, by, by[0].hypot(by[1]))).filter(|(.., long)| *long < torn)
        })
        .collect();
    let step = parts.iter().map(|(.., long)| long).sum::<f32>() / DOTS as f32;
    let (mut places, mut next) = (Vec::with_capacity(DOTS), 0.);
    for (from, by, long) in parts {
        while next < long && places.len() < DOTS {
            places.push([0, 1].map(|i| from[i] + by[i] * next / long));
            next += step;
        }
        next -= long;
    }
    places
}

/// How far `place` is, from left to right.
fn told(aim: &Aim, place: Vec3) -> impl Iterator<Item = Sprite> {
    let far = length(from_fn(|i| (place[i] - aim.from[i]) * aim.scale[i]));
    let number = (far.round() as u32).min(10u32.pow(DIGITS as u32) - 1).to_string();
    let ([start, end], digits) = (aim.ends, aim.digits);
    let pieces = once(start).chain(number.into_bytes().into_iter().map(move |digit| digits[usize::from(digit - b'0')])).chain([end]);
    pieces.filter(move |_| aim.scale != [0.; 3] && far.is_finite())
}
