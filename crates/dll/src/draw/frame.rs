//! A frame of the game, as whoever catches it hands it over.

use ash::vk::{self, Handle};
use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::Dxgi::{Common::DXGI_COLOR_SPACE_TYPE, DXGI_SWAP_CHAIN_DESC, IDXGISwapChain},
    },
    core::Interface,
};

use super::{d3d9, hdr::Output, opengl, vulkan};

/// What is drawn into.
pub enum Target<'a> {
    Dxgi(&'a IDXGISwapChain, DXGI_SWAP_CHAIN_DESC, DXGI_COLOR_SPACE_TYPE),
    Vulkan(&'a vulkan::Image<'a>),
    OpenGl(&'a opengl::Image),
    D3D9(&'a d3d9::Image<'a>),
}

/// What is the same in every API.
#[derive(Clone, Copy)]
pub struct Frame {
    pub source: Source,
    pub window: HWND,
    pub width: u32,
    pub height: u32,
    /// As the API counts them.
    pub format: u32,
    /// Not one a driver may have made for it.
    pub own: bool,
}

/// One for each swap chain.
#[derive(Clone, Copy, PartialEq)]
pub enum Source {
    Dxgi(usize),
    Vulkan(usize),
    OpenGl(usize),
    D3D9(usize),
}

impl Source {
    pub fn vulkan(chain: vk::SwapchainKHR) -> Self {
        Self::Vulkan(chain.as_raw() as usize)
    }
}

impl Target<'_> {
    pub fn output(&self) -> Output {
        match self {
            Self::Dxgi(.., space) => Output::dxgi(*space),
            Self::Vulkan(image) => Output::vulkan(image.chain.format, image.chain.space),
            Self::OpenGl(_) | Self::D3D9(_) => Output::default(),
        }
    }

    pub fn frame(&self) -> Frame {
        match self {
            Self::OpenGl(image) => image.frame,
            Self::D3D9(image) => image.frame,
            Self::Dxgi(chain, desc, _) => Frame {
                source: Source::Dxgi(chain.as_raw() as usize),
                window: desc.OutputWindow,
                width: desc.BufferDesc.Width,
                height: desc.BufferDesc.Height,
                format: desc.BufferDesc.Format.0 as u32,
                own: false,
            },
            Self::Vulkan(image) => Frame {
                source: Source::vulkan(image.chain.chain),
                window: image.chain.window,
                width: image.chain.extent.width,
                height: image.chain.extent.height,
                format: image.chain.format.as_raw() as u32,
                own: true,
            },
        }
    }
}
