//! Optional timings from one serialized renderer to one benchmark host.

use std::sync::atomic::{
    AtomicI64, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

const CAPACITY: u32 = 512;
const NS: u64 = (1 << 47) - 1;

#[repr(C)]
pub struct Timings {
    phase: AtomicU32,
    read: AtomicU32,
    written: AtomicU32,
    lost: AtomicU32,
    times: [Entry; CAPACITY as usize],
}

#[repr(C)]
struct Entry {
    bits: AtomicU64,
    at: AtomicI64,
    surface: AtomicU32,
    layout: AtomicU32,
    revision: AtomicU64,
}

/// Unique within one host session. A zero revision means no shared UI ticket.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Publication {
    pub surface: u32,
    pub revision: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Sample {
    pub phase: u8,
    pub api: u8,
    pub drawn: bool,
    pub ns: u64,
    pub ui: Publication,
    /// Layout revision used for this UI draw. Zero also describes the default placement.
    pub layout: u32,
    /// QPC at the end of our work in this Present, drawn or not. Not scanout.
    pub at: i64,
}

impl Timings {
    /// Zero disables recording. Tag at entry, not after a slow draw straddling a phase change.
    pub fn select(&self, phase: u8) {
        self.phase.store(phase.into(), Release);
    }

    pub fn phase(&self) -> u8 {
        self.phase.load(Acquire) as u8
    }

    pub fn record(&self, sample: Sample) {
        let written = self.written.load(Relaxed);
        if written.wrapping_sub(self.read.load(Acquire)) >= CAPACITY {
            self.lost.fetch_add(1, Relaxed);
            return;
        }
        let bits = (sample.phase as u64) << 56 | (sample.api as u64) << 48 | (sample.drawn as u64) << 47 | sample.ns.min(NS);
        let entry = &self.times[(written % CAPACITY) as usize];
        entry.bits.store(bits, Relaxed);
        entry.at.store(sample.at, Relaxed);
        entry.surface.store(sample.ui.surface, Relaxed);
        entry.layout.store(sample.layout, Relaxed);
        entry.revision.store(sample.ui.revision, Relaxed);
        self.written.store(written.wrapping_add(1), Release);
    }

    pub fn drain(&self) -> impl Iterator<Item = Sample> {
        std::iter::from_fn(|| self.pop()).take(CAPACITY as usize)
    }

    pub fn pop(&self) -> Option<Sample> {
        let read = self.read.load(Relaxed);
        if read == self.written.load(Acquire) {
            return None;
        }
        let entry = &self.times[(read % CAPACITY) as usize];
        let bits = entry.bits.load(Relaxed);
        let sample = Sample {
            phase: (bits >> 56) as u8,
            api: (bits >> 48) as u8,
            drawn: bits & (1 << 47) != 0,
            ns: bits & NS,
            at: entry.at.load(Relaxed),
            layout: entry.layout.load(Relaxed),
            ui: Publication { surface: entry.surface.load(Relaxed), revision: entry.revision.load(Relaxed) },
        };
        self.read.store(read.wrapping_add(1), Release);
        Some(sample)
    }

    pub fn lost(&self) -> u32 {
        self.lost.load(Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_trace_drops_samples_not_frames_and_wraps() {
        // SAFETY: the mapped layout contains only atomics.
        let times: Timings = unsafe { std::mem::zeroed() };
        assert_eq!(times.phase(), 0);
        times.read.store(u32::MAX - 9, Relaxed);
        times.written.store(u32::MAX - 9, Relaxed);
        let sample = |n: u32| Sample {
            phase: 5,
            api: 3,
            drawn: n.is_multiple_of(2),
            layout: n * 2,
            ns: n as u64 * 1_000_000_000,
            ui: Publication { surface: n, revision: u64::from(n) << 33 },
            at: i64::from(n) * 100,
        };
        for n in 0..=CAPACITY {
            times.record(sample(n));
        }
        assert_eq!(times.lost(), 1);
        for n in 0..CAPACITY {
            assert_eq!(times.pop(), Some(sample(n)));
        }
        assert_eq!(times.pop(), None);
    }
}
