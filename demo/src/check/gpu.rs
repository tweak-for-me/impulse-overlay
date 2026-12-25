//! The same capture clock for an external UI and a plain D3D11 producer.

use std::{
    io::Write,
    process::Stdio,
    thread::sleep,
    time::{Duration, Instant},
};

use overlay_host::{Publication, Sample};
use windows::{Win32::Graphics::Direct3D11::*, core::Interface};

use super::{Running, connect, find, until};
use crate::{
    Result, built,
    game::{self, Kind, load::composition},
    host::Host,
    measure::{distribution, frequency, now, ns},
    shot::Shot,
};

pub(super) fn load(kind: Kind, panel: bool) -> Result<Running> {
    configured(kind, panel, game::load::Config::parse(kind, &["56"])?)
}

pub(super) fn configured(kind: Kind, panel: bool, config: game::load::Config) -> Result<Running> {
    let mode = if panel { "panel" } else { "producer" };
    Ok(Running(built::game()?.args([kind.name(), "90", mode]).args(config.args()).stdin(Stdio::piped()).spawn()?))
}

fn interval(game: &mut Running, start: i64, end: i64) -> Result<()> {
    writeln!(game.0.stdin.as_mut().ok_or("not under load")?, "producer {start} {end}")?;
    game.finish_load()
}

struct Submitted {
    requested: Option<i64>,
    start: i64,
}

struct Commit {
    publication: Publication,
    submitted: Submitted,
    at: i64,
}

#[derive(Default)]
pub(super) struct Capture {
    start: i64,
    end: i64,
    generation: u64,
    surface: u32,
    sync: bool,
    pending: std::collections::VecDeque<Submitted>,
    asked: Option<i64>,
    submits: Vec<u64>,
    polls: Vec<u64>,
    commits: Vec<Commit>,
    busy: usize,
    samples: Vec<Sample>,
}

impl Capture {
    pub(super) fn replacing(&self) -> Result<()> {
        if self.start != 0 {
            return Err("source changed during capture".into());
        }
        Ok(())
    }

    pub(super) fn begin(&mut self, host: &Host, sync: bool, duration: Duration) -> Result<()> {
        let surface = host.publication().surface;
        if host.pending() || surface == 0 {
            return Err("unfinished warmup".into());
        }
        // A blocking final callback must not extend the measurement window.
        let ticks = duration.as_nanos() * frequency()? as u128 / 1_000_000_000;
        let start = now()?;
        *self = Self { start, end: start + ticks as i64, generation: host.generation(), surface, sync, ..Self::default() };
        host.timings().select(1);
        Ok(())
    }

    pub(super) fn request(&mut self) -> Result<()> {
        self.asked = Some(now()?);
        Ok(())
    }

    pub(super) fn submit(&mut self, host: &mut Host, submit: impl FnOnce(&mut Host) -> Result<bool>) -> Result<bool> {
        if self.start == 0 {
            return submit(host);
        }
        let before = host.publication();
        let start = now()?;
        if start >= self.end {
            return Ok(false);
        }
        let asked = self.asked.take();
        if !submit(host)? {
            self.busy += 1;
            return Ok(false);
        }
        self.pending.push_back(Submitted { start, requested: asked });
        if self.sync {
            let published = host.publication();
            self.commit(if published != before { published } else { host.wait()?.ok_or("missing publication")? })?;
        }
        self.submits.push((now()? - start) as u64);
        Ok(true)
    }

    fn commit(&mut self, publication: Publication) -> Result<()> {
        if publication.surface != self.surface {
            return Err("surface changed during capture".into());
        }
        let submitted = self.pending.pop_front().ok_or("no submission")?;
        self.commits.push(Commit { publication, submitted, at: now()? });
        Ok(())
    }

    pub(super) fn poll(&mut self, host: &mut Host) -> Result<bool> {
        if self.start == 0 {
            host.poll()?;
            return Ok(!host.pending());
        }
        if self.generation != host.generation() {
            return Err("renderer changed during capture".into());
        }
        self.samples.extend(host.timings().drain());
        if host.pending() {
            let start = now()?;
            if let Some(publication) = host.poll()? {
                self.commit(publication)?;
            }
            self.polls.push((now()? - start) as u64);
        }
        Ok(!host.pending())
    }

    pub(super) fn attempts(&self) -> usize {
        self.submits.len() + self.busy
    }

    pub(super) fn finish(mut self, host: &Host, kind: Kind, game: &mut Running) -> Result<()> {
        let end = self.end;
        host.timings().select(0);
        // A draw stamped before the cutoff may still be writing its timing record.
        interval(game, self.start, end)?;
        self.samples.extend(host.timings().drain());
        // Completions after the cutoff only drain the queue; they are not timed publications.
        let timed = self.commits.partition_point(|c| c.at <= end);
        let drained = self.commits.len() - timed;
        if !self.pending.is_empty() || host.timings().lost() != 0 || timed < 20 || self.submits.len() != self.commits.len() {
            return Err("incomplete producer capture".into());
        }
        self.commits.truncate(timed);
        let hz = frequency()?;
        let mut ages = Vec::new();
        let mut first_draws = Vec::new();
        let mut seen = vec![false; self.commits.len()];
        let mut cpu = Vec::new();
        for sample in self.samples {
            if sample.api != kind.api() as u8 {
                return Err("renderer changed during capture".into());
            }
            if sample.at > end || !sample.drawn {
                continue;
            }
            cpu.push(sample.ns);
            if let Ok(index) = self.commits.binary_search_by_key(&sample.ui, |c| c.publication) {
                let submitted = &self.commits[index].submitted;
                let age = sample.at - submitted.start;
                if age < 0 {
                    return Err("draw before submission".into());
                }
                if !seen[index]
                    && let Some(asked) = submitted.requested
                {
                    first_draws.push((sample.at - asked) as u64);
                }
                seen[index] = true;
                ages.push(ns(age as u64, hz));
            }
        }
        if ages.len() < 100 {
            return Err(format!("only {} draws of measured updates", ages.len()).into());
        }
        let stats = |ticks: Vec<u64>| distribution(ticks.into_iter().map(|t| ns(t, hz)).collect());
        let latency = self.commits.iter().map(|c| (c.at - c.submitted.start) as u64).collect();
        let requests: Vec<u64> = self.commits.iter().filter_map(|c| c.submitted.requested.map(|asked| (c.at - asked) as u64)).collect();
        println!(
            "{} pubs {}, drained {drained}, busy {}, seen {}, draws {}. us: mean p50 p95 p99 max",
            if self.sync { "sync" } else { "async" },
            self.commits.len(),
            self.busy,
            seen.iter().filter(|&&v| v).count(),
            cpu.len()
        );
        println!("  submit {}", stats(self.submits));
        if !self.polls.is_empty() {
            let calls = self.polls.len();
            println!("  poll   {} ({calls} calls)", stats(self.polls));
        }
        println!("  commit {}", stats(latency));
        if !requests.is_empty() {
            if requests.len() != timed || first_draws.is_empty() {
                return Err("incomplete paint timing".into());
            }
            println!("  request {}\n  first   {}", stats(requests), stats(first_draws));
        }
        println!("  age    {}\n  draw   {}", distribution(ages), distribution(cpu));
        Ok(())
    }
}

pub fn run(kind: Kind, mode: &str, duration: Duration) -> Result<()> {
    if !matches!(kind, Kind::D3D11 | Kind::D3D12 | Kind::Vulkan)
        || !(2..=60).contains(&duration.as_secs())
        || !matches!(mode, "bare" | "dcomp" | "direct" | "sync" | "hybrid")
    {
        return Err("gpu <d3d11|d3d12|vulkan> <bare|dcomp|direct|sync|hybrid> [2-60 seconds]".into());
    }
    println!("{} {mode}, {} s", kind.name(), duration.as_secs());
    let mut game = load(kind, matches!(mode, "dcomp" | "hybrid"))?;
    if matches!(mode, "dcomp" | "hybrid") {
        let window = until(Duration::from_secs(5), "panel window", || find(&game::title(game.0.id())))?;
        let mut seen = [false; 2];
        let verified = until(Duration::from_secs(2), "animated panel", || {
            let shot = Shot::take(window).ok()?;
            if shot.width <= 72 || shot.height <= 72 {
                return None;
            }
            let pixel = shot.at(72, 72);
            seen[0] |= pixel == [255, 0, 255];
            seen[1] |= pixel == [255, 255, 0];
            (seen == [true, true]).then_some(())
        });
        println!("panel in PrintWindow: {} (not physical scanout)", if verified.is_ok() { "both colours" } else { "unverified" });
    }
    if matches!(mode, "bare" | "dcomp") {
        until(Duration::from_secs(5), "load window", || super::clear(find(&game::title(game.0.id()))?))?;
        sleep(Duration::from_secs(1));
        let start = now()?;
        sleep(duration);
        return interval(&mut game, start, now()?);
    }
    let (mut host, window) = connect(kind, game.0.id())?;
    let (w, h) = host.size();
    let (x, y) = if mode == "hybrid" { ((w - composition::SIZE.0) / 2, (h - composition::SIZE.1) / 2) } else { (64, 64) };
    host.place(x as i32, y as i32);
    let mut views = Vec::new();
    let mut draw = |ctx: &ID3D11DeviceContext, texture: &ID3D11Texture2D, frame| -> Result<()> {
        let key = texture.as_raw();
        let view = match views.iter().find(|(t, _)| *t == key) {
            Some((_, view)) => view,
            None => {
                let mut view = None;
                // SAFETY: the callback's texture belongs to the producer device.
                unsafe { ctx.GetDevice()?.CreateRenderTargetView(texture, None, Some(&mut view))? };
                views.push((key, view.ok_or("no view")?));
                &views.last().ok_or("missing view")?.1
            }
        };
        let clear: ID3D11DeviceContext1 = ctx.cast()?;
        if let Some(frame) = frame {
            composition::draw(&clear, view, frame);
        } else {
            // SAFETY: this is an idle slot owned by the callback.
            unsafe { clear.ClearView(view, &[1., 0., 1., 1.], None) };
        }
        Ok(())
    };
    host.render(composition::SIZE, |ctx, target| draw(ctx, target, None))?;
    host.wait()?.ok_or("missing warmup frame")?;
    until(Duration::from_secs(4), "direct GPU pixels", || {
        let shot = Shot::take(window).ok()?;
        let (x, y) = (x as i32 + 100, y as i32 + 50);
        (x < shot.width && y < shot.height && shot.at(x, y) == [255, 0, 255]).then_some(())
    })?;
    let capture = paced(&mut host, duration, mode == "sync", |capture, host, tick| {
        capture.submit(host, |host| host.render(composition::SIZE, |ctx, target| draw(ctx, target, Some(tick))))?;
        Ok(())
    })?;
    capture.finish(&host, kind, &mut game)
}

pub(super) fn paced(
    host: &mut Host,
    duration: Duration,
    sync: bool,
    mut attempt: impl FnMut(&mut Capture, &mut Host, u64) -> Result<()>,
) -> Result<Capture> {
    let mut capture = Capture::default();
    sleep(Duration::from_millis(500));
    capture.begin(host, sync, duration)?;
    let started = Instant::now();
    let mut frame = 0;
    while started.elapsed() < duration {
        capture.poll(host)?;
        let elapsed = started.elapsed();
        if elapsed >= duration {
            break;
        }
        let tick = (elapsed.as_nanos() * 60 / 1_000_000_000) as u64;
        if tick >= frame {
            attempt(&mut capture, host, tick)?;
            frame = tick + 1;
        }
        sleep(Duration::from_millis(1));
    }
    while !capture.poll(host)? {
        sleep(Duration::from_millis(1));
    }
    Ok(capture)
}
