//! GPUI repaints one KMT texture. Only the test probe reads pixels back.

use std::time::{Duration, Instant};

use overlay_host::Shared;
use windows::{
    Win32::Graphics::{
        Direct3D11::*,
        Dxgi::{
            Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
            DXGI_ERROR_WAS_STILL_DRAWING, IDXGIDevice,
        },
    },
    core::Interface,
};

use crate::Result;

pub struct Mirror {
    device: ID3D11Device,
    handle: usize,
    size: (u32, u32),
    pub source: ID3D11Texture2D,
}

impl Mirror {
    pub fn new(device: &ID3D11Device, handle: usize, size: (u32, u32), pci: u32) -> Result<Self> {
        // SAFETY: a plain query.
        if handle == 0 || unsafe { device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()? }.DeviceId != pci {
            return Err("missing mirror or wrong device".into());
        }
        let source = overlay_host::open_shared(device, Shared { handle, width: size.0, height: size.1 })?;
        Ok(Self { device: device.clone(), handle, size, source })
    }

    pub fn matches(&self, device: &ID3D11Device, handle: usize, size: (u32, u32)) -> bool {
        device == &self.device && handle == self.handle && size == self.size
    }

    pub fn source_centre(&self) -> Result<[u8; 3]> {
        let (x, y) = (self.size.0 / 2, self.size.1 / 2);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 1,
            Height: 1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let area = D3D11_BOX { left: x, top: y, front: 0, right: x + 1, bottom: y + 1, back: 1 };
        let mut pixel = None;
        // SAFETY: same-device copy of one pixel, mapped only after the driver says it is ready.
        unsafe {
            let context = self.device.GetImmediateContext()?;
            self.device.CreateTexture2D(&desc, None, Some(&mut pixel))?;
            let pixel = pixel.ok_or("no mirror probe")?;
            context.CopySubresourceRegion(&pixel, 0, 0, 0, 0, &self.source, 0, Some(&area));
            context.Flush();
            let mut data = D3D11_MAPPED_SUBRESOURCE::default();
            let started = Instant::now();
            while let Err(error) = context.Map(&pixel, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut data)) {
                if error.code() != DXGI_ERROR_WAS_STILL_DRAWING || started.elapsed() >= Duration::from_secs(1) {
                    return Err(error.into());
                }
                std::thread::yield_now();
            }
            let colour = data.pData.cast::<[u8; 3]>().read();
            context.Unmap(&pixel, 0);
            Ok(colour)
        }
    }
}
