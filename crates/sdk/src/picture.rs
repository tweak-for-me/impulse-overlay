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

impl Pixels {
    /// From the rows of the one before: an atlas grows by a sprite at a time, and only what is new is copied.
    pub(crate) fn differs(&self, before: Option<&Self>) -> Option<Rect> {
        let Some(before) = before.filter(|before| before.size == self.size) else { return Some(Rect::full(self.size)) };
        if std::ptr::eq(self, before) {
            return None;
        }
        let row = self.size.0 as usize * 4;
        let differs = |row: &(usize, (&[u8], &[u8]))| row.1.0 != row.1.1;
        let mut rows = before.bgra.chunks(row).zip(self.bgra.chunks(row)).enumerate().filter(differs).map(|(at, _)| at as u32);
        let first = rows.next()?;
        Some(Rect(0, first, self.size.0, rows.next_back().unwrap_or(first) + 1))
    }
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

#[cfg(test)]
#[test]
fn only_the_rows_that_differ_are_copied() {
    let pixels = |lit: &[usize]| {
        let mut bgra = vec![0; 4 * 4 * 8];
        lit.iter().for_each(|&at| bgra[at] = 1);
        Pixels { size: (4, 8), bgra, damage: None }
    };
    let old = pixels(&[0]);
    assert_eq!(old.differs(None), Some(Rect::full((4, 8))));
    assert_eq!(pixels(&[0]).differs(Some(&old)), None);
    assert_eq!(pixels(&[0, 16 * 3 + 5]).differs(Some(&old)), Some(Rect(0, 3, 4, 4)));
    assert_eq!(pixels(&[0, 16 * 2, 16 * 5 + 15]).differs(Some(&old)), Some(Rect(0, 2, 4, 6)));
}
