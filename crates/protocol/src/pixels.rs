//! A mapped surface: BGRA images, or just the ownership records of shared GPU textures.

use std::{
    ffi::c_void,
    ops::Deref,
    ptr::NonNull,
    sync::atomic::{
        AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
    },
};

pub use types::Rect;

use crate::SLOTS;

const BUSY: u64 = u64::MAX;

#[repr(C)]
struct Slot {
    revision: AtomicU64,
    /// A damage rectangle for pixels, a legacy shared handle for a texture, 0 for one opened by its name.
    data: AtomicU64,
}

#[repr(C)]
struct Header {
    slots: [Slot; SLOTS as usize],
    failed: AtomicU64,
    generation: AtomicU64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Ticket {
    slot: usize,
    pub revision: u64,
}

/// Four numbers below 65536 in one that is read and written at once.
pub(crate) fn pack(rect: Rect) -> u64 {
    [rect.0, rect.1, rect.2, rect.3].into_iter().fold(0, |bits, n| bits << 16 | n as u64)
}

pub(crate) fn unpack(bits: u64) -> Rect {
    let part = |n: u32| (bits >> n) as u16 as u32;
    Rect(part(48), part(32), part(16), part(0))
}

pub fn name(session: u64, surface: u32) -> String {
    format!("Local\\impulse-overlay-s{session}-pixels-{surface}")
}

pub fn size(size: (u32, u32), surface: u32) -> Option<usize> {
    bytes(size, !crate::Picture::pixels(surface))
}

pub fn valid_size((width, height): (u32, u32)) -> bool {
    width <= 32767 && height <= 32767 && (1..=8192 * 4096).contains(&(width * height))
}

fn bytes(size: (u32, u32), gpu: bool) -> Option<usize> {
    valid_size(size).then(|| size_of::<Header>() + if gpu { 0 } else { (size.0 * size.1) as usize * 4 * SLOTS as usize })
}

pub struct View {
    base: NonNull<Header>,
    len: usize,
}

// SAFETY: the mapping serves any thread, with one lease per slot.
unsafe impl Send for View {}

struct Lease<'a> {
    slot: &'a Slot,
    revision: u64,
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.slot.revision.store(self.revision, Release);
    }
}

pub struct Read<'a> {
    lease: Lease<'a>,
    pub revision: u64,
    bytes: &'a [u8],
}

impl Read<'_> {
    /// Only the previous frame can be patched. A reader may skip any number of publishes.
    pub fn damage(&self, previous: u64, size: (u32, u32)) -> Rect {
        let rect = unpack(self.lease.slot.data.load(Relaxed));
        if previous != 0 && previous.checked_add(1) == Some(self.revision) && rect.valid(size) { rect } else { Rect::full(size) }
    }
}

impl Deref for Read<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.bytes
    }
}

impl View {
    /// # Safety
    /// A zero-initialized mapping of `size` bytes, aligned to 8, accessed only through equally sized views and unmapped after use.
    pub unsafe fn new(address: *mut c_void, size: usize) -> Option<Self> {
        Some(Self { base: NonNull::new(address.cast())?, len: size.checked_sub(size_of::<Header>())? / SLOTS as usize })
    }

    pub fn address(&self) -> *mut c_void {
        self.base.as_ptr().cast()
    }

    fn header(&self) -> &Header {
        // SAFETY: `new` requires the whole mapping to be live.
        unsafe { self.base.as_ref() }
    }

    fn claim(&self, index: usize) -> Option<Lease<'_>> {
        let slot = self.header().slots.get(index)?;
        let revision = slot.revision.swap(BUSY, Acquire);
        (revision != BUSY).then(|| Lease { slot, revision })
    }

    fn payload(&self, slot: usize) -> *mut u8 {
        self.base.as_ptr().wrapping_add(1).cast::<u8>().wrapping_add(slot * self.len)
    }

    pub fn read(&self, slot: usize) -> Option<Read<'_>> {
        let lease = self.claim(slot)?;
        if self.len == 0 || lease.revision == 0 {
            return None;
        }
        // SAFETY: the lease excludes all writes to this slot.
        let bytes = unsafe { std::slice::from_raw_parts(self.payload(slot), self.len) };
        Some(Read { revision: lease.revision, lease, bytes })
    }

    /// `patch` includes all changes since this slot was written; `damage` only those since the last published frame.
    pub fn write(&self, slot: usize, pixels: &[u8], width: u32, revision: u64, patch: Rect, damage: Rect) -> bool {
        if width == 0 || pixels.len() != self.len || matches!(revision, 0 | BUSY) {
            return false;
        }
        let stride = width as usize * 4;
        let size = (width, (self.len / stride) as u32);
        if !patch.valid(size) || !damage.valid(size) {
            return false;
        }
        let Some(mut lease) = self.claim(slot) else { return false };
        let start = patch.offset(width);
        let row = (patch.2 - patch.0) as usize * 4;
        let payload = self.payload(slot);
        // SAFETY: the slot is exclusively ours and the patch lies within both buffers.
        unsafe {
            if row == stride {
                payload.add(start).copy_from_nonoverlapping(pixels.as_ptr().add(start), row * (patch.3 - patch.1) as usize);
            } else {
                for y in 0..(patch.3 - patch.1) as usize {
                    let at = start + y * stride;
                    payload.add(at).copy_from_nonoverlapping(pixels.as_ptr().add(at), row);
                }
            }
        }
        lease.slot.data.store(pack(damage), Relaxed);
        lease.revision = revision;
        true
    }

    /// Before the first picture of a surface: its texture for `slot`.
    pub fn tell(&self, slot: usize, handle: u64) {
        self.header().slots[slot].data.store(handle, Relaxed);
    }

    pub fn handle(&self, slot: usize) -> u64 {
        self.header().slots[slot].data.load(Relaxed)
    }

    /// The producer finishes GPU work before publishing a revision.
    pub fn paint<E>(&self, slot: usize, revision: u64, fill: impl FnOnce() -> Result<(), E>) -> Result<bool, E> {
        if self.len != 0 || matches!(revision, 0 | BUSY) {
            return Ok(false);
        }
        let Some(mut lease) = self.claim(slot) else { return Ok(false) };
        lease.revision = 0;
        fill()?;
        lease.revision = revision;
        Ok(true)
    }

    pub fn set_generation(&self, generation: u64) {
        self.header().generation.store(generation, Release);
    }

    pub fn serves(&self, generation: u64) -> bool {
        self.len != 0 || self.header().generation.load(Acquire) == generation
    }

    /// Reserve a named texture across submissions. Release only after the GPU write completes.
    pub fn reserve(&self, slot: usize, revision: u64) -> Option<Ticket> {
        if self.len != 0 || matches!(revision, 0 | BUSY) {
            return None;
        }
        let lease = self.claim(slot)?;
        std::mem::forget(lease);
        Some(Ticket { slot, revision })
    }

    /// An abandoned GPU read stays busy until the surface is replaced.
    pub fn acquire(&self, slot: usize) -> Option<Ticket> {
        let lease = self.claim(slot)?;
        if self.len != 0 || lease.revision == 0 {
            return None;
        }
        let ticket = Ticket { slot, revision: lease.revision };
        std::mem::forget(lease);
        Some(ticket)
    }

    /// Only after the corresponding GPU read or write completes.
    pub fn release(&self, ticket: Ticket) {
        if self.len == 0 {
            self.header().slots[ticket.slot].revision.store(ticket.revision, Release);
        }
    }

    #[track_caller]
    pub fn fallback(&self) {
        let line = std::panic::Location::caller().line();
        let _ = self.header().failed.compare_exchange(0, line as u64, Release, Relaxed);
    }

    pub fn failure(&self) -> u64 {
        self.header().failed.load(Acquire)
    }

    pub fn failed(&self) -> bool {
        self.failure() != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapping(size: (u32, u32), gpu: bool) -> (Vec<u64>, View) {
        let bytes = super::bytes(size, gpu).unwrap_or_default();
        let mut mapping = vec![0u64; bytes.div_ceil(8)];
        // SAFETY: aligned and zeroed; tests retain the allocation until the last read.
        let Some(view) = (unsafe { View::new(mapping.as_mut_ptr().cast(), bytes) }) else { panic!("no mapping") };
        (mapping, view)
    }

    #[test]
    fn a_slow_reader_never_sees_a_repaint() {
        let (_mapping, view) = mapping((2, 1), false);
        let full = Rect::full((2, 1));
        assert_eq!(size((0, 1), 1), None);
        assert_eq!(size((u32::MAX, u32::MAX), 1), None);
        assert!(view.read(1).is_none());
        assert!(!view.write(1, &[1; 9], 2, 1, full, full));
        assert!(view.write(1, &[42; 8], 2, 1, full, full));
        let Some(first) = view.read(1) else { panic!("no picture") };
        assert!(view.write(2, &[9; 8], 2, 2, full, full));
        assert!(!view.write(1, &[3; 8], 2, 3, full, full));
        assert_eq!(&*first, &[42; 8]);
        drop(first);
        let part = Rect(1, 0, 2, 1);
        assert!(view.write(1, &[3; 8], 2, 4, part, part));
        let Some(read) = view.read(1) else { panic!("no update") };
        assert_eq!(&*read, &[42, 42, 42, 42, 3, 3, 3, 3]);
        assert_eq!(read.damage(3, (2, 1)), part);
        assert_eq!(read.damage(1, (2, 1)), full);
        assert!(view.read(SLOTS as usize).is_none());
    }

    #[test]
    fn no_reuse_before_gpu_completion() {
        let (_mapping, view) = mapping((2, 1), true);
        assert_eq!(view.acquire(0), None);
        view.tell(0, 7);
        assert_eq!(view.paint(0, 1, || Ok::<_, ()>(())), Ok(true));
        view.set_generation(2);
        assert!(!view.serves(1));
        assert!(view.serves(2));
        let Some(ticket) = view.acquire(0) else { panic!("no ticket") };
        assert_eq!((ticket.revision, view.handle(0)), (1, 7));
        assert_eq!(view.paint(0, 2, || Err(())), Ok(false));
        assert_eq!(view.acquire(0), None);
        view.release(ticket);
        assert_eq!(view.paint(0, 2, || Err(())), Err(()));
        assert_eq!(view.acquire(0), None);
        view.fallback();
        assert!(view.failed());
    }
}
