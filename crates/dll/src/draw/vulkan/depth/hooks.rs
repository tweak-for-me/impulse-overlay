//! What a game says of its depth images: how large, what is drawn, and when it is written.

use std::{
    collections::BTreeMap,
    ffi::{CStr, c_void},
    slice,
    sync::{Mutex, MutexGuard, OnceLock, PoisonError},
};

use ash::{
    Device,
    vk::{self, Handle},
};

use super::PICKER;
use crate::{
    draw::depth::{Hooks, Texel, firsts},
    error::{Error, Result},
    process::{
        detour::{enable, put_before},
        driver::Driver,
    },
};

static HOOKS: Hooks = Hooks::new();
/// The one of the first click. Another GPU's has functions of its own.
static DRIVER: OnceLock<&Driver> = OnceLock::new();
static IMAGE: OnceLock<vk::PFN_vkCreateImage> = OnceLock::new();
static RENDERING: OnceLock<vk::PFN_vkCmdBeginRendering> = OnceLock::new();
static PASS: OnceLock<vk::PFN_vkCmdBeginRenderPass> = OnceLock::new();
static PASS2: OnceLock<vk::PFN_vkCmdBeginRenderPass2> = OnceLock::new();
static VIEWS: OnceLock<vk::PFN_vkCmdSetViewport> = OnceLock::new();
static VIEWS2: OnceLock<vk::PFN_vkCmdSetViewportWithCount> = OnceLock::new();
static BARRIER: OnceLock<vk::PFN_vkCmdPipelineBarrier> = OnceLock::new();
static BARRIER2: OnceLock<vk::PFN_vkCmdPipelineBarrier2> = OnceLock::new();

/// Both kinds of barrier say it alike.
macro_rules! turned {
    ($one:ident) => {
        Turned {
            image: $one.image,
            part: $one.subresource_range,
            families: [$one.src_queue_family_index, $one.dst_queue_family_index],
            layouts: [$one.old_layout, $one.new_layout],
        }
    };
}

type Shape = Option<([u32; 2], Texel)>;
/// The depth images made since, by device: None for one that cannot be read.
static MADE: Mutex<BTreeMap<u64, (vk::Device, Shape)>> = Mutex::new(BTreeMap::new());

fn images() -> MutexGuard<'static, BTreeMap<u64, (vk::Device, Shape)>> {
    MADE.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn made(device: vk::Device, image: vk::Image) -> Option<Shape> {
    images().get(&image.as_raw()).map(|&(of, shape)| shape.filter(|_| of == device))
}

/// The memory of a depth image: no driver tells it for an image that is not made. 0 for one it does not make.
pub(super) fn takes(device: &Device, [width, height]: [u32; 2], format: vk::Format) -> u64 {
    let info = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(format)
        .extent(vk::Extent3D { width, height, depth: 1 })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .usage(vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC);
    let (Some(make), mut image) = (IMAGE.get(), vk::Image::null()) else { return 0 };
    // SAFETY: a live device, past our hook: the image is no one's and goes at once.
    unsafe {
        if make(device.handle(), &info, std::ptr::null(), &mut image) != vk::Result::SUCCESS {
            return 0;
        }
        let bytes = device.get_image_memory_requirements(image).size;
        device.destroy_image(image, None);
        bytes
    }
}

pub(super) fn forget(device: vk::Device) {
    images().retain(|_, (of, _)| *of != device);
}

pub(super) fn ready(driver: &'static Driver, device: vk::Device) -> Result<bool> {
    if !std::ptr::eq(*DRIVER.get_or_init(|| driver), driver) {
        return Err(Error::new("another Vulkan driver"));
    }
    HOOKS.ready(|| {
        let find = |names: &[&CStr]| names.iter().map(|name| driver.function(device, name) as usize).find(|&at| at != 0);
        let known = |name| find(&[name]).ok_or_else(Error::empty);
        let (image, old) = (known(c"vkCreateImage")?, known(c"vkCmdPipelineBarrier")?);
        let (pass, view) = (known(c"vkCmdBeginRenderPass")?, known(c"vkCmdSetViewport")?);
        // The second names are from before they came into Vulkan itself.
        let new = find(&[c"vkCmdPipelineBarrier2", c"vkCmdPipelineBarrier2KHR"]);
        let drawn = find(&[c"vkCmdBeginRendering", c"vkCmdBeginRenderingKHR"]);
        let pass2 = find(&[c"vkCmdBeginRenderPass2", c"vkCmdBeginRenderPass2KHR"]);
        let view2 = find(&[c"vkCmdSetViewportWithCount", c"vkCmdSetViewportWithCountEXT"]);
        Ok(move || {
            // SAFETY: the driver's functions, of the types their names say.
            unsafe {
                put_before(image as *mut c_void, make_image as vk::PFN_vkCreateImage, &IMAGE)?;
                put_before(old as *mut c_void, barrier as vk::PFN_vkCmdPipelineBarrier, &BARRIER)?;
                put_before(pass as *mut c_void, begin_pass as vk::PFN_vkCmdBeginRenderPass, &PASS)?;
                put_before(view as *mut c_void, set_views as vk::PFN_vkCmdSetViewport, &VIEWS)?;
                if let Some(view2) = view2 {
                    put_before(view2 as *mut c_void, set_views2 as vk::PFN_vkCmdSetViewportWithCount, &VIEWS2)?;
                }
                if let Some(pass2) = pass2 {
                    put_before(pass2 as *mut c_void, begin_pass2 as vk::PFN_vkCmdBeginRenderPass2, &PASS2)?;
                }
                if let Some(new) = new {
                    put_before(new as *mut c_void, barrier2 as vk::PFN_vkCmdPipelineBarrier2, &BARRIER2)?;
                }
                if let Some(drawn) = drawn {
                    put_before(drawn as *mut c_void, rendering as vk::PFN_vkCmdBeginRendering, &RENDERING)?;
                }
            }
            enable()
        })
    })
}

unsafe extern "system" fn make_image(
    device: vk::Device,
    info: *const vk::ImageCreateInfo<'_>,
    allocator: *const vk::AllocationCallbacks<'_>,
    made: *mut vk::Image,
) -> vk::Result {
    let Some(original) = IMAGE.get() else { return vk::Result::ERROR_DEVICE_LOST };
    // SAFETY: the game's own arguments. After a success both are what they say.
    unsafe {
        let mut asked = *info;
        let usage = asked.usage;
        if !usage.contains(vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT) {
            return original(device, info, allocator, made);
        }
        if asked.samples == vk::SampleCountFlags::TYPE_1 && !usage.contains(vk::ImageUsageFlags::TRANSIENT_ATTACHMENT) {
            // Our copy needs it.
            asked.usage |= vk::ImageUsageFlags::TRANSFER_SRC;
        }
        let mut result = original(device, &asked, allocator, made);
        if result != vk::Result::SUCCESS {
            asked.usage = usage;
            result = original(device, info, allocator, made);
        }
        if result == vk::Result::SUCCESS {
            images().insert((*made).as_raw(), (device, shape(&asked)));
        }
        result
    }
}

fn shape(info: &vk::ImageCreateInfo<'_>) -> Shape {
    let texel = match info.format {
        vk::Format::D16_UNORM | vk::Format::D16_UNORM_S8_UINT => Texel::Unorm16,
        vk::Format::X8_D24_UNORM_PACK32 | vk::Format::D24_UNORM_S8_UINT => Texel::Unorm24,
        vk::Format::D32_SFLOAT | vk::Format::D32_SFLOAT_S8_UINT => Texel::Float,
        _ => return None,
    };
    let readable = info.samples == vk::SampleCountFlags::TYPE_1 && info.usage.contains(vk::ImageUsageFlags::TRANSFER_SRC);
    readable.then_some(([info.extent.width, info.extent.height], texel))
}

unsafe extern "system" fn rendering(list: vk::CommandBuffer, info: *const vk::RenderingInfo<'_>) {
    // SAFETY: the game's own description, alive for its call.
    if let Some(info) = unsafe { info.as_ref() } {
        // SAFETY: the same.
        let depth = unsafe { info.p_depth_attachment.as_ref() };
        drew(info.render_area, depth.is_some_and(|depth| depth.image_view != vk::ImageView::null()));
    }
    if let Some(original) = RENDERING.get() {
        // SAFETY: the game's own arguments.
        unsafe { original(list, info) };
    }
}

unsafe extern "system" fn begin_pass(list: vk::CommandBuffer, info: *const vk::RenderPassBeginInfo<'_>, how: vk::SubpassContents) {
    // SAFETY: the game's own description, alive for its call. It does not say whether there is depth.
    if let Some(info) = unsafe { info.as_ref() } {
        drew(info.render_area, true);
    }
    if let Some(original) = PASS.get() {
        // SAFETY: the game's own arguments.
        unsafe { original(list, info, how) };
    }
}

unsafe extern "system" fn begin_pass2(
    list: vk::CommandBuffer,
    info: *const vk::RenderPassBeginInfo<'_>,
    how: *const vk::SubpassBeginInfo<'_>,
) {
    // SAFETY: the game's own description, alive for its call. It does not say whether there is depth.
    if let Some(info) = unsafe { info.as_ref() } {
        drew(info.render_area, true);
    }
    if let Some(original) = PASS2.get() {
        // SAFETY: the game's own arguments.
        unsafe { original(list, info, how) };
    }
}

fn drew(area: vk::Rect2D, deep: bool) {
    PICKER.with(|picker| {
        picker.click.pass(deep);
        if deep && area.offset == vk::Offset2D::default() {
            picker.drew([area.extent.width, area.extent.height]);
        }
    });
}

unsafe extern "system" fn set_views(list: vk::CommandBuffer, first: u32, count: u32, views: *const vk::Viewport) {
    if first == 0 {
        // SAFETY: the game's own array, alive for its call.
        looks(unsafe { all(views, count) });
    }
    if let Some(original) = VIEWS.get() {
        // SAFETY: the game's own arguments.
        unsafe { original(list, first, count, views) };
    }
}

unsafe extern "system" fn set_views2(list: vk::CommandBuffer, count: u32, views: *const vk::Viewport) {
    // SAFETY: the game's own array, alive for its call.
    looks(unsafe { all(views, count) });
    if let Some(original) = VIEWS2.get() {
        // SAFETY: the game's own arguments.
        unsafe { original(list, count, views) };
    }
}

fn looks(views: &[vk::Viewport]) {
    PICKER.with(|picker| {
        // One upside down begins at its bottom.
        if let Some(view) = views.first() {
            picker.click.view([view.x, view.y + view.height.min(0.)], [view.width, view.height.abs()]);
        }
    });
}

unsafe extern "system" fn barrier(
    list: vk::CommandBuffer,
    from: vk::PipelineStageFlags,
    to: vk::PipelineStageFlags,
    how: vk::DependencyFlags,
    memories: u32,
    memory: *const vk::MemoryBarrier<'_>,
    buffers: u32,
    buffer: *const vk::BufferMemoryBarrier<'_>,
    count: u32,
    images: *const vk::ImageMemoryBarrier<'_>,
) {
    // SAFETY: the game's own array, alive for its call.
    look(list, || unsafe { all(images, count) }.iter().map(|one| turned!(one)));
    if let Some(original) = BARRIER.get() {
        // SAFETY: the game's own arguments.
        unsafe { original(list, from, to, how, memories, memory, buffers, buffer, count, images) };
    }
}

unsafe extern "system" fn barrier2(list: vk::CommandBuffer, info: *const vk::DependencyInfo<'_>) {
    look(list, || {
        // SAFETY: the game's own description and its array, alive for its call.
        let images = unsafe { info.as_ref().map_or(&[][..], |info| all(info.p_image_memory_barriers, info.image_memory_barrier_count)) };
        images.iter().map(|one| turned!(one))
    });
    if let Some(original) = BARRIER2.get() {
        // SAFETY: the game's own arguments.
        unsafe { original(list, info) };
    }
}

struct Turned {
    image: vk::Image,
    part: vk::ImageSubresourceRange,
    families: [u32; 2],
    layouts: [vk::ImageLayout; 2],
}

fn look<I: Iterator<Item = Turned> + Clone>(list: vk::CommandBuffer, images: impl FnOnce() -> I) {
    PICKER.with(|picker| {
        let depths = images().filter(|one| one.part.aspect_mask.contains(vk::ImageAspectFlags::DEPTH));
        for one in firsts(depths, |one| one.image) {
            if done(&one) {
                picker.copy(list, one.image, one.part, one.layouts[0]);
            }
        }
    });
}

fn writes(layout: vk::ImageLayout) -> bool {
    matches!(
        layout,
        vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL
            | vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL
            | vk::ImageLayout::DEPTH_ATTACHMENT_STENCIL_READ_ONLY_OPTIMAL
            | vk::ImageLayout::ATTACHMENT_OPTIMAL
    )
}

/// The first level is written, and stays on its queue.
fn done(Turned { part, families, layouts: [from, to], .. }: &Turned) -> bool {
    (part.base_mip_level, part.base_array_layer) == (0, 0) && families[0] == families[1] && writes(*from) && !writes(*to)
}

/// # Safety
/// `at` has `count` of them, which may be none.
unsafe fn all<'a, T>(at: *const T, count: u32) -> &'a [T] {
    // SAFETY: as the caller says.
    if at.is_null() { &[] } else { unsafe { slice::from_raw_parts(at, count as usize) } }
}
