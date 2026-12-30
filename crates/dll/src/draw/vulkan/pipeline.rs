//! What draws the rectangles, for one format of the game's images.

use std::{ffi::CStr, slice::from_ref, sync::Arc};

use ash::{Device, vk};

use crate::{
    draw::{
        quad::{INPUTS, Quad},
        turns::PLACES,
    },
    error::Result,
    process::driver::error,
};

static CODE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/quad.spv"));

pub const COLOUR: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};

/// The `Output` of a frame.
pub const OUTPUT: vk::PushConstantRange = vk::PushConstantRange { stage_flags: vk::ShaderStageFlags::FRAGMENT, offset: 0, size: 16 };

/// Unused by the GPU when it goes.
pub struct Pipeline {
    device: Arc<Device>,
    pub pass: vk::RenderPass,
    pub layout: vk::PipelineLayout,
    pub pipeline: vk::Pipeline,
    /// One for each place of a picture.
    pub sets: Vec<vk::DescriptorSet>,
    pub set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    sampler: vk::Sampler,
}

impl Pipeline {
    pub fn new(device: &Arc<Device>, format: vk::Format) -> Result<Self> {
        // Whatever fails, what was made goes with it.
        let mut made = Self {
            device: device.clone(),
            pass: vk::RenderPass::null(),
            layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            sets: Vec::new(),
            set_layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            sampler: vk::Sampler::null(),
        };
        // SAFETY: a live device; every description lives through its call.
        unsafe {
            made.pass = pass(device, format)?;
            let clamp = vk::SamplerAddressMode::CLAMP_TO_EDGE;
            let linear = vk::SamplerCreateInfo::default()
                .mag_filter(vk::Filter::LINEAR)
                .min_filter(vk::Filter::LINEAR)
                .address_mode_u(clamp)
                .address_mode_v(clamp)
                .address_mode_w(clamp);
            made.sampler = device.create_sampler(&linear, None).map_err(error)?;
            let samplers = [made.sampler];
            let binding = |at, kind| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(at)
                    .descriptor_type(kind)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT)
            };
            let bindings =
                [binding(0, vk::DescriptorType::SAMPLED_IMAGE), binding(1, vk::DescriptorType::SAMPLER).immutable_samplers(&samplers)];
            let desc = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
            made.set_layout = device.create_descriptor_set_layout(&desc, None).map_err(error)?;
            let desc =
                vk::PipelineLayoutCreateInfo::default().set_layouts(from_ref(&made.set_layout)).push_constant_ranges(from_ref(&OUTPUT));
            made.layout = device.create_pipeline_layout(&desc, None).map_err(error)?;
            let size = |kind| vk::DescriptorPoolSize { ty: kind, descriptor_count: PLACES as u32 };
            let sizes = [size(vk::DescriptorType::SAMPLED_IMAGE), size(vk::DescriptorType::SAMPLER)];
            let desc = vk::DescriptorPoolCreateInfo::default().max_sets(PLACES as u32).pool_sizes(&sizes);
            made.pool = device.create_descriptor_pool(&desc, None).map_err(error)?;
            let layouts = [made.set_layout; PLACES];
            let desc = vk::DescriptorSetAllocateInfo::default().descriptor_pool(made.pool).set_layouts(&layouts);
            made.sets = device.allocate_descriptor_sets(&desc).map_err(error)?;
            made.pipeline = graphics(device, made.pass, made.layout, CODE, &INPUTS, size_of::<Quad>())?;
        }
        Ok(made)
    }

    /// Into a place no list reads.
    pub fn show(&self, place: usize, view: vk::ImageView) {
        let image = [vk::DescriptorImageInfo::default().image_view(view).image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let write = vk::WriteDescriptorSet::default()
            .dst_set(self.sets[place])
            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
            .image_info(&image);
        // SAFETY: live objects of one device.
        unsafe { self.device.update_descriptor_sets(&[write], &[]) };
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        // SAFETY: ours, unused by now; null is allowed.
        unsafe {
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device.destroy_descriptor_set_layout(self.set_layout, None);
            self.device.destroy_sampler(self.sampler, None);
            self.device.destroy_render_pass(self.pass, None);
        }
    }
}

/// `inputs`: four floats each of an instance, by their places in it.
pub unsafe fn graphics(
    device: &Device,
    pass: vk::RenderPass,
    layout: vk::PipelineLayout,
    code: &[u8],
    inputs: &[u32],
    stride: usize,
) -> Result<vk::Pipeline> {
    let words: Vec<u32> = code.as_chunks().0.iter().map(|bytes| u32::from_le_bytes(*bytes)).collect();
    let bindings = [vk::VertexInputBindingDescription { binding: 0, stride: stride as u32, input_rate: vk::VertexInputRate::INSTANCE }];
    let input =
        |(location, &offset)| vk::VertexInputAttributeDescription { location, binding: 0, format: vk::Format::R32G32B32A32_SFLOAT, offset };
    let inputs: Vec<_> = (0..).zip(inputs).map(input).collect();
    let input =
        vk::PipelineVertexInputStateCreateInfo::default().vertex_binding_descriptions(&bindings).vertex_attribute_descriptions(&inputs);
    let strip = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_STRIP);
    let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
    let raster = vk::PipelineRasterizationStateCreateInfo::default().line_width(1.);
    let samples = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let over = [vk::PipelineColorBlendAttachmentState::default()
        .blend_enable(true)
        .src_color_blend_factor(vk::BlendFactor::ONE)
        .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
        .src_alpha_blend_factor(vk::BlendFactor::ONE)
        .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
        .color_write_mask(vk::ColorComponentFlags::RGBA)];
    let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&over);
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&[vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR]);
    // SAFETY: live objects of one device; every description lives through its call.
    unsafe {
        let module = device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None).map_err(error)?;
        let stage = |kind, name: &'static CStr| vk::PipelineShaderStageCreateInfo::default().stage(kind).module(module).name(name);
        let stages = [stage(vk::ShaderStageFlags::VERTEX, c"vertex"), stage(vk::ShaderStageFlags::FRAGMENT, c"pixel")];
        let desc = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&input)
            .input_assembly_state(&strip)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&samples)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(layout)
            .render_pass(pass);
        let made = device.create_graphics_pipelines(vk::PipelineCache::null(), &[desc], None);
        device.destroy_shader_module(module, None);
        made.map(|pipelines| pipelines[0]).map_err(|(_, result)| error(result))
    }
}

/// Over what the game drew, from a presentable image to one.
unsafe fn pass(device: &Device, format: vk::Format) -> Result<vk::RenderPass> {
    let image = [vk::AttachmentDescription::default()
        .format(format)
        .samples(vk::SampleCountFlags::TYPE_1)
        .load_op(vk::AttachmentLoadOp::LOAD)
        .store_op(vk::AttachmentStoreOp::STORE)
        .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
        .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
        .initial_layout(vk::ImageLayout::PRESENT_SRC_KHR)
        .final_layout(vk::ImageLayout::PRESENT_SRC_KHR)];
    let target = [vk::AttachmentReference { attachment: 0, layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL }];
    let subpass = [vk::SubpassDescription::default().pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS).color_attachments(&target)];
    let output = vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT;
    let write = vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::COLOR_ATTACHMENT_WRITE;
    let order = [
        vk::SubpassDependency::default()
            .src_subpass(vk::SUBPASS_EXTERNAL)
            .dst_subpass(0)
            .src_stage_mask(output)
            .dst_stage_mask(output)
            .dst_access_mask(write),
        vk::SubpassDependency::default()
            .src_subpass(0)
            .dst_subpass(vk::SUBPASS_EXTERNAL)
            .src_stage_mask(output)
            .dst_stage_mask(vk::PipelineStageFlags::BOTTOM_OF_PIPE)
            .src_access_mask(write),
    ];
    let desc = vk::RenderPassCreateInfo::default().attachments(&image).subpasses(&subpass).dependencies(&order);
    // SAFETY: a live device; the description lives through the call.
    unsafe { device.create_render_pass(&desc, None) }.map_err(error)
}
