//! Direct3D 9. No object of ours may outlive a Reset or the game's hold on its device, so whoever catches these keeps the cache.

mod state;
mod textures;

use std::{
    cell::RefCell,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

use windows::{
    Win32::{Foundation::LUID, Graphics::Direct3D9::*},
    core::Interface,
};

use super::{
    Frame,
    pixels::Pixels,
    renderer::number,
    scene::{LAYERS, Scene, UI},
};
use crate::error::{Error, Result};
use state::Saved;

/// All we have on one device.
pub struct Cache {
    /// Another device has another cache.
    id: u64,
    layers: [Option<textures::Layer>; LAYERS],
    /// Only while something shows: it holds the texture the game had bound.
    state: Option<IDirect3DStateBlock9>,
}

impl Cache {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self { id: NEXT.fetch_add(1, Relaxed), layers: Default::default(), state: None }
    }

    /// References on the device: each object has one.
    pub fn held(&self) -> u32 {
        self.layers.iter().flatten().map(textures::Layer::objects).sum::<u32>() + u32::from(self.state.is_some())
    }
}

pub struct Image<'a> {
    pub frame: Frame,
    pub buffer: IDirect3DSurface9,
    pub device: IDirect3DDevice9,
    pub cache: &'a RefCell<Cache>,
}

pub struct Renderer {
    cache: u64,
    caps: D3DCAPS9,
    pub adapter: u64,
    pixels: Pixels,
    vertices: Vec<textures::Vertex>,
    pub publication: Option<protocol::Publication>,
}

impl Renderer {
    pub fn new(image: &Image) -> Result<Self> {
        let mut cache = image.cache.borrow_mut();
        cache.layers = Default::default();
        let mut caps = D3DCAPS9::default();
        // SAFETY: live device on the presenting thread.
        unsafe { image.device.GetDeviceCaps(&mut caps)? };
        let adapter = adapter(&image.device).unwrap_or_default();
        Ok(Self { cache: cache.id, caps, adapter, pixels: Pixels::default(), vertices: Vec::new(), publication: None })
    }

    pub fn serves(&self, image: &Image) -> bool {
        self.cache == image.cache.borrow().id
    }

    pub fn draw(&mut self, image: &Image, scene: &mut Scene, block: &protocol::Block) -> Result<bool> {
        match self.paint(image, scene, block) {
            Err(error) if lost(&error) => Ok(false),
            result => result,
        }
    }

    fn paint(&mut self, image: &Image, scene: &mut Scene, block: &protocol::Block) -> Result<bool> {
        let device = &image.device;
        let Cache { layers, state, .. } = &mut *image.cache.borrow_mut();
        let hidden = scene.hidden(block);
        for (index, layer) in layers.iter_mut().enumerate() {
            if hidden[index] {
                *layer = None;
            } else if let Some(layer) = layer {
                layer.poll(&self.pixels, index);
            }
        }
        self.publication = None;
        let mut ready = [false; LAYERS];
        // StretchRect has to run outside BeginScene/EndScene.
        for batch in &scene.batches {
            let Some(published) = self.pixels.published(batch, scene.generation, block) else { continue };
            let Some(quads) = scene.quads.get(batch.first..batch.first + batch.count) else { continue };
            let layer = &mut layers[batch.layer];
            ready[batch.layer] = textures::prepare(device, &self.caps, layer, &published, quads)?;
        }
        if !ready.contains(&true) {
            *state = None;
            return Ok(false);
        }
        let Some(_scene) = Saved::begin(device, &self.caps, state) else { return Ok(false) };
        let frame = &image.frame;
        let size = [frame.width as f32, frame.height as f32];
        // SAFETY: live objects of one device; the vertices live through each draw.
        unsafe {
            device.SetRenderTarget(0, &image.buffer)?;
            device.SetDepthStencilSurface(None::<&IDirect3DSurface9>)?;
            state::set(device)?;
            device.SetViewport(&D3DVIEWPORT9 { X: 0, Y: 0, Width: frame.width, Height: frame.height, MinZ: 0., MaxZ: 1. })?;
            for batch in &scene.batches {
                if !ready[batch.layer] {
                    continue;
                }
                let Some(layer) = &layers[batch.layer] else { continue };
                let quads = &scene.quads[batch.first..batch.first + batch.count];
                textures::vertices(&mut self.vertices, quads, size, [batch.size.0 as f32, batch.size.1 as f32], &layer.picture);
                device.SetTexture(0, &layer.picture.texture)?;
                let triangles = (self.vertices.len() / 3) as u32;
                device.DrawPrimitiveUP(
                    D3DPT_TRIANGLELIST,
                    triangles,
                    self.vertices.as_ptr().cast(),
                    size_of::<textures::Vertex>() as u32,
                )?;
                if batch.layer == UI {
                    self.publication = Some(protocol::Publication { surface: batch.surface, revision: layer.revision });
                }
            }
        }
        Ok(true)
    }
}

fn adapter(device: &IDirect3DDevice9) -> Result<u64> {
    let mut params = D3DDEVICE_CREATION_PARAMETERS::default();
    let mut luid = LUID::default();
    // SAFETY: the adapter ordinal belongs to the device's own factory.
    unsafe {
        device.cast::<IDirect3DDevice9Ex>()?;
        device.GetCreationParameters(&mut params)?;
        device.GetDirect3D()?.cast::<IDirect3D9Ex>()?.GetAdapterLUID(params.AdapterOrdinal, &mut luid)?;
    }
    Ok(number(luid))
}

fn lost(error: &Error) -> bool {
    error.code().is_some_and(|code| matches!(code.0 as u32, 0x8876_0868 | 0x8876_0869 | 0x8876_0870 | 0x8876_0874))
}
