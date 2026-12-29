//! Another process's memory and the address of its camera. Any engine keeps many copies of a view-projection matrix: the live one changes as the camera
//! turns and gets each facing first.

mod follow;
mod path;
mod sieve;

use std::{
    collections::HashMap,
    ptr,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use camera::{Camera, facings, length, narrow};
use windows::{
    Win32::{
        Foundation::HANDLE,
        System::{
            Diagnostics::Debug::ReadProcessMemory,
            Memory::{
                MEM_COMMIT, MEM_IMAGE, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_READWRITE, PAGE_WRITECOPY, VirtualQueryEx,
            },
            ProcessStatus::{K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION},
            Threading::{
                GetCurrentThread, IsWow64Process, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ, SetThreadPriority,
                THREAD_PRIORITY_LOWEST,
            },
        },
    },
    core::{BOOL, Owned},
};

use crate::follow::Follow;
use crate::path::Module;
pub use crate::path::Path;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Read at once: it fits a core's own cache, the shared one is the game's.
const BLOCK: usize = 256 << 10;
const PAGE: usize = 4 << 10;
/// Of a matrix of floats, and of doubles.
const FLOATS: usize = 64;
const DOUBLES: usize = 128;
/// Changes of the live matrix before it is picked: a few seconds of turning.
const TURNS: usize = 60;
/// Memory that is a camera now and then can live longer than that: the pick has to stay one this long.
const HOLD: Duration = Duration::from_millis(300);
/// A new swap chain can take the copies followed with it, and a menu has other cameras than the world. While they stay, scans
/// come twice as rarely each time, up to `RARELY`.
const RESCAN: Duration = Duration::from_secs(10);
const RARELY: Duration = Duration::from_secs(60);
/// After a scan that found nothing, as in a menu: the game needs the cores. Twice as long each time, up to `RESCAN`.
const PAUSE: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(100);
/// A game may draw from the camera itself, or from the corner of the metre it is in, up to 1.73 away. The world has another origin.
const NEAR: f32 = 1.75;

pub struct Memory {
    process: Owned<HANDLE>,
    /// Between places where a matrix may begin: 32-bit code aligns its numbers and no more.
    step: usize,
    /// Bytes in one of the game's.
    pointer: usize,
    /// By handle: to ask for a name takes longer than all the rest of a look along the paths.
    modules: Mutex<HashMap<usize, Module>>,
}

// SAFETY: a process handle serves any thread.
unsafe impl Send for Memory {}
// SAFETY: as above.
unsafe impl Sync for Memory {}

impl Memory {
    pub fn of(pid: u32) -> Result<Self> {
        let mut x86 = BOOL(0);
        // SAFETY: plain calls; the handle is ours.
        let process = unsafe {
            let process = Owned::new(OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, false, pid)?);
            IsWow64Process(*process, &mut x86)?;
            process
        };
        let (step, pointer) = if x86.as_bool() { (4, 4) } else { (16, 8) };
        Ok(Self { process, step, pointer, modules: Mutex::default() })
    }

    fn handle(&self) -> HANDLE {
        *self.process
    }

    fn fill(&self, address: usize, bytes: &mut [u8]) -> bool {
        // SAFETY: the buffer's length goes with it, the kernel checks the address.
        unsafe { ReadProcessMemory(self.handle(), address as *const _, bytes.as_mut_ptr().cast(), bytes.len(), None) }.is_ok()
    }

    fn matrix(&self, address: usize) -> Option<[f32; 16]> {
        let mut bytes = [0; DOUBLES];
        match camera::doubles(address) {
            Some(address) => self.fill(address, &mut bytes).then(|| doubles(&bytes))?,
            None => self.fill(address, &mut bytes[..FLOATS]).then(|| floats(&bytes))?,
        }
    }

    /// `matrix` for the addresses from `first` to `last` in one page, by a single read: a call to the kernel takes far longer than all that
    /// is done with one.
    fn page(&self, first: usize, last: usize) -> impl Fn(usize) -> Option<[f32; 16]> {
        let place = |address| camera::doubles(address).unwrap_or(address);
        let (from, mut bytes) = (place(first), [0; PAGE + DOUBLES]);
        let read = bytes.get_mut(..place(last) + DOUBLES - from).is_some_and(|bytes| self.fill(from, bytes));
        move |address| match camera::doubles(address) {
            // The game let go of some of it.
            _ if !read => self.matrix(address),
            Some(address) => doubles(&bytes[address - from..]),
            None => floats(&bytes[address - from..]),
        }
    }

    pub fn camera(&self, address: usize, aspect: f32) -> Option<Camera> {
        Camera::of(&self.matrix(address)?, aspect)
    }

    /// What the game writes: heaps and the modules' globals, not files, code or the GPU's write-combined pages. Stacks may have the
    /// freshest camera, and their pointers lead nowhere for long.
    fn heaps(&self, stacks: bool) -> Vec<(usize, usize)> {
        let (mut address, mut stack, mut found) = (0, ptr::null_mut(), Vec::new());
        let mut region = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: a plain query.
        while unsafe { VirtualQueryEx(self.handle(), Some(address as *const _), &mut region, size_of_val(&region)) } != 0 {
            if region.Protect.contains(PAGE_GUARD) {
                stack = region.AllocationBase;
            }
            let kept = stacks || region.AllocationBase != stack;
            if kept
                && region.State == MEM_COMMIT
                && (region.Type == MEM_PRIVATE || region.Type == MEM_IMAGE)
                // Wine calls a module's globals copied on a write, written or not.
                && (region.Protect == PAGE_READWRITE || region.Protect == PAGE_WRITECOPY)
            {
                found.push((region.BaseAddress as usize, region.RegionSize));
            }
            address = region.BaseAddress as usize + region.RegionSize;
        }
        found
    }

    /// The runs of pages the game has in use, a live camera is there. Reading another one would make Windows give it memory.
    fn in_use(&self, regions: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
        let (mut runs, mut known) = (Vec::<(usize, usize)>::new(), true);
        let mut pages = vec![PSAPI_WORKING_SET_EX_INFORMATION::default(); 4096];
        for (base, size) in regions {
            for part in (base..base + size).step_by(pages.len() * PAGE) {
                let pages = &mut pages[..((base + size - part) / PAGE).min(4096)];
                (part..).step_by(PAGE).zip(pages.iter_mut()).for_each(|(at, page)| page.VirtualAddress = at as *mut _);
                // SAFETY: the buffer's length goes with it. Wine does not know this of another process: all counts as in use there.
                known =
                    known && unsafe { K32QueryWorkingSetEx(self.handle(), pages.as_mut_ptr().cast(), size_of_val(pages) as u32) }.as_bool();
                // SAFETY: any bits are flags, the lowest one tells of the page.
                for page in pages.iter().filter(|page| !known || unsafe { page.VirtualAttributes.Flags } & 1 == 1) {
                    let at = page.VirtualAddress as usize;
                    match runs.last_mut() {
                        Some((start, long)) if *start + *long == at => *long += PAGE,
                        _ => runs.push((at, PAGE)),
                    }
                }
            }
        }
        runs
    }

    /// Shows `see` all the game has in use, in blocks with so many bytes of the next. One thread that lets the game's go first: more of
    /// them read no faster than they slow it.
    fn read<T: Send>(&self, heaps: Vec<(usize, usize)>, beyond: usize, mut see: impl FnMut(usize, &[u8], &mut Vec<T>) + Send) -> Vec<T> {
        let quiet = move || {
            // SAFETY: the thread is our own.
            let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) };
            let (mut buffer, mut found) = (vec![0; BLOCK + beyond], Vec::new());
            for (base, size) in self.in_use(heaps) {
                for from in (0..size).step_by(BLOCK) {
                    let bytes = &mut buffer[..(size - from).min(BLOCK + beyond)];
                    if !self.fill(base + from, bytes) {
                        // The game let go of some of it meanwhile, the rest may hold the camera.
                        for (page, at) in bytes.chunks_mut(PAGE).zip((base + from..).step_by(PAGE)) {
                            if !self.fill(at, page) {
                                // No numbers, so no camera.
                                page.fill(0xff);
                            }
                        }
                    }
                    see(base + from, bytes, &mut found);
                }
            }
            found
        };
        thread::scope(|scope| scope.spawn(quiet).join()).unwrap_or_default()
    }

    /// Every matrix of a camera in the world.
    fn scan(&self, aspect: f32) -> Vec<usize> {
        self.read(self.heaps(true), DOUBLES, |base, bytes, found| {
            let places = (0..bytes.len().min(BLOCK)).step_by(sieve::PART).filter(|&part| self.may_hold(bytes, part));
            let places = places.flat_map(|part| (part..bytes.len().min(part + sieve::PART)).step_by(self.step));
            found.extend(places.flat_map(|at| cameras(&bytes[at..], base + at, aspect)));
        })
    }

    fn may_hold(&self, bytes: &[u8], part: usize) -> bool {
        (0..sieve::STEP).step_by(self.step).any(|shift| {
            let rest = bytes.get(part + shift..).unwrap_or_default();
            let mut end = [0; sieve::WINDOW];
            sieve::may_hold(rest.first_chunk().unwrap_or_else(|| {
                end[..rest.len()].copy_from_slice(rest);
                &end
            }))
        })
    }

    /// The camera the `known` paths lead to, at once. Else waits for someone to turn it. Then `paths_to` it are worth keeping, and the
    /// other places the game has it in come after it. `ready` is asked before each scan and until the camera turns, whether anyone may turn it
    /// now: while not, only the paths are asked. `shape` is the width of the game's frame by its height now: a splash screen has another, and a resize brings a new one. `None`
    /// ends the search, up to a scan late. Nothing may copy the matrix meanwhile, a DLL of ours neither: the copy would look live too.
    pub fn find_camera(&self, known: &[Path], shape: impl Fn() -> Option<f32>, mut ready: impl FnMut() -> bool) -> Option<Vec<usize>> {
        let (mut pause, mut idle, mut asked) = (RESCAN, PAUSE, None::<Instant>);
        // In a menu they may lead nowhere yet.
        let mut along = |aspect| {
            if asked.is_some_and(|at| at.elapsed() < PAUSE) {
                return None;
            }
            asked = Some(Instant::now());
            self.camera_along(known, aspect).filter(|&address| self.holds(address, aspect) && shape() == Some(aspect))
        };
        loop {
            let aspect = shape()?;
            if let Some(address) = along(aspect) {
                return Some(vec![address]);
            }
            if !ready() {
                thread::sleep(POLL);
                continue;
            }
            let all = self.scan(aspect);
            if all.is_empty() {
                let empty = Instant::now();
                while empty.elapsed() < idle && shape() == Some(aspect) {
                    if let Some(address) = along(aspect) {
                        return Some(vec![address]);
                    }
                    thread::sleep(PAUSE);
                }
                (pause, idle) = (RESCAN, (idle * 2).min(RESCAN));
                continue;
            }
            idle = PAUSE;
            let (mut followed, mut follow, mut narrowed) = (Instant::now(), Follow::new(all), false);
            while (followed.elapsed() < RESCAN || followed.elapsed() < pause && !follow.gone())
                && shape() == Some(aspect)
                && (narrowed || ready())
            {
                if let Some(address) = along(aspect) {
                    return Some(vec![address]);
                }
                follow.sample(self, aspect);
                let changes = follow.steady();
                // Copies that stand still can be tens of thousands: drop them once the camera moved, then sample closely.
                if !narrowed && changes >= 3 {
                    (follow, narrowed, followed, pause) = (follow.moving(), true, Instant::now(), RESCAN);
                } else if changes >= TURNS {
                    let live = follow.live();
                    if let Some(&(address, _)) = live.iter().find(|(address, _)| self.holds(*address, aspect))
                        && shape() == Some(aspect)
                    {
                        return Some(follow.copies(&live, address));
                    }
                    break;
                }
                // Each look reads them all: before the camera moves one for a frame will do.
                thread::sleep(Duration::from_millis(if narrowed { 2 } else { 16 }));
            }
            pause = if followed.elapsed() < pause { RESCAN } else { (pause * 2).min(RARELY) };
        }
    }

    fn holds(&self, address: usize, aspect: f32) -> bool {
        let begun = Instant::now();
        while begun.elapsed() < HOLD {
            if self.camera(address, aspect).is_none() {
                return false;
            }
            thread::sleep(Duration::from_millis(1));
        }
        true
    }
}

fn in_the_world(matrix: &[f32; 16], aspect: f32) -> bool {
    Camera::of(matrix, aspect).and_then(|camera| camera.at).is_some_and(|at| length(at) > NEAR)
}

/// Of floats, of doubles or none.
fn cameras(bytes: &[u8], address: usize, aspect: f32) -> impl Iterator<Item = usize> {
    let camera = |matrix: Option<[f32; 16]>| matrix.is_some_and(|matrix| in_the_world(&matrix, aspect));
    let (single, double) = (camera(floats(bytes)), camera(doubles(bytes)));
    [single.then_some(address), double.then_some(address | camera::DOUBLES)].into_iter().flatten()
}

/// None for what cannot be a camera.
fn floats(bytes: &[u8]) -> Option<[f32; 16]> {
    let numbers = bytes.first_chunk::<FLOATS>()?.as_chunks().0;
    let number = |i: usize| f32::from_le_bytes(numbers[i]);
    facings(number).contains(&true).then(|| std::array::from_fn(number))
}

fn doubles(bytes: &[u8]) -> Option<[f32; 16]> {
    let numbers = bytes.first_chunk::<DOUBLES>()?.as_chunks().0;
    let number = |i: usize| f64::from_le_bytes(numbers[i]);
    facings(|i| number(i) as f32).contains(&true).then(|| narrow(std::array::from_fn(number)))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};

    use camera::Pose;
    use windows::Win32::System::Memory::{MEM_RESERVE, VirtualAlloc};

    use super::*;

    #[test]
    fn a_window_of_another_shape_before_the_game_does_not_end_the_search() -> Result<()> {
        const SHAPE: f32 = 1.6;
        let (memory, matrix) = (Memory::of(std::process::id())?, Box::new([const { AtomicU32::new(0) }; 16]));
        let (done, asked) = (AtomicBool::new(false), AtomicUsize::new(0));
        let found = thread::scope(|scope| {
            scope.spawn(|| {
                for step in 0.. {
                    let turn = [0., 30. * (step as f32 / 20.).sin(), 0.];
                    let now = Pose { at: [120., 40., 3.], turn, fov: 90. }.matrix(SHAPE);
                    matrix.iter().zip(now).for_each(|(to, from)| to.store(from.to_bits(), Relaxed));
                    if done.load(Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            });
            let begun = Instant::now();
            let shape = || (begun.elapsed().as_secs() < 10).then(|| if asked.fetch_add(1, Relaxed) == 0 { 1.5 } else { SHAPE });
            let found = memory.find_camera(&[], shape, || true);
            done.store(true, Relaxed);
            found
        });
        // It may be the copy on the stack of the thread above, gone by now.
        found.map(drop).ok_or_else(|| "no live camera".into())
    }

    #[test]
    fn a_matrix_of_doubles_is_found_and_read() -> Result<()> {
        #[repr(align(16))]
        struct Aligned([f64; 16]);
        const SHAPE: f32 = 1.45;
        // Unreal 5, kilometres from its origin in centimetres.
        let pose = Pose { at: [417394.84, 410461.47, 2162.25], turn: [4., 98., 0.], fov: 90. };
        let matrix = Box::new(Aligned(pose.matrix(SHAPE).map(f64::from)));
        let (memory, address) = (Memory::of(std::process::id())?, matrix.0.as_ptr() as usize | camera::DOUBLES);
        assert!(memory.scan(SHAPE).contains(&address));
        assert_eq!(memory.matrix(address), Some(pose.matrix(SHAPE)));
        Ok(())
    }

    #[test]
    fn a_matrix_is_found_wherever_it_lies() -> Result<()> {
        const SHAPE: f32 = 1.35;
        let matrix = Pose { at: [120., 40., 3.], turn: [4., 98., 0.], fov: 90. }.matrix(SHAPE);
        let mut own = Memory::of(std::process::id())?;
        let mut memory = vec![0f32; (BLOCK * 3) / 4];
        let begin = memory.as_ptr().align_offset(PAGE);
        // Around the ends of what is read at once and asked at once, and where only 32-bit code would put it.
        let around = |end: usize| (end - 5 * 16..end + 2 * 16).step_by(16);
        let places = around(BLOCK).chain(around(sieve::PART * 3)).map(|at| (at, 16)).chain([(BLOCK - 4, 4), (sieve::PART * 5 + 8, 4)]);
        for (at, step) in places {
            let place = begin + at / 4;
            memory[place..place + 16].copy_from_slice(&matrix);
            let address = &raw const memory[place] as usize;
            own.step = step;
            let found = own.scan(SHAPE);
            assert_eq!(found.iter().filter(|&&one| one == address).count(), 1, "{at}");
            assert!(own.camera(address, SHAPE).is_some());
            memory[place..place + 16].fill(0.);
        }
        Ok(())
    }

    #[test]
    fn a_scan_leaves_untouched_memory_untouched() -> Result<()> {
        const PAGES: usize = 1000;
        let memory = Memory::of(std::process::id())?;
        // SAFETY: a fresh region, freed with the process. One page of it is written.
        let region = unsafe { VirtualAlloc(None, PAGES * PAGE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
        // SAFETY: inside that region.
        unsafe { region.cast::<u8>().add(500 * PAGE).write_volatile(1) };
        let used = || memory.in_use(vec![(region as usize, PAGES * PAGE)]);
        assert_eq!(used(), [(region as usize + 500 * PAGE, PAGE)]);
        memory.scan(1.6);
        assert_eq!(used(), [(region as usize + 500 * PAGE, PAGE)]);
        Ok(())
    }

    #[test]
    fn a_camera_in_its_own_metre_is_not_one_in_the_world() {
        // Death Stranding 2 has both, the second to draw with.
        let seen = |at| in_the_world(&Pose { at, turn: [20., 40., 0.], fov: 74. }.matrix(1.6), 1.6);
        assert!(seen([473.98, 809.97, 164.96]));
        assert!(!seen([0.98, 0.97, 0.96]));
    }
}
