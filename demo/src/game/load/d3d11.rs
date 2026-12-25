//! Fixed-size D3D11 stand-in. Each in-flight frame owns a disjoint/start/end query triple, reused only after its data is ready.

use std::{
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{HMODULE, HWND, LUID, RECT, S_FALSE, S_OK},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST},
            Direct3D11::*,
            Dxgi::{CreateDXGIFactory1, DXGI_PRESENT, IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, IDXGISwapChain2},
        },
    },
    core::{BOOL, Interface, s},
};

use super::{frames::Frame, raster};
use crate::{Result, game::CLEAR, measure};

const LATENCY: u32 = super::BUFFERS - 1;
const TIMEOUT: Duration = Duration::from_secs(3);

struct Slot {
    disjoint: ID3D11Query,
    start: ID3D11Query,
    end: ID3D11Query,
}

pub(super) struct Game {
    context: ID3D11DeviceContext,
    clear: ID3D11DeviceContext1,
    chain: IDXGISwapChain1,
    luid: LUID,
    view: ID3D11RenderTargetView,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    constants: ID3D11Buffer,
    viewport: D3D11_VIEWPORT,
    rasterizer: ID3D11RasterizerState,
    probes: [RECT; 2],
    slots: Vec<Slot>,
    idle: ID3D11Query,
    /// Frames 1..=retired are known complete. The immediate context finishes them in order.
    retired: u64,
}

impl Game {
    pub(super) fn new(window: HWND, config: super::Config) -> Result<Self> {
        let desc = config.chain();
        let buffers = desc.BufferCount;
        let (vertex, pixel) = (raster::compile(s!("vertex"), s!("vs_5_0"))?, raster::compile(s!("pixel"), s!("ps_5_0"))?);
        let (mut device, mut context) = (None, None);
        // SAFETY: every out pointer is ours; all objects belong to one device.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device: ID3D11Device = device.ok_or("no D3D11 device")?;
            let context: ID3D11DeviceContext = context.ok_or("no D3D11 context")?;
            let luid = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()?.AdapterLuid;
            let chain = CreateDXGIFactory1::<IDXGIFactory2>()?.CreateSwapChainForHwnd(&device, window, &desc, None, None)?;
            chain.cast::<IDXGISwapChain2>()?.SetMaximumFrameLatency(LATENCY)?;
            let buffer: ID3D11Texture2D = chain.GetBuffer(0)?;
            let mut actual = D3D11_TEXTURE2D_DESC::default();
            buffer.GetDesc(&mut actual);
            let (width, height) = (actual.Width, actual.Height);
            if (width, height) != config.target() {
                return Err(format!("load buffer is {width}x{height}, expected {:?}", config.target()).into());
            }
            let probes = config.probes();
            if probes.iter().any(|r| {
                r.left < 0 || r.top < 0 || r.right <= r.left || r.bottom <= r.top || r.right > width as i32 || r.bottom > height as i32
            }) {
                return Err("load probe outside the buffer".into());
            }
            let mut rasterizer = None;
            let state = D3D11_RASTERIZER_DESC { FillMode: D3D11_FILL_SOLID, CullMode: D3D11_CULL_NONE, ..Default::default() };
            device.CreateRasterizerState(&state, Some(&mut rasterizer))?;
            let mut view = None;
            device.CreateRenderTargetView(&buffer, None, Some(&mut view))?;
            let (mut vs, mut ps, mut cb) = (None, None, None);
            device.CreateVertexShader(raster::bytes(&vertex), None::<&ID3D11ClassLinkage>, Some(&mut vs))?;
            device.CreatePixelShader(raster::bytes(&pixel), None::<&ID3D11ClassLinkage>, Some(&mut ps))?;
            let constants = config.constants();
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of_val(&constants) as u32,
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let data = D3D11_SUBRESOURCE_DATA { pSysMem: constants.as_ptr().cast(), ..Default::default() };
            device.CreateBuffer(&desc, Some(&data), Some(&mut cb))?;
            let query = |kind| -> Result<ID3D11Query> {
                let mut query = None;
                device.CreateQuery(&D3D11_QUERY_DESC { Query: kind, MiscFlags: 0 }, Some(&mut query))?;
                Ok(query.ok_or("no D3D11 query")?)
            };
            let mut slots = Vec::new();
            for _ in 0..buffers {
                slots.push(Slot {
                    disjoint: query(D3D11_QUERY_TIMESTAMP_DISJOINT)?,
                    start: query(D3D11_QUERY_TIMESTAMP)?,
                    end: query(D3D11_QUERY_TIMESTAMP)?,
                });
            }
            println!("D3D11: {buffers} buffers, Present(0), latency {LATENCY}");
            Ok(Self {
                clear: context.cast()?,
                context,
                chain,
                luid,
                view: view.ok_or("no render target view")?,
                vertex: vs.ok_or("no vertex shader")?,
                pixel: ps.ok_or("no pixel shader")?,
                constants: cb.ok_or("no constant buffer")?,
                viewport: D3D11_VIEWPORT { Width: width as f32, Height: height as f32, MaxDepth: 1.0, ..Default::default() },
                rasterizer: rasterizer.ok_or("no rasterizer state")?,
                probes,
                slots,
                idle: query(D3D11_QUERY_EVENT)?,
                retired: 0,
            })
        }
    }

    /// `S_FALSE` means not ready yet, which is not the same as success; the wrapper's `Result` cannot tell them apart.
    fn ready<T>(&self, query: &ID3D11Query, data: &mut T) -> Result<bool> {
        // SAFETY: the data pointer and size are the caller's `T`, which is the query's output type.
        let status = unsafe {
            (Interface::vtable(&self.context).GetData)(
                self.context.as_raw(),
                query.as_raw(),
                std::ptr::from_mut(data).cast(),
                size_of::<T>() as u32,
                D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32,
            )
        };
        match status {
            S_OK => Ok(true),
            S_FALSE => Ok(false),
            error => Err(format!("load query: {error:?}").into()),
        }
    }

    fn slot(&self, serial: u64) -> &Slot {
        &self.slots[(serial - 1) as usize % self.slots.len()]
    }

    /// Retires frames up to `upto` in order, without flushing or waiting.
    fn poll(&mut self, upto: u64) -> Result<()> {
        while self.retired < upto {
            if !self.ready(&self.slot(self.retired + 1).disjoint, &mut D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default())? {
                break;
            }
            self.retired += 1;
        }
        Ok(())
    }

    fn wait(&mut self, serial: u64) -> Result<u64> {
        spin(|| {
            self.poll(serial)?;
            Ok(self.retired >= serial)
        })
    }

    /// Only for a frame whose queries are ready.
    fn collect(&self, serial: u64, frames: &mut [Frame]) -> Result<()> {
        let slot = self.slot(serial);
        let (mut disjoint, mut start, mut end) = (D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default(), 0u64, 0u64);
        if !(self.ready(&slot.disjoint, &mut disjoint)? && self.ready(&slot.start, &mut start)? && self.ready(&slot.end, &mut end)?) {
            return Err("load GPU timestamps not ready".into());
        }
        // A disjoint clock leaves 0, which the report rejects if the frame is inside a measured phase.
        if disjoint.Disjoint.as_bool() {
            return Ok(());
        }
        if disjoint.Frequency == 0 || end <= start {
            return Err("invalid GPU timestamps".into());
        }
        frames[serial as usize - 1].gpu_ns = measure::ns(end - start, disjoint.Frequency);
        Ok(())
    }
}

/// Polls with a 3 s bound; returns the time spent beyond the first, already-complete check.
fn spin(mut done: impl FnMut() -> Result<bool>) -> Result<u64> {
    if done()? {
        return Ok(0);
    }
    let start = Instant::now();
    while !done()? {
        if start.elapsed() > TIMEOUT {
            return Err("load GPU did not finish within 3 s".into());
        }
        thread::yield_now();
    }
    Ok(start.elapsed().as_nanos() as u64)
}

impl super::Backend for Game {
    fn media(&self) -> Option<windows::Win32::Graphics::Dxgi::IDXGISwapChainMedia> {
        self.chain.cast().ok()
    }

    fn adapter(&self) -> Option<LUID> {
        Some(self.luid)
    }

    fn frame(&mut self, frames: &mut [Frame], start: i64) -> Result<Frame> {
        let serial = frames.len() as u64 + 1;
        let size = self.slots.len() as u64;
        let mut wait_ns = 0;
        if serial > size {
            // The slot's previous frame must be done and read before its queries are begun again.
            wait_ns = self.wait(serial - size)?;
            self.collect(serial - size, frames)?;
        }
        let (context, slot) = (&self.context, self.slot(serial));
        // SAFETY: live objects of one device. All state is set here because the overlay may have changed it.
        unsafe {
            context.Begin(&slot.disjoint);
            context.End(&slot.start);
            context.OMSetRenderTargets(Some(&[Some(self.view.clone())]), None::<&ID3D11DepthStencilView>);
            context.RSSetViewports(Some(&[self.viewport]));
            context.RSSetState(&self.rasterizer);
            context.OMSetBlendState(None::<&ID3D11BlendState>, None, u32::MAX);
            context.OMSetDepthStencilState(None::<&ID3D11DepthStencilState>, 0);
            context.IASetInputLayout(None::<&ID3D11InputLayout>);
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&self.vertex, None);
            context.PSSetShader(&self.pixel, None);
            context.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            context.Draw(3, 0);
            self.clear.ClearView(&self.view, &CLEAR, Some(&self.probes));
            context.End(&slot.end);
            context.End(&slot.disjoint);
            // Submit the game's work now, so the sample below sees it and not just what the driver happened to send.
            context.Flush();
        }
        self.poll(serial)?;
        let pending = serial - self.retired;
        // SAFETY: the swap chain is ours.
        let status = unsafe { self.chain.Present(0, DXGI_PRESENT(0)) };
        if status != S_OK {
            return Err(format!("load Present: {status:?}").into());
        }
        Ok(Frame { start, end: measure::now()?, pending, wait_ns, gpu_ns: 0 })
    }

    fn drain(&mut self, _: usize) -> Result<()> {
        // SAFETY: this marker follows the last Present and the overlay's commands on the same context.
        unsafe {
            self.context.End(&self.idle);
            self.context.Flush();
        }
        spin(|| self.ready(&self.idle, &mut BOOL::default()))?;
        Ok(())
    }

    fn finish(&self, frames: &mut [Frame]) -> Result<()> {
        let last = frames.len() as u64;
        for serial in (last.saturating_sub(self.slots.len() as u64) + 1)..=last {
            if frames[serial as usize - 1].gpu_ns == 0 {
                self.collect(serial, frames)?;
            }
        }
        Ok(())
    }
}
