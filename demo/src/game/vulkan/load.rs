//! Acquire semaphores follow fenced submissions. A present semaphore follows the image, even after the fence signals.

mod raster;

use std::{
    mem::ManuallyDrop,
    slice::from_ref,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use ash::vk;
use windows::Win32::Foundation::{HWND, LUID};

use super::{Base, COLOUR, FORMATS};
use crate::{
    Result,
    game::load::{Backend, Config, frames::Frame},
    measure,
};
use raster::Raster;

const SLOTS: u32 = 4;
const LIMIT: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Slot {
    acquired: vk::Semaphore,
    fence: vk::Fence,
    list: vk::CommandBuffer,
    serial: usize,
}

#[derive(Default)]
struct Target {
    view: vk::ImageView,
    frame: vk::Framebuffer,
    shown: vk::Semaphore,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Idle,
    Submitted,
    Unconfirmed,
}

pub(in crate::game) struct Game {
    base: ManuallyDrop<Base>,
    config: Config,
    mode: vk::PresentModeKHR,
    raster: Raster,
    targets: Vec<Target>,
    slots: Vec<Slot>,
    queries: vk::QueryPool,
    period: f64,
    mask: u64,
    luid: Option<LUID>,
    state: State,
    rebuilt: bool,
}

impl Game {
    pub(in crate::game) fn new(window: HWND, config: Config) -> Result<Self> {
        let base = Base::new(window)?;
        // SAFETY: the stand-in owns the device, its first queue family and this surface.
        unsafe {
            let family = base.runtime.instance.get_physical_device_queue_family_properties(base.gpu)[0];
            if !family.queue_flags.contains(vk::QueueFlags::GRAPHICS) || !(1..=64).contains(&family.timestamp_valid_bits) {
                return Err("load needs a graphics queue with timestamps".into());
            }
            let period = base.runtime.instance.get_physical_device_properties(base.gpu).limits.timestamp_period as f64;
            let mut id = vk::PhysicalDeviceIDProperties::default();
            let mut props = vk::PhysicalDeviceProperties2::default().push_next(&mut id);
            base.runtime.instance.get_physical_device_properties2(base.gpu, &mut props);
            let luid = (id.device_luid_valid == vk::TRUE).then(|| LUID {
                LowPart: u32::from_le_bytes([id.device_luid[0], id.device_luid[1], id.device_luid[2], id.device_luid[3]]),
                HighPart: i32::from_le_bytes([id.device_luid[4], id.device_luid[5], id.device_luid[6], id.device_luid[7]]),
            });
            let modes = base.surfaces.get_physical_device_surface_present_modes(base.gpu, base.surface)?;
            let mode = [vk::PresentModeKHR::IMMEDIATE, vk::PresentModeKHR::MAILBOX]
                .into_iter()
                .find(|m| modes.contains(m))
                .unwrap_or(vk::PresentModeKHR::FIFO);
            let mut game = Self {
                raster: Raster::default(),
                base: ManuallyDrop::new(base),
                config,
                mode,
                slots: Vec::new(),
                queries: vk::QueryPool::null(),
                targets: Vec::new(),
                period,
                mask: u64::MAX >> (64 - family.timestamp_valid_bits),
                luid,
                state: State::Idle,
                rebuilt: false,
            };
            let device = &game.base.device;
            let desc = vk::CommandBufferAllocateInfo::default().command_pool(game.base.pool).command_buffer_count(SLOTS);
            for list in device.allocate_command_buffers(&desc)? {
                let at = game.slots.len();
                game.slots.push(Slot { list, ..Default::default() });
                game.slots[at].acquired = device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?;
                game.slots[at].fence = device.create_fence(&vk::FenceCreateInfo::default(), None)?;
            }
            game.queries = device
                .create_query_pool(&vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::TIMESTAMP).query_count(2 * SLOTS), None)?;
            game.raster.init(device, config)?;
            game.make_chain()?;
            println!("Vulkan: {} images, present mode {}, {period} ns/tick", game.targets.len(), mode.as_raw());
            Ok(game)
        }
    }

    fn make_chain(&mut self) -> Result<()> {
        self.clear_targets();
        let base = &mut self.base;
        base.chain_for(vk::ImageUsageFlags::COLOR_ATTACHMENT, self.mode, SLOTS)?;
        if (base.extent.width, base.extent.height) != self.config.target() || base.images.len() < 3 {
            return Err(format!("Vulkan supplied {}x{} and {} images", base.extent.width, base.extent.height, base.images.len()).into());
        }
        // SAFETY: the target views and presentation semaphores live until the next drain.
        unsafe {
            for &image in &base.images {
                let desc = vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(FORMATS[0])
                    .subresource_range(COLOUR);
                let view = base.device.create_image_view(&desc, None)?;
                let desc = vk::FramebufferCreateInfo::default()
                    .render_pass(self.raster.pass)
                    .attachments(from_ref(&view))
                    .width(base.extent.width)
                    .height(base.extent.height)
                    .layers(1);
                let at = self.targets.len();
                self.targets.push(Target { view, ..Default::default() });
                self.targets[at].frame = base.device.create_framebuffer(&desc, None)?;
                self.targets[at].shown = base.device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?;
            }
        }
        Ok(())
    }

    fn clear_targets(&mut self) {
        // SAFETY: only after the queue, including pending presentation waits, has drained.
        unsafe {
            for target in self.targets.drain(..) {
                self.base.device.destroy_framebuffer(target.frame, None);
                self.base.device.destroy_image_view(target.view, None);
                self.base.device.destroy_semaphore(target.shown, None);
            }
        }
    }

    fn collect(&self, at: usize, frames: &mut [Frame]) -> Result<()> {
        let serial = self.slots[at].serial;
        if serial == 0 {
            return Ok(());
        }
        let mut ticks = [0u64; 2];
        // SAFETY: the slot fence or a full drain has confirmed both writes.
        unsafe { self.base.device.get_query_pool_results(self.queries, at as u32 * 2, &mut ticks, vk::QueryResultFlags::TYPE_64)? };
        let delta = ticks[1].wrapping_sub(ticks[0]) & self.mask;
        let frame = frames.get_mut(serial - 1).ok_or("missing Vulkan frame")?;
        frame.gpu_ns = (delta as f64 * self.period).round() as u64;
        Ok(())
    }

    fn wait_idle(&mut self) -> Result<()> {
        if self.state == State::Unconfirmed {
            return Err("Vulkan acquisition or drain unfinished".into());
        }
        self.state = State::Unconfirmed;
        let device = self.base.device.clone();
        let (tx, rx) = mpsc::channel();
        thread::Builder::new().spawn(move || {
            // SAFETY: the submitting thread stops here and retains the device and loader on timeout.
            let _ = tx.send(unsafe { device.device_wait_idle() });
        })?;
        rx.recv_timeout(LIMIT).map_err(|_| "Vulkan drain timed out")??;
        self.state = State::Idle;
        Ok(())
    }
}

impl Backend for Game {
    fn adapter(&self) -> Option<LUID> {
        self.luid
    }

    fn frame(&mut self, frames: &mut [Frame], start: i64) -> Result<Frame> {
        let at = frames.len() % self.slots.len();
        let base = &self.base;
        let device = &base.device;
        let slot = &self.slots[at];
        let mut wait_ns = 0;
        // SAFETY: each acquire semaphore, list and query pair is reused only after its own submission.
        unsafe {
            if slot.serial != 0 {
                if !device.get_fence_status(slot.fence)? {
                    let before = Instant::now();
                    device.wait_for_fences(from_ref(&slot.fence), true, LIMIT.as_nanos() as u64)?;
                    wait_ns = before.elapsed().as_nanos() as u64;
                }
                self.collect(at, frames)?;
            }
            let (index, _) = base.chains.acquire_next_image(base.chain, LIMIT.as_nanos() as u64, slot.acquired, vk::Fence::null())?;
            // An acquire signal not yet consumed by a submission is not covered by device idle.
            self.state = State::Unconfirmed;
            let target = &self.targets[index as usize];
            device.reset_command_buffer(slot.list, vk::CommandBufferResetFlags::empty())?;
            self.raster.record(device, slot.list, target.frame, self.queries, at as u32 * 2)?;
            let submit = vk::SubmitInfo::default()
                .command_buffers(from_ref(&slot.list))
                .wait_semaphores(from_ref(&slot.acquired))
                .wait_dst_stage_mask(&[vk::PipelineStageFlags::TOP_OF_PIPE])
                .signal_semaphores(from_ref(&target.shown));
            device.reset_fences(from_ref(&slot.fence))?;
            device.queue_submit(base.queue, &[submit], slot.fence)?;
            self.state = State::Submitted;
            self.slots[at].serial = frames.len() + 1;
            let mut pending = 0;
            for slot in &self.slots {
                if slot.serial != 0 && !device.get_fence_status(slot.fence)? {
                    pending += 1;
                }
            }
            let present = vk::PresentInfoKHR::default()
                .swapchains(from_ref(&base.chain))
                .image_indices(from_ref(&index))
                .wait_semaphores(from_ref(&target.shown));
            let shown = base.chains.queue_present(base.queue, &present);
            let end = measure::now()?;
            match shown {
                Ok(_) => (),
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) if !self.rebuilt => {
                    // A late attach requests one replacement between bare and empty. Never time this frame.
                    self.wait_idle()?;
                    for i in 0..self.slots.len() {
                        if i != at {
                            self.collect(i, frames)?;
                        }
                        self.slots[i].serial = 0;
                    }
                    self.make_chain()?;
                    self.rebuilt = true;
                }
                Err(error) => return Err(error.into()),
            }
            Ok(Frame { start, end, pending, wait_ns, gpu_ns: 0 })
        }
    }

    fn drain(&mut self, _: usize) -> Result<()> {
        self.wait_idle()
    }

    fn finish(&self, frames: &mut [Frame]) -> Result<()> {
        for i in 0..self.slots.len() {
            self.collect(i, frames)?;
        }
        Ok(())
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        if self.state != State::Idle {
            return;
        }
        self.clear_targets();
        let device = &self.base.device;
        // SAFETY: no submissions before initialization, and the runner retains the game on drain failure.
        unsafe {
            for slot in &self.slots {
                device.destroy_semaphore(slot.acquired, None);
                device.destroy_fence(slot.fence, None);
            }
            device.destroy_query_pool(self.queries, None);
        }
        self.raster.destroy(device);
        // SAFETY: the loader can leave only after the last acquisition and idle worker.
        unsafe { ManuallyDrop::drop(&mut self.base) };
    }
}
