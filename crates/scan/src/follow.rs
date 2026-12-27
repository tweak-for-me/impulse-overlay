//! Which of many matrices is the live one: it changes as the camera turns and gets each facing first.

use std::collections::HashMap;

use camera::{Camera, Depth, Vec3, length};

use crate::Memory;

/// Candidates over time.
pub struct Follow(Vec<Candidate>);

#[derive(Default)]
struct Candidate {
    address: usize,
    /// At each sample.
    facing: Vec<Option<Vec3>>,
    up: Vec3,
    reversed: Option<bool>,
    changes: usize,
    valid: usize,
}

impl Follow {
    pub fn new(addresses: Vec<usize>) -> Self {
        Self(addresses.into_iter().map(|address| Candidate { address, ..Default::default() }).collect())
    }

    pub fn sample(&mut self, memory: &Memory, aspect: f32) {
        for one in &mut self.0 {
            let matrix = memory.matrix(one.address);
            one.reversed = one.reversed.or_else(|| Some(Depth::of(matrix.as_ref()?, aspect, false)?.reversed()));
            let now = matrix.and_then(|matrix| Camera::of(&matrix, aspect)).map(|camera| {
                let scale = length(camera.up);
                one.up = std::array::from_fn(|i| one.up[i] + camera.up[i] / scale);
                camera.forward
            });
            one.changes += usize::from(now.is_some() && one.facing.last().is_some_and(|before| before.is_some() && *before != now));
            one.valid += usize::from(now.is_some());
            one.facing.push(now);
        }
    }

    /// The most changes of a candidate that was a camera at every sample: memory that flickers counts for nothing.
    pub fn steady(&self) -> usize {
        self.0.iter().filter(|one| one.valid == one.facing.len()).map(|one| one.changes).max().unwrap_or(0)
    }

    /// Most are no cameras any more.
    pub fn gone(&self) -> bool {
        self.0.iter().filter(|one| matches!(one.facing.last(), Some(None))).count() * 2 > self.0.len()
    }

    /// Only the steady ones that changed, followed afresh.
    pub fn moving(self) -> Self {
        Self::new(self.0.into_iter().filter(|one| one.changes > 0 && one.valid == one.facing.len()).map(|one| one.address).collect())
    }

    /// Those that keep up with the most changed one, the first to get each facing first.
    pub fn live(&self) -> Vec<usize> {
        let key = |facing: Vec3| facing.map(f32::to_bits);
        let mut first = HashMap::new();
        for sample in 0..self.0.first().map_or(0, |one| one.facing.len()) {
            for facing in self.0.iter().filter_map(|one| one.facing[sample]) {
                first.entry(key(facing)).or_insert(sample);
            }
        }
        let mut live: Vec<_> = self.0.iter().filter(|one| one.valid * 10 >= one.facing.len() * 9).collect();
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
        ranked.into_iter().map(|(_, _, address)| address).collect()
    }
}

/// Water can have a faster camera. Only a majority of live views can put the opposite orientation last.
fn vertical(live: &[&Candidate]) -> Option<(usize, f32)> {
    let mut votes = [[0; 2]; 3];
    let mut present = 0;
    for one in live.iter().filter(|one| matches!(one.facing.last(), Some(Some(_)))) {
        present += 1;
        let up = one.up.map(f32::abs);
        let axis = (0..3).max_by(|&a, &b| up[a].total_cmp(&up[b]))?;
        if up[axis] > 0.5 * one.valid as f32 {
            votes[axis][usize::from(one.up[axis] > 0.)] += 1;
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
    use super::*;

    #[test]
    fn the_reflection_can_turn_first_but_the_views_that_agree_come_first() {
        for axis in 0..3 {
            for sign in [-1., 1.] {
                let view = |address, lag: usize, reflected, changes| {
                    let mut up = [0.; 3];
                    up[axis] = if reflected { -sign } else { sign } * 10.;
                    let facing = (0usize..10).map(|i| Some([i.saturating_sub(lag) as f32, 0., 0.])).collect();
                    Candidate { address, up, facing, valid: 10, changes, reversed: Some(false) }
                };
                let water = || view(1, 0, true, 9);
                let camera = || view(2, 1, false, 8);
                let later = view(3, 2, false, 7);
                let still = view(4, 10, true, 0);
                assert_eq!(Follow(vec![later, water(), still, camera()]).live(), [2, 3, 1]);
                assert_eq!(Follow(vec![camera(), water()]).live(), [1, 2]);

                let drawn = |address| Candidate { reversed: Some(true), ..view(address, 2, false, 7) };
                let water_drawn = Candidate { address: 6, reversed: Some(true), ..water() };
                assert_eq!(Follow(vec![camera(), water_drawn, drawn(5)]).live(), [5, 2, 6]);

                let gone = |address| {
                    let mut one = view(address, 1, false, 7);
                    one.facing[9] = None;
                    one.valid -= 1;
                    one
                };
                assert_eq!(Follow(vec![camera(), water(), gone(4), gone(5)]).live()[0], 1);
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
        assert_eq!(Follow(vec![gone, live]).live(), [1]);
    }
}
