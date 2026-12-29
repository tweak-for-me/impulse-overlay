//! What the host (Impulse) and the DLL in a game share: a block of named memory and the names of the rest.

mod aim;
mod input;
mod layer;
mod layout;
mod note;
mod pick;
pub mod pixels;
mod timing;
mod world;

use std::sync::atomic::{AtomicU32, AtomicU64};

pub use aim::{Aim, Aiming};
pub use input::Input;
pub use layer::{Layer, LayerState, Picture};
pub use layout::{Layout, LayoutCopy, MAX_REGIONS, Region};
pub use note::Note;
pub use pick::{Pick, Picks, Request};
pub use timing::{Publication, Sample, Timings};
pub use types::{InputEvent, Sprite};
pub use world::{MAX_MARKS, Mark, World, WorldCopy};

/// The release line, `major.minor`: a host and a DLL of one line understand each other, whatever their patches.
pub const VERSION: u32 = number(env!("CARGO_PKG_VERSION_MAJOR")) * 1000 + number(env!("CARGO_PKG_VERSION_MINOR"));

const fn number(text: &str) -> u32 {
    match u32::from_str_radix(text, 10) {
        Ok(number) => number,
        Err(_) => panic!("a crate's version is numbers"),
    }
}

/// Textures of a surface, painted in turn. With three, a game that queues frames got a new picture only in every other one.
pub const SLOTS: u64 = 6;

pub fn block_name(pid: u32) -> String {
    format!("Local\\impulse-overlay-{pid}-block")
}

/// The event that wakes a DLL already in the game: a new host, or a change of `Input`. By its file name: builds of several versions may sit there side by side.
pub fn attach_name(pid: u32, dll: &str) -> String {
    format!("Local\\impulse-overlay-{pid}-attach-{}", dll.to_lowercase())
}

/// The event that tells the host of events in `Input`, of another renderer or frame size, and of a failure.
pub fn input_name(pid: u32) -> String {
    format!("Local\\impulse-overlay-{pid}-input")
}

pub fn texture_name(session: u64, surface: u32, slot: u64) -> String {
    format!("Local\\impulse-overlay-s{session}-{surface}-{slot}")
}

/// The same in every version, even when a host maps fewer bytes.
#[repr(C)]
pub struct Header {
    /// By the host, last at the start, and 0 when it leaves before its process ends.
    pub version: AtomicU32,
    pub host_pid: AtomicU32,
    /// By the DLL, as the note.
    pub status: AtomicU32,
    pub note: Note,
}

impl Header {
    /// `status`: one of those that end it.
    pub fn end(&self, status: Status, why: &str) {
        self.note.write(why);
        self.status.store(status as u32, std::sync::atomic::Ordering::Release);
    }
}

/// Zeroed memory is a valid block. The same layout in x86 and x64.
#[repr(C)]
pub struct Block {
    pub header: Header,

    // Written by the DLL.
    pub api: AtomicU32,
    /// The LUID of the game's adapter: textures are shared within one adapter only. Another one means new surfaces.
    pub adapter: AtomicU64,
    pub width: AtomicU32,
    pub height: AtomicU32,
    /// `DXGI_FORMAT` of the back buffer, `VkFormat` in Vulkan.
    pub format: AtomicU32,
    /// Marks in the last frame.
    pub shown: AtomicU32,
    /// Host offer at startup, then DLL capabilities before Hooked.
    pub features: AtomicU32,
    pub presents: AtomicU64,
    pub drawn: AtomicU64,
    /// CPU time of every draw together.
    pub cost_ns: AtomicU64,
    /// The longest hold of a Present since the host cleared it.
    pub worst_ns: AtomicU64,
    /// A replacement renderer cannot retire the previous renderer's GPU reads.
    pub generation: AtomicU64,

    // Written by the host.
    /// A new host may start before the previous GPU resources have retired.
    pub session: AtomicU64,
    /// The UI image. Its placements can change without new pixels.
    pub picture: Layer,
    /// The marks' sprites, independent of the UI.
    pub atlas: Layer,
    pub layout: Layout,
    pub world: World,

    // Written by both.
    pub input: Input,
    pub timings: Timings,
    vulkan_copy_limit: AtomicU64,
}

/// An optional tail. A 0.1.0 host maps only `Block`; a 0.1.0 DLL ignores the offer.
#[repr(C)]
pub struct Extended {
    pub block: Block,
    pub picks: Picks,
    pub aiming: Aiming,
}

const _: () = assert!(std::mem::offset_of!(Extended, picks) == 72_152 && size_of::<Extended>() == 72_656);

impl Block {
    /// Bit 31 offered a shorter experimental mailbox without the miss note.
    pub const OFFERS_PICKS: u32 = 1 << 30;
    pub const WORLD: u32 = 1;
    pub const DEPTH: u32 = 2;

    pub fn set_vulkan_copy_limit(&self, width: u32, height: u32) {
        self.vulkan_copy_limit.store((u64::from(width) << 32) | u64::from(height), std::sync::atomic::Ordering::Relaxed);
    }

    pub fn can_copy(&self, api: Api, picture: Picture) -> bool {
        if api != Api::Vulkan {
            return api.supports_copy();
        }
        let limit = self.vulkan_copy_limit.load(std::sync::atomic::Ordering::Relaxed);
        picture.width <= (limit >> 32) as u32 && picture.height <= limit as u32
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Hooked = 1,
    /// A frame of the game was seen: `api`, `adapter` and the size are set.
    Ready = 2,
    /// Nothing is drawn any more, `note` says why. The game goes on.
    Failed = 3,
    /// The DLL is of another `VERSION` than the host, `note` says which.
    Version = 4,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Api {
    D3D11 = 1,
    D3D12 = 2,
    Vulkan = 3,
    OpenGl = 4,
    D3D9 = 5,
}

impl Api {
    pub fn from_id(id: u32) -> Option<Self> {
        [Self::D3D11, Self::D3D12, Self::Vulkan, Self::OpenGl, Self::D3D9].into_iter().find(|&api| api as u32 == id)
    }

    pub fn supports_copy(self) -> bool {
        matches!(self, Self::D3D12 | Self::Vulkan)
    }

    pub fn supports_pixels(self) -> bool {
        matches!(self, Self::OpenGl | Self::D3D9)
    }
}

const _: () = assert!(size_of::<Header>() == 268 && std::mem::offset_of!(Block, api) == 268);
const _: () = assert!(
    size_of::<Block>() == 376 + size_of::<Layout>() + size_of::<World>() + size_of::<Input>() + size_of::<Timings>()
        && align_of::<Block>() == 8
);
// A 64-bit app shares it with the DLL for 32-bit games.
const _: () = assert!(size_of::<Block>() == 72_152);
