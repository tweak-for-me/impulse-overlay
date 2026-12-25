//! Where the things of the game's world are, read in the frame that shows them.

use std::collections::VecDeque;

use protocol::{Mark, WorldCopy};

use crate::process::memory;

type Point = [f32; 3];

#[derive(Default)]
pub struct Places {
    /// One for each mark, the newest frame first.
    past: VecDeque<Vec<Place>>,
}

struct Place {
    from: u64,
    at: Option<Point>,
}

impl Places {
    /// Once per frame.
    pub fn see(&mut self, world: &WorldCopy) {
        if world.marks.iter().all(|mark| mark.from == 0) {
            self.past.clear();
            return;
        }
        // The frame before says what may be read directly, whatever the lag.
        let kept = world.from_lag.max(1) as usize;
        self.past.truncate(kept + 1);
        let mut now = if self.past.len() > kept { self.past.pop_back() } else { None }.unwrap_or_default();
        now.clear();
        let before = self.past.front();
        let mut lost = false;
        now.extend(world.marks.iter().enumerate().map(|(index, mark)| {
            let known = before.is_some_and(|frame| place(frame, index, mark).is_some());
            // A level that unloads costs the game one exception, not one for each mark.
            let read = (mark.from != 0).then(|| memory::read_as::<Point>(mark.from as usize, known && !lost)).flatten();
            lost |= known && read.is_none();
            Place { from: mark.from, at: read.filter(|at| at.iter().all(|v| v.is_finite())) }
        }));
        self.past.push_front(now);
    }

    /// Of the mark at `index`. `None`: its thing is gone.
    pub fn of(&self, index: usize, mark: &Mark, lag: u32) -> Option<Point> {
        if mark.from == 0 {
            return Some(mark.at);
        }
        // Beyond a frame without it there may be another thing's.
        let at = self.past.iter().take(lag as usize + 1).map_while(|frame| place(frame, index, mark)).last()?;
        Some(std::array::from_fn(|i| at[i] + mark.at[i]))
    }
}

fn place(frame: &[Place], index: usize, mark: &Mark) -> Option<Point> {
    frame.get(index).filter(|place| place.from == mark.from)?.at
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world(from: &[&Point], from_lag: u32) -> WorldCopy {
        let mark = |at: &&Point| Mark { at: [0., 0., 2.], from: std::ptr::from_ref(*at) as u64, ..Mark::default() };
        WorldCopy { from_lag, marks: from.iter().map(mark).collect(), ..WorldCopy::default() }
    }

    fn seen(places: &Places, world: &WorldCopy) -> Vec<Option<f32>> {
        world.marks.iter().enumerate().map(|(i, mark)| places.of(i, mark, world.from_lag).map(|at| at[0] + at[2])).collect()
    }

    #[test]
    fn a_thing_is_where_the_game_has_it_now_or_had_it_some_frames_ago() {
        let mut thing = Box::new([0f32; 3]);
        for (lag, expected) in [(0, [2., 3., 4., 5.]), (1, [2., 2., 3., 4.]), (2, [2., 2., 2., 3.])] {
            let mut places = Places::default();
            for (step, expected) in expected.into_iter().enumerate() {
                **std::hint::black_box(&mut thing) = [step as f32, 0., 0.];
                let world = world(&[&thing], lag);
                places.see(&world);
                assert_eq!(seen(&places, &world), [Some(expected)], "lag {lag}, step {step}");
                assert!(places.past.len() <= lag.max(1) as usize + 1);
            }
        }
    }

    #[test]
    fn another_list_never_shows_one_thing_in_the_place_of_another() {
        let (first, second) = (Box::new([10., 0., 0.]), Box::new([20., 0., 0.]));
        let mut places = Places::default();
        for _ in 0..3 {
            places.see(&world(&[&first, &second], 2));
        }
        let shorter = world(&[&second], 2);
        places.see(&shorter);
        assert_eq!(seen(&places, &shorter), [Some(22.)]);
        // The address goes to something else and comes back: what was there before is not shown.
        let mut reused = Box::new([30., 0., 0.]);
        for (from, x) in [(&reused, 32.), (&second, 22.)].map(|(at, x)| (world(&[at], 2), x)) {
            places.see(&from);
            assert_eq!(seen(&places, &from), [Some(x)]);
        }
        **std::hint::black_box(&mut reused) = [40., 0., 0.];
        let again = world(&[&reused], 2);
        places.see(&again);
        assert_eq!(seen(&places, &again), [Some(42.)]);
        let still = WorldCopy { marks: vec![Mark { at: [1., 0., 0.], ..Mark::default() }], ..WorldCopy::default() };
        places.see(&still);
        assert_eq!(seen(&places, &still), [Some(1.)]);
        assert!(places.past.is_empty());
    }

    #[test]
    fn a_thing_that_cannot_be_read_is_not_shown() {
        let (thing, broken) = (Box::new([1., 0., 0.]), Box::new([f32::NAN, 0., 0.]));
        let mut world = world(&[&thing, &broken, &thing], 0);
        world.marks[2].from = 8;
        let mut places = Places::default();
        for _ in 0..2 {
            places.see(&world);
            assert_eq!(seen(&places, &world), [Some(3.), None, None]);
        }
    }
}
