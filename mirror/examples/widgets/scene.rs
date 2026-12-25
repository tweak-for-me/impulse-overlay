mod verify;

use demo::Result;
use gpui_kit::{Bounds, ContentMask, D3D11Frame, DevicePixels, Quad, ScaledPixels, Scene, WindowBackgroundAppearance, point, rgba, size};
use gpui_renderer_d3d11::{D3D11Renderer, D3D11Session, FontRenderingParams};
use overlay_host::{Rect, Tile, TileHistory};
pub use verify::verify_damage;
use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        Graphics::Direct3D11::*,
        UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_EX_NOACTIVATE, WS_POPUP},
    },
    core::w,
};

use super::{Extent, Layout, SLOTS, Update, texture};

pub const WIDTH: u32 = 320;
pub const HEIGHTS: [u32; 4] = [288, 64, 96, 128];

pub fn positions([w, h]: Extent) -> [Extent; 4] {
    [[32, 32], [32, 336], [w - WIDTH - 32, h - HEIGHTS[2] - 32], [w - WIDTH - 32, 32]]
}

fn widgets(layout: Layout, screen: Extent, index: usize) -> (Extent, Vec<(usize, Extent)>) {
    match layout {
        Layout::Screen => (screen, positions(screen).into_iter().enumerate().collect()),
        Layout::Separate => ([WIDTH, HEIGHTS[index]], vec![(index, [0, 0])]),
        Layout::Atlas | Layout::Partial => {
            let offsets = tiles(Update::Static, 0).into_iter().enumerate().map(|(i, tile)| (i, [0, tile.bounds.1])).collect();
            ([WIDTH, HEIGHTS.iter().sum()], offsets)
        }
    }
}

pub fn tiles(change: Update, revision: u64) -> [Tile; HEIGHTS.len()] {
    let mut y = 0;
    std::array::from_fn(|i| {
        let bounds = Rect(0, y, WIDTH, y + HEIGHTS[i]);
        y += HEIGHTS[i];
        Tile { bounds, revision: if change.redraw(i) { revision } else { 0 } }
    })
}

pub fn repaint(frame: D3D11Frame<'_>, target: &ID3D11Texture2D, damage: Option<Rect>) -> Result<bool> {
    let Some(rect @ Rect(l, t, r, b)) = damage else { return Ok(false) };
    if rect == Rect::full(frame.size) {
        frame.write(target)?;
        return Ok(false);
    }
    Ok(frame.write_region(target, RECT { left: l as i32, top: t as i32, right: r as i32, bottom: b as i32 })?)
}

pub fn draw<T>(renderer: &mut D3D11Renderer, scene: &Scene, mut write: impl FnMut(D3D11Frame<'_>) -> Result<T>) -> Result<T> {
    let mut result = None;
    renderer.draw_offscreen(scene, WindowBackgroundAppearance::Transparent, &mut |frame| result = Some(write(frame)))?;
    result.ok_or("skipped GPUI paint")?
}

fn paint(widgets: &[(usize, Extent)], changes: Update) -> Scene {
    let mut scene = Scene::default();
    for &(i, [x, y]) in widgets {
        let shift = if changes.redraw(i) { 36 } else { 0 };
        let mut rect = |dx: u32, dy: u32, width: u32, height: u32, colour: u32| {
            let px = |n: u32| ScaledPixels(n as f32);
            let bounds = Bounds::new(point(px(x + dx), px(y + dy)), size(px(width), px(height)));
            scene.insert_primitive(Quad {
                bounds,
                content_mask: ContentMask { bounds },
                background: rgba(colour).into(),
                ..Default::default()
            });
        };
        rect(0, 0, WIDTH, HEIGHTS[i], 0x20406080);
        if i == 0 {
            for row in 0..8 {
                for col in 0..9 {
                    let tint = ((row * 17 + col * 31 + shift) % 64) << 16;
                    rect(16 + col * 32, 16 + row * 32, 32, 32, 0x305650ff + tint);
                }
            }
            for pin in 0..16 {
                rect(24 + (pin * 47 + shift) % 256, 24 + (pin * 53) % 232, 8, 8, 0xffac40ff);
            }
        } else {
            for line in 0..HEIGHTS[i] / 32 {
                rect(16, 12 + line * 32, 288, 8, 0x132035ff);
                rect(16, 12 + line * 32, 88 + i as u32 * 19 + line * 20 + shift, 8, 0x80ffccff);
            }
        }
    }
    scene.finish();
    scene
}

struct Hidden(HWND);

impl Drop for Hidden {
    fn drop(&mut self) {
        // SAFETY: the renderer has already released this thread's hidden window.
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

struct Slot {
    texture: ID3D11Texture2D,
    view: Option<ID3D11ShaderResourceView>,
    history: TileHistory,
}

pub struct Fixture {
    pub renderer: D3D11Renderer,
    _window: Hidden,
    pub scenes: [Scene; Update::CASES.len()],
}

impl Fixture {
    pub fn atlas(session: &D3D11Session, screen: Extent) -> Result<Self> {
        let (extent, panes) = widgets(Layout::Atlas, screen, 0);
        Self::new(session, extent, &panes)
    }

    fn new(session: &D3D11Session, [width, height]: Extent, widgets: &[(usize, Extent)]) -> Result<Self> {
        // SAFETY: the renderer requires a real HWND even without a Present.
        let window =
            Hidden(unsafe { CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), None, WS_POPUP, 0, 0, 1, 1, None, None, None, None)? });
        let font =
            FontRenderingParams { gamma_ratios: [1.; 4], grayscale_enhanced_contrast: 0., subpixel_enhanced_contrast: 0., is_bgr: false };
        let mut renderer = session.create_renderer(window.0, font)?;
        renderer.resize(size(DevicePixels(width as i32), DevicePixels(height as i32)));
        let scenes = Update::CASES.map(|change| paint(widgets, change));
        Ok(Self { renderer, _window: window, scenes })
    }
}

pub struct Surface {
    source: Fixture,
    partial: bool,
    slots: Vec<Slot>,
    current: usize,
    pub instances: Vec<[f32; 8]>,
}

impl Surface {
    pub fn new(session: &D3D11Session, layout: Layout, screen: Extent, index: usize) -> Result<Self> {
        let (extent @ [_, height], widgets) = widgets(layout, screen, index);
        let source = Fixture::new(session, extent, &widgets)?;
        let device = source.renderer.device().ok_or("no GPUI D3D11 device")?;
        let mut slots = Vec::with_capacity(SLOTS);
        for _ in 0..SLOTS {
            let mut desc = texture(extent);
            desc.BindFlags = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
            desc.MiscFlags = (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32;
            let (mut image, mut view) = (None, None);
            // SAFETY: same device and a single BGRA8 subresource.
            unsafe {
                device.CreateTexture2D(&desc, None, Some(&mut image))?;
                let image = image.ok_or("no GPUI target")?;
                device.CreateShaderResourceView(&image, None, Some(&mut view))?;
                slots.push(Slot { texture: image, view, history: TileHistory::default() });
            }
        }
        let instances = if layout == Layout::Screen {
            vec![[-1., 1., 2., 2., 0., 0., 1., 1.]]
        } else {
            let [w, h] = screen.map(|n| n as f32);
            widgets
                .iter()
                .map(|&(i, [_, v])| {
                    let [x, y] = positions(screen)[i].map(|n| n as f32);
                    let tile = HEIGHTS[i] as f32;
                    [
                        2. * x / w - 1.,
                        1. - 2. * y / h,
                        2. * WIDTH as f32 / w,
                        2. * tile / h,
                        0.,
                        v as f32 / height as f32,
                        1.,
                        tile / height as f32,
                    ]
                })
                .collect()
        };
        Ok(Self { source, partial: layout == Layout::Partial, slots, current: 0, instances })
    }

    pub fn start_atlas(&mut self, partial: bool) {
        self.partial = partial;
        for slot in &mut self.slots {
            slot.history.invalidate();
        }
    }

    pub fn device(&self) -> Result<ID3D11Device> {
        self.source.renderer.device().ok_or_else(|| "no GPUI device".into())
    }

    pub fn view(&self) -> &Option<ID3D11ShaderResourceView> {
        &self.slots[self.current].view
    }

    pub fn write(&mut self, slot: usize, changes: Update) -> Result<()> {
        let dest = &mut self.slots[slot];
        draw(&mut self.source.renderer, &self.source.scenes[changes as usize], |frame| {
            if !self.partial {
                return Ok(frame.write(&dest.texture)?);
            }
            dest.history.repaint(frame.size, &tiles(changes, 1), |damage| {
                let requested = damage.is_some_and(|r| r != Rect::full(frame.size));
                if repaint(frame, &dest.texture, damage)? != requested {
                    return Err("clipped repaint unavailable".into());
                }
                Ok(())
            })
        })?;
        self.current = slot;
        Ok(())
    }
}
