//! Textures drawn elsewhere on the same GPU.

use types::{Layer, Shared};
use windows::{
    Win32::{
        Foundation::HANDLE,
        Graphics::{Direct3D11::*, Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM},
    },
    core::Interface,
};

use crate::Result;

/// A layer's texture and its fence, opened together: a new device of their owner's brings both anew.
#[derive(Clone)]
pub struct Source {
    texture: Shared,
    fence: Option<usize>,
    image: ID3D11Texture2D,
    ready: Option<ID3D11Fence>,
}

impl Source {
    pub fn open(device: &ID3D11Device, layer: &Layer) -> Result<Self> {
        let image = open_shared(device, layer.texture)?;
        let fence = layer.ready.map(|fence| fence.handle);
        let mut ready = None;
        if let Some(handle) = fence.filter(|&handle| handle != 0) {
            // SAFETY: a wrong handle fails the call; a local output.
            unsafe { device.cast::<ID3D11Device5>()?.OpenSharedFence(HANDLE(handle as _), &mut ready)? };
        }
        Ok(Self { texture: layer.texture, fence, image, ready })
    }

    pub fn texture(&self) -> Shared {
        self.texture
    }

    pub fn is_of(&self, layer: &Layer) -> bool {
        (self.texture, self.fence) == (layer.texture, layer.ready.map(|fence| fence.handle))
    }

    /// Records a copy of the whole texture to `at` in `target`, once the frame that `layer` tells of is complete.
    ///
    /// # Safety
    /// `context` and `target` are of the device this was opened on, and the thread is the context's.
    pub unsafe fn copy(&self, layer: &Layer, context: &ID3D11DeviceContext, target: &ID3D11Texture2D, at: [u32; 2]) -> Result<()> {
        // SAFETY: the caller's promise; a copy past the target's edge does nothing.
        unsafe {
            if let (Some(fence), Some(ready)) = (&self.ready, layer.ready) {
                context.cast::<ID3D11DeviceContext4>()?.Wait(fence, ready.value)?;
            }
            context.CopySubresourceRegion(target, 0, at[0], at[1], 0, &self.image, 0, None);
        }
        Ok(())
    }
}

/// Opens `texture` on a device of the same GPU. Its owner keeps the handle. One with a keyed mutex is refused.
pub fn open_shared(device: &ID3D11Device, texture: Shared) -> Result<ID3D11Texture2D> {
    let mut source: Option<ID3D11Texture2D> = None;
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: a wrong handle fails the call; local outputs.
    let source = unsafe {
        device
            .OpenSharedResource(HANDLE(texture.handle as _), &mut source)
            .map_err(|error| format!("a texture that is gone or of another GPU: {error}"))?;
        let source = source.ok_or("no shared texture")?;
        source.GetDesc(&mut desc);
        source
    };
    if (desc.Width, desc.Height) != (texture.width, texture.height)
        || desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
        || (desc.MipLevels, desc.ArraySize, desc.SampleDesc.Count) != (1, 1, 1)
        || desc.MiscFlags & D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0 as u32 != 0
    {
        return Err("unexpected kind or size of a shared texture".into());
    }
    Ok(source)
}
