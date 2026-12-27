//! Vulkan: our list goes on the queue the game presents from, between its last work and the Present.

#[cfg(feature = "depth")]
pub mod depth;
mod pictures;
mod pipeline;
mod renderer;
mod retirement;

use std::cell::Cell;

use ash::vk;
use windows::Win32::Foundation::HWND;

use crate::{error::Result, process::driver::Driver};
pub use renderer::Renderer;

/// One of the game's swap chains.
#[derive(Clone, Copy)]
pub struct Chain {
    pub chain: vk::SwapchainKHR,
    pub device: vk::Device,
    pub format: vk::Format,
    pub space: vk::ColorSpaceKHR,
    pub extent: vk::Extent2D,
    pub window: HWND,
}

// SAFETY: a window's handle serves any thread.
unsafe impl Send for Chain {}

/// One image of a swap chain, on its way to the screen.
pub struct Image<'a> {
    pub driver: &'static Driver,
    pub chain: Chain,
    pub index: u32,
    pub queue: vk::Queue,
    /// What the Present waits for, and our list instead of it.
    pub waits: &'a [vk::Semaphore],
    /// Asked for once there is a list to send: what it sets and the Present waits for.
    pub signal: &'a dyn Fn() -> Result<vk::Semaphore>,
    /// The list is on its way: `waits` are taken and this one comes.
    pub sent: Cell<Option<vk::Semaphore>>,
}

/// What a renderer is made for.
pub type Use = (vk::Device, vk::Queue, vk::Format);

impl Image<'_> {
    pub fn used(&self) -> Use {
        (self.chain.device, self.queue, self.chain.format)
    }
}
