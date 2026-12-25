//! What the renderer in the game says about each of its frames.

use demo::{
    Result,
    measure::{distribution, ns},
};
use overlay_host::{Api, Publication, Sample};

#[derive(Default)]
pub struct Stats {
    last: Option<i64>,
    intervals: Vec<u64>,
    costs: Vec<u64>,
    /// From a repaint's start to the first frame of the game with it.
    delays: Vec<u64>,
    drawn: usize,
    pub published: usize,
    pub busy: usize,
    api: Option<u8>,
    mixed: bool,
}

impl Stats {
    pub fn add(&mut self, sample: &Sample, hz: u64) {
        self.mixed |= *self.api.get_or_insert(sample.api) != sample.api;
        self.costs.push(sample.ns);
        self.drawn += usize::from(sample.drawn);
        if let Some(last) = self.last.replace(sample.at) {
            self.intervals.push(ns((sample.at - last).max(0) as u64, hz));
        }
    }

    /// `awaited`: repaints in their order, with when each began. One the game never drew goes with the next.
    pub fn arrived(&mut self, sample: &Sample, awaited: &mut Vec<(Publication, i64)>, hz: u64) {
        let shown = awaited.iter().position(|(ui, _)| sample.drawn && *ui == sample.ui);
        if let Some((_, began)) = shown.and_then(|at| awaited.drain(..=at).next_back()) {
            self.delays.push(ns((sample.at - began).max(0) as u64, hz));
        }
    }

    /// Another block of the same kind. The gap between the two is no frame.
    pub fn merge(&mut self, block: Self) {
        self.mixed |= block.mixed || matches!((self.api, block.api), (Some(ours), Some(other)) if ours != other);
        self.api = self.api.or(block.api);
        self.intervals.extend(block.intervals);
        self.costs.extend(block.costs);
        self.delays.extend(block.delays);
        self.drawn += block.drawn;
        self.published += block.published;
        self.busy += block.busy;
    }

    /// Frame times so far, in nanoseconds.
    pub fn intervals(&self) -> &[u64] {
        &self.intervals
    }

    /// Of a frame, in microseconds.
    pub fn mean(&self) -> f64 {
        self.intervals.iter().sum::<u64>() as f64 / self.intervals.len().max(1) as f64 / 1000.
    }

    /// Frames a second and our mean cost in microseconds since frame `from`.
    pub fn figures(&self, from: usize) -> (f32, f32) {
        let mean = |times: &[u64]| times.iter().sum::<u64>() as f32 / times.len().max(1) as f32;
        let frame = mean(&self.intervals[from..]);
        (if frame > 0. { 1e9 / frame } else { 0. }, mean(&self.costs[from..]) / 1000.)
    }

    /// `draws`: the overlay had something to show.
    pub fn report(self, name: &str, draws: bool) -> Result<Api> {
        let api = self.api.and_then(|api| Api::from_id(api.into())).filter(|_| !self.mixed && !self.intervals.is_empty());
        let api = api.ok_or_else(|| format!("{name}: {} frames, one API: {}", self.costs.len(), !self.mixed))?;
        let (fps, _) = self.figures(0);
        let Self { drawn, published, busy, .. } = self;
        if draws != (drawn > 0) {
            return Err(format!("{name}: {drawn} frames drawn").into());
        }
        println!("{name:6} {fps:7.1} fps, {api:?}, drawn {drawn} of {}, published {published}, busy {busy}", self.costs.len());
        println!("  frame {}", distribution(self.intervals));
        println!("  ours  {}", distribution(self.costs));
        let repaints = self.delays.len();
        if repaints > 0 {
            println!("  delay {}, of {repaints} repaints", distribution(self.delays));
        }
        Ok(api)
    }
}

/// The mean of the differences and its standard error.
pub fn paired(differences: &[f64]) -> (f64, f64) {
    let n = differences.len() as f64;
    let mean = differences.iter().sum::<f64>() / n;
    let spread = differences.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / (n - 1.);
    (mean, (spread / n).sqrt())
}

#[test]
fn a_steady_cost_shows_through_a_drifting_scene() {
    assert_eq!(paired(&[15., 15., 15.]), (15., 0.));
    let (mean, error) = paired(&[10., 20., 30.]);
    assert!((mean - 20.).abs() < 1e-9 && (error - 100f64.sqrt() / 3f64.sqrt()).abs() < 1e-9);
}

#[test]
fn a_frame_lasts_from_one_stamp_to_the_next() {
    let mut stats = Stats::default();
    let sample = |at, drawn| Sample { at, drawn, api: Api::D3D11 as u8, ns: 3000, ..Default::default() };
    assert_eq!(stats.figures(0), (0., 0.));
    for (at, drawn) in [(1000, false), (6000, true), (11000, true), (21000, true)] {
        stats.add(&sample(at, drawn), 1_000_000);
    }
    assert_eq!(stats.intervals(), [5_000_000, 5_000_000, 10_000_000]);
    assert_eq!((stats.figures(0), stats.figures(2)), ((150., 3.), (100., 3.)));
    assert_eq!(stats.drawn, 3);
    let mut other = Stats::default();
    other.add(&Sample { api: Api::Vulkan as u8, ..sample(90000, true) }, 1_000_000);
    stats.merge(other);
    assert_eq!(stats.intervals().len(), 3);
    assert!(stats.report("mixed", true).is_err());
}

#[test]
fn a_repaint_arrives_with_the_first_frame_that_shows_it() {
    let ui = |revision| Publication { surface: 1, revision };
    let frame = |at, revision, drawn| Sample { at, ui: ui(revision), drawn, ..Default::default() };
    let mut awaited = vec![(ui(1), 0), (ui(2), 1000), (ui(3), 2000)];
    let mut stats = Stats::default();
    for sample in [frame(500, 0, true), frame(1500, 2, false), frame(2500, 2, true), frame(3500, 2, true), frame(4500, 3, true)] {
        stats.arrived(&sample, &mut awaited, 1_000_000);
    }
    assert_eq!(stats.delays, [1_500_000, 2_500_000]);
    assert!(awaited.is_empty());
}
