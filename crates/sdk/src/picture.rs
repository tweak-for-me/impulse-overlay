use std::sync::Arc;

use types::{Fence, Rect, Shared};

/// Drawn by the processor.
#[derive(Clone, Debug)]
pub struct Pixels {
    pub size: (u32, u32),
    /// Premultiplied BGRA, a byte each, the rows without gaps.
    pub bgra: Vec<u8>,
    /// What changed since the picture before of this layer. `None`: maybe all of it.
    pub damage: Option<Rect>,
}

/// Drawn by the app on the GPU that `Event::Frame` names. It has to stay until another picture took its place or its layer is
/// hidden.
#[derive(Clone, Copy, Debug)]
pub struct Texture {
    pub shared: Shared,
    /// `None`: the pixels are complete.
    pub ready: Option<Fence>,
}

#[derive(Clone, Debug)]
pub enum Picture {
    Pixels(Arc<Pixels>),
    Texture(Texture),
}

impl Picture {
    pub fn size(&self) -> (u32, u32) {
        match self {
            Self::Pixels(pixels) => pixels.size,
            Self::Texture(Texture { shared, .. }) => (shared.width, shared.height),
        }
    }
}

impl From<Pixels> for Picture {
    fn from(pixels: Pixels) -> Self {
        Self::Pixels(Arc::new(pixels))
    }
}

impl From<Texture> for Picture {
    fn from(texture: Texture) -> Self {
        Self::Texture(texture)
    }
}
