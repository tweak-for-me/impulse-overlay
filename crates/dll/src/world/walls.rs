//! What stands before the marks: those behind it fade. A frame's depth tells it, about ten times a second.

#[cfg(test)]
mod tests;

use std::{
    array::from_fn,
    collections::HashMap,
    time::{Duration, Instant},
};

use camera::{Depth, Vec3};
use protocol::{Mark, Stand, WorldCopy};

use super::places::Places;
use crate::draw::depth::{POINTS, Sample};

const EVERY: Duration = Duration::from_millis(100);
/// After a game that had no depth to tell by: until then its hooks cost it something in every frame.
const LATER: Duration = Duration::from_secs(10);
/// Seconds, from all of a mark to nothing.
const FADE: f32 = 0.23;
/// Of the way to a mark, on top of its slack.
const SHARE: f32 = 0.03;
/// Of the picture. When the camera turned a mark farther than this since the question, the answer is of other things.
const STILL: f32 = 0.02;

/// The place of a mark, as the host gave it: marks of one place are one thing.
pub type Key = ([u32; 3], u64);

fn key(mark: &Mark) -> Key {
    (mark.at.map(f32::to_bits), mark.from)
}

#[derive(Default)]
pub struct Walls {
    version: u32,
    all: Vec<Wall>,
    by: HashMap<Key, usize>,
    /// Of each mark. None: it never fades.
    of: Vec<Option<usize>>,
    /// Who is first the next time, when a frame cannot tell of them all.
    turn: usize,
    asked: Vec<Asked>,
    next: Option<Instant>,
    lit: Option<Instant>,
}

struct Wall {
    /// The first of its marks.
    mark: usize,
    covered: bool,
    light: f32,
}

struct Asked {
    key: Key,
    place: Vec3,
    /// Where on the picture that was.
    was: [f32; 2],
    /// Of its two pixels.
    at: [Vec3; 2],
    slack: f32,
}

impl Walls {
    /// `version`: of the list.
    pub fn follow(&mut self, version: u32, marks: &[Mark]) {
        if std::mem::replace(&mut self.version, version) == version {
            return;
        }
        let (before, by) = (std::mem::take(&mut self.all), std::mem::take(&mut self.by));
        self.of.clear();
        self.of.extend(marks.iter().enumerate().map(|(index, mark)| {
            let key = key(mark);
            (mark.slack > 0.).then(|| {
                *self.by.entry(key).or_insert_with(|| {
                    let (covered, light) = by.get(&key).map_or((false, 1.), |&at| (before[at].covered, before[at].light));
                    self.all.push(Wall { mark: index, covered, light });
                    self.all.len() - 1
                })
            })
        }));
    }

    /// Once per frame. `dim`: how much of a covered one shows.
    pub fn fade(&mut self, dim: f32) {
        let step = self.lit.replace(Instant::now()).map_or(0., |last| last.elapsed().as_secs_f32()) / FADE;
        for wall in &mut self.all {
            wall.light += (if wall.covered { dim } else { 1. } - wall.light).clamp(-step, step);
        }
    }

    pub fn light(&self, mark: usize) -> f32 {
        self.of.get(mark).copied().flatten().map_or(1., |at| self.all[at].light)
    }

    /// Whether it is time to look.
    pub fn due(&self) -> bool {
        self.within(Duration::ZERO)
    }

    /// Whether what a look needs is worth keeping.
    pub fn soon(&self) -> bool {
        self.within(EVERY)
    }

    fn within(&self, time: Duration) -> bool {
        !self.all.is_empty() && self.next.is_none_or(|next| next <= Instant::now() + time)
    }

    /// `seen`: whether the frame had a depth.
    pub fn rest(&mut self, seen: bool) {
        self.next = Some(Instant::now() + if seen { EVERY } else { LATER });
    }

    /// Two pixels of each place: its own, and the middle of its body or of its first sprite, for the way to a place on the ground often
    /// ends in the grass before it. One of them may be off the screen. Then the places with both off it, uncovered.
    pub fn ask(&mut self, depth: &Depth, places: &Places, world: &WorldCopy, size: [u32; 2]) -> (Vec<[u32; 2]>, Vec<(Key, bool)>) {
        self.asked.clear();
        let (count, mut pixels, mut off) = (self.all.len(), Vec::new(), Vec::new());
        for number in 0..count {
            if pixels.len() + 2 > POINTS {
                break;
            }
            let index = self.all[(self.turn + number) % count].mark;
            let Some(mark) = world.marks.get(index) else { continue };
            let seen = |at| depth.along(depth.to(at));
            let looks = places.of(index, mark, world.from_lag).and_then(|place| {
                let (uv, deep) = seen(place)?;
                let middle = if mark.stand != Stand::Flat && !world.shape.is_empty() {
                    let middle = world.shape.middle(place, world.up as usize, deep / depth.unit()[1]);
                    seen(middle).map(|(uv, _)| (middle, uv))
                } else {
                    let [anchor, extent] = [mark.sprite.anchor.map(f32::from), mark.sprite.size.map(f32::from)];
                    Some((place, from_fn(|i| uv[i] + (extent[i] / 2. - anchor[i]) / size[i] as f32)))
                };
                let on = |(_, uv): &(Vec3, [f32; 2])| uv.iter().all(|v| (0.0..1.).contains(v));
                let two = match (Some((place, uv)).filter(on), middle.filter(on)) {
                    (Some(foot), Some(middle)) => [foot, middle],
                    (foot, middle) => [foot.or(middle)?; 2],
                };
                Some((place, uv, two))
            });
            let Some((place, was, two)) = looks else {
                off.push((key(mark), false));
                continue;
            };
            pixels.extend(two.map(|(_, uv)| from_fn(|i| (uv[i] * size[i] as f32) as u32)));
            self.asked.push(Asked { key: key(mark), place, was, at: two.map(|(at, _)| at), slack: mark.slack });
        }
        (pixels, off)
    }

    /// Of the places asked for, those that something covers and those that nothing does.
    pub fn tell(&mut self, depth: &Depth, sample: &Sample) -> Vec<(Key, bool)> {
        self.turn = self.asked.last().and_then(|asked| self.by.get(&asked.key)).map_or(0, |at| at + 1);
        let covers = |(Asked { key, place, was, at, slack }, seen): (Asked, &[([f32; 2], f32); 2])| {
            let (now, _) = depth.along(depth.to(place))?;
            let still = (0..2).all(|i| (now[i] - was[i]).abs() < STILL);
            let hidden = |(at, &(uv, value)): (Vec3, &([f32; 2], f32))| {
                let most = depth.along(depth.to(at)).map_or(0., |(_, deep)| deep * (1. - SHARE) - slack);
                most > 0. && depth.near(uv, value) * most > 1.
            };
            still.then(|| (key, at.into_iter().zip(seen).all(hidden)))
        };
        self.asked.drain(..).zip(sample.points.as_chunks().0).filter_map(covers).collect()
    }

    /// Nothing is known any more.
    pub fn none(&self) -> Vec<(Key, bool)> {
        self.by.keys().map(|&key| (key, false)).collect()
    }

    pub fn stand(&mut self, covered: impl IntoIterator<Item = (Key, bool)>) {
        for (key, covered) in covered {
            if let Some(&at) = self.by.get(&key) {
                self.all[at].covered = covered;
            }
        }
    }
}
