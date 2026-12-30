//! The game's camera, read in the frame it shows.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use camera::{Camera, Clip};
use protocol::WorldCopy;

use super::asked;
use crate::{draw::depth::Sample, process::memory::Reader};

pub type Matrix = [f32; 16];

/// A read the game's write tears, or a slot another camera has for a moment, is bridged this long.
const BRIDGE: Duration = Duration::from_millis(100);

/// Where the game keeps it.
#[derive(Default)]
pub struct Source {
    pub matrix: u64,
    reader: Reader,
}

impl Source {
    pub fn new(matrix: u64) -> Self {
        Self { matrix, reader: Reader::default() }
    }

    pub fn read(&mut self) -> Option<Matrix> {
        let address = usize::try_from(self.matrix).ok().filter(|&address| address != 0)?;
        match camera::doubles(address) {
            Some(address) => self.reader.read(address).map(camera::narrow),
            None => self.reader.read(address),
        }
    }
}

#[derive(Default)]
pub struct Eye {
    source: Source,
    /// As it was read for this Present's marks.
    raw: Option<Matrix>,
    /// The newest first.
    past: VecDeque<Clip>,
    seen: Option<Instant>,
    /// It looks from the game's own Present: at the frame asked for there, not at the one shown.
    pub asks: bool,
    /// How many samples more came with a depth that grows the other way than the matrix tells.
    backwards: i32,
}

impl Eye {
    fn read(&mut self) -> Option<Matrix> {
        let shown = if self.asks { None } else { asked::shown(self.source.matrix) };
        shown.unwrap_or_else(|| self.source.read())
    }

    /// A bridged or stabilized matrix cannot be paired with a depth sample.
    pub fn depth(&mut self, world: &WorldCopy, aspect: f32) -> Option<camera::Depth> {
        if world.matrix == 0 || world.lag != 0 {
            return None;
        }
        let raw = self.raw.or_else(|| self.read())?;
        camera::Depth::of(&raw, aspect, world.flip)
    }

    /// The projection the sample was drawn by: a game that draws with reversed depth may keep only the usual matrix in its memory. A weapon
    /// drawn right before the camera looks like that too, so the most samples tell.
    pub fn drew(&mut self, depth: camera::Depth, sample: &Sample) -> camera::Depth {
        self.backwards += sample.crowds(depth.reversed()).map_or(0, |crowds| if crowds { 1 } else { -1 });
        if self.backwards > 0 { depth.backwards() } else { depth }
    }

    /// Once per frame. Only the display projection may come from a previous frame. `any`: there is something to show by it.
    pub fn see(&mut self, world: &WorldCopy, aspect: f32, any: bool) -> Option<Clip> {
        self.raw = None;
        if self.source.matrix != world.matrix {
            *self = Self { source: Source::new(world.matrix), asks: self.asks, ..Default::default() };
        }
        if world.matrix == 0 || !any {
            return None;
        }
        let lag = world.lag as usize;
        self.raw = self.read();
        let clip = self.raw.as_ref().and_then(|m| Camera::of(m, aspect)).map(|camera| camera.clip);
        if clip.is_some() {
            self.seen = Some(Instant::now());
        }
        // A frame each, read or not: `lag` counts frames.
        if let Some(clip) = clip.or(self.past.front().copied()) {
            self.past.push_front(clip);
            self.past.truncate(lag + 1);
        }
        self.seen.filter(|seen| seen.elapsed() < BRIDGE).and_then(|_| self.past.get(lag).or(self.past.back()).copied())
    }
}
