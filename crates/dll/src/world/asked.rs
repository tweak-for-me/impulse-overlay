//! Wine shows Direct3D's frames through Vulkan, a while after the game asked for them and on a thread of its own: the camera may have
//! moved on by then. So it is read as the game asks, and waits here for its frame. The place of a mark's own thing is still read as the
//! frame is shown: things move less than the camera turns.

use std::{
    collections::VecDeque,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use super::eye::{self, Matrix};
use crate::draw::Source;

/// The game is not heard any more: the last one shown is not the one that is shown now.
const QUIET: Duration = Duration::from_millis(100);
/// More than a game may be ahead.
pub const MOST: usize = 16;

/// The camera's, 0 for none.
static MATRIX: AtomicU64 = AtomicU64::new(0);
/// None until the game is heard.
static ASKED: Mutex<Option<Asked>> = Mutex::new(None);

#[derive(Default)]
struct Asked {
    camera: eye::Source,
    /// It shows them, the others are not the game's.
    chain: Option<Source>,
    /// Those on their way, the oldest first.
    frames: VecDeque<Option<Matrix>>,
    /// The last one shown.
    shown: Option<(Instant, Option<Matrix>)>,
    /// `frames` has them all. With one too many or too few every frame after has the camera of another.
    whole: bool,
}

impl Asked {
    fn ask(&mut self, matrix: u64) {
        if self.camera.matrix != matrix {
            // Their number holds for any camera.
            self.frames.iter_mut().for_each(|frame| *frame = None);
            (self.camera, self.shown) = (eye::Source::new(matrix), None);
        }
        if self.frames.len() == MOST {
            self.frames.clear();
        }
        self.frames.push_back(self.camera.read());
    }

    fn refused(&mut self) {
        self.frames.pop_back();
    }

    fn settled(&mut self) {
        self.frames.clear();
        self.whole = true;
    }

    fn next(&mut self, chain: Source, taken: bool) {
        if self.chain != Some(chain) {
            if !taken {
                return;
            }
            self.whole &= self.chain.replace(chain).is_none();
        }
        if let Some(next) = self.frames.pop_front() {
            self.shown = Some((Instant::now(), next));
        }
    }

    fn retire(&mut self, chain: Source) {
        if self.chain == Some(chain) {
            (self.chain, self.whole) = (None, false);
        }
    }

    fn shown(&self, matrix: u64) -> Option<Option<Matrix>> {
        let (at, camera) = self.shown.filter(|_| self.camera.matrix == matrix)?;
        (at.elapsed() < QUIET).then_some(camera)
    }
}

fn asked() -> MutexGuard<'static, Option<Asked>> {
    ASKED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A host comes: nobody has counted since the last one.
pub fn reset() {
    *asked() = None;
}

pub fn follow(matrix: u64) {
    MATRIX.store(matrix, Relaxed);
}

pub fn follows() -> bool {
    MATRIX.load(Relaxed) != 0
}

/// The game asks for a frame. `settle`: until all before it are shown. Only when nobody knows how many are on their way.
pub fn ask(settle: impl FnOnce()) {
    if follows() && !asked().get_or_insert_default().whole {
        settle();
        asked().get_or_insert_default().settled();
    }
    asked().get_or_insert_default().ask(MATRIX.load(Relaxed));
}

/// The one just asked for never comes.
pub fn refused() {
    if let Some(asked) = asked().as_mut() {
        asked.refused();
    }
}

/// The next one is shown, if this swap chain is the game's: known by the last one `taken`, which was drawn into. It may come twice.
pub fn next(chain: Source, taken: bool) {
    if let Some(asked) = asked().as_mut() {
        asked.next(chain, taken);
    }
}

/// Another comes in its place, maybe with the same number. Some frames may be left out between the two.
pub fn retire(chain: Source) {
    if let Some(asked) = asked().as_mut() {
        asked.retire(chain);
    }
}

/// As the camera was for the frame that is shown now. None if no one heard the game ask for it: on Windows it is shown as it is asked for.
pub fn shown(matrix: u64) -> Option<Option<Matrix>> {
    asked().as_ref()?.shown(matrix)
}

#[test]
fn a_frame_has_the_camera_it_was_asked_for_with() {
    let cameras = [0f32, 100.].map(|at| Box::new(std::cell::UnsafeCell::new([at; 16])));
    let [matrix, other] = cameras.each_ref().map(|camera| camera.get() as u64);
    let [game, side] = [1, 2].map(Source::Vulkan);
    let mut asked = Asked::default();
    let ask_at = |asked: &mut Asked, at: f32| {
        // SAFETY: ours, and read by no one now.
        unsafe { cameras[0].get().write_volatile([at; 16]) };
        asked.ask(matrix);
    };
    let next = |asked: &mut Asked, chain, taken| {
        asked.next(chain, taken);
        asked.shown(matrix).map(|camera| camera.map(|camera| camera[0]))
    };
    assert_eq!(next(&mut asked, game, true), None, "not asked for yet");
    asked.settled();
    // The game is up to two ahead.
    ask_at(&mut asked, 1.);
    ask_at(&mut asked, 2.);
    assert_eq!(next(&mut asked, game, true), Some(Some(1.)));
    ask_at(&mut asked, 3.);
    ask_at(&mut asked, 4.);
    asked.refused();
    ask_at(&mut asked, 5.);
    assert_eq!(next(&mut asked, side, false), Some(Some(1.)), "another window's");
    assert_eq!(
        [true, false, true, true].map(|taken| next(&mut asked, game, taken).flatten()),
        [2., 3., 5., 5.].map(Some),
        "the last came twice"
    );
    assert!(asked.whole);
    // Another swap chain left out the first of these.
    ask_at(&mut asked, 6.);
    ask_at(&mut asked, 7.);
    asked.retire(game);
    next(&mut asked, game, true);
    assert!(!asked.whole);
    asked.settled();
    ask_at(&mut asked, 8.);
    asked.ask(other);
    asked.next(game, true);
    assert_eq!([matrix, other].map(|matrix| asked.shown(matrix)), [None, Some(None)], "asked for with the camera before");
    asked.next(game, true);
    assert_eq!(asked.shown(other), Some(Some([100.; 16])));
    std::thread::sleep(QUIET);
    assert_eq!(asked.shown(other), None, "the game is not heard any more");
    assert!(asked.whole);
}
