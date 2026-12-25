use std::{ffi::CStr, slice::from_ref};

use ash::{Device, vk};

use super::{Config, FORMATS, Result};
use crate::game::CLEAR;

#[derive(Default)]
pub(super) struct Raster {
    pub pass: vk::RenderPass,
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    area: vk::Rect2D,
    probes: [vk::ClearRect; 2],
    constants: [u8; 16],
}

impl Raster {
    pub fn init(&mut self, device: &Device, config: Config) -> Result<()> {
        let (width, height) = config.target();
        let area = vk::Rect2D::default().extent(vk::Extent2D { width, height });
        let probes = config.probes().map(|r| {
            let rect = vk::Rect2D::default()
                .offset(vk::Offset2D { x: r.left, y: r.top })
                .extent(vk::Extent2D { width: (r.right - r.left) as u32, height: (r.bottom - r.top) as u32 });
            vk::ClearRect::default().rect(rect).layer_count(1)
        });
        let constants = config.constants().map(u32::to_ne_bytes).as_flattened().try_into()?;
        let attachment = vk::AttachmentDescription::default()
            .format(FORMATS[0])
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::DONT_CARE)
            .store_op(vk::AttachmentStoreOp::STORE)
            .final_layout(vk::ImageLayout::PRESENT_SRC_KHR);
        let reference = vk::AttachmentReference::default().layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
        let subpass = vk::SubpassDescription::default().color_attachments(from_ref(&reference));
        let desc = vk::RenderPassCreateInfo::default().attachments(from_ref(&attachment)).subpasses(from_ref(&subpass));
        let code: Vec<_> =
            include_bytes!(concat!(env!("OUT_DIR"), "/raster.spv")).as_chunks().0.iter().map(|v| u32::from_le_bytes(*v)).collect();
        // SAFETY: descriptions borrow only locals. The pipeline owns the compiled code after creation.
        unsafe {
            self.area = area;
            self.probes = probes;
            self.constants = constants;
            self.pass = device.create_render_pass(&desc, None)?;
            let range = vk::PushConstantRange::default().size(16).stage_flags(vk::ShaderStageFlags::FRAGMENT);
            self.layout =
                device.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().push_constant_ranges(from_ref(&range)), None)?;
            let shader = device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)?;
            let stage = |kind, name: &'static CStr| vk::PipelineShaderStageCreateInfo::default().stage(kind).module(shader).name(name);
            let stages = [stage(vk::ShaderStageFlags::VERTEX, c"vertex"), stage(vk::ShaderStageFlags::FRAGMENT, c"pixel")];
            let input = vk::PipelineVertexInputStateCreateInfo::default();
            let topology = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
            let view = vk::Viewport::default().width(width as f32).height(height as f32).max_depth(1.);
            let viewport = vk::PipelineViewportStateCreateInfo::default().viewports(from_ref(&view)).scissors(from_ref(&area));
            let raster = vk::PipelineRasterizationStateCreateInfo::default().line_width(1.);
            let samples = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
            let channels = vk::PipelineColorBlendAttachmentState::default().color_write_mask(vk::ColorComponentFlags::RGBA);
            let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(from_ref(&channels));
            let desc = vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(&input)
                .input_assembly_state(&topology)
                .viewport_state(&viewport)
                .rasterization_state(&raster)
                .multisample_state(&samples)
                .color_blend_state(&blend)
                .layout(self.layout)
                .render_pass(self.pass);
            let made = device.create_graphics_pipelines(vk::PipelineCache::null(), &[desc], None);
            device.destroy_shader_module(shader, None);
            self.pipeline = made.map_err(|(_, error)| error)?[0];
            Ok(())
        }
    }

    pub fn record(&self, device: &Device, list: vk::CommandBuffer, frame: vk::Framebuffer, pool: vk::QueryPool, first: u32) -> Result<()> {
        let begin = vk::RenderPassBeginInfo::default().render_pass(self.pass).framebuffer(frame).render_area(self.area);
        let clear = vk::ClearAttachment::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: CLEAR } });
        // SAFETY: the previous use of this command buffer and its two queries has finished.
        unsafe {
            device.begin_command_buffer(list, &vk::CommandBufferBeginInfo::default())?;
            // Timestamp spans are summed. Do not overlap the previous frame's work on another image.
            let all = vk::PipelineStageFlags::ALL_COMMANDS;
            device.cmd_pipeline_barrier(list, all, all, vk::DependencyFlags::empty(), &[], &[], &[]);
            device.cmd_reset_query_pool(list, pool, first, 2);
            device.cmd_write_timestamp(list, vk::PipelineStageFlags::TOP_OF_PIPE, pool, first);
            device.cmd_begin_render_pass(list, &begin, vk::SubpassContents::INLINE);
            device.cmd_bind_pipeline(list, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
            device.cmd_push_constants(list, self.layout, vk::ShaderStageFlags::FRAGMENT, 0, &self.constants);
            device.cmd_draw(list, 3, 1, 0, 0);
            device.cmd_clear_attachments(list, &[clear], &self.probes);
            device.cmd_end_render_pass(list);
            device.cmd_write_timestamp(list, vk::PipelineStageFlags::BOTTOM_OF_PIPE, pool, first + 1);
            device.end_command_buffer(list)?;
        }
        Ok(())
    }

    pub fn destroy(&self, device: &Device) {
        // SAFETY: the caller drained the device and destroyed the framebuffers.
        unsafe {
            device.destroy_pipeline(self.pipeline, None);
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_render_pass(self.pass, None);
        }
    }
}
