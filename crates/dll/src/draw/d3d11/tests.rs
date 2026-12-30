//! Read back the production pixel shader on WARP, even on a desktop without an HDR display.

use std::ffi::c_void;

use super::*;
use windows::Win32::{
    Foundation::HMODULE,
    Graphics::{Direct3D::*, Dxgi::Common::DXGI_SAMPLE_DESC},
    System::LibraryLoader::{GetProcAddress, LoadLibraryW},
};
use windows::core::{HRESULT, IUnknown, s, w};

#[test]
fn paper_white_and_premultiplied_alpha() -> Result<()> {
    paint(&device(D3D11_CREATE_DEVICE_FLAG(0), None)?)
}

#[test]
fn a_game_that_promised_one_thread_is_drawn_into() -> Result<()> {
    paint(&device(D3D11_CREATE_DEVICE_SINGLETHREADED, None)?)
}

#[test]
fn a_device_of_level_10_is_drawn_into() -> Result<()> {
    paint(&device(D3D11_CREATE_DEVICE_FLAG(0), Some(&[D3D_FEATURE_LEVEL_10_0]))?)
}

#[test]
fn a_direct3d_10_game_is_drawn_into() -> Result<()> {
    type Create = unsafe extern "system" fn(*mut c_void, i32, HMODULE, u32, D3D_FEATURE_LEVEL, u32, *mut *mut c_void) -> HRESULT;
    const WARP: i32 = 5;
    const SDK: u32 = 0x20;
    let mut device: Option<IUnknown> = None;
    // SAFETY: the function has the type its name says.
    unsafe {
        let module = LoadLibraryW(w!("d3d10_1.dll"))?;
        let create: Create = std::mem::transmute(GetProcAddress(module, s!("D3D10CreateDevice1")).ok_or_else(Error::from_thread)?);
        let (null, level) = (std::ptr::null_mut(), D3D_FEATURE_LEVEL_10_0);
        create(null, WARP, HMODULE::default(), 0, level, SDK, (&raw mut device).cast()).ok()?;
    }
    paint(&device.ok_or_else(Error::empty)?.cast()?)
}

#[test]
fn a_shader_the_driver_refuses_costs_only_the_bodies() -> Result<()> {
    let device = device(D3D11_CREATE_DEVICE_FLAG(0), None)?;
    for shader in [None, Some(&Shader::pack([&[1; 64]; 5])), Some(&Shader::from(vec![9; 3]))] {
        assert!(Renderer::new(device.clone(), shader)?.bodies.is_err());
    }
    Ok(())
}

fn device(flags: D3D11_CREATE_DEVICE_FLAG, levels: Option<&[D3D_FEATURE_LEVEL]>) -> Result<ID3D11Device> {
    let (kind, none, mut device) = (D3D_DRIVER_TYPE_WARP, HMODULE::default(), None);
    // SAFETY: a private software device.
    unsafe { D3D11CreateDevice(None, kind, none, flags, levels, D3D11_SDK_VERSION, Some(&mut device), None, None)? };
    device.ok_or_else(Error::empty)
}

fn paint(device: &ID3D11Device) -> Result<()> {
    // SAFETY: single-sampled textures of one row and four pixels.
    unsafe {
        let renderer = Renderer::new(device.clone(), Some(&crate::draw::body::sample()?))?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        let make = |desc| {
            let mut texture = None;
            device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            texture.ok_or_else(Error::empty)
        };
        let input = make(D3D11_TEXTURE2D_DESC { BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, ..desc })?;
        let target = make(D3D11_TEXTURE2D_DESC { BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32, ..desc })?;
        let staging = make(D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..desc })?;
        let (mut picture, mut view) = (None, None);
        device.CreateShaderResourceView(&input, None, Some(&mut picture))?;
        device.CreateRenderTargetView(&target, None, Some(&mut view))?;
        let view = view.ok_or_else(Error::empty)?;
        let pixels = [[1f32; 4], [0.25, 0.25, 0.25, 0.5], [0.; 4], [1., 0., 0., 1.]];
        let context = renderer.context.clone();
        // The game's own state may be of Direct3D 10: nothing is copied there.
        renderer.in_own_state(|context| context.UpdateSubresource(&input, 0, None, pixels.as_ptr().cast(), 64, 0));
        let mut data = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&renderer.quads, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut data))?;
        let whole = Quad { place: [-1., 1., 2., 2.], part: [0., 0., 1., 1.], tint: [1.; 4] };
        data.pData.cast::<[Quad; 2]>().write([whole, Quad { tint: [0.5; 4], ..whole }]);
        context.Unmap(&renderer.quads, 0);
        let mut shown = |act: &dyn Fn(&ID3D11DeviceContext1), transfer, white: f32| -> Result<[[f32; 4]; 4]> {
            renderer.in_own_state(|context| {
                renderer.colour(Output([transfer, white.to_bits(), 0, 0]));
                context.ClearRenderTargetView(&view, &[0.; 4]);
                context.OMSetRenderTargets(Some(&[Some(view.clone())]), None);
                context.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: 4., Height: 1., MaxDepth: 1., ..Default::default() }]));
                context.PSSetShaderResources(0, Some(&[picture.clone()]));
                act(context);
                context.OMSetRenderTargets(None, None);
                context.CopyResource(&staging, &target);
            });
            context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut data))?;
            let result = data.pData.cast::<[[f32; 4]; 4]>().read_unaligned();
            context.Unmap(&staging, 0);
            Ok(result)
        };
        bodies(&renderer, &mut shown)?;
        let mut draw = |quad, transfer, white| shown(&|context| context.DrawInstanced(4, 1, 0, quad), transfer, white);
        let near = |value: f32, expected: f32| assert!((value - expected).abs() < 0.0005, "{value} != {expected}");
        let [white, grey, clear, red] = draw(0, 1, 203.)?;
        near(white[0], 203. / 80.);
        near(grey[1], 0.214041 * 203. / 80. * 0.5);
        near(grey[3], 0.5);
        assert_eq!(clear, [0.; 4]);
        near(red[1], 0.);
        let [white, grey, clear, red] = draw(0, 2, 203.)?;
        near(white[0], 0.580689);
        near(grey[3], 0.5);
        assert_eq!(clear, [0.; 4]);
        assert!(red[0] > red[1] && red[1] > red[2] && red[2] > 0.);
        near(draw(0, 2, 100.)?[0][0], 0.508078);
        assert_eq!(draw(0, 0, 0.)?, pixels);
        assert_eq!(draw(1, 0, 0.)?, pixels.map(|pixel| pixel.map(|value| value / 2.)));
        near(draw(1, 1, 203.)?[0][0], 203. / 80. / 2.);
    }
    Ok(())
}

type Shown<'a> = dyn FnMut(&dyn Fn(&ID3D11DeviceContext1), u32, f32) -> Result<[[f32; 4]; 4]> + 'a;

/// In the second pixel, once with more colour than alpha.
fn bodies(renderer: &Renderer, shown: &mut Shown) -> Result<()> {
    use crate::draw::body::{Body, Stage};

    let bodies = renderer.bodies.as_ref().unwrap_or_else(|why| panic!("{why}"));
    let axis = |i| std::array::from_fn(|j| f32::from(u8::from(i == j)));
    let stage =
        Stage { right: axis(0), up: axis(1), forward: [0., 0., -1., 0.], upward: axis(1), frame: [400., 400., 0., 0.], ..Stage::default() };
    let linear = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    for much in [0.5, 0.9] {
        let body = Body { at: [-0.75, 0., -3., 1.], place: [0., 0., 0., 1.], sprite: [0., 0., 1., 1.], own: [1., 0.5, 0.25, 1.] };
        let mut seen = |transfer| -> Result<[f32; 4]> {
            let mut scene = Scene::default();
            (scene.output, scene.stage) = (Output([transfer, 80f32.to_bits(), 0, 0]), stage);
            scene.stage.numbers[0] = much;
            scene.bodies.push(body);
            bodies.fill(&renderer.context, &scene)?;
            Ok(shown(&|context| bodies.draw(context, 1), transfer, 80.)?[1])
        };
        let (plain, bright) = (seen(0)?, seen(1)?);
        assert!(plain[0] > 0.2 && plain[0] > plain[1] && plain[1] > plain[2], "{plain:?}");
        assert_eq!([plain[0], plain[3], bright[3]], [much, 0.5, 0.5]);
        let much = plain.into_iter().fold(0., f32::max);
        for i in 0..3 {
            let expected = linear(plain[i] / much) * much;
            assert!((bright[i] - expected).abs() < 0.002, "{plain:?} became {bright:?}, not {expected}");
        }
    }
    renderer.in_own_state(|context| renderer.shaders.set(context));
    Ok(())
}
