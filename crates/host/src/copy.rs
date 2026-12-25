//! D3D12 host uploads. The copy queue and the game's read-only draws both decay to COMMON.

use std::{
    cell::Cell,
    mem::transmute_copy,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::NonNull,
    rc::Rc,
    sync::{Mutex, PoisonError},
};

use protocol::{Picture, SLOTS, pixels::Rect};
use windows::{
    Win32::{
        Foundation::{GENERIC_ALL, HANDLE, WAIT_OBJECT_0},
        Graphics::{
            Direct3D::D3D_FEATURE_LEVEL_11_0,
            Direct3D12::*,
            Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
        },
        System::Threading::{CreateEventW, WaitForSingleObject},
    },
    core::{HSTRING, Interface, Owned},
};

use crate::Result;

#[cfg(test)]
mod tests;

// A new host can outlive the old host's last copy, even on a different thread.
static DISCONNECTED: Mutex<Vec<Queue>> = Mutex::new(Vec::new());

pub(super) fn outstanding() -> Vec<u64> {
    let mut queues = DISCONNECTED.lock().unwrap_or_else(PoisonError::into_inner);
    queues.retain(Queue::in_flight);
    queues.iter().map(|q| q.adapter).collect()
}

pub(super) struct Queue {
    pub adapter: u64,
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    event: OwnedHandle,
    serial: Cell<u64>,
    failed: Cell<bool>,
    pending: Cell<Option<[ID3D12Resource; 2]>>,
}

pub(super) struct Images {
    owner: Rc<Queue>,
    slots: Vec<(ID3D12Resource, Owned<HANDLE>)>,
    upload: ID3D12Resource,
    mapped: NonNull<u8>,
    size: (u32, u32),
}

fn pitch(width: u32) -> u32 {
    (width * 4).next_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT)
}

fn locations(buffer: &ID3D12Resource, texture: &ID3D12Resource, width: u32, height: u32) -> [D3D12_TEXTURE_COPY_LOCATION; 2] {
    let footprint =
        D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_B8G8R8A8_UNORM, Width: width, Height: height, Depth: 1, RowPitch: pitch(width) };
    // SAFETY: the locations borrow their resources for CopyTextureRegion.
    unsafe {
        [
            D3D12_TEXTURE_COPY_LOCATION {
                pResource: transmute_copy(buffer),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT { Offset: 0, Footprint: footprint },
                },
            },
            D3D12_TEXTURE_COPY_LOCATION {
                pResource: transmute_copy(texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            },
        ]
    }
}

impl Queue {
    pub fn new(adapter: u64) -> Result<Self> {
        let gpu = gpu::adapter(adapter)?;
        let mut device = None;
        let kind = D3D12_COMMAND_LIST_TYPE_COPY;
        // SAFETY: all outputs are local and all objects use the game's adapter.
        unsafe {
            D3D12CreateDevice(&gpu, D3D_FEATURE_LEVEL_11_0, &mut device)?;
            let device: ID3D12Device = device.ok_or("no D3D12 upload device")?;
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &allocator, None)?;
            list.Close()?;
            Ok(Self {
                adapter,
                queue: device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() })?,
                allocator,
                list,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                event: OwnedHandle::from_raw_handle(CreateEventW(None, false, false, None)?.0),
                device,
                serial: Cell::new(0),
                failed: Cell::new(false),
                pending: Cell::new(None),
            })
        }
    }

    fn event(&self) -> HANDLE {
        HANDLE(self.event.as_raw_handle())
    }

    pub fn disconnect(self: Rc<Self>) {
        // The cache drops after all surfaces. Never release an unconfirmed copy early.
        match Rc::try_unwrap(self) {
            Ok(queue) => DISCONNECTED.lock().unwrap_or_else(PoisonError::into_inner).push(queue),
            Err(shared) => std::mem::forget(shared),
        }
    }

    pub fn failed(&self) -> bool {
        self.failed.get()
    }

    pub fn images(self: &Rc<Self>, session: u64, picture: Picture) -> Result<Images> {
        let Picture { surface, width, height, .. } = picture;
        let texture = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(width),
            Height: height,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        let buffer = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: u64::from(pitch(width)) * u64::from(height),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: texture.SampleDesc,
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let resource = |desc: &D3D12_RESOURCE_DESC, kind, flags, state| -> Result<ID3D12Resource> {
            let properties = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
            let mut resource = None;
            // SAFETY: a committed resource owns its heap.
            unsafe { self.device.CreateCommittedResource(&properties, flags, desc, state, None, &mut resource)? };
            resource.ok_or_else(|| "no D3D12 resource".into())
        };
        let upload = resource(&buffer, D3D12_HEAP_TYPE_UPLOAD, D3D12_HEAP_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ)?;
        let mut address = std::ptr::null_mut();
        // SAFETY: the upload buffer stays mapped until release. The CPU never reads it.
        unsafe { upload.Map(0, Some(&D3D12_RANGE::default()), Some(&mut address))? };
        let mapped = NonNull::new(address.cast()).ok_or("no upload mapping")?;
        let mut slots = Vec::with_capacity(SLOTS as usize);
        for slot in 0..SLOTS {
            let image = resource(&texture, D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_FLAG_SHARED, D3D12_RESOURCE_STATE_COMMON)?;
            let name = HSTRING::from(protocol::texture_name(session, surface, slot));
            // SAFETY: both name and resource outlive the call.
            let handle = unsafe { self.device.CreateSharedHandle(&image, None, GENERIC_ALL.0, &name)? };
            // SAFETY: CreateSharedHandle returned a new handle which only this slot owns.
            slots.push((image, unsafe { Owned::new(handle) }));
        }
        Ok(Images { owner: self.clone(), slots, upload, mapped, size: (width, height) })
    }

    pub fn in_flight(&self) -> bool {
        // SAFETY: the failed queue accepts no further work. Removal also ends the read.
        if unsafe { self.fence.GetCompletedValue() < self.serial.get() && self.device.GetDeviceRemovedReason().is_ok() } {
            return true;
        }
        self.pending.take();
        false
    }

    fn submit(&self, src: &D3D12_TEXTURE_COPY_LOCATION, dst: &D3D12_TEXTURE_COPY_LOCATION, x: u32, y: u32) -> Result<()> {
        if self.failed.replace(true) {
            return Err("copy queue unavailable".into());
        }
        let from = src.pResource.as_ref().ok_or("missing copy source")?;
        let to = dst.pResource.as_ref().ok_or("missing copy destination")?;
        // SAFETY: the last copy completed and both resources are retained through this submission.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            self.list.CopyTextureRegion(dst, x, y, 0, src, None);
            self.list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
        }
        if let Err(error) = self.finish() {
            self.pending.set(Some([from.clone(), to.clone()]));
            return Err(error);
        }
        self.failed.set(false);
        Ok(())
    }

    fn finish(&self) -> Result<()> {
        let serial = self.serial.get() + 1;
        self.serial.set(serial);
        // SAFETY: no other submission can use this event or allocator until completion.
        unsafe {
            if let Err(error) = self.queue.Signal(&self.fence, serial) {
                // A later marker can retire the failed upload, never publish it.
                let _ = self.queue.Signal(&self.fence, serial + 1);
                return Err(error.into());
            }
            if self.fence.GetCompletedValue() < serial {
                self.fence.SetEventOnCompletion(serial, self.event())?;
                if WaitForSingleObject(self.event(), 1000) != WAIT_OBJECT_0 {
                    return Err("host copy queue timed out".into());
                }
            }
            if self.fence.GetCompletedValue() != serial {
                return Err("host copy fence failed".into());
            }
        }
        Ok(())
    }
}

impl Images {
    pub fn failed(&self) -> bool {
        self.owner.failed()
    }

    pub fn fill(&self, slot: usize, pixels: &[u8], patch: Rect) -> Result<()> {
        if !patch.valid(self.size) {
            return Err("invalid copy patch".into());
        }
        if self.owner.failed() {
            return Err("copy queue unavailable".into());
        }
        let image = &self.slots[slot].0;
        let width = patch.2 - patch.0;
        let height = patch.3 - patch.1;
        let stride = self.size.0 as usize * 4;
        let row = width as usize * 4;
        let pitch = pitch(width);
        let source = &pixels[patch.offset(self.size.0)..];
        let [src, dst] = locations(&self.upload, image, width, height);
        // SAFETY: the patch fits the image and its full-size staging buffer.
        unsafe {
            for y in 0..height as usize {
                let bytes = &source[y * stride..][..row];
                self.mapped.as_ptr().add(y * pitch as usize).copy_from_nonoverlapping(bytes.as_ptr(), row);
            }
        }
        self.owner.submit(&src, &dst, patch.0, patch.1)
    }
}
