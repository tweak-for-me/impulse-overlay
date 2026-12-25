//! OpenGL: a context of our own draws into the back buffer of the game's window just before the swap, and the game's context is current
//! again when we are done.

mod back;
pub mod gl;
mod interop;
mod renderer;

use windows::Win32::Graphics::Gdi::HDC;

use super::Frame;
pub use renderer::Renderer;

/// The game's window as it is swapped. Nothing of the game's own objects is kept in it.
pub struct Image {
    pub frame: Frame,
    pub dc: HDC,
    /// Of the DC: a context made for one serves any DC of the same window and format.
    pub format: i32,
}
