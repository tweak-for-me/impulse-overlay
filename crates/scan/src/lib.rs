//! Another process's memory and the address of its camera. Any engine keeps many copies of a view-projection matrix: the live one changes as the camera
//! turns and gets each facing first.

use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use camera::{Camera, Depth, Vec3, facings, length, narrow};
use windows::{
    Win32::{
        Foundation::HANDLE,
        System::{
            Diagnostics::Debug::ReadProcessMemory,
            Memory::{MEM_COMMIT, MEM_IMAGE, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_READWRITE, VirtualQueryEx},
            Threading::{IsWow64Process, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ},
        },
    },
    core::{BOOL, Owned},
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const BLOCK: usize = 4 << 20;
/// Of a matrix of floats, and of doubles.
const FLOATS: usize = 64;
const DOUBLES: usize = 128;
/// Changes of the live matrix before it is picked: a few seconds of turning.
const TURNS: usize = 60;
/// Memory that is a camera now and then can live longer than that: the pick has to stay one this long.
const HOLD: Duration = Duration::from_millis(300);
/// A new swap chain can take the copies followed with it.
const RESCAN: Duration = Duration::from_secs(10);
/// After a scan that found nothing, as in a menu: the game needs the cores.
const PAUSE: Duration = Duration::from_secs(1);
/// A game may draw from the camera itself, or from the corner of the metre it is in, up to 1.73 away. The world has another origin.
const NEAR: f32 = 1.75;

pub struct Memory {
    process: Owned<HANDLE>,
    /// Between places where a matrix may begin: 32-bit code aligns its numbers and no more.
    step: usize,
}

// SAFETY: a process handle serves any thread.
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
        Ok(Self { process, step: if x86.as_bool() { 4 } else { 16 } })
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

    pub fn camera(&self, address: usize, aspect: f32) -> Option<Camera> {
        Camera::of(&self.matrix(address)?, aspect)
    }

    /// What the game writes: heaps and the modules' written globals, not files, code or the GPU's write-combined pages.
    fn heaps(&self) -> Vec<(usize, usize)> {
        let (mut address, mut found) = (0, Vec::new());
        let mut region = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: a plain query.
        while unsafe { VirtualQueryEx(self.handle(), Some(address as *const _), &mut region, size_of_val(&region)) } != 0 {
            if region.State == MEM_COMMIT && (region.Type == MEM_PRIVATE || region.Type == MEM_IMAGE) && region.Protect == PAGE_READWRITE {
                found.push((region.BaseAddress as usize, region.RegionSize));
            }
            address = region.BaseAddress as usize + region.RegionSize;
        }
        found
    }

    /// Every matrix of a camera in the world.
    fn scan(&self, aspect: f32) -> Vec<usize> {
        let blocks: Vec<(usize, usize)> = self
            .heaps()
            .into_iter()
            .flat_map(|(base, size)| (0..size).step_by(BLOCK).map(move |at| (base + at, (size - at).min(BLOCK + DOUBLES))))
            .collect();
        let (next, found) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
        // Half the cores at most: the game is running.
        let threads = thread::available_parallelism().map_or(2, |count| count.get() / 2).clamp(1, 6);
        thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    let mut buffer = vec![0; BLOCK + DOUBLES];
                    while let Some(&(base, size)) = blocks.get(next.fetch_add(1, Relaxed)) {
                        let bytes = &mut buffer[..size];
                        if !self.fill(base, bytes) {
                            continue;
                        }
                        let camera = |matrix: Option<[f32; 16]>| matrix.is_some_and(|matrix| in_the_world(&matrix, aspect));
                        let cameras = (0..size).step_by(self.step).flat_map(|at| {
                            let address = base + at;
                            let (single, double) = (camera(floats(&bytes[at..])), camera(doubles(&bytes[at..])));
                            [single.then_some(address), double.then_some(address | camera::DOUBLES)].into_iter().flatten()
                        });
                        let cameras: Vec<usize> = cameras.collect();
                        found.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).extend(cameras);
                    }
                });
            }
        });
        let mut found = found.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner());
        found.sort_unstable();
        found.dedup();
        found
    }

    /// Waits for someone to turn the camera, which can be asked for on `scanned`: so many matrices may be it, found in so long.
    /// `shape` is the width of the game's frame by its height now: a splash screen has another, and a resize brings a new one.
    /// Nothing may copy the matrix meanwhile, a DLL of ours neither: the copy would look live too. `limit` may end one scan late.
    pub fn find_camera(&self, shape: impl Fn() -> f32, limit: Duration, mut scanned: impl FnMut(usize, Duration)) -> Result<usize> {
        let started = Instant::now();
        while started.elapsed() < limit {
            let (begun, aspect) = (Instant::now(), shape());
            let all = self.scan(aspect);
            scanned(all.len(), begun.elapsed());
            if all.is_empty() {
                thread::sleep(PAUSE);
                continue;
            }
            let (followed, mut follow, mut narrowed) = (Instant::now(), Follow::new(all), false);
            while followed.elapsed() < RESCAN && started.elapsed() < limit && shape() == aspect {
                follow.sample(self, aspect);
                // Copies that stand still can be tens of thousands: drop them once the camera moved, then sample closely.
                if !narrowed && follow.steady() >= 3 {
                    (follow, narrowed) = (follow.moving(), true);
                } else if follow.steady() >= TURNS {
                    if let Some(address) = follow.live().into_iter().find(|&address| self.holds(address, aspect))
                        && shape() == aspect
                    {
                        return Ok(address);
                    }
                    break;
                }
                thread::sleep(Duration::from_millis(2));
            }
        }
        Err("no live camera".into())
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

/// Candidates over time.
struct Follow(Vec<Candidate>);

#[derive(Default)]
struct Candidate {
    address: usize,
    /// At each sample.
    facing: Vec<Option<Vec3>>,
    up: Vec3,
    reversed: Option<bool>,
    changes: usize,
    valid: usize,
}

impl Follow {
    fn new(addresses: Vec<usize>) -> Self {
        Self(addresses.into_iter().map(|address| Candidate { address, ..Default::default() }).collect())
    }

    fn sample(&mut self, memory: &Memory, aspect: f32) {
        for one in &mut self.0 {
            let matrix = memory.matrix(one.address);
            one.reversed = one.reversed.or_else(|| Some(Depth::of(matrix.as_ref()?, aspect, false)?.reversed()));
            let now = matrix.and_then(|matrix| Camera::of(&matrix, aspect)).map(|camera| {
                let scale = length(camera.up);
                one.up = std::array::from_fn(|i| one.up[i] + camera.up[i] / scale);
                camera.forward
            });
            one.changes += usize::from(now.is_some() && one.facing.last().is_some_and(|before| before.is_some() && *before != now));
            one.valid += usize::from(now.is_some());
            one.facing.push(now);
        }
    }

    /// The most changes of a candidate that was a camera at every sample: memory that flickers counts for nothing.
    fn steady(&self) -> usize {
        self.0.iter().filter(|one| one.valid == one.facing.len()).map(|one| one.changes).max().unwrap_or(0)
    }

    /// Only the steady ones that changed, followed afresh.
    fn moving(self) -> Self {
        Self::new(self.0.into_iter().filter(|one| one.changes > 0 && one.valid == one.facing.len()).map(|one| one.address).collect())
    }

    /// Those that keep up with the most changed one, the first to get each facing first.
    fn live(&self) -> Vec<usize> {
        let key = |facing: Vec3| facing.map(f32::to_bits);
        let mut first = HashMap::new();
        for sample in 0..self.0.first().map_or(0, |one| one.facing.len()) {
            for facing in self.0.iter().filter_map(|one| one.facing[sample]) {
                first.entry(key(facing)).or_insert(sample);
            }
        }
        let mut live: Vec<_> = self.0.iter().filter(|one| one.valid * 10 >= one.facing.len() * 9).collect();
        let most = live.iter().map(|one| one.changes).max().unwrap_or(0);
        let late = |one: &Candidate| {
            let changed = one.facing.windows(2).enumerate().filter_map(|(at, pair)| Some((at + 1, pair[0]?, pair[1]?)));
            let late: usize = changed.filter(|(_, before, now)| before != now).map(|(at, _, now)| at - first[&key(now)]).sum();
            late as f32 / one.changes.max(1) as f32
        };
        live.retain(|one| one.changes * 2 >= most);
        let usual = vertical(&live);
        let rank = |one: &Candidate| {
            let reflected = usual.is_some_and(|(axis, sign)| one.up[axis] * sign < -0.5 * one.valid as f32);
            // Reversed depth is made to draw with: a game that has both keeps the usual one for its own sums.
            let depth = one.reversed.map_or(2, |reversed| u8::from(!reversed));
            ((reflected, depth), late(one), one.address)
        };
        let mut ranked: Vec<_> = live.into_iter().map(rank).collect();
        ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
        ranked.into_iter().map(|(_, _, address)| address).collect()
    }
}

/// Water can have a faster camera. Only a majority of live views can put the opposite orientation last.
fn vertical(live: &[&Candidate]) -> Option<(usize, f32)> {
    let mut votes = [[0; 2]; 3];
    let mut present = 0;
    for one in live.iter().filter(|one| matches!(one.facing.last(), Some(Some(_)))) {
        present += 1;
        let up = one.up.map(f32::abs);
        let axis = (0..3).max_by(|&a, &b| up[a].total_cmp(&up[b]))?;
        if up[axis] > 0.5 * one.valid as f32 {
            votes[axis][usize::from(one.up[axis] > 0.)] += 1;
        }
    }
    for (axis, [negative, positive]) in votes.into_iter().enumerate() {
        if negative.max(positive) > present / 2 {
            return Some((axis, if negative > positive { -1. } else { 1. }));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU32};

    use camera::Pose;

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
            let shape = || if asked.fetch_add(1, Relaxed) == 0 { 1.5 } else { SHAPE };
            let found = memory.find_camera(shape, Duration::from_secs(10), |_, _| {});
            done.store(true, Relaxed);
            found
        });
        assert!(memory.camera(found?, SHAPE).is_some());
        Ok(())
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
    fn a_camera_in_its_own_metre_is_not_one_in_the_world() {
        // Death Stranding 2 has both, the second to draw with.
        let seen = |at| in_the_world(&Pose { at, turn: [20., 40., 0.], fov: 74. }.matrix(1.6), 1.6);
        assert!(seen([473.98, 809.97, 164.96]));
        assert!(!seen([0.98, 0.97, 0.96]));
    }

    #[test]
    fn the_reflection_can_turn_first_but_the_views_that_agree_come_first() {
        for axis in 0..3 {
            for sign in [-1., 1.] {
                let view = |address, lag: usize, reflected, changes| {
                    let mut up = [0.; 3];
                    up[axis] = if reflected { -sign } else { sign } * 10.;
                    let facing = (0usize..10).map(|i| Some([i.saturating_sub(lag) as f32, 0., 0.])).collect();
                    Candidate { address, up, facing, valid: 10, changes, reversed: Some(false) }
                };
                let water = || view(1, 0, true, 9);
                let camera = || view(2, 1, false, 8);
                let later = view(3, 2, false, 7);
                let still = view(4, 10, true, 0);
                assert_eq!(Follow(vec![later, water(), still, camera()]).live(), [2, 3, 1]);
                assert_eq!(Follow(vec![camera(), water()]).live(), [1, 2]);

                let drawn = |address| Candidate { reversed: Some(true), ..view(address, 2, false, 7) };
                let water_drawn = Candidate { address: 6, reversed: Some(true), ..water() };
                assert_eq!(Follow(vec![camera(), water_drawn, drawn(5)]).live(), [5, 2, 6]);

                let gone = |address| {
                    let mut one = view(address, 1, false, 7);
                    one.facing[9] = None;
                    one.valid -= 1;
                    one
                };
                assert_eq!(Follow(vec![camera(), water(), gone(4), gone(5)]).live()[0], 1);
            }
        }
    }

    #[test]
    fn what_is_no_camera_any_more_does_not_outdo_the_live_one() {
        let one = |address, changes, facing: Vec<Option<Vec3>>| Candidate {
            address,
            valid: facing.iter().flatten().count(),
            facing,
            changes,
            ..Default::default()
        };
        let live = one(1, 59, (0..180).map(|at| Some([(at / 3) as f32, 0., 0.])).collect());
        let gone = one(2, 139, (0..180).map(|at| (at < 140).then_some([0., at as f32, 0.])).collect());
        assert_eq!(Follow(vec![gone, live]).live(), [1]);
    }
}
