//! An overlay on someone's game for any app: layers, input, events. A thread of its own does the rest.
//!
//! ```no_run
//! # #[cfg(feature = "inject")]
//! fn show(pid: u32) -> std::io::Result<(overlay_sdk::Overlay, overlay_sdk::Layer)> {
//!     use overlay_sdk::{Dll, Event, Overlay, Pixels};
//!
//!     let overlay = Overlay::inside(pid, Dll::at("impulse_overlay.dll"), |event| match event {
//!         Event::Frame { size, .. } => println!("the game draws {size:?}"),
//!         Event::Closed(why) => println!("it ended: {why:?}"),
//!         _ => {}
//!     })?;
//!     let card = overlay.layer(0);
//!     card.show([24, 24], Pixels { size: (320, 100), bgra: vec![255; 320 * 100 * 4], damage: None });
//!     Ok((overlay, card))
//! }
//! ```
//!
//! `Overlay::over(pid, on_event)` shows the same in a window over the game, with nothing in it. Neither way ever turns into the
//! other: `Event::Closed` says why one ended, and the app opens the other with the same code.
//!
//! `Overlay::world` finds the game's camera and marks points of its world.
//!
//! Offline games without an anti-cheat only.

mod desk;
mod event;
#[cfg(feature = "inside")]
mod inside;
#[cfg(feature = "over")]
mod over;
mod overlay;
mod picture;
mod route;
mod serve;
mod sheets;
mod world;

pub use event::{Cursor, Event};
#[cfg(feature = "inside")]
pub use inside::Dll;
pub use overlay::{Layer, Overlay};
pub use overlay_scan::Path;
pub use picture::{Picture, Pixels, Texture};
pub use types::{Error, Fence, InputEvent, Rect, Shader, Shape, Shared, Sprite, Stand};
pub use world::{Aim, Distance, Mark, Pick, Sight, Start, View, World};

#[cfg(not(any(feature = "inside", feature = "over")))]
compile_error!("overlay-sdk needs one of its features `inside` and `over` to show anything");

/// The release this is of. Any DLL with the same first two numbers works with it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
