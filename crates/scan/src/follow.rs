//! Which of many matrices is the live one: it changes as the camera turns and gets each facing first.

use std::collections::HashMap;

use camera::{Camera, Depth, Vec3, dot, length, upward};

use crate::{Memory, PAGE};

/// Two copies are read one after another, and the camera moves meanwhile.
const ALIKE: f32 = 0.01;
/// The least cosine between their facings: the mouse may turn the camera most between the reads.
const ALONG: f32 = 0.9;

/// Candidates over time.
pub struct Follow {
    /// By address.
    all: Vec<Candidate>,
    samples: usize,
    /// Only those that move are few enough to keep each facing of.
    moving: bool,
}

#[derive(Default)]
struct Candidate {
    address: usize,
    /// At each sample, or at the last one alone.
    facing: Vec<Option<Vec3>>,
    up: Vec3,
    seen: Option<Camera>,
    reversed: Option<bool>,
    changes: usize,
    valid: usize,
}

impl Follow {
    /// The addresses as a scan gives them, in their order.
    pub fn new(addresses: impl IntoIterator<Item = usize>) -> Self {
        let all = addresses.into_iter().map(|address| Candidate { address, ..Default::default() }).collect();
        Self { all, samples: 0, moving: false }
    }

    pub fn sample(&mut self, memory: &Memory, aspect: f32) {
        self.samples += 1;
        for page in self.all.chunk_by_mut(|a, b| a.address / PAGE == b.address / PAGE) {
            let matrix = memory.page(page[0].address, page[page.len() - 1].address);
            for one in page {
                one.see(matrix(one.address), aspect, self.moving);
            }
        }
    }

    /// The most changes of a candidate that was a camera at every sample: memory that flickers counts for nothing.
    pub fn steady(&self) -> usize {
        self.all.iter().filter(|one| one.valid == self.samples).map(|one| one.changes).max().unwrap_or(0)
    }

    /// Most are no cameras any more.
    pub fn gone(&self) -> bool {
        self.all.iter().filter(|one| matches!(one.facing.last(), Some(None))).count() * 2 > self.all.len()
    }

    /// Only the steady ones that changed, followed afresh.
    pub fn moving(self) -> Self {
        let steady = self.all.into_iter().filter(|one| one.changes > 0 && one.valid == self.samples);
        Self { moving: true, ..Self::new(steady.map(|one| one.address)) }
    }

    /// Those that keep up with the most changed one, the first to get each facing first; with how late they are, in samples.
    pub fn live(&self) -> Vec<(usize, f32)> {
        let key = |facing: Vec3| facing.map(f32::to_bits);
        let mut first = HashMap::new();
        for sample in 0..self.all.first().map_or(0, |one| one.facing.len()) {
            for facing in self.all.iter().filter_map(|one| one.facing[sample]) {
                first.entry(key(facing)).or_insert(sample);
            }
        }
        let mut live: Vec<_> = self.all.iter().filter(|one| one.valid * 10 >= one.facing.len() * 9).collect();
        let most = live.iter().map(|one| one.changes).max().unwrap_or(0);
        let late = |one: &Candidate| {
            let changed = one.facing.windows(2).enumerate().filter_map(|(at, pair)| Some((at + 1, pair[0]?, pair[1]?)));
            let late: usize = changed.filter(|(_, before, now)| before != now).map(|(at, _, now)| at - first[&key(now)]).sum();
            late as f32 / one.changes.max(1) as f32
        };
        live.retain(|one| one.changes * 2 >= most);
        let usual = vertical(&live);
        let rank = |one: &Candidate| {
            let reflected = usual.is_some_and(|(axis, sign)| one.up[axis] * sign < -0.5 * one.valid as f32);
            // Reversed depth is made to draw with: a game that has both keeps the usual one for its own sums.
            let depth = one.reversed.map_or(2, |reversed| u8::from(!reversed));
            ((reflected, depth), late(one), one.address)
        };
        let mut ranked: Vec<_> = live.into_iter().map(rank).collect();
        ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
        ranked.into_iter().map(|(_, late, address)| (address, late)).collect()
    }

    /// Those of `live` that are as good as the one at `camera`, which is first: other places a game keeps the same matrix in. Not the
    /// last frame's, nor another lens, origin or side.
    pub fn copies(&self, live: &[(usize, f32)], camera: usize) -> Vec<usize> {
        let seen = |address| self.all.iter().find(|one| one.address == address)?.seen;
        let late = |address| live.iter().find(|one| one.0 == address).map_or(0., |one| one.1);
        let same = |other: usize| {
            let (one, other) = (seen(camera)?, seen(other)?);
            let ((a, b), (from, to)) = (one.at.zip(other.at)?, (length(one.up), length(other.up)));
            let lens = (from / to - 1.).abs() < ALIKE && dot(one.forward, other.forward) > ALONG;
            Some(lens && length([0, 1, 2].map(|i| a[i] - b[i])) < ALIKE * length(a))
        };
        let others = live.iter().filter(|(address, after)| *address != camera && after - late(camera) < 1. && same(*address) == Some(true));
        std::iter::once(camera).chain(others.map(|(address, _)| *address)).collect()
    }
}

impl Candidate {
    fn see(&mut self, matrix: Option<[f32; 16]>, aspect: f32, all: bool) {
        self.reversed = self.reversed.or_else(|| Some(Depth::of(matrix.as_ref()?, aspect, false)?.reversed()));
        self.seen = matrix.and_then(|matrix| Camera::of(&matrix, aspect));
        let now = self.seen.map(|camera| {
            let scale = length(camera.up);
            self.up = std::array::from_fn(|i| self.up[i] + camera.up[i] / scale);
            camera.forward
        });
        self.changes += usize::from(now.is_some() && self.facing.last().is_some_and(|before| before.is_some() && *before != now));
        self.valid += usize::from(now.is_some());
        if !all {
            self.facing.clear();
        }
        self.facing.push(now);
    }
}

/// Water can have a faster camera. Only a majority of live views can put the opposite orientation last.
fn vertical(live: &[&Candidate]) -> Option<(usize, f32)> {
    let mut votes = [[0; 2]; 3];
    let mut present = 0;
    for one in live.iter().filter(|one| matches!(one.facing.last(), Some(Some(_)))) {
        present += 1;
        let (axis, down) = upward(one.up);
        if one.up[axis].abs() > 0.5 * one.valid as f32 {
            votes[axis][usize::from(!down)] += 1;
        }
    }
    for (axis, [negative, positive]) in votes.into_iter().enumerate() {
        if negative.max(positive) > present / 2 {
            return Some((axis, if negative > positive { -1. } else { 1. }));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use camera::Pose;

    use super::*;

    fn follow(all: Vec<Candidate>) -> Follow {
        Follow { samples: all[0].facing.len(), all, moving: true }
    }

    fn live(all: Vec<Candidate>) -> Vec<usize> {
        follow(all).live().into_iter().map(|(address, _)| address).collect()
    }

    #[test]
    fn other_places_of_the_camera_are_told_from_other_cameras() {
        let seen = |at, yaw, fov| Camera::of(&Pose { at, turn: [5., yaw, 0.], fov }.matrix(1.6), 1.6);
        let view = |address, lag: usize, at, fov| Candidate {
            address,
            seen: seen(at, 40., fov),
            facing: (0usize..40).map(|i| Some([i.saturating_sub(lag) as f32, 0., 0.])).collect(),
            valid: 40,
            changes: 39 - lag,
            ..Default::default()
        };
        let at = [900., -400., 35.];
        let (last_frame, weapon, elsewhere) = (view(3, 6, at, 90.), view(4, 0, at, 60.), view(5, 0, [900., 1648., 35.], 90.));
        let side = Candidate { seen: seen(at, 130., 90.), ..view(6, 0, at, 90.) };
        let follow = follow(vec![view(1, 0, at, 90.), view(2, 0, [900.2, -400., 35.], 90.), last_frame, weapon, elsewhere, side]);
        assert_eq!(follow.copies(&follow.live(), 1), [1, 2]);
    }

    #[test]
    fn the_reflection_can_turn_first_but_the_views_that_agree_come_first() {
        for axis in 0..3 {
            for sign in [-1., 1.] {
                let view = |address, lag: usize, reflected, changes| {
                    let mut up = [0.; 3];
                    up[axis] = if reflected { -sign } else { sign } * 10.;
                    let facing = (0usize..10).map(|i| Some([i.saturating_sub(lag) as f32, 0., 0.])).collect();
                    Candidate { address, up, facing, valid: 10, changes, reversed: Some(false), seen: None }
                };
                let water = || view(1, 0, true, 9);
                let camera = || view(2, 1, false, 8);
                let later = view(3, 2, false, 7);
                let still = view(4, 10, true, 0);
                assert_eq!(live(vec![later, water(), still, camera()]), [2, 3, 1]);
                assert_eq!(live(vec![camera(), water()]), [1, 2]);

                let drawn = |address| Candidate { reversed: Some(true), ..view(address, 2, false, 7) };
                let water_drawn = Candidate { address: 6, reversed: Some(true), ..water() };
                assert_eq!(live(vec![camera(), water_drawn, drawn(5)]), [5, 2, 6]);

                let gone = |address| {
                    let mut one = view(address, 1, false, 7);
                    one.facing[9] = None;
                    one.valid -= 1;
                    one
                };
                assert_eq!(live(vec![camera(), water(), gone(4), gone(5)])[0], 1);
            }
        }
    }

    #[test]
    fn what_is_no_camera_any_more_does_not_outdo_the_live_one() {
        let one = |address, changes, facing: Vec<Option<Vec3>>| Candidate {
            address,
            valid: facing.iter().flatten().count(),
            facing,
            changes,
            ..Default::default()
        };
        let live = one(1, 59, (0..180).map(|at| Some([(at / 3) as f32, 0., 0.])).collect());
        let gone = one(2, 139, (0..180).map(|at| (at < 140).then_some([0., at as f32, 0.])).collect());
        assert_eq!(self::live(vec![gone, live]), [1]);
    }
}
