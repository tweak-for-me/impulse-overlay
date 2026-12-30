//! The bodies of a frame, with their icons from the picture set for the rectangles over them.

use protocol::{Code, Shader};
use windows::Win32::Graphics::{Direct3D12::*, Dxgi::Common::DXGI_FORMAT};

use super::{buffer, mapped, pipeline};
use crate::{
    draw::{
        body::{Body, INPUTS, Upload, code},
        scene::Scene,
        turns::TURNS,
    },
    error::Result,
};

pub struct Bodies {
    pipeline: ID3D12PipelineState,
    /// Mapped for good, one for each turn.
    uploads: ID3D12Resource,
    uploads_at: *mut Upload,
}

impl Bodies {
    pub fn new(device: &ID3D12Device, root: &ID3D12RootSignature, format: DXGI_FORMAT, shader: Option<&Shader>) -> Result<Self> {
        let code = [code(shader, Code::Vertex5)?, code(shader, Code::Pixel5)?];
        let size = (TURNS * size_of::<Upload>()) as u64;
        let uploads = buffer(device, D3D12_HEAP_TYPE_UPLOAD, size, D3D12_RESOURCE_STATE_GENERIC_READ)?;
        let pipeline = pipeline(device, root, format, code, &INPUTS)?;
        Ok(Self { pipeline, uploads_at: mapped(&uploads)?, uploads })
    }

    /// Leaves its own pipeline and vertices set.
    ///
    /// # Safety
    /// The GPU is done with this turn, `list` is of it, with the root signature and the picture set.
    pub unsafe fn draw(&self, list: &ID3D12GraphicsCommandList, turn: usize, scene: &Scene, count: usize) {
        // SAFETY: the caller's; the buffer holds an upload for each turn.
        unsafe {
            Upload::fill(self.uploads_at.add(turn), scene);
            let at = self.uploads.GetGPUVirtualAddress() + (turn * size_of::<Upload>()) as u64;
            list.SetPipelineState(&self.pipeline);
            list.SetGraphicsRootConstantBufferView(2, at);
            let bodies = D3D12_VERTEX_BUFFER_VIEW {
                BufferLocation: at + Upload::BODIES,
                SizeInBytes: (count * size_of::<Body>()) as u32,
                StrideInBytes: size_of::<Body>() as u32,
            };
            list.IASetVertexBuffers(0, Some(&[bodies]));
            list.DrawInstanced(4, count as u32, 0, 0);
        }
    }
}
