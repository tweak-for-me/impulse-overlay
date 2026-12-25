use std::{cell::RefCell, rc::Rc, sync::mpsc};

use demo::{Preview, Result};
use gpui_kit::{D3D11Frame, D3D11Output, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::{
    Foundation::HWND,
    Graphics::{
        Direct3D11::ID3D11Device,
        Dwm::{DWM_CLOAKED_APP, DWMWA_CLOAK, DWMWA_CLOAKED, DwmGetWindowAttribute, DwmSetWindowAttribute},
    },
};

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Mirror,
    Single,
    Zero,
}

#[derive(Clone, Copy)]
pub enum Paint {
    Publish,
    Hold([u8; 3]),
}

struct Request {
    paint: Paint,
    device: Option<ID3D11Device>,
}

#[derive(Clone, Copy, PartialEq)]
struct Source {
    handle: Option<usize>,
    size: (u32, u32),
}

pub struct Feed {
    mode: Mode,
    armed: Rc<RefCell<Option<Request>>>,
    frames: mpsc::Receiver<(Source, Result<bool>)>,
    source: Option<Source>,
}

impl Feed {
    pub fn install(window: &mut Window, mode: Mode, preview: &Rc<RefCell<Preview>>) -> Result<Self> {
        let preview = Rc::downgrade(preview);
        let (tx, frames) = mpsc::channel();
        let armed = Rc::new(RefCell::new(None::<Request>));
        let pending = armed.clone();
        if mode == Mode::Mirror {
            window.mirror_frames(Some(Box::new(move |frame| {
                let (Some(request), Some(preview)) = (pending.take(), preview.upgrade()) else { return };
                let update = match (request.paint, request.device) {
                    (Paint::Publish, Some(device)) => {
                        // SAFETY: GPUI owns the handle and serializes this callback on the render thread.
                        unsafe { preview.borrow_mut().copy(&device, frame.handle, frame.width, frame.height, frame.adapter) }
                    }
                    (Paint::Publish, None) => Err("no D3D11 renderer".into()),
                    (Paint::Hold(expected), _) => preview.borrow_mut().repainted(expected),
                };
                let _ = tx.send((Source { handle: Some(frame.handle), size: (frame.width, frame.height) }, update));
            })));
        } else {
            let on_frame = Box::new(move |frame: D3D11Frame<'_>| {
                let (Some(request), Some(preview)) = (pending.take(), preview.upgrade()) else { return };
                let size = frame.size;
                let update = if matches!(request.paint, Paint::Publish) {
                    // SAFETY: the writer and all polls run on the window's draw thread.
                    unsafe { preview.borrow_mut().write(frame.device, size, |target| Ok(frame.write(target)?)) }
                } else {
                    preview.borrow_mut().held()
                };
                let _ = tx.send((Source { handle: None, size }, update));
            });
            let output = if mode == Mode::Zero { D3D11Output::Offscreen(on_frame) } else { D3D11Output::Copy(on_frame) };
            if !window.d3d11_output(Some(output)) {
                return Err("no D3D11 output".into());
            }
        }
        Ok(Self { mode, armed, frames, source: None })
    }

    pub fn request(&self, window: &Window, paint: Paint) {
        let device = if self.mode == Mode::Mirror { window.d3d11_device() } else { None };
        self.armed.replace(Some(Request { paint, device }));
    }

    pub fn pending(&self) -> bool {
        self.armed.borrow().is_some()
    }

    pub fn stop(&self) {
        self.armed.take();
    }

    pub fn receive(&mut self) -> Result<Option<bool>> {
        match self.frames.try_recv() {
            Ok((source, update)) => {
                let accepted = update?;
                if *self.source.get_or_insert(source) != source {
                    return Err("GPUI source changed during capture".into());
                }
                Ok(Some(accepted))
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub fn resized(&mut self) {
        self.source = None;
    }

    pub fn size(&self) -> Result<(u32, u32)> {
        self.source.map(|s| s.size).ok_or_else(|| "missing GPUI frame".into())
    }
}

pub fn cloak(window: &Window, on: bool) -> Result<HWND> {
    let handle = HasWindowHandle::window_handle(window).map_err(|error| error.to_string())?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return Err("expected a Windows window".into());
    };
    let hwnd = HWND(handle.hwnd.get() as _);
    let enabled = u32::from(on);
    let mut flags = 0u32;
    // SAFETY: only the meter's own window, with two DWORD attributes.
    unsafe {
        DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, (&raw const enabled).cast(), size_of::<u32>() as u32)?;
        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut flags).cast(), size_of::<u32>() as u32)?;
    }
    if flags != if on { DWM_CLOAKED_APP } else { 0 } {
        return Err(format!("unexpected GPUI cloak flags {flags}").into());
    }
    Ok(hwnd)
}
