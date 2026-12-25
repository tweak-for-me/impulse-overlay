//! What the game had set, kept to give back, and what we draw with.

use windows::{
    Win32::{Foundation::RECT, Graphics::Direct3D9::*},
    core::Result,
};

/// The state block has what `set` changes and no more: one of all the state costs far more, and captured again it gives the game's
/// streams back at the offsets they had when it was made. The rest comes back by hand.
pub struct Saved<'a> {
    device: &'a IDirect3DDevice9,
    block: &'a IDirect3DStateBlock9,
    target: IDirect3DSurface9,
    depth: Option<IDirect3DSurface9>,
    /// Another target resets both.
    viewport: D3DVIEWPORT9,
    scissor: RECT,
    /// A block gives back ours instead of none.
    no_layout: bool,
    /// `DrawPrimitiveUP` takes the first one.
    stream: (Option<IDirect3DVertexBuffer9>, u32, u32),
}

impl<'a> Saved<'a> {
    /// Only begin a scene if we can restore all targets. `block`: made once for a device.
    pub fn begin(device: &'a IDirect3DDevice9, caps: &D3DCAPS9, block: &'a mut Option<IDirect3DStateBlock9>) -> Option<Self> {
        // SAFETY: live objects of one device, every out pointer is ours.
        unsafe {
            if (1..caps.NumSimultaneousRTs.min(4)).any(|index| device.GetRenderTarget(index).is_ok()) {
                return None;
            }
            let target = device.GetRenderTarget(0).ok()?;
            let depth = device.GetDepthStencilSurface().ok();
            let (mut viewport, mut scissor, mut stream) = (D3DVIEWPORT9::default(), RECT::default(), (None, 0, 0));
            device.GetViewport(&mut viewport).ok()?;
            device.GetScissorRect(&mut scissor).ok()?;
            device.GetStreamSource(0, &mut stream.0, &mut stream.1, &mut stream.2).ok()?;
            let no_layout = matches!(device.GetVertexDeclaration(), Err(error) if error.code().is_ok());
            if block.is_none() {
                *block = Some(record(device).ok()?);
            }
            let block = block.as_ref()?;
            block.Capture().ok()?;
            device.BeginScene().ok()?;
            Some(Self { device, block, target, depth, viewport, scissor, no_layout, stream })
        }
    }
}

impl Drop for Saved<'_> {
    fn drop(&mut self) {
        let device = self.device;
        // SAFETY: a successful BeginScene, even if drawing failed or unwound.
        unsafe {
            let _ = device.SetTexture(0, None::<&IDirect3DBaseTexture9>);
            let _ = device.EndScene();
            let _ = device.SetRenderTarget(0, &self.target);
            let _ = device.SetDepthStencilSurface(self.depth.as_ref());
            let _ = self.block.Apply();
            if self.no_layout {
                let _ = device.SetVertexDeclaration(None::<&IDirect3DVertexDeclaration9>);
            }
            let _ = device.SetStreamSource(0, self.stream.0.as_ref(), self.stream.1, self.stream.2);
            let _ = device.SetViewport(&self.viewport);
            let _ = device.SetScissorRect(&self.scissor);
        }
    }
}

/// Changes nothing on the device: between the two calls it only takes down what is set.
fn record(device: &IDirect3DDevice9) -> Result<IDirect3DStateBlock9> {
    // SAFETY: a live device, whose recording always ends.
    unsafe {
        device.BeginStateBlock()?;
        let listed = set(device).and_then(|()| device.SetTexture(0, None::<&IDirect3DBaseTexture9>));
        let block = device.EndStateBlock();
        listed.and(block)
    }
}

const FALSE: u32 = 0;
const TRUE: u32 = 1;

/// Premultiplied pictures written as they are: no sRGB on either side.
const STATES: [(D3DRENDERSTATETYPE, u32); 19] = [
    (D3DRS_WRAP0, 0),
    (D3DRS_MULTISAMPLEMASK, u32::MAX),
    (D3DRS_ZENABLE, FALSE),
    (D3DRS_ZWRITEENABLE, FALSE),
    (D3DRS_STENCILENABLE, FALSE),
    (D3DRS_CULLMODE, D3DCULL_NONE.0 as u32),
    (D3DRS_FILLMODE, D3DFILL_SOLID.0 as u32),
    (D3DRS_ALPHATESTENABLE, FALSE),
    (D3DRS_ALPHABLENDENABLE, TRUE),
    (D3DRS_SRCBLEND, D3DBLEND_ONE.0 as u32),
    (D3DRS_DESTBLEND, D3DBLEND_INVSRCALPHA.0 as u32),
    (D3DRS_BLENDOP, D3DBLENDOP_ADD.0 as u32),
    (D3DRS_SEPARATEALPHABLENDENABLE, FALSE),
    (D3DRS_SCISSORTESTENABLE, FALSE),
    (D3DRS_COLORWRITEENABLE, 0xF),
    (D3DRS_FOGENABLE, FALSE),
    (D3DRS_LIGHTING, FALSE),
    (D3DRS_CLIPPLANEENABLE, 0),
    (D3DRS_SRGBWRITEENABLE, FALSE),
];

/// The first stage takes the picture as it is, the second none.
const STAGES: [(u32, D3DTEXTURESTAGESTATETYPE, u32); 8] = [
    (0, D3DTSS_COLOROP, D3DTOP_SELECTARG1.0 as u32),
    (0, D3DTSS_COLORARG1, D3DTA_TEXTURE),
    (0, D3DTSS_ALPHAOP, D3DTOP_SELECTARG1.0 as u32),
    (0, D3DTSS_ALPHAARG1, D3DTA_TEXTURE),
    (0, D3DTSS_RESULTARG, D3DTA_CURRENT),
    (0, D3DTSS_TEXCOORDINDEX, 0),
    (0, D3DTSS_TEXTURETRANSFORMFLAGS, D3DTTFF_DISABLE.0 as u32),
    (1, D3DTSS_COLOROP, D3DTOP_DISABLE.0 as u32),
];

const SAMPLERS: [(D3DSAMPLERSTATETYPE, u32); 6] = [
    (D3DSAMP_MINFILTER, D3DTEXF_LINEAR.0 as u32),
    (D3DSAMP_MAGFILTER, D3DTEXF_LINEAR.0 as u32),
    (D3DSAMP_MIPFILTER, D3DTEXF_NONE.0 as u32),
    (D3DSAMP_ADDRESSU, D3DTADDRESS_CLAMP.0 as u32),
    (D3DSAMP_ADDRESSV, D3DTADDRESS_CLAMP.0 as u32),
    (D3DSAMP_SRGBTEXTURE, FALSE),
];

/// Fixed function, for vertices already in pixels.
pub fn set(device: &IDirect3DDevice9) -> Result<()> {
    // SAFETY: a live device.
    unsafe {
        for (state, value) in STATES {
            device.SetRenderState(state, value)?;
        }
        for (stage, kind, value) in STAGES {
            device.SetTextureStageState(stage, kind, value)?;
        }
        for (kind, value) in SAMPLERS {
            device.SetSamplerState(0, kind, value)?;
        }
        device.SetVertexShader(None::<&IDirect3DVertexShader9>)?;
        device.SetPixelShader(None::<&IDirect3DPixelShader9>)?;
        device.SetFVF(D3DFVF_XYZRHW | D3DFVF_TEX1)
    }
}
