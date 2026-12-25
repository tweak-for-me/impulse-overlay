use demo::Result;
use windows::{
    Win32::Graphics::{
        Direct3D::{
            D3D_FEATURE_LEVEL_11_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
            Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile},
        },
        Direct3D11::*,
        Dxgi::Common::DXGI_FORMAT_R32G32B32A32_FLOAT,
    },
    core::{Interface, PCSTR, s},
};

use super::{Extent, scene::Surface};

fn compile(entry: PCSTR, profile: PCSTR) -> Result<Vec<u8>> {
    let source = include_bytes!("../../../crates/dll/src/draw/quad.hlsl");
    let (mut code, mut error) = (None, None);
    // SAFETY: the source and strings are static. The blobs own their bytes.
    unsafe {
        let status = D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("quad.hlsl"),
            None,
            None,
            entry,
            profile,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut error),
        );
        if let (Err(e), Some(log)) = (&status, error) {
            let bytes = std::slice::from_raw_parts(log.GetBufferPointer().cast(), log.GetBufferSize());
            return Err(format!("{e}: {}", String::from_utf8_lossy(bytes)).into());
        }
        status?;
        let code = code.ok_or("missing shader")?;
        Ok(std::slice::from_raw_parts(code.GetBufferPointer().cast(), code.GetBufferSize()).to_vec())
    }
}

fn buffer(device: &ID3D11Device, bind: D3D11_BIND_FLAG, data: &[f32]) -> Result<ID3D11Buffer> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: size_of_val(data) as u32,
        Usage: D3D11_USAGE_IMMUTABLE,
        BindFlags: bind.0 as u32,
        ..Default::default()
    };
    let data = D3D11_SUBRESOURCE_DATA { pSysMem: data.as_ptr().cast(), ..Default::default() };
    let mut result = None;
    // SAFETY: the slice covers exactly ByteWidth bytes.
    unsafe { device.CreateBuffer(&desc, Some(&data), Some(&mut result))? };
    result.ok_or_else(|| "missing quad buffer".into())
}

pub struct Blend(ID3DDeviceContextState);

impl Blend {
    pub fn new(device: &ID3D11Device, screen: Extent, surfaces: &[Surface]) -> Result<Self> {
        // SAFETY: the overlay's shader profiles require feature level 11.0.
        if unsafe { device.GetFeatureLevel() }.0 < D3D_FEATURE_LEVEL_11_0.0 {
            return Err("the overlay shaders require D3D feature level 11.0 or higher".into());
        }
        let vs = compile(s!("vertex"), s!("vs_5_0"))?;
        let ps = compile(s!("pixel"), s!("ps_5_0"))?;
        let instances: Vec<_> = surfaces.iter().flat_map(|surface| surface.instances.iter().copied()).collect();
        let quads = buffer(device, D3D11_BIND_VERTEX_BUFFER, instances.as_flattened())?;
        let sdr = buffer(device, D3D11_BIND_CONSTANT_BUFFER, &[0.; 4])?;
        let inputs = [(s!("PLACE"), 0), (s!("PART"), 16)].map(|(name, offset)| D3D11_INPUT_ELEMENT_DESC {
            SemanticName: name,
            Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            AlignedByteOffset: offset,
            InputSlotClass: D3D11_INPUT_PER_INSTANCE_DATA,
            InstanceDataStepRate: 1,
            ..Default::default()
        });
        let clamp = D3D11_TEXTURE_ADDRESS_CLAMP;
        let sample = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: clamp,
            AddressV: clamp,
            AddressW: clamp,
            ..Default::default()
        };
        let mut desc = D3D11_BLEND_DESC::default();
        desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let raster = D3D11_RASTERIZER_DESC { FillMode: D3D11_FILL_SOLID, CullMode: D3D11_CULL_NONE, ..Default::default() };
        let [w, h] = screen.map(|n| n as f32);
        let mut state = None;
        let device = device.cast::<ID3D11Device1>()?;
        let (mut vertex, mut pixel, mut layout, mut sampler, mut blend, mut rasterizer) = (None, None, None, None, None, None);
        // SAFETY: the state and its bindings belong to the GPUI session device. Swap back before GPUI renders.
        unsafe {
            device.CreateDeviceContextState(
                0,
                &[device.GetFeatureLevel()],
                D3D11_SDK_VERSION,
                &ID3D11Device1::IID,
                None,
                Some(&mut state),
            )?;
            let state = state.ok_or("no D3D11 context state")?;
            device.CreateInputLayout(&inputs, &vs, Some(&mut layout))?;
            device.CreateVertexShader(&vs, None, Some(&mut vertex))?;
            device.CreatePixelShader(&ps, None, Some(&mut pixel))?;
            device.CreateSamplerState(&sample, Some(&mut sampler))?;
            device.CreateBlendState(&desc, Some(&mut blend))?;
            device.CreateRasterizerState(&raster, Some(&mut rasterizer))?;
            let ctx = device.GetImmediateContext1()?;
            let mut prior = None;
            ctx.SwapDeviceContextState(&state, Some(&mut prior));
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            ctx.IASetInputLayout(layout.as_ref());
            ctx.IASetVertexBuffers(0, 1, Some(&Some(quads)), Some(&(size_of::<[f32; 8]>() as u32)), Some(&0));
            ctx.VSSetShader(vertex.as_ref(), None);
            ctx.PSSetShader(pixel.as_ref(), None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(sdr)]));
            ctx.PSSetSamplers(0, Some(&[sampler]));
            ctx.OMSetBlendState(blend.as_ref(), None, u32::MAX);
            ctx.RSSetState(rasterizer.as_ref());
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: w, Height: h, MaxDepth: 1., ..Default::default() }]));
            ctx.SwapDeviceContextState(prior.as_ref(), None);
            Ok(Self(state))
        }
    }

    pub fn draw(&self, ctx: &ID3D11DeviceContext1, target: &ID3D11RenderTargetView, surfaces: &[Surface]) {
        let mut prior = None;
        // SAFETY: each surface has one view per slot. Instances are contiguous in surface order.
        unsafe {
            ctx.SwapDeviceContextState(&self.0, Some(&mut prior));
            ctx.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
            let mut first = 0;
            for surface in surfaces {
                let count = surface.instances.len() as u32;
                ctx.PSSetShaderResources(0, Some(std::slice::from_ref(surface.view())));
                ctx.DrawInstanced(4, count, 0, first);
                first += count;
            }
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);
            ctx.SwapDeviceContextState(prior.as_ref(), None);
        }
    }
}
