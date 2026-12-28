//! Layers over a game in a window of ours: nothing goes into the game, and nothing of its process is opened.
//!
//! ```no_run
//! use overlay_window::{Game, Layer, Result, Window};
//! use std::time::Duration;
//!
//! fn show(pid: u32, panel: Layer, wanted: impl Fn() -> bool) -> Result<()> {
//!     let mut window = Window::over(Game::of(pid)?, None)?;
//!     window.show_layers(&[panel], true)?;
//!     while wanted() {
//!         window.wait_for_input(Duration::from_secs(1));
//!     }
//!     Ok(())
//! }
//! ```
//!
//! Keep the window on the thread that waits: its messages come there, and it follows the game there. It is not seen over a game
//! in exclusive fullscreen, and Wine has no DirectComposition to make it with.

mod canvas;
mod game;
mod marks;
pub mod place;
#[cfg(test)]
mod tests;
mod window;

pub use game::{Area, Game};
pub use gpu::GpuPriority;
pub use marks::{Atlas, Place};
pub use types::{Error, Fence, InputEvent, Layer, Rect, Shared, Sprite};
pub use window::{Waker, Window};
pub use windows::Win32::{Foundation::HWND, Graphics::Direct3D11::ID3D11Device};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
