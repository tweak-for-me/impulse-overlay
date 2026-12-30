//! What the GPU may still be at, for the APIs that leave it to us: lists drawn in turn and the pictures they read.

use protocol::SLOTS;

use super::{
    pixels::Reads,
    scene::{Batch, LAYERS, Scene},
};
use crate::error::Result;

/// Lists the GPU may be at. More than a game queues, so there is a free one.
pub const TURNS: usize = 6;
/// Places for pictures: a layer's next surface lies beside the one lists may still read.
pub const PLACES: usize = LAYERS * 2 * SLOTS as usize;

/// How far each turn's list has got: a number that grows with each submission.
pub type Done = [u64; TURNS];

#[derive(Default)]
pub struct Turns {
    pub submitted: Done,
    completed: Done,
    reads: Reads<Done>,
    last: usize,
}

impl Turns {
    pub fn publication(&self) -> Option<protocol::Publication> {
        self.reads.publication()
    }

    pub fn submit(&mut self, turn: usize) -> u64 {
        self.submitted[turn] += 1;
        let serial = self.submitted[turn];
        self.reads.submitted(|after| after[turn] = serial);
        serial
    }

    fn acquire(&mut self, scene: &mut Scene, block: &protocol::Block, mut ready: impl FnMut(usize, u64) -> bool) -> Result<()> {
        self.reads.prepare(scene, block, |after| {
            Ok(after.iter().enumerate().all(|(turn, &serial)| complete(&mut self.completed, turn, serial, &mut ready)))
        })
    }

    pub fn available(&mut self, turn: usize, ready: impl FnMut(usize, u64) -> bool) -> bool {
        complete(&mut self.completed, turn, self.submitted[turn], ready)
    }

    /// `None` when the GPU is so far behind that nothing is free.
    fn free(&mut self, retiring: bool, mut ready: impl FnMut(usize, u64) -> bool) -> Option<usize> {
        let mut free = None;
        for step in 1..=TURNS {
            let turn = (self.last + step) % TURNS;
            if !self.available(turn, &mut ready) {
                continue;
            }
            free.get_or_insert(turn);
            if !retiring {
                break;
            }
        }
        self.last = free?;
        free
    }
}

fn complete(completed: &mut Done, turn: usize, serial: u64, mut ready: impl FnMut(usize, u64) -> bool) -> bool {
    if completed[turn] < serial {
        if !ready(turn, serial) {
            return false;
        }
        completed[turn] = serial;
    }
    true
}

/// `T`: a surface's textures, as the API opens them.
pub struct Surfaces<T> {
    now: [Option<Surface<T>>; LAYERS],
    leaving: [Option<Surface<T>>; LAYERS],
}

struct Surface<T> {
    number: u32,
    half: usize,
    textures: T,
    after: Done,
}

impl<T> Default for Surfaces<T> {
    fn default() -> Self {
        Self { now: [const { None }; LAYERS], leaving: [const { None }; LAYERS] }
    }
}

impl<T> Surfaces<T> {
    pub fn prepare(
        &mut self,
        scene: &mut Scene,
        block: &protocol::Block,
        turns: &mut Turns,
        mut ready: impl FnMut(usize, u64) -> bool,
        mut open: impl FnMut(&Batch, usize, &Reads<Done>) -> Result<Option<T>>,
        release: impl FnMut(T) -> Option<T>,
    ) -> Result<Option<usize>> {
        let hidden = scene.hidden(block);
        turns.acquire(scene, block, &mut ready)?;
        for ((now, leaving), hidden) in self.now.iter_mut().zip(&mut self.leaving).zip(hidden) {
            if hidden && leaving.is_none() {
                *leaving = now.take();
            }
        }
        let batches = &scene.batches;
        let retiring = self.leaving.iter().any(Option::is_some);
        if batches.is_empty() && !retiring {
            return Ok(None);
        }
        let Some(turn) = turns.free(retiring, ready) else { return Ok(None) };
        if retiring {
            self.retire(&turns.completed, release);
        }
        let loaded = self.follow(batches, |batch, place| open(batch, place, &turns.reads))?;
        Ok((loaded && !batches.is_empty()).then_some(turn))
    }

    pub fn submit(&mut self, turns: &mut Turns, turn: usize, batches: &[Batch]) -> u64 {
        let serial = turns.submit(turn);
        for batch in batches {
            if let Some(surface) = &mut self.now[batch.layer] {
                surface.after[turn] = serial;
            }
        }
        serial
    }

    fn retire(&mut self, completed: &Done, mut release: impl FnMut(T) -> Option<T>) {
        for slot in &mut self.leaving {
            if let Some(old) = slot.take_if(|old| completed.iter().zip(old.after).all(|(done, after)| *done >= after)) {
                *slot = release(old.textures).map(|textures| Surface { textures, ..old });
            }
        }
    }

    /// Skip a draw if the previous half is still in use or a publication vanished during import.
    fn follow(&mut self, batches: &[Batch], mut open: impl FnMut(&Batch, usize) -> Result<Option<T>>) -> Result<bool> {
        for batch in batches {
            let (now, leaving) = (&mut self.now[batch.layer], &mut self.leaving[batch.layer]);
            if now.as_ref().is_some_and(|surface| surface.number == batch.surface) {
                continue;
            }
            if leaving.is_some() {
                return Ok(false);
            }
            let half = now.as_ref().map_or(0, |before| 1 - before.half);
            let Some(textures) = open(batch, first_place(batch.layer, half))? else { return Ok(false) };
            *leaving = now.replace(Surface { number: batch.surface, half, textures, after: Done::default() });
        }
        Ok(true)
    }

    /// Of a slot of the layer's surface.
    pub fn place(&self, layer: usize, slot: usize) -> usize {
        first_place(layer, self.now[layer].as_ref().map_or(0, |surface| surface.half)) + slot
    }

    pub fn textures(&self, layer: usize) -> Option<&T> {
        self.now[layer].as_ref().map(|surface| &surface.textures)
    }
}

fn first_place(layer: usize, half: usize) -> usize {
    (layer * 2 + half) * SLOTS as usize
}

#[cfg(test)]
mod backlog;

#[cfg(test)]
mod tests {
    use protocol::pixels::{self, View};
    use windows::{
        Win32::{
            Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
            System::Memory::{
                CreateFileMappingW, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READWRITE, UnmapViewOfFile,
            },
        },
        core::HSTRING,
    };

    use super::*;
    use crate::error::Error;

    /// A named mapping the host paints through, while production opens the same pages by name.
    pub(super) struct Mapped {
        mapping: HANDLE,
        address: MEMORY_MAPPED_VIEW_ADDRESS,
        pub(super) view: View,
    }

    impl Mapped {
        pub(super) fn new(session: u64, surface: u32) -> Result<Self> {
            let name = HSTRING::from(pixels::name(session, surface));
            let bytes = pixels::size((8, 8), surface).ok_or_else(Error::empty)?;
            // SAFETY: a fresh zeroed mapping, unmapped by `Drop` after its only view.
            unsafe {
                let mapping = CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, bytes as u32, &name)?;
                let address = MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, bytes);
                match View::new(address.Value, bytes) {
                    Some(view) => Ok(Self { mapping, address, view }),
                    None => {
                        let error = Error::from_thread();
                        let _ = CloseHandle(mapping);
                        Err(error)
                    }
                }
            }
        }
    }

    impl Drop for Mapped {
        fn drop(&mut self) {
            // SAFETY: the producer no longer uses its view.
            unsafe {
                let _ = UnmapViewOfFile(self.address);
                let _ = CloseHandle(self.mapping);
            }
        }
    }

    #[test]
    fn a_slot_waits_for_its_own_submissions_even_when_hidden() -> Result<()> {
        let mut turns = Turns::default();
        let mut scene = Scene::default();
        let session = u64::from(std::process::id()) << 32;
        let atlas = Batch { session, layer: 1, surface: 1, size: (8, 8), slot: 0, first: 0, count: 1, bodies: 0 };
        let missing = Batch { layer: 0, surface: 2, ..atlas };
        // SAFETY: zero is the initial state of the protocol.
        let block: protocol::Block = unsafe { std::mem::zeroed() };
        let picture = protocol::Picture::new(protocol::Api::D3D12, 1, 8, 8);
        block.atlas.show(picture);
        let mapped = Mapped::new(session, 1)?;
        let paint = |slot| mapped.view.paint(slot, 1, || Ok::<_, Error>(()));
        assert!(paint(0)? && paint(1)?);
        mapped.view.set_generation(2);
        scene.generation = 1;
        scene.batches.push(atlas);
        turns.acquire(&mut scene, &block, |_, _| true)?;
        assert!(scene.batches.is_empty());
        scene.generation = 2;
        scene.batches.push(Batch { slot: 1, ..atlas });
        turns.acquire(&mut scene, &block, |_, _| false)?;
        assert!(scene.batches.is_empty() && paint(1)?);
        scene.batches.extend([atlas, missing]);
        turns.acquire(&mut scene, &block, |_, _| false)?;
        assert_eq!(scene.batches.len(), 1);
        assert_eq!(scene.batches[0].layer, 1);
        turns.submit(1);
        turns.acquire(&mut scene, &block, |_, _| panic!("same picture"))?;
        turns.submit(3);
        assert!(!paint(0)?);
        block.atlas.show(protocol::Picture { slot: 1, ..picture });
        scene.batches[0].slot = 1;
        turns.acquire(&mut scene, &block, |i, _| i == 1)?;
        turns.submit(2);
        assert!(!paint(0)? && !paint(1)?);
        scene.batches[0] = missing;
        turns.acquire(&mut scene, &block, |i, _| i == 3)?;
        assert!(scene.batches.is_empty());
        assert!(paint(0)? && !paint(1)?);
        turns.acquire(&mut scene, &block, |i, _| i == 2)?;
        assert!(paint(1)?);
        Ok(())
    }

    #[test]
    fn a_turn_is_free_once_the_gpu_is_done_with_it() {
        let mut turns = Turns::default();
        for expected in [1, 2, 3, 4, 5, 0] {
            assert_eq!(turns.free(false, |_, _| panic!("unused fence")), Some(expected));
            turns.submitted[expected] += 1;
        }
        assert_eq!(turns.free(false, |_, _| false), None);
        let mut checked = Vec::new();
        assert_eq!(
            turns.free(false, |i, _| {
                checked.push(i);
                i == 4
            }),
            Some(4)
        );
        assert_eq!(checked, [1, 2, 3, 4]);
        checked.clear();
        assert_eq!(
            turns.free(false, |i, _| {
                checked.push(i);
                true
            }),
            Some(5)
        );
        assert_eq!(checked, [5]);
        assert_eq!(turns.completed, [0, 0, 0, 0, 1, 1]);
        assert_eq!(
            turns.free(true, |i, _| {
                assert!(i < 4);
                true
            }),
            Some(0)
        );
        assert_eq!(turns.completed, turns.submitted);
        turns.submitted[1] += 1;
        assert_eq!(
            turns.free(false, |i, n| {
                assert_eq!((i, n), (1, 2));
                false
            }),
            Some(2)
        );
    }

    #[test]
    fn a_missed_import_keeps_the_old_half_until_both_queues_finish() -> Result<()> {
        let mut surfaces = Surfaces::default();
        let mut turns = Turns::default();
        let mut batch = Batch { session: 1, layer: 0, surface: 1, size: (8, 8), slot: 2, first: 0, count: 1, bodies: 0 };
        let open = |_: &Batch, place| Ok(Some(place));
        let atlas = Batch { layer: 1, surface: 4, ..batch };
        assert!(surfaces.follow(&[batch, atlas], open)?);
        surfaces.submit(&mut turns, 1, &[batch]);
        surfaces.submit(&mut turns, 3, &[batch]);
        surfaces.submit(&mut turns, 4, &[atlas]);
        batch.surface = 2;
        assert!(!surfaces.follow(&[batch], |_, _| Ok(None))?);
        assert_eq!(surfaces.place(0, 2), 2);
        assert!(surfaces.follow(&[batch], open)?);
        assert_eq!(surfaces.place(0, 2), first_place(0, 1) + 2);
        assert_eq!(turns.free(true, |i, _| i == 1), Some(1));
        turns.submitted[1] += 1;
        batch.surface = 3;
        surfaces.retire(&turns.completed, |_| panic!("still in use"));
        assert!(!surfaces.follow(&[batch], |_, _| panic!("in use"))?);
        // Turn 1 is busy again, but only turn 3 still reads the first surface.
        turns.free(true, |i, _| i == 3);
        surfaces.retire(&turns.completed, Some);
        assert!(!surfaces.follow(&[batch], |_, _| panic!("worker full"))?);
        assert!(surfaces.follow(&[Batch { surface: 2, ..batch }], |_, _| panic!("already open"))?);
        surfaces.retire(&turns.completed, |place| {
            assert_eq!(place, 0);
            None
        });
        assert!(surfaces.follow(&[batch], open)?);
        assert_eq!(surfaces.place(0, 2), 2);
        Ok(())
    }

    #[test]
    fn a_surface_leaves_when_no_list_reads_it() {
        let (mut surfaces, mut turns) = (Surfaces::default(), Turns::default());
        // SAFETY: zero is the initial state of the protocol.
        let block: protocol::Block = unsafe { std::mem::zeroed() };
        let batch = |surface| Batch { session: 1, layer: 1, surface, size: (8, 8), slot: 0, first: 0, count: 1, bodies: 0 };
        let open = |_: &Batch, place| Ok(Some(place));
        assert_eq!(surfaces.follow(&[batch(1)], open), Ok(true));
        surfaces.submit(&mut turns, 2, &[batch(1)]);
        block.atlas.show(protocol::Picture::new(protocol::Api::D3D12, 2, 8, 8));
        assert_eq!(surfaces.follow(&[batch(2)], open), Ok(true));
        assert_eq!(surfaces.follow(&[batch(3)], open), Ok(false));
        assert_eq!(
            surfaces.prepare(&mut Scene::default(), &block, &mut turns, |i, _| i == 2, |_, _, _| panic!("hidden"), |_| None),
            Ok(None)
        );
        assert!(surfaces.leaving[1].is_none());
        turns.submitted[1] = 1;
        assert_eq!(
            surfaces.prepare(&mut Scene::default(), &block, &mut turns, |_, _| panic!("idle"), |_, _, _| panic!("hidden"), |_| None),
            Ok(None)
        );
        assert_eq!(surfaces.textures(1), Some(&first_place(1, 1)));
        assert_eq!(surfaces.place(1, 2), first_place(1, 1) + 2);
        block.atlas.hide();
        surfaces.submit(&mut turns, 3, &[batch(2)]);
        let mut hidden = |done: bool, release: fn(usize) -> Option<usize>| {
            let mut captured = Scene::default();
            captured.batches.push(batch(2));
            surfaces.prepare(&mut captured, &block, &mut turns, |_, _| done, |_, _, _| panic!("hidden"), release)
        };
        assert_eq!(hidden(false, |_| panic!("still read")), Ok(None));
        assert_eq!(hidden(true, |_| None), Ok(None));
        assert!(surfaces.now[1].is_none() && surfaces.leaving[1].is_none());
    }
}
