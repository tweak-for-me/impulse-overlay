//! One rendering thread answers the latest request from one host thread.

use std::sync::atomic::{
    AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

/// The answer to a single depth request. A miss never affects ordinary drawing.
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    Point([f32; 3]),
    NoCamera,
    /// Incompatible bindings or a sample that cannot be projected back into the world.
    NoDepth(String),
    /// The sampled depth is 0 or 1.
    Clear,
    Changed,
    Failed,
}

#[repr(C)]
pub struct Picks {
    request: AtomicU64,
    answered: AtomicU32,
    status: AtomicU32,
    point: [AtomicU32; 3],
    miss: crate::Note,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request(u64);

impl Request {
    fn id(self) -> u32 {
        (self.0 >> 32) as u32
    }

    pub fn pixel(self) -> [u32; 2] {
        [(self.0 >> 16) as u16 as u32, self.0 as u16 as u32]
    }
}

impl Picks {
    /// Host only. Never reuse an id while the renderer may know it.
    pub fn ask(&self, [x, y]: [u16; 2]) -> Option<()> {
        let next = Request(self.request.load(Relaxed)).id().checked_add(1)?;
        self.request.store((u64::from(next) << 32) | (u64::from(x) << 16) | u64::from(y), Release);
        Some(())
    }

    /// Renderer only. Newer requests supersede any work in flight.
    pub fn pending(&self) -> Option<Request> {
        let request = Request(self.request.load(Acquire));
        (request.id() != self.answered.load(Relaxed)).then_some(request)
    }

    pub fn answer(&self, request: Request, pick: Pick) {
        if self.pending() != Some(request) {
            return;
        }
        let status = match pick {
            Pick::Point(at) => {
                self.point.iter().zip(at).for_each(|(cell, value)| cell.store(value.to_bits(), Relaxed));
                1
            }
            Pick::NoCamera => 2,
            Pick::NoDepth(why) => {
                self.miss.write(&why);
                3
            }
            Pick::Clear => 4,
            Pick::Changed => 5,
            Pick::Failed => 6,
        };
        self.status.store(status, Relaxed);
        self.answered.store(request.id(), Release);
    }

    /// Host only. Once answered the payload is immutable until this thread asks again.
    pub fn result(&self) -> Option<Pick> {
        let request = self.request.load(Acquire);
        if request == 0 || self.answered.load(Acquire) != Request(request).id() {
            return None;
        }
        let pick = match self.status.load(Relaxed) {
            1 => Pick::Point(self.point.each_ref().map(|v| f32::from_bits(v.load(Relaxed)))),
            2 => Pick::NoCamera,
            3 => Pick::NoDepth(self.miss.read()),
            4 => Pick::Clear,
            5 => Pick::Changed,
            _ => Pick::Failed,
        };
        Some(pick)
    }
}

#[cfg(test)]
#[test]
fn an_old_readback_cannot_answer_a_new_click() {
    // SAFETY: the wire contains only atomics.
    let picks: Picks = unsafe { std::mem::zeroed() };
    assert_eq!(picks.pending(), None);
    assert_eq!(picks.result(), None);
    assert_eq!(picks.ask([65535, 129]), Some(()));
    let Some(first) = picks.pending() else { panic!("first") };
    assert_eq!(first.pixel(), [65535, 129]);
    picks.ask([0, 0]);
    let Some(second) = picks.pending() else { panic!("second") };
    picks.answer(first, Pick::Clear);
    assert_eq!(picks.result(), None);
    let here = [3., -4., 1024.];
    picks.answer(second, Pick::Point(here));
    picks.answer(first, Pick::Failed);
    assert_eq!(picks.result(), Some(Pick::Point(here)));
    assert_eq!(picks.pending(), None);
    picks.ask([0, 0]);
    assert_eq!(picks.result(), None);
    let Some(third) = picks.pending() else { panic!("third") };
    picks.answer(third, Pick::NoDepth("unbound".into()));
    assert_eq!(picks.result(), Some(Pick::NoDepth("unbound".into())));
    picks.ask([1, 1]);
    let Some(fourth) = picks.pending() else { panic!("fourth") };
    picks.answer(fourth, Pick::NoDepth("MSAA".into()));
    picks.answer(third, Pick::NoDepth("stale".into()));
    assert_eq!(picks.result(), Some(Pick::NoDepth("MSAA".into())));
    picks.ask([2, 1]);
    let Some(last) = picks.pending() else { panic!("last") };
    picks.answer(last, Pick::Point(here));
    assert_eq!(picks.result(), Some(Pick::Point(here)));
    picks.request.store(u64::MAX, Relaxed);
    assert_eq!(picks.ask([1, 1]), None);
}
