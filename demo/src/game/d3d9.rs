use std::{
    mem::ManuallyDrop,
    ptr::{null, null_mut},
    thread::sleep,
    time::Duration,
};

use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        Graphics::Direct3D9::*,
        UI::WindowsAndMessaging::GetClientRect,
    },
    core::Interface,
};

use super::{CLEAR, TARGET};
use crate::Result;

const DEVICE_LOST: u32 = 0x8876_0868;
const DEVICE_NOT_RESET: u32 = 0x8876_0869;
/// Nothing the overlay would set by chance.
const VIEWPORT: D3DVIEWPORT9 = D3DVIEWPORT9 { X: 7, Y: 8, Width: 77, Height: 88, MinZ: 0.25, MaxZ: 0.75 };
const SCISSOR: RECT = RECT { left: 5, top: 6, right: 55, bottom: 66 };
const FVF: u32 = D3DFVF_XYZ | D3DFVF_DIFFUSE;
/// Each differs from what the overlay draws with.
const RENDER: [(D3DRENDERSTATETYPE, u32); 13] = [
    (D3DRS_WRAP0, (D3DWRAP_U | D3DWRAP_V) as u32),
    (D3DRS_MULTISAMPLEMASK, 0),
    (D3DRS_ZENABLE, 1),
    (D3DRS_ZWRITEENABLE, 1),
    (D3DRS_STENCILENABLE, 1),
    (D3DRS_CULLMODE, D3DCULL_CW.0 as u32),
    (D3DRS_ALPHATESTENABLE, 1),
    (D3DRS_ALPHABLENDENABLE, 0),
    (D3DRS_SRCBLEND, D3DBLEND_DESTCOLOR.0 as u32),
    (D3DRS_SCISSORTESTENABLE, 1),
    (D3DRS_COLORWRITEENABLE, 0x5),
    (D3DRS_LIGHTING, 1),
    (D3DRS_SRGBWRITEENABLE, 1),
];
const STAGE: [(D3DTEXTURESTAGESTATETYPE, u32); 2] = [(D3DTSS_COLOROP, D3DTOP_ADD.0 as u32), (D3DTSS_RESULTARG, D3DTA_TEMP)];
const STRIDE: u32 = 16;
const SAMPLER: [(D3DSAMPLERSTATETYPE, u32); 3] =
    [(D3DSAMP_SRGBTEXTURE, 1), (D3DSAMP_MINFILTER, D3DTEXF_POINT.0 as u32), (D3DSAMP_ADDRESSU, D3DTADDRESS_MIRROR.0 as u32)];

/// What a game leaves bound over a Present.
struct Bound {
    texture: IDirect3DTexture9,
    vertices: IDirect3DVertexBuffer9,
    layout: IDirect3DVertexDeclaration9,
}

pub struct Game {
    window: HWND,
    /// Let go of by hand, to see that nobody else holds it.
    device: ManuallyDrop<IDirect3DDevice9>,
    ex: Option<IDirect3DDevice9Ex>,
    is_ex: bool,
    params: D3DPRESENT_PARAMETERS,
    /// In the default pool, as a game's are: they go before a reset.
    bound: Option<Bound>,
    /// As many as a real game has, on the plain device.
    crowd: Vec<IDirect3DTexture9>,
    frames: u32,
    sizes: u32,
}

impl Game {
    pub fn new(window: HWND, is_ex: bool) -> Result<Self> {
        let mut area = RECT::default();
        // SAFETY: our own window.
        unsafe { GetClientRect(window, &mut area)? };
        let mut params = D3DPRESENT_PARAMETERS {
            BackBufferWidth: (area.right - area.left) as u32,
            BackBufferHeight: (area.bottom - area.top) as u32,
            BackBufferFormat: D3DFMT_X8R8G8B8,
            BackBufferCount: 1,
            SwapEffect: D3DSWAPEFFECT_DISCARD,
            hDeviceWindow: window,
            Windowed: true.into(),
            EnableAutoDepthStencil: true.into(),
            AutoDepthStencilFormat: D3DFMT_D24S8,
            PresentationInterval: D3DPRESENT_INTERVAL_ONE as u32,
            ..Default::default()
        };
        let (device, ex) = create(window, is_ex, &mut params)?;
        let crowd = crowd(&device, is_ex)?;
        Ok(Self { window, device: ManuallyDrop::new(device), ex, is_ex, params, bound: None, crowd, frames: 0, sizes: 0 })
    }

    /// As some games do for another size: the old device goes, all of it, before the next is made.
    fn renew(&mut self) -> Result<()> {
        (self.bound, self.ex) = (None, None);
        self.crowd.clear();
        // SAFETY: the last reference of ours, and the device is replaced below or never used again.
        let left = unsafe { (self.device.vtable().base__.Release)(self.device.as_raw()) };
        if left != 0 {
            return Err(format!("{left} references on a device the game let go of").into());
        }
        let (device, ex) = create(self.window, self.is_ex, &mut self.params)?;
        self.crowd = crowd(&device, self.is_ex)?;
        (self.device, self.ex) = (ManuallyDrop::new(device), ex);
        Ok(())
    }

    /// Nothing may be held of the default pool, nor bound, over a reset. `false` while the device is still lost.
    fn reset(&mut self) -> Result<bool> {
        let mut params = self.params;
        // SAFETY: Reset can overwrite its parameters. No default-pool reference survives it.
        let reset = unsafe {
            if self.bound.take().is_some() {
                self.device.SetTexture(0, None::<&IDirect3DBaseTexture9>)?;
                for stream in 0..2 {
                    self.device.SetStreamSource(stream, None::<&IDirect3DVertexBuffer9>, 0, 0)?;
                }
            }
            match &self.ex {
                Some(ex) => ex.ResetEx(&mut params, null_mut()),
                None => self.device.Reset(&mut params),
            }
        };
        match reset {
            Err(error) if matches!(error.code().0 as u32, DEVICE_LOST | DEVICE_NOT_RESET) => Ok(false),
            result => result.map(|()| true).map_err(Into::into),
        }
    }

    /// False when the frame is to be skipped.
    fn cooperative(&mut self) -> Result<bool> {
        // SAFETY: our own device.
        match unsafe { self.device.TestCooperativeLevel() } {
            Ok(()) => Ok(true),
            Err(error) if error.code().0 as u32 == DEVICE_NOT_RESET => self.reset(),
            Err(error) if error.code().0 as u32 == DEVICE_LOST => {
                sleep(Duration::from_millis(10));
                Ok(false)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Another place in the buffer for each frame, for two streams.
    fn offset(&self, stream: u32) -> u32 {
        (self.frames % 4 + stream) * STRIDE
    }

    fn set_state(&mut self) -> Result<()> {
        if self.bound.is_none() {
            self.bound = Some(Bound::new(&self.device)?);
        }
        let bound = self.bound.as_ref().ok_or("nothing bound")?;
        // SAFETY: our own device; the objects are bound only until the next reset.
        unsafe {
            self.device.SetViewport(&VIEWPORT)?;
            self.device.SetScissorRect(&SCISSOR)?;
            for (state, value) in RENDER {
                self.device.SetRenderState(state, value)?;
            }
            for (kind, value) in STAGE {
                self.device.SetTextureStageState(0, kind, value)?;
            }
            for (kind, value) in SAMPLER {
                self.device.SetSamplerState(0, kind, value)?;
            }
            for stream in 0..2 {
                self.device.SetStreamSource(stream, &bound.vertices, self.offset(stream), STRIDE)?;
            }
            match self.frames % 3 {
                0 => self.device.SetFVF(FVF)?,
                1 => self.device.SetVertexDeclaration(&bound.layout)?,
                _ => self.device.SetVertexDeclaration(None::<&IDirect3DVertexDeclaration9>)?,
            }
            self.device.SetTexture(0, &bound.texture)?;
        }
        Ok(())
    }

    fn check_state(&self, target: &IDirect3DSurface9, depth: &IDirect3DSurface9) -> Result<()> {
        let wrong = |what: &str| -> Result<()> { Err(format!("the overlay changed the state: {what}").into()) };
        // SAFETY: our own device, every out pointer is ours.
        unsafe {
            let mut viewport = D3DVIEWPORT9::default();
            self.device.GetViewport(&mut viewport)?;
            if viewport != VIEWPORT {
                return wrong(&format!("viewport {viewport:?}"));
            }
            let mut scissor = RECT::default();
            self.device.GetScissorRect(&mut scissor)?;
            if scissor != SCISSOR {
                return wrong(&format!("scissor {scissor:?}"));
            }
            if self.device.GetRenderTarget(0)?.as_raw() != target.as_raw() {
                return wrong("render target");
            }
            if self.device.GetDepthStencilSurface()?.as_raw() != depth.as_raw() {
                return wrong("depth surface");
            }
            let mut value = 0;
            for (state, want) in RENDER {
                self.device.GetRenderState(state, &mut value)?;
                if value != want {
                    return wrong(&format!("render state {} is {value}, not {want}", state.0));
                }
            }
            for (kind, want) in STAGE {
                self.device.GetTextureStageState(0, kind, &mut value)?;
                if value != want {
                    return wrong(&format!("texture stage state {}", kind.0));
                }
            }
            for (kind, want) in SAMPLER {
                self.device.GetSamplerState(0, kind, &mut value)?;
                if value != want {
                    return wrong(&format!("sampler state {}", kind.0));
                }
            }
            let bound = self.bound.as_ref().ok_or("nothing bound")?;
            for stream in 0..2 {
                let (mut vertices, mut offset, mut stride) = (None, 0, 0);
                self.device.GetStreamSource(stream, &mut vertices, &mut offset, &mut stride)?;
                if vertices.as_ref() != Some(&bound.vertices) || (offset, stride) != (self.offset(stream), STRIDE) {
                    return wrong(&format!("stream {stream} is at {offset}, not {}", self.offset(stream)));
                }
            }
            self.device.GetFVF(&mut value)?;
            // `Err` for none.
            let layout = self.device.GetVertexDeclaration().ok();
            let same = match self.frames % 3 {
                0 => value == FVF,
                1 => layout.as_ref() == Some(&bound.layout),
                _ => layout.is_none(),
            };
            if !same {
                return wrong("vertex layout");
            }
            if self.device.GetTexture(0)?.as_raw() != bound.texture.cast::<IDirect3DBaseTexture9>()?.as_raw() {
                return wrong("texture");
            }
        }
        Ok(())
    }

    /// Both ways to the screen in turn, the swap chain's with the window as its override.
    fn present(&self, chain: &IDirect3DSwapChain9) -> windows::core::Result<()> {
        // SAFETY: our own device and swap chain.
        unsafe {
            if self.frames % 2 == 1 {
                chain.Present(null(), null(), self.window, null(), 0)
            } else if let Some(ex) = &self.ex {
                ex.PresentEx(null(), null(), HWND::default(), null(), 0)
            } else {
                self.device.Present(null(), null(), HWND::default(), null())
            }
        }
    }
}

impl Bound {
    fn new(device: &IDirect3DDevice9) -> Result<Self> {
        let place = |offset, kind: D3DDECLTYPE, usage: D3DDECLUSAGE| D3DVERTEXELEMENT9 {
            Offset: offset,
            Type: kind.0 as u8,
            Usage: usage.0 as u8,
            ..Default::default()
        };
        let end = D3DVERTEXELEMENT9 { Stream: 0xff, Type: D3DDECLTYPE_UNUSED.0 as u8, ..Default::default() };
        let layout = [place(0, D3DDECLTYPE_FLOAT3, D3DDECLUSAGE_POSITION), place(12, D3DDECLTYPE_D3DCOLOR, D3DDECLUSAGE_COLOR), end];
        let (mut texture, mut vertices) = (None, None);
        // SAFETY: a live device, every out pointer is ours.
        unsafe {
            device.CreateTexture(4, 4, 1, D3DUSAGE_DYNAMIC as u32, D3DFMT_A8R8G8B8, D3DPOOL_DEFAULT, &mut texture, null_mut())?;
            device.CreateVertexBuffer(64 * STRIDE, D3DUSAGE_WRITEONLY as u32, 0, D3DPOOL_DEFAULT, &mut vertices, null_mut())?;
            Ok(Self {
                texture: texture.ok_or("no texture")?,
                vertices: vertices.ok_or("no vertices")?,
                layout: device.CreateVertexDeclaration(layout.as_ptr())?,
            })
        }
    }
}

/// 9Ex on the driver's own vertices and `PUREDEVICE`, the plain one on the processor's.
fn create(window: HWND, ex: bool, params: &mut D3DPRESENT_PARAMETERS) -> Result<(IDirect3DDevice9, Option<IDirect3DDevice9Ex>)> {
    // SAFETY: every out pointer is ours, and the parameters live through the calls.
    unsafe {
        if ex {
            let d3d = Direct3DCreate9Ex(D3D_SDK_VERSION)?;
            let behavior = (D3DCREATE_HARDWARE_VERTEXPROCESSING | D3DCREATE_PUREDEVICE) as u32;
            let mut device = None;
            d3d.CreateDeviceEx(D3DADAPTER_DEFAULT, D3DDEVTYPE_HAL, window, behavior, params, null_mut(), &mut device)?;
            let device: IDirect3DDevice9Ex = device.ok_or("no device")?;
            Ok((device.cast()?, Some(device)))
        } else {
            let d3d = Direct3DCreate9(D3D_SDK_VERSION).ok_or("no Direct3D 9")?;
            let hardware = std::env::var_os("IMPULSE_D3D9_HARDWARE").is_some();
            let behavior = if hardware { D3DCREATE_HARDWARE_VERTEXPROCESSING } else { D3DCREATE_SOFTWARE_VERTEXPROCESSING };
            let mut device = None;
            d3d.CreateDevice(D3DADAPTER_DEFAULT, D3DDEVTYPE_HAL, window, behavior as u32, params, &mut device)?;
            Ok((device.ok_or("no device")?, None))
        }
    }
}

fn crowd(device: &IDirect3DDevice9, is_ex: bool) -> Result<Vec<IDirect3DTexture9>> {
    let one = || -> Result<_> {
        let mut texture = None;
        // SAFETY: a live device, the out pointer is ours.
        unsafe { device.CreateTexture(4, 4, 1, 0, D3DFMT_A8R8G8B8, D3DPOOL_SYSTEMMEM, &mut texture, null_mut())? };
        texture.ok_or_else(|| "no texture".into())
    };
    (0..if is_ex { 0 } else { 300 }).map(|_| one()).collect()
}

/// A colour as Direct3D 9 packs it, alpha first.
fn pack(color: [f32; 4]) -> u32 {
    let byte = |value: f32| (value * 255.).round() as u32;
    byte(color[3]) << 24 | byte(color[0]) << 16 | byte(color[1]) << 8 | byte(color[2])
}

impl super::Game for Game {
    fn frame(&mut self, target: RECT) -> Result<()> {
        self.frames = self.frames.wrapping_add(1);
        if !self.cooperative()? {
            return Ok(());
        }
        let full =
            D3DVIEWPORT9 { X: 0, Y: 0, Width: self.params.BackBufferWidth, Height: self.params.BackBufferHeight, MinZ: 0., MaxZ: 1. };
        let (width, height) = (full.Width as i32, full.Height as i32);
        let area = D3DRECT {
            x1: target.left.clamp(0, width),
            y1: target.top.clamp(0, height),
            x2: target.right.clamp(0, width),
            y2: target.bottom.clamp(0, height),
        };
        // SAFETY: our own device and swap chain, every pointer is to a live local.
        unsafe {
            // A clear takes the viewport, the scissor and the colour mask into account.
            self.device.SetViewport(&full)?;
            self.device.SetRenderState(D3DRS_SCISSORTESTENABLE, 0)?;
            self.device.SetRenderState(D3DRS_COLORWRITEENABLE, 0xF)?;
            self.device.SetRenderState(D3DRS_SRGBWRITEENABLE, 0)?;
            self.device.Clear(0, null(), (D3DCLEAR_TARGET | D3DCLEAR_ZBUFFER | D3DCLEAR_STENCIL) as u32, pack(CLEAR), 1., 0)?;
            if area.x2 > area.x1 && area.y2 > area.y1 {
                self.device.Clear(1, &area, D3DCLEAR_TARGET as u32, pack(TARGET), 1., 0)?;
            }
            self.set_state()?;
            let (render, depth) = (self.device.GetRenderTarget(0)?, self.device.GetDepthStencilSurface()?);
            let chain = self.device.GetSwapChain(0)?;
            match self.present(&chain) {
                Err(error) if matches!(error.code().0 as u32, DEVICE_LOST | DEVICE_NOT_RESET) => return Ok(()),
                result => result?,
            }
            self.check_state(&render, &depth)
        }
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        self.params.BackBufferWidth = width;
        self.params.BackBufferHeight = height;
        self.sizes += 1;
        if self.sizes.is_multiple_of(2) { self.renew() } else { self.reset().map(|_| ()) }
    }
}
