pub(super) mod pick;

use std::mem::{ManuallyDrop, transmute_copy};

use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, RECT},
        Graphics::{
            Direct3D::D3D_FEATURE_LEVEL_11_0,
            Direct3D12::*,
            Dxgi::{Common::DXGI_FORMAT_UNKNOWN, CreateDXGIFactory1, DXGI_PRESENT, DXGI_SWAP_CHAIN_FLAG, IDXGIFactory2, IDXGISwapChain3},
        },
        System::Threading::{CreateEventW, INFINITE, WaitForSingleObject},
    },
    core::Interface,
};

use super::{CLEAR, TARGET, chain_desc};
use crate::Result;

/// Frames on their way, as in other games.
const AHEAD: usize = 3;

pub struct Game {
    device: ID3D12Device,
    /// The first presents, and after a resize each its own buffer.
    queues: [ID3D12CommandQueue; 2],
    resized: bool,
    chain: IDXGISwapChain3,
    allocators: [ID3D12CommandAllocator; AHEAD],
    list: ID3D12GraphicsCommandList,
    targets: ID3D12DescriptorHeap,
    fence: ID3D12Fence,
    done: HANDLE,
    submitted: u64,
    errors: Option<ID3D12InfoQueue>,
}

impl Game {
    pub fn new(window: HWND, validate: bool) -> Result<Self> {
        // SAFETY: every out pointer is ours.
        unsafe {
            if validate {
                let mut debug: Option<ID3D12Debug> = None;
                match D3D12GetDebugInterface(&mut debug) {
                    Ok(()) => debug.iter().for_each(|debug| debug.EnableDebugLayer()),
                    Err(_) => eprintln!("no debug layer: install Windows' Graphics Tools to check the states too"),
                }
            }
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device)?;
            let device = device.ok_or("no device")?;
            // A queue the game does not present from, busy first: an overlay that takes the first one it sees takes this.
            let queue = |kind| device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() });
            let other: ID3D12CommandQueue = queue(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let queue: ID3D12CommandQueue = queue(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let allocator = || device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT);
            let allocators: [ID3D12CommandAllocator; AHEAD] = [allocator()?, allocator()?, allocator()?];
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocators[0], None)?;
            list.Close()?;
            other.ExecuteCommandLists(&[Some(list.cast()?)]);
            let chain = CreateDXGIFactory1::<IDXGIFactory2>()?.CreateSwapChainForHwnd(&queue, window, &chain_desc(), None, None)?;
            let heap = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default() };
            let mut game = Self {
                chain: chain.cast()?,
                allocators,
                list,
                targets: device.CreateDescriptorHeap(&heap)?,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                done: CreateEventW(None, false, false, None)?,
                submitted: 0,
                errors: device.cast().ok(),
                device,
                queues: [queue, other],
                resized: false,
            };
            game.queues[1].Signal(&game.fence, 1)?;
            game.submitted = 1;
            game.finish(1)?;
            Ok(game)
        }
    }

    /// Everything on the queue up to that frame, the overlay's list too.
    fn finish(&mut self, frame: u64) -> Result<()> {
        // SAFETY: the fence and the event are ours.
        unsafe {
            if self.fence.GetCompletedValue() < frame {
                self.fence.SetEventOnCompletion(frame, self.done)?;
                WaitForSingleObject(self.done, INFINITE);
            }
        }
        Ok(())
    }

    fn check_errors(&self) -> Result<()> {
        let Some(errors) = &self.errors else { return Ok(()) };
        // SAFETY: the buffer has the size asked for.
        unsafe {
            for index in 0..errors.GetNumStoredMessages() {
                let mut size = 0;
                errors.GetMessage(index, None, &mut size)?;
                let mut buffer = vec![0u64; size.div_ceil(8)];
                let message = buffer.as_mut_ptr().cast::<D3D12_MESSAGE>();
                errors.GetMessage(index, Some(message), &mut size)?;
                let message = &*message;
                if message.Severity.0 <= D3D12_MESSAGE_SEVERITY_WARNING.0 {
                    let text = std::ffi::CStr::from_ptr(message.pDescription.cast());
                    return Err(format!("debug layer: {}", text.to_string_lossy()).into());
                }
            }
            errors.ClearStoredMessages();
        }
        Ok(())
    }

    fn show(&mut self, target: RECT, scene: impl FnOnce(&ID3D12GraphicsCommandList)) -> Result<()> {
        // Two queues do not end their frames in turn.
        let ahead = if self.resized { 1 } else { AHEAD as u64 };
        self.finish((self.submitted + 1).saturating_sub(ahead))?;
        let allocator = &self.allocators[self.submitted as usize % AHEAD];
        // SAFETY: live objects of one device; `finish` freed the allocator.
        unsafe {
            let index = self.chain.GetCurrentBackBufferIndex();
            let queue = &self.queues[if self.resized { index as usize } else { 0 }];
            let buffer: ID3D12Resource = self.chain.GetBuffer(index)?;
            let view = self.targets.GetCPUDescriptorHandleForHeapStart();
            self.device.CreateRenderTargetView(&buffer, None, view);
            allocator.Reset()?;
            self.list.Reset(allocator, None)?;
            scene(&self.list);
            self.list.ResourceBarrier(&[transition(&buffer, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
            self.list.ClearRenderTargetView(view, &CLEAR, None);
            self.list.ClearRenderTargetView(view, &TARGET, Some(&[target]));
            self.list.ResourceBarrier(&[transition(&buffer, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT)]);
            self.list.Close()?;
            queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
            self.chain.Present(1, DXGI_PRESENT(0)).ok()?;
            self.submitted += 1;
            queue.Signal(&self.fence, self.submitted)?;
        }
        self.check_errors()
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        let _ = self.finish(self.submitted);
    }
}

impl super::Game for Game {
    fn frame(&mut self, target: RECT) -> Result<()> {
        self.show(target, |_| ())
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        self.finish(self.submitted)?;
        self.queues.reverse();
        self.resized = true;
        let queues = [self.queues[0].cast().ok(), self.queues[1].cast().ok()];
        // SAFETY: the GPU is done with the buffers, no reference of ours is left, and there is a queue for each of the two.
        unsafe {
            let flags = DXGI_SWAP_CHAIN_FLAG(0);
            self.chain.ResizeBuffers1(2, width, height, DXGI_FORMAT_UNKNOWN, flags, [1; 2].as_ptr(), queues.as_ptr())?;
        }
        Ok(())
    }
}

pub(super) fn transition(resource: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    let transition = D3D12_RESOURCE_TRANSITION_BARRIER {
        // SAFETY: a borrowed pointer: the barrier does not release it.
        pResource: unsafe { transmute_copy(resource) },
        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
        StateBefore: before,
        StateAfter: after,
    };
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 { Transition: ManuallyDrop::new(transition) },
    }
}
