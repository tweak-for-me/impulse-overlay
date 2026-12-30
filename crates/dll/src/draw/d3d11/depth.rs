//! The scene's depth of a D3D11 game: the texture with the most binds. A game may clear it for its interface before the Present, so
//! it is read before each clear.

mod hooks;
#[cfg(test)]
mod tests;

use std::cmp::Reverse;

use windows::{
    Win32::Graphics::{
        Direct3D::{D3D_SRV_DIMENSION_TEXTURE2D, D3D_SRV_DIMENSION_TEXTURE2DMS},
        Direct3D11::*,
        Dxgi::{Common::*, DXGI_ERROR_WAS_STILL_DRAWING},
    },
    core::Interface,
};

use super::{Locked, Renderer};
use crate::{
    draw::depth::{Click, Net, POINTS, SIDE, Sample, Slot, Spot},
    error::{Error, Result},
};

/// Of a texture with one sample to a pixel, and with more.
const PICK: [&[u8]; 2] =
    [include_bytes!(concat!(env!("OUT_DIR"), "/pick.dxbc")), include_bytes!(concat!(env!("OUT_DIR"), "/pick_sample.dxbc"))];
const MOST: usize = 256;
/// The net, the click's own texel, its points.
const ROWS: usize = SIDE + 1 + POINTS / SIDE;
/// As the shader has it: its texel, the net's corner and step, a gap, its points.
type Cursor = [[u32; 2]; 4 + POINTS];

static PICKER: Slot<Picker> = Slot::new();

pub struct Picker {
    device: ID3D11Device,
    context: ID3D11DeviceContext1,
    lock: Option<ID3D11Multithread>,
    /// The renderer's: a draw of its sets none of what we do.
    state: ID3DDeviceContextState,
    shaders: [ID3D11ComputeShader; 2],
    cursor: ID3D11Buffer,
    output: ID3D11Texture2D,
    write: ID3D11UnorderedAccessView,
    read: ID3D11Texture2D,
    copy: Option<(D3D11_TEXTURE2D_DESC, ID3D11Texture2D, ID3D11ShaderResourceView)>,
    click: Click,
    seen: Vec<Seen>,
    best: Best,
    /// Its frame is the one under way: later ones would write over it, and hold the game's textures for nobody.
    open: bool,
}

/// What the sample is of.
#[derive(Clone, Copy, Default)]
struct Best {
    binds: u32,
    texture: [u32; 2],
    spot: Spot,
}

struct Seen {
    texture: ID3D11Texture2D,
    view: ID3D11DepthStencilView,
    /// Since the last clear.
    binds: u32,
}

// SAFETY: D3D11 objects are free-threaded, and the context is used by the thread that draws alone, under its lock.
unsafe impl Send for Picker {}

impl Renderer {
    /// False while the hooks are on their way.
    pub fn open_depth(&mut self, click: Click) -> Result<bool> {
        if !hooks::ready(&self.device, &self.context)? {
            return Ok(false);
        }
        // The game may present with its device's lock held, which a hook that has the slot waits for.
        let Some(mut slot) = PICKER.try_get() else { return Ok(false) };
        let mut picker = match slot.take() {
            Some(picker) if picker.device == self.device => picker,
            _ => Picker::new(self)?,
        };
        let click = click.after(std::mem::take(&mut picker.click));
        *slot = Some(Picker { click, best: Best::default(), seen: Vec::new(), open: true, ..picker });
        Ok(true)
    }

    /// Why there is no sample, if so.
    pub fn close_depth(&mut self) -> Result<Option<String>> {
        let mut slot = PICKER.try_get().ok_or_else(Error::empty)?;
        let picker = slot.as_mut().ok_or_else(Error::empty)?;
        picker.open = false;
        // What the game never cleared is still whole. The most bound first: the others are not worth a copy then.
        let mut seen = std::mem::take(&mut picker.seen);
        seen.sort_by_key(|one| Reverse(one.binds));
        for one in seen {
            picker.offer(&one.texture, &one.view, one.binds);
        }
        let Best { binds, texture, spot } = picker.best;
        Ok(match picker.click.settled(texture).filter(|_| binds > 0) {
            None => Some(picker.click.why()),
            Some(now) => (now != spot).then(|| picker.click.changed(now)),
        })
    }

    pub fn read_depth(&mut self) -> Result<Option<Sample>> {
        let Some(mut slot) = PICKER.try_get() else { return Ok(None) };
        slot.as_mut().ok_or_else(Error::empty)?.read()
    }
}

impl Drop for Renderer {
    /// The game may not get another device while we hold this one.
    fn drop(&mut self) {
        if let Some(mut slot) = PICKER.try_get() {
            slot.take_if(|picker| picker.device == self.device);
        }
    }
}

impl Picker {
    fn see(&mut self, view: &ID3D11DepthStencilView, clearing: bool) -> Option<()> {
        // SAFETY: the game keeps the view alive for its own call.
        let texture = unsafe { view.GetResource() }.ok()?.cast::<ID3D11Texture2D>().ok()?;
        let at = self.seen.iter().position(|one| one.texture == texture);
        if clearing {
            let binds = std::mem::take(&mut self.seen[at?].binds);
            self.offer(&texture, view, binds);
            return Some(());
        }
        match at {
            Some(at) => self.seen[at].binds += 1,
            None if self.seen.len() < MOST => self.seen.push(Seen { texture, view: view.clone(), binds: 1 }),
            None => {}
        }
        Some(())
    }

    fn offer(&mut self, texture: &ID3D11Texture2D, view: &ID3D11DepthStencilView, binds: u32) {
        if binds > self.best.binds
            && let Ok(Some((texture, spot))) = self.submit(texture, view)
        {
            self.best = Best { binds, texture, spot };
        }
    }

    /// Its size and where, once the texels are on the way. The last one sent is the one read.
    fn submit(&mut self, texture: &ID3D11Texture2D, view: &ID3D11DepthStencilView) -> Result<Option<([u32; 2], Spot)>> {
        let (mut shape, mut desc) = (D3D11_DEPTH_STENCIL_VIEW_DESC::default(), D3D11_TEXTURE2D_DESC::default());
        // SAFETY: the caller keeps both alive.
        unsafe {
            if view.GetDevice()? != self.device {
                return Ok(None);
            }
            view.GetDesc(&mut shape);
            texture.GetDesc(&mut desc);
        }
        let size = [desc.Width, desc.Height];
        let Some(spot) = self.click.spot(size, desc.SampleDesc.Count) else { return Ok(None) };
        // SAFETY: the dimension selects the union's member.
        let (level, slice) = unsafe {
            match shape.ViewDimension {
                D3D11_DSV_DIMENSION_TEXTURE2D => (shape.Anonymous.Texture2D.MipSlice, 0),
                D3D11_DSV_DIMENSION_TEXTURE2DMS => (0, 0),
                D3D11_DSV_DIMENSION_TEXTURE2DARRAY => {
                    let array = shape.Anonymous.Texture2DArray;
                    (array.MipSlice, array.FirstArraySlice)
                }
                _ => return Ok(None),
            }
        };
        if level != 0 {
            return Ok(None);
        }
        let (base, format) = match shape.Format {
            DXGI_FORMAT_D16_UNORM => (DXGI_FORMAT_R16_TYPELESS, DXGI_FORMAT_R16_UNORM),
            DXGI_FORMAT_D24_UNORM_S8_UINT => (DXGI_FORMAT_R24G8_TYPELESS, DXGI_FORMAT_R24_UNORM_X8_TYPELESS),
            DXGI_FORMAT_D32_FLOAT => (DXGI_FORMAT_R32_TYPELESS, DXGI_FORMAT_R32_FLOAT),
            DXGI_FORMAT_D32_FLOAT_S8X24_UINT => (DXGI_FORMAT_R32G8X24_TYPELESS, DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS),
            _ => return Ok(None),
        };
        let samples = desc.SampleDesc.Count;
        let plain = desc.MipLevels == 1 && desc.ArraySize == 1 && desc.Format == base;
        let (view, copy) = if plain && desc.BindFlags & D3D11_BIND_SHADER_RESOURCE.0 as u32 != 0 {
            (shader_view(&self.device, texture, format, samples)?, None)
        } else {
            let (copy, view) = self.copy_for(desc, base, format)?;
            (view, Some(copy))
        };
        let locked = Locked::enter(&self.lock, &self.context, &self.state);
        let context = locked.context;
        // SAFETY: compatible textures on this device. The game's DSV is no longer bound.
        unsafe {
            if let Some(copy) = copy {
                context.CopySubresourceRegion(&copy, 0, 0, 0, 0, texture, slice * desc.MipLevels, None);
            }
            let Net { corner, step, .. } = spot.net();
            let mut cursor: Cursor = [[0; 2]; _];
            cursor[..3].copy_from_slice(&[spot.texel, corner, [step, 0]]);
            cursor[4..].iter_mut().zip(self.click.texels(spot)).for_each(|(place, texel)| *place = texel);
            context.UpdateSubresource(&self.cursor, 0, None, cursor.as_ptr().cast(), 0, 0);
            context.CSSetShader(&self.shaders[usize::from(samples > 1)], None);
            context.CSSetConstantBuffers(0, Some(&[Some(self.cursor.clone())]));
            context.CSSetShaderResources(0, Some(&[Some(view)]));
            context.CSSetUnorderedAccessViews(0, 1, Some(&Some(self.write.clone())), None);
            context.Dispatch(1, ROWS as u32, 1);
            context.CSSetShaderResources(0, Some(&[None]));
            context.CSSetUnorderedAccessViews(0, 1, Some(&None), None);
            context.CopyResource(&self.read, &self.output);
        }
        drop(locked);
        hooks::settle(&self.context);
        Ok(Some((size, spot)))
    }

    /// On later Presents only. Nothing here flushes the game's context.
    fn read(&mut self) -> Result<Option<Sample>> {
        let mut data = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: a successful map owns the rows of R32_FLOAT texels until unmap.
        unsafe {
            match self.context.Map(&self.read, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut data)) {
                Err(error) if error.code() == DXGI_ERROR_WAS_STILL_DRAWING => return Ok(None),
                result => result?,
            }
            let value = |column, row| data.pData.byte_add(row * data.RowPitch as usize).cast::<f32>().add(column).read_unaligned();
            let sample = self.click.sample(self.best.spot, value(0, SIDE), value, |at| value(at % SIDE, SIDE + 1 + at / SIDE));
            self.context.Unmap(&self.read, 0);
            Ok(Some(sample))
        }
    }

    fn new(renderer: &Renderer) -> Result<Self> {
        let device = &renderer.device;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: SIDE as u32,
            Height: ROWS as u32,
            ArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        let output = texture(device, D3D11_TEXTURE2D_DESC { BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32, ..desc })?;
        let read =
            texture(device, D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..desc })?;
        let constants = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<Cursor>() as u32,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        let (mut cursor, mut write) = (None, None);
        let shader = |code: &[u8]| {
            let mut shader = None;
            // SAFETY: bytecode that lives through creation.
            unsafe { device.CreateComputeShader(code, None, Some(&mut shader))? };
            shader.ok_or_else(Error::empty)
        };
        // SAFETY: the descriptors live through creation.
        unsafe {
            device.CreateBuffer(&constants, None, Some(&mut cursor))?;
            device.CreateUnorderedAccessView(&output, None, Some(&mut write))?;
        }
        Ok(Self {
            device: device.clone(),
            context: renderer.context.clone(),
            lock: renderer.lock.clone(),
            state: renderer.state.clone(),
            output,
            read,
            copy: None,
            shaders: [shader(PICK[0])?, shader(PICK[1])?],
            cursor: cursor.ok_or_else(Error::empty)?,
            write: write.ok_or_else(Error::empty)?,
            click: Click::default(),
            seen: Vec::new(),
            best: Best::default(),
            open: false,
        })
    }

    /// Depth cannot be copied by region: ours is as large.
    fn copy_for(
        &mut self,
        desc: D3D11_TEXTURE2D_DESC,
        base: DXGI_FORMAT,
        format: DXGI_FORMAT,
    ) -> Result<(ID3D11Texture2D, ID3D11ShaderResourceView)> {
        if let Some((of, image, view)) = &self.copy
            && *of == desc
        {
            return Ok((image.clone(), view.clone()));
        }
        let ours = D3D11_TEXTURE2D_DESC {
            Width: desc.Width,
            Height: desc.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: base,
            SampleDesc: desc.SampleDesc,
            // With more samples than one it has to be drawn to as well.
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | if desc.SampleDesc.Count > 1 { D3D11_BIND_DEPTH_STENCIL.0 } else { 0 }) as u32,
            ..Default::default()
        };
        let image = texture(&self.device, ours)?;
        let view = shader_view(&self.device, &image, format, desc.SampleDesc.Count)?;
        self.copy = Some((desc, image.clone(), view.clone()));
        Ok((image, view))
    }
}

fn texture(device: &ID3D11Device, desc: D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    let mut texture = None;
    // SAFETY: the device owns the result.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    texture.ok_or_else(Error::empty)
}

fn shader_view(device: &ID3D11Device, image: &ID3D11Texture2D, format: DXGI_FORMAT, samples: u32) -> Result<ID3D11ShaderResourceView> {
    let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: if samples > 1 { D3D_SRV_DIMENSION_TEXTURE2DMS } else { D3D_SRV_DIMENSION_TEXTURE2D },
        // One with more samples has no levels to tell of.
        Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 } },
    };
    let mut view = None;
    // SAFETY: the format belongs to the typeless depth texture's family.
    unsafe { device.CreateShaderResourceView(image, Some(&desc), Some(&mut view))? };
    view.ok_or_else(Error::empty)
}
