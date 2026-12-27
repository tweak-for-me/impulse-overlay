//! The game's frame under Wine. A back buffer is a context's there, not the window's: with NVIDIA on XWayland Proton gives each context
//! textures of its own, and what ours draws nobody shows. So the frame goes to ours and back as a texture both contexts know.

use std::{
    ffi::{CStr, c_void},
    mem::{take, transmute},
    sync::{Mutex, PoisonError},
};

use windows::Win32::Graphics::OpenGL::{
    GL_BACK, GL_COLOR_BUFFER_BIT, GL_DRAW_BUFFER, GL_NEAREST, GL_READ_BUFFER, GL_RGBA, GL_RGBA8, GL_SCISSOR_TEST, GL_TEXTURE_2D,
    GL_UNSIGNED_BYTE,
};

use super::gl::Gl;

const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_READ_FRAMEBUFFER: u32 = 0x8CA8;
const GL_DRAW_FRAMEBUFFER: u32 = 0x8CA9;
const GL_READ_FRAMEBUFFER_BINDING: u32 = 0x8CAA;
const GL_DRAW_FRAMEBUFFER_BINDING: u32 = 0x8CA6;
const GL_FRAMEBUFFER_SRGB: u32 = 0x8DB9;

type Generate = unsafe extern "system" fn(i32, *mut u32);
type Delete = unsafe extern "system" fn(i32, *const u32);
type Bind = unsafe extern "system" fn(u32, u32);
type Attach = unsafe extern "system" fn(u32, u32, u32, u32, i32);
type Blit = unsafe extern "system" fn(i32, i32, i32, i32, i32, i32, i32, i32, u32, u32);

/// Textures outlive our context: the game's keeps what both know. They go with the next one of ours that draws.
static GONE: Mutex<Vec<u32>> = Mutex::new(Vec::new());

pub struct Back {
    generate: Generate,
    delete: Delete,
    bind: Bind,
    attach: Attach,
    blit: Blit,
    texture: u32,
    /// Of our context: framebuffers are not shared.
    framebuffer: u32,
    size: (i32, i32),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Way {
    ToUs,
    ToTheGame,
}

impl Back {
    /// With our context current, which shares with the game's. `None` before OpenGL 3.
    pub fn new(gl: &Gl) -> Option<Self> {
        let entry = |name: &CStr| {
            // SAFETY: the same functions serve every context there.
            let found = unsafe { (gl.wglGetProcAddress)(name.as_ptr()) };
            (!found.is_null()).then_some(found)
        };
        // SAFETY: the functions have the types their names say.
        let mut back = unsafe {
            Self {
                generate: transmute::<*const c_void, Generate>(entry(c"glGenFramebuffers")?),
                delete: transmute::<*const c_void, Delete>(entry(c"glDeleteFramebuffers")?),
                bind: transmute::<*const c_void, Bind>(entry(c"glBindFramebuffer")?),
                attach: transmute::<*const c_void, Attach>(entry(c"glFramebufferTexture2D")?),
                blit: transmute::<*const c_void, Blit>(entry(c"glBlitFramebuffer")?),
                texture: gl.texture(),
                framebuffer: 0,
                size: (0, 0),
            }
        };
        // SAFETY: our context is current.
        unsafe { (back.generate)(1, &mut back.framebuffer) };
        Some(back)
    }

    pub fn fits(&self, size: (i32, i32)) -> bool {
        self.size == size
    }

    /// With our context current: what it draws lands in the texture.
    pub fn target(&mut self, gl: &Gl, size: (i32, i32)) {
        let gone = take(&mut *GONE.lock().unwrap_or_else(PoisonError::into_inner));
        for id in gone {
            // SAFETY: our context is current; a name it does not know is no error.
            unsafe { (gl.glDeleteTextures)(1, &id) };
        }
        // SAFETY: our context is current, no pixels are read.
        unsafe {
            (self.bind)(GL_DRAW_FRAMEBUFFER, self.framebuffer);
            if self.size != size {
                let (width, height) = size;
                (gl.glBindTexture)(GL_TEXTURE_2D, self.texture);
                (gl.glTexImage2D)(GL_TEXTURE_2D, 0, GL_RGBA8 as i32, width, height, 0, GL_RGBA, GL_UNSIGNED_BYTE, std::ptr::null());
                (self.attach)(GL_DRAW_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, self.texture, 0);
                self.size = size;
            }
        }
    }

    /// With the game's context current, whose state is as it was after it. A framebuffer for each copy: a game may have several contexts,
    /// and none of them is there when we go.
    pub fn copy(&self, gl: &Gl, way: Way) {
        let get = |name| {
            let mut value = 0;
            // SAFETY: one number each.
            unsafe { (gl.glGetIntegerv)(name, &mut value) };
            value as u32
        };
        let (width, height) = self.size;
        // SAFETY: the game's context is current, and every change is taken back.
        unsafe {
            let bound = [(GL_READ_FRAMEBUFFER, GL_READ_FRAMEBUFFER_BINDING), (GL_DRAW_FRAMEBUFFER, GL_DRAW_FRAMEBUFFER_BINDING)]
                .map(|(target, name)| (target, get(name)));
            // A copy obeys both.
            let on = [GL_SCISSOR_TEST, GL_FRAMEBUFFER_SRGB].map(|name| (name, (gl.glIsEnabled)(name) != 0));
            for (name, _) in on.iter().filter(|(_, on)| *on) {
                (gl.glDisable)(*name);
            }
            let (ours, games, buffer, choose) = match way {
                Way::ToUs => (GL_DRAW_FRAMEBUFFER, GL_READ_FRAMEBUFFER, GL_READ_BUFFER, gl.glReadBuffer),
                Way::ToTheGame => (GL_READ_FRAMEBUFFER, GL_DRAW_FRAMEBUFFER, GL_DRAW_BUFFER, gl.glDrawBuffer),
            };
            let mut framebuffer = 0;
            (self.generate)(1, &mut framebuffer);
            (self.bind)(ours, framebuffer);
            (self.attach)(ours, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, self.texture, 0);
            (self.bind)(games, 0);
            let chosen = get(buffer);
            if chosen != GL_BACK {
                choose(GL_BACK);
            }
            (self.blit)(0, 0, width, height, 0, 0, width, height, GL_COLOR_BUFFER_BIT, GL_NEAREST);
            if chosen != GL_BACK {
                choose(chosen);
            }
            for (target, framebuffer) in bound {
                (self.bind)(target, framebuffer);
            }
            (self.delete)(1, &framebuffer);
            for (name, _) in on.iter().filter(|(_, on)| *on) {
                (gl.glEnable)(*name);
            }
        }
    }

    /// Our context goes, with these textures of its layers.
    pub fn leave(&self, layers: impl Iterator<Item = u32>) {
        GONE.lock().unwrap_or_else(PoisonError::into_inner).extend(layers.chain([self.texture]));
    }
}
