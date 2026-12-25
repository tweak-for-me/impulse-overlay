//! Grid of UI regions through the DLL, including layout-only changes and full texture updates.

mod engine;
mod grid;

use std::{collections::BTreeMap, thread::sleep, time::Duration};

use overlay_host::{Host, Publication, Rect, Sample};
use windows::Win32::Foundation::HWND;

use super::{Running, connect};
use crate::{
    Result, built,
    game::Kind,
    measure::{distribution, frequency, now, ns},
};
use engine::Engine;
use grid::SIZE;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Work {
    Empty,
    Static,
    Move,
    Paint,
}

struct Bench {
    host: Host,
    window: HWND,
    kind: Kind,
    engine: Engine,
    hz: u64,
    duration: Duration,
}

pub fn run(kind: Kind, duration: Option<Duration>) -> Result<()> {
    let seconds = duration.map_or(0, |d| d.as_secs());
    if duration.is_some() && !(1..=30).contains(&seconds) {
        return Err("regions: use check or 1 to 30 seconds per phase".into());
    }
    let workloads = [Work::Static, Work::Move, Work::Paint];
    let phases = 1 + grid::COUNTS.len() * workloads.len();
    let lifetime = 60 + phases as u64 * seconds;
    let game = Running(built::game()?.args([kind.name(), &lifetime.to_string(), "fixed"]).spawn()?);
    let pid = game.0.id();
    let (mut host, window) = connect(kind, pid)?;
    grid::check(&mut host, window)?;
    println!("{} {}: UI regions pixel checks passed", kind.name(), host.transport());
    let Some(duration) = duration else { return Ok(()) };
    let mut bench = Bench { host, window, kind, engine: Engine::new(pid)?, hz: frequency()?, duration };
    println!(
        "tiles work   calls skips    FPS  3D us/frame   DLL us: mean p50 p95 p99 max; changes seen/busy; first us: mean p50 p95 p99 max"
    );
    bench.capture(0, Work::Empty)?;
    for count in grid::COUNTS {
        for work in workloads {
            bench.capture(count, work)?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct Stats {
    attempts: Vec<u64>,
    skips: usize,
    pending: BTreeMap<(u32, Publication), i64>,
    busy: usize,
    first: Vec<u64>,
}

impl Stats {
    fn observe(&mut self, sample: Sample, hz: u64, end: Option<i64>) -> Result<()> {
        self.attempts.push(sample.ns);
        if !sample.drawn {
            self.skips += 1;
        } else if sample.ui.revision == 0 || sample.at == 0 {
            return Err("missing UI draw timestamp".into());
        } else if end.is_none_or(|end| sample.at < end)
            && let Some(start) = self.pending.remove(&(sample.layout, sample.ui))
        {
            self.first.push(ns((sample.at - start).try_into()?, hz));
        }
        Ok(())
    }

    fn report(self, count: usize, work: Work, seconds: f64, ticks: u64) -> Result<()> {
        let calls = self.attempts.len();
        if calls < 100 || (self.skips == calls) != (work == Work::Empty) || ticks == 0 {
            return Err(format!(
                "{count} {work:?}: {calls} attempts, {} skipped, {ticks} 3D ticks; check counters or extend duration",
                self.skips
            )
            .into());
        }
        let rate = calls as f64 / seconds;
        let gpu = ticks as f64 / 10. / calls as f64;
        let mut line = format!("{count:4} {work:6?} {calls:5} {:5} {rate:7.2} {gpu:9.2}  {}", self.skips, distribution(self.attempts));
        if matches!(work, Work::Move | Work::Paint) {
            if self.first.is_empty() {
                return Err("no change reached a draw".into());
            }
            let seen = self.first.len();
            let writes = seen + self.pending.len();
            line.push_str(&format!(" {seen}/{writes} busy {} {}", self.busy, distribution(self.first)));
        }
        println!("{line}");
        Ok(())
    }
}

impl Bench {
    fn capture(&mut self, count: usize, work: Work) -> Result<()> {
        let host = &mut self.host;
        let generation = host.generation();
        let layouts = [false, true].map(|moved| grid::layout(count, moved));
        let images = [false, true].map(grid::pixels);
        let mut layout = host.regions(SIZE, &layouts[0])?;
        if work == Work::Paint && !host.update(SIZE, Some(Rect::full(SIZE)), &images[0])? {
            return Err("busy before paint warmup".into());
        }
        grid::verify(self.window, count, false, false)?;
        let initial = host.publication();
        sleep(Duration::from_millis(250));
        let mut stats = Stats::default();
        let mut alternate = false;
        let mut next = 0;
        let before = now()?;
        let gpu = self.engine.ticks()?;
        let start = now()?;
        let deadline = start + (self.duration.as_secs() * self.hz) as i64;
        host.timings().select(1);
        let start_skew = now()? - before;
        let mut end = None;
        let mut span = 0;
        loop {
            let at = now()?;
            if at >= deadline && end.is_none() {
                host.timings().select(2);
                end = Some(at);
                span = self.engine.ticks()?.checked_sub(gpu).ok_or("3D counter reset")?;
                let end_skew = now()? - at;
                if start_skew + end_skew > (deadline - start) / 100 {
                    return Err("GPU counter boundaries exceeded 1% of the timed phase".into());
                }
            }
            if at > deadline + self.hz as i64 * 2 {
                return Err("region timing drain timeout".into());
            }
            let mut done = false;
            for sample in host.timings().drain() {
                if sample.api != self.kind.api() as u8 {
                    return Err("wrong UI renderer".into());
                }
                if sample.phase == 1 {
                    stats.observe(sample, self.hz, end)?;
                } else if sample.phase == 2 && end.is_some() {
                    done = true;
                }
            }
            if done {
                break;
            }
            let tick = (at - start) as u64 * 60 / self.hz;
            if end.is_none() && tick >= next && matches!(work, Work::Move | Work::Paint) {
                next = tick + 1;
                let begin = now()?;
                if work == Work::Move {
                    layout = host.regions(SIZE, &layouts[usize::from(!alternate)])?;
                } else if !host.update(SIZE, Some(Rect::full(SIZE)), &images[usize::from(!alternate)])? {
                    stats.busy += 1;
                    continue;
                }
                alternate = !alternate;
                stats.pending.insert((layout, host.publication()), begin);
            }
            sleep(Duration::from_millis(1));
        }
        host.timings().select(0);
        for _ in host.timings().drain() {}
        if host.generation() != generation || host.timings().lost() != 0 || host.publication().surface != initial.surface {
            return Err("renderer or surface changed, or samples lost".into());
        }
        if work != Work::Paint && host.publication() != initial {
            return Err("layout change published pixels".into());
        }
        grid::verify(self.window, count, work == Work::Move && alternate, work == Work::Paint && alternate)?;
        stats.report(count, work, (end.ok_or("no stop")? - start) as f64 / self.hz as f64, span)?;
        if work == Work::Paint && alternate && !host.update(SIZE, Some(Rect::full(SIZE)), &images[0])? {
            return Err("busy restoring the atlas".into());
        }
        Ok(())
    }
}
