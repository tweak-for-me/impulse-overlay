//! The game's depth for one click: the texels around the cursor, out of the frame between two Presents. Each API finds it its own way.

mod patch;
#[cfg(test)]
mod tests;
mod written;
pub use patch::{Net, SIDE, Sample};
#[cfg(test)]
pub use tests::turn;
pub use written::{Place, Texel, Written};

use std::{
    array::from_fn,
    cell::Cell,
    hint::spin_loop,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Mutex, MutexGuard, PoisonError, TryLockError,
        atomic::{AtomicU64, AtomicUsize, Ordering::*},
    },
    thread::JoinHandle,
};

use crate::error::{Error, Result};

/// The most a click may ask of besides its own pixel.
pub const POINTS: usize = 128;

const ARMED: u64 = 1;
const OPEN: u64 = 2;
const CLOSED: u64 = 3;
const MISSED: u64 = 4;
const SHOWN: u64 = 5;
const MASK: u64 = 7;
static PHASE: AtomicU64 = AtomicU64::new(0);
static CHAIN: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    // Only the Present that opened or closed this frame can confirm it.
    static TICKET: Cell<u64> = const { Cell::new(0) };
    // What we call ourselves passes our hooks too.
    static OURS: Cell<bool> = const { Cell::new(false) };
    // One thread records a list.
    static PASS: Cell<Pass> = const { Cell::new(Pass::UNKNOWN) };
}

fn advance(ticket: u64, next: u64) -> Option<u64> {
    let value = (ticket & !MASK) | next;
    PHASE.compare_exchange(ticket, value, AcqRel, Acquire).ok().map(|_| value)
}

/// Around every Present, drawn over or not. A skipped one ends the frame too: its depth cannot use a later camera.
pub fn presenting(chain: usize) {
    let ticket = PHASE.load(Acquire);
    if CHAIN.load(Relaxed) != chain {
        return;
    }
    match ticket & MASK {
        OPEN => TICKET.set(advance(ticket, CLOSED).unwrap_or(0)),
        ARMED | CLOSED => _ = advance(ticket, MISSED),
        _ => {}
    }
}

pub fn presented(success: bool) {
    let ticket = TICKET.replace(0);
    let next = match ticket & MASK {
        ARMED => OPEN,
        CLOSED => SHOWN,
        _ => return,
    };
    advance(ticket, if success { next } else { MISSED });
}

fn is(phase: u64) -> bool {
    PHASE.load(Acquire) & MASK == phase
}

/// The frame after this Present. Dropped, the hooks look no more.
pub struct Watched(());

impl Watched {
    pub fn next(chain: usize) -> Self {
        let ticket = (PHASE.load(Relaxed) & !MASK).wrapping_add(MASK + 1) | ARMED;
        CHAIN.store(chain, Relaxed);
        PHASE.store(ticket, Release);
        TICKET.set(ticket);
        Self(())
    }

    /// In the very Present that ends it.
    pub fn over(&self) -> bool {
        is(CLOSED)
    }

    pub fn shown(&self) -> bool {
        is(SHOWN)
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        PHASE.fetch_and(!MASK, Release);
    }
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where the hooks of an API find what the renderer looks for.
pub struct Slot<P>(Mutex<Option<P>>);

impl<P> Slot<P> {
    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }

    pub fn get(&self) -> MutexGuard<'_, Option<P>> {
        lock(&self.0)
    }

    /// For a thread that may hold a lock the hooks need. A hook that only counts is out of the slot in no time, one that waits for that
    /// lock never is.
    pub fn try_get(&self) -> Option<MutexGuard<'_, Option<P>>> {
        const LOOKS: usize = 1000;
        (0..LOOKS).find_map(|_| match self.0.try_lock() {
            Ok(held) => Some(held),
            Err(TryLockError::Poisoned(held)) => Some(held.into_inner()),
            Err(TryLockError::WouldBlock) => {
                spin_loop();
                None
            }
        })
    }

    /// From a hook: a load and no more unless a click waits for this frame.
    pub fn with(&self, act: impl FnOnce(&mut P)) {
        Self::while_open(|| Some(self.get()), act);
    }

    /// The same for a thread that may hold a lock the renderer needs: skipped if another keeps the slot.
    pub fn try_with(&self, act: impl FnOnce(&mut P)) {
        Self::while_open(|| self.try_get(), act);
    }

    fn while_open<'a>(get: impl FnOnce() -> Option<MutexGuard<'a, Option<P>>>, act: impl FnOnce(&mut P))
    where
        P: 'a,
    {
        let ticket = PHASE.load(Acquire);
        if ticket & MASK != OPEN || OURS.replace(true) {
            return;
        }
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // The frame may have ended on the way to the slot.
            get().filter(|_| PHASE.load(Acquire) == ticket)?.as_mut().map(act)
        }));
        OURS.set(false);
    }
}

/// Hooks that go in at the first click, on a thread of their own: stopping the game's threads is not for the one that presents.
pub struct Hooks(Mutex<State>);

enum State {
    Out,
    Coming(JoinHandle<Result<()>>),
    In(Option<String>),
}

impl Hooks {
    pub const fn new() -> Self {
        Self(Mutex::new(State::Out))
    }

    /// False while they are on their way: ask again at the next Present.
    pub fn ready<F: FnOnce() -> Result<()> + Send + 'static>(&self, install: impl FnOnce() -> Result<F>) -> Result<bool> {
        let mut state = lock(&self.0);
        *state = match std::mem::replace(&mut *state, State::Out) {
            State::Out => State::Coming(std::thread::spawn(install()?)),
            State::Coming(job) if job.is_finished() => {
                State::In(job.join().unwrap_or_else(|_| Err(Error::new("a panic"))).err().map(|error| format!("depth hooks: {error}")))
            }
            other => other,
        };
        match &*state {
            State::In(None) => Ok(true),
            State::In(Some(failed)) => Err(Error::new(failed)),
            _ => Ok(false),
        }
    }
}

/// What a thread draws to.
#[derive(Clone, Copy)]
struct Pass {
    /// Of the frame it was seen in.
    ticket: u64,
    deep: bool,
    view: Option<[u32; 2]>,
}

impl Pass {
    /// One that began before the frame said nothing of its depth.
    const UNKNOWN: Self = Self { ticket: 0, deep: true, view: None };
}

/// Where on the game's screen.
#[derive(Clone, Default)]
pub struct Click {
    size: [u32; 2],
    pixel: [u32; 2],
    points: Vec<[u32; 2]>,
    /// What the frame drew with depth to that has the screen's shape, and how often.
    views: Vec<([u32; 2], u32)>,
    /// Of an earlier frame: all of this one's are known only when it ends.
    before: Vec<([u32; 2], u32)>,
    /// Width, height and samples of what is no depth of this screen.
    skipped: Vec<[u32; 3]>,
}

/// The click in a depth texture, whose corner `size` is the view.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spot {
    pub size: [u32; 2],
    pub texel: [u32; 2],
}

impl Click {
    /// None outside the screen: it may be smaller than when it was clicked.
    pub fn new(size: [u32; 2], pixel: [u32; 2]) -> Option<Self> {
        (pixel[0] < size[0] && pixel[1] < size[1]).then(|| Self { size, pixel, ..Self::default() })
    }

    /// `POINTS` pixels at most.
    pub fn asking(mut self, points: Vec<[u32; 2]>) -> Self {
        self.points = points;
        self.points.truncate(POINTS);
        self
    }

    pub fn after(self, last: Self) -> Self {
        Self { before: if last.views.is_empty() { last.before } else { last.views }, ..self }
    }

    /// The game set a viewport.
    pub fn view(&mut self, corner: [f32; 2], size: [f32; 2]) {
        let view = Some(size.map(|side| side as u32)).filter(|&view| corner == [0.; 2] && self.alike(view));
        self.drew(|pass| pass.view = view);
    }

    /// The game set what it draws to, with depth or without. The viewport stays as it was.
    pub fn pass(&mut self, deep: bool) {
        self.drew(|pass| pass.deep = deep);
    }

    fn drew(&mut self, change: impl FnOnce(&mut Pass)) {
        let ticket = PHASE.load(Relaxed);
        let mut pass = PASS.get();
        if pass.ticket != ticket {
            pass = Pass { ticket, ..Pass::UNKNOWN };
        }
        change(&mut pass);
        PASS.set(pass);
        let (Some(view), times) = (pass.view, u32::from(pass.deep)) else { return };
        match self.views.iter_mut().find(|(known, _)| *known == view) {
            Some((_, known)) => *known += times,
            None => self.views.push((view, times)),
        }
    }

    /// With an upscaler the scene is smaller than the screen, down to a third.
    fn alike(&self, size: [u32; 2]) -> bool {
        let shape = |[width, height]: [u32; 2]| width as f32 / height as f32;
        (shape(size) / shape(self.size) - 1.).abs() < 0.02 && size[0] * 4 >= self.size[0]
    }

    /// In a texture of the screen's shape, or in one that a view of that shape fills to one side: Unreal has one texture for cameras of
    /// several sizes. With dynamic resolution the view is smaller: then the frame draws with depth to it far more than to all of it.
    fn lies(&self, texture: [u32; 2], views: &[([u32; 2], u32)]) -> Option<Spot> {
        let fits = |(view, _): &([u32; 2], u32)| view[0] <= texture[0] && view[1] <= texture[1];
        let fills = |(view, _): &([u32; 2], u32)| (0..2).any(|i| view[i] * 100 >= texture[i] * 98);
        let those = |full| views.iter().copied().filter(move |view| fits(view) && fills(view) == full);
        let (whole, times) = those(true).max_by_key(|&(view, times)| (times > 0, view)).or(self.alike(texture).then_some((texture, 0)))?;
        let most = those(false).max_by_key(|&(view, times)| (times, view));
        let size = most.filter(|(_, more)| *more > 4 * (times + 1)).map_or(whole, |(view, _)| view);
        Some(Spot { size, texel: self.texel(self.pixel, size) })
    }

    /// The one under the pixel's centre, in a view of `size`.
    fn texel(&self, pixel: [u32; 2], size: [u32; 2]) -> [u32; 2] {
        [0, 1].map(|i| ((u64::from(pixel[i]) * 2 + 1) * u64::from(size[i]) / (u64::from(self.size[i]) * 2)) as u32)
    }

    /// Of its points, in the view of `spot`.
    pub fn texels(&self, spot: Spot) -> impl Iterator<Item = [u32; 2]> {
        self.points.iter().map(move |&pixel| from_fn(|i| self.texel(pixel, spot.size)[i].min(spot.size[i].saturating_sub(1))))
    }

    /// For all we know so far.
    pub fn spot(&mut self, texture: [u32; 2], samples: u32) -> Option<Spot> {
        let spot = self.lies(texture, if self.before.is_empty() { &self.views } else { &self.before });
        if spot.is_none() {
            self.skip(texture, samples);
        }
        spot
    }

    /// When the frame has ended. With another than before the next frame has to give the depth.
    pub fn settled(&self, texture: [u32; 2]) -> Option<Spot> {
        self.lies(texture, if self.views.is_empty() { &self.before } else { &self.views })
    }

    pub fn skip(&mut self, [width, height]: [u32; 2], samples: u32) {
        let one = [width, height, samples];
        if self.skipped.len() < 8 && !self.skipped.contains(&one) {
            self.skipped.push(one);
        }
    }

    pub fn changed(&self, Spot { size: [width, height], .. }: Spot) -> String {
        format!("the view changed to {width}x{height}")
    }

    pub fn why(&self) -> String {
        let [width, height] = self.size;
        let skipped: Vec<String> = self.skipped.iter().map(|[width, height, samples]| format!("{width}x{height}x{samples}")).collect();
        format!("no depth of a {width}x{height} screen, seen: {}", skipped.join(" "))
    }
}

/// Of the barriers of one call those that are `done`, each the first for its texture: that one tells the state it is in before the call.
/// A game may give hundreds at once.
pub fn firsts<I: Iterator + Clone, K: PartialEq>(
    all: I,
    done: impl Fn(&I::Item) -> bool,
    texture: impl Fn(&I::Item) -> K,
) -> impl Iterator<Item = I::Item> {
    let known = all.clone();
    let first = move |at, one: &I::Item| known.clone().take(at).all(|other| texture(&other) != texture(one));
    all.enumerate().filter(move |(at, one)| done(one) && first(*at, one)).map(|(_, one)| one)
}
