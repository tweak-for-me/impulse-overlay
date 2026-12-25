use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Graphics::Direct3D11::*,
        System::Threading::{CreateEventW, WaitForSingleObject},
    },
    core::{BOOL, Interface, Owned},
};

use crate::Result;

enum Marker {
    Event(ID3D11DeviceContext3, Owned<HANDLE>),
    Query(ID3D11Query),
}

/// One outstanding flush on the producer's immediate context.
pub struct Completion {
    marker: Marker,
    started: Cell<Option<Instant>>,
    context: ID3D11DeviceContext,
    device: ID3D11Device,
    _owner: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl Completion {
    /// # Safety
    /// Serialize all use of this device's immediate context with this thread.
    pub unsafe fn new(device: &ID3D11Device) -> Result<Self> {
        // SAFETY: this context is only used on its owner's thread.
        unsafe {
            let context = device.GetImmediateContext()?;
            let marker = if let Ok(context) = context.cast() {
                Marker::Event(context, Owned::new(CreateEventW(None, false, false, None)?))
            } else {
                let mut query = None;
                device.CreateQuery(&D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 }, Some(&mut query))?;
                Marker::Query(query.ok_or("missing completion query")?)
            };
            Ok(Self { marker, started: Cell::new(None), context, device: device.clone(), _owner: std::marker::PhantomData })
        }
    }

    pub fn idle(&self) -> bool {
        self.started.get().is_none()
    }

    /// `false` after an error: only another device can draw.
    pub fn usable(&self) -> bool {
        self.idle() && crate::alive(&self.device)
    }

    /// Draws and waits for the GPU, one second at most.
    pub fn finish(&self, draw: impl FnOnce(&ID3D11DeviceContext) -> Result<()>) -> Result<()> {
        self.record(draw)?;
        self.ready(true)?;
        Ok(())
    }

    pub fn record(&self, draw: impl FnOnce(&ID3D11DeviceContext) -> Result<()>) -> Result<()> {
        if !self.idle() {
            return Err("previous GPU submission still pending".into());
        }
        self.started.set(Some(Instant::now()));
        draw(&self.context)?;
        // SAFETY: one marker per submission; no event reuse until consumed.
        unsafe {
            match &self.marker {
                Marker::Event(ctx, event) => ctx.Flush1(D3D11_CONTEXT_TYPE_ALL, Some(**event)),
                Marker::Query(query) => {
                    self.context.End(query);
                    self.context.Flush();
                }
            }
        }
        Ok(())
    }

    pub fn ready(&self, wait: bool) -> Result<bool> {
        let started = self.started.get().ok_or("no GPU submission")?;
        loop {
            let remaining = Duration::from_secs(1).saturating_sub(started.elapsed());
            // SAFETY: the event stays live; an event query writes a BOOL when ready.
            let done = unsafe {
                match &self.marker {
                    Marker::Event(_, event) => match WaitForSingleObject(**event, if wait { remaining.as_millis() as u32 } else { 0 }) {
                        WAIT_OBJECT_0 => true,
                        WAIT_TIMEOUT => false,
                        _ => return Err(windows::core::Error::from_thread().into()),
                    },
                    Marker::Query(query) => {
                        let mut done = BOOL(0);
                        self.context.GetData(
                            query,
                            Some((&raw mut done).cast()),
                            size_of::<BOOL>() as u32,
                            D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32,
                        )?;
                        done.as_bool()
                    }
                }
            };
            if done {
                // SAFETY: removal can also wake the event.
                unsafe { self.device.GetDeviceRemovedReason()? };
                self.started.set(None);
                return Ok(true);
            }
            if remaining.is_zero() {
                return Err("GPU publication timed out".into());
            }
            if !wait {
                return Ok(false);
            }
            std::thread::yield_now();
        }
    }
}
