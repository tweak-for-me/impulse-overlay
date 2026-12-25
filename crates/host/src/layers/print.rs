//! The picture in the processor's memory, for a renderer that takes only pixels.

use std::slice;

use gpu::{Completion, Source};
use types::{Layer, Rect};
use windows::Win32::Graphics::{
    Direct3D11::*,
    Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
};

use crate::Result;

pub struct Print {
    size: (u32, u32),
    pixels: Vec<u8>,
    /// What lies in it.
    parts: Vec<(Layer, Rect)>,
    staging: ID3D11Texture2D,
    done: Completion,
}

impl Print {
    pub fn new(device: &ID3D11Device, size: (u32, u32)) -> Result<Self> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut staging = None;
        // SAFETY: a local output; the device's context stays on this thread.
        let done = unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut staging))?;
            Completion::new(device)?
        };
        let pixels = vec![0; size.0 as usize * size.1 as usize * 4];
        Ok(Self { size, pixels, parts: Vec::new(), staging: staging.ok_or("no staging texture")?, done })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Takes the frames it has not yet from `sources`, one for each part, and says where they went. Waits for the GPU, one second
    /// at most.
    pub fn read(&mut self, parts: &[(Layer, Rect)], sources: &[Source]) -> Result<Option<Rect>> {
        let has = |(layer, place): &(Layer, Rect)| self.parts.iter().any(|(drawn, at)| at == place && layer.is_frame_of(drawn));
        let new: Vec<_> = parts.iter().zip(sources).filter(|(part, _)| !has(part)).collect();
        // Until it is whole again.
        self.parts.clear();
        if !new.is_empty() {
            self.done.finish(|context| {
                for ((layer, place), source) in &new {
                    // SAFETY: the context is of the sources' device, on this thread; the places lie inside the picture.
                    unsafe { source.copy(layer, context, &self.staging, [place.0, place.1])? };
                }
                Ok(())
            })?;
            self.fetch(new.iter().map(|((_, place), _)| *place))?;
        }
        self.parts.extend_from_slice(parts);
        Ok(new.iter().map(|((_, place), _)| *place).reduce(Rect::union))
    }

    fn fetch(&mut self, places: impl Iterator<Item = Rect>) -> Result<()> {
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: the copy is complete; every place lies inside both images; the context stays on this thread.
        unsafe {
            let context = self.staging.GetDevice()?.GetImmediateContext()?;
            context.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            for Rect(left, top, right, bottom) in places {
                let row = (right - left) as usize * 4;
                for y in top..bottom {
                    let from = map.pData.cast::<u8>().add(y as usize * map.RowPitch as usize + left as usize * 4);
                    let to = Rect(left, y, right, bottom).offset(self.size.0);
                    self.pixels[to..to + row].copy_from_slice(slice::from_raw_parts(from, row));
                }
            }
            context.Unmap(&self.staging, 0);
        }
        Ok(())
    }
}
