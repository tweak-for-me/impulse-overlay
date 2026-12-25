//! Complete BGRA8 frames of a D3D11 device, one writer for each layer.

#[cfg(test)]
mod tests;

use std::{collections::VecDeque, sync::atomic::Ordering::Acquire};

use gpu::Completion;
use protocol::{Api, Block, Layer, LayerState, Picture, Publication, Region, pixels::Ticket};
use windows::{
    Win32::Graphics::{Direct3D11::*, Dxgi::IDXGIDevice},
    core::Interface,
};

use crate::{
    Result,
    storage::{self, Mapping, Texture},
};

/// More would only make the newest picture wait for older ones.
const QUEUE: usize = 2;

/// Keep the old publisher alive until the replacement publishes. Hide the layer before teardown.
pub struct Publisher {
    slots: Vec<(Texture, Completion)>,
    mapping: Mapping,
    session: u64,
    adapter: u64,
    api: Api,
    layer: fn(&Block) -> &Layer,
    current: Option<LayerState>,
    pending: VecDeque<(Picture, Ticket)>,
}

impl Publisher {
    /// Use a fresh nonzero surface number from the host's session-wide allocator.
    ///
    /// # Safety
    /// Serialize all access to the device's immediate context, including other layers, on this thread.
    pub unsafe fn new(
        block: &Block,
        layer: fn(&Block) -> &Layer,
        number: u32,
        device: &ID3D11Device,
        (width, height): (u32, u32),
    ) -> Result<Self> {
        let session = block.session.load(Acquire);
        let generation = block.generation.load(Acquire);
        let api = Api::from_id(block.api.load(Acquire)).ok_or("no renderer")?;
        if api.supports_pixels() || session == 0 || !Picture::valid_number(number) {
            return Err("need a named GPU surface in a live session".into());
        }
        let current = Some(layer(block).snapshot());
        // SAFETY: a plain query.
        let adapter = gpu::id_of(&unsafe { device.cast::<IDXGIDevice>()?.GetAdapter()? })?;
        if adapter == 0 || block.adapter.load(Acquire) != adapter {
            return Err("producer and renderer adapters differ".into());
        }
        let picture = Picture::new(api, number, width, height);
        let mapping = Mapping::new(session, picture)?;
        mapping.view().set_generation(generation);
        let textures = storage::textures(device, session, picture)?;
        storage::tell(mapping.view(), &textures);
        let mut slots = Vec::with_capacity(textures.len());
        for image in textures {
            // SAFETY: the caller serializes the immediate context for every slot.
            slots.push((image, unsafe { Completion::new(device)? }));
        }
        let pending = VecDeque::with_capacity(QUEUE);
        Ok(Self { slots, mapping, session, adapter, api, layer, current, pending })
    }

    pub fn publication(&self) -> Publication {
        self.mapping.publication()
    }

    pub fn pending(&self) -> bool {
        self.current.is_some() && !self.pending.is_empty()
    }

    pub fn valid(&self, block: &Block) -> bool {
        self.session == block.session.load(Acquire)
            && self.mapping.view().serves(block.generation.load(Acquire))
            && self.api as u32 == block.api.load(Acquire)
            && self.adapter == block.adapter.load(Acquire)
            && !self.mapping.view().failed()
            && Some((self.layer)(block).snapshot()) == self.current
    }

    /// Record a complete frame or copy on this context. Do not write the target after returning.
    /// `false` means busy: no callback ran and the old frame stays visible. Retry the newest frame.
    pub fn submit(&mut self, block: &Block, draw: impl FnOnce(&ID3D11DeviceContext, &ID3D11Texture2D) -> Result<()>) -> Result<bool> {
        self.submit_slot(block, |_, ctx, image| draw(ctx, image))
    }

    /// Like `submit`, with the reserved slot index for tracking damage within this publisher.
    pub fn submit_slot(
        &mut self,
        block: &Block,
        draw: impl FnOnce(usize, &ID3D11DeviceContext, &ID3D11Texture2D) -> Result<()>,
    ) -> Result<bool> {
        if !self.valid(block) {
            return Err("stale layer".into());
        }
        let queued = self.pending.len();
        if queued == QUEUE {
            return Ok(false);
        }
        let current = self.current.and_then(LayerState::picture);
        let free =
            self.mapping.select(current, |view, picture, revision| Ok(view.reserve(picture.slot as usize, revision + queued as u64)))?;
        let Some((picture, ticket)) = free else { return Ok(false) };
        let slot = picture.slot as usize;
        let (texture, completion) = &self.slots[slot];
        // An error or unwind may leave writes queued. Never reuse the reservation in that case.
        let restore = self.current.take();
        completion.record(|ctx| draw(slot, ctx, &texture.image))?;
        self.pending.push_back((picture, ticket));
        self.current = restore;
        Ok(true)
    }

    /// Permanently retire this producer. Its last complete picture remains readable.
    pub fn cancel(&mut self) {
        self.pending.clear();
        self.current = None;
    }

    /// Publishes at most one frame in order. Drive on the device thread even after the last repaint.
    pub fn poll(&mut self, block: &Block) -> Result<bool> {
        self.finish(block, false, None)
    }

    /// Synchronous reference path, bounded to one second. Prefer `poll` for a UI thread.
    pub fn wait(&mut self, block: &Block) -> Result<bool> {
        self.finish(block, true, None)
    }

    /// Like `wait` for the UI's layer, its `regions` published along with the picture.
    pub fn wait_with(&mut self, block: &Block, regions: &[Region]) -> Result<bool> {
        self.finish(block, true, Some(regions))
    }

    fn finish(&mut self, block: &Block, wait: bool, regions: Option<&[Region]>) -> Result<bool> {
        let (Some(current), Some((picture, _))) = (self.current, self.pending.front()) else { return Ok(false) };
        if !self.slots[picture.slot as usize].1.ready(wait).inspect_err(|_| self.cancel())? {
            return Ok(false);
        }
        if !self.valid(block) {
            self.cancel();
            return Err("renderer or layer changed during submission".into());
        }
        let Some((picture, ticket)) = self.pending.pop_front() else { return Ok(false) };
        let revision = ticket.revision;
        self.mapping.view().release(ticket);
        self.current = None;
        let mut swap = || self.current = (self.layer)(block).replace(current, picture);
        match regions {
            Some(regions) => drop(block.layout.swap((picture.width, picture.height), regions, swap)?),
            None => swap(),
        }
        if self.current.is_none() {
            return Err("layer replaced".into());
        }
        self.mapping.revision = revision;
        Ok(true)
    }
}
