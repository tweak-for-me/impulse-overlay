use demo::Result;
use windows::{Win32::Graphics::Direct3D11::*, core::Interface};

use super::{
    Extent, Trial, Update, clock,
    scene::{HEIGHTS, WIDTH, positions},
    texture,
};

pub struct Game {
    pub ctx: ID3D11DeviceContext1,
    pub target: ID3D11RenderTargetView,
    device: ID3D11Device,
    screen: Extent,
    background: ID3D11Texture2D,
    output: ID3D11Texture2D,
    staging: ID3D11Texture2D,
}

fn pixel(i: u32) -> [u8; 4] {
    let [b, g, r, _] = i.wrapping_mul(2654435761).to_be_bytes();
    [b, g, r, 255]
}

impl Game {
    pub fn new(device: &ID3D11Device, screen @ [w, h]: Extent) -> Result<Self> {
        let pixels: Vec<_> = (0..w * h).map(pixel).collect();
        let initial = D3D11_SUBRESOURCE_DATA { pSysMem: pixels.as_ptr().cast(), SysMemPitch: w * 4, ..Default::default() };
        let (mut background, mut output, mut target, mut staging) = (None, None, None, None);
        let mut desc = texture(screen);
        // SAFETY: initial covers every row of a single BGRA8 subresource.
        unsafe {
            let ctx = device.cast::<ID3D11Device1>()?.GetImmediateContext1()?;
            device.CreateTexture2D(&desc, Some(&initial), Some(&mut background))?;
            desc.BindFlags = D3D11_BIND_RENDER_TARGET.0 as u32;
            device.CreateTexture2D(&desc, None, Some(&mut output))?;
            let output = output.ok_or("no game target")?;
            device.CreateRenderTargetView(&output, None, Some(&mut target))?;
            desc.BindFlags = 0;
            desc.Usage = D3D11_USAGE_STAGING;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            device.CreateTexture2D(&desc, None, Some(&mut staging))?;
            Ok(Self {
                device: device.clone(),
                screen,
                ctx,
                output,
                background: background.ok_or("no background")?,
                target: target.ok_or("no target view")?,
                staging: staging.ok_or("no staging image")?,
            })
        }
    }

    pub fn reset(&self) {
        // SAFETY: the two private images have identical dimensions and format.
        unsafe { self.ctx.CopyResource(&self.output, &self.background) };
    }

    pub fn drain(&self) -> Result<()> {
        clock::drain(&self.device, &self.ctx)
    }

    pub fn pixels(&self, source: &ID3D11Texture2D) -> Result<Vec<[u8; 4]>> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: source is live for the duration of the copy.
        unsafe { source.GetDesc(&mut desc) };
        let (w, h) = (desc.Width, desc.Height);
        if w > self.screen[0] || h > self.screen[1] || desc.Format != texture(self.screen).Format {
            return Err("incompatible readback image".into());
        }
        let mut out = Vec::with_capacity((w * h) as usize);
        // SAFETY: a crop fits in the top-left of the same BGRA8 staging image.
        unsafe {
            self.ctx.CopySubresourceRegion(&self.staging, 0, 0, 0, 0, source, 0, None);
            self.drain()?;
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&self.staging, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut map))?;
            for y in 0..h {
                let row = map.pData.byte_add((y * map.RowPitch) as usize);
                out.extend_from_slice(std::slice::from_raw_parts(row.cast(), w as usize));
            }
            self.ctx.Unmap(&self.staging, 0);
        }
        Ok(out)
    }

    fn check_widgets(&self, change: Update, actual: &[[u8; 4]], still: &[[u8; 4]]) -> Result<()> {
        let [w, h] = self.screen;
        if actual[(w * h / 2) as usize] != pixel(w * h / 2) {
            return Err("background overwritten".into());
        }
        for (i, [x, y]) in positions(self.screen).into_iter().enumerate() {
            let at = (y + 2) * w + x + 2;
            let background = pixel(at);
            let got = actual[at as usize];
            for (c, src) in [96., 64., 32., 255.].into_iter().enumerate() {
                let blend = (src * 128. + f32::from(background[c]) * 127.) / 255.;
                if (blend - f32::from(got[c])).abs() > 1.1 {
                    return Err(format!("widget {i}: source-over on {background:?} gave {got:?}").into());
                }
            }
            if change != Update::Static {
                let changed = (y..y + HEIGHTS[i]).any(|row| {
                    let at = (row * w + x) as usize;
                    let end = at + WIDTH as usize;
                    actual[at..end] != still[at..end]
                });
                if changed != change.redraw(i) {
                    return Err(format!("{change:?}: wrong change in widget {i}").into());
                }
            }
        }
        Ok(())
    }

    pub fn verify(&self, trials: &mut [Trial]) -> Result<()> {
        let w = self.screen[0] as usize;
        let mut still = Vec::new();
        for change in Update::CASES {
            for trial in &mut *trials {
                trial.seed(self)?;
            }
            let mut expected = Vec::new();
            for (slot, alternate) in [(1, true), (2, false), (0, true), (1, false), (2, true), (0, false)] {
                for trial in &mut *trials {
                    self.reset();
                    trial.draw(self, change, slot, alternate)?;
                    let actual = self.pixels(&self.output)?;
                    if expected.is_empty() {
                        self.check_widgets(change, &actual, &still)?;
                        expected = actual;
                        continue;
                    }
                    let reference = if alternate || change == Update::Static { &expected } else { &still };
                    if let Some(i) = actual.iter().zip(reference).position(|(a, b)| a != b) {
                        return Err(format!(
                            "{:?} {change:?} slot {slot} mismatch at {},{}: {:?} vs {:?}",
                            trial.layout,
                            i % w,
                            i / w,
                            actual[i],
                            reference[i]
                        )
                        .into());
                    }
                }
            }
            if change == Update::Static {
                still = expected;
            }
        }
        Ok(())
    }
}
