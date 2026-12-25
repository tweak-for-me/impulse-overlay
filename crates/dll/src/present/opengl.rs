//! OpenGL: the swap functions of opengl32.dll and gdi32.dll, hooked in their code.

use std::{
    cell::Cell,
    ffi::c_void,
    mem::transmute,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Mutex, OnceLock, PoisonError},
};

use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::{
            Gdi::{HDC, WindowFromDC},
            OpenGL::{
                PFD_DOUBLEBUFFER, PFD_DRAW_TO_WINDOW, PFD_GENERIC_ACCELERATED, PFD_GENERIC_FORMAT, PFD_STEREO, PFD_SUPPORT_OPENGL,
                PFD_TYPE_RGBA, PIXELFORMATDESCRIPTOR,
            },
        },
        UI::WindowsAndMessaging::GetClientRect,
    },
    core::BOOL,
};

use crate::{
    draw::{
        Frame, Source, Target,
        opengl::{Image, gl},
    },
    error::Result,
    overlay,
    process::detour::{detour, enable},
};

type Swap = unsafe extern "system" fn(HDC) -> BOOL;
type SwapLayers = unsafe extern "system" fn(HDC, u32) -> BOOL;
type ReadDc = unsafe extern "system" fn() -> HDC;

static SWAP: OnceLock<Swap> = OnceLock::new();
static SWAP_LAYERS: OnceLock<SwapLayers> = OnceLock::new();
static GDI_SWAP: OnceLock<Swap> = OnceLock::new();

/// The plane of the window itself, not an overlay or an underlay plane.
const WGL_SWAP_MAIN_PLANE: u32 = 1;

thread_local! {
    static IN_SWAP: Cell<bool> = const { Cell::new(false) };
}

/// Once per game, when opengl32.dll is loaded.
pub fn install() -> Result<()> {
    static DONE: Mutex<bool> = Mutex::new(false);
    let mut done = DONE.lock().unwrap_or_else(PoisonError::into_inner);
    if !*done {
        gl::load()?;
        detour("opengl32.dll", c"wglSwapBuffers", swap as Swap, &SWAP)?;
        detour("opengl32.dll", c"wglSwapLayerBuffers", swap_layers as SwapLayers, &SWAP_LAYERS)?;
        // A game may call this one itself. Called through the others, it is the same frame.
        detour("gdi32.dll", c"SwapBuffers", gdi_swap as Swap, &GDI_SWAP)?;
        enable()?;
        *done = true;
    }
    Ok(())
}

unsafe extern "system" fn swap(dc: HDC) -> BOOL {
    around(dc, true, || match SWAP.get() {
        // SAFETY: the game's own argument.
        Some(original) => unsafe { original(dc) },
        None => BOOL(0),
    })
}

unsafe extern "system" fn swap_layers(dc: HDC, planes: u32) -> BOOL {
    around(dc, planes & WGL_SWAP_MAIN_PLANE != 0, || match SWAP_LAYERS.get() {
        // SAFETY: the game's own arguments.
        Some(original) => unsafe { original(dc, planes) },
        None => BOOL(0),
    })
}

unsafe extern "system" fn gdi_swap(dc: HDC) -> BOOL {
    around(dc, true, || match GDI_SWAP.get() {
        // SAFETY: the game's own argument.
        Some(original) => unsafe { original(dc) },
        None => BOOL(0),
    })
}

/// One picture per frame, even where one swap calls another.
fn around(dc: HDC, main: bool, original: impl FnOnce() -> BOOL) -> BOOL {
    if IN_SWAP.replace(true) {
        return original();
    }
    if main
        && overlay::connected()
        && let Ok(Some(image)) = catch_unwind(AssertUnwindSafe(|| image(dc)))
    {
        overlay::draw(&Target::OpenGl(&image));
    }
    let result = original();
    IN_SWAP.set(false);
    result
}

/// `None` unless the game's context is current on `dc`, with a window to draw into that we know how to.
fn image(dc: HDC) -> Option<Image> {
    let gl = gl::get().ok()?;
    let mut pfd = PIXELFORMATDESCRIPTOR::default();
    let mut area = RECT::default();
    // SAFETY: plain calls of this thread's own state with the game's DC, for the length of its swap.
    let (format, window) = unsafe {
        if (gl.wglGetCurrentContext)().is_invalid() || (gl.wglGetCurrentDC)() != dc || reads_elsewhere(gl, dc) {
            return None;
        }
        let format = (gl.GetPixelFormat)(dc);
        if format <= 0 || (gl.DescribePixelFormat)(dc, format, size_of::<PIXELFORMATDESCRIPTOR>() as u32, &mut pfd) == 0 {
            return None;
        }
        let window = WindowFromDC(dc);
        GetClientRect(window, &mut area).ok()?;
        (format, window)
    };
    let flags = pfd.dwFlags;
    let ours = flags.contains(PFD_DOUBLEBUFFER | PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL)
        && !flags.contains(PFD_STEREO)
        && (!flags.contains(PFD_GENERIC_FORMAT) || flags.contains(PFD_GENERIC_ACCELERATED))
        && pfd.iPixelType == PFD_TYPE_RGBA;
    let (width, height) = (area.right.checked_sub(area.left)?, area.bottom.checked_sub(area.top)?);
    (ours && width > 0 && height > 0).then_some(Image {
        frame: Frame {
            source: Source::OpenGl(window.0 as usize),
            window,
            width: width as u32,
            height: height as u32,
            format: format as u32,
            own: true,
        },
        dc,
        format,
    })
}

/// A context that reads from another DC than it draws to: what it shows is not what is swapped.
///
/// # Safety
/// A context is current.
unsafe fn reads_elsewhere(gl: &gl::Gl, dc: HDC) -> bool {
    // SAFETY: WGL extension addresses are specific to the current pixel format.
    let found = unsafe { (gl.wglGetProcAddress)(c"wglGetCurrentReadDCARB".as_ptr()) } as usize;
    if found <= 3 || found == usize::MAX {
        return false;
    }
    // SAFETY: the function has the signature its name says.
    unsafe { transmute::<*const c_void, ReadDc>(found as *const c_void)() != dc }
}
