use types::{Fence, Layer, Rect, Shared};
use windows::{
    Win32::{
        Foundation::{GENERIC_ALL, HANDLE},
        Graphics::{
            Direct3D11::*,
            Dxgi::{
                Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
                IDXGIResource,
            },
        },
    },
    core::{Interface, Owned},
};

use crate::Result;

/// # Safety
/// `pixels` are of the whole `image`, BGRA8 with `width` of them in a row and no gaps, and `patch` lies in it.
pub unsafe fn write(context: &ID3D11DeviceContext, image: &ID3D11Texture2D, width: u32, pixels: &[u8], patch: Rect) {
    let area = D3D11_BOX { left: patch.0, top: patch.1, front: 0, right: patch.2, bottom: patch.3, back: 1 };
    let source = &pixels[patch.offset(width)..];
    // SAFETY: the caller's promise. D3D11 consumes the source before returning.
    unsafe { context.UpdateSubresource(image, 0, Some(&area), source.as_ptr().cast(), width * 4, 0) }
}

/// Pixels of the app as a layer: a shared texture, with a fence for its frames when another device copies them.
pub struct Sheet {
    image: ID3D11Texture2D,
    context: ID3D11DeviceContext4,
    /// And its handle, open while others draw by it.
    fence: Option<(ID3D11Fence, Owned<HANDLE>)>,
    shared: Shared,
    frame: u64,
}

impl Sheet {
    /// On the device that copies it.
    ///
    /// # Safety
    /// The device's context is used by this thread alone.
    pub unsafe fn new(device: &ID3D11Device, (width, height): (u32, u32)) -> Result<Self> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
            ..Default::default()
        };
        let mut image = None;
        // SAFETY: a local output.
        unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut image))?;
            let image = image.ok_or("no texture")?;
            let shared = Shared { handle: image.cast::<IDXGIResource>()?.GetSharedHandle()?.0 as usize, width, height };
            Ok(Self { image, context: device.GetImmediateContext()?.cast()?, fence: None, shared, frame: 0 })
        }
    }

    /// On another device. Beside a busy game its copy waits for the GPU once more, some 30 ms.
    ///
    /// # Safety
    /// As for `new`.
    pub unsafe fn apart(device: &ID3D11Device, size: (u32, u32)) -> Result<Self> {
        let mut fence = None::<ID3D11Fence>;
        // SAFETY: the caller's promise; a local output; the handle is new and ours.
        unsafe {
            let sheet = Self::new(device, size)?;
            device.cast::<ID3D11Device5>()?.CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut fence)?;
            let fence = fence.ok_or("no fence")?;
            let handle = Owned::new(fence.CreateSharedHandle(None, GENERIC_ALL.0, None)?);
            Ok(Self { fence: Some((fence, handle)), ..sheet })
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.shared.width, self.shared.height)
    }

    /// The next frame: premultiplied BGRA8 of the whole sheet, its rows without gaps, of which only `damage` changed.
    pub fn paint(&mut self, pixels: &[u8], damage: Rect) -> Result<()> {
        let (width, height) = self.size();
        if !damage.valid(self.size()) || pixels.len() != width as usize * height as usize * 4 {
            return Err("wrong number of pixels, or a change outside of them".into());
        }
        self.frame += 1;
        // SAFETY: the pixels cover the sheet and the change lies in it; the context is this thread's.
        unsafe {
            write(&self.context, &self.image, width, pixels, damage);
            if let Some((fence, _)) = &self.fence {
                self.context.Signal(fence, self.frame)?;
                self.context.Flush();
            }
        }
        Ok(())
    }

    pub fn layer(&self, at: [i32; 2]) -> Layer {
        let handle = self.fence.as_ref().map_or(0, |(_, handle)| handle.0 as usize);
        Layer { texture: self.shared, at, ready: Some(Fence { handle, value: self.frame }) }
    }
}
