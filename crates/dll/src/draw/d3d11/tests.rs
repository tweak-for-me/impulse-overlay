//! Read back the production pixel shader on WARP, even on a desktop without an HDR display.

use super::*;
use windows::Win32::{
    Foundation::HMODULE,
    Graphics::{Direct3D::D3D_DRIVER_TYPE_WARP, Dxgi::Common::DXGI_SAMPLE_DESC},
};

#[test]
fn paper_white_and_premultiplied_alpha() -> Result<()> {
    paint(D3D11_CREATE_DEVICE_FLAG(0))
}

#[test]
fn a_game_that_promised_one_thread_is_drawn_into() -> Result<()> {
    paint(D3D11_CREATE_DEVICE_SINGLETHREADED)
}

fn paint(flags: D3D11_CREATE_DEVICE_FLAG) -> Result<()> {
    let mut device = None;
    // SAFETY: private software device, single-sampled textures of one row and four pixels.
    unsafe {
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, None)?;
        let device = device.ok_or_else(Error::empty)?;
        let mut renderer = Renderer::new(device.clone())?;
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
        context.UpdateSubresource(&input, 0, None, pixels.as_ptr().cast(), 64, 0);
        let mut data = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&renderer.quads, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut data))?;
        data.pData.cast::<Quad>().write(Quad { place: [-1., 1., 2., 2.], part: [0., 0., 1., 1.] });
        context.Unmap(&renderer.quads, 0);
        let mut draw = |transfer, white: f32| -> Result<[[f32; 4]; 4]> {
            renderer.colour(Output([transfer, white.to_bits(), 0, 0]));
            renderer.in_own_state(|context| {
                context.ClearRenderTargetView(&view, &[0.; 4]);
                context.OMSetRenderTargets(Some(&[Some(view.clone())]), None);
                context.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: 4., Height: 1., MaxDepth: 1., ..Default::default() }]));
                context.PSSetShaderResources(0, Some(&[picture.clone()]));
                context.DrawInstanced(4, 1, 0, 0);
                context.OMSetRenderTargets(None, None);
            });
            context.CopyResource(&staging, &target);
            context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut data))?;
            let result = data.pData.cast::<[[f32; 4]; 4]>().read_unaligned();
            context.Unmap(&staging, 0);
            Ok(result)
        };
        let near = |value: f32, expected: f32| assert!((value - expected).abs() < 0.0005, "{value} != {expected}");
        let [white, grey, clear, red] = draw(1, 203.)?;
        near(white[0], 203. / 80.);
        near(grey[1], 0.214041 * 203. / 80. * 0.5);
        near(grey[3], 0.5);
        assert_eq!(clear, [0.; 4]);
        near(red[1], 0.);
        let [white, grey, clear, red] = draw(2, 203.)?;
        near(white[0], 0.580689);
        near(grey[3], 0.5);
        assert_eq!(clear, [0.; 4]);
        assert!(red[0] > red[1] && red[1] > red[2] && red[2] > 0.);
        near(draw(2, 100.)?[0][0], 0.508078);
        assert_eq!(draw(0, 0.)?, pixels);
    }
    Ok(())
}
