//! What an overlay inside a game and one over it both speak of. Plain data.

mod error;
mod rect;
mod shader;
mod shape;

pub use error::Error;
pub use rect::Rect;
pub use shader::{Code, Shader};
pub use shape::{Shape, Stand};

/// A window message, a mouse's place in pixels of the game's frame, the wheel's too. A double click is two presses. A button let go
/// outside the window is only told of by the next move, which comes without it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputEvent {
    pub message: u32,
    pub wparam: u64,
    pub lparam: u64,
}

impl InputEvent {
    /// The mouse's place, for a message of the mouse.
    pub fn point(&self) -> [i32; 2] {
        [self.lparam as i16, (self.lparam >> 16) as i16].map(i32::from)
    }

    /// Any button of the mouse, for a message of the mouse.
    pub fn button_down(&self) -> bool {
        // MK_LBUTTON, MK_RBUTTON, MK_MBUTTON, MK_XBUTTON1, MK_XBUTTON2.
        self.wparam & 0x73 != 0
    }

    /// The same one elsewhere. A message has 16 bits for a side.
    pub fn at(self, point: [i32; 2]) -> Self {
        let [x, y] = point.map(|side| side.clamp(i16::MIN.into(), i16::MAX.into()) as u16);
        Self { lparam: u64::from(x) | u64::from(y) << 16, ..self }
    }
}

/// A premultiplied BGRA8 texture behind a legacy (KMT) shared handle, a number valid in any process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shared {
    pub handle: usize,
    pub width: u32,
    pub height: u32,
}

/// When a texture's pixels are complete. A new frame has a new value: the same one is taken for the same pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fence {
    /// An `ID3D11Fence` of the texture's device, by a shared handle of this process. 0 for a texture of the device that copies it: its
    /// frames come in order by themselves.
    pub handle: usize,
    pub value: u64,
}

/// `at`: a pixel of the game's frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layer {
    pub texture: Shared,
    pub at: [i32; 2],
    /// The copy waits for it on the GPU: a flush does not order two devices. `None`, nothing is waited for: the pixels are complete.
    pub ready: Option<Fence>,
}

impl Layer {
    /// The frame `drawn` was copied from. Without a fence nobody knows.
    pub fn is_frame_of(&self, drawn: &Self) -> bool {
        self.texture == drawn.texture && self.ready.is_some() && self.ready == drawn.ready
    }
}

/// A part of an atlas, in pixels. `anchor` is the pixel of it that lies on the point it marks, outside of it too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sprite {
    pub corner: [u16; 2],
    pub size: [u16; 2],
    pub anchor: [i16; 2],
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_stays_on_its_side_of_what_a_message_can_hold() {
        let event = InputEvent { message: 0x200, wparam: 0, lparam: 0 };
        for point in [[5, 7], [-3, 32767], [-32768, 0]] {
            assert_eq!(event.at(point).point(), point);
        }
        assert_eq!(event.at([5 - 65536, 70000]).point(), [-32768, 32767]);
    }
}
