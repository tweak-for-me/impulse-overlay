//! A compatibility context of our own on the game's window: its state is ours, and so the game's is never touched. Both draw into the same
//! back buffer, because that belongs to the window. Not under Wine: see `back`.

use std::ffi::CStr;

use super::{
    back::{Back, Way},
    interop::Interop,
};
use protocol::{Picture, pixels::Rect};
use windows::Win32::Graphics::OpenGL::{GL_QUADS, GL_UNPACK_ROW_LENGTH};

use windows::Win32::{
    Foundation::HWND,
    Graphics::OpenGL::{
        GL_BGRA_EXT, GL_BLEND, GL_MAX_TEXTURE_SIZE, GL_ONE, GL_ONE_MINUS_SRC_ALPHA, GL_RGBA8, GL_TEXTURE_2D, GL_UNSIGNED_BYTE, GL_VERSION,
        HGLRC,
    },
};

use super::{
    Image,
    gl::{self, Gl},
};
use crate::{
    draw::{
        pixels::{Pixels, Published},
        scene::{LAYERS, Scene, UI},
    },
    error::{Error, Result},
    process::library::wine,
};

/// BGRA, clamping to the edge and pictures of any size are all in the core of it.
const MIN_VERSION: (u32, u32) = (2, 0);

pub struct Renderer {
    gl: &'static Gl,
    context: HGLRC,
    window: HWND,
    format: i32,
    largest: i32,
    pixels: Pixels,
    interop: Option<Box<Interop>>,
    /// Under Wine, with the game's context it was made for.
    back: Option<Box<(HGLRC, Back)>>,
    layers: [Option<Texture>; LAYERS],
    pub publication: Option<protocol::Publication>,
}

// SAFETY: the context is current on one thread at a time, and only while `draw` runs.
unsafe impl Send for Renderer {}

struct Texture {
    number: u32,
    size: (u32, u32),
    revision: u64,
    id: u32,
}

impl Renderer {
    pub fn new(image: &Image) -> Result<Self> {
        let gl = gl::get()?;
        // SAFETY: the game's own DC, the one its context is current on.
        let context = unsafe { (gl.wglCreateContext)(image.dc) };
        if context.is_invalid() {
            return Err(Error::from_thread());
        }
        // SAFETY: both contexts are live, ours still without anything of its own.
        let shared = unsafe {
            let game = (gl.wglGetCurrentContext)();
            (wine() && (gl.wglShareLists)(game, context).as_bool()).then_some(game)
        };
        let mut renderer = Self {
            gl,
            context,
            window: image.frame.window,
            format: image.format,
            largest: 0,
            pixels: Pixels::default(),
            interop: None,
            back: None,
            layers: Default::default(),
            publication: None,
        };
        renderer.largest = renderer.probe(image, shared)?;
        Ok(renderer)
    }

    /// The context belongs to a pixel format of a window: no DC is kept.
    pub fn serves(&self, image: &Image) -> bool {
        // SAFETY: a plain query. A new context of the game's knows nothing of what we shared with the last.
        let game = |context| context == unsafe { (self.gl.wglGetCurrentContext)() };
        self.window == image.frame.window && self.format == image.format && self.back.as_ref().is_none_or(|back| game(back.0))
    }

    /// False when nothing was drawn.
    pub fn draw(&mut self, image: &Image, scene: &Scene, block: &protocol::Block) -> Result<bool> {
        let size = (image.frame.width as i32, image.frame.height as i32);
        if scene.batches.is_empty() || self.back.is_none() {
            return self.paint(image, scene, block);
        }
        let (gl, context) = (self.gl, self.context);
        if let Some((_, back)) = self.back.as_deref_mut().filter(|(_, back)| !back.fits(size)) {
            let _bound = gl.bind(image.dc, context)?;
            back.target(gl, size);
        }
        let copy = |renderer: &Self, way| renderer.back.iter().for_each(|back| back.1.copy(gl, way));
        copy(self, Way::ToUs);
        let drawn = self.paint(image, scene, block);
        copy(self, Way::ToTheGame);
        drawn
    }

    fn paint(&mut self, image: &Image, scene: &Scene, block: &protocol::Block) -> Result<bool> {
        if scene.batches.is_empty() && !self.interop.as_ref().is_some_and(|interop| interop.pending()) {
            return Ok(false);
        }
        let gl = self.gl;
        let _bound = gl.bind(image.dc, self.context)?;
        if let Some(interop) = &mut self.interop {
            interop.finish_reads(gl, &self.pixels, scene);
        }
        if scene.batches.is_empty() {
            return Ok(false);
        }
        let (width, height) = (image.frame.width as i32, image.frame.height as i32);
        if let Some((_, back)) = self.back.as_deref_mut() {
            back.target(gl, (width, height));
        }
        // SAFETY: our context is current.
        unsafe { (gl.glViewport)(0, 0, width, height) };
        self.publication = None;
        let mut drawn = false;
        for batch in &scene.batches {
            let (Some(slot), Some(quads)) = (self.layers.get_mut(batch.layer), scene.quads.get(batch.first..batch.first + batch.count))
            else {
                continue;
            };
            if let Some(interop) = &mut self.interop {
                interop.retire(gl, batch);
            }
            if let Some(old) = slot.take_if(|old| (old.number, old.size) != (batch.surface, batch.size)) {
                // SAFETY: our context is current.
                unsafe { (gl.glDeleteTextures)(1, &old.id) };
            }
            let Some(published) = self.pixels.published(batch, scene.generation, block) else { continue };
            // SAFETY: the private context supports quads, with one begin/end pair per layer.
            let draw = |id| unsafe {
                (gl.glBindTexture)(GL_TEXTURE_2D, id);
                (gl.glBegin)(GL_QUADS);
                for quad in quads {
                    let (place, part) = (quad.place, quad.part);
                    for (x, y) in [(0., 0.), (1., 0.), (1., 1.), (0., 1.)] {
                        (gl.glTexCoord2f)(part[0] + x * part[2], part[1] + y * part[3]);
                        (gl.glVertex2f)(place[0] + x * place[2], place[1] - y * place[3]);
                    }
                }
                (gl.glEnd)();
            };
            let revision = if Picture::interop(batch.surface) {
                let Some(interop) = &mut self.interop else {
                    published.view.fallback();
                    continue;
                };
                interop.draw(gl, &published, draw)
            } else {
                upload(gl, self.largest, &published, slot).map(|(id, revision)| {
                    draw(id);
                    revision
                })
            };
            if let Some(revision) = revision {
                drawn = true;
                if batch.layer == UI {
                    self.publication = Some(protocol::Publication { surface: batch.surface, revision });
                }
            }
        }
        gl.check()?;
        Ok(drawn)
    }

    pub fn adapter(&self) -> u64 {
        self.interop.as_ref().map_or(0, |interop| interop.adapter)
    }

    fn probe(&mut self, image: &Image, shared: Option<HGLRC>) -> Result<i32> {
        let gl = self.gl;
        let _bound = gl.bind(image.dc, self.context)?;
        let mut largest = 0;
        // SAFETY: our context is current; the string is the driver's, valid while it is.
        let text = unsafe {
            let text = (gl.glGetString)(GL_VERSION);
            (gl.glGetIntegerv)(GL_MAX_TEXTURE_SIZE, &mut largest);
            (!text.is_null()).then(|| CStr::from_ptr(text.cast()).to_string_lossy().into_owned())
        };
        let text = text.unwrap_or_default();
        if version(&text).is_none_or(|found| found < MIN_VERSION) {
            return Err(Error::new(format!("OpenGL \"{text}\" is too old")));
        }
        // SAFETY: this state belongs only to our context and never changes between frames.
        unsafe {
            (gl.glEnable)(GL_TEXTURE_2D);
            (gl.glEnable)(GL_BLEND);
            (gl.glBlendFunc)(GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
            (gl.glColor4f)(1., 1., 1., 1.);
        }
        self.back = shared.and_then(|game| Some(Box::new((game, Back::new(gl)?))));
        gl.check()?;
        self.interop = Interop::probe(gl).map(Box::new);
        Ok(largest)
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        if let Some((_, back)) = self.back.as_deref() {
            back.leave(self.layers.iter().flatten().map(|texture| texture.id));
        }
        // SAFETY: it is never current but while a draw runs. What it holds goes with it.
        let _ = unsafe { (self.gl.wglDeleteContext)(self.context) };
    }
}

fn upload(gl: &Gl, largest: i32, published: &Published<'_>, slot: &mut Option<Texture>) -> Option<(u32, u64)> {
    let batch = published.batch;
    let (width, height) = (batch.size.0 as i32, batch.size.1 as i32);
    if width > largest || height > largest {
        return None;
    }
    let read = published.read().filter(|read| read.len() >= width as usize * height as usize * 4);
    // SAFETY: our context is current, and the lease holds `width * height * 4` bytes until it drops.
    unsafe {
        match (slot.as_mut(), read) {
            (Some(texture), Some(read)) if texture.revision != read.revision => {
                (gl.glBindTexture)(GL_TEXTURE_2D, texture.id);
                let rect @ Rect(x, y, right, bottom) = read.damage(texture.revision, batch.size);
                let from = read.as_ptr().add(rect.offset(batch.size.0));
                (gl.glPixelStorei)(GL_UNPACK_ROW_LENGTH, width);
                (gl.glTexSubImage2D)(
                    GL_TEXTURE_2D,
                    0,
                    x as i32,
                    y as i32,
                    (right - x) as i32,
                    (bottom - y) as i32,
                    GL_BGRA_EXT,
                    GL_UNSIGNED_BYTE,
                    from.cast(),
                );
                (gl.glPixelStorei)(GL_UNPACK_ROW_LENGTH, 0);
                texture.revision = read.revision;
            }
            (None, Some(read)) => {
                let id = gl.texture();
                let (internal, format) = (GL_RGBA8 as i32, GL_BGRA_EXT);
                (gl.glTexImage2D)(GL_TEXTURE_2D, 0, internal, width, height, 0, format, GL_UNSIGNED_BYTE, read.as_ptr().cast());
                *slot = Some(Texture { number: batch.surface, size: batch.size, revision: read.revision, id });
            }
            _ => {}
        }
    }
    slot.as_ref().map(|texture| (texture.id, texture.revision))
}

/// "4.6.0 NVIDIA 551.23" is (4, 6).
fn version(text: &str) -> Option<(u32, u32)> {
    let mut numbers = text.split(['.', ' ']);
    Some((numbers.next()?.parse().ok()?, numbers.next()?.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::version;

    #[test]
    fn a_version_is_read_from_its_start() {
        assert_eq!(version("4.6.0 NVIDIA 551.23"), Some((4, 6)));
        assert_eq!(version("1.1.0"), Some((1, 1)));
        assert_eq!(version("3.3 Mesa"), Some((3, 3)));
        assert_eq!(version("OpenGL ES 3.0"), None);
        assert_eq!(version(""), None);
    }
}
