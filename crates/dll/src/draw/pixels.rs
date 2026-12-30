//! A reader per layer, kept open until the host replaces that surface.

use protocol::{
    SLOTS,
    pixels::{self, Ticket, View},
};
use windows::{
    Win32::{
        Foundation::CloseHandle,
        System::Memory::{FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile},
    },
    core::HSTRING,
};

use super::scene::{Batch, LAYERS, Scene, UI};

/// One ticket covers repeated reads of the same slot, possibly on several queues.
#[derive(Default)]
pub struct Reads<P>([Option<Reading<P>>; LAYERS]);

struct Reading<P> {
    surface: Surface,
    slots: Layer<P>,
}

#[derive(Default)]
struct Layer<P> {
    active: Option<usize>,
    held: [Option<(Ticket, P)>; SLOTS as usize],
}

impl<P: Default> Reads<P> {
    pub fn prepare(
        &mut self,
        scene: &mut Scene,
        block: &protocol::Block,
        mut finished: impl FnMut(&P) -> crate::error::Result<bool>,
    ) -> crate::error::Result<()> {
        for (index, entry) in self.0.iter_mut().enumerate() {
            let batch = scene.batches.iter().find(|batch| batch.layer == index);
            if let Some(batch) = batch
                && entry.as_ref().is_none_or(|read| read.surface.number != batch.surface)
            {
                *entry = Surface::open(batch).map(|surface| Reading { surface, slots: Layer::default() });
            }
            let mut admitted = false;
            if let Some(Reading { surface, slots }) = entry {
                let next = batch.filter(|_| surface.view.serves(scene.generation) && !surface.view.failed()).map(|batch| batch.slot);
                let published = || batch.is_some_and(|batch| batch.published(block));
                admitted = slots.select(&surface.view, next, published, &mut finished)? && next.is_some();
            }
            if batch.is_some() && !admitted {
                scene.batches.retain(|batch| batch.layer != index);
            }
        }
        Ok(())
    }

    pub fn import<T>(
        &self,
        block: &protocol::Block,
        batch: &Batch,
        opened: crate::error::Result<T>,
        device_status: impl FnOnce() -> crate::error::Result<()>,
    ) -> crate::error::Result<Option<T>> {
        match batch.import(block, opened) {
            Ok(surface) => Ok(surface),
            Err(_) => {
                device_status()?;
                if let Some(read) = &self.0[batch.layer]
                    && read.surface.number == batch.surface
                {
                    read.surface.view.fallback();
                }
                Ok(None)
            }
        }
    }

    /// Of the textures of a layer that is read, 0 for one to open by its name.
    pub fn handles(&self, layer: usize) -> impl Iterator<Item = u64> {
        let view = self.0[layer].as_ref().map(|read| &read.surface.view);
        (0..SLOTS as usize).map(move |slot| view.map_or(0, |view| view.handle(slot)))
    }

    pub fn publication(&self) -> Option<protocol::Publication> {
        let ui = self.0[UI].as_ref()?;
        let (ticket, _) = ui.slots.held[ui.slots.active?].as_ref()?;
        Some(protocol::Publication { surface: ui.surface.number, revision: ticket.revision })
    }

    pub fn submitted(&mut self, mut mark: impl FnMut(&mut P)) {
        for read in self.0.iter_mut().flatten() {
            if let Some(slot) = read.slots.active
                && let Some((_, proof)) = &mut read.slots.held[slot]
            {
                mark(proof);
            }
        }
    }
}

impl<P: Default> Layer<P> {
    fn select(
        &mut self,
        view: &View,
        next: Option<usize>,
        published: impl FnOnce() -> bool,
        mut finished: impl FnMut(&P) -> crate::error::Result<bool>,
    ) -> crate::error::Result<bool> {
        for (slot, held) in self.held.iter_mut().enumerate() {
            if Some(slot) != next
                && let Some((_, proof)) = held
                && finished(proof)?
                && let Some((ticket, _)) = held.take()
            {
                view.release(ticket);
            }
        }
        self.active = None;
        if let Some(slot) = next
            && self.held[slot].is_none()
        {
            let Some(ticket) = acquire(view, slot, published) else { return Ok(false) };
            self.held[slot] = Some((ticket, P::default()));
        }
        self.active = next;
        Ok(true)
    }
}

#[cfg(test)]
#[test]
fn a_resumed_draw_requires_a_new_completion_marker() -> crate::error::Result<()> {
    let bytes = pixels::size((8, 8), 1).ok_or_else(crate::error::Error::empty)?;
    let mut storage = vec![0u64; bytes.div_ceil(8)];
    // SAFETY: aligned zeroed header, live for the test.
    let Some(view) = (unsafe { View::new(storage.as_mut_ptr().cast(), bytes) }) else { panic!() };
    let paint = || view.paint(0, 1, || Ok::<_, crate::error::Error>(()));
    assert!(paint()?);
    let mut layer = Layer::<u64>::default();
    for serial in [1, 2] {
        assert!(layer.select(&view, Some(0), || true, |_| panic!("active slot"))?);
        layer.held[0].as_mut().ok_or_else(crate::error::Error::empty)?.1 = serial;
        assert!(layer.select(&view, None, || true, |&last| Ok(last < serial))?);
        assert!(!paint()?);
    }
    assert!(layer.select(&view, None, || true, |&last| Ok(last == 2))?);
    assert!(paint()?);
    Ok(())
}

#[derive(Default)]
pub struct Pixels([Option<Surface>; LAYERS]);

struct Surface {
    number: u32,
    size: (u32, u32),
    view: View,
}

pub struct Published<'a> {
    pub view: &'a View,
    pub batch: &'a Batch,
    block: &'a protocol::Block,
}

impl Published<'_> {
    pub fn read(&self) -> Option<pixels::Read<'_>> {
        self.view.read(self.batch.slot).filter(|_| self.batch.published(self.block))
    }

    pub fn acquire(&self) -> Option<Ticket> {
        acquire(self.view, self.batch.slot, || self.batch.published(self.block))
    }
}

fn acquire(view: &View, slot: usize, published: impl FnOnce() -> bool) -> Option<Ticket> {
    // The producer may have gone around the ring since scene capture.
    let ticket = view.acquire(slot)?;
    if published() {
        Some(ticket)
    } else {
        view.release(ticket);
        None
    }
}

#[test]
fn a_repainted_slot_needs_a_new_publication() {
    // SAFETY: the block starts zeroed. The aligned backing lives until both leases end.
    let block: Box<protocol::Block> = unsafe { Box::new_zeroed().assume_init() };
    for api in [protocol::Api::D3D9, protocol::Api::OpenGl] {
        for shared in [false, true] {
            let picture = protocol::Picture::new(api, 1, 1, 1);
            let picture = if shared { picture.shared(api) } else { picture };
            let batch = Batch { session: 1, layer: 0, surface: picture.surface, slot: 0, first: 0, count: 1, bodies: 0, size: (1, 1) };
            let Some(bytes) = pixels::size(batch.size, batch.surface) else { panic!() };
            let mut storage = vec![0u64; bytes.div_ceil(8)];
            // SAFETY: one aligned, zeroed mapping, no other users.
            let Some(view) = (unsafe { View::new(storage.as_mut_ptr().cast(), bytes) }) else { panic!() };
            let published = Published { view: &view, batch: &batch, block: &block };
            block.picture.show(protocol::Picture { slot: 1, ..picture });
            if shared {
                assert_eq!(view.paint(0, 4, || Ok::<_, ()>(())), Ok(true));
                assert!(published.acquire().is_none());
                block.picture.show(picture);
                let Some(ticket) = published.acquire() else { panic!() };
                assert_eq!(ticket.revision, 4);
                view.release(ticket);
            } else {
                let full = pixels::Rect::full(batch.size);
                assert!(view.write(0, &[0; 4], 1, 4, full, full));
                assert!(published.read().is_none());
                block.picture.show(picture);
                assert_eq!(published.read().map(|read| read.revision), Some(4));
            }
        }
    }
}

impl Pixels {
    pub fn current(&self, layer: usize, number: u32) -> Option<&View> {
        let surface = self.0.get(layer)?.as_ref()?;
        (surface.number == number).then_some(&surface.view)
    }

    pub fn published<'a>(&'a mut self, batch: &'a Batch, generation: u64, block: &'a protocol::Block) -> Option<Published<'a>> {
        let current = self.0.get_mut(batch.layer)?;
        if current.as_ref().is_none_or(|surface| (surface.number, surface.size) != (batch.surface, batch.size)) {
            *current = Surface::open(batch);
        }
        let view = &current.as_ref()?.view;
        view.serves(generation).then_some(Published { view, batch, block })
    }
}

impl Surface {
    fn open(batch: &Batch) -> Option<Self> {
        let bytes = pixels::size(batch.size, batch.surface)?;
        let name = HSTRING::from(pixels::name(batch.session, batch.surface));
        // SAFETY: the view keeps the mapping alive on its own.
        unsafe {
            let handle = OpenFileMappingW(FILE_MAP_WRITE.0, false, &name).ok()?;
            let view = MapViewOfFile(handle, FILE_MAP_WRITE, 0, 0, bytes);
            let _ = CloseHandle(handle);
            Some(Self { number: batch.surface, size: batch.size, view: View::new(view.Value, bytes)? })
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: no outstanding leases.
        let _ = unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.view.address() }) };
    }
}
