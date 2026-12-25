//! What we keep on the game's devices. It holds them, so it goes before a Reset, which fails with it, and when the game takes a
//! device apart: a game that cannot let go of one may not get the next.

use std::{
    cell::RefCell,
    sync::{
        Mutex, PoisonError, TryLockError,
        atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed},
    },
};

use windows::{Win32::Graphics::Direct3D9::IDirect3DDevice9, core::Interface};

use crate::draw::d3d9::Cache;

/// A game has one, a film before it another.
static DEVICES: [Device; 4] = [const { Device::free() }; 4];

/// Another overlay counts who else holds the device and leaves with the last: with ours still there it never would. It has fewer
/// objects than this.
const OTHERS: u32 = 64;

struct Device {
    /// 0 for none.
    address: AtomicUsize,
    /// With so many references the game is taking it apart.
    few: AtomicU32,
    objects: Mutex<Option<Objects>>,
}

struct Objects(RefCell<Cache>);

// SAFETY: used and dropped only within a call of the game's for their device, where it answers for the thread.
unsafe impl Send for Objects {}

pub fn any() -> bool {
    DEVICES.iter().any(|device| device.address.load(Relaxed) != 0)
}

/// `device`: with one reference of the caller's.
pub fn draw(device: &IDirect3DDevice9, draw: impl FnOnce(&RefCell<Cache>)) {
    let address = device.as_raw() as usize;
    let Some(kept) = find(address).or_else(|| take(address)) else { return };
    // SAFETY: a live device; the pair changes nothing.
    let holders = unsafe {
        let table = &device.vtable().base__;
        (table.AddRef)(device.as_raw());
        (table.Release)(device.as_raw())
    };
    kept.with(address, false, |objects| {
        let Objects(cache) = objects.get_or_insert_with(|| Objects(RefCell::new(Cache::new())));
        let game = holders.saturating_sub(1 + cache.borrow().held());
        draw(cache);
        kept.few.store(few(game, cache.borrow().held()), Relaxed);
    });
}

/// `waits`: for a draw under way, else ours stay until the next call.
pub fn leave(address: usize, waits: bool) {
    if let Some(device) = find(address) {
        device.leave(address, waits);
    }
}

/// `original` is the Release of the device at `address`. The answer leaves out what went of ours.
pub fn released(address: usize, original: impl FnOnce() -> u32) -> u32 {
    let device = find(address);
    let left = original();
    match device {
        // Never waits: whoever draws may wait for a lock of Direct3D this thread has, and a game that draws takes nothing apart.
        Some(device) if left <= device.few.load(Relaxed) => left.saturating_sub(device.leave(address, false)),
        _ => left,
    }
}

fn find(address: usize) -> Option<&'static Device> {
    DEVICES.iter().find(|device| device.address.load(Relaxed) == address)
}

/// `None`: more devices than places.
fn take(address: usize) -> Option<&'static Device> {
    // One place for a device that two threads present.
    static TAKING: Mutex<()> = Mutex::new(());
    let _taking = TAKING.lock().unwrap_or_else(PoisonError::into_inner);
    find(address).or_else(|| {
        let free = find(0)?;
        free.address.store(address, Relaxed);
        Some(free)
    })
}

/// A game that has little goes up and down by half within a frame: only when nothing of its own is left.
fn few(game: u32, ours: u32) -> u32 {
    if game > 2 * OTHERS { ours + OTHERS } else { ours }
}

impl Device {
    const fn free() -> Self {
        Self { address: AtomicUsize::new(0), few: AtomicU32::new(0), objects: Mutex::new(None) }
    }

    /// How many references went with it.
    fn leave(&self, address: usize, waits: bool) -> u32 {
        self.with(address, waits, |objects| {
            let objects = objects.take();
            let held = objects.as_ref().map_or(0, |objects| objects.0.borrow().held());
            self.few.store(0, Relaxed);
            // First: it may be gone with the last object, and its address another's.
            self.address.store(0, Relaxed);
            held
        })
        .unwrap_or(0)
    }

    /// `None`: another's meanwhile, or a draw is under way.
    fn with<T>(&self, address: usize, waits: bool, work: impl FnOnce(&mut Option<Objects>) -> T) -> Option<T> {
        let mut objects = match self.objects.try_lock() {
            Ok(objects) => objects,
            Err(TryLockError::Poisoned(objects)) => objects.into_inner(),
            Err(TryLockError::WouldBlock) if waits => self.objects.lock().unwrap_or_else(PoisonError::into_inner),
            Err(TryLockError::WouldBlock) => return None,
        };
        (self.address.load(Relaxed) == address).then(|| work(&mut objects))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_game_is_done_before_its_last_reference_a_small_one_with_it() {
        assert_eq!(few(7, 3), 3);
        assert_eq!(few(2000, 3), 3 + OTHERS);
    }

    #[test]
    fn a_release_beside_a_draw_does_not_wait() {
        let device = Device::free();
        device.address.store(1, Relaxed);
        device.with(1, false, |_| {
            assert_eq!(device.leave(1, false), 0);
            assert_eq!(device.address.load(Relaxed), 1, "still drawn into");
        });
        device.leave(2, true);
        assert_eq!(device.address.load(Relaxed), 1, "another's");
        device.leave(1, false);
        assert_eq!(device.address.load(Relaxed), 0);
    }
}
