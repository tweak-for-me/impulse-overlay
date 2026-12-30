//! What goes over one frame, the same for every API: rectangles of the host's two layers.

use std::sync::atomic::Ordering::Relaxed;

use protocol::{Block, Picture, SLOTS};
use windows::{
    Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    },
    core::HSTRING,
};

use super::{
    body::{Body, Stage},
    hdr::Output,
    quad::Quad,
};

pub const UI: usize = 0;
/// The marks' sprites.
pub const ATLAS: usize = 1;
pub const LAYERS: usize = 2;

/// Rectangles that show the same picture.
#[derive(Clone, Copy, PartialEq)]
pub struct Batch {
    pub session: u64,
    pub layer: usize,
    pub surface: u32,
    /// Of its picture.
    pub size: (u32, u32),
    pub slot: usize,
    pub first: usize,
    pub count: usize,
    /// Of the scene's, with their icons from this picture, below its rectangles.
    pub bodies: usize,
}

impl Batch {
    fn current(&self, block: &Block) -> Option<Picture> {
        let layer = if self.layer == ATLAS { &block.atlas } else { &block.picture };
        layer.picture().filter(|picture| picture.surface == self.surface)
    }

    pub fn published(&self, block: &Block) -> bool {
        self.current(block).is_some_and(|picture| picture.slot as usize == self.slot)
    }

    /// Of a surface replaced since the scene was captured nothing holds: its names are closed, its handles may be another's.
    pub fn import<T>(&self, block: &Block, result: crate::error::Result<T>) -> crate::error::Result<Option<T>> {
        match result {
            _ if self.current(block).is_none() => Ok(None),
            result => result.map(Some),
        }
    }
}

#[derive(Default)]
pub struct Scene {
    pub output: Output,
    pub generation: u64,
    session: u64,
    pub quads: Vec<Quad>,
    pub batches: Vec<Batch>,
    pub bodies: Vec<Body>,
    pub stage: Stage,
}

impl Scene {
    /// For the next frame. What comes in first lies below.
    pub fn clear(&mut self, block: &Block) {
        self.generation = block.generation.load(Relaxed);
        self.session = block.session.load(Relaxed);
        self.quads.clear();
        self.batches.clear();
        self.bodies.clear();
    }

    /// Layers the host hid, also since they came in: they come back with another surface.
    pub fn hidden(&mut self, block: &Block) -> [bool; LAYERS] {
        let hidden = [&block.picture, &block.atlas].map(|layer| layer.picture().is_none());
        self.batches.retain(|batch| !hidden[batch.layer]);
        hidden
    }

    /// `quads` that show `picture`, over what is there. Gives their number.
    pub fn push(&mut self, layer: usize, picture: Picture, quads: impl Iterator<Item = Quad>) -> usize {
        let first = self.quads.len();
        self.quads.extend(quads);
        let count = self.quads.len() - first;
        let bodies = if layer == ATLAS { self.bodies.len() } else { 0 };
        if count + bodies > 0 {
            self.batches.push(Batch {
                session: self.session,
                layer,
                surface: picture.surface,
                size: (picture.width, picture.height),
                slot: picture.slot as usize,
                first,
                count,
                bodies,
            });
        }
        count
    }

    /// For the picture of this frame.
    pub fn stage(&self) -> Stage {
        Stage { output: self.output, ..self.stage }
    }
}

#[test]
fn a_superseded_surface_is_a_miss_not_a_renderer_failure() {
    use crate::error::Error;
    use protocol::Api;

    // SAFETY: all protocol fields allow zero.
    let block: Block = unsafe { std::mem::zeroed() };
    let batch = Batch { session: 1, layer: ATLAS, surface: 2, slot: 1, first: 0, count: 1, bodies: 0, size: (8, 8) };
    let failed = || batch.import::<()>(&block, Err(Error::empty()));
    block.atlas.show(Picture::new(Api::Vulkan, 2, 8, 8));
    assert!(failed().is_err());
    block.atlas.show(Picture::new(Api::Vulkan, 3, 8, 8));
    assert_eq!(failed(), Ok(None));
    assert_eq!(batch.import(&block, Ok(())), Ok(None));
}

pub fn texture_names(batch: &Batch) -> impl Iterator<Item = HSTRING> {
    (0..SLOTS).map(move |slot| HSTRING::from(protocol::texture_name(batch.session, batch.surface, slot)))
}

/// The host's colours are sRGB already: written as they are.
pub fn plain(format: DXGI_FORMAT) -> DXGI_FORMAT {
    match format {
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => DXGI_FORMAT_B8G8R8A8_UNORM,
        format => format,
    }
}
