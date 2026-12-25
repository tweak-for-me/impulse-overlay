//! Fixed-size D3D12 stand-in. Only reuse a buffer's recording and timestamp pair after its own fence value.

use std::time::{Duration, Instant};

use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LUID, WAIT_OBJECT_0},
        Graphics::{
            Direct3D::D3D_FEATURE_LEVEL_11_0,
            Direct3D12::*,
            Dxgi::{Common::DXGI_SAMPLE_DESC, CreateDXGIFactory1, DXGI_PRESENT, IDXGIFactory2, IDXGISwapChain3},
        },
        System::Threading::{CreateEventW, WaitForSingleObject},
    },
    core::{Interface, Owned},
};

use super::{BUFFERS, Backend, Config, frames::Frame, raster::Raster};
use crate::{
    Result,
    game::{CLEAR, d3d12::transition},
    measure,
};

const PAIR: u64 = size_of::<[u64; 2]>() as u64;

struct Slot {
    list: ID3D12CommandList,
    serial: u64,
}

pub(super) struct Game {
    chain: IDXGISwapChain3,
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    slots: Vec<Slot>,
    fence: ID3D12Fence,
    event: Owned<HANDLE>,
    hz: u64,
    stamps: *const [u64; 2],
    _readback: ID3D12Resource,
    _queries: ID3D12QueryHeap,
    _allocator: ID3D12CommandAllocator,
    _targets: ID3D12DescriptorHeap,
    _raster: Raster,
}

impl Game {
    pub(super) fn new(window: HWND, config: Config) -> Result<Self> {
        // SAFETY: all resources belong to the same device. The fixed swap chain never resizes.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device)?;
            let device = device.ok_or("no D3D12 device")?;
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default())?;
            let desc = config.chain();
            let factory: IDXGIFactory2 = CreateDXGIFactory1()?;
            let chain: IDXGISwapChain3 = factory.CreateSwapChainForHwnd(&queue, window, &desc, None, None)?.cast()?;
            chain.SetMaximumFrameLatency(BUFFERS - 1)?;
            let raster = Raster::new(&device, &desc)?;
            let targets: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: BUFFERS,
                ..Default::default()
            })?;
            let mut view = targets.GetCPUDescriptorHandleForHeapStart();
            let mut queries = None;
            device.CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2 * BUFFERS, NodeMask: 0 },
                &mut queries,
            )?;
            let queries: ID3D12QueryHeap = queries.ok_or("no timestamp queries")?;
            let readback = readback(&device)?;
            let mut stamps = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut stamps))?;
            let mut slots = Vec::new();
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            for index in 0..BUFFERS {
                let buffer: ID3D12Resource = chain.GetBuffer(index)?;
                let desc = buffer.GetDesc();
                let (width, height) = (desc.Width as u32, desc.Height);
                if (width, height) != config.target() {
                    return Err("unexpected D3D12 buffer size".into());
                }
                device.CreateRenderTargetView(&buffer, None, view);
                let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
                list.EndQuery(&queries, D3D12_QUERY_TYPE_TIMESTAMP, index * 2);
                list.ResourceBarrier(&[transition(&buffer, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
                list.OMSetRenderTargets(1, Some(&view), false, None);
                raster.record(&list, config.constants());
                list.ClearRenderTargetView(view, &CLEAR, Some(&config.probes()));
                list.ResourceBarrier(&[transition(&buffer, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT)]);
                list.EndQuery(&queries, D3D12_QUERY_TYPE_TIMESTAMP, index * 2 + 1);
                list.ResolveQueryData(&queries, D3D12_QUERY_TYPE_TIMESTAMP, index * 2, 2, &readback, index as u64 * PAIR);
                list.Close()?;
                slots.push(Slot { list: list.cast()?, serial: 0 });
                view.ptr += device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
            }
            let hz = queue.GetTimestampFrequency()?;
            if hz == 0 || stamps.is_null() {
                return Err("no GPU clock or timestamp mapping".into());
            }
            println!("D3D12: {BUFFERS} buffers, Present(0), {hz} GPU ticks/s");
            Ok(Self {
                chain,
                queue,
                slots,
                hz,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                device,
                event: Owned::new(CreateEventW(None, false, false, None)?),
                stamps: stamps.cast(),
                _readback: readback,
                _queries: queries,
                _allocator: allocator,
                _targets: targets,
                _raster: raster,
            })
        }
    }

    fn failure(&self, operation: &str) -> Box<dyn std::error::Error> {
        // SAFETY: the device remains queryable after removal.
        match unsafe { self.device.GetDeviceRemovedReason() } {
            Err(reason) => format!("load {operation}, device reason: {:?}", reason.code()).into(),
            Ok(()) => format!("load {operation}").into(),
        }
    }

    fn signal(&self, serial: u64) -> Result<()> {
        // SAFETY: this queue is the sole writer of the fence.
        unsafe { self.queue.Signal(&self.fence, serial) }.map_err(|e| self.failure(&format!("Signal: {:?}", e.code())))
    }

    fn completed(&self) -> Result<u64> {
        // SAFETY: the queue owns a live fence. Removal signals every value.
        match unsafe { self.fence.GetCompletedValue() } {
            u64::MAX => Err(self.failure("GetCompletedValue: device removed")),
            serial => Ok(serial),
        }
    }

    fn wait(&self, serial: u64) -> Result<u64> {
        if self.completed()? >= serial {
            return Ok(0);
        }
        let start = Instant::now();
        // SAFETY: this thread is the only waiter on the event.
        unsafe {
            self.fence
                .SetEventOnCompletion(serial, *self.event)
                .map_err(|e| self.failure(&format!("SetEventOnCompletion: {:?}", e.code())))?;
            // A late wake for a timed-out slot is not completion of the shutdown marker.
            loop {
                let remaining = Duration::from_secs(3).saturating_sub(start.elapsed());
                if remaining.is_zero() || WaitForSingleObject(*self.event, remaining.as_nanos().div_ceil(1_000_000) as u32) != WAIT_OBJECT_0
                {
                    return Err(self.failure("GPU did not finish within 3 s"));
                }
                if self.completed()? >= serial {
                    break;
                }
            }
        }
        Ok(start.elapsed().as_nanos() as u64)
    }

    fn collect(&self, index: usize, frames: &mut [Frame]) -> Result<()> {
        let serial = self.slots[index].serial;
        if serial != 0 {
            // SAFETY: the caller waited for this slot's ResolveQueryData. No other slot writes these two words.
            let [start, end] = unsafe { self.stamps.add(index).read() };
            if end <= start {
                return Err("invalid GPU timestamps".into());
            }
            frames[serial as usize - 1].gpu_ns = measure::ns(end - start, self.hz);
        }
        Ok(())
    }
}

impl Backend for Game {
    fn media(&self) -> Option<windows::Win32::Graphics::Dxgi::IDXGISwapChainMedia> {
        self.chain.cast().ok()
    }

    fn adapter(&self) -> Option<LUID> {
        // SAFETY: this backend keeps its original device.
        Some(unsafe { self.device.GetAdapterLuid() })
    }

    fn frame(&mut self, frames: &mut [Frame], start: i64) -> Result<Frame> {
        // SAFETY: one fixed list per buffer. The fence precedes Present, so depth excludes DXGI's own buffering.
        unsafe {
            let index = self.chain.GetCurrentBackBufferIndex() as usize;
            let wait_ns = self.wait(self.slots[index].serial)?;
            self.collect(index, frames)?;
            let serial = frames.len() as u64 + 1;
            self.queue.ExecuteCommandLists(&[Some(self.slots[index].list.clone())]);
            self.signal(serial)?;
            let pending = serial - self.completed()?;
            let status = self.chain.Present(0, DXGI_PRESENT(0));
            if status.0 != 0 {
                return Err(self.failure(&format!("Present: {status:?}")));
            }
            let end = measure::now()?;
            self.slots[index].serial = serial;
            Ok(Frame { start, end, pending, wait_ns, gpu_ns: 0 })
        }
    }

    fn drain(&mut self, frames: usize) -> Result<()> {
        let tail = frames as u64 + 2;
        self.signal(tail)?;
        self.wait(tail)?;
        Ok(())
    }

    fn finish(&self, frames: &mut [Frame]) -> Result<()> {
        for i in 0..self.slots.len() {
            self.collect(i, frames)?;
        }
        Ok(())
    }
}

fn readback(device: &ID3D12Device) -> Result<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: PAIR * BUFFERS as u64,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let mut buffer = None;
    // SAFETY: local output; the entire buffer stays in COPY_DEST.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut buffer)? };
    Ok(buffer.ok_or("no timestamp buffer")?)
}
