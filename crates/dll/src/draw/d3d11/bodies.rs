//! The bodies of a frame, with their icons from the picture set for the rectangles over them.

use protocol::{Code, Shader};
use windows::Win32::Graphics::Direct3D11::*;

use super::{Shaders, dynamic, fill};
use crate::{
    draw::{
        body::{Body, INPUTS, MAX_BODIES, Stage, code},
        scene::Scene,
    },
    error::Result,
};

pub struct Bodies {
    shaders: Shaders,
    bodies: ID3D11Buffer,
    stage: ID3D11Buffer,
}

impl Bodies {
    pub fn new(device: &ID3D11Device, shader: Option<&Shader>) -> Result<Self> {
        Ok(Self {
            shaders: Shaders::new(device, code(shader, Code::Vertex4)?, code(shader, Code::Pixel4)?, &INPUTS, 1)?,
            bodies: dynamic(device, MAX_BODIES * size_of::<Body>(), D3D11_BIND_VERTEX_BUFFER)?,
            stage: dynamic(device, size_of::<Stage>(), D3D11_BIND_CONSTANT_BUFFER)?,
        })
    }

    pub fn set_up(&self, context: &ID3D11DeviceContext1) {
        let stage = [Some(self.stage.clone())];
        // SAFETY: live objects of one device, in our own state.
        unsafe {
            context.IASetVertexBuffers(1, 1, Some(&Some(self.bodies.clone())), Some(&(size_of::<Body>() as u32)), Some(&0));
            context.VSSetConstantBuffers(1, Some(&stage));
            context.PSSetConstantBuffers(1, Some(&stage));
        }
    }

    pub fn fill(&self, context: &ID3D11DeviceContext1, scene: &Scene) -> Result<()> {
        fill(context, &self.stage, &[scene.stage()])?;
        fill(context, &self.bodies, &scene.bodies[..scene.bodies.len().min(MAX_BODIES)])
    }

    /// Leaves its own shaders set.
    pub fn draw(&self, context: &ID3D11DeviceContext1, count: usize) {
        self.shaders.set(context);
        // SAFETY: live objects of one device, in our own state.
        unsafe { context.DrawInstanced(4, count as u32, 0, 0) };
    }
}
