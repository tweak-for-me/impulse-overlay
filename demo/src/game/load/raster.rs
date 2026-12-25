//! A stand-in for a game's pixel work: one fullscreen triangle whose pixel shader is a long dependent chain of float math.
//! Compiled when the demo runs, which a stand-in can afford.

use std::mem::transmute_copy;

use windows::{
    Win32::Graphics::{
        Direct3D::{
            D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
            Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile},
            ID3DBlob,
        },
        Direct3D12::*,
        Dxgi::DXGI_SWAP_CHAIN_DESC1,
    },
    core::{PCSTR, s},
};

use crate::Result;

const SOURCE: &str = include_str!("raster.hlsl");

pub(super) struct Raster {
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
}

impl Raster {
    pub(super) fn new(device: &ID3D12Device, chain: &DXGI_SWAP_CHAIN_DESC1) -> Result<Self> {
        let vertex = compile(s!("vertex"), s!("vs_5_0"))?;
        let pixel = compile(s!("pixel"), s!("ps_5_0"))?;
        let (vertex, pixel) = (bytes(&vertex), bytes(&pixel));
        let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() };
        // SAFETY: the root signature is part of the vertex code.
        let root: ID3D12RootSignature = unsafe { device.CreateRootSignature(0, vertex)? };
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            // SAFETY: a borrowed pointer: the description does not release it.
            pRootSignature: unsafe { transmute_copy(&root) },
            VS: code(vertex),
            PS: code(pixel),
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            SampleDesc: chain.SampleDesc,
            ..Default::default()
        };
        desc.RTVFormats[0] = chain.Format;
        desc.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
        // SAFETY: the description and the code live through the call.
        let pipeline = unsafe { device.CreateGraphicsPipelineState(&desc)? };
        Ok(Self { root, pipeline })
    }

    pub(super) fn record(&self, list: &ID3D12GraphicsCommandList, constants: [u32; 4]) {
        let [_, width, height, _] = constants;
        // SAFETY: the constants are copied by the call.
        unsafe {
            list.SetGraphicsRootSignature(&self.root);
            list.SetPipelineState(&self.pipeline);
            list.SetGraphicsRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
            list.RSSetViewports(&[D3D12_VIEWPORT { Width: width as f32, Height: height as f32, MaxDepth: 1.0, ..Default::default() }]);
            list.RSSetScissorRects(&[windows::Win32::Foundation::RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 }]);
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            list.DrawInstanced(3, 1, 0, 0);
        }
    }
}

pub(super) fn compile(entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    let (mut code, mut errors) = (None, None);
    // SAFETY: the pointers are to live data for the length of the call.
    let result = unsafe {
        D3DCompile(
            SOURCE.as_ptr().cast(),
            SOURCE.len(),
            s!("raster.hlsl"),
            None,
            None,
            entry,
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    match (result, code) {
        (Ok(()), Some(code)) => Ok(code),
        (result, _) => {
            let text = errors.as_ref().map(|errors| String::from_utf8_lossy(bytes(errors)).into_owned()).unwrap_or_default();
            Err(format!("raster.hlsl: {result:?} {text}").into())
        }
    }
}

pub(super) fn bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: a blob's pointer and size describe its own memory.
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
}
