use types::{Error, InputEvent};

use crate::{Pick, Sight};

/// Told on the overlay's thread, one after another: hand it on and return.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The game's frame in its pixels, and the LUID of the GPU that textures for it have to be on. With the first one layers
    /// show, the next ones tell of a change.
    Frame { size: (u32, u32), adapter: u64 },
    /// A window message for the layer of this order, a mouse's place from the layer's corner, `WM_MOUSELEAVE` once the mouse went
    /// from it. `corner`: where in the frame that was. A drag takes the sum: by its own place the layer would run after itself.
    Input { layer: i32, corner: [i32; 2], event: InputEvent },
    /// The mouse and the keyboard are the overlay's, or no longer. Over the game also when Windows refused, or the user went to
    /// another window: ask again for them then. In the game they come back by themselves.
    Interactive(bool),
    /// Of the game's camera, for `Overlay::world`.
    Sight(Sight),
    /// The answer to `World::pick`.
    Picked { at: [u32; 2], pick: Pick },
    /// The last one. Another overlay may open for the game.
    Closed(Result<(), Error>),
}

/// Windows' own, by their numbers there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u16)]
pub enum Cursor {
    #[default]
    Arrow = 32512,
    Text = 32513,
    Wait = 32514,
    Cross = 32515,
    ResizeFalling = 32642,
    ResizeRising = 32643,
    ResizeLeftRight = 32644,
    ResizeUpDown = 32645,
    ResizeAll = 32646,
    NotAllowed = 32648,
    Hand = 32649,
}
