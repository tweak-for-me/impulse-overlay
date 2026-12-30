//! Windows overlay host for a cooperating renderer. No DLL loading or UI framework.
//!
//! ```no_run
//! use overlay_host::{Host, Result};
//! use std::time::Duration;
//!
//! fn show_panel(pid: u32, bgra: &[u8]) -> Result<Host> {
//!     let mut host = Host::connect(pid)?;
//!     host.wait_until_ready(Duration::from_secs(5))?;
//!     host.place(24, 24);
//!     host.update((320, 100), None, bgra)?;
//!     Ok(host)
//! }
//! ```
//!
//! Keep the host on the render thread. For asynchronous frames use [`Host::render`] and schedule
//! [`Host::poll`] while [`Host::pending`] is true. Dropping the host disconnects the session.

mod copy;
mod damage;
mod direct;
mod images;
mod layers;
mod painter;
mod publisher;
#[cfg(test)]
mod rotation;
mod session;
mod storage;
#[cfg(test)]
mod tests;
mod tiles;
mod upload;

use direct::Direct;
use session::Session;
use storage::Mapping;
use upload::{Surface, Uploads};

pub use gpu::{GpuPriority, open_shared};
pub use protocol::{
    Aim, Api, InputEvent, MAX_MARKS, MAX_REGIONS, Mark, Pick, Publication, Region, Sample, Shader, Shape, Sprite, Stand, WorldCopy,
};
pub use session::{Counters, Game, Timings, Waker};
pub use tiles::{Tile, TileHistory};
pub use types::{Error, Fence, Layer, Rect, Shared};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// CPU upload preferences, for direct GPU rendering always uses the producer's D3D11 device, and what draws the bodies.
#[derive(Clone, Default)]
pub struct Options {
    /// Skip OpenGL and D3D9Ex texture sharing.
    pub force_pixels: bool,
    /// Use D3D11 instead of COPY for CPU uploads to D3D12 and Vulkan readers.
    pub force_d3d11: bool,
    /// Without it no body stands at a mark.
    pub shader: Option<Shader>,
}

/// One host per renderer, owned by the application's render thread.
pub struct Host {
    picture: Option<Surface>,
    atlas: Option<Surface>,
    layers: layers::Layers,
    direct: Direct,
    uploads: Uploads,
    // Keep the name reserved until all surfaces and failed COPY queues have been handed off.
    session: Session,
}

impl Host {
    /// The renderer must already be running or start independently. This never loads a DLL.
    pub fn connect(pid: u32) -> Result<Self> {
        Self::with_options(pid, "impulse_overlay.dll", &Options::default())
    }

    /// `renderer` is the renderer's file name, not a path.
    pub fn with_options(pid: u32, renderer: &str, options: &Options) -> Result<Self> {
        let host = Self {
            session: Session::new(pid, renderer, options.shader.as_ref())?,
            picture: None,
            atlas: None,
            layers: layers::Layers::default(),
            direct: Direct::default(),
            uploads: Uploads::new(options),
        };
        host.session.start()?;
        Ok(host)
    }

    /// Revoke pending writes before releasing the picture. The marker atlas is independent.
    pub fn hide(&mut self) {
        self.session.block().picture.hide();
        self.direct = Direct::default();
        self.picture = None;
    }

    /// The last picture is out, and the renderer can draw it.
    fn stands(&self) -> bool {
        self.direct.valid(&self.session) || self.picture.as_ref().is_some_and(|picture| picture.valid(&self.session))
    }

    /// The last published pixels, independent of visibility. Zero revision before the first publish and after hide.
    pub fn publication(&self) -> Publication {
        self.picture.as_ref().map_or_else(|| self.direct.publication(), Surface::publication)
    }
}
