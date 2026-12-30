//! Direct3D 11: our own device state swapped in for one draw, the game's put back whole.

mod bodies;
mod depth;
#[cfg(test)]
mod tests;

use std::cell::Cell;

use protocol::Shader;
use windows::{
    Win32::Graphics::{
        Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
        Direct3D11::*,
        Dxgi::{Common::DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_SHARED_RESOURCE_READ, DXGI_SWAP_CHAIN_DESC, IDXGISwapChain},
    },
    core::Interface,
};

use super::{
    hdr::Output,
    pixels::Reads,
    quad::{INPUT, INPUTS, MAX_QUADS, PIXEL_10, Quad, VERTEX_10},
    scene::{Batch, LAYERS, Scene, plain, texture_names},
};
use crate::error::{Error, Result};

pub struct Renderer {
    device: ID3D11Device,
    device1: ID3D11Device1,
    context: ID3D11DeviceContext1,
    /// The game may draw from another thread too. A device made for one thread has none.
    lock: Option<ID3D11Multithread>,
    /// Shaders and fixed state, set once. No target stays in it: it would keep the game from resizing.
    state: ID3DDeviceContextState,
    /// Of the rectangles.
    shaders: Shaders,
    quads: ID3D11Buffer,
    pub(super) bodies: Result<bodies::Bodies>,
    output: ID3D11Buffer,
    last: Cell<Option<Output>>,
    surfaces: [Option<Surface>; LAYERS],
    reads: Reads<u64>,
    events: Vec<ID3D11Query>,
    submitted: u64,
    completed: u64,
}

struct Locked<'a> {
    lock: &'a Option<ID3D11Multithread>,
    context: &'a ID3D11DeviceContext1,
    game: Option<ID3DDeviceContextState>,
}

impl<'a> Locked<'a> {
    fn enter(lock: &'a Option<ID3D11Multithread>, context: &'a ID3D11DeviceContext1, state: &ID3DDeviceContextState) -> Self {
        let mut game = None;
        // SAFETY: the guard leaves the same context, of the state's device, on the same thread.
        unsafe {
            lock.iter().for_each(|lock| lock.Enter());
            context.SwapDeviceContextState(state, Some(&mut game));
        }
        Self { lock, context, game }
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        // SAFETY: the game's state belongs to this context, still locked.
        unsafe {
            if let Some(game) = &self.game {
                self.context.SwapDeviceContextState(game, None);
            }
            self.lock.iter().for_each(|lock| lock.Leave());
        }
    }
}

struct Surface {
    number: u32,
    pictures: Vec<ID3D11ShaderResourceView>,
}

/// With what they take from the vertex buffer of a slot.
struct Shaders {
    layout: Option<ID3D11InputLayout>,
    vertex: Option<ID3D11VertexShader>,
    pixel: Option<ID3D11PixelShader>,
}

impl Shaders {
    fn new(device: &ID3D11Device, vertex: &[u8], pixel: &[u8], inputs: &[u32], slot: u32) -> Result<Self> {
        let input = |(index, &offset)| D3D11_INPUT_ELEMENT_DESC {
            SemanticName: INPUT,
            SemanticIndex: index,
            Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            InputSlot: slot,
            AlignedByteOffset: offset,
            InputSlotClass: D3D11_INPUT_PER_INSTANCE_DATA,
            InstanceDataStepRate: 1,
        };
        let inputs: Vec<_> = (0..).zip(inputs).map(input).collect();
        let mut made = Self { layout: None, vertex: None, pixel: None };
        // SAFETY: the descriptions and the code live through the calls.
        unsafe {
            device.CreateInputLayout(&inputs, vertex, Some(&mut made.layout))?;
            device.CreateVertexShader(vertex, None, Some(&mut made.vertex))?;
            device.CreatePixelShader(pixel, None, Some(&mut made.pixel))?;
        }
        Ok(made)
    }

    fn set(&self, context: &ID3D11DeviceContext1) {
        // SAFETY: live objects of the context's device.
        unsafe {
            context.IASetInputLayout(self.layout.as_ref());
            context.VSSetShader(self.vertex.as_ref(), None);
            context.PSSetShader(self.pixel.as_ref(), None);
        }
    }
}

impl Renderer {
    pub fn new(device: ID3D11Device, shader: Option<&Shader>) -> Result<Self> {
        let device1: ID3D11Device1 = device.cast()?;
        // SAFETY: live objects of one device, every out pointer is ours.
        unsafe {
            let context = device1.GetImmediateContext1()?;
            let single = device.GetCreationFlags() & D3D11_CREATE_DEVICE_SINGLETHREADED.0 != 0;
            let flags = if single { D3D11_1_CREATE_DEVICE_CONTEXT_STATE_SINGLETHREADED.0 as u32 } else { 0 };
            let mut state = None;
            device1.CreateDeviceContextState(
                flags,
                &[device.GetFeatureLevel()],
                D3D11_SDK_VERSION,
                &ID3D11Device1::IID,
                None,
                Some(&mut state),
            )?;
            let quads = dynamic(&device, MAX_QUADS * size_of::<Quad>(), D3D11_BIND_VERTEX_BUFFER)?;
            let lock = context.cast().ok();
            let state = state.ok_or_else(Error::empty)?;
            let mut output = None;
            let desc = D3D11_BUFFER_DESC { ByteWidth: 16, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
            device.CreateBuffer(&desc, None, Some(&mut output))?;
            let output = output.ok_or_else(Error::empty)?;
            const EVENTS: usize = 6;
            let mut events = Vec::with_capacity(EVENTS);
            for _ in 0..EVENTS {
                let mut query = None;
                device.CreateQuery(&D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 }, Some(&mut query))?;
                events.push(query.ok_or_else(Error::empty)?);
            }
            let renderer = Self {
                state,
                shaders: Shaders::new(&device, VERTEX_10, PIXEL_10, &INPUTS, 0)?,
                bodies: bodies::Bodies::new(&device, shader),
                device,
                device1,
                context,
                lock,
                quads,
                output,
                last: Cell::new(None),
                surfaces: [None, None],
                reads: Reads::default(),
                events,
                submitted: 0,
                completed: 0,
            };
            renderer.set_up()?;
            Ok(renderer)
        }
    }

    pub fn publication(&self) -> Option<protocol::Publication> {
        self.reads.publication()
    }

    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    pub fn draw(
        &mut self,
        chain: &IDXGISwapChain,
        scene: &mut Scene,
        desc: &DXGI_SWAP_CHAIN_DESC,
        block: &protocol::Block,
    ) -> Result<bool> {
        // One immediate context: a completed marker also covers every earlier draw.
        let count = self.events.len() as u64;
        let mut ready = |serial: u64| -> Result<bool> {
            if serial <= self.completed {
                return Ok(true);
            }
            let query = &self.events[((serial - 1) % count) as usize];
            // SAFETY: the HRESULT alone distinguishes S_FALSE from a completed event.
            let status = unsafe {
                (self.context.vtable().base__.GetData)(
                    self.context.as_raw(),
                    query.as_raw(),
                    std::ptr::null_mut(),
                    0,
                    D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32,
                )
            };
            status.ok()?;
            if status.0 == 0 {
                self.completed = serial;
            }
            Ok(status.0 == 0)
        };
        let hidden = scene.hidden(block);
        self.reads.prepare(scene, block, |&serial| ready(serial))?;
        for (surface, hidden) in self.surfaces.iter_mut().zip(hidden) {
            if hidden {
                *surface = None;
            }
        }
        if scene.batches.is_empty() || !ready(self.submitted.saturating_sub(count - 1))? {
            return Ok(false);
        }
        for batch in &scene.batches {
            if self.surfaces[batch.layer].as_ref().is_none_or(|surface| surface.number != batch.surface) {
                // SAFETY: the device owns the textures we tried to open.
                let status = || Ok(unsafe { self.device.GetDeviceRemovedReason() }?);
                let Some(surface) = self.reads.import(block, batch, self.open(batch), status)? else { return Ok(false) };
                self.surfaces[batch.layer] = Some(surface);
            }
        }
        fill(&self.context, &self.quads, &scene.quads[..scene.quads.len().min(MAX_QUADS)])?;
        let bodies = self.bodies.as_ref().ok().filter(|_| !scene.bodies.is_empty());
        if let Some(bodies) = bodies {
            bodies.fill(&self.context, scene)?;
        }
        // SAFETY: live objects of one device, on the thread that presents, which owns the context.
        unsafe {
            let buffer: ID3D11Texture2D = chain.GetBuffer(0)?;
            let multisampled = desc.SampleDesc.Count > 1;
            let view = D3D11_RENDER_TARGET_VIEW_DESC {
                Format: plain(desc.BufferDesc.Format),
                ViewDimension: if multisampled { D3D11_RTV_DIMENSION_TEXTURE2DMS } else { D3D11_RTV_DIMENSION_TEXTURE2D },
                ..Default::default()
            };
            let mut target = None;
            self.device.CreateRenderTargetView(&buffer, Some(&view), Some(&mut target))?;
            let (width, height) = (desc.BufferDesc.Width as f32, desc.BufferDesc.Height as f32);
            self.in_own_state(|context| {
                self.colour(scene.output);
                context.OMSetRenderTargets(Some(&[target]), None);
                context.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: width, Height: height, MaxDepth: 1.0, ..Default::default() }]));
                for batch in &scene.batches {
                    let picture = self.surfaces[batch.layer].as_ref().and_then(|surface| surface.pictures.get(batch.slot).cloned());
                    context.PSSetShaderResources(0, Some(&[picture]));
                    if let Some(bodies) = bodies.filter(|_| batch.bodies > 0) {
                        bodies.draw(context, batch.bodies);
                        self.shaders.set(context);
                    }
                    context.DrawInstanced(4, batch.count as u32, 0, batch.first as u32);
                }
                context.OMSetRenderTargets(None, None);
                // Else our state keeps a hidden layer's picture.
                context.PSSetShaderResources(0, Some(&[None]));
                context.End(&self.events[(self.submitted % count) as usize]);
            });
        }
        self.submitted += 1;
        self.reads.submitted(|serial| *serial = self.submitted);
        Ok(true)
    }

    /// In our own state: under a predicate of the game's nothing is copied.
    fn colour(&self, output: Output) {
        if self.last.replace(Some(output)) != Some(output) {
            // SAFETY: one complete register, copied by the context.
            unsafe { self.context.UpdateSubresource(&self.output, 0, None, output.0.as_ptr().cast(), 0, 0) };
        }
    }

    fn in_own_state(&self, act: impl FnOnce(&ID3D11DeviceContext1)) {
        act(Locked::enter(&self.lock, &self.context, &self.state).context);
    }

    fn open(&self, batch: &Batch) -> Result<Surface> {
        let pictures = texture_names(batch)
            .map(|name| {
                let mut view = None;
                // SAFETY: a texture shared by the host under this name.
                unsafe {
                    let texture: ID3D11Texture2D = self.device1.OpenSharedResourceByName(&name, DXGI_SHARED_RESOURCE_READ.0)?;
                    self.device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
                }
                view.ok_or_else(Error::empty)
            })
            .collect::<Result<_>>()?;
        Ok(Surface { number: batch.surface, pictures })
    }

    fn set_up(&self) -> Result<()> {
        let (mut sampler, mut blend, mut rasterizer) = (None, None, None);
        let clamp = D3D11_TEXTURE_ADDRESS_CLAMP;
        let sampler_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: clamp,
            AddressV: clamp,
            AddressW: clamp,
            ..Default::default()
        };
        let mut blend_desc = D3D11_BLEND_DESC::default();
        blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let raster_desc = D3D11_RASTERIZER_DESC { FillMode: D3D11_FILL_SOLID, CullMode: D3D11_CULL_NONE, ..Default::default() };
        // SAFETY: the descriptions live through the calls.
        unsafe {
            self.device.CreateSamplerState(&sampler_desc, Some(&mut sampler))?;
            self.device.CreateBlendState(&blend_desc, Some(&mut blend))?;
            self.device.CreateRasterizerState(&raster_desc, Some(&mut rasterizer))?;
            self.in_own_state(|context| {
                context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                let stride = size_of::<Quad>() as u32;
                context.IASetVertexBuffers(0, 1, Some(&Some(self.quads.clone())), Some(&stride), Some(&0));
                self.shaders.set(context);
                self.bodies.iter().for_each(|bodies| bodies.set_up(context));
                context.PSSetConstantBuffers(0, Some(&[Some(self.output.clone())]));
                context.PSSetSamplers(0, Some(&[sampler]));
                context.OMSetBlendState(blend.as_ref(), None, u32::MAX);
                context.RSSetState(rasterizer.as_ref());
            });
        }
        Ok(())
    }
}

fn dynamic(device: &ID3D11Device, size: usize, bind: D3D11_BIND_FLAG) -> Result<ID3D11Buffer> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: size as u32,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: bind.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        ..Default::default()
    };
    let mut buffer = None;
    // SAFETY: the description lives through the call.
    unsafe { device.CreateBuffer(&desc, None, Some(&mut buffer))? };
    buffer.ok_or_else(Error::empty)
}

/// No more of `items` than the buffer holds.
fn fill<T: Copy>(context: &ID3D11DeviceContext1, buffer: &ID3D11Buffer, items: &[T]) -> Result<()> {
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: a dynamic buffer of ours, on the thread that owns the context; the caller counted.
    unsafe {
        context.Map(buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))?;
        std::ptr::copy_nonoverlapping(items.as_ptr(), mapped.pData.cast(), items.len());
        context.Unmap(buffer, 0);
    }
    Ok(())
}
