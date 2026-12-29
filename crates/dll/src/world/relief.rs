//! What a frame some Presents ago saw around its click: a piece of the game's world, for the cameras of the frames that follow.

#[cfg(test)]
mod tests;

use std::{array::from_fn, f32::consts::TAU};

use camera::{Depth, Vec3, dot, length};

use crate::draw::depth::Sample;

/// Of a ring.
pub const RAYS: usize = 72;
/// Along a ray: how many parts a ring's radius has, and how many looks there are: a slant is met a bit later.
const PARTS: usize = 8;
const LOOKS: usize = 10;
/// How many looks before the first and after the last tell a jump from a slope.
const BESIDE: usize = 2;
/// Deeper than this part of the radius it is a jump.
const JUMP: f32 = 0.3;
/// How far apart the texels lie that tell how the surface slopes, in the net's.
const APART: f32 = 3.;

pub struct Relief {
    view: Depth,
    /// `Depth::near` of every texel.
    nears: Sample,
    slopes: [f32; 2],
}

fn on(from: Vec3, way: Vec3, far: f32) -> Vec3 {
    from_fn(|i| from[i] + way[i] * far)
}

impl Relief {
    pub fn new(view: Depth, mut sample: Sample) -> Self {
        sample.depth = view.near(sample.at, sample.depth);
        let (corner, step, sides) = (sample.corner, sample.step, sample.sides);
        for (index, value) in sample.net.iter_mut().enumerate() {
            let place = [index % sides[0], index / sides[0]];
            *value = view.near(from_fn(|i| corner[i] + step[i] * place[i] as f32), *value);
        }
        let mut relief = Self { view, nears: sample, slopes: [0.; 2] };
        relief.slopes = relief.slopes();
        relief
    }

    /// How far along `way` from `eye` it is.
    pub fn meets(&self, eye: Vec3, way: Vec3) -> Option<f32> {
        let from = self.view.to(eye);
        // How much deeper than what is seen there, in parts of that. Along a flat surface it grows evenly: a secant ends right at it.
        let past = |far: f32| self.view.along(on(from, way, far)).map(|(uv, deep)| self.near(uv) * deep - 1.);
        let (uv, deep) = self.view.along(way)?;
        // Right at once for a camera that has only turned.
        let mut far = 1. / Some(self.near(uv) * deep).filter(|near| *near > 0.)?;
        let mut off = past(far)?;
        let (mut best, mut next) = ((far, off.abs()), far / (1. + off));
        for _ in 0..6 {
            let Some(then) = past(next).filter(|_| best.1 > 1e-5) else { break };
            if then.abs() < best.1 {
                best = (next, then.abs());
            }
            (far, off, next) = (next, then, next - (next - far) * then / (then - off));
        }
        (best.0 > 0. && best.1 < 0.05).then_some(best.0)
    }

    /// Where a ball around that place cuts it, from its middle: once for every way across the picture, unless something hides it there.
    pub fn around(&self, eye: Vec3, way: Vec3, far: f32, radius: f32) -> Option<[Option<Vec3>; RAYS]> {
        let middle = on(self.view.to(eye), way, far);
        let (uv, deep) = self.view.along(middle)?;
        // A ball away from the picture's middle looks longer.
        let long = length(self.view.way(uv));
        let part = self.view.unit().map(|unit| unit * radius * long / deep / PARTS as f32);
        let ray = |index: usize| {
            let (sin, cos) = (TAU * index as f32 / RAYS as f32).sin_cos();
            self.cut(middle, uv, [part[0] * cos, part[1] * sin], radius)
        };
        Some(from_fn(ray))
    }

    fn cut(&self, middle: Vec3, uv: [f32; 2], step: [f32; 2], radius: f32) -> Option<Vec3> {
        let place = |look: f32| [uv[0] + step[0] * look, uv[1] + step[1] * look];
        let nears: [f32; LOOKS + 2 * BESIDE] = from_fn(|look| self.near(place(look as f32 - BESIDE as f32)));
        let (way, next) = (self.view.way(uv), self.view.way(place(1.)));
        let turn: Vec3 = from_fn(|i| next[i] - way[i]);
        // Both the way and `near` change evenly between two looks, so on a flat surface this is exact.
        let off = |way: Vec3, near: f32| on(way, middle, -near);
        let outside = |way: Vec3, near: f32| dot(off(way, near), off(way, near)) - (radius * near).powi(2);
        let rise = |look: usize| nears[look + 1] - nears[look];
        let bump = JUMP * radius * nears[BESIDE].powi(2);
        let jumps = |look: usize| rise(look).abs() > 2. * rise(look - BESIDE).abs().max(rise(look + BESIDE).abs()) + bump;
        (BESIDE..LOOKS + BESIDE - 1).find_map(|look| {
            let (near, more) = (nears[look], rise(look));
            let from = on(way, turn, (look - BESIDE) as f32);
            let c = outside(from, near);
            if c >= 0. || outside(on(from, turn, 1.), near + more) < 0. || jumps(look) {
                return None;
            }
            let (at, by) = (off(from, near), off(turn, more));
            let a = dot(by, by) - (radius * more).powi(2);
            let b = 2. * (dot(at, by) - radius * radius * near * more);
            let part = -2. * c / (b + (b * b - 4. * a * c).max(0.).sqrt());
            let near = near + more * part;
            (near > 0.).then(|| off(on(from, turn, part), near).map(|v| v / near))
        })
    }

    fn near(&self, uv: [f32; 2]) -> f32 {
        let Sample { at, depth: near, step, .. } = &self.nears;
        let off: [f32; 2] = from_fn(|i| uv[i] - at[i]);
        // The click's own texel knows what is too thin for the net.
        let own = (0..2).all(|i| off[i].abs() < step[i].abs() / 2.);
        // Past the net it goes on as flat as around the click.
        let flat = || if *near > 0. { near + off[0] * self.slopes[0] + off[1] * self.slopes[1] } else { 0. };
        if own { flat() } else { self.between(uv).unwrap_or_else(flat) }
    }

    /// `None` outside of the net.
    fn between(&self, uv: [f32; 2]) -> Option<f32> {
        let Sample { corner, step, sides, net, .. } = &self.nears;
        let place: [f32; 2] = from_fn(|i| (uv[i] - corner[i]) / step[i]);
        if (0..2).any(|i| !(place[i] >= 0. && place[i] < (sides[i] - 1) as f32)) {
            return None;
        }
        let first = place.map(|at| at as usize);
        let [x, y] = from_fn(|i| place[i] - first[i] as f32);
        let texel = |right, down| net[(first[1] + down) * sides[0] + first[0] + right];
        let row = |down| texel(0, down) * (1. - x) + texel(1, down) * x;
        Some(row(0) * (1. - y) + row(1) * y)
    }

    /// How fast `near` changes across the picture and down it. The middle one of many: that of the ground, not of a blade of grass.
    fn slopes(&self) -> [f32; 2] {
        const SIDE: usize = 5;
        let Sample { at, step, .. } = &self.nears;
        let away = |place: usize| (place as f32 - (SIDE / 2) as f32) * APART;
        let seen: [[f32; SIDE]; SIDE] =
            from_fn(|row| from_fn(|column| self.between([at[0] + step[0] * away(column), at[1] + step[1] * away(row)]).unwrap_or(0.)));
        from_fn(|axis| {
            let of = |line: usize, place: usize| if axis == 0 { seen[line][place] } else { seen[place][line] };
            let pairs = (0..SIDE).flat_map(|line| (0..SIDE).flat_map(move |a| (a + 2..SIDE).map(move |b| (line, a, b))));
            let mut slopes: Vec<f32> = pairs
                .filter(|&(line, a, b)| of(line, a) > 0. && of(line, b) > 0.)
                .map(|(line, a, b)| (of(line, b) - of(line, a)) / (step[axis] * APART * (b - a) as f32))
                .collect();
            let middle = slopes.len() / 2;
            if slopes.is_empty() { 0. } else { *slopes.select_nth_unstable_by(middle, f32::total_cmp).1 }
        })
    }
}
