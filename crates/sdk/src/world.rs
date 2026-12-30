//! The game's own world, by the camera found in its memory: marks on points of it and the point under a pixel.

mod hunt;

use std::{
    io, mem,
    sync::Arc,
    thread::{self, Scope, ScopedJoinHandle, sleep},
    time::{Duration, Instant},
};

use camera::{Clip, length, upward};
use overlay_scan::{Memory, Path};
use types::{Shape, Sprite, Stand};

use crate::{Event, Pixels, desk::Desk};
pub use hunt::Start;
use hunt::{Hunt, Play};

/// For the first frame of the game.
const LOOK_EVERY: Duration = Duration::from_millis(100);
const WATCH_EVERY: Duration = Duration::from_millis(50);
/// The game may move its camera and leave the old one as it was.
const ASK_EVERY: Duration = Duration::from_secs(1);
/// A resize or a loading screen takes the camera away for less.
const LOST_AFTER: Duration = Duration::from_secs(2);
const TRIES: usize = 6;
/// Times in a row.
const SURE: usize = 10;
/// Until the DLL reads the camera no more: its copies would look live to a search.
const LET_GO: Duration = Duration::from_millis(100);

/// The part `sprite` of the atlas, its anchor on a point of the world.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mark {
    pub at: [f32; 3],
    pub sprite: Sprite,
    /// It fades, as `World::dim` says, when what stands before it is nearer by more than this, in the game's units. 0: it never does, as wherever `pick` finds
    /// no point. Those of one place that do fade together, by that place and the middle of the first one's sprite.
    pub slack: f32,
    pub stand: Stand,
}

/// A ring over a pixel of the game's frame that lies on what is there: on the ground, up a wall. None in the sky.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aim {
    pub at: [u32; 2],
    /// Parts of the atlas. The ring is of its dots, those of the edge below those of the line.
    pub edge: Sprite,
    pub line: Sprite,
    pub middle: Sprite,
    pub distance: Option<Distance>,
    /// Farther from the camera than this, in the game's units, nothing is shown, as in the sky.
    pub reach: f32,
}

/// How far the place under an aim is, right of its ring.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Distance {
    /// Where its plate starts and ends.
    pub ends: [Sprite; 2],
    /// From 0.
    pub digits: [Sprite; 10],
    /// From where in the game's world, and what a unit along each of its axes counts: 0 for the one that is up tells it along the ground.
    pub from: [f32; 3],
    pub scale: [f32; 3],
}

/// How the search for the game's camera goes.
#[derive(Clone, Debug, PartialEq)]
pub enum Sight {
    /// The camera is the one that turns, and play alone did not tell it: someone has to look around for a few seconds.
    Turn,
    Found,
    /// The ways to it. Kept and given to the next `Overlay::world`, they find it at once and without a turn.
    Paths(Vec<Path>),
    /// Looked for again.
    Lost,
    /// Given up after a minute of play, but for the known ways. A new world with `Start::Now` searches again.
    Unfound,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    Point([f32; 3]),
    /// Nothing is drawn there.
    Sky,
    /// Not in this frame, and why: ask again.
    Missed(String),
    /// Never, this way or with the graphics API of this game.
    Unsupported,
}

/// What the game's camera shows now.
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub at: [f32; 3],
    /// Where it looks, a unit long.
    pub forward: [f32; 3],
    /// The screen's right, a unit long.
    pub right: [f32; 3],
    /// How far its near plane is: a few hundredths where the world is in metres, ten or so where it is in centimetres.
    pub near: f32,
    /// Which of the three axes goes up in the world.
    pub up: usize,
    clip: Clip,
    flip: bool,
    size: (u32, u32),
}

impl View {
    pub(crate) fn by(memory: &Memory, Lens { matrix, flip, up }: Lens, size: (u32, u32)) -> Option<Self> {
        let camera = memory.camera(matrix, shape(size))?;
        let (at, near) = (camera.at?, camera.near()?);
        Some(Self { at, forward: camera.forward, right: camera.right(), near, up, clip: camera.clip, flip, size })
    }

    /// Of the game's frame, in its pixels, outside of it too. `None`: behind the camera.
    pub fn pixel(&self, point: [f32; 3]) -> Option<[f32; 2]> {
        let [x, y] = self.clip.screen(point, self.flip)?;
        Some([x * self.size.0 as f32, y * self.size.1 as f32])
    }

    /// How many pixels of the frame a unit takes, one deep.
    pub fn focal(&self) -> f32 {
        length(self.clip.axes()[0]) * self.size.0 as f32 / 2.
    }

    /// Where the middle is of a body that stands there, and its head. `None`: behind the camera.
    pub fn body(&self, point: [f32; 3], shape: &Shape) -> Option<[[f32; 3]; 2]> {
        let tall = self.clip.high(point)?;
        Some([shape.middle(point, self.up, tall), shape.head(point, self.up, tall)])
    }
}

/// The search and the marks last as long as this and its overlay.
#[must_use = "dropped, it takes its marks along"]
pub struct World(Arc<Eye>);

/// What looks for the camera and follows it, on a thread of its own.
struct Eye {
    pid: u32,
    start: Start,
    desk: Arc<Desk>,
    memory: Arc<Memory>,
    id: u32,
}

/// The camera chosen, one for `World::view` and for the marks.
#[derive(Clone, Copy, PartialEq)]
pub struct Lens {
    pub matrix: usize,
    /// The matrix's y grows down the screen.
    pub flip: bool,
    pub up: usize,
}

impl World {
    pub(crate) fn open(pid: u32, desk: Arc<Desk>, known: Vec<Path>, start: Start) -> io::Result<Self> {
        let memory = Arc::new(Memory::of(pid).map_err(|error| io::Error::other(error.to_string()))?);
        let eye = Arc::new(Eye { pid, start, id: desk.enter(), desk, memory });
        eye.desk.scene(eye.id, |scene| scene.memory = Some(eye.memory.clone()));
        let world = Self(eye.clone());
        thread::Builder::new().name("overlay-world".into()).spawn(move || eye.follow(known))?;
        Ok(world)
    }

    /// The picture its marks are cut from. A part that a mark shows has to stay as it is: put new ones beside it.
    ///
    /// # Panics
    /// Without four bytes for each pixel.
    pub fn atlas(&self, size: (u32, u32), bgra: Vec<u8>) {
        assert_eq!(bgra.len(), size.0 as usize * size.1 as usize * 4, "the bytes of {size:?} pixels");
        self.0.desk.scene(self.0.id, |scene| scene.atlas = Some(Arc::new(Pixels { size, bgra, damage: None })));
    }

    /// Instead of those before, 1024 at most.
    pub fn marks(&self, marks: impl Into<Arc<[Mark]>>) {
        self.stand(marks, Shape::default());
    }

    /// The same, with what stands at those with a body, drawn by the shader of `Dll::shader` below all the sprites. Only where
    /// `draws_bodies`.
    pub fn stand(&self, marks: impl Into<Arc<[Mark]>>, shape: Shape) {
        let marks = marks.into();
        self.0.desk.scene(self.0.id, |scene| (scene.marks, scene.shape) = (marks, shape));
    }

    /// How much of the marks that fade shows behind what stands before them, to 1; at first nothing.
    pub fn dim(&self, share: f32) {
        self.0.desk.scene(self.0.id, |scene| scene.dim = share);
    }

    /// Whether this way, the shader and the graphics API of the game can show a body. Each `Event::Frame` may change it.
    pub fn draws_bodies(&self) -> bool {
        self.0.desk.draws_bodies()
    }

    /// Asks for the point under a pixel of the game's frame: `Event::Picked` answers, unless another question comes before.
    pub fn pick(&self, at: [u32; 2]) {
        self.0.desk.pick(self.0.id, at);
    }

    /// Shows where a mark would go, until `None`. Only where `pick` finds a point.
    pub fn aim(&self, aim: Option<Aim>) {
        self.0.desk.scene(self.0.id, |scene| scene.aim = aim);
    }

    /// Read on this thread, in about a microsecond. `None` while the camera is looked for.
    pub fn view(&self) -> Option<View> {
        let (lens, size) = self.0.desk.lens(self.0.id)?;
        View::by(&self.0.memory, lens, size)
    }

    /// The size of the game's frame, once there is one.
    pub fn frame(&self) -> Option<(u32, u32)> {
        self.0.desk.frame(self.0.id).flatten()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.0.desk.leave(self.0.id);
    }
}

fn shape((width, height): (u32, u32)) -> f32 {
    width as f32 / height as f32
}

impl Eye {
    fn tell(&self, sight: Sight) {
        self.desk.tell(self.id, Event::Sight(sight));
    }

    fn choose(&self, lens: Option<Lens>) {
        self.desk.scene(self.id, |scene| scene.lens = lens);
    }

    /// Of the game's frame, once there is one. `None`: the world has ended.
    fn aspect(&self) -> Option<f32> {
        loop {
            match self.desk.frame(self.id)? {
                Some(size) => return Some(shape(size)),
                None => sleep(LOOK_EVERY),
            }
        }
    }

    fn find(&self, known: &[Path]) -> Option<Vec<usize>> {
        let (mut hunt, mut last) = (Hunt::new(self.start), Instant::now());
        let ready = || {
            let (ready, sight) = hunt.next(mem::replace(&mut last, Instant::now()).elapsed(), Play::of(self.pid));
            sight.into_iter().for_each(|sight| self.tell(sight));
            ready
        };
        self.memory.find_camera(known, || self.aspect(), ready)
    }

    /// Until the world or its overlay ends.
    fn follow(&self, mut known: Vec<Path>) {
        while let Some(places) = self.find(&known) {
            let matrix = places[0];
            self.tell(Sight::Found);
            thread::scope(|scope| {
                let along = self.aspect().and_then(|aspect| self.memory.camera_along(&known, aspect));
                let new = !along.is_some_and(|at| places.contains(&at));
                self.watch(matrix, &mut known, new.then(|| self.learn(scope, &places)));
                // What learns may be in a read of the whole memory yet.
                self.choose(None);
                self.tell(Sight::Lost);
            });
            sleep(LET_GO);
        }
    }

    /// Seconds long, so apart from what follows the camera. A search misses the pointers that the game writes anew within each frame, so
    /// it goes on until the paths lead there every time, or the camera is lost.
    fn learn<'a>(&'a self, scope: &'a Scope<'a, '_>, places: &'a [usize]) -> ScopedJoinHandle<'a, Vec<Path>> {
        scope.spawn(move || {
            let mut paths = Vec::new();
            for _ in 0..TRIES {
                let more = self.memory.paths_to(places).unwrap_or_default();
                paths.extend(more.into_iter().filter(|path| !paths.contains(path)).collect::<Vec<_>>());
                let Some((_, size)) = self.desk.lens(self.id) else { break };
                let leads = |_| self.memory.camera_along(&paths, shape(size)).is_some_and(|at| places.contains(&at));
                if (0..SURE).all(leads) {
                    break;
                }
            }
            paths
        })
    }

    /// Until the camera is gone.
    fn watch(&self, mut matrix: usize, known: &mut Vec<Path>, mut learning: Option<ScopedJoinHandle<Vec<Path>>>) {
        let (mut chosen, mut up, mut seen, mut asked) = (None, [0.; 3], Instant::now(), Instant::now());
        while let Some(aspect) = self.aspect() {
            if let Some(learned) = learning.take_if(|learning| learning.is_finished()).and_then(|learned| learned.join().ok())
                && !learned.is_empty()
            {
                known.clone_from(&learned);
                self.tell(Sight::Paths(learned));
            }
            if asked.elapsed() > ASK_EVERY {
                (asked, matrix) = (Instant::now(), self.memory.camera_along(known, aspect).unwrap_or(matrix));
            }
            if let Some(camera) = self.memory.camera(matrix, aspect) {
                seen = Instant::now();
                let tall = length(camera.up);
                up = [0, 1, 2].map(|i| up[i] + camera.up[i] / tall);
                let (up, flip) = upward(up);
                let lens = Some(Lens { matrix, flip, up });
                if mem::replace(&mut chosen, lens) != lens {
                    self.choose(lens);
                }
            } else if seen.elapsed() > LOST_AFTER {
                return;
            }
            sleep(WATCH_EVERY);
        }
    }
}
