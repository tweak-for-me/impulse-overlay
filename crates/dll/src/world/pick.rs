//! The app's clicks, those of an aim one after another, and between them what the marks stand behind: the depth and the camera of one
//! frame. The GPU gives the depth a few frames later.

use std::{
    collections::BTreeMap,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use camera::Depth;
use protocol::{Block, Pick, Request};

use super::{
    World,
    asked::MOST,
    relief::Relief,
    ring::Ring,
    walls::{Key, Walls},
};
use crate::draw::{
    Frame, Renderer, Source, Target,
    depth::{Click, Watched},
};

/// For a frame with depth. A generated one has none, and may come without the Present we saw begin it.
const LIMIT: Duration = Duration::from_secs(1);

/// Direct3D under Wine is shown in Vulkan by one `World`, while another looks at the depth in the game's own Present, as on Windows.
/// Whether that other one looks.
static APART: AtomicBool = AtomicBool::new(false);
/// Whether there is no other. Neither looks until it is known: seen from Vulkan a Direct3D frame begins and ends anywhere.
static ALONE: AtomicBool = AtomicBool::new(false);
/// Whether the other would have looked by now.
static HEARS: AtomicBool = AtomicBool::new(false);
/// For the one that shows.
static FOUND: Mutex<Found> = Mutex::new(Found { relief: None, covered: BTreeMap::new() });

struct Found {
    /// Under the aim.
    relief: Option<Option<Relief>>,
    covered: BTreeMap<Key, bool>,
}

/// None: not known yet.
pub fn apart(looks: Option<bool>) {
    APART.store(looks == Some(true), Relaxed);
    ALONE.store(looks == Some(false), Relaxed);
}

/// The hooks for its Present are in, or cannot be.
pub fn hears() {
    HEARS.store(true, Relaxed);
}

/// Before the other shows them.
pub(super) fn found(ring: &mut Ring, walls: &mut Walls) {
    if APART.load(Relaxed) {
        let mut found = FOUND.lock().unwrap_or_else(PoisonError::into_inner);
        found.relief.take().into_iter().for_each(|relief| ring.lies(relief));
        walls.stand(std::mem::take(&mut found.covered));
    }
}

#[derive(PartialEq)]
struct View {
    source: Source,
    size: [u32; 2],
    generation: u64,
    matrix: u64,
    flip: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Host(Request),
    Aim([u32; 2]),
    Walls,
}

impl Ask {
    fn pixel(self, size: [u32; 2]) -> [u32; 2] {
        match self {
            Self::Host(request) => request.pixel(),
            Self::Aim(pixel) => pixel,
            Self::Walls => size.map(|side| side / 2),
        }
    }
}

pub(super) struct Picking {
    ask: Ask,
    view: View,
    since: Instant,
    step: Step,
}

enum Step {
    /// The renderer is not ready.
    Waiting,
    Watching(Watched),
    /// The frame has ended, with the camera of its Present.
    Reading(Watched, Depth),
}

fn surface(projection: &Depth, uv: [f32; 2], value: f32) -> Pick {
    match projection.pick(uv, value) {
        Some(at) => Pick::Point(at),
        None if value == 0. || value == 1. => Pick::Clear,
        None => Pick::NoDepth(format!("cannot unproject sample={value:?}")),
    }
}

impl World {
    /// The one that looks alone.
    pub fn looking() -> Self {
        let mut world = Self::default();
        world.eye.asks = true;
        world
    }

    /// For the one that looks alone, once per frame. Whether someone waits for it.
    pub fn awaited(&mut self, block: &Block, size: [u32; 2]) -> bool {
        self.aim(&block.aiming, size);
        self.read(block);
        self.places.see(&self.copy);
        let awaited = block.picks.pending().is_some() || self.ring.aimed().is_some() || self.picking.is_some() || self.walls.due();
        self.eye.see(&self.copy, size[0] as f32 / size[1] as f32, awaited);
        awaited
    }

    /// Whether to keep the renderer until the next look.
    pub fn looks_soon(&self) -> bool {
        self.walls.soon()
    }

    /// Once per frame, after `show`. Whether the host has its answer.
    pub fn look(&mut self, block: &Block, frame: &Frame, target: &Target, renderer: &mut Renderer) -> bool {
        let looks = self.looks();
        let ask = block.picks.pending().map(Ask::Host).or(self.ring.aimed().map(Ask::Aim)).or(self.walls.due().then_some(Ask::Walls));
        let Some(ask) = ask.filter(|_| looks) else {
            // An aim taken away: the renderer holds textures of the game.
            if let Some(Picking { step: Step::Watching(_), .. }) = self.picking.take() {
                let _ = renderer.close_depth(target);
            }
            return false;
        };
        let Some(answer) = self.pick(block, ask, frame, target, renderer) else { return false };
        let seen = matches!(answer, Pick::Point(_) | Pick::Clear | Pick::Changed);
        if !seen {
            self.stand(self.walls.none());
        }
        match ask {
            Ask::Host(request) => {
                block.picks.answer(request, answer);
                true
            }
            Ask::Aim(_) => {
                // Another frame will tell.
                if !matches!(answer, Pick::Point(_) | Pick::Changed) {
                    self.lies(None);
                }
                // At once the next: the relief is three frames old at best.
                self.pick(block, ask, frame, target, renderer);
                false
            }
            Ask::Walls => {
                self.walls.rest(seen || answer == Pick::NoCamera);
                false
            }
        }
    }

    fn looks(&mut self) -> bool {
        let apart = APART.load(Relaxed);
        if self.eye.asks || apart {
            return self.eye.asks == apart;
        }
        if !ALONE.load(Relaxed) && HEARS.load(Relaxed) {
            self.unheard += 1;
            ALONE.store(self.unheard > MOST, Relaxed);
        }
        // Without a camera nobody has to look.
        ALONE.load(Relaxed) || self.copy.matrix == 0
    }

    fn lies(&mut self, relief: Option<Relief>) {
        if self.eye.asks {
            FOUND.lock().unwrap_or_else(PoisonError::into_inner).relief = Some(relief);
        } else {
            self.ring.lies(relief);
        }
    }

    fn stand(&mut self, covered: Vec<(Key, bool)>) {
        if self.eye.asks {
            FOUND.lock().unwrap_or_else(PoisonError::into_inner).covered.extend(covered);
        } else {
            self.walls.stand(covered);
        }
    }

    /// For `Ask::Walls` a depth of any kind is `Pick::Clear`.
    fn pick(&mut self, block: &Block, ask: Ask, frame: &Frame, target: &Target, renderer: &mut Renderer) -> Option<Pick> {
        let (Source::Dxgi(chain) | Source::Vulkan(chain) | Source::OpenGl(chain) | Source::D3D9(chain)) = frame.source;
        let size = [frame.width, frame.height];
        let view =
            View { source: frame.source, size, generation: block.generation.load(Relaxed), matrix: self.copy.matrix, flip: self.copy.flip };
        let current = block.world.same_camera(&self.copy);
        // Direct3D puts the top of the matrix at the top of the texture. Unity's camera has its top down there, and only the last pass turns it.
        let upside_down = self.copy.flip && matches!(frame.source, Source::Dxgi(_));
        let old = self.picking.take();
        // First of all: until then the renderer holds textures of the game.
        let closed = matches!(old, Some(Picking { step: Step::Watching(_), .. })).then(|| renderer.close_depth(target));
        let mut now = match old.filter(|old| old.ask == ask) {
            Some(old) if current && old.view == view && self.copy.lag == 0 => old,
            Some(_) => return Some(Pick::Changed),
            None if !current => return None,
            None if self.copy.matrix == 0 || self.copy.lag != 0 => return Some(Pick::NoCamera),
            None => Picking { ask, view, since: Instant::now(), step: Step::Waiting },
        };
        let miss = match (now.step, closed) {
            (Step::Watching(frame), Some(closed)) if frame.over() => match closed {
                Ok(None) => match self.eye.depth(&self.copy, size[0] as f32 / size[1] as f32) {
                    Some(projection) => {
                        self.picking = Some(Picking { step: Step::Reading(frame, projection), ..now });
                        return None;
                    }
                    None => return Some(Pick::NoCamera),
                },
                Ok(Some(why)) => Some(Pick::NoDepth(why)),
                Err(_) => Some(Pick::Failed),
            },
            (Step::Reading(frame, projection), _) if frame.shown() => match renderer.read_depth() {
                Ok(None) if now.since.elapsed() < 2 * LIMIT => {
                    self.picking = Some(Picking { step: Step::Reading(frame, projection), ..now });
                    return None;
                }
                Ok(Some(sample)) => {
                    let sample = if upside_down { sample.turned() } else { sample };
                    let projection = self.eye.drew(projection, &sample);
                    let covered = self.walls.tell(&projection, &sample);
                    self.stand(covered);
                    if ask == Ask::Walls {
                        return Some(Pick::Clear);
                    }
                    let answer = surface(&projection, sample.at, sample.depth);
                    if matches!((ask, &answer), (Ask::Aim(_), Pick::Point(_))) {
                        self.lies(Some(Relief::new(projection, sample)));
                    }
                    return Some(answer);
                }
                _ => return Some(Pick::Failed),
            },
            (Step::Waiting, _) => None,
            // A Present of the game's failed, or was not ours to see.
            _ => Some(Pick::Changed),
        };
        if miss.is_some() && now.since.elapsed() > LIMIT {
            return miss;
        }
        let depth = self.eye.depth(&self.copy, size[0] as f32 / size[1] as f32);
        if ask == Ask::Walls && depth.is_none() {
            return Some(Pick::NoCamera);
        }
        let (points, off) = depth.map(|depth| self.walls.ask(&depth, &self.places, &self.copy, size)).unwrap_or_default();
        self.stand(off);
        if ask == Ask::Walls && points.is_empty() {
            return Some(Pick::Changed);
        }
        let turned = |[x, y]: [u32; 2]| [x, if upside_down { size[1].saturating_sub(y + 1) } else { y }];
        let Some(click) = Click::new(size, turned(ask.pixel(size))) else { return Some(Pick::Changed) };
        let click = click.asking(points.into_iter().map(turned).collect());
        now.step = match renderer.open_depth(click) {
            Ok(true) => Step::Watching(Watched::next(chain)),
            // The hooks are on their way.
            Ok(false) => Step::Waiting,
            Err(error) => return Some(Pick::NoDepth(error.to_string())),
        };
        self.picking = Some(now);
        None
    }
}

#[test]
fn a_rejected_sample_is_not_a_clear() {
    let matrix = camera::Pose { at: [1., 0., 0.], turn: [0.; 3], fov: 90. }.matrix(1.);
    let Some(depth) = Depth::of(&matrix, 1., false) else { panic!("projection") };
    let pick = |value| surface(&depth, [0.5; 2], value);
    assert_eq!(pick(0.), Pick::Clear);
    assert_eq!(pick(1.), Pick::Clear);
    assert_eq!(pick(f32::NAN), Pick::NoDepth("cannot unproject sample=NaN".into()));
    assert!(matches!(pick(f32::from_bits(1)), Pick::NoDepth(_)));
    assert!(matches!(pick(0.5), Pick::Point(_)));
}

#[test]
fn nobody_looks_until_it_is_known_who_can() {
    let mut worlds = [World::default(), World::looking()];
    let looks = |worlds: &mut [World; 2], known| {
        apart(known);
        worlds.each_mut().map(World::looks)
    };
    assert_eq!(looks(&mut worlds, None), [true, false], "only to tell that there is no camera");
    worlds[0].copy.matrix = 1;
    assert_eq!([None, Some(true), Some(false)].map(|known| looks(&mut worlds, known)), [[false; 2], [false, true], [true, false]]);
    hears();
    assert_eq!((0..=MOST).position(|_| looks(&mut worlds, None)[0]), Some(MOST), "as many were asked for before");
}
