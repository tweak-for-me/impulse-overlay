//! What draws into a frame, by the API of the game.

use std::{mem::ManuallyDrop, sync::Arc, thread::JoinHandle};

use ash::vk;
use protocol::{Api, Block, Shader};
use windows::{
    Win32::{
        Foundation::LUID,
        Graphics::{
            Direct3D11::ID3D11Device,
            Direct3D12::ID3D12Device,
            Dxgi::{Common::DXGI_FORMAT, DXGI_SWAP_CHAIN_DESC, IDXGIDevice, IDXGISwapChain},
        },
    },
    core::Interface,
};

use super::depth::{Click, Sample};
use super::{
    Target, d3d9, d3d11, d3d12, opengl,
    scene::{Scene, plain},
    vulkan,
};
use crate::error::{Error, Result};

/// What the host must know to draw for this game.
pub struct Home {
    pub api: Api,
    /// By the LUID.
    pub adapter: u64,
    /// The largest D3D12 texture that a Vulkan game takes, 0 for none.
    pub copies: (u32, u32),
}

pub enum Renderer {
    OpenGl(opengl::Renderer),
    D3D9(Box<d3d9::Renderer>),
    D3D11(Box<d3d11::Renderer>),
    D3D12(ManuallyDrop<Box<d3d12::Renderer>>),
    D3D12Coming(Coming<(ID3D12Device, DXGI_FORMAT), d3d12::Renderer>),
    Vulkan(ManuallyDrop<Box<vulkan::Renderer>>),
    VulkanComing(Coming<vulkan::Use, vulkan::Renderer>),
}

/// A driver may take a fifth of a second for a pipeline: the game goes on without us meanwhile.
pub struct Coming<U, R> {
    /// What it is made for.
    of: U,
    making: Option<JoinHandle<Result<R>>>,
}

impl<U: Clone + Send + 'static, R: Send + 'static> Coming<U, R> {
    fn new(of: U, make: impl FnOnce(U) -> Result<R> + Send + 'static) -> Self {
        let ours = of.clone();
        Self { of, making: Some(std::thread::spawn(move || make(ours))) }
    }

    fn ready(&mut self) -> Result<Option<Box<R>>> {
        let Some(making) = self.making.take_if(|making| making.is_finished()) else { return Ok(None) };
        let made = making.join().map_err(|_| Error::new("a panic while making the renderer"))?;
        made.map(Box::new).map(Some)
    }
}

impl Renderer {
    /// `shader`: of the bodies. One the driver refuses costs only them.
    pub fn new(target: &Target, shader: Option<&Arc<Shader>>) -> Result<Self> {
        let shader = shader.cloned();
        match target {
            Target::OpenGl(image) => opengl::Renderer::new(image).map(Self::OpenGl),
            Target::D3D9(image) => d3d9::Renderer::new(image).map(Box::new).map(Self::D3D9),
            // SAFETY: the swap chain is alive.
            Target::Dxgi(chain, desc, _) => unsafe {
                if let Ok(device) = chain.GetDevice::<ID3D12Device>() {
                    let of = (device, plain(desc.BufferDesc.Format));
                    return Ok(Self::D3D12Coming(Coming::new(of, move |(device, format)| {
                        d3d12::Renderer::new(device, format, shader.as_deref())
                    })));
                }
                d3d11::Renderer::new(chain.GetDevice::<ID3D11Device>()?, shader.as_deref()).map(Box::new).map(Self::D3D11)
            },
            Target::Vulkan(image) => {
                let driver = image.driver;
                Ok(Self::VulkanComing(Coming::new(image.used(), move |of| vulkan::Renderer::new(driver, of, shader.as_deref()))))
            }
        }
    }

    /// A game may drop its device for a new one, or have two; HDR turned on or off changes the format.
    pub fn serves(&self, target: &Target) -> bool {
        let on = |ours: &ID3D12Device, of: DXGI_FORMAT, chain: &IDXGISwapChain, desc: &DXGI_SWAP_CHAIN_DESC| {
            // SAFETY: the swap chain is alive.
            of == plain(desc.BufferDesc.Format) && unsafe { chain.GetDevice::<ID3D12Device>() }.is_ok_and(|device| device == *ours)
        };
        match (self, target) {
            (Self::D3D11(renderer), Target::Dxgi(chain, ..)) => {
                // SAFETY: the same.
                unsafe { chain.GetDevice::<ID3D11Device>() }.is_ok_and(|device| device == *renderer.device())
            }
            (Self::D3D12(renderer), Target::Dxgi(chain, desc, _)) => on(renderer.device(), renderer.format(), chain, desc),
            (Self::D3D12Coming(Coming { of: (device, format), .. }), Target::Dxgi(chain, desc, _)) => on(device, *format, chain, desc),
            (Self::OpenGl(renderer), Target::OpenGl(image)) => renderer.serves(image),
            (Self::D3D9(renderer), Target::D3D9(image)) => renderer.serves(image),
            (Self::Vulkan(renderer), Target::Vulkan(image)) => renderer.serves(image),
            (Self::VulkanComing(coming), Target::Vulkan(image)) => coming.of == image.used(),
            _ => false,
        }
    }

    /// A new API's Present cannot wait for an old Vulkan renderer to finish.
    pub fn busy(&self) -> bool {
        match self {
            Self::VulkanComing(coming) => coming.making.as_ref().is_some_and(|job| !job.is_finished()),
            Self::Vulkan(renderer) => renderer.busy(),
            _ => false,
        }
    }

    /// False until it is made.
    pub fn ready(&mut self) -> Result<bool> {
        let made = match self {
            Self::D3D12Coming(coming) => coming.ready()?.map(|made| Self::D3D12(ManuallyDrop::new(made))),
            Self::VulkanComing(coming) => coming.ready()?.map(|made| Self::Vulkan(ManuallyDrop::new(made))),
            _ => return Ok(true),
        };
        let ready = made.is_some();
        made.into_iter().for_each(|made| *self = made);
        Ok(ready)
    }

    /// Why no body is drawn, if so.
    pub fn bodiless(&self) -> Option<String> {
        let why = match self {
            Self::D3D11(renderer) => renderer.bodies.as_ref().err(),
            Self::D3D12(renderer) => renderer.bodies.as_ref().err(),
            Self::Vulkan(renderer) => renderer.bodies.as_ref().err(),
            _ => return Some("none with this API".into()),
        };
        why.map(Error::to_string)
    }

    /// Still made on a thread of its own.
    pub fn coming(&self) -> bool {
        matches!(self, Self::D3D12Coming(_) | Self::VulkanComing(_))
    }

    /// D3D12 gives the game no new device while anyone holds the lost one.
    pub fn lost(&self) -> bool {
        let device = match self {
            Self::D3D12(renderer) => renderer.device(),
            Self::D3D12Coming(coming) => &coming.of.0,
            _ => return false,
        };
        // SAFETY: a live object, though its GPU may be gone.
        unsafe { device.GetDeviceRemovedReason() }.is_err()
    }

    /// Before the game destroys it.
    pub fn leave_chain(&mut self, chain: vk::SwapchainKHR) {
        if let Self::Vulkan(renderer) = self {
            renderer.leave_chain(chain);
        }
    }

    /// Vulkan does not count who uses a device: we go before it does.
    pub fn uses(&self, device: vk::Device) -> bool {
        match self {
            Self::Vulkan(renderer) => renderer.used().0 == device,
            Self::VulkanComing(coming) => coming.of.0 == device,
            _ => false,
        }
    }

    pub fn publication(&self) -> Option<protocol::Publication> {
        match self {
            Self::D3D11(renderer) => renderer.publication(),
            Self::D3D12(renderer) => renderer.publication(),
            Self::Vulkan(renderer) => renderer.publication(),
            Self::D3D9(renderer) => renderer.publication,
            Self::OpenGl(renderer) => renderer.publication,
            _ => None,
        }
    }

    /// False when nothing was drawn.
    pub fn draw(&mut self, target: &Target, scene: &mut Scene, block: &Block) -> Result<bool> {
        // Hidden layers can still have GPU reads to retire.
        if !scene.batches.is_empty() {
            scene.output = target.output();
        }
        match (self, target) {
            (Self::D3D11(renderer), Target::Dxgi(chain, desc, _)) => renderer.draw(chain, scene, desc, block),
            (Self::D3D12(renderer), Target::Dxgi(chain, ..)) => renderer.draw(chain, scene, block),
            (Self::Vulkan(renderer), Target::Vulkan(image)) => renderer.draw(image, scene, block),
            (Self::OpenGl(renderer), Target::OpenGl(image)) => renderer.draw(image, scene, block),
            (Self::D3D9(renderer), Target::D3D9(image)) => renderer.draw(image, scene, block),
            _ => Ok(false),
        }
    }

    /// Has the game's depth of the next frame looked for. False when it is too early to ask.
    pub fn open_depth(&mut self, click: Click) -> Result<bool> {
        match self {
            Self::D3D11(renderer) => renderer.open_depth(click),
            Self::D3D12(renderer) => renderer.open_depth(click),
            Self::Vulkan(renderer) => renderer.open_depth(click),
            _ => Err(Error::new("no depth from this API")),
        }
    }

    /// In the Present that ends the frame. Why there is none, if so.
    pub fn close_depth(&mut self, target: &Target) -> Result<Option<String>> {
        match (self, target) {
            (Self::D3D11(renderer), _) => renderer.close_depth(),
            (Self::D3D12(renderer), Target::Dxgi(chain, ..)) => renderer.close_depth(chain),
            (Self::Vulkan(renderer), _) => renderer.close_depth(),
            _ => Err(Error::empty()),
        }
    }

    /// None until the GPU is done.
    pub fn read_depth(&mut self) -> Result<Option<Sample>> {
        match self {
            Self::D3D11(renderer) => renderer.read_depth(),
            Self::D3D12(renderer) => renderer.read_depth(),
            Self::Vulkan(renderer) => renderer.read_depth(),
            _ => Err(Error::empty()),
        }
    }

    pub fn home(&self, target: &Target) -> Result<Home> {
        // SAFETY: live objects.
        let (api, adapter) = unsafe {
            match (self, target) {
                (_, Target::Vulkan(image)) => (Api::Vulkan, image.driver.gpu.luid),
                (Self::OpenGl(renderer), _) => (Api::OpenGl, renderer.adapter()),
                (Self::D3D9(renderer), _) => (Api::D3D9, renderer.adapter),
                (Self::D3D11(renderer), _) => {
                    (Api::D3D11, number(renderer.device().cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()?.AdapterLuid))
                }
                (Self::D3D12(renderer), _) => (Api::D3D12, number(renderer.device().GetAdapterLuid())),
                (Self::D3D12Coming(coming), _) => (Api::D3D12, number(coming.of.0.GetAdapterLuid())),
                (Self::Vulkan(_) | Self::VulkanComing(_), _) => return Err(Error::new("another API's frame")),
            }
        };
        let copies = if let Target::Vulkan(image) = target { image.driver.gpu.d3d12.unwrap_or_default() } else { Default::default() };
        Ok(Home { api, adapter, copies: (copies.width, copies.height) })
    }
}

pub fn number(luid: LUID) -> u64 {
    (luid.HighPart as u32 as u64) << 32 | luid.LowPart as u64
}

impl Drop for Renderer {
    fn drop(&mut self) {
        match self {
            // The GPU may still read what D3D12 draws with: no thread of the game waits for it.
            Self::D3D12(renderer) => {
                // SAFETY: taken once, in the drop.
                let renderer = unsafe { ManuallyDrop::take(renderer) };
                if renderer.busy() {
                    let _ = std::thread::Builder::new().spawn(move || renderer.finish());
                }
            }
            // Vulkan does not count who uses a device, and the game may destroy it right after: nothing of ours stays behind,
            // but for what a hanging GPU still reads.
            Self::Vulkan(renderer) => {
                // SAFETY: the same.
                unsafe { ManuallyDrop::take(renderer) }.shutdown();
            }
            Self::VulkanComing(coming) => {
                let _ = coming.making.take().map(JoinHandle::join);
            }
            Self::D3D11(_) | Self::D3D12Coming(_) | Self::OpenGl(_) | Self::D3D9(_) => {}
        }
    }
}
