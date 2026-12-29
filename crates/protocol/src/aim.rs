//! Where the app aims. The DLL asks the depth there itself, each few frames, and draws a ring that lies on what is there, and how far
//! it is.

use std::{
    array::from_fn,
    sync::atomic::{
        AtomicU32, AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
        fence,
    },
};

use types::Sprite;

const OFF: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Aim {
    /// Of the game's frame, from the top left.
    pub at: [u16; 2],
    /// Parts of the marks' atlas: a dot of the ring's edge, one of the line over it, and what lies in the middle.
    pub dots: [Sprite; 3],
    /// How far it is, right of the ring: where its plate starts and ends, and the digits from 0.
    pub ends: [Sprite; 2],
    pub digits: [Sprite; 10],
    /// From where in the world, and what a unit along each axis counts. All 0: no number.
    pub from: [f32; 3],
    pub scale: [f32; 3],
    /// Farther from the camera than this nothing is shown.
    pub reach: f32,
}

/// One writer. A reader that meets it halfway keeps what it had.
#[repr(C)]
pub struct Aiming {
    /// Above the pixel a count, odd while the host writes.
    state: AtomicU64,
    sprites: [[AtomicU32; 3]; 15],
    from: [AtomicU32; 3],
    scale: [AtomicU32; 3],
    reach: AtomicU32,
}

impl Aiming {
    pub fn write(&self, aim: Option<Aim>) {
        let count = (self.state.load(Relaxed) >> 32) | 1;
        self.state.store(count << 32, Relaxed);
        fence(Release);
        let pixel = aim.map_or(OFF, |Aim { at: [x, y], dots, ends, digits, from, scale, reach }| {
            for (cells, sprite) in self.sprites.iter().zip(dots.into_iter().chain(ends).chain(digits)) {
                cells.iter().zip(crate::world::sprite_words(sprite)).for_each(|(cell, word)| cell.store(word, Relaxed));
            }
            for (cells, values) in [(&self.from, from), (&self.scale, scale)] {
                cells.iter().zip(values).for_each(|(cell, value)| cell.store(value.to_bits(), Relaxed));
            }
            self.reach.store(reach.to_bits(), Relaxed);
            u32::from(x) | u32::from(y) << 16
        });
        self.state.store((count + 1) << 32 | u64::from(pixel), Release);
    }

    /// `known`: the state `copy` is of.
    pub fn read(&self, known: &mut u64, copy: &mut Option<Aim>) {
        let state = self.state.load(Acquire);
        if state == *known || state >> 32 & 1 == 1 {
            return;
        }
        let sprite = |index: usize| crate::world::sprite_of(self.sprites[index].each_ref().map(|cell| cell.load(Relaxed)));
        let place = |cells: &[AtomicU32; 3]| cells.each_ref().map(|cell| f32::from_bits(cell.load(Relaxed)));
        let aim = (state as u32 != OFF).then(|| Aim {
            at: [state as u16, (state >> 16) as u16],
            dots: from_fn(sprite),
            ends: from_fn(|index| sprite(3 + index)),
            digits: from_fn(|index| sprite(5 + index)),
            from: place(&self.from),
            scale: place(&self.scale),
            reach: f32::from_bits(self.reach.load(Relaxed)),
        });
        fence(Acquire);
        if self.state.load(Relaxed) == state {
            (*known, *copy) = (state, aim);
        }
    }
}

#[test]
fn an_aim_is_read_as_it_was_written_until_it_is_taken_away() {
    // SAFETY: atomics only, any bytes are valid.
    let aiming: Aiming = unsafe { std::mem::zeroed() };
    let (mut known, mut copy) = (0, None);
    let mut read = || {
        aiming.read(&mut known, &mut copy);
        copy
    };
    assert_eq!(read(), None);
    let dot = |n: u16| Sprite { corner: [n, 40000], size: [3, n], anchor: [-5, n as i16] };
    let aim = |at| Aim {
        at,
        dots: [1, 2, 3].map(dot),
        ends: [4, 5].map(dot),
        digits: from_fn(|n| dot(n as u16 + 6)),
        from: [1., -2., 0.5],
        scale: [0.01, 0., 1.],
        reach: 9.,
    };
    for at in [[0, 0], [2559, 1439]] {
        aiming.write(Some(aim(at)));
        assert_eq!(read(), Some(aim(at)));
    }
    let state = aiming.state.fetch_or(1 << 32, Relaxed);
    aiming.reach.store(0, Relaxed);
    assert_eq!(read(), Some(aim([2559, 1439])), "half of the next");
    aiming.state.store(state, Relaxed);
    aiming.write(None);
    assert_eq!(read(), None);
}
