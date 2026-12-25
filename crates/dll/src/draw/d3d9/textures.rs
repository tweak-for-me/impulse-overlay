//! A local snapshot per layer. The game never samples a texture that the producer can repaint.

use std::ptr::{null, null_mut};

use protocol::{
    SLOTS,
    pixels::{Rect, Ticket},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, RECT, S_FALSE},
        Graphics::Direct3D9::*,
    },
    core::Interface,
};

use crate::{
    draw::{
        pixels::{Pixels, Published},
        quad::Quad,
        scene::Batch,
    },
    error::{Error, Result},
};

pub type Vertex = [f32; 6];

pub struct Layer {
    number: u32,
    size: (u32, u32),
    pub(super) revision: u64,
    pub picture: Picture,
    source: Source,
}

enum Source {
    Staging(IDirect3DTexture9),
    Shared(Box<[Option<Import>; SLOTS as usize]>),
}

struct Import {
    texture: IDirect3DTexture9,
    finished: IDirect3DQuery9,
    pending: Option<Ticket>,
}

pub struct Picture {
    pub texture: IDirect3DTexture9,
    area: Rect,
}

fn fits(caps: &D3DCAPS9, Rect(x, y, right, bottom): Rect) -> bool {
    let (width, height) = (right - x, bottom - y);
    let powers_only =
        caps.TextureCaps & D3DPTEXTURECAPS_POW2 as u32 != 0 && caps.TextureCaps & D3DPTEXTURECAPS_NONPOW2CONDITIONAL as u32 == 0;
    width <= caps.MaxTextureWidth
        && height <= caps.MaxTextureHeight
        && (!powers_only || width.is_power_of_two() && height.is_power_of_two())
}

#[test]
fn power_of_two_caps_accept_the_selected_extent() {
    let caps = D3DCAPS9 { TextureCaps: D3DPTEXTURECAPS_POW2 as u32, MaxTextureWidth: 256, MaxTextureHeight: 256, ..Default::default() };
    assert!(fits(&caps, Rect(0, 0, 256, 256)));
    assert!(fits(&caps, Rect(3, 5, 19, 13)));
    assert!(!fits(&caps, Rect(0, 0, 256, 255)));
    assert!(!fits(&caps, Rect(0, 0, 512, 256)));
}

pub fn prepare(
    device: &IDirect3DDevice9,
    caps: &D3DCAPS9,
    layer: &mut Option<Layer>,
    published: &Published<'_>,
    quads: &[Quad],
) -> Result<bool> {
    let (batch, view) = (published.batch, published.view);
    let shared = protocol::Picture::interop(batch.surface);
    let full = Rect::full(batch.size);
    let area = if !shared && !fits(caps, full) {
        let Some(crop) = used(quads, batch.size) else { return Ok(false) };
        crop
    } else {
        full
    };
    if !fits(caps, area) || shared && view.failed() {
        if shared {
            view.fallback();
        }
        return Ok(false);
    }
    let mut update = || {
        if layer.as_ref().is_none_or(|old| (old.number, old.size, old.picture.area) != (batch.surface, batch.size, area)) {
            *layer = Some(Layer::new(device, batch, area, shared)?);
        }
        let layer = layer.as_mut().ok_or_else(Error::empty)?;
        let texture = &layer.picture.texture;
        match &mut layer.source {
            Source::Staging(staging) => {
                if let Some(read) = published.read()
                    && layer.revision != read.revision
                {
                    let patch = if area == full { read.damage(layer.revision, batch.size) } else { area };
                    upload(device, staging, texture, &read, batch.size.0, area, patch)?;
                    layer.revision = read.revision;
                }
            }
            Source::Shared(slots) => {
                if let Some(ticket) = published.acquire() {
                    if ticket.revision == layer.revision {
                        view.release(ticket);
                    } else {
                        let slot = &mut slots[batch.slot];
                        if slot.is_none() {
                            *slot = Some(Import::open(device, batch.size, view.handle(batch.slot))?);
                        }
                        let source = slot.as_mut().ok_or_else(Error::empty)?;
                        source.copy(device, texture)?;
                        layer.revision = ticket.revision;
                        source.pending = Some(ticket);
                    }
                }
            }
        }
        Ok(layer.revision != 0)
    };
    match update() {
        Err(error) if shared && !super::lost(&error) => {
            view.fallback();
            Ok(false)
        }
        result => result,
    }
}

impl Layer {
    pub fn objects(&self) -> u32 {
        match &self.source {
            Source::Staging(_) => 2,
            Source::Shared(slots) => 1 + 2 * slots.iter().flatten().count() as u32,
        }
    }

    pub fn poll(&mut self, pixels: &Pixels, index: usize) {
        let Source::Shared(slots) = &mut self.source else { return };
        let Some(view) = pixels.current(index, self.number) else { return };
        for slot in slots.iter_mut().flatten() {
            if slot.pending.is_none() {
                continue;
            }
            let query = &slot.finished;
            // SAFETY: status only; the generated wrapper would treat S_FALSE as complete.
            let status = unsafe { (query.vtable().GetData)(query.as_raw(), null_mut(), 0, 0) };
            if status == S_FALSE {
                continue;
            }
            if status.is_err() {
                view.fallback();
            } else if let Some(ticket) = slot.pending.take() {
                view.release(ticket);
            }
        }
    }

    fn new(device: &IDirect3DDevice9, batch: &Batch, area: Rect, shared: bool) -> Result<Self> {
        let create = |usage, pool| {
            let mut image = None;
            // SAFETY: a single level with a nonempty extent, on the presenting thread.
            unsafe { device.CreateTexture(area.2 - area.0, area.3 - area.1, 1, usage, D3DFMT_A8R8G8B8, pool, &mut image, null_mut())? };
            image.ok_or_else(Error::empty)
        };
        let texture = create(if shared { D3DUSAGE_RENDERTARGET as u32 } else { 0 }, D3DPOOL_DEFAULT)?;
        let source = if shared { Source::Shared(Default::default()) } else { Source::Staging(create(0, D3DPOOL_SYSTEMMEM)?) };
        Ok(Self { number: batch.surface, size: batch.size, revision: 0, picture: Picture { texture, area }, source })
    }
}

impl Import {
    fn open(device: &IDirect3DDevice9, (width, height): (u32, u32), handle: u64) -> Result<Self> {
        let mut handle = HANDLE(handle as *mut _);
        if handle.is_invalid() {
            return Err(Error::empty());
        }
        let mut texture = None;
        // SAFETY: a legacy shared handle, never a pointer or an owned NT handle.
        unsafe {
            device.CreateTexture(
                width,
                height,
                1,
                D3DUSAGE_RENDERTARGET as u32,
                D3DFMT_A8R8G8B8,
                D3DPOOL_DEFAULT,
                &mut texture,
                &mut handle,
            )?;
            let texture = texture.ok_or_else(Error::empty)?;
            let mut desc = D3DSURFACE_DESC::default();
            texture.GetLevelDesc(0, &mut desc)?;
            if (desc.Width, desc.Height, desc.Format) != (width, height, D3DFMT_A8R8G8B8) {
                return Err(Error::empty());
            }
            Ok(Self { texture, finished: device.CreateQuery(D3DQUERYTYPE_EVENT)?, pending: None })
        }
    }

    fn copy(&self, device: &IDirect3DDevice9, target: &IDirect3DTexture9) -> Result<()> {
        // SAFETY: equal-size render targets on this device, outside a scene.
        unsafe {
            device.StretchRect(&self.texture.GetSurfaceLevel(0)?, null(), &target.GetSurfaceLevel(0)?, null(), D3DTEXF_NONE)?;
            Ok(self.finished.Issue(D3DISSUE_END)?)
        }
    }
}

fn upload(
    device: &IDirect3DDevice9,
    staging: &IDirect3DTexture9,
    target: &IDirect3DTexture9,
    bytes: &[u8],
    width: u32,
    area: Rect,
    patch: Rect,
) -> Result<()> {
    let rect = RECT {
        left: (patch.0 - area.0) as i32,
        top: (patch.1 - area.1) as i32,
        right: (patch.2 - area.0) as i32,
        bottom: (patch.3 - area.1) as i32,
    };
    let row = (patch.2 - patch.0) as usize * 4;
    let mut locked = D3DLOCKED_RECT::default();
    // SAFETY: the patch is inside the mapped picture and the staging texture, and the device supplies its pitch.
    unsafe {
        staging.LockRect(0, &mut locked, &rect, 0)?;
        let start = patch.offset(width);
        for y in 0..(patch.3 - patch.1) as usize {
            let from = bytes.as_ptr().add(start + y * width as usize * 4);
            let to = locked.pBits.cast::<u8>().offset(y as isize * locked.Pitch as isize);
            to.copy_from_nonoverlapping(from, row);
        }
        staging.UnlockRect(0)?;
        Ok(device.UpdateTexture(staging, target)?)
    }
}

/// One extra pixel on each side for the filter.
fn used(quads: &[Quad], (width, height): (u32, u32)) -> Option<Rect> {
    let (w, h) = (width as f32, height as f32);
    let mut part = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for [u, v, du, dv] in quads.iter().map(|quad| quad.part) {
        part = [part[0].min(u * w), part[1].min(v * h), part[2].max((u + du) * w), part[3].max((v + dv) * h)];
    }
    let low = |at: f32, end: u32| (at.floor() - 1.).clamp(0., end as f32) as u32;
    let high = |at: f32, end: u32| (at.ceil() + 1.).clamp(0., end as f32) as u32;
    let rect = Rect(low(part[0], width), low(part[1], height), high(part[2], width), high(part[3], height));
    rect.valid((width, height)).then_some(rect)
}

/// Direct3D 9 counts a pixel's centre half a pixel off.
pub fn vertices(out: &mut Vec<Vertex>, quads: &[Quad], frame: [f32; 2], picture: [f32; 2], at: &Picture) {
    out.clear();
    let Rect(left, top, right, bottom) = at.area;
    for quad in quads {
        let (place, part) = (quad.place, quad.part);
        let corner = |across: f32, below: f32| -> Vertex {
            let x = (place[0] + 1.) / 2. * frame[0] + across * place[2] / 2. * frame[0];
            let y = (1. - place[1]) / 2. * frame[1] + below * place[3] / 2. * frame[1];
            let u = (part[0] + across * part[2]) * picture[0] - left as f32;
            let v = (part[1] + below * part[3]) * picture[1] - top as f32;
            [x - 0.5, y - 0.5, 0., 1., u / (right - left) as f32, v / (bottom - top) as f32]
        };
        let [a, b, c, d] = [corner(0., 0.), corner(1., 0.), corner(0., 1.), corner(1., 1.)];
        out.extend([a, b, c, c, b, d]);
    }
}
