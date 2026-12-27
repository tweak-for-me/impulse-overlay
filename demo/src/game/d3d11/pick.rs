//! A real depth-only pass, with the depth of something else beside it.

use windows::{
    Win32::Graphics::{
        Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
        Direct3D11::*,
        Dxgi::{Common::*, DXGI_PRESENT},
    },
    core::{Interface, s},
};

use super::Game;
use crate::{
    Result,
    game::{
        CLEAR, FIXED, HWND, TARGET,
        pick::{Mode, Walk, square},
        shader,
    },
};

pub fn run(window: HWND, mut walk: Walk, mode: &Mode) -> Result<()> {
    let game = Game::new(window, false)?;
    let (device, context) = (&game.device, &game.context);
    let (width, height) = mode.texture();
    let code = shader::compile(include_str!("pick.hlsl"), s!("vertex"), s!("vs_5_0"))?;
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: if mode.copied { DXGI_FORMAT_D32_FLOAT } else { DXGI_FORMAT_R32_TYPELESS },
        SampleDesc: DXGI_SAMPLE_DESC { Count: mode.samples, Quality: 0 },
        BindFlags: D3D11_BIND_DEPTH_STENCIL.0 as u32 | if mode.copied { 0 } else { D3D11_BIND_SHADER_RESOURCE.0 as u32 },
        ..Default::default()
    };
    let kind = if mode.samples > 1 { D3D11_DSV_DIMENSION_TEXTURE2DMS } else { D3D11_DSV_DIMENSION_TEXTURE2D };
    let dsv = D3D11_DEPTH_STENCIL_VIEW_DESC { Format: DXGI_FORMAT_D32_FLOAT, ViewDimension: kind, ..Default::default() };
    let cb = D3D11_BUFFER_DESC { ByteWidth: 80, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
    // Upside down the triangle shows its back.
    let sides =
        D3D11_RASTERIZER_DESC { FillMode: D3D11_FILL_SOLID, CullMode: D3D11_CULL_NONE, DepthClipEnable: true.into(), ..Default::default() };
    let (mut target, mut vertex, mut constants, mut raster) = (None, None, None, None);
    // SAFETY: a single thread owns the context. The window and both targets stay the same size.
    unsafe {
        let buffer: ID3D11Texture2D = game.chain.GetBuffer(0)?;
        device.CreateRenderTargetView(&buffer, None, Some(&mut target))?;
        let make = || -> Result<ID3D11DepthStencilView> {
            let (mut texture, mut depth) = (None, None);
            device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            device.CreateDepthStencilView(&texture.ok_or("no depth texture")?, Some(&dsv), Some(&mut depth))?;
            depth.ok_or_else(|| "no depth view".into())
        };
        let (depth, other) = (make()?, make()?);
        device.CreateVertexShader(shader::bytes(&code), None, Some(&mut vertex))?;
        device.CreateBuffer(&cb, None, Some(&mut constants))?;
        device.CreateRasterizerState(&sides, Some(&mut raster))?;
        let target = target.ok_or("no back buffer view")?;
        let constants = constants.ok_or("no camera buffer")?;
        let clear: ID3D11DeviceContext1 = context.cast()?;
        context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        context.VSSetShader(vertex.as_ref(), None);
        context.RSSetState(raster.as_ref());
        context.VSSetConstantBuffers(0, Some(&[Some(constants.clone())]));
        let look = |(width, height): (u32, u32)| {
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: width as f32,
                Height: height as f32,
                MaxDepth: 1.,
                ..Default::default()
            }]));
        };
        let bind = |view: &ID3D11DepthStencilView| context.OMSetRenderTargets(None, view);
        let erase = |view: &ID3D11DepthStencilView, value| context.ClearDepthStencilView(view, D3D11_CLEAR_DEPTH.0, value, 0);
        while let Some(camera) = walk.step() {
            look(mode.view());
            context.UpdateSubresource(&constants, 0, None, camera.as_ptr().cast(), 0, 0);
            erase(&other, 0.25);
            (0..2).for_each(|_| bind(&other));
            erase(&other, 1.);
            erase(&depth, 1.);
            (0..3).for_each(|_| bind(&depth));
            context.Draw(3, 0);
            if mode.cleared {
                context.OMSetRenderTargets(None, None);
                erase(&depth, 1.);
            }
            look(FIXED);
            context.ClearRenderTargetView(&target, &CLEAR);
            clear.ClearView(&target, &TARGET, Some(&[square()]));
            game.chain.Present(1, DXGI_PRESENT(0)).ok()?;
        }
    }
    Ok(())
}
