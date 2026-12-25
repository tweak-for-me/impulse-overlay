//! OpenGL on a window of its own class: a compatibility context, or a core 3.3 one with a vertex array. It clears with the scissor
//! test, as games do, and leaves state a context of ours would never set.

use std::mem::transmute;

use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        Graphics::{
            Gdi::{GetDC, HDC, ReleaseDC},
            OpenGL::*,
        },
        UI::WindowsAndMessaging::GetClientRect,
    },
    core::s,
};

use super::{CLEAR, TARGET};
use crate::Result;

const CONTEXT_MAJOR: i32 = 0x2091;
const CONTEXT_MINOR: i32 = 0x2092;
const CONTEXT_PROFILE: i32 = 0x9126;
const PROFILE_CORE: i32 = 1;
const VERTEX_ARRAY_BINDING: u32 = 0x85B5;
/// Nothing the overlay would set by chance.
const VIEWPORT: [i32; 4] = [7, 8, 77, 88];
const SCISSOR: [i32; 4] = [3, 4, 55, 66];
const BLEND: (u32, u32) = (GL_DST_COLOR, GL_ONE_MINUS_SRC_COLOR);

type Proc = unsafe extern "system" fn() -> isize;
type CreateAttribs = unsafe extern "system" fn(HDC, HGLRC, *const i32) -> HGLRC;
type Interval = unsafe extern "system" fn(i32) -> i32;
type GenVertexArrays = unsafe extern "system" fn(i32, *mut u32);
type BindVertexArray = unsafe extern "system" fn(u32);

pub struct Game {
    window: HWND,
    dc: HDC,
    context: HGLRC,
    texture: u32,
    /// Only a core context has one, and always.
    array: Option<u32>,
}

impl Game {
    /// The window's class has `CS_OWNDC`: the DC is the window's own and stays.
    pub fn new(window: HWND, core: bool) -> Result<Self> {
        // SAFETY: our own window and DC; every pointer is to a live local.
        unsafe {
            let dc = GetDC(Some(window));
            let pfd = PIXELFORMATDESCRIPTOR {
                nSize: size_of::<PIXELFORMATDESCRIPTOR>() as u16,
                nVersion: 1,
                dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
                iPixelType: PFD_TYPE_RGBA,
                cColorBits: 32,
                cDepthBits: 24,
                cStencilBits: 8,
                iLayerType: PFD_MAIN_PLANE.0 as u8,
                ..Default::default()
            };
            let format = ChoosePixelFormat(dc, &pfd);
            if format == 0 {
                return Err("no pixel format".into());
            }
            SetPixelFormat(dc, format, &pfd)?;
            let old = wglCreateContext(dc)?;
            wglMakeCurrent(dc, old)?;
            let context = if core { core_context(dc, old)? } else { old };
            let mut game = Self { window, dc, context, texture: 0, array: None };
            if core {
                game.make_array();
            }
            game.make_state();
            Ok(game)
        }
    }

    /// # Safety
    /// Our context is current.
    unsafe fn make_array(&mut self) {
        // SAFETY: the functions have the types their names say.
        unsafe {
            let (make, bind) = (wglGetProcAddress(s!("glGenVertexArrays")), wglGetProcAddress(s!("glBindVertexArray")));
            if let (Some(make), Some(bind)) = (make, bind) {
                let (make, bind) = (transmute::<Proc, GenVertexArrays>(make), transmute::<Proc, BindVertexArray>(bind));
                let mut array = 0;
                make(1, &mut array);
                bind(array);
                self.array = Some(array);
            }
            if let Some(interval) = wglGetProcAddress(s!("wglSwapIntervalEXT")) {
                transmute::<Proc, Interval>(interval)(1);
            }
        }
    }

    /// # Safety
    /// Our context is current.
    unsafe fn make_state(&mut self) {
        // SAFETY: plain calls into our own context.
        unsafe {
            glGenTextures(1, &mut self.texture);
            glBindTexture(GL_TEXTURE_2D, self.texture);
        }
    }

    fn set_state(&self) {
        // SAFETY: plain calls into our own context, current.
        unsafe {
            glViewport(VIEWPORT[0], VIEWPORT[1], VIEWPORT[2], VIEWPORT[3]);
            glEnable(GL_BLEND);
            glBlendFunc(BLEND.0, BLEND.1);
            glEnable(GL_SCISSOR_TEST);
            glScissor(SCISSOR[0], SCISSOR[1], SCISSOR[2], SCISSOR[3]);
        }
    }

    fn check_state(&self) -> Result<()> {
        let wrong = |what: &str| -> Result<()> { Err(format!("the overlay changed the state: {what}").into()) };
        // SAFETY: plain calls; every out pointer is ours.
        unsafe {
            if wglGetCurrentContext() != self.context || wglGetCurrentDC() != self.dc {
                return wrong("the current context");
            }
            let get = |name| {
                let mut value = [0; 4];
                glGetIntegerv(name, value.as_mut_ptr());
                value
            };
            let error = glGetError();
            if error != GL_NO_ERROR {
                return wrong(&format!("error {error:#x}"));
            }
            if get(GL_VIEWPORT) != VIEWPORT {
                return wrong("viewport");
            }
            if get(GL_SCISSOR_BOX) != SCISSOR || glIsEnabled(GL_SCISSOR_TEST) == 0 {
                return wrong("scissor");
            }
            if glIsEnabled(GL_BLEND) == 0 || (get(GL_BLEND_SRC)[0] as u32, get(GL_BLEND_DST)[0] as u32) != BLEND {
                return wrong("blending");
            }
            if get(GL_TEXTURE_BINDING_2D)[0] as u32 != self.texture {
                return wrong("texture");
            }
            if let Some(array) = self.array {
                let mut bound = 0;
                glGetIntegerv(VERTEX_ARRAY_BINDING, &mut bound);
                if bound as u32 != array {
                    return wrong("vertex array");
                }
            }
        }
        Ok(())
    }
}

/// A core 3.3 context, made through a legacy one, which goes.
///
/// # Safety
/// `old` is current on `dc`.
unsafe fn core_context(dc: HDC, old: HGLRC) -> Result<HGLRC> {
    let attribs = [CONTEXT_MAJOR, 3, CONTEXT_MINOR, 3, CONTEXT_PROFILE, PROFILE_CORE, 0];
    // SAFETY: the function has the type its name says.
    unsafe {
        let create = wglGetProcAddress(s!("wglCreateContextAttribsARB")).ok_or("no core contexts")?;
        let context = transmute::<Proc, CreateAttribs>(create)(dc, HGLRC::default(), attribs.as_ptr());
        if context.is_invalid() {
            return Err("no core 3.3 context".into());
        }
        wglMakeCurrent(dc, context)?;
        wglDeleteContext(old)?;
        Ok(context)
    }
}

impl super::Game for Game {
    fn frame(&mut self, target: RECT) -> Result<()> {
        let mut area = RECT::default();
        // SAFETY: our own window, DC and context, which this thread makes current: two games share it.
        unsafe {
            wglMakeCurrent(self.dc, self.context)?;
            GetClientRect(self.window, &mut area)?;
            let height = area.bottom - area.top;
            // A clear takes the scissor into account: the whole frame first, then the target, whose origin is below.
            glDisable(GL_SCISSOR_TEST);
            glClearColor(CLEAR[0], CLEAR[1], CLEAR[2], CLEAR[3]);
            glClear(GL_COLOR_BUFFER_BIT);
            let (left, right) = (target.left.max(0), target.right.max(0));
            let (top, bottom) = (target.top.clamp(0, height), target.bottom.clamp(0, height));
            if right > left && bottom > top {
                glEnable(GL_SCISSOR_TEST);
                glScissor(left, height - bottom, right - left, bottom - top);
                glClearColor(TARGET[0], TARGET[1], TARGET[2], TARGET[3]);
                glClear(GL_COLOR_BUFFER_BIT);
            }
        }
        self.set_state();
        // SAFETY: our own DC.
        unsafe { SwapBuffers(self.dc)? };
        self.check_state()
    }

    /// The buffers follow the window by themselves: only the state is set again.
    fn resize(&mut self, _width: u32, _height: u32) -> Result<()> {
        // SAFETY: our own DC and context.
        unsafe { wglMakeCurrent(self.dc, self.context)? };
        self.set_state();
        Ok(())
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        // SAFETY: our own objects; the context is not current anywhere else.
        unsafe {
            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
            let _ = wglDeleteContext(self.context);
            ReleaseDC(Some(self.window), self.dc);
        }
    }
}
