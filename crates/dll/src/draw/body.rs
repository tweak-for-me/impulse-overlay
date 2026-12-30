//! What stands at a mark, as the app's shader takes it, the same in every API.

use std::mem::offset_of;

use protocol::{Code, MAX_MARKS, Shader, Shape};

use super::{hdr::Output, scene::Scene};
use crate::error::{Error, Result};

pub const MAX_BODIES: usize = MAX_MARKS;

type Four = [f32; 4];

/// `Mark` of `overlay-shader`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Body {
    /// From the camera, and what one of its shape is there.
    pub at: Four,
    /// As the app put it, and its light.
    pub place: Four,
    /// Of the picture.
    pub sprite: Four,
    pub own: Four,
}

/// As those of a `Quad`.
pub const INPUTS: [u32; 4] =
    [offset_of!(Body, at) as u32, offset_of!(Body, place) as u32, offset_of!(Body, sprite) as u32, offset_of!(Body, own) as u32];

/// `Stage` of `overlay-shader`: what they stand in, all of them.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Stage {
    /// The screen's by the lens, then where the camera looks.
    pub right: Four,
    pub up: Four,
    pub forward: Four,
    /// The world's.
    pub upward: Four,
    /// In pixels, then the time in seconds.
    pub frame: Four,
    pub output: Output,
    pub numbers: [f32; Shape::NUMBERS],
}

impl Default for Stage {
    fn default() -> Self {
        let none = Four::default();
        let numbers = [0.; Shape::NUMBERS];
        Self { right: none, up: none, forward: none, upward: none, frame: none, output: Output::default(), numbers }
    }
}

/// What a frame's draw reads from memory the CPU writes. A constant buffer begins at a multiple of 256.
#[repr(C, align(256))]
pub struct Upload {
    pub stage: Stage,
    pub bodies: [Body; MAX_BODIES],
}

impl Upload {
    pub const BODIES: u64 = offset_of!(Self, bodies) as u64;

    /// # Safety
    /// `at` is mapped, whole, and nothing reads it.
    pub unsafe fn fill(at: *mut Self, scene: &Scene) {
        // SAFETY: the caller's.
        unsafe {
            (&raw mut (*at).stage).write(scene.stage());
            std::ptr::copy_nonoverlapping(scene.bodies.as_ptr(), (&raw mut (*at).bodies).cast(), scene.bodies.len().min(MAX_BODIES));
        }
    }
}

pub fn code(shader: Option<&Shader>, code: Code) -> Result<&[u8]> {
    let shader = shader.ok_or_else(|| Error::new("the app gave no shader"))?;
    shader.code(code).ok_or_else(|| Error::new(format!("the app's shader has no {code:?}")))
}

#[cfg(test)]
pub fn sample() -> Result<Shader> {
    overlay_shader::compile(include_str!("test.wgsl")).map_err(Error::new)
}
