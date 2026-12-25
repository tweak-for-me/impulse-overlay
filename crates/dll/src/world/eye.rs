//! The game's camera, read in the frame it shows.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use camera::{Camera, Clip};
use protocol::WorldCopy;

use crate::process::memory::Reader;

/// A read the game's write tears, or a slot another camera has for a moment, is bridged this long.
const BRIDGE: Duration = Duration::from_millis(100);

#[derive(Default)]
pub struct Eye {
    matrix: u64,
    reader: Reader,
    /// The newest first.
    past: VecDeque<Clip>,
    seen: Option<Instant>,
}

impl Eye {
    /// Once per frame. `None` while there is no camera to trust.
    pub fn see(&mut self, world: &WorldCopy, aspect: f32) -> Option<Clip> {
        if self.matrix != world.matrix {
            *self = Self { matrix: world.matrix, ..Default::default() };
        }
        if world.matrix == 0 || world.marks.is_empty() {
            return None;
        }
        let lag = world.lag as usize;
        let clip = self.reader.read(world.matrix as usize).and_then(|m| Camera::of(&m, aspect)).map(|camera| camera.clip);
        if clip.is_some() {
            self.seen = Some(Instant::now());
        }
        // A frame each, read or not: `lag` counts frames.
        if let Some(clip) = clip.or(self.past.front().copied()) {
            self.past.push_front(clip);
            self.past.truncate(lag + 1);
        }
        self.seen.is_some_and(|seen| seen.elapsed() < BRIDGE).then(|| self.past.get(lag).or(self.past.back()).copied())?
    }
}
