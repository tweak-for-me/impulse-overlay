//! The scene's depth of a Vulkan game. It says itself when it is done writing an image, by a barrier: the copy goes into its own list
//! right before.

mod hooks;

use std::{collections::BTreeMap, sync::Arc};

use ash::{
    Device,
    vk::{self, Handle},
};

use super::Renderer;
use crate::{
    draw::depth::{Click, Place, Sample, Slot, Texel, Written},
    error::{Error, Result},
    process::{
        driver::{Gpu, error},
        memory::read,
    },
};

/// Stays when the renderer goes: the game may run a list with our copy in it again. Until its device goes.
static PICKER: Slot<Picker> = Slot::new();

struct Picker {
    device: Arc<Device>,
    /// `Written::PLACES`.
    read: vk::Buffer,
    memory: vk::DeviceMemory,
    read_at: *mut u32,
    /// Behind the frame's lists.
    fence: vk::Fence,
    sent: bool,
    click: Click,
    written: Written,
    /// The areas of the frame's passes.
    drawn: Vec<[u32; 2]>,
    /// What a depth image of an area takes, without a stencil and with one: only one made for it tells.
    takes: BTreeMap<[u32; 2], [u64; 2]>,
}

// SAFETY: handles used under the slot's lock, and memory mapped for good.
unsafe impl Send for Picker {}

/// Before the game destroys its device.
pub fn leave(device: vk::Device) {
    PICKER.get().take_if(|picker| picker.device.handle() == device);
    hooks::forget(device);
}

impl Renderer {
    /// False while the hooks are on their way, or the GPU with the click before.
    pub fn open_depth(&mut self, click: Click) -> Result<bool> {
        if !hooks::ready(self.driver, self.device.handle())? {
            return Ok(false);
        }
        let mut slot = PICKER.get();
        let picker = match &mut *slot {
            Some(picker) if picker.device.handle() == self.device.handle() => picker,
            Some(_) => return Err(Error::new("the game has two Vulkan devices")),
            none => none.insert(Picker::new(&self.device, &self.driver.gpu)?),
        };
        if picker.sent && !picker.done()? {
            return Ok(false);
        }
        picker.open(click);
        Ok(true)
    }

    /// Why there is no sample, if so.
    pub fn close_depth(&mut self) -> Result<Option<String>> {
        let mut slot = PICKER.get();
        let picker = slot.as_mut().ok_or_else(Error::empty)?;
        if let Some(why) = picker.written.choose(&picker.click) {
            return Ok(Some(why));
        }
        // SAFETY: the queue is ours to use until the game's Present returns, the fence is not in use.
        unsafe {
            self.device.reset_fences(&[picker.fence]).map_err(error)?;
            self.device.queue_submit(self.queue, &[], picker.fence).map_err(error)?;
        }
        picker.sent = true;
        Ok(None)
    }

    pub fn read_depth(&mut self) -> Result<Option<Sample>> {
        PICKER.get().as_mut().ok_or_else(Error::empty)?.read()
    }
}

impl Picker {
    fn new(device: &Arc<Device>, gpu: &Gpu) -> Result<Self> {
        // Whatever fails, what was made goes with it.
        let mut made = Self {
            device: device.clone(),
            read: vk::Buffer::null(),
            memory: vk::DeviceMemory::null(),
            read_at: std::ptr::null_mut(),
            fence: vk::Fence::null(),
            sent: false,
            click: Click::default(),
            written: Written::default(),
            drawn: Vec::new(),
            takes: BTreeMap::new(),
        };
        // SAFETY: a live device; every description lives through its call.
        unsafe {
            let desc = vk::BufferCreateInfo::default().size((Written::PLACES * 4) as u64).usage(vk::BufferUsageFlags::TRANSFER_DST);
            made.read = device.create_buffer(&desc, None).map_err(error)?;
            let needs = device.get_buffer_memory_requirements(made.read);
            let mapped = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            // Read from another it takes a hundred times longer.
            let cached = gpu.memory_type(needs.memory_type_bits, mapped | vk::MemoryPropertyFlags::HOST_CACHED);
            let kind = cached.or_else(|_| gpu.memory_type(needs.memory_type_bits, mapped))?;
            let desc = vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(kind);
            made.memory = device.allocate_memory(&desc, None).map_err(error)?;
            device.bind_buffer_memory(made.read, made.memory, 0).map_err(error)?;
            made.read_at = device.map_memory(made.memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()).map_err(error)?.cast();
            made.fence = device.create_fence(&vk::FenceCreateInfo::default(), None).map_err(error)?;
        }
        Ok(made)
    }

    fn open(&mut self, click: Click) {
        // SAFETY: ours, as large.
        unsafe { self.written.next(self.read_at) };
        (self.click, self.sent) = (click.after(std::mem::take(&mut self.click)), false);
        self.drawn.clear();
    }

    fn done(&self) -> Result<bool> {
        // SAFETY: a live fence.
        unsafe { self.device.get_fence_status(self.fence) }.map_err(error)
    }

    fn read(&mut self) -> Result<Option<Sample>> {
        if !self.done()? {
            return Ok(None);
        }
        // SAFETY: ours, as large.
        Ok(unsafe { self.written.scene(self.read_at) })
    }

    /// The game is about to be done writing the image: `part` of it is still in the layout `now`.
    fn copy(&mut self, list: vk::CommandBuffer, image: vk::Image, part: vk::ImageSubresourceRange, now: vk::ImageLayout) -> Option<()> {
        // The loader keeps its table of the device in the first word of whatever comes from it: a second device passes the same hooks.
        let device = |object: u64| read(object as usize);
        if device(list.as_raw()) != device(self.device.handle().as_raw()) {
            return None;
        }
        let (size, texel) = self.shape(image, part.aspect_mask.contains(vk::ImageAspectFlags::STENCIL))?;
        let spot = self.click.spot(size, 1)?;
        let Place { room, last, number } = self.written.place(image.as_raw(), size, spot, texel)?;
        let source = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        let (read, write) = (vk::AccessFlags::TRANSFER_READ, vk::AccessFlags::TRANSFER_WRITE);
        let any = vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE;
        let turn = |from, to, before, after| {
            vk::ImageMemoryBarrier::default()
                .image(image)
                .subresource_range(part)
                .old_layout(from)
                .new_layout(to)
                .src_access_mask(before)
                .dst_access_mask(after)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        };
        // The same image may come again: the last number counts.
        let ours = |after| vk::MemoryBarrier::default().src_access_mask(write).dst_access_mask(after);
        let layers = vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::DEPTH).layer_count(1);
        let region = |(word, [x, y], width): (usize, [u32; 2], u32)| {
            vk::BufferImageCopy::default()
                .buffer_offset((room + word) as u64 * 4)
                .image_subresource(layers)
                .image_offset(vk::Offset3D { x: x as i32, y: y as i32, z: 0 })
                .image_extent(vk::Extent3D { width, height: 1, depth: 1 })
        };
        let regions: Vec<_> = Written::copies(spot).map(region).collect();
        let (all, copy, host) = (vk::PipelineStageFlags::ALL_COMMANDS, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::HOST);
        let none = vk::DependencyFlags::empty();
        let (before, after) = (turn(now, source, any, read), turn(source, now, read, any));
        // SAFETY: the game's list, outside a render pass as its own barrier was, and live objects of its device.
        unsafe {
            self.device.cmd_pipeline_barrier(list, all, copy, none, &[ours(write)], &[], &[before]);
            self.device.cmd_copy_image_to_buffer(list, image, source, self.read, &regions);
            self.device.cmd_fill_buffer(list, self.read, last as u64 * 4, 4, number);
            self.device.cmd_pipeline_barrier(list, copy, all | host, none, &[ours(vk::AccessFlags::HOST_READ)], &[], &[after]);
        }
        Some(())
    }

    /// An image made before we came tells no one its size: it is the area of a pass that takes exactly as much memory.
    fn shape(&mut self, image: vk::Image, stencil: bool) -> Option<([u32; 2], Texel)> {
        if let Some(known) = hooks::made(self.device.handle(), image) {
            return known;
        }
        // SAFETY: the game's live image.
        let bytes = unsafe { self.device.get_image_memory_requirements(image) }.size;
        let made = |size| [vk::Format::D32_SFLOAT, vk::Format::D32_SFLOAT_S8_UINT].map(|format| hooks::takes(&self.device, size, format));
        let fits = |&size: &[u32; 2]| match *self.takes.entry(size).or_insert_with(|| made(size)) {
            // 24 bits and a stencil take as much as 32 without one.
            [plain, _] if bytes == plain => Some((size, if stencil { Texel::Unorm24 } else { Texel::Float })),
            [_, with_stencil] if bytes == with_stencil => Some((size, Texel::Float)),
            _ => None,
        };
        // Of two that take the same the smaller: a copy never reaches past the image.
        let found = self.drawn.iter().filter_map(fits).min_by_key(|(size, _)| *size);
        if found.is_none() {
            self.click.skip([0; 2], 1);
        }
        found
    }

    fn drew(&mut self, area: [u32; 2]) {
        if !self.drawn.contains(&area) {
            self.drawn.push(area);
        }
    }
}

impl Drop for Picker {
    fn drop(&mut self) {
        // SAFETY: ours, and the game is done with its device; null is allowed.
        unsafe {
            self.device.destroy_fence(self.fence, None);
            self.device.destroy_buffer(self.read, None);
            self.device.free_memory(self.memory, None);
        }
    }
}
