//! The host's textures in the game's device: the same memory, taken by name. The game need not have asked for an extension: its
//! driver takes them anyway.

use std::sync::Arc;

use ash::{Device, vk};
use windows::core::Result;

use super::pipeline::COLOUR;
use crate::{
    draw::scene::{Batch, texture_names},
    process::driver::{Driver, error},
};

/// Of one surface. Nothing reads them any more when they go.
pub struct Pictures {
    device: Arc<Device>,
    pictures: Vec<Picture>,
}

#[derive(Default)]
struct Picture {
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
}

fn handle_type(batch: &Batch, d3d12: Option<vk::Extent3D>) -> Result<vk::ExternalMemoryHandleTypeFlags> {
    if !protocol::Picture::is_d3d12(batch.surface) {
        return Ok(vk::ExternalMemoryHandleTypeFlags::D3D11_TEXTURE);
    }
    if d3d12.is_some_and(|max| batch.size.0 <= max.width && batch.size.1 <= max.height) {
        return Ok(vk::ExternalMemoryHandleTypeFlags::D3D12_RESOURCE);
    }
    Err(error(vk::Result::ERROR_FORMAT_NOT_SUPPORTED))
}

impl Pictures {
    pub fn open(device: &Arc<Device>, driver: &Driver, batch: &Batch) -> Result<Self> {
        let kind = handle_type(batch, driver.gpu.d3d12)?;
        // Whatever fails, what was made goes with it.
        let mut made = Self { device: device.clone(), pictures: Vec::new() };
        for name in texture_names(batch) {
            made.pictures.push(Picture::default());
            let Some(picture) = made.pictures.last_mut() else { break };
            let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(kind);
            let desc = vk::ImageCreateInfo::default()
                .push_next(&mut external)
                .image_type(vk::ImageType::TYPE_2D)
                .format(vk::Format::B8G8R8A8_UNORM)
                .extent(vk::Extent3D { width: batch.size.0, height: batch.size.1, depth: 1 })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .usage(vk::ImageUsageFlags::SAMPLED);
            // SAFETY: a live device; the name and the descriptions live through the calls.
            unsafe {
                picture.image = device.create_image(&desc, None).map_err(error)?;
                let needs = device.get_image_memory_requirements(picture.image);
                let mut alone = vk::MemoryDedicatedAllocateInfo::default().image(picture.image);
                let mut by_name = vk::ImportMemoryWin32HandleInfoKHR::default().handle_type(kind).name(name.as_ptr());
                let desc = vk::MemoryAllocateInfo::default()
                    .allocation_size(needs.size)
                    .memory_type_index(driver.gpu.memory_type(needs.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)?)
                    .push_next(&mut by_name)
                    .push_next(&mut alone);
                picture.memory = device.allocate_memory(&desc, None).map_err(error)?;
                device.bind_image_memory(picture.image, picture.memory, 0).map_err(error)?;
                let view = vk::ImageViewCreateInfo::default()
                    .image(picture.image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(vk::Format::B8G8R8A8_UNORM)
                    .subresource_range(COLOUR);
                picture.view = device.create_image_view(&view, None).map_err(error)?;
            }
        }
        Ok(made)
    }

    pub fn views(&self) -> impl Iterator<Item = vk::ImageView> {
        self.pictures.iter().map(|picture| picture.view)
    }

    /// Belongs to the host's device between our lists.
    pub fn handover(&self, slot: usize, family: u32, to_us: bool) -> vk::ImageMemoryBarrier<'static> {
        let (outside, read) = (vk::ImageLayout::GENERAL, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
        let barrier = vk::ImageMemoryBarrier::default().image(self.pictures[slot].image).subresource_range(COLOUR);
        if to_us {
            barrier
                .old_layout(outside)
                .new_layout(read)
                .src_queue_family_index(vk::QUEUE_FAMILY_EXTERNAL)
                .dst_queue_family_index(family)
                .dst_access_mask(vk::AccessFlags::SHADER_READ)
        } else {
            barrier
                .old_layout(read)
                .new_layout(outside)
                .src_queue_family_index(family)
                .dst_queue_family_index(vk::QUEUE_FAMILY_EXTERNAL)
                .src_access_mask(vk::AccessFlags::SHADER_READ)
        }
    }
}

#[test]
fn a_copy_import_needs_support_for_the_actual_size() -> Result<()> {
    let picture = protocol::Picture::new(protocol::Api::Vulkan, 1, 32, 16);
    let mut batch = Batch { session: 1, layer: 0, surface: picture.surface, size: (32, 16), slot: 0, first: 0, count: 1 };
    let max = Some(vk::Extent3D { width: 32, height: 16, depth: 1 });
    assert!(handle_type(&batch, max)? == vk::ExternalMemoryHandleTypeFlags::D3D11_TEXTURE);
    batch.surface = picture.d3d12().surface;
    assert!(handle_type(&batch, None).is_err());
    assert!(handle_type(&batch, max)? == vk::ExternalMemoryHandleTypeFlags::D3D12_RESOURCE);
    batch.size.1 += 1;
    assert!(handle_type(&batch, max).is_err());
    Ok(())
}

impl Drop for Pictures {
    fn drop(&mut self) {
        for picture in &self.pictures {
            // SAFETY: ours, unread by now; null is allowed.
            unsafe {
                self.device.destroy_image_view(picture.view, None);
                self.device.destroy_image(picture.image, None);
                self.device.free_memory(picture.memory, None);
            }
        }
    }
}
