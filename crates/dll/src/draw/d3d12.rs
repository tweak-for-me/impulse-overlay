//! Direct3D 12: a command list of ours on the queue the swap chain presents from.

mod bodies;
mod depth;
mod queue;

use std::mem::{ManuallyDrop, transmute_copy};

use protocol::Shader;
use windows::{
    Win32::{
        Foundation::{CloseHandle, GENERIC_ALL, HANDLE, RECT},
        Graphics::{
            Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
            Direct3D12::*,
            Dxgi::{
                Common::{DXGI_FORMAT, DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_SAMPLE_DESC},
                IDXGISwapChain, IDXGISwapChain3,
            },
        },
    },
    core::Interface,
};

use super::{
    pixels::Reads,
    quad::{INPUT, INPUTS, MAX_QUADS, PIXEL, Quad, VERTEX},
    scene::{Batch, Scene, texture_names},
    turns::{PLACES, Surfaces, TURNS, Turns},
};
use crate::error::{Error, Result};

pub struct Renderer {
    device: ID3D12Device,
    queues: queue::Queues,
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
    pub(super) bodies: Result<bodies::Bodies>,
    /// Of the back buffer.
    format: DXGI_FORMAT,
    targets: ID3D12DescriptorHeap,
    pictures: ID3D12DescriptorHeap,
    /// Of the heap's start and of a place in it, which do not change.
    pictures_at: D3D12_GPU_DESCRIPTOR_HANDLE,
    stride: usize,
    /// Mapped for good, `MAX_QUADS` for each turn.
    _quads: ID3D12Resource,
    quads_at: *mut Quad,
    /// Of the buffer's start.
    quads_gpu: u64,
    list: ID3D12GraphicsCommandList,
    lists: [Turn; TURNS],
    turns: Turns,
    surfaces: Surfaces<Textures>,
}

type Textures = [Option<ID3D12Resource>; protocol::SLOTS as usize];

// SAFETY: D3D12 objects are free-threaded, an event serves any thread.
unsafe impl Send for Renderer {}

/// A fence for each: the buffers may have queues of their own, whose signals come in any order.
struct Turn {
    allocator: ID3D12CommandAllocator,
    fence: ID3D12Fence,
}

impl Renderer {
    /// Off the game's thread: discovering the queue layout and compiling the pipeline can both block.
    pub fn new(device: ID3D12Device, format: DXGI_FORMAT, shader: Option<&Shader>) -> Result<Self> {
        let queues = queue::Queues::new(&device)?;
        let heap = |kind, count, flags| D3D12_DESCRIPTOR_HEAP_DESC { Type: kind, NumDescriptors: count, Flags: flags, NodeMask: 0 };
        // SAFETY: live objects of one device.
        unsafe {
            let mut lists = Vec::with_capacity(TURNS);
            for _ in 0..TURNS {
                let allocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
                lists.push(Turn { allocator, fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)? });
            }
            let lists: [_; TURNS] = lists.try_into().map_err(|_| Error::empty())?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &lists[0].allocator, None::<&ID3D12PipelineState>)?;
            list.Close()?;
            let root = device.CreateRootSignature(0, VERTEX)?;
            let size = (TURNS * MAX_QUADS * size_of::<Quad>()) as u64;
            let quads = buffer(&device, D3D12_HEAP_TYPE_UPLOAD, size, D3D12_RESOURCE_STATE_GENERIC_READ)?;
            let pictures: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&heap(
                D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                PLACES as u32,
                D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            ))?;
            Ok(Self {
                pipeline: pipeline(&device, &root, format, [VERTEX, PIXEL], &INPUTS)?,
                bodies: bodies::Bodies::new(&device, &root, format, shader),
                root,
                queues,
                format,
                targets: device.CreateDescriptorHeap(&heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1, D3D12_DESCRIPTOR_HEAP_FLAG_NONE))?,
                pictures_at: pictures.GetGPUDescriptorHandleForHeapStart(),
                stride: picture_stride(&device),
                pictures,
                quads_gpu: quads.GetGPUVirtualAddress(),
                quads_at: mapped(&quads)?,
                _quads: quads,
                list,
                lists,
                turns: Turns::default(),
                surfaces: Surfaces::default(),
                device,
            })
        }
    }

    pub fn publication(&self) -> Option<protocol::Publication> {
        self.turns.publication()
    }

    pub fn device(&self) -> &ID3D12Device {
        &self.device
    }

    pub fn format(&self) -> DXGI_FORMAT {
        self.format
    }

    /// Never waits: false when the GPU is so far behind that nothing is free.
    pub fn draw(&mut self, chain: &IDXGISwapChain, scene: &mut Scene, block: &protocol::Block) -> Result<bool> {
        let mut removed = false;
        let ready = |at: usize, submitted| {
            // SAFETY: each turn has a live, independent fence. Device removal signals every value.
            let done = unsafe { self.lists[at].fence.GetCompletedValue() };
            removed |= done == u64::MAX;
            !removed && done >= submitted
        };
        let import = |batch: &Batch, place, reads: &Reads<_>| {
            let textures = open(&self.device, &self.pictures, batch, self.stride, place);
            // SAFETY: only a live device can recover by changing the host uploader.
            reads.import(block, batch, textures, || Ok(unsafe { self.device.GetDeviceRemovedReason() }?))
        };
        let now = self.surfaces.prepare(scene, block, &mut self.turns, ready, import, |_| None)?;
        if removed {
            return Err(windows::core::Error::from(windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED).into());
        }
        let Some(now) = now else { return Ok(false) };
        let count = scene.quads.len().min(MAX_QUADS);
        // SAFETY: live objects of one device; the GPU is done with this turn's allocator and part of the buffer, and the game keeps the
        // back buffer until it presents.
        unsafe {
            let first = now * MAX_QUADS;
            std::ptr::copy_nonoverlapping(scene.quads.as_ptr(), self.quads_at.add(first), count);
            let chain: IDXGISwapChain3 = chain.cast()?;
            let index = chain.GetCurrentBackBufferIndex();
            let queue = self.queues.of(&chain, index)?;
            let buffer: ID3D12Resource = chain.GetBuffer(index)?;
            let size = buffer.GetDesc();
            let target = self.targets.GetCPUDescriptorHandleForHeapStart();
            let view =
                D3D12_RENDER_TARGET_VIEW_DESC { Format: self.format, ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D, ..Default::default() };
            self.device.CreateRenderTargetView(&buffer, Some(&view), target);

            let (turn, list) = (&self.lists[now], &self.list);
            turn.allocator.Reset()?;
            list.Reset(&turn.allocator, &self.pipeline)?;
            list.ResourceBarrier(&[transition(&buffer, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
            list.OMSetRenderTargets(1, Some(&target), false, None);
            let (width, height) = (size.Width as f32, size.Height as f32);
            list.RSSetViewports(&[D3D12_VIEWPORT { Width: width, Height: height, MaxDepth: 1.0, ..Default::default() }]);
            list.RSSetScissorRects(&[RECT { left: 0, top: 0, right: size.Width as i32, bottom: size.Height as i32 }]);
            list.SetGraphicsRootSignature(&self.root);
            list.SetGraphicsRoot32BitConstants(1, 4, scene.output.0.as_ptr().cast(), 0);
            list.SetDescriptorHeaps(&[Some(self.pictures.clone())]);
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            let quads = D3D12_VERTEX_BUFFER_VIEW {
                BufferLocation: self.quads_gpu + (first * size_of::<Quad>()) as u64,
                SizeInBytes: (count * size_of::<Quad>()) as u32,
                StrideInBytes: size_of::<Quad>() as u32,
            };
            list.IASetVertexBuffers(0, Some(&[quads]));
            for batch in &scene.batches {
                let mut picture = self.pictures_at;
                picture.ptr += (self.stride * self.surfaces.place(batch.layer, batch.slot)) as u64;
                list.SetGraphicsRootDescriptorTable(0, picture);
                if let Some(bodies) = self.bodies.as_ref().ok().filter(|_| batch.bodies > 0) {
                    bodies.draw(list, now, scene, batch.bodies);
                    list.SetPipelineState(&self.pipeline);
                    list.IASetVertexBuffers(0, Some(&[quads]));
                }
                list.DrawInstanced(4, batch.count as u32, 0, batch.first as u32);
            }
            list.ResourceBarrier(&[transition(&buffer, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT)]);
            list.Close()?;
            queue.ExecuteCommandLists(&[Some(list.cast()?)]);
            // Execution already owns the slot even if the signal fails.
            queue.Signal(&turn.fence, self.surfaces.submit(&mut self.turns, now, &scene.batches))?;
        }
        Ok(true)
    }

    pub fn busy(&self) -> bool {
        self.lists.iter().zip(self.turns.submitted).any(|(turn, submitted)| {
            // SAFETY: the fence outlives its query.
            submitted != 0 && unsafe { turn.fence.GetCompletedValue() } < submitted
        })
    }

    /// Waits as long as it takes, then lets go of everything.
    pub fn finish(self) {
        for (turn, submitted) in self.lists.iter().zip(self.turns.submitted) {
            // SAFETY: without an event the call returns once the value is reached, or the device is lost.
            let _ = unsafe { turn.fence.SetEventOnCompletion(submitted, HANDLE::default()) };
        }
    }
}

fn picture_stride(device: &ID3D12Device) -> usize {
    // SAFETY: a plain query.
    unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize }
}

fn open(device: &ID3D12Device, pictures: &ID3D12DescriptorHeap, batch: &Batch, stride: usize, place: usize) -> Result<Textures> {
    let mut textures = Textures::default();
    // SAFETY: this half of the descriptor heap is free until the whole set is ready.
    unsafe {
        let mut view = pictures.GetCPUDescriptorHandleForHeapStart();
        view.ptr += stride * place;
        for (slot, name) in texture_names(batch).enumerate() {
            let handle = device.OpenSharedHandleByName(&name, GENERIC_ALL.0)?;
            let opened = device.OpenSharedHandle(handle, &mut textures[slot]);
            let _ = CloseHandle(handle);
            opened?;
            let texture = textures[slot].as_ref().ok_or_else(Error::empty)?;
            device.CreateShaderResourceView(texture, None, view);
            view.ptr += stride;
        }
    }
    Ok(textures)
}

fn buffer(device: &ID3D12Device, kind: D3D12_HEAP_TYPE, size: u64, state: D3D12_RESOURCE_STATES) -> Result<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
    let mut buffer = None;
    // SAFETY: the description lives through the call.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut buffer)? };
    buffer.ok_or_else(Error::empty)
}

/// Of a heap the CPU sees: it stays mapped as long as it lives.
fn mapped<T>(buffer: &ID3D12Resource) -> Result<*mut T> {
    let mut at = std::ptr::null_mut();
    // SAFETY: the caller's buffer, whole.
    unsafe { buffer.Map(0, None, Some(&mut at))? };
    Ok(at.cast())
}

fn pipeline(
    device: &ID3D12Device,
    root: &ID3D12RootSignature,
    format: DXGI_FORMAT,
    [vertex, pixel]: [&[u8]; 2],
    inputs: &[u32],
) -> Result<ID3D12PipelineState> {
    let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() };
    let input = |(index, &offset)| D3D12_INPUT_ELEMENT_DESC {
        SemanticName: INPUT,
        SemanticIndex: index,
        Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
        AlignedByteOffset: offset,
        InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA,
        InstanceDataStepRate: 1,
        ..Default::default()
    };
    let inputs: Vec<_> = (0..).zip(inputs).map(input).collect();
    let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        // SAFETY: a borrowed pointer: the description does not release it.
        pRootSignature: unsafe { transmute_copy(root) },
        VS: code(vertex),
        PS: code(pixel),
        SampleMask: u32::MAX,
        RasterizerState: D3D12_RASTERIZER_DESC { FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_NONE, ..Default::default() },
        InputLayout: D3D12_INPUT_LAYOUT_DESC { pInputElementDescs: inputs.as_ptr(), NumElements: inputs.len() as u32 },
        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        NumRenderTargets: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    };
    desc.RTVFormats[0] = format;
    desc.BlendState.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
        BlendEnable: true.into(),
        SrcBlend: D3D12_BLEND_ONE,
        DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
        BlendOp: D3D12_BLEND_OP_ADD,
        SrcBlendAlpha: D3D12_BLEND_ONE,
        DestBlendAlpha: D3D12_BLEND_INV_SRC_ALPHA,
        BlendOpAlpha: D3D12_BLEND_OP_ADD,
        RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
        ..Default::default()
    };
    // SAFETY: the description, the inputs and the code live through the call.
    Ok(unsafe { device.CreateGraphicsPipelineState(&desc) }?)
}

fn transition(resource: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    part_transition(resource, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, before, after)
}

fn part_transition(
    resource: &ID3D12Resource,
    part: u32,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    let transition = D3D12_RESOURCE_TRANSITION_BARRIER {
        // SAFETY: a borrowed pointer: the barrier does not release it.
        pResource: unsafe { transmute_copy(resource) },
        Subresource: part,
        StateBefore: before,
        StateAfter: after,
    };
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 { Transition: ManuallyDrop::new(transition) },
    }
}
