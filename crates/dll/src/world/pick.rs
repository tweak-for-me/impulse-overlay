//! One click: the depth and the camera of one frame. The GPU gives the depth a few frames later.

use std::{
    sync::atomic::Ordering::Relaxed,
    time::{Duration, Instant},
};

use camera::Depth;
use protocol::{Block, Pick, Request};

use super::World;
use crate::draw::{
    Frame, Renderer, Source, Target,
    depth::{Click, Sample, Watched},
};

/// For a frame with depth. A generated one has none, and may come without the Present we saw begin it.
const LIMIT: Duration = Duration::from_secs(1);

#[derive(PartialEq)]
struct View {
    source: Source,
    size: [u32; 2],
    generation: u64,
    matrix: u64,
    flip: bool,
}

pub(super) struct Picking {
    request: Request,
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
    pub fn pick(&mut self, block: &Block, request: Request, frame: &Frame, target: &Target, renderer: &mut Renderer) -> Option<Pick> {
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
        let mut now = match old.filter(|old| old.request == request) {
            Some(old) if current && old.view == view && self.copy.lag == 0 => old,
            Some(_) => return Some(Pick::Changed),
            None if !current => return None,
            None if self.copy.matrix == 0 || self.copy.lag != 0 => return Some(Pick::NoCamera),
            None => Picking { request, view, since: Instant::now(), step: Step::Waiting },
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
                Ok(Some(Sample { value, uv: [x, y] })) => {
                    return Some(surface(&projection, [x, if upside_down { 1. - y } else { y }], value));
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
        let [x, mut y] = request.pixel();
        if upside_down {
            y = size[1].saturating_sub(y + 1);
        }
        let Some(click) = Click::new(size, [x, y]) else { return Some(Pick::Changed) };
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
