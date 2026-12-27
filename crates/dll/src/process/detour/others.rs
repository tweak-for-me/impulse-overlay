//! Others' hooks that stand at a function already: where they go on into it.

use std::ffi::c_void;

use windows::Win32::System::Memory::{
    MEM_COMMIT, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, VirtualQuery,
};

use crate::process::memory;

/// Of a jump, and so of what stands behind one: anywhere in 32 bits.
const REACH: usize = if cfg!(target_arch = "x86") { usize::MAX } else { 0x7fff_0000 };
/// Nobody keeps what a hook replaced in more.
const LARGEST: usize = 0x10_0000;
/// No hook replaces more of a function.
const LONGEST: usize = 32;

/// Whether all that is found of them goes on at `place`. One that took more bytes, as the EA app's overlay does, jumps over it.
pub fn go_on_at(place: usize) -> bool {
    let (mut at, end) = (place.saturating_sub(REACH), place.saturating_add(REACH));
    let mut found = false;
    while at < end {
        let mut region = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: a query with an output of its own size.
        if unsafe { VirtualQuery(Some(at as *const c_void), &mut region, size_of_val(&region)) } == 0 {
            break;
        }
        let base = region.BaseAddress as usize;
        let runs = matches!(region.Protect, PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE);
        if region.State == MEM_COMMIT && region.Type == MEM_PRIVATE && runs && region.RegionSize <= LARGEST {
            let mut code = vec![0; region.RegionSize];
            if memory::bytes(base, &mut code).is_some() {
                for to in jumps(base, &code).filter(|to| (place..place + LONGEST).contains(to)) {
                    if to != place {
                        return false;
                    }
                    found = true;
                }
            }
        }
        at = base.saturating_add(region.RegionSize);
    }
    found
}

/// Straight ones, and those by a pointer: Detours goes back so in 64 bits.
fn jumps(base: usize, code: &[u8]) -> impl Iterator<Item = usize> {
    let ahead = |from: usize, by| from.wrapping_add_signed(i32::from_le_bytes(by) as isize);
    code.windows(6).enumerate().filter_map(move |(i, code)| match *code {
        [0xe9, a, b, c, d, _] => Some(ahead(base + i + 5, [a, b, c, d])),
        [0xff, 0x25, a, b, c, d] => memory::read(ahead(if cfg!(target_arch = "x86") { 0 } else { base + i + 6 }, [a, b, c, d])),
        _ => None,
    })
}

#[test]
fn a_hook_that_took_more_bytes_is_told_from_one_that_did_not() {
    use windows::Win32::System::Memory::{MEM_RELEASE, MEM_RESERVE, VirtualAlloc, VirtualFree};
    // SAFETY: a fresh page, written within its size and never run.
    unsafe {
        let page = VirtualAlloc(None, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE).cast::<u8>();
        let place = page as usize + 0x105;
        assert!(!go_on_at(place), "nobody's");
        page.write(0xe9);
        page.add(1).cast::<i32>().write_unaligned(0x100);
        assert!(go_on_at(place));
        let (slot, after) = (page.add(0x80), page.add(0x46));
        slot.cast::<usize>().write(place + 14);
        page.add(0x40).cast::<[u8; 2]>().write([0xff, 0x25]);
        let by = if cfg!(target_arch = "x86") { slot as usize as i32 } else { slot.offset_from(after) as i32 };
        page.add(0x42).cast::<i32>().write_unaligned(by);
        assert!(!go_on_at(place));
        let _ = VirtualFree(page.cast(), 0, MEM_RELEASE);
    }
}
