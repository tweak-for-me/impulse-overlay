//! Reads of the game's memory that fail instead of crashing it.

#[cfg(target_arch = "x86_64")]
mod direct;
/// Exceptions are caught in another way there, and only marks read this often: the kernel does.
#[cfg(target_arch = "x86")]
mod direct {
    pub(super) use super::fill as read;
}

use windows::Win32::System::{Diagnostics::Debug::ReadProcessMemory, Threading::GetCurrentProcess};

/// Of one place, again and again: directly once the kernel has read it well. The game's own handlers see a direct read that fails,
/// so after one the kernel is asked again.
#[derive(Default)]
pub struct Reader {
    /// The address last read well.
    well: usize,
}

impl Reader {
    /// `T`: numbers only.
    pub fn read<T: Copy + Default>(&mut self, address: usize) -> Option<T> {
        let value = read_as(address, self.well == address);
        self.well = if value.is_some() { address } else { 0 };
        value
    }
}

/// `T`: numbers only. `well`: it was read well before, see `Reader`.
pub fn read_as<T: Copy + Default>(address: usize, well: bool) -> Option<T> {
    if well { direct::read(address) } else { fill(address) }
}

pub fn read(address: usize) -> Option<usize> {
    fill(address)
}

pub fn read_u32(address: usize) -> Option<u32> {
    fill(address)
}

pub fn pair(address: usize) -> Option<[u32; 2]> {
    fill(address)
}

pub fn bytes(address: usize, dst: &mut [u8]) -> Option<()> {
    // SAFETY: the kernel checks the source and the slice covers the destination.
    unsafe { ReadProcessMemory(GetCurrentProcess(), address as *const _, dst.as_mut_ptr().cast(), dst.len(), None) }.ok()
}

/// `T`: numbers only.
fn fill<T: Copy + Default>(address: usize) -> Option<T> {
    let mut value = T::default();
    // SAFETY: the kernel checks the address, the target is ours and any bytes make a number.
    unsafe { ReadProcessMemory(GetCurrentProcess(), address as *const _, (&raw mut value).cast(), size_of::<T>(), None) }.ok()?;
    Some(value)
}

/// The words from `address` on, up to the first that cannot be read.
pub fn words(address: usize, count: usize) -> impl Iterator<Item = usize> {
    (0..count).map_while(move |index| read(address + index * size_of::<usize>()))
}

#[cfg(test)]
mod tests {
    use std::{
        ffi::c_void,
        sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        time::{Duration, Instant},
    };

    use windows::Win32::System::{
        Diagnostics::Debug::{AddVectoredExceptionHandler, EXCEPTION_POINTERS, RemoveVectoredExceptionHandler},
        Memory::{MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree},
    };

    use super::*;

    const PAGE: usize = 4096;

    struct Pages(usize);

    impl Pages {
        fn new() -> Self {
            // SAFETY: fresh memory.
            Self(unsafe { VirtualAlloc(None, 2 * PAGE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as usize)
        }

        /// The second page: gone or back.
        fn turn(&self, there: bool) {
            let at = (self.0 + PAGE) as *mut c_void;
            // SAFETY: a page of ours that only guarded reads touch.
            unsafe {
                if there {
                    assert!(!VirtualAlloc(Some(at), PAGE, MEM_COMMIT, PAGE_READWRITE).is_null());
                } else {
                    let _ = VirtualFree(at, PAGE, MEM_DECOMMIT);
                }
            }
        }
    }

    impl Drop for Pages {
        fn drop(&mut self) {
            // SAFETY: nobody reads it any more.
            let _ = unsafe { VirtualFree(self.0 as *mut c_void, 0, MEM_RELEASE) };
        }
    }

    #[test]
    fn a_direct_read_says_what_the_kernel_says() {
        let pages = Pages::new();
        let matrix: [f32; 16] = std::array::from_fn(|i| i as f32 - 3.);
        // SAFETY: committed and aligned.
        unsafe { (pages.0 as *mut [f32; 16]).write(matrix) };
        assert_eq!(direct::read(pages.0), Some(matrix));
        assert_eq!(direct::read(pages.0 + 4), Some([matrix[1], matrix[2], matrix[3]]));
        pages.turn(false);
        let gone = pages.0 + PAGE;
        for address in [gone, gone - 32, 0, 8, 0xdead_beef_dead_beef_u64 as usize, usize::MAX - 10] {
            assert_eq!(direct::read::<[f32; 16]>(address), None, "{address:x}");
            assert_eq!(fill::<[f32; 16]>(address), None, "{address:x}");
        }
    }

    #[test]
    fn a_place_that_goes_costs_the_game_one_exception() {
        static WATCHED: AtomicUsize = AtomicUsize::new(0);
        static SEEN: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "system" fn watch(info: *mut EXCEPTION_POINTERS) -> i32 {
            // SAFETY: the system's own record.
            let record = unsafe { &*(*info).ExceptionRecord };
            if record.ExceptionInformation[1] == WATCHED.load(Relaxed) {
                SEEN.fetch_add(1, Relaxed);
            }
            0
        }
        let pages = Pages::new();
        let at = pages.0 + PAGE;
        WATCHED.store(at, Relaxed);
        // SAFETY: as a game's crash handler.
        let handler = unsafe { AddVectoredExceptionHandler(1, Some(watch)) };
        let mut reader = Reader::default();
        // In 32 bits the kernel reads, and none comes.
        let each = usize::from(cfg!(target_arch = "x86_64"));
        for exceptions in [each, 2 * each] {
            pages.turn(true);
            assert_eq!([(); 3].map(|()| reader.read(at)), [Some(0u32); 3]);
            pages.turn(false);
            assert_eq!([(); 3].map(|()| reader.read::<u32>(at)), [None; 3]);
            assert_eq!(SEEN.load(Relaxed), exceptions);
        }
        assert_eq!(reader.read(pages.0), Some(0u32));
        assert_eq!(reader.read::<u32>(at), None);
        assert_eq!(SEEN.load(Relaxed), 2 * each, "a new place is the kernel's");
        // SAFETY: the handler above.
        unsafe { RemoveVectoredExceptionHandler(handler) };
    }

    #[test]
    fn memory_freed_under_a_reader_is_a_miss() {
        let (pages, stop) = (Pages::new(), AtomicBool::new(false));
        let (mut read, mut missed) = (0, 0);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(Relaxed) {
                    pages.turn(false);
                    pages.turn(true);
                }
            });
            let started = Instant::now();
            while started.elapsed() < Duration::from_millis(300) {
                match direct::read::<[f32; 3]>(pages.0 + PAGE) {
                    Some(place) => read += usize::from(place == [0.; 3]),
                    None => missed += 1,
                }
            }
            stop.store(true, Relaxed);
        });
        assert!(read > 0 && missed > 0, "{read} read, {missed} missed");
    }
}
