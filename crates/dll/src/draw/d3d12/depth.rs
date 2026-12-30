//! The scene's depth of a D3D12 game. It says itself when it is done writing a texture, by `ResourceBarrier` or the newer `Barrier`: the
//! copy goes into its own list right before: behind it the texture may be no one's to touch.

#[cfg(test)]
mod tests;

use std::{
    ffi::c_void,
    mem::{ManuallyDrop, forget, transmute_copy},
    slice,
    sync::OnceLock,
};

use windows::{
    Win32::Graphics::{
        Direct3D12::*,
        Dxgi::{Common::*, DXGI_ERROR_DEVICE_REMOVED, IDXGISwapChain, IDXGISwapChain3},
    },
    core::{BOOL, Interface},
};

use super::{Renderer, buffer, mapped, part_transition, transition};
use crate::{
    draw::depth::{Click, Hooks, Place, Sample, Slot, Texel, Written, firsts},
    error::{Error, Result},
    process::detour::{enable, put_before},
};

type Barrier = unsafe extern "system" fn(*mut c_void, u32, *const D3D12_RESOURCE_BARRIER);
type Targets = unsafe extern "system" fn(*mut c_void, u32, *const D3D12_CPU_DESCRIPTOR_HANDLE, BOOL, *const D3D12_CPU_DESCRIPTOR_HANDLE);
type Views = unsafe extern "system" fn(*mut c_void, u32, *const D3D12_VIEWPORT);
type Enhanced = unsafe extern "system" fn(*mut c_void, u32, *const D3D12_BARRIER_GROUP);

static HOOKS: Hooks = Hooks::new();
static BARRIER: OnceLock<Barrier> = OnceLock::new();
static TARGETS: OnceLock<Targets> = OnceLock::new();
static VIEWS: OnceLock<Views> = OnceLock::new();
static ENHANCED: OnceLock<Enhanced> = OnceLock::new();
/// Stays when the renderer goes: the game may run a list with our copy in it again.
static PICKER: Slot<Picker> = Slot::new();

struct Picker {
    device: ID3D12Device,
    /// `Written::PLACES`.
    read: ID3D12Resource,
    read_at: *mut u32,
    /// Each at its own place.
    numbers: ID3D12Resource,
    fence: ID3D12Fence,
    submitted: u64,
    /// Depth is copied whole or not at all.
    whole: Option<(ID3D12Resource, u64)>,
    old: Vec<ID3D12Resource>,
    click: Click,
    written: Written,
}

// SAFETY: D3D12 objects are free-threaded, the memory is mapped for good.
unsafe impl Send for Picker {}

impl Renderer {
    /// False while the hooks are on their way.
    pub fn open_depth(&mut self, click: Click) -> Result<bool> {
        let ready = HOOKS.ready(|| {
            let table = self.list.vtable();
            let (bind, view, old) = (table.OMSetRenderTargets as usize, table.RSSetViewports as usize, table.ResourceBarrier as usize);
            // An older Windows has none.
            let newer = self.list.cast::<ID3D12GraphicsCommandList7>().ok().map(|list| list.vtable().Barrier as usize);
            Ok(move || {
                // SAFETY: the methods of the game's own lists.
                unsafe {
                    put_before(bind as *mut c_void, set_targets as Targets, &TARGETS)?;
                    put_before(view as *mut c_void, set_views as Views, &VIEWS)?;
                    put_before(old as *mut c_void, barrier as Barrier, &BARRIER)?;
                    if let Some(newer) = newer {
                        put_before(newer as *mut c_void, enhanced_barrier as Enhanced, &ENHANCED)?;
                    }
                }
                enable()
            })
        })?;
        if !ready {
            return Ok(false);
        }
        let mut slot = PICKER.get();
        // Of another GPU, whose lists may still write to it.
        slot.take_if(|picker| picker.device != self.device).into_iter().for_each(forget);
        let picker = match &mut *slot {
            Some(picker) => picker,
            none => none.insert(Picker::new(&self.device)?),
        };
        picker.click = click.after(std::mem::take(&mut picker.click));
        // SAFETY: ours, as large.
        unsafe { picker.written.next(picker.read_at) };
        Ok(true)
    }

    /// Why there is no sample, if so.
    pub fn close_depth(&mut self, chain: &IDXGISwapChain) -> Result<Option<String>> {
        let mut slot = PICKER.get();
        let picker = slot.as_mut().ok_or_else(Error::empty)?;
        if let Some(why) = picker.written.choose(&picker.click) {
            return Ok(Some(why));
        }
        // SAFETY: the game's live swap chain, and the queue of the buffer it presents.
        unsafe {
            let chain: IDXGISwapChain3 = chain.cast()?;
            let queue = self.queues.of(&chain, chain.GetCurrentBackBufferIndex())?;
            picker.end(&queue)?;
        }
        Ok(None)
    }

    pub fn read_depth(&mut self) -> Result<Option<Sample>> {
        PICKER.get().as_mut().ok_or_else(Error::empty)?.read()
    }
}

impl Drop for Renderer {
    /// A lost device stays lost while anyone holds it.
    fn drop(&mut self) {
        // SAFETY: a plain query.
        if unsafe { self.device.GetDeviceRemovedReason() }.is_err() {
            PICKER.get().take_if(|picker| picker.device == self.device);
        }
    }
}

impl Picker {
    fn new(device: &ID3D12Device) -> Result<Self> {
        let read = buffer(device, D3D12_HEAP_TYPE_READBACK, (Written::PLACES * 4) as u64, D3D12_RESOURCE_STATE_COPY_DEST)?;
        let numbers = buffer(device, D3D12_HEAP_TYPE_UPLOAD, (Written::MOST * 4) as u64, D3D12_RESOURCE_STATE_GENERIC_READ)?;
        let numbers_at: *mut u32 = mapped(&numbers)?;
        // SAFETY: ours, as large.
        (0..Written::MOST).for_each(|number| unsafe { numbers_at.add(number).write(number as u32) });
        Ok(Self {
            numbers,
            read_at: mapped(&read)?,
            read,
            // SAFETY: a live device.
            fence: unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE)? },
            submitted: 0,
            whole: None,
            old: Vec::new(),
            click: Click::default(),
            written: Written::default(),
            device: device.clone(),
        })
    }

    /// Behind the frame's lists.
    fn end(&mut self, queue: &ID3D12CommandQueue) -> Result<()> {
        self.submitted += 1;
        // SAFETY: live objects of one device.
        unsafe { queue.Signal(&self.fence, self.submitted)? };
        Ok(())
    }

    fn read(&mut self) -> Result<Option<Sample>> {
        // SAFETY: a live fence.
        match unsafe { self.fence.GetCompletedValue() } {
            u64::MAX => Err(windows::core::Error::from(DXGI_ERROR_DEVICE_REMOVED).into()),
            done if done < self.submitted => Ok(None),
            // SAFETY: ours, as large.
            _ => Ok(unsafe { self.written.scene(&self.click, self.read_at) }),
        }
    }

    /// The game is about to be done writing the texture. `turn` makes it a copy's source, and with true what it was.
    fn copy(&mut self, list: &ID3D12GraphicsCommandList, texture: &ID3D12Resource, turn: impl Fn(bool)) -> Option<()> {
        // SAFETY: a live texture and list of the game.
        let (desc, device, kind) = unsafe {
            let mut device: Option<ID3D12Device> = None;
            texture.GetDevice(&mut device).ok()?;
            (texture.GetDesc(), device?, list.GetType())
        };
        if device != self.device || kind != D3D12_COMMAND_LIST_TYPE_DIRECT {
            return None;
        }
        let (size, samples) = ([desc.Width as u32, desc.Height], desc.SampleDesc.Count);
        if samples > 1 {
            self.click.skip(size, samples);
            return None;
        }
        let spot = self.click.spot(size, samples)?;
        let texel = match desc.Format {
            DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_D16_UNORM => Texel::Unorm16,
            DXGI_FORMAT_R24G8_TYPELESS | DXGI_FORMAT_D24_UNORM_S8_UINT => Texel::Unorm24,
            DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_D32_FLOAT | DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => {
                Texel::Float
            }
            _ => return None,
        };
        let Place { room, last, number } = self.written.place(texture.as_raw() as u64, size, spot, texel)?;
        let (mut layout, mut bytes) = (D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(), 0);
        // SAFETY: the outputs are ours.
        unsafe { self.device.GetCopyableFootprints(&desc, 0, 1, 0, Some(&mut layout), None, None, Some(&mut bytes)) };
        let whole = self.whole(bytes).ok()?;
        let from = |[x, y]: [u32; 2]| layout.Offset + u64::from(y) * u64::from(layout.Footprint.RowPitch) + u64::from(x) * texel.bytes();
        // A buffer is a copy's target by itself at the beginning of a list.
        let (target, source) = (D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
        // SAFETY: live objects of one device, in the states the list has them in, and back.
        unsafe {
            turn(false);
            let to = D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: layout };
            let to = location(&whole, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, to);
            let depth = D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 };
            list.CopyTextureRegion(&to, 0, 0, 0, &location(texture, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, depth), None);
            list.ResourceBarrier(&[transition(&whole, target, source)]);
            for (word, texel_at, count) in Written::copies(&self.click, spot) {
                list.CopyBufferRegion(&self.read, (room + word) as u64 * 4, &whole, from(texel_at), u64::from(count) * texel.bytes());
            }
            list.CopyBufferRegion(&self.read, last as u64 * 4, &self.numbers, u64::from(number) * 4, 4);
            list.ResourceBarrier(&[transition(&whole, source, target)]);
            turn(true);
        }
        Some(())
    }

    /// It never shrinks. A list of the game may still write to the one before.
    fn whole(&mut self, bytes: u64) -> Result<ID3D12Resource> {
        if self.whole.as_ref().is_none_or(|(_, most)| *most < bytes) {
            let more = buffer(&self.device, D3D12_HEAP_TYPE_DEFAULT, bytes, D3D12_RESOURCE_STATE_COMMON)?;
            self.old.extend(self.whole.replace((more, bytes)).map(|(old, _)| old));
        }
        self.whole.as_ref().map(|(whole, _)| whole.clone()).ok_or_else(Error::empty)
    }
}

fn location(of: &ID3D12Resource, kind: D3D12_TEXTURE_COPY_TYPE, place: D3D12_TEXTURE_COPY_LOCATION_0) -> D3D12_TEXTURE_COPY_LOCATION {
    // SAFETY: a borrowed pointer: the location does not release it.
    let resource: ManuallyDrop<Option<ID3D12Resource>> = unsafe { transmute_copy(of) };
    D3D12_TEXTURE_COPY_LOCATION { pResource: resource, Type: kind, Anonymous: place }
}

unsafe extern "system" fn set_targets(
    list: *mut c_void,
    count: u32,
    targets: *const D3D12_CPU_DESCRIPTOR_HANDLE,
    single: BOOL,
    depth: *const D3D12_CPU_DESCRIPTOR_HANDLE,
) {
    PICKER.with(|picker| picker.click.pass(!depth.is_null()));
    if let Some(original) = TARGETS.get() {
        // SAFETY: the game's own arguments.
        unsafe { original(list, count, targets, single, depth) };
    }
}

unsafe extern "system" fn set_views(list: *mut c_void, count: u32, views: *const D3D12_VIEWPORT) {
    PICKER.with(|picker| {
        // SAFETY: the game's own array, alive for its call.
        if let Some(view) = unsafe { views.as_ref() }.filter(|_| count > 0) {
            picker.click.view([view.TopLeftX, view.TopLeftY], [view.Width, view.Height]);
        }
    });
    if let Some(original) = VIEWS.get() {
        // SAFETY: the game's own arguments.
        unsafe { original(list, count, views) };
    }
}

unsafe extern "system" fn barrier(list: *mut c_void, count: u32, barriers: *const D3D12_RESOURCE_BARRIER) {
    PICKER.with(|picker| {
        if barriers.is_null() {
            return;
        }
        // SAFETY: the game's own list and array, alive for its call.
        unsafe {
            let Some(list) = ID3D12GraphicsCommandList::from_raw_borrowed(&list) else { return };
            let turned = slice::from_raw_parts(barriers, count as usize).iter().filter_map(turned);
            for (_, now) in firsts(turned, done, |(_, now)| now.pResource.as_ref().map(Interface::as_raw)) {
                if let Some(texture) = now.pResource.as_ref() {
                    picker.copy(list, texture, |back| turn(list, texture, back));
                }
            }
        }
    });
    if let Some(original) = BARRIER.get() {
        // SAFETY: the game's own arguments.
        unsafe { original(list, count, barriers) };
    }
}

fn turn(list: &ID3D12GraphicsCommandList, texture: &ID3D12Resource, back: bool) {
    let (written, source) = (D3D12_RESOURCE_STATE_DEPTH_WRITE, D3D12_RESOURCE_STATE_COPY_SOURCE);
    let [from, to] = if back { [source, written] } else { [written, source] };
    // SAFETY: a live list and texture.
    unsafe { list.ResourceBarrier(&[part_transition(texture, 0, from, to)]) };
}

unsafe extern "system" fn enhanced_barrier(list: *mut c_void, count: u32, groups: *const D3D12_BARRIER_GROUP) {
    PICKER.with(|picker| {
        if groups.is_null() {
            return;
        }
        // SAFETY: the game's own list and arrays, alive for its call; the type names the union's member.
        unsafe {
            let Some(list) = ID3D12GraphicsCommandList7::from_raw_borrowed(&list) else { return };
            let turned = slice::from_raw_parts(groups, count as usize)
                .iter()
                .filter(|group| group.Type == D3D12_BARRIER_TYPE_TEXTURE && group.NumBarriers > 0)
                .flat_map(|group| slice::from_raw_parts(group.Anonymous.pTextureBarriers, group.NumBarriers as usize))
                .filter(|now| of_depth(now));
            for now in firsts(turned, |now| leaves(now), |now| now.pResource.as_ref().map(Interface::as_raw)) {
                if let Some(texture) = now.pResource.as_ref() {
                    picker.copy(list, texture, |back| turn_layout(list, texture, back));
                }
            }
        }
    });
    if let Some(original) = ENHANCED.get() {
        // SAFETY: the game's own arguments.
        unsafe { original(list, count, groups) };
    }
}

/// A stencil is another part.
fn of_depth(now: &D3D12_TEXTURE_BARRIER) -> bool {
    let part = &now.Subresources;
    match part.NumMipLevels {
        0 => matches!(part.IndexOrFirstMipLevel, 0 | D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES),
        _ => [part.IndexOrFirstMipLevel, part.FirstArraySlice, part.FirstPlane] == [0; 3],
    }
}

/// The end of a split barrier had its copy at the beginning.
fn leaves(now: &D3D12_TEXTURE_BARRIER) -> bool {
    const WRITTEN: D3D12_BARRIER_LAYOUT = D3D12_BARRIER_LAYOUT_DEPTH_STENCIL_WRITE;
    now.LayoutBefore == WRITTEN && now.LayoutAfter != WRITTEN && now.SyncBefore != D3D12_BARRIER_SYNC_SPLIT
}

fn turn_layout(list: &ID3D12GraphicsCommandList7, texture: &ID3D12Resource, back: bool) {
    let written = (D3D12_BARRIER_SYNC_ALL, D3D12_BARRIER_ACCESS_DEPTH_STENCIL_WRITE, D3D12_BARRIER_LAYOUT_DEPTH_STENCIL_WRITE);
    let source = (D3D12_BARRIER_SYNC_COPY, D3D12_BARRIER_ACCESS_COPY_SOURCE, D3D12_BARRIER_LAYOUT_COPY_SOURCE);
    let [from, to] = if back { [source, written] } else { [written, source] };
    let barrier = D3D12_TEXTURE_BARRIER {
        SyncBefore: from.0,
        SyncAfter: to.0,
        AccessBefore: from.1,
        AccessAfter: to.1,
        LayoutBefore: from.2,
        LayoutAfter: to.2,
        // SAFETY: a borrowed pointer: the barrier does not release it.
        pResource: unsafe { transmute_copy(texture) },
        ..Default::default()
    };
    let group = D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_TEXTURE,
        NumBarriers: 1,
        Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &barrier },
    };
    // SAFETY: a live list, and a barrier that lives through the call.
    unsafe { list.Barrier(&[group]) };
}

fn turned(barrier: &D3D12_RESOURCE_BARRIER) -> Option<(D3D12_RESOURCE_BARRIER_FLAGS, &D3D12_RESOURCE_TRANSITION_BARRIER)> {
    if barrier.Type != D3D12_RESOURCE_BARRIER_TYPE_TRANSITION {
        return None;
    }
    // SAFETY: the type names the union's member.
    let now = unsafe { &*barrier.Anonymous.Transition };
    // A stencil is another part.
    matches!(now.Subresource, 0 | D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES).then_some((barrier.Flags, now))
}

/// The end of a split barrier had its copy at the beginning.
fn done((flags, now): &(D3D12_RESOURCE_BARRIER_FLAGS, &D3D12_RESOURCE_TRANSITION_BARRIER)) -> bool {
    let writes = |state: D3D12_RESOURCE_STATES| state.contains(D3D12_RESOURCE_STATE_DEPTH_WRITE);
    writes(now.StateBefore) && !writes(now.StateAfter) && !flags.contains(D3D12_RESOURCE_BARRIER_FLAG_END_ONLY)
}
