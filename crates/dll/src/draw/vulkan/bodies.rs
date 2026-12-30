//! The bodies of a frame, with their icons from the picture set for the rectangles over them.

use std::{slice::from_ref, sync::Arc};

use ash::{Device, vk};
use protocol::{Code, Shader};

use super::{
    mapped::Mapped,
    pipeline::{OUTPUT, Pipeline, graphics},
};
use crate::{
    draw::{
        body::{Body, INPUTS, Upload, code},
        scene::Scene,
        turns::TURNS,
    },
    error::Result,
    process::driver::{Driver, error},
};

/// Unused by the GPU when it goes.
pub struct Bodies {
    device: Arc<Device>,
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    /// Of `uploads`, from wherever a turn has its own.
    set: vk::DescriptorSet,
    /// One for each turn.
    uploads: Mapped<Upload>,
}

impl Bodies {
    /// `quads`: they share its pass and its pictures.
    pub fn new(device: &Arc<Device>, driver: &Driver, quads: &Pipeline, shader: Option<&Shader>) -> Result<Self> {
        let code = code(shader, Code::SpirV)?;
        let usage = vk::BufferUsageFlags::UNIFORM_BUFFER | vk::BufferUsageFlags::VERTEX_BUFFER;
        // Whatever fails, what was made goes with it.
        let mut made = Self {
            uploads: Mapped::new(device, &driver.gpu, TURNS, usage, vk::MemoryPropertyFlags::empty())?,
            device: device.clone(),
            pipeline: vk::Pipeline::null(),
            layout: vk::PipelineLayout::null(),
            set_layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            set: vk::DescriptorSet::null(),
        };
        let kind = vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC;
        // SAFETY: a live device; every description lives through its call.
        unsafe {
            let stages = vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT;
            let binding = [vk::DescriptorSetLayoutBinding::default().descriptor_type(kind).descriptor_count(1).stage_flags(stages)];
            let desc = vk::DescriptorSetLayoutCreateInfo::default().bindings(&binding);
            made.set_layout = device.create_descriptor_set_layout(&desc, None).map_err(error)?;
            // As the rectangles': what is set for one stays set for the other.
            let layouts = [quads.set_layout, made.set_layout];
            let desc = vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts).push_constant_ranges(from_ref(&OUTPUT));
            made.layout = device.create_pipeline_layout(&desc, None).map_err(error)?;
            let sizes = [vk::DescriptorPoolSize { ty: kind, descriptor_count: 1 }];
            let desc = vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&sizes);
            made.pool = device.create_descriptor_pool(&desc, None).map_err(error)?;
            let desc = vk::DescriptorSetAllocateInfo::default().descriptor_pool(made.pool).set_layouts(from_ref(&made.set_layout));
            made.set = device.allocate_descriptor_sets(&desc).map_err(error)?[0];
            let stage = [vk::DescriptorBufferInfo::default().buffer(made.uploads.buffer).range(Upload::BODIES)];
            let write = vk::WriteDescriptorSet::default().dst_set(made.set).descriptor_type(kind).buffer_info(&stage);
            device.update_descriptor_sets(&[write], &[]);
            made.pipeline = graphics(device, quads.pass, made.layout, code, &INPUTS, size_of::<Body>())?;
        }
        Ok(made)
    }

    /// # Safety
    /// The GPU is done with this turn.
    pub unsafe fn fill(&self, turn: usize, scene: &Scene) {
        // SAFETY: the caller's; there is an upload for each turn.
        unsafe { Upload::fill(self.uploads.at.add(turn), scene) };
    }

    /// Leaves its own pipeline and vertices set.
    ///
    /// # Safety
    /// `list` is being recorded for this turn, within the rectangles' pass, with the picture set.
    pub unsafe fn draw(&self, list: vk::CommandBuffer, turn: usize, count: usize) {
        let (at, graphics) = (turn * size_of::<Upload>(), vk::PipelineBindPoint::GRAPHICS);
        // SAFETY: the caller's.
        unsafe {
            self.device.cmd_bind_pipeline(list, graphics, self.pipeline);
            self.device.cmd_bind_descriptor_sets(list, graphics, self.layout, 1, &[self.set], &[at as u32]);
            self.device.cmd_bind_vertex_buffers(list, 0, &[self.uploads.buffer], &[at as u64 + Upload::BODIES]);
            self.device.cmd_draw(list, 4, count as u32, 0, 0);
        }
    }
}

impl Drop for Bodies {
    fn drop(&mut self) {
        // SAFETY: ours, unused by now; null is allowed.
        unsafe {
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}
