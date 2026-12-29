//! Depth written by clears: a wall in a square, something else beside it, and both gone by the Present.

use std::slice::from_ref;

use ash::vk;

use super::Game;
use crate::{
    Result,
    game::{
        FIXED, HWND,
        pick::{Mode, Walk, square},
    },
};

const DEPTH: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: vk::ImageAspectFlags::DEPTH,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};

#[derive(Clone, Copy)]
struct Depth {
    size: (u32, u32),
    image: vk::Image,
    view: vk::ImageView,
    /// Null with dynamic rendering.
    pass: vk::RenderPass,
    frame: vk::Framebuffer,
}

/// Goes with the process, as does the game.
fn depth(game: &Game, newer: bool, size: (u32, u32), copied: vk::ImageUsageFlags) -> Result<Depth> {
    let (width, height) = size;
    let device = &game.base.device;
    // A stencil doubles the memory of a texel.
    let format = if newer { vk::Format::D32_SFLOAT } else { vk::Format::D32_SFLOAT_S8_UINT };
    let desc = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(format)
        .extent(vk::Extent3D { width, height, depth: 1 })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .usage(vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | copied);
    // SAFETY: every description lives through its call.
    unsafe {
        let image = device.create_image(&desc, None)?;
        let needs = device.get_image_memory_requirements(image);
        let kind = needs.memory_type_bits.trailing_zeros();
        let memory =
            device.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(kind), None)?;
        device.bind_image_memory(image, memory, 0)?;
        let desc = vk::ImageViewCreateInfo::default()
            .image(image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(format)
            .subresource_range(vk::ImageSubresourceRange { aspect_mask: aspects(newer), ..DEPTH });
        let view = device.create_image_view(&desc, None)?;
        let (mut pass, mut frame) = (vk::RenderPass::null(), vk::Framebuffer::null());
        if !newer {
            let depth = vk::AttachmentDescription::default()
                .format(format)
                .samples(vk::SampleCountFlags::TYPE_1)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .initial_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL)
                .final_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL);
            let used = vk::AttachmentReference { attachment: 0, layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL };
            let part = vk::SubpassDescription::default().depth_stencil_attachment(&used);
            let desc = vk::RenderPassCreateInfo::default().attachments(from_ref(&depth)).subpasses(from_ref(&part));
            pass = device.create_render_pass(&desc, None)?;
            let desc =
                vk::FramebufferCreateInfo::default().render_pass(pass).attachments(from_ref(&view)).width(width).height(height).layers(1);
            frame = device.create_framebuffer(&desc, None)?;
        }
        Ok(Depth { size, image, view, pass, frame })
    }
}

fn aspects(newer: bool) -> vk::ImageAspectFlags {
    if newer { vk::ImageAspectFlags::DEPTH } else { vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL }
}

/// As it is written, and as it is read.
fn layouts(newer: bool) -> [vk::ImageLayout; 2] {
    if newer {
        [vk::ImageLayout::ATTACHMENT_OPTIMAL, vk::ImageLayout::READ_ONLY_OPTIMAL]
    } else {
        [vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL, vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL]
    }
}

fn turn(game: &Game, of: Depth, from: vk::ImageLayout, to: vk::ImageLayout) {
    let any = vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE;
    let barrier = vk::ImageMemoryBarrier::default()
        .image(of.image)
        .subresource_range(vk::ImageSubresourceRange { aspect_mask: aspects(of.pass == vk::RenderPass::null()), ..DEPTH })
        .old_layout(from)
        .new_layout(to)
        .src_access_mask(any)
        .dst_access_mask(any);
    let (all, none) = (vk::PipelineStageFlags::ALL_COMMANDS, vk::DependencyFlags::empty());
    // SAFETY: live objects of one device, outside a pass.
    unsafe { game.base.device.cmd_pipeline_barrier(game.list, all, all, none, &[], &[], &[barrier]) };
}

/// All of it `far`, with a slope in the square.
fn pass(game: &Game, of: Depth, mode: &Mode, far: f32, point: Option<f32>) {
    let newer = mode.newer;
    let [written, _] = layouts(newer);
    let device = &game.base.device;
    let value = |depth| vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth, stencil: 0 } };
    let depth = vk::RenderingAttachmentInfo::default()
        .image_view(of.view)
        .image_layout(written)
        .load_op(vk::AttachmentLoadOp::CLEAR)
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(value(far));
    // An engine draws to all of the texture, and the view is told by the viewport. This one is upside down.
    let (width, height) = of.size;
    let area = vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width, height } };
    let view = mode.view();
    let view = vk::Viewport { y: view.1 as f32, width: view.0 as f32, height: -(view.1 as f32), max_depth: 1., ..Default::default() };
    let desc = vk::RenderingInfo::default().render_area(area).layer_count(1).depth_attachment(&depth);
    let far = value(far);
    let whole =
        vk::RenderPassBeginInfo::default().render_pass(of.pass).framebuffer(of.frame).render_area(area).clear_values(from_ref(&far));
    turn(game, of, vk::ImageLayout::UNDEFINED, written);
    // SAFETY: live objects of one device.
    unsafe {
        if newer {
            device.cmd_begin_rendering(game.list, &desc);
        } else {
            device.cmd_begin_render_pass(game.list, &whole, vk::SubpassContents::INLINE);
        }
        device.cmd_set_viewport(game.list, 0, from_ref(&view));
        for (point, (row, part)) in point.into_iter().flat_map(|point| mode.slope().map(move |row| (point, row))) {
            let clear =
                vk::ClearAttachment { aspect_mask: vk::ImageAspectFlags::DEPTH, color_attachment: 0, clear_value: value(point * part) };
            let rect = vk::Rect2D {
                offset: vk::Offset2D { x: row.left, y: row.top },
                extent: vk::Extent2D { width: (row.right - row.left) as u32, height: 1 },
            };
            let row = vk::ClearRect { rect, base_array_layer: 0, layer_count: 1 };
            device.cmd_clear_attachments(game.list, from_ref(&clear), from_ref(&row));
        }
        if newer {
            device.cmd_end_rendering(game.list);
        } else {
            device.cmd_end_render_pass(game.list);
        }
    }
}

/// To all of the screen, without depth.
fn shallow(game: &Game) {
    let extent = vk::Extent2D { width: FIXED.0, height: FIXED.1 };
    let desc = vk::RenderingInfo::default().render_area(extent.into()).layer_count(1);
    let view = vk::Viewport { width: FIXED.0 as f32, height: FIXED.1 as f32, max_depth: 1., ..Default::default() };
    // SAFETY: a live list of the device.
    unsafe {
        game.base.device.cmd_begin_rendering(game.list, &desc);
        game.base.device.cmd_set_viewport(game.list, 0, from_ref(&view));
        game.base.device.cmd_end_rendering(game.list);
    }
}

pub fn run(window: HWND, mut walk: Walk, mode: &Mode) -> Result<()> {
    let mut game = Game::with(window, true)?;
    let (newer, size) = (mode.newer, mode.texture());
    let copied = vk::ImageUsageFlags::TRANSFER_SRC;
    let [mut scene, mut other] = [depth(&game, newer, size, copied)?, depth(&game, newer, size, copied)?];
    // With a stencil it would take about as much as the scene without one.
    let shadows = depth(&game, newer, (512, 512), copied)?;
    let ([written, read], mut frame) = (layouts(newer), 0);
    while walk.step().is_some() {
        frame += 1;
        // As after a change of the settings. The first ones are older than any hook, these are for no copy.
        if frame % 100 == 0 {
            let none = vk::ImageUsageFlags::empty();
            (scene, other) = (depth(&game, newer, size, none)?, depth(&game, newer, size, none)?);
        }
        let point = walk.depth();
        game.show(square(), |game| {
            pass(game, shadows, mode, 0.5, None);
            turn(game, shadows, written, read);
            pass(game, other, mode, 0.25, None);
            turn(game, other, written, read);
            // Twice, as a pass before the main one does.
            for value in [point / 2., point] {
                pass(game, scene, mode, 0., Some(value));
                turn(game, scene, written, read);
            }
            pass(game, scene, mode, 1., None);
            pass(game, other, mode, 1., None);
            if newer {
                shallow(game);
            }
        })?;
    }
    Ok(())
}
