//! The host's end of things: its block of memory, its life and its call.

use std::{sync::atomic::Ordering, time::Duration};

use protocol::{Block, Header, Status, VERSION};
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
    core::HSTRING,
};

use crate::error::{Error, Result};

pub struct Link {
    block: *const Block,
    #[cfg(feature = "depth")]
    extended: bool,
    host: HANDLE,
    events: HANDLE,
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
            let mapping = OpenFileMappingW(FILE_MAP_ALL_ACCESS.0, false, &name)?;
            let bytes = if cfg!(feature = "depth") { size_of::<protocol::Extended>() } else { size_of::<Block>() };
            let mut view = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, bytes);
            #[cfg(feature = "depth")]
            let extended = !view.Value.is_null();
            if view.Value.is_null() && bytes > size_of::<Block>() {
                view = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, size_of::<Block>());
            }
            let full = !view.Value.is_null();
            if !full {
                view = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, size_of::<Header>());
            }
            let _ = CloseHandle(mapping);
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
            let mut link = Self {
                block,
                #[cfg(feature = "depth")]
                extended: extended && (*block).features.load(Ordering::Relaxed) & Block::OFFERS_PICKS != 0,
                host: HANDLE::default(),
                events: HANDLE::default(),
            };
            link.host = OpenProcess(PROCESS_SYNCHRONIZE, false, header.host_pid.load(Ordering::Relaxed))
                .inspect_err(|error| link.fail(&format!("the host's process: {error}")))?;
            // Dead, though something still holds its block.
            if WaitForSingleObject(link.host, 0) != WAIT_TIMEOUT {
                return Err(Error::empty());
            }
            link.events = OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(protocol::input_name(std::process::id())))
                .inspect_err(|error| link.fail(&format!("the host's event: {error}")))?;
            Ok(link)
        }
    }

    pub fn block(&self) -> &Block {
        // SAFETY: mapped until the drop, any bytes make a valid block.
        unsafe { &*self.block }
    }

    #[cfg(feature = "depth")]
    pub fn picks(&self) -> Option<&protocol::Picks> {
        // SAFETY: both the mapped extent and the host offer were checked before acknowledging the extension.
        self.extended.then(|| unsafe { &(*self.block.cast::<protocol::Extended>()).picks })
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
fn a_host_with_only_the_header_can_read_why_the_dll_refused() -> Result<()> {
    use windows::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::Memory::{CreateFileMappingW, PAGE_READWRITE},
    };

    let name = HSTRING::from(protocol::block_name(std::process::id()));
    let bytes = size_of::<Header>();
    // SAFETY: the test owns this mapping with just the stable prefix.
    unsafe {
        let mapping = CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, bytes as u32, &name)?;
        let view = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, bytes);
        let header = view.Value.cast::<Header>().as_ref().ok_or_else(Error::from_thread)?;
        header.version.store(VERSION + 1, Ordering::Release);
        assert!(Link::open().is_err());
        assert_eq!(header.status.load(Ordering::Acquire), Status::Version as u32);
        assert_eq!(header.note.read(), format!("protocol {VERSION} here, {} in the host", VERSION + 1));
        UnmapViewOfFile(view)?;
        Ok(CloseHandle(mapping)?)
    }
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
