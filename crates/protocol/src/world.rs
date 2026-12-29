//! Points in the game's world and the address of the camera that shows them. The DLL reads the camera itself, in the frame it draws.

use std::sync::atomic::{
    AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
    fence,
};

use types::Sprite;

pub const MAX_MARKS: usize = 1024;
/// Frames of the past a renderer keeps.
pub const MAX_LAG: u32 = 8;
const WORDS: usize = 8;

/// One writer. A reader that meets it halfway keeps what it had.
#[repr(C)]
pub struct World {
    /// Odd while the host writes.
    version: AtomicU32,
    count: AtomicU32,
    matrix: AtomicU64,
    flip: AtomicU32,
    lag: AtomicU32,
    from_lag: AtomicU32,
    marks: [[AtomicU32; WORDS]; MAX_MARKS],
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldCopy {
    /// The address of the camera's view-projection matrix, 0 for none, with the lowest bit set for one of doubles.
    /// None while the host looks for it: the copies the DLL makes would look live too.
    pub matrix: u64,
    /// The matrix's y grows down the screen.
    pub flip: bool,
    /// Presents between the matrix's change and the picture made with it.
    pub lag: u32,
    /// The same for the places at `Mark::from`: a game may move its things in another thread than its camera.
    pub from_lag: u32,
    pub marks: Vec<Mark>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mark {
    /// In the world. With `from`, how far from the place there.
    pub at: [f32; 3],
    /// Where the game keeps the place of a thing that moves: three floats, read in the frame drawn. 0 for none.
    /// What cannot be read is not shown. When the game lets go of the thing, the host must too: other numbers may come there.
    pub from: u64,
    pub sprite: Sprite,
}

impl World {
    /// Marks over `MAX_MARKS` are left out.
    pub fn write(&self, world: &WorldCopy) {
        let version = self.version.load(Relaxed);
        self.version.store(version | 1, Relaxed);
        fence(Release);
        self.matrix.store(world.matrix, Relaxed);
        self.flip.store(world.flip.into(), Relaxed);
        self.lag.store(world.lag, Relaxed);
        self.from_lag.store(world.from_lag, Relaxed);
        self.count.store(world.marks.len().min(MAX_MARKS) as u32, Relaxed);
        for (cells, mark) in self.marks.iter().zip(&world.marks) {
            cells.iter().zip(mark.words()).for_each(|(cell, word)| cell.store(word, Relaxed));
        }
        self.version.store((version | 1).wrapping_add(1), Release);
    }

    /// A new mark list need not invalidate a camera from a complete snapshot.
    pub fn same_camera(&self, copy: &WorldCopy) -> bool {
        self.matrix.load(Relaxed) == copy.matrix
            && (self.flip.load(Relaxed) != 0) == copy.flip
            && self.lag.load(Relaxed).min(MAX_LAG) == copy.lag
    }

    /// `known`: the version `copy` is of.
    pub fn read(&self, known: &mut u32, copy: &mut WorldCopy) {
        let version = self.version.load(Acquire);
        if version == *known || version & 1 == 1 {
            return;
        }
        let count = (self.count.load(Relaxed) as usize).min(MAX_MARKS);
        let marks = self.marks[..count].iter().map(|cells| Mark::of(cells.each_ref().map(|cell| cell.load(Relaxed)))).collect();
        let (matrix, flip) = (self.matrix.load(Relaxed), self.flip.load(Relaxed) != 0);
        let [lag, from_lag] = [&self.lag, &self.from_lag].map(|lag| lag.load(Relaxed).min(MAX_LAG));
        fence(Acquire);
        if self.version.load(Relaxed) == version {
            *known = version;
            *copy = WorldCopy { matrix, flip, lag, from_lag, marks };
        }
    }
}

impl Mark {
    fn words(&self) -> [u32; WORDS] {
        let [x, y, z] = self.at.map(f32::to_bits);
        let [low, high] = [self.from as u32, (self.from >> 32) as u32];
        let [corner, size, anchor] = sprite_words(self.sprite);
        [x, y, z, low, high, corner, size, anchor]
    }

    fn of([x, y, z, low, high, corner, size, anchor]: [u32; WORDS]) -> Self {
        let from = u64::from(low) | u64::from(high) << 32;
        Self { at: [x, y, z].map(f32::from_bits), from, sprite: sprite_of([corner, size, anchor]) }
    }
}

pub(crate) fn sprite_words(Sprite { corner, size, anchor }: Sprite) -> [u32; 3] {
    [corner, size, anchor.map(|at| at as u16)].map(|[a, b]| u32::from(a) | u32::from(b) << 16)
}

pub(crate) fn sprite_of(words: [u32; 3]) -> Sprite {
    let [corner, size, anchor] = words.map(|word| [word as u16, (word >> 16) as u16]);
    Sprite { corner, size, anchor: anchor.map(|at| at as i16) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Zeroed, as a block's memory begins.
    fn world() -> Box<World> {
        // SAFETY: atomics only, any bytes are valid.
        unsafe { Box::new_zeroed().assume_init() }
    }

    fn marks(count: u16) -> WorldCopy {
        let sprite = |n| Sprite { corner: [n, 2], size: [3, 40000], anchor: [-5, n as i16] };
        let marks =
            (0..count).map(|n| Mark { at: [n as f32, -1.5, 1e6], from: 0x1234_5678_9abc + u64::from(n), sprite: sprite(n) }).collect();
        WorldCopy { matrix: 0x7ff6_1234_5678, flip: true, lag: 1, from_lag: 2, marks }
    }

    #[test]
    fn a_copy_holds_what_was_written_and_no_more_than_fits() {
        let (world, mut known, mut copy) = (world(), 0, WorldCopy::default());
        world.read(&mut known, &mut copy);
        assert_eq!(copy, WorldCopy::default());
        world.write(&marks(5));
        world.read(&mut known, &mut copy);
        assert_eq!(copy, marks(5));
        world.write(&WorldCopy { lag: u32::MAX, ..marks(2000) });
        world.read(&mut known, &mut copy);
        assert_eq!((copy.marks.len(), copy.lag), (MAX_MARKS, MAX_LAG));
    }

    #[test]
    fn republishing_marks_does_not_invalidate_a_pick() {
        let world = world();
        let saved = marks(1);
        world.write(&marks(2));
        assert!(world.same_camera(&saved));
        for changed in [WorldCopy { matrix: 0, ..marks(2) }, WorldCopy { lag: 0, ..marks(2) }, WorldCopy { flip: false, ..marks(2) }] {
            world.write(&changed);
            assert!(!world.same_camera(&saved));
        }
    }

    #[test]
    fn a_half_written_world_leaves_the_copy_as_it_was() {
        let (world, mut known, mut copy) = (world(), 0, WorldCopy::default());
        world.write(&marks(3));
        world.read(&mut known, &mut copy);
        let before = copy.clone();
        world.version.fetch_add(1, Relaxed);
        world.count.store(1, Relaxed);
        world.read(&mut known, &mut copy);
        assert_eq!(copy, before);
    }
}
