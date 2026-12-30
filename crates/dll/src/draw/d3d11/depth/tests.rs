use std::time::{Duration, Instant};

use windows::Win32::{
    Foundation::HMODULE,
    Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_WARP},
};

use super::*;
use crate::draw::depth::turn;

const SIZE: [u32; 2] = [16, 12];
const FORMATS: [(DXGI_FORMAT, DXGI_FORMAT); 4] = [
    (DXGI_FORMAT_D16_UNORM, DXGI_FORMAT_R16_TYPELESS),
    (DXGI_FORMAT_D24_UNORM_S8_UINT, DXGI_FORMAT_R24G8_TYPELESS),
    (DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_R32_TYPELESS),
    (DXGI_FORMAT_D32_FLOAT_S8X24_UINT, DXGI_FORMAT_R32G8X24_TYPELESS),
];

fn of(driver: D3D_DRIVER_TYPE, flags: D3D11_CREATE_DEVICE_FLAG) -> Result<Renderer> {
    let mut device = None;
    // SAFETY: the test owns the device and its context.
    unsafe { D3D11CreateDevice(None, driver, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, None)? };
    Renderer::new(device.ok_or_else(Error::empty)?, None)
}

/// The debug layer is not on every machine.
fn checked() -> Result<Renderer> {
    of(D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_DEBUG).or_else(|_| of(D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_FLAG(0)))
}

fn depth(renderer: &Renderer, size: [u32; 2], format: DXGI_FORMAT, base: Option<DXGI_FORMAT>) -> Result<ID3D11DepthStencilView> {
    depth_of(1, renderer, size, format, base)
}

fn depth_of(
    samples: u32,
    renderer: &Renderer,
    [width, height]: [u32; 2],
    format: DXGI_FORMAT,
    base: Option<DXGI_FORMAT>,
) -> Result<ID3D11DepthStencilView> {
    let flags = D3D11_BIND_DEPTH_STENCIL.0 | base.map_or(0, |_| D3D11_BIND_SHADER_RESOURCE.0);
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: samples, Quality: 0 },
        Format: base.unwrap_or(format),
        BindFlags: flags as u32,
        ..Default::default()
    };
    let image = texture(&renderer.device, desc)?;
    let kind = if samples > 1 { D3D11_DSV_DIMENSION_TEXTURE2DMS } else { D3D11_DSV_DIMENSION_TEXTURE2D };
    let desc = D3D11_DEPTH_STENCIL_VIEW_DESC { Format: format, ViewDimension: kind, ..Default::default() };
    let mut view = None;
    // SAFETY: a view of the whole texture.
    unsafe { renderer.device.CreateDepthStencilView(&image, Some(&desc), Some(&mut view))? };
    view.ok_or_else(Error::empty)
}

/// A frame of the game as its hooks tell it: what it clears a texture to, then its binds.
struct Pass<'a>(&'a ID3D11DepthStencilView, f32, u32);

fn frame(renderer: &mut Renderer, passes: &[Pass]) -> Result<Option<String>> {
    let context = renderer.context.clone();
    let mut picker = Picker::new(renderer)?;
    picker.click = Click::new(SIZE, [1, 1]).ok_or_else(Error::empty)?.asking(vec![[2, 1]; POINTS]);
    for Pass(view, value, binds) in passes {
        picker.see(view, true);
        // SAFETY: the test owns the context and the view.
        unsafe { context.ClearDepthStencilView(*view, D3D11_CLEAR_DEPTH.0, *value, 0) };
        (0..*binds).for_each(|_| _ = picker.see(view, false));
    }
    *PICKER.get() = Some(picker);
    renderer.close_depth()
}

fn read(renderer: &mut Renderer) -> Result<f32> {
    // SAFETY: only the test uses this context.
    unsafe { renderer.context.Flush() };
    let since = Instant::now();
    loop {
        if let Some(sample) = renderer.read_depth()? {
            // All of the texture has one depth, and the net is on it.
            let all = || sample.net.iter().chain(sample.points.iter().map(|(_, depth)| depth));
            assert!(sample.net.len() >= 48 && sample.points.len() == POINTS && all().all(|&value| value == sample.depth), "{sample:?}");
            return Ok(sample.depth);
        }
        assert!(since.elapsed() < Duration::from_secs(1));
        std::thread::yield_now();
    }
}

#[test]
fn the_hooked_methods_are_those_the_game_calls() -> Result<()> {
    // The debug layer has methods of its own.
    let renderer = of(D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_FLAG(0))?;
    let context = &renderer.context;
    hooks::settle(context);
    let usual = hooks::methods(context);
    // As another overlay does right before our Present.
    renderer.in_own_state(|_| {});
    assert_ne!(hooks::methods(context), usual);
    hooks::settle(context);
    assert_eq!(hooks::methods(context), usual);
    Ok(())
}

#[test]
fn the_most_bound_texture_is_read_before_its_clear() -> Result<()> {
    let _turn = turn();
    let mut renderer = checked()?;
    let [scene, other, half, square] = [SIZE, SIZE, [8, 6], [12, 12]].map(|size| depth(&renderer, size, DXGI_FORMAT_D32_FLOAT, None));
    let (scene, other, half, square) = (scene?, other?, half?, square?);
    let scene_first = [Pass(&other, 0.5, 2), Pass(&scene, 0.25, 3), Pass(&other, 0.75, 1), Pass(&square, 0.125, 9), Pass(&scene, 1., 1)];
    assert_eq!(frame(&mut renderer, &scene_first)?, None);
    assert_eq!(read(&mut renderer)?, 0.25);
    // Never cleared after, and half the screen: an upscaler's.
    assert_eq!(frame(&mut renderer, &[Pass(&scene, 0.25, 1), Pass(&half, 0.625, 2)])?, None);
    assert_eq!(read(&mut renderer)?, 0.625);
    let why = frame(&mut renderer, &[Pass(&square, 0.5, 4)])?;
    assert_eq!(why.as_deref(), Some("no depth of a 16x12 screen, seen: 12x12x1"));
    Ok(())
}

#[test]
fn every_format_gives_its_depth_and_leaves_the_games_state() -> Result<()> {
    let _turn = turn();
    let mut renderer = checked()?;
    let context = renderer.context.clone();
    let bases = FORMATS.into_iter().flat_map(|(format, base)| [(format, Some(base)), (format, None)]);
    for (samples, (format, base)) in [1, 4].into_iter().flat_map(|samples| bases.clone().map(move |one| (samples, one))) {
        let view = depth_of(samples, &renderer, SIZE, format, base)?;
        // SAFETY: the test owns the context.
        unsafe { context.OMSetRenderTargets(None, &view) };
        assert_eq!(frame(&mut renderer, &[Pass(&view, 0.4, 1)])?, None);
        let value = read(&mut renderer)?;
        assert!((value - 0.4).abs() < 0.00002, "{format:?} {base:?} x{samples}: {value}");
        let (mut bound, mut shader) = (None, None);
        // SAFETY: the same.
        unsafe {
            context.OMGetRenderTargets(None, Some(&mut bound));
            context.CSGetShader(&mut shader, None, None);
        }
        assert_eq!(bound.as_ref(), Some(&view));
        assert!(shader.is_none());
    }
    let Ok(queue) = renderer.device.cast::<ID3D11InfoQueue>() else { return Ok(()) };
    // SAFETY: the queue is of the test's device, the storage larger than any message.
    unsafe {
        for index in 0..queue.GetNumStoredMessages() {
            let mut storage = [0u64; 512];
            let message = storage.as_mut_ptr().cast::<D3D11_MESSAGE>();
            queue.GetMessage(index, Some(message), &mut size_of_val(&storage))?;
            let text = std::ffi::CStr::from_ptr((*message).pDescription.cast());
            assert!((*message).Severity.0 > D3D11_MESSAGE_SEVERITY_WARNING.0, "{text:?}");
        }
    }
    Ok(())
}
