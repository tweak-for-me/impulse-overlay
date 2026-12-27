//! The ways from a module's own memory to a matrix. An address dies with the process, and Unity moves its camera in play: a way outlives both.
//! After the game's update it leads nowhere.

use std::{collections::HashSet, fmt, str::FromStr};

use windows::Win32::{
    Foundation::HMODULE,
    System::ProcessStatus::{K32EnumProcessModulesEx, K32GetModuleBaseNameW, K32GetModuleInformation, LIST_MODULES_ALL, MODULEINFO},
};

use crate::{Memory, Result, in_the_world};

/// What an object holds lies this close behind the place its pointers lead to.
const REACH: usize = 0x1000;
/// Each costs a read of the whole memory, and in every game tried some way this short outlived a restart.
const STEPS: usize = 3;
/// Pointers followed further, the closest first.
const HOLDERS: usize = 3000;
/// Ways given, the shortest first.
const PATHS: usize = 200;
/// A power of two.
const PAGES: usize = 1 << 18;

/// From a place in a module: read a pointer and add a step, as many times as there are steps. As text to keep: `at,step,step module`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Path {
    module: String,
    at: usize,
    steps: Vec<usize>,
}

impl fmt::Display for Path {
    fn fmt(&self, to: &mut fmt::Formatter) -> fmt::Result {
        // The name last: it may have spaces.
        write!(to, "{:x}", self.at)?;
        self.steps.iter().try_for_each(|step| write!(to, ",{step:x}"))?;
        write!(to, " {}", self.module)
    }
}

impl FromStr for Path {
    type Err = Box<dyn std::error::Error>;

    fn from_str(text: &str) -> Result<Self> {
        let (numbers, module) = text.split_once(' ').ok_or("no module")?;
        let mut numbers = numbers.split(',').map(|number| usize::from_str_radix(number, 16));
        let at = numbers.next().ok_or("no place")??;
        Ok(Self { module: module.into(), at, steps: numbers.collect::<std::result::Result<_, _>>()? })
    }
}

struct Module {
    name: String,
    base: usize,
    size: usize,
}

/// A place and the steps from it to the matrix.
type Holder = (usize, Vec<usize>);

impl Memory {
    /// The ways to a matrix that was found, to keep for the next time. Takes a few reads of the game's whole memory, as quiet as a search.
    pub fn paths_to(&self, matrix: usize) -> Result<Vec<Path>> {
        let modules = self.modules()?;
        let (mut holders, mut paths, mut known) = (vec![(matrix, Vec::new())], Vec::new(), HashSet::new());
        for left in (0..=STEPS).rev() {
            let mut further = Vec::new();
            for (at, steps) in holders {
                if let Some(module) = modules.iter().find(|module| (module.base..module.base + module.size).contains(&at)) {
                    paths.push(Path { module: module.name.clone(), at: at - module.base, steps });
                } else if further.len() < HOLDERS && known.insert(at) {
                    further.push((at, steps));
                }
            }
            if left == 0 || further.is_empty() || paths.len() >= PATHS {
                break;
            }
            holders = self.holders(further);
        }
        paths.truncate(PATHS);
        Ok(paths)
    }

    /// The camera most of the `paths` lead to now. Takes a millisecond or two and no turn of the camera.
    pub fn camera_along(&self, paths: &[Path], aspect: f32) -> Option<usize> {
        let modules = if paths.is_empty() { Vec::new() } else { self.modules().ok()? };
        let end = |path: &Path| {
            let module = modules.iter().find(|module| module.name == path.module)?;
            path.steps.iter().try_fold(module.base.checked_add(path.at)?, |at, step| self.pointer(at)?.checked_add(*step))
        };
        let mut ends: Vec<usize> = paths.iter().filter_map(end).collect();
        ends.sort_unstable();
        let mut ends: Vec<&[usize]> = ends.chunk_by(|a, b| a == b).collect();
        ends.sort_by_key(|same| std::cmp::Reverse(same.len()));
        ends.into_iter().map(|same| same[0]).find(|&at| self.matrix(at).is_some_and(|matrix| in_the_world(&matrix, aspect)))
    }

    /// The pointers to one of `ends` or a little before it, the closest first.
    fn holders(&self, mut ends: Vec<Holder>) -> Vec<Holder> {
        ends.sort_unstable();
        // Few words get past this table, and it fits a core's own cache.
        let mut pages = vec![false; PAGES];
        let page = |at: usize| (at / REACH) % PAGES;
        ends.iter().flat_map(|(end, _)| [end.saturating_sub(REACH), *end]).for_each(|at| pages[page(at)] = true);
        let look = |at: usize, word: usize| {
            let end = pages[page(word)].then(|| ends.partition_point(|(end, _)| *end < word))?;
            let step = ends.get(end)?.0 - word;
            (step < REACH).then_some((step, at, end))
        };
        let mut found = self.read(0, |base, bytes, found| {
            let places = (base..).step_by(self.pointer);
            if self.pointer == 4 {
                found.extend(places.zip(bytes.as_chunks().0).filter_map(|(at, word)| look(at, u32::from_le_bytes(*word) as usize)));
            } else {
                found.extend(places.zip(bytes.as_chunks().0).filter_map(|(at, word)| look(at, u64::from_le_bytes(*word) as usize)));
            }
        });
        found.sort_unstable();
        found.into_iter().map(|(step, at, end)| (at, [&[step], &*ends[end].1].concat())).collect()
    }

    fn pointer(&self, at: usize) -> Option<usize> {
        let mut bytes = [0; 8];
        self.fill(at, &mut bytes[..self.pointer]).then(|| u64::from_le_bytes(bytes) as usize)
    }

    fn modules(&self) -> Result<Vec<Module>> {
        let (mut handles, mut bytes) = ([HMODULE::default(); 1024], 0);
        // SAFETY: the sizes are the arrays'; a module that goes meanwhile only has no name.
        unsafe {
            K32EnumProcessModulesEx(self.handle(), handles.as_mut_ptr(), size_of_val(&handles) as u32, &mut bytes, LIST_MODULES_ALL.0)
                .ok()?;
            let handles = handles.iter().take(bytes as usize / size_of::<HMODULE>());
            Ok(handles
                .map(|&handle| {
                    let (mut name, mut module) = ([0; 260], MODULEINFO::default());
                    let length = K32GetModuleBaseNameW(self.handle(), Some(handle), &mut name) as usize;
                    let _ = K32GetModuleInformation(self.handle(), handle, &mut module, size_of_val(&module) as u32);
                    let name = String::from_utf16_lossy(&name[..length]).to_lowercase();
                    Module { name, base: module.lpBaseOfDll as usize, size: module.SizeOfImage as usize }
                })
                .collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicPtr, Ordering::Relaxed};

    use camera::Pose;

    use super::*;

    #[repr(align(16))]
    struct Matrix([f32; 16]);

    struct Game {
        _more: [usize; 5],
        view: Box<Matrix>,
    }

    static GAME: AtomicPtr<Game> = AtomicPtr::new(std::ptr::null_mut());

    #[test]
    fn a_path_leads_to_the_camera_after_the_game_moved_it() -> Result<()> {
        const SHAPE: f32 = 1.55;
        // As a game does it: the old one stays, but is no camera.
        let put = |turn| {
            let matrix = Pose { at: [120., 40., 3.], turn: [0., turn, 0.], fov: 90. }.matrix(SHAPE);
            let game = Box::leak(Box::new(Game { _more: [0; 5], view: Box::new(Matrix(matrix)) }));
            let address = &raw const *game.view as usize;
            let old = GAME.swap(game, Relaxed);
            // SAFETY: null or leaked above, and only this test knows of it.
            if let Some(old) = unsafe { old.as_mut() } {
                old.view.0 = [0.; 16];
            }
            address
        };
        let memory = Memory::of(std::process::id())?;
        let paths = memory.paths_to(put(20.))?;
        let kept: Vec<Path> = paths.iter().map(|path| path.to_string().parse()).collect::<Result<_>>()?;
        assert_eq!(kept, paths);
        let moved = put(70.);
        assert_eq!(memory.camera_along(&kept, SHAPE), Some(moved));
        assert_eq!(memory.find_camera(&kept, || SHAPE, std::time::Duration::from_secs(1), |_, _| {})?, moved);
        Ok(())
    }
}
