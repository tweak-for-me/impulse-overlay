use super::*;
use crate::game::Game;
use gpui_kit::Backdrop;

fn compare(game: &Game, surface: &mut Surface, scene: &Scene, damage: Rect, clipped: bool) -> Result<()> {
    for i in 0..2 {
        surface.slots[i].history.invalidate();
        let result = draw(&mut surface.source.renderer, scene, |frame| {
            let patch = if i == 0 { damage } else { Rect::full(frame.size) };
            repaint(frame, &surface.slots[i].texture, Some(patch))
        })?;
        if result != (i == 0 && clipped) {
            return Err(format!("wrong fallback for {damage:?}").into());
        }
    }
    if game.pixels(&surface.slots[0].texture)? != game.pixels(&surface.slots[1].texture)? {
        return Err(format!("raw atlas mismatch after {damage:?}").into());
    }
    Ok(())
}

fn check_state(game: &Game, surface: &mut Surface) -> Result<()> {
    let ctx = &game.ctx;
    let desc = D3D11_RASTERIZER_DESC {
        FillMode: D3D11_FILL_WIREFRAME,
        CullMode: D3D11_CULL_NONE,
        ScissorEnable: true.into(),
        ..Default::default()
    };
    let mut wire = None;
    let outside = RECT { left: 1, top: 2, right: 7, bottom: 9 };
    // SAFETY: this is a private session. Restore its rasterizer before drawing the reference.
    unsafe {
        let raster = ctx.RSGetState()?;
        surface.device()?.CreateRasterizerState(&desc, Some(&mut wire))?;
        let wire = wire.ok_or("missing wireframe state")?;
        ctx.RSSetState(&wire);
        ctx.RSSetScissorRects(Some(&[outside]));
        surface.write(0, Update::Split)?;
        surface.slots[2].history.invalidate();
        let scene = &surface.source.scenes[Update::Split as usize];
        let clipped = draw(&mut surface.source.renderer, scene, |frame| {
            let (w, h) = frame.size;
            let full = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
            Ok(frame.write_region(&surface.slots[2].texture, full)?)
        })?;
        if clipped {
            return Err("expected a full repaint".into());
        }
        let mut got = RECT::default();
        let mut count = 1;
        ctx.RSGetScissorRects(&mut count, Some(&mut got));
        if ctx.RSGetState()? != wire || count != 1 || got != outside {
            return Err("scissor leaked into the next draw".into());
        }
        ctx.RSSetState(&raster);
        ctx.RSSetScissorRects(None);
    }
    surface.slots[1].history.invalidate();
    surface.write(1, Update::Split)?;
    let expected = game.pixels(&surface.slots[1].texture)?;
    if game.pixels(&surface.slots[0].texture)? != expected || game.pixels(&surface.slots[2].texture)? != expected {
        return Err("clipped or fallback draw inherited wireframe or missed a stale widget".into());
    }
    Ok(())
}

fn check_mirrors(game: &Game, surface: &mut Surface, scene: &Scene) -> Result<()> {
    use windows::Win32::Foundation::HANDLE;

    surface.slots[0].history.invalidate();
    draw(&mut surface.source.renderer, scene, |frame| Ok(frame.write(&surface.slots[0].texture)?))?;
    let expected = game.pixels(&surface.slots[0].texture)?;
    let device = surface.device()?;
    let crop = |x, y, w, h| Bounds::new(point(DevicePixels(x), DevicePixels(y)), size(DevicePixels(w), DevicePixels(h)));
    let mut crops =
        tiles(Update::Static, 0).map(|Tile { bounds: Rect(l, t, r, b), .. }| crop(l as i32, t as i32, (r - l) as i32, (b - t) as i32));
    crops[1].origin.x.0 += 17;
    crops[1].size.width.0 -= 17;
    let height = HEIGHTS.iter().sum::<u32>() as i32;
    let invalid = [crop(0, 0, 2, 3), crop(0, height - 1, 2, 2)];
    let mut last = Vec::new();
    for regions in [&crops[..], &crops, &invalid, &crops, &[]] {
        let mut frames = Vec::new();
        surface.source.renderer.draw_regions(scene, WindowBackgroundAppearance::Transparent, regions, false, &mut frames)?;
        if regions == invalid {
            if !frames.is_empty() {
                return Err("partial batch published after invalid crop".into());
            }
            continue;
        }
        if frames.len() != regions.len().max(1) || (frames.len() > 1 && !last.is_empty() && frames != last) {
            return Err("missing or unstable shared handles".into());
        }
        for (at, frame) in frames.iter().enumerate() {
            let area = regions.get(at).copied().unwrap_or_else(|| crop(0, 0, WIDTH as i32, height));
            let (x, y) = (area.origin.x.0 as usize, area.origin.y.0 as usize);
            let (w, h) = (area.size.width.0 as u32, area.size.height.0 as u32);
            if (frame.width, frame.height) != (w, h) {
                return Err("wrong mirror extent".into());
            }
            let mut image = None;
            // SAFETY: the renderer still owns this KMT texture on the same device.
            unsafe { device.OpenSharedResource(HANDLE(frame.handle as _), &mut image)? };
            let pixels = game.pixels(&image.ok_or("missing shared texture")?)?;
            if pixels.len() != (w * h) as usize {
                return Err("wrong shared texture size".into());
            }
            for (row, actual) in pixels.chunks_exact(w as usize).enumerate() {
                let start = (y + row) * WIDTH as usize + x;
                if actual != &expected[start..start + actual.len()] {
                    return Err(format!("mirror {at} row {row} differs from full draw").into());
                }
            }
        }
        last = frames;
    }
    let mut held = None;
    // SAFETY: retain the consumer's view of the whole frame through a registration change.
    unsafe { device.OpenSharedResource(HANDLE(last[0].handle as _), &mut held)? };
    let held = held.ok_or("missing previous mirror")?;
    let renderer = &mut surface.source.renderer;
    renderer.set_mirroring(true);
    renderer.draw(&Scene::default(), WindowBackgroundAppearance::Transparent)?;
    let replacement = renderer.take_mirrored().ok_or("missing legacy mirror")?;
    if replacement == last[0] || game.pixels(&held)? != expected {
        return Err("legacy output overwrote retired frame".into());
    }
    renderer.set_mirroring(false);
    for shrink in [false, true] {
        if shrink {
            renderer.resize(size(DevicePixels(WIDTH as i32), DevicePixels(height - 1)));
        }
        let mut frames = Vec::new();
        renderer.draw_regions(scene, WindowBackgroundAppearance::Transparent, &crops, false, &mut frames)?;
        if frames.is_empty() != shrink {
            return Err("crop validation did not follow resize".into());
        }
    }
    println!("KMT: whole frame, crops, stable handles, invalid batch, replacement and resize checked");
    Ok(())
}

pub fn verify_damage(session: &D3D11Session) -> Result<()> {
    let screen = [1920, 1080];
    let mut surface = Surface::new(session, Layout::Partial, screen, 0)?;
    let (extent, mut widgets) = widgets(Layout::Atlas, screen, 0);
    let game = Game::new(&surface.device()?, extent)?;
    // Retire three different snapshots together. Slot 0 misses both intervening writes.
    for (i, update) in [Update::Static, Update::Bar, Update::Map].into_iter().enumerate() {
        surface.write(i, update)?;
    }
    game.drain()?;
    check_state(&game, &mut surface)?;
    surface.write(0, Update::Split)?;
    let split = paint(&widgets, Update::Split);
    let panel = tiles(Update::Static, 0)[1].bounds;
    compare(&game, &mut surface, &split, panel, true)?;
    widgets.remove(1);
    compare(&game, &mut surface, &paint(&widgets, Update::Split), panel, true)?;
    compare(&game, &mut surface, &split, panel, true)?;

    let mut blur = paint(&widgets, Update::Map);
    let px = ScaledPixels;
    let bounds = Bounds::new(point(px(12.), px(252.)), size(px(292.), px(76.)));
    blur.insert_primitive(Backdrop {
        order: 0,
        blur_radius: px(6.),
        saturation: 1.,
        refraction: px(0.),
        rim: 0.,
        rim_width: px(0.),
        opacity: 1.,
        bounds,
        reach: bounds,
        corner_radii: Default::default(),
        content_mask: ContentMask { bounds },
        nose: Default::default(),
    });
    blur.finish();
    compare(&game, &mut surface, &blur, panel, false)?;
    compare(&game, &mut surface, &split, Rect(0, 0, WIDTH + 1, 4), false)?;
    check_mirrors(&game, &mut surface, &split)?;
    println!("raw BGRA: stale slots, removal, backdrop and fallback match full writes");
    Ok(())
}
