//! What goes over a frame of the game, and a renderer for each API. Where the frame was caught it does not know.

mod d3d11;
mod d3d12;
pub mod d3d9;
#[cfg(feature = "depth")]
pub mod depth;
mod frame;
pub mod hdr;
pub mod opengl;
mod pixels;
mod quad;
mod renderer;
mod scene;
mod turns;
pub mod vulkan;

pub use frame::{Frame, Source, Target};
#[cfg(feature = "depth")]
pub use quad::{DIGITS, DOTS};
pub use renderer::{Home, Renderer};
#[cfg(feature = "world")]
pub use scene::ATLAS;
pub use {
    quad::Quad,
    scene::{Scene, UI},
};
