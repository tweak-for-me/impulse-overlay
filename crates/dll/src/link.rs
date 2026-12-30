//! The host's end of things: its block of memory, its life and its call.

use std::{
    ptr::NonNull,
    slice,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use protocol::{Block, Header, Shader, Status, VERSION};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::{
            Memory::{FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile},
            Threading::{
                CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, OpenProcess, PROCESS_SYNCHRONIZE, SetEvent, WaitForMultipleObjects,
                WaitForSingleObject,
            },
        },
    },
    core::{HSTRING, Owned},
};

use crate::error::{Error, Result};

pub struct Link {
    block: *const Block,
    host: HANDLE,
    events: HANDLE,
    /// The app's.
    pub shader: Option<Arc<Shader>>,
}

// SAFETY: the block is atomics only, the handles serve any thread.
unsafe impl Send for Link {}
// SAFETY: the same.
unsafe impl Sync for Link {}

impl Link {
    pub fn open() -> Result<Self> {
        let name = HSTRING::from(protocol::block_name(std::process::id()));
        // SAFETY: the view outlives the mapping's handle, `Link` owns it until its drop.
        unsafe {
            let mapping = Owned::new(OpenFileMappingW(FILE_MAP_ALL_ACCESS.0, false, &name)?);
            let mut view = MapViewOfFile(*mapping, FILE_MAP_ALL_ACCESS, 0, 0, size_of::<Block>());
            let full = !view.Value.is_null();
            if !full {
                view = MapViewOfFile(*mapping, FILE_MAP_ALL_ACCESS, 0, 0, size_of::<Header>());
            }
            let Some(header) = view.Value.cast::<Header>().as_ref() else { return Err(Error::empty()) };
            let version = header.version.load(Ordering::Acquire);
            if version != VERSION || !full {
                if version == VERSION {
                    header.end(Status::Failed, "cannot map the full host block");
                } else if version != 0 {
                    header.end(Status::Version, &format!("protocol {VERSION} here, {version} in the host"));
                }
                let _ = UnmapViewOfFile(view);
                return Err(Error::empty());
            }
            let block = view.Value.cast::<Block>();
            let mut link = Self { block, host: HANDLE::default(), events: HANDLE::default(), shader: None };
            link.host = OpenProcess(PROCESS_SYNCHRONIZE, false, header.host_pid.load(Ordering::Relaxed))
                .inspect_err(|error| link.fail(&format!("the host's process: {error}")))?;
            // Dead, though something still holds its block.
            if WaitForSingleObject(link.host, 0) != WAIT_TIMEOUT {
                return Err(Error::empty());
            }
            link.events = OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(protocol::input_name(std::process::id())))
                .inspect_err(|error| link.fail(&format!("the host's event: {error}")))?;
            link.shader = shader(*mapping, link.block().shader.load(Ordering::Relaxed) as usize)
                .inspect_err(|error| link.fail(&format!("the app's shader: {error}")))?;
            Ok(link)
        }
    }

    pub fn block(&self) -> &Block {
        // SAFETY: mapped until the drop, any bytes make a valid block.
        unsafe { &*self.block }
    }

    pub fn fail(&self, why: &str) {
        self.block().header.end(Status::Failed, why);
        self.tell();
    }

    /// Wakes a host that waits: input for it, another renderer or frame size, or the end of the drawing.
    pub fn tell(&self) {
        // SAFETY: the link's own event; one not open yet only fails the call.
        let _ = unsafe { SetEvent(self.events) };
    }
}

/// Bytes. The number comes from another process.
const MAX_SHADER: usize = 1 << 20;

/// `size`: of what lies after the block, or 0.
unsafe fn shader(mapping: HANDLE, size: usize) -> Result<Option<Arc<Shader>>> {
    if size == 0 {
        return Ok(None);
    }
    if size > MAX_SHADER {
        return Err(Error::new(format!("{size} bytes")));
    }
    // SAFETY: a view of our own; the host wrote these bytes before it told its version.
    unsafe {
        let view = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, size_of::<Block>() + size);
        let block = NonNull::new(view.Value.cast::<Block>()).ok_or_else(Error::from_thread)?;
        let bytes = slice::from_raw_parts(block.add(1).cast().as_ptr(), size).to_vec();
        let _ = UnmapViewOfFile(view);
        Ok(Some(Arc::new(bytes.into())))
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        // SAFETY: both are ours, and nothing uses them after.
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.block.cast_mut().cast() });
            for handle in [self.host, self.events] {
                if !handle.is_invalid() {
                    let _ = CloseHandle(handle);
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn a_host_gives_its_shader_or_reads_why_the_dll_refused() -> Result<()> {
    use windows::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::Memory::{CreateFileMappingW, PAGE_READWRITE},
    };

    let pid = std::process::id();
    let name = HSTRING::from(protocol::block_name(pid));
    // SAFETY: the test owns each mapping and stays within its bytes.
    unsafe {
        let _events = Owned::new(CreateEventW(None, false, false, &HSTRING::from(protocol::input_name(pid)))?);
        for (bytes, version) in [(size_of::<Header>(), VERSION + 1), (size_of::<Block>() + 3, VERSION)] {
            let mapping = Owned::new(CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, bytes as u32, &name)?);
            let view = MapViewOfFile(*mapping, FILE_MAP_ALL_ACCESS, 0, 0, bytes);
            let header = view.Value.cast::<Header>().as_ref().ok_or_else(Error::from_thread)?;
            header.version.store(version, Ordering::Release);
            if version == VERSION {
                let block = view.Value.cast::<Block>();
                header.host_pid.store(pid, Ordering::Relaxed);
                (*block).shader.store(3, Ordering::Relaxed);
                block.add(1).cast::<[u8; 3]>().write([7, 8, 9]);
                assert_eq!(Link::open()?.shader.as_deref().map(Shader::bytes), Some(&[7, 8, 9][..]));
            } else {
                assert!(Link::open().is_err());
                assert_eq!(header.status.load(Ordering::Acquire), Status::Version as u32);
                assert_eq!(header.note.read(), format!("protocol {VERSION} here, {version} in the host"));
            }
            UnmapViewOfFile(view)?;
        }
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
pub enum Wake {
    HostGone,
    /// The host changed something.
    Called,
    Timeout,
}

pub struct Attach(HANDLE);

impl Attach {
    pub fn new(dll: &str) -> Result<Self> {
        let name = HSTRING::from(protocol::attach_name(std::process::id(), dll));
        // SAFETY: a plain call; the event lives as long as the game.
        Ok(Self(unsafe { CreateEventW(None, false, false, &name) }?))
    }

    pub fn wait(&self) {
        // SAFETY: the event is never closed.
        unsafe { WaitForSingleObject(self.0, INFINITE) };
    }

    /// While `link`'s host lives. `None` waits without a limit.
    pub fn wait_beside(&self, link: &Link, limit: Option<Duration>) -> Wake {
        let limit = limit.map_or(INFINITE, |limit| limit.as_millis() as u32);
        // SAFETY: the link keeps its handle open, the event is never closed.
        match unsafe { WaitForMultipleObjects(&[link.host, self.0], false, limit) } {
            WAIT_TIMEOUT => Wake::Timeout,
            woken if woken.0 == WAIT_OBJECT_0.0 + 1 && link.block().header.version.load(Ordering::Acquire) == VERSION => Wake::Called,
            _ => Wake::HostGone,
        }
    }
}
