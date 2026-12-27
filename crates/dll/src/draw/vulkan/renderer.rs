//! A list of ours for each frame, over the game's image.

use std::{slice::from_ref, sync::Arc, time::Duration};

use ash::{Device, vk};

use super::{
    Chain, Image, Use,
    pictures::Pictures,
    pipeline::{COLOUR, Pipeline},
    retirement::Retirement,
};
use crate::{
    draw::{
        hdr::Output,
        pixels::Reads,
        quad::{MAX_QUADS, Quad},
        scene::{Batch, LAYERS, Scene},
        turns::{Surfaces, TURNS, Turns},
    },
    error::{Error, Result},
    process::driver::{Driver, error},
};

/// For the GPU to be done with our lists before what they use goes. A game ends its own work first, so there is nothing to wait for.
const LIMIT: Duration = Duration::from_secs(1);
/// Semaphores of one Present. No game has more than a few.
const WAITS: usize = 16;
// Each picture slot can reuse a turn's list without evicting the other slots. Only TURNS lists can be in flight.
const BANKS: usize = protocol::SLOTS as usize;

pub struct Renderer {
    pub(super) device: Arc<Device>,
    pub(super) driver: &'static Driver,
    pub(super) queue: vk::Queue,
    family: u32,
    format: vk::Format,
    pipeline: Pipeline,
    pool: vk::CommandPool,
    lists: [[List; TURNS]; BANKS],
    fences: Vec<vk::Fence>,
    /// Mapped for good, `MAX_QUADS` for each turn.
    quads: vk::Buffer,
    memory: vk::DeviceMemory,
    quads_at: *mut Quad,
    turns: Turns,
    surfaces: Surfaces<Pictures>,
    retirement: Option<Retirement<Pictures>>,
    chains: Vec<Images>,
    failed: bool,
}

// SAFETY: handles of a device whose objects are used by one thread at a time, and memory mapped for all.
unsafe impl Send for Renderer {}

#[derive(Default)]
struct List {
    buffer: vk::CommandBuffer,
    recording: Option<Recording>,
}

#[derive(Clone, Copy, PartialEq)]
struct Recording {
    frame: vk::Framebuffer,
    extent: vk::Extent2D,
    output: Output,
    batches: [Option<Batch>; LAYERS],
}

impl Recording {
    fn new(frame: vk::Framebuffer, extent: vk::Extent2D, scene: &Scene) -> Self {
        let batches = std::array::from_fn(|i| scene.batches.get(i).copied());
        Self { frame, extent, output: scene.output, batches }
    }

    fn reuse(&self, bank: &[List; TURNS], free: usize, available: impl FnOnce(usize) -> bool) -> Option<usize> {
        if bank[free].recording.as_ref() == Some(self) {
            return Some(free);
        }
        let at = bank.iter().position(|entry| entry.recording.as_ref() == Some(self))?;
        available(at).then_some(at)
    }
}

fn invalidate(lists: &mut [[List; TURNS]; BANKS]) {
    for list in lists.as_flattened_mut() {
        list.recording = None;
    }
}

fn signalled(device: &Device, fence: vk::Fence) -> bool {
    // SAFETY: failed submissions retire this renderer before another draw.
    unsafe { device.get_fence_status(fence) == Ok(true) }
}

/// Of one of the game's swap chains.
struct Images {
    chain: vk::SwapchainKHR,
    images: Vec<Target>,
}

struct Target {
    view: vk::ImageView,
    frame: vk::Framebuffer,
}

impl Renderer {
    pub fn new(driver: &'static Driver, (device, queue, format): Use) -> Result<Self> {
        let device = Arc::new(driver.device(device));
        let family = driver.gpu.family_of(&device, queue).ok_or_else(|| Error::new("presents from a queue that cannot draw"))?;
        let pipeline = Pipeline::new(&device, format)?;
        // Whatever fails, what was made goes with it.
        let mut made = Self {
            pipeline,
            device: device.clone(),
            driver,
            queue,
            family,
            format,
            pool: vk::CommandPool::null(),
            lists: Default::default(),
            fences: Vec::new(),
            quads: vk::Buffer::null(),
            memory: vk::DeviceMemory::null(),
            quads_at: std::ptr::null_mut(),
            turns: Turns::default(),
            surfaces: Surfaces::default(),
            retirement: Retirement::start(),
            chains: Vec::new(),
            failed: false,
        };
        // SAFETY: a live device; every description lives through its call.
        unsafe {
            let desc =
                vk::CommandPoolCreateInfo::default().queue_family_index(family).flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
            made.pool = device.create_command_pool(&desc, None).map_err(error)?;
            let desc = vk::CommandBufferAllocateInfo::default().command_pool(made.pool).command_buffer_count((TURNS * BANKS) as u32);
            for (list, buffer) in made.lists.as_flattened_mut().iter_mut().zip(device.allocate_command_buffers(&desc).map_err(error)?) {
                list.buffer = buffer;
            }
            for _ in 0..TURNS {
                let signalled = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
                made.fences.push(device.create_fence(&signalled, None).map_err(error)?);
            }
            let size = (TURNS * MAX_QUADS * size_of::<Quad>()) as u64;
            let desc = vk::BufferCreateInfo::default().size(size).usage(vk::BufferUsageFlags::VERTEX_BUFFER);
            made.quads = device.create_buffer(&desc, None).map_err(error)?;
            let needs = device.get_buffer_memory_requirements(made.quads);
            let mapped = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let desc = vk::MemoryAllocateInfo::default()
                .allocation_size(needs.size)
                .memory_type_index(driver.gpu.memory_type(needs.memory_type_bits, mapped)?);
            made.memory = device.allocate_memory(&desc, None).map_err(error)?;
            device.bind_buffer_memory(made.quads, made.memory, 0).map_err(error)?;
            made.quads_at = device.map_memory(made.memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()).map_err(error)?.cast();
        }
        Ok(made)
    }

    pub fn publication(&self) -> Option<protocol::Publication> {
        self.turns.publication()
    }

    pub fn used(&self) -> Use {
        (self.device.handle(), self.queue, self.format)
    }

    pub fn serves(&self, image: &Image) -> bool {
        !self.failed && self.used() == image.used()
    }

    pub fn draw(&mut self, image: &Image, scene: &mut Scene, block: &protocol::Block) -> Result<bool> {
        self.submit(image, scene, block).inspect_err(|_| self.failed = true)
    }

    /// Never waits: false when the GPU is so far behind that nothing is free.
    fn submit(&mut self, image: &Image, scene: &mut Scene, block: &protocol::Block) -> Result<bool> {
        let ready = |at: usize, _| signalled(&self.device, self.fences[at]);
        if image.waits.len() > WAITS {
            // Drain earlier reads without consuming any of the game's waits.
            scene.batches.clear();
        }
        let (device, driver, pipeline) = (&self.device, self.driver, &self.pipeline);
        let open = |batch: &Batch, place, reads: &Reads<_>| {
            let pictures = reads.import(block, batch, Pictures::open(device, driver, batch, reads.handles(batch.layer)), || {
                // SAFETY: a lost device needs a new renderer, not another upload path.
                unsafe { device.get_fence_status(self.fences[0]) }.map(|_| ()).map_err(error)
            })?;
            if let Some(pictures) = &pictures {
                invalidate(&mut self.lists);
                pictures.views().enumerate().for_each(|(slot, view)| pipeline.show(place + slot, view));
            }
            Ok(pictures)
        };
        let release = |pictures| self.retirement.as_mut().and_then(|worker| worker.retire(pictures));
        let now = self.surfaces.prepare(scene, block, &mut self.turns, ready, open, release)?;
        let Some(free) = now else { return Ok(false) };
        let chain = self.see(&image.chain)?;
        let Some(target) = self.chains[chain].images.get(image.index as usize) else { return Ok(false) };
        let key = Recording::new(target.frame, image.chain.extent, scene);
        let bank = scene.batches.last().map_or(0, |batch| batch.slot);
        let reuse = key.reuse(&self.lists[bank], free, |at| self.turns.available(at, |i, _| signalled(&self.device, self.fences[i])));
        let now = reuse.unwrap_or(free);
        let (list, fence) = (self.lists[bank][now].buffer, self.fences[now]);
        // SAFETY: the GPU is done with this turn. Only the offset is recorded, not the vertices.
        unsafe {
            std::ptr::copy_nonoverlapping(scene.quads.as_ptr(), self.quads_at.add(now * MAX_QUADS), scene.quads.len().min(MAX_QUADS));
        }
        if reuse.is_none() {
            self.write(list, now, &key)?;
            self.lists[bank][now].recording = Some(key);
        }
        let stages = [vk::PipelineStageFlags::ALL_COMMANDS; WAITS];
        let signal = (image.signal)()?;
        let submit = vk::SubmitInfo::default()
            .wait_semaphores(image.waits)
            .wait_dst_stage_mask(&stages[..image.waits.len()])
            .command_buffers(from_ref(&list))
            .signal_semaphores(from_ref(&signal));
        // SAFETY: the queue is ours to use until the game's Present returns; the fence is of a turn the GPU is done with.
        unsafe {
            self.device.reset_fences(&[fence]).map_err(error)?;
            if let Err(failed) = self.device.queue_submit(self.queue, &[submit], fence) {
                // Nothing will signal it, and we go with this error.
                self.device.destroy_fence(self.fences.swap_remove(now), None);
                return Err(error(failed));
            }
        }
        self.surfaces.submit(&mut self.turns, now, &scene.batches);
        image.sent.set(Some(signal));
        Ok(true)
    }

    fn write(&self, list: vk::CommandBuffer, now: usize, key: &Recording) -> Result<()> {
        let device = &self.device;
        let first = now * MAX_QUADS;
        let extent = key.extent;
        let batches = key.batches.iter().flatten();
        let handover = |to_us| {
            let mut barriers = [vk::ImageMemoryBarrier::default(); LAYERS];
            let pictures = batches.clone().filter_map(|batch| Some((batch.slot, self.surfaces.textures(batch.layer)?)));
            let mut count = 0;
            for (barrier, (slot, pictures)) in barriers.iter_mut().zip(pictures) {
                *barrier = pictures.handover(slot, self.family, to_us);
                count += 1;
            }
            (barriers, count)
        };
        let area = vk::Rect2D { offset: vk::Offset2D::default(), extent };
        let (width, height) = (extent.width as f32, extent.height as f32);
        // Both ways, or the frame before may still hand over the same picture.
        let shader = vk::PipelineStageFlags::FRAGMENT_SHADER;
        // SAFETY: live objects of one device; the GPU is done with this turn's list and part of the buffer.
        unsafe {
            device.begin_command_buffer(list, &vk::CommandBufferBeginInfo::default()).map_err(error)?;
            let (barriers, count) = handover(true);
            device.cmd_pipeline_barrier(list, shader, shader, vk::DependencyFlags::empty(), &[], &[], &barriers[..count]);
            let begin = vk::RenderPassBeginInfo::default().render_pass(self.pipeline.pass).framebuffer(key.frame).render_area(area);
            device.cmd_begin_render_pass(list, &begin, vk::SubpassContents::INLINE);
            device.cmd_bind_pipeline(list, vk::PipelineBindPoint::GRAPHICS, self.pipeline.pipeline);
            let output = key.output.0.map(u32::to_ne_bytes);
            device.cmd_push_constants(list, self.pipeline.layout, vk::ShaderStageFlags::FRAGMENT, 0, output.as_flattened());
            device.cmd_set_viewport(list, 0, &[vk::Viewport { x: 0., y: 0., width, height, min_depth: 0., max_depth: 1. }]);
            device.cmd_set_scissor(list, 0, &[area]);
            device.cmd_bind_vertex_buffers(list, 0, &[self.quads], &[(first * size_of::<Quad>()) as u64]);
            for batch in key.batches.iter().flatten() {
                let set = self.pipeline.sets[self.surfaces.place(batch.layer, batch.slot)];
                device.cmd_bind_descriptor_sets(list, vk::PipelineBindPoint::GRAPHICS, self.pipeline.layout, 0, &[set], &[]);
                device.cmd_draw(list, 4, batch.count as u32, 0, batch.first as u32);
            }
            device.cmd_end_render_pass(list);
            let (barriers, count) = handover(false);
            device.cmd_pipeline_barrier(list, shader, shader, vk::DependencyFlags::empty(), &[], &[], &barriers[..count]);
            device.end_command_buffer(list).map_err(error)
        }
    }

    /// Looks at a swap chain's images once. Gives its place in `chains`.
    fn see(&mut self, chain: &Chain) -> Result<usize> {
        if let Some(known) = self.chains.iter().position(|images| images.chain == chain.chain) {
            return Ok(known);
        }
        let at = self.chains.len();
        self.chains.push(Images { chain: chain.chain, images: Vec::new() });
        let images = &mut self.chains[at].images;
        // SAFETY: live objects of one device; every description lives through its call.
        unsafe {
            for image in self.driver.images(&self.device, chain.chain)? {
                images.push(Target { view: vk::ImageView::null(), frame: vk::Framebuffer::null() });
                let Some(target) = images.last_mut() else { break };
                let desc = vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(self.format)
                    .subresource_range(COLOUR);
                target.view = self.device.create_image_view(&desc, None).map_err(error)?;
                let desc = vk::FramebufferCreateInfo::default()
                    .render_pass(self.pipeline.pass)
                    .attachments(from_ref(&target.view))
                    .width(chain.extent.width)
                    .height(chain.extent.height)
                    .layers(1);
                target.frame = self.device.create_framebuffer(&desc, None).map_err(error)?;
            }
        }
        Ok(at)
    }

    /// Before the game destroys it.
    pub fn leave_chain(&mut self, chain: vk::SwapchainKHR) {
        let Some(at) = self.chains.iter().position(|images| images.chain == chain) else { return };
        invalidate(&mut self.lists);
        let images = self.chains.swap_remove(at);
        if self.finish() {
            self.destroy(images);
        }
    }

    fn destroy(&self, Images { images, .. }: Images) {
        for Target { view, frame } in images {
            // SAFETY: ours, unused by now; null is allowed.
            unsafe {
                self.device.destroy_framebuffer(frame, None);
                self.device.destroy_image_view(view, None);
            }
        }
    }

    pub fn busy(&self) -> bool {
        if self.retirement.as_ref().is_some_and(Retirement::busy) {
            return true;
        }
        // A failed submit removes its fence. Turn indices are no longer valid while retiring.
        self.fences.iter().any(|&fence| {
            // SAFETY: pending and signalled fences still belong to this device.
            !matches!(unsafe { self.device.get_fence_status(fence) }, Ok(true) | Err(vk::Result::ERROR_DEVICE_LOST))
        })
    }

    pub fn shutdown(mut self: Box<Self>) {
        if !self.finish() {
            // Even on timeout the worker must not outlive the native device.
            self.stop_retirement();
            std::mem::forget(self);
        }
    }

    fn stop_retirement(&mut self) {
        if let Some(worker) = self.retirement.take() {
            worker.stop();
        }
    }

    /// False when the GPU hangs.
    fn finish(&self) -> bool {
        // SAFETY: live fences, each signalled but for a list on its way.
        let waited = unsafe { self.device.wait_for_fences(&self.fences, true, LIMIT.as_nanos() as u64) };
        matches!(waited, Ok(()) | Err(vk::Result::ERROR_DEVICE_LOST))
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.stop_retirement();
        std::mem::take(&mut self.chains).into_iter().for_each(|images| self.destroy(images));
        // SAFETY: ours, unused by now; null is allowed.
        unsafe {
            self.fences.iter().for_each(|&fence| self.device.destroy_fence(fence, None));
            self.device.destroy_command_pool(self.pool, None);
            self.device.destroy_buffer(self.quads, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

#[test]
fn replay_requires_the_same_commands_and_a_completed_turn() {
    use ash::vk::Handle;

    let frame = vk::Framebuffer::from_raw(1);
    let extent = vk::Extent2D { width: 640, height: 480 };
    let mut scene = Scene::default();
    let ui = Batch { session: 1, layer: 0, surface: 1, slot: 0, size: (8, 8), first: 0, count: 1 };
    scene.batches.push(ui);
    scene.quads.push(Quad { place: [0.; 4], part: [0.; 4] });
    let key = Recording::new(frame, extent, &scene);
    let mut bank: [List; TURNS] = Default::default();
    bank[2].recording = Some(key);
    let mut turns = Turns::default();
    turns.submit(2);
    assert_eq!(key.reuse(&bank, 1, |at| turns.available(at, |_, _| false)), None);
    assert_eq!(key.reuse(&bank, 1, |at| turns.available(at, |i, n| (i, n) == (2, 1))), Some(2));
    scene.quads[0].place[0] = 1.;
    let hit = |key: Recording| key.reuse(&bank, 2, |_| panic!("free")).is_some();
    assert!(hit(Recording::new(frame, extent, &scene)));
    assert!(!hit(Recording::new(vk::Framebuffer::from_raw(2), extent, &scene)));
    assert!(!hit(Recording::new(frame, vk::Extent2D { width: 800, ..extent }, &scene)));
    for batch in [Batch { slot: 1, ..ui }, Batch { surface: 2, ..ui }, Batch { first: 1, ..ui }, Batch { count: 2, ..ui }] {
        scene.batches[0] = batch;
        assert!(!hit(Recording::new(frame, extent, &scene)));
    }
    scene.batches[0] = ui;
    scene.batches.push(Batch { layer: 1, surface: 2, ..ui });
    assert!(!hit(Recording::new(frame, extent, &scene)));
    scene.batches.pop();
    scene.output.0[1] = 203f32.to_bits();
    assert!(!hit(Recording::new(frame, extent, &scene)));
}
