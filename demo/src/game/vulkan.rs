//! Draws by copies alone: its swap chain is not made to be rendered into. A new size brings another format, and every second time
//! another device.

pub(super) mod load;
pub(super) mod pick;

use std::slice::from_ref;

use ash::{Device, Entry, Instance, khr, vk};
use windows::Win32::{
    Foundation::{HWND, RECT},
    System::LibraryLoader::GetModuleHandleW,
};

use super::CLEAR;
use crate::Result;

const FORMATS: [vk::Format; 2] = [vk::Format::B8G8R8A8_UNORM, vk::Format::B8G8R8A8_SRGB];
const COLOUR: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};
/// `TARGET`'s colour in both formats.
const GREEN: u32 = 0xff00_ff00;
const TARGET_BYTES: u64 = 64 * 64 * 4;

struct Runtime {
    entry: Entry,
    instance: Instance,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: the device and surface go before their instance and loader.
        unsafe { self.instance.destroy_instance(None) };
    }
}

struct Base {
    runtime: Runtime,
    surfaces: khr::surface::Instance,
    chains: khr::swapchain::Device,
    gpu: vk::PhysicalDevice,
    device: Device,
    queue: vk::Queue,
    surface: vk::SurfaceKHR,
    chain: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    extent: vk::Extent2D,
    format: usize,
    pool: vk::CommandPool,
}

pub struct Game {
    base: Base,
    window: HWND,
    list: vk::CommandBuffer,
    target: vk::Buffer,
    memory: vk::DeviceMemory,
    acquired: vk::Semaphore,
    drawn: vk::Semaphore,
}

impl Base {
    fn new(window: HWND) -> Result<Self> {
        Self::with(window, false)
    }

    /// `passes`: without render pass objects, as newer games draw.
    fn with(window: HWND, passes: bool) -> Result<Self> {
        // SAFETY: live objects; every description lives through its call.
        unsafe {
            let entry = Entry::load()?;
            let version = if passes { vk::API_VERSION_1_3 } else { vk::API_VERSION_1_1 };
            let app = vk::ApplicationInfo::default().api_version(version);
            let extensions = [khr::surface::NAME.as_ptr(), khr::win32_surface::NAME.as_ptr()];
            let desc = vk::InstanceCreateInfo::default().application_info(&app).enabled_extension_names(&extensions);
            let runtime = Runtime { instance: entry.create_instance(&desc, None)?, entry };
            let instance = &runtime.instance;
            let gpu = *instance.enumerate_physical_devices()?.first().ok_or("no GPU")?;
            // The last queue of the first family: an overlay that takes the first one takes a wrong one.
            let families = instance.get_physical_device_queue_family_properties(gpu);
            let count = families.first().ok_or("no queues")?.queue_count.min(2);
            let queues = [vk::DeviceQueueCreateInfo::default().queue_priorities(&[1.; 2][..count as usize])];
            let extensions = [khr::swapchain::NAME.as_ptr()];
            let mut desc = vk::DeviceCreateInfo::default().queue_create_infos(&queues).enabled_extension_names(&extensions);
            let mut feature = vk::PhysicalDeviceVulkan13Features::default().dynamic_rendering(true).synchronization2(true);
            if passes {
                desc = desc.push_next(&mut feature);
            }
            let device = instance.create_device(gpu, &desc, None)?;
            let mut base = Self {
                chains: khr::swapchain::Device::new(instance, &device),
                surfaces: khr::surface::Instance::new(&runtime.entry, instance),
                gpu,
                queue: device.get_device_queue(0, count - 1),
                surface: vk::SurfaceKHR::null(),
                chain: vk::SwapchainKHR::null(),
                images: Vec::new(),
                extent: vk::Extent2D::default(),
                format: 0,
                pool: vk::CommandPool::null(),
                device,
                runtime,
            };
            let desc = vk::Win32SurfaceCreateInfoKHR::default().hinstance(GetModuleHandleW(None)?.0 as isize).hwnd(window.0 as isize);
            let win32 = khr::win32_surface::Instance::new(&base.runtime.entry, &base.runtime.instance);
            base.surface = win32.create_win32_surface(&desc, None)?;
            if !base.surfaces.get_physical_device_surface_support(gpu, 0, base.surface)? {
                return Err("the first queue family does not present".into());
            }
            let again = vk::CommandPoolCreateInfo::default().flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
            base.pool = base.device.create_command_pool(&again, None)?;
            Ok(base)
        }
    }

    fn make_chain(&mut self) -> Result<()> {
        self.chain_for(vk::ImageUsageFlags::TRANSFER_DST, vk::PresentModeKHR::FIFO, 3)
    }

    fn chain_for(&mut self, usage: vk::ImageUsageFlags, mode: vk::PresentModeKHR, count: u32) -> Result<()> {
        // SAFETY: live objects; the GPU is done with the images of the old one.
        unsafe {
            let can = self.surfaces.get_physical_device_surface_capabilities(self.gpu, self.surface)?;
            let mut count = can.min_image_count.max(count);
            if can.max_image_count != 0 {
                count = count.min(can.max_image_count);
            }
            let desc = vk::SwapchainCreateInfoKHR::default()
                .surface(self.surface)
                .min_image_count(count)
                .image_format(FORMATS[self.format])
                .image_color_space(vk::ColorSpaceKHR::SRGB_NONLINEAR)
                .image_extent(can.current_extent)
                .image_array_layers(1)
                .image_usage(usage)
                .pre_transform(can.current_transform)
                .composite_alpha(vk::CompositeAlphaFlagsKHR::OPAQUE)
                .present_mode(mode)
                .clipped(true)
                .old_swapchain(self.chain);
            let next = self.chains.create_swapchain(&desc, None)?;
            let old = std::mem::replace(&mut self.chain, next);
            self.chains.destroy_swapchain(old, None);
            self.images = self.chains.get_swapchain_images(next)?;
            self.extent = can.current_extent;
        }
        Ok(())
    }
}

impl Drop for Base {
    fn drop(&mut self) {
        // SAFETY: both stand-ins drain before releasing the shared objects.
        unsafe {
            self.chains.destroy_swapchain(self.chain, None);
            self.surfaces.destroy_surface(self.surface, None);
            self.device.destroy_command_pool(self.pool, None);
            self.device.destroy_device(None);
        }
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        let device = &self.base.device;
        // SAFETY: the serial stand-in completes its queue before returning from each frame.
        unsafe {
            device.destroy_buffer(self.target, None);
            device.free_memory(self.memory, None);
            device.destroy_semaphore(self.acquired, None);
            device.destroy_semaphore(self.drawn, None);
        }
    }
}

impl Game {
    pub fn new(window: HWND) -> Result<Self> {
        Self::with(window, false)
    }

    fn with(window: HWND, passes: bool) -> Result<Self> {
        let mut game = Self {
            base: Base::with(window, passes)?,
            window,
            list: vk::CommandBuffer::null(),
            target: vk::Buffer::null(),
            memory: vk::DeviceMemory::null(),
            acquired: vk::Semaphore::null(),
            drawn: vk::Semaphore::null(),
        };
        let device = &game.base.device;
        // SAFETY: all handles belong to game, including on partial initialization.
        unsafe {
            let desc = vk::CommandBufferAllocateInfo::default().command_pool(game.base.pool).command_buffer_count(1);
            game.list = device.allocate_command_buffers(&desc)?[0];
            let desc = vk::BufferCreateInfo::default()
                .size(TARGET_BYTES)
                .usage(vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST);
            game.target = device.create_buffer(&desc, None)?;
            let needs = device.get_buffer_memory_requirements(game.target);
            let desc =
                vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(needs.memory_type_bits.trailing_zeros());
            game.memory = device.allocate_memory(&desc, None)?;
            device.bind_buffer_memory(game.target, game.memory, 0)?;
            game.acquired = device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?;
            game.drawn = device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?;
        }
        game.base.make_chain()?;
        Ok(game)
    }

    fn draw(&self, image: vk::Image, target: RECT, scene: impl FnOnce(&Self)) -> Result<()> {
        let (device, list) = (&self.base.device, self.list);
        let (copy, end) = (vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::BOTTOM_OF_PIPE);
        let (written, shown) = (vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::ImageLayout::PRESENT_SRC_KHR);
        let barrier = vk::ImageMemoryBarrier::default().image(image).subresource_range(COLOUR);
        let before = barrier.new_layout(written).dst_access_mask(vk::AccessFlags::TRANSFER_WRITE);
        let after = barrier.old_layout(written).new_layout(shown).src_access_mask(vk::AccessFlags::TRANSFER_WRITE);
        let none = vk::DependencyFlags::empty();
        let filled =
            vk::MemoryBarrier::default().src_access_mask(vk::AccessFlags::TRANSFER_WRITE).dst_access_mask(vk::AccessFlags::TRANSFER_READ);
        // What is written into an sRGB image is taken for linear light.
        let clear = vk::ClearColorValue { float32: if self.base.format == 1 { CLEAR.map(linear) } else { CLEAR } };
        let clipped = |from: i32, to: i32, size: u32| (from.clamp(0, size as i32), to.clamp(0, size as i32));
        let (left, right) = clipped(target.left, target.right, self.base.extent.width);
        let (top, bottom) = clipped(target.top, target.bottom, self.base.extent.height);
        let square = vk::BufferImageCopy::default()
            .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1))
            .image_offset(vk::Offset3D { x: left, y: top, z: 0 })
            .image_extent(vk::Extent3D { width: (right - left) as u32, height: (bottom - top) as u32, depth: 1 });
        // SAFETY: live objects of one device; the GPU is done with the list.
        unsafe {
            device.begin_command_buffer(list, &vk::CommandBufferBeginInfo::default())?;
            scene(self);
            device.cmd_fill_buffer(list, self.target, 0, vk::WHOLE_SIZE, GREEN);
            device.cmd_pipeline_barrier(list, copy, copy, none, &[filled], &[], &[before]);
            device.cmd_clear_color_image(list, image, written, &clear, &[COLOUR]);
            if right > left && bottom > top {
                let cleared = barrier
                    .old_layout(written)
                    .new_layout(written)
                    .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE);
                device.cmd_pipeline_barrier(list, copy, copy, none, &[], &[], &[cleared]);
                device.cmd_copy_buffer_to_image(list, self.target, image, written, &[square]);
            }
            device.cmd_pipeline_barrier(list, copy, end, none, &[], &[], &[after]);
            device.end_command_buffer(list)?;
            let submit = vk::SubmitInfo::default()
                .wait_semaphores(from_ref(&self.acquired))
                .wait_dst_stage_mask(from_ref(&copy))
                .command_buffers(from_ref(&list))
                .signal_semaphores(from_ref(&self.drawn));
            Ok(device.queue_submit(self.base.queue, &[submit], vk::Fence::null())?)
        }
    }

    fn show(&mut self, target: RECT, scene: impl FnOnce(&Self)) -> Result<()> {
        let base = &self.base;
        // SAFETY: live objects of one device.
        unsafe {
            let index = match base.chains.acquire_next_image(base.chain, 3_000_000_000, self.acquired, vk::Fence::null()) {
                Ok((index, _)) => index,
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => return self.base.make_chain(),
                Err(error) => return Err(error.into()),
            };
            self.draw(base.images[index as usize], target, scene)?;
            let desc = vk::PresentInfoKHR::default()
                .wait_semaphores(from_ref(&self.drawn))
                .swapchains(from_ref(&base.chain))
                .image_indices(from_ref(&index));
            let shown = base.chains.queue_present(base.queue, &desc);
            // The overlay's list too.
            base.device.queue_wait_idle(base.queue)?;
            match shown {
                // As Enshrouded does: another swap chain is made only when the next image is refused.
                Ok(_) | Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => Ok(()),
                Err(error) => Err(error.into()),
            }
        }
    }
}

impl super::Game for Game {
    fn frame(&mut self, target: RECT) -> Result<()> {
        self.show(target, |_| ())
    }

    fn resize(&mut self, _: u32, _: u32) -> Result<()> {
        self.base.format = 1 - self.base.format;
        if self.base.format == 1 {
            return self.base.make_chain();
        }
        // SAFETY: the old swap chain has to release the window before another device takes it.
        unsafe { self.base.chains.destroy_swapchain(std::mem::take(&mut self.base.chain), None) };
        *self = Self::new(self.window)?;
        Ok(())
    }
}

fn linear(colour: f32) -> f32 {
    if colour <= 0.04045 { colour / 12.92 } else { ((colour + 0.055) / 1.055).powf(2.4) }
}
