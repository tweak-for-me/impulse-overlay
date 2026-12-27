pub(super) mod pick;

use windows::{
    Win32::{
        Foundation::{HMODULE, HWND, RECT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::{
                D3D11_CREATE_DEVICE_FLAG, D3D11_SDK_VERSION, D3D11_VIEWPORT, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
                ID3D11DeviceContext1, ID3D11RenderTargetView, ID3D11Texture2D,
            },
            Dxgi::{Common::DXGI_FORMAT_UNKNOWN, CreateDXGIFactory1, DXGI_PRESENT, DXGI_SWAP_CHAIN_FLAG, IDXGIFactory2, IDXGISwapChain1},
        },
    },
    core::Interface,
};

use super::{CLEAR, TARGET, chain_desc, old_chain_desc};
use crate::Result;

/// Nothing the overlay would set by chance.
const VIEWPORT: D3D11_VIEWPORT = D3D11_VIEWPORT { TopLeftX: 7.0, TopLeftY: 8.0, Width: 77.0, Height: 88.0, MinDepth: 0.25, MaxDepth: 0.75 };

pub struct Game {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    chain: IDXGISwapChain1,
    /// `CLEAR` as its buffer takes it.
    clear: [f32; 4],
}

impl Game {
    pub fn new(window: HWND, old: bool) -> Result<Self> {
        let (desc, clear) = if old { (old_chain_desc(), CLEAR.map(linear)) } else { (chain_desc(), CLEAR) };
        let (mut device, mut context) = (None, None);
        // SAFETY: every out pointer is ours.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device: ID3D11Device = device.ok_or("no device")?;
            let context: ID3D11DeviceContext = context.ok_or("no context")?;
            let chain = CreateDXGIFactory1::<IDXGIFactory2>()?.CreateSwapChainForHwnd(&device, window, &desc, None, None)?;
            context.RSSetViewports(Some(&[VIEWPORT]));
            Ok(Self { device, context, chain, clear })
        }
    }

    fn check_state(&self) -> Result<()> {
        let mut viewports = [D3D11_VIEWPORT::default(); 2];
        let mut count = 2;
        let mut shader = None;
        // SAFETY: the count is the array's.
        unsafe {
            self.context.RSGetViewports(&mut count, Some(viewports.as_mut_ptr()));
            self.context.VSGetShader(&mut shader, None, None);
        }
        if count != 1 || viewports[0] != VIEWPORT || shader.is_some() {
            return Err(format!("the overlay changed the state: {count} viewports, {:?}, {shader:?}", viewports[0]).into());
        }
        Ok(())
    }
}

fn linear(value: f32) -> f32 {
    if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
}

impl super::Game for Game {
    fn frame(&mut self, target: RECT) -> Result<()> {
        // SAFETY: live objects of one device.
        unsafe {
            let buffer: ID3D11Texture2D = self.chain.GetBuffer(0)?;
            let mut view: Option<ID3D11RenderTargetView> = None;
            self.device.CreateRenderTargetView(&buffer, None, Some(&mut view))?;
            let view = view.ok_or("no view")?;
            self.context.ClearRenderTargetView(&view, &self.clear);
            self.context.cast::<ID3D11DeviceContext1>()?.ClearView(&view, &TARGET, Some(&[target]));
            self.chain.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        self.check_state()
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        // SAFETY: no view of ours is left.
        unsafe { self.chain.ResizeBuffers(0, width, height, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))? };
        Ok(())
    }
}
