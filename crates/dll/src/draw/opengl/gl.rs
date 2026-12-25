//! The functions of OpenGL we use, looked up once in the system's opengl32.dll: the DLL imports none, so a game that has no OpenGL
//! loads none because of us.

use std::{
    ffi::{CStr, c_char, c_void},
    mem::transmute,
    sync::{
        OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

use windows::{
    Win32::{
        Graphics::Gdi::HDC,
        Graphics::OpenGL::{HGLRC, PIXELFORMATDESCRIPTOR},
    },
    core::BOOL,
};

use crate::{
    error::{Error, Result},
    process::library::{function, wine},
};

macro_rules! functions {
    ($($dll:literal $name:ident($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        #[allow(non_snake_case)]
        pub struct Gl {
            $(pub $name: unsafe extern "system" fn($($arg),*) $(-> $ret)?,)*
        }

        impl Gl {
            fn load() -> Result<Self> {
                Ok(Self {
                    $($name: {
                        const NAME: &CStr = match CStr::from_bytes_with_nul(concat!(stringify!($name), "\0").as_bytes()) {
                            Ok(name) => name,
                            Err(_) => panic!("a name with a zero inside"),
                        };
                        type Entry = unsafe extern "system" fn($($arg),*) $(-> $ret)?;
                        // SAFETY: each export has its declared SDK signature.
                        unsafe { transmute::<unsafe extern "system" fn() -> isize, Entry>(function($dll, NAME)?) }
                    },)*
                })
            }
        }
    };
}

functions! {
    "opengl32.dll" wglCreateContext(HDC) -> HGLRC;
    "opengl32.dll" wglDeleteContext(HGLRC) -> BOOL;
    "opengl32.dll" wglMakeCurrent(HDC, HGLRC) -> BOOL;
    "opengl32.dll" wglShareLists(HGLRC, HGLRC) -> BOOL;
    "opengl32.dll" wglGetCurrentContext() -> HGLRC;
    "opengl32.dll" wglGetCurrentDC() -> HDC;
    "opengl32.dll" wglGetProcAddress(*const c_char) -> *const c_void;
    "opengl32.dll" glGetString(u32) -> *const u8;
    "opengl32.dll" glGetError() -> u32;
    "opengl32.dll" glGetIntegerv(u32, *mut i32);
    "opengl32.dll" glViewport(i32, i32, i32, i32);
    "opengl32.dll" glPixelStorei(u32, i32);
    "opengl32.dll" glEnable(u32);
    "opengl32.dll" glDisable(u32);
    "opengl32.dll" glIsEnabled(u32) -> u8;
    "opengl32.dll" glReadBuffer(u32);
    "opengl32.dll" glDrawBuffer(u32);
    "opengl32.dll" glBlendFunc(u32, u32);
    "opengl32.dll" glColor4f(f32, f32, f32, f32);
    "opengl32.dll" glGenTextures(i32, *mut u32);
    "opengl32.dll" glDeleteTextures(i32, *const u32);
    "opengl32.dll" glBindTexture(u32, u32);
    "opengl32.dll" glTexParameteri(u32, u32, i32);
    "opengl32.dll" glTexImage2D(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void);
    "opengl32.dll" glTexSubImage2D(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void);
    "opengl32.dll" glBegin(u32);
    "opengl32.dll" glEnd();
    "opengl32.dll" glVertex2f(f32, f32);
    "opengl32.dll" glTexCoord2f(f32, f32);
    "gdi32.dll" GetPixelFormat(HDC) -> i32;
    "gdi32.dll" DescribePixelFormat(HDC, i32, u32, *mut PIXELFORMATDESCRIPTOR) -> i32;
}

static GL: OnceLock<Gl> = OnceLock::new();

/// Once per game.
pub fn load() -> Result<()> {
    if GL.get().is_none() {
        let _ = GL.set(Gl::load()?);
    }
    Ok(())
}

pub fn get() -> Result<&'static Gl> {
    GL.get().ok_or_else(|| Error::new("OpenGL is not looked up"))
}

/// The game's context current again when this goes.
pub struct Bound {
    gl: &'static Gl,
    dc: HDC,
    context: HGLRC,
}

impl Gl {
    pub fn texture(&self) -> u32 {
        use windows::Win32::Graphics::OpenGL::{
            GL_LINEAR, GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_TEXTURE_MIN_FILTER, GL_TEXTURE_WRAP_S, GL_TEXTURE_WRAP_T,
        };
        const GL_CLAMP_TO_EDGE: i32 = 0x812F;
        /// Under Wine the game knows ours by the same numbers, and an old one takes its own without asking: far from those.
        static NEXT: AtomicU32 = AtomicU32::new(0x4900_0000);
        let mut id = 0;
        // SAFETY: our context is current. A compatibility one takes any number.
        unsafe {
            if wine() {
                id = NEXT.fetch_add(1, Ordering::Relaxed);
            } else {
                (self.glGenTextures)(1, &mut id);
            }
            (self.glBindTexture)(GL_TEXTURE_2D, id);
            for (name, value) in [
                (GL_TEXTURE_MIN_FILTER, GL_LINEAR as i32),
                (GL_TEXTURE_MAG_FILTER, GL_LINEAR as i32),
                (GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE),
                (GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE),
            ] {
                (self.glTexParameteri)(GL_TEXTURE_2D, name, value);
            }
        }
        id
    }

    /// Makes `context` current on `dc`, until the guard goes.
    pub fn bind(&'static self, dc: HDC, context: HGLRC) -> Result<Bound> {
        // SAFETY: plain calls of the thread's own state.
        unsafe {
            // Even a failed wglMakeCurrent can detach the current context.
            let before = Bound { gl: self, dc: (self.wglGetCurrentDC)(), context: (self.wglGetCurrentContext)() };
            if !self.switch(dc, context).as_bool() {
                return Err(Error::from_thread());
            }
            Ok(before)
        }
    }

    /// # Safety
    /// As for `wglMakeCurrent`.
    unsafe fn switch(&self, dc: HDC, context: HGLRC) -> BOOL {
        // SAFETY: the caller's promise.
        unsafe {
            if wine() {
                // There a window has a back buffer for each current context: this one leaves its own to the next.
                let _ = (self.wglMakeCurrent)(HDC::default(), HGLRC::default());
            }
            (self.wglMakeCurrent)(dc, context)
        }
    }

    /// The first error the context has, if it has any.
    pub fn check(&self) -> Result<()> {
        // SAFETY: a plain call, with a context current.
        let code = unsafe { (self.glGetError)() };
        if code == 0 { Ok(()) } else { Err(Error::new(format!("OpenGL error {code:#x}"))) }
    }
}

impl Drop for Bound {
    fn drop(&mut self) {
        // SAFETY: the same, for what was current before.
        let _ = unsafe { self.gl.switch(self.dc, self.context) };
    }
}
