//! CPU time in accepted overlay presents, not GPU time or the game's Present.

use std::{
    io::Write,
    process::Stdio,
    thread::sleep,
    time::{Duration, Instant},
};

pub mod over;
mod probes;
pub mod transfer;
mod uploads;

use overlay_host::{Rect, Sample};
use uploads::Uploads;

use super::{Running, clear, find, until};
use crate::{
    Result, built,
    game::{self, Kind},
    host::Host,
    measure::{Workload, Workload::*, distribution, frequency, now},
    picture,
};

const TICK: Duration = Duration::from_millis(16);
const LIMIT: Duration = Duration::from_secs(5);
const WARMUP: Duration = Duration::from_millis(500);
const READY: u8 = 253;
const FIRST: u8 = 254;
const END: u8 = 255;

struct Capture {
    deadline: Instant,
    start: i64,
    transport: &'static str,
}

fn switch(host: &Host, phase: u8, hz: u64) -> Result<i64> {
    let before = now()?;
    host.timings().select(phase);
    let after = now()?;
    if after - before > hz as i64 / 1000 {
        return Err("phase switch took over 1 ms".into());
    }
    Ok(before + (after - before) / 2)
}

#[derive(Default)]
struct Stats {
    times: Vec<u64>,
    drawn: usize,
}

impl Stats {
    fn add(&mut self, sample: Sample, kind: Kind) -> Result<()> {
        if sample.api != kind.api() as u8 {
            return Err(format!("wrong renderer: API {}", sample.api).into());
        }
        self.drawn += usize::from(sample.drawn);
        self.times.push(sample.ns);
        Ok(())
    }

    fn report(self, work: Workload, transport: &str, uploads: &Uploads) -> Result<()> {
        let name = work.name();
        let count = self.times.len();
        if count < 100 {
            return Err(format!("{name}: only {count} attempts for p99. Check the display or increase seconds per phase").into());
        }
        if (work == Empty) != (self.drawn == 0) {
            return Err(format!("{name}: {} draws in {count} attempts", self.drawn).into());
        }
        let (published, replaced) = uploads.counts();
        if matches!(work, Sparse | Full | Replace) != (published > 0) || (work == Replace) != (replaced > 0) {
            return Err(format!("{name}: {published} updates, {replaced} replacements").into());
        }
        let skipped = if work == Empty { 0 } else { count - self.drawn };
        let times = distribution(self.times);
        println!("{name:8} {transport:7} {count:5} {:5} {skipped:5} {published:5} {replaced:3} {times}", self.drawn);
        uploads.report(transport == "shared", self.drawn)
    }
}

pub fn run(kind: Kind, duration: Duration, load: Option<game::load::Config>) -> Result<()> {
    if !(1..=60).contains(&duration.as_secs()) {
        return Err("use 1 to 60 seconds per phase".into());
    }
    let mut command = built::game()?;
    let lifetime = duration.as_secs() * (Workload::CONNECTED.len() as u64 + u64::from(load.is_some())) + 40;
    command.args([kind.name(), &lifetime.to_string()]);
    if let Some(config) = load {
        command.arg("load").args(config.args()).stdin(Stdio::piped());
    } else {
        command.arg("fixed");
    }
    let mut game = Running(command.spawn()?);
    let pid = game.0.id();
    let window = until(LIMIT, "the stand-in", || find(&game::title(pid)))?;
    let ready = || match load {
        Some(config) => probes::ready(window, config),
        None => clear(window),
    };
    until(LIMIT, "the first game frame", ready)?;
    if let Some(pipe) = game.0.stdin.as_mut() {
        sleep(Duration::from_secs(1));
        let start = now()?;
        sleep(duration);
        writeln!(pipe, "{} {start} {}", Bare.name(), now()?)?;
        until(LIMIT, "the bare frame", ready)?;
    }
    let mut host = crate::host::attach(pid)?;
    host.wait_until_ready(LIMIT)?;
    // API discovery can precede asynchronous pipeline creation.
    host.timings().select(READY);
    until(LIMIT, kind.name(), || host.timings().drain().find(|sample| sample.api == kind.api() as u8))?;
    host.timings().select(0);
    let size @ (width, height) = load.map_or(picture::SIZE, |config| config.ui());
    let (across, down) = host.size();
    if load.is_some_and(|config| config.target() != (across, down)) {
        return Err(format!("unexpected render target: {across}x{down}").into());
    }
    host.place((across as i32 - width as i32) / 2, (down as i32 - height as i32) / 2);
    println!("{} {across}x{down} card {width}x{height}, {} s/phase, CPU us per attempt", kind.name(), duration.as_secs());
    println!("workload path    calls drawn  skip  pubs new     mean      p50      p95      p99       max");
    let generation = host.generation();
    let mut content = picture::Card::new(size);
    let mut copy_queue = None;
    let mut frame = 0;
    let hz = frequency()?;
    let mut uploads = Uploads::default();
    for work in Workload::CONNECTED {
        let phase = work as u8;
        let mut stats = Stats::default();
        let started = Instant::now();
        let mut first = false;
        let writing = work != Empty;
        if work == Static {
            host.timings().select(FIRST);
        }
        let mut capture: Option<Capture> = None;
        let stop = loop {
            let tick = Instant::now();
            if let Some(capture) = &capture {
                if tick >= capture.deadline {
                    let end = switch(&host, END, hz)?;
                    let elapsed = Duration::from_secs_f64((end - capture.start) as f64 / hz as f64);
                    if elapsed.abs_diff(duration) > TICK * 2 {
                        return Err("host missed the capture deadline".into());
                    }
                    if let Some(pipe) = game.0.stdin.as_mut() {
                        writeln!(pipe, "{} {} {end}", work.name(), capture.start)?;
                    }
                    break end;
                }
            } else if started.elapsed() >= WARMUP && (work != Static || first) {
                uploads.begin();
                let transport = host.transport();
                let start = switch(&host, phase, hz)?;
                capture = Some(Capture { start, deadline: Instant::now() + duration, transport });
            }
            if writing {
                if work != Static {
                    frame += 1;
                }
                let (damage, pixels) = content.paint(frame);
                uploads.timed(&mut host, work != Static, |host| {
                    if work == Replace && frame % 20 == 0 {
                        host.replace(size, pixels)
                    } else {
                        let damage = if work == Full { Some(Rect::full(size)) } else { damage };
                        host.update(size, damage, pixels)?;
                        Ok(())
                    }
                })?;
                let queue = host.copy_queue();
                match copy_queue {
                    None => {
                        copy_queue = Some(queue);
                        if !kind.api().supports_pixels() {
                            println!("host upload: {}", if queue { "D3D12 copy" } else { "D3D11" });
                        }
                    }
                    Some(known) if known != queue => return Err("host uploader changed during benchmark".into()),
                    Some(_) => {}
                }
            }
            if capture.as_ref().is_some_and(|c| c.transport != host.transport()) {
                return Err("transport changed during capture".into());
            }
            for sample in host.timings().drain() {
                if sample.phase == phase {
                    uploads.observe(&sample, true)?;
                    stats.add(sample, kind)?;
                } else if sample.phase == FIRST && sample.drawn && !first {
                    uploads.observe(&sample, false)?;
                    println!("first visible draw: {:.2} us", sample.ns as f64 / 1000.);
                    uploads.report(host.transport() == "shared", 0)?;
                    first = true;
                }
            }
            if capture.is_none() && started.elapsed() > LIMIT {
                return Err(format!("no first draw: {}", host.note()).into());
            }
            let wake = capture.as_ref().map_or(tick + TICK, |c| (tick + TICK).min(c.deadline));
            sleep(wake.saturating_duration_since(Instant::now()));
        };
        // A different tag acknowledges the last measured call, even if it took longer than the host tick.
        let end = Instant::now();
        let cutoff = stop + hz as i64 / 10;
        let mut acknowledged = false;
        loop {
            if end.elapsed() > LIMIT {
                return Err("renderer stopped during capture".into());
            }
            if let Some(sample) = host.timings().pop() {
                if sample.phase == phase {
                    uploads.observe(&sample, true)?;
                    stats.add(sample, kind)?;
                } else if sample.phase == END {
                    acknowledged = true;
                    if sample.at > cutoff {
                        break;
                    }
                    uploads.observe(&sample, false)?;
                    if kind.api().supports_pixels() || uploads.last_seen() {
                        break;
                    }
                }
            } else if acknowledged && now()? >= cutoff {
                break;
            } else {
                sleep(Duration::from_millis(1));
            }
        }
        host.timings().select(0);
        if host.generation() != generation {
            return Err("renderer changed during benchmark".into());
        }
        if host.timings().lost() != 0 {
            return Err("timing samples lost".into());
        }
        stats.report(work, host.transport(), &uploads)?;
        if writing {
            if host.size() != (across, down) {
                return Err("render target resized during capture".into());
            }
            until(LIMIT, "card pixels", || probes::visible(window, size))?;
            if load.is_some() && work == Sparse {
                let far = if size == picture::SIZE { 100 } else { (width - 100) / 3 };
                for probe in [20, far] {
                    let expected = content.square(probe);
                    until(LIMIT, "moving square under load", || {
                        let (damage, pixels) = content.paint(probe);
                        let update = uploads.timed(&mut host, true, |host| {
                            host.update(size, damage, pixels)?;
                            Ok(())
                        });
                        if let Err(error) = update {
                            return Some(Err(error));
                        }
                        probes::square(window, size, expected).then_some(Ok(()))
                    })??;
                }
            }
        }
        if let Some(status) = game.0.try_wait()? {
            return Err(format!("stand-in exited: {status}").into());
        }
    }
    if load.is_some() {
        game.finish_load()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_picture_cannot_pass_as_animation() {
        let mut stats = Stats::default();
        let sample = || Sample { phase: 3, api: Kind::D3D12.api() as u8, drawn: true, ns: 100, ..Default::default() };
        assert!(stats.add(sample(), Kind::Vulkan).is_err());
        for _ in 0..100 {
            assert!(stats.add(sample(), Kind::D3D12).is_ok());
        }
        assert_eq!(stats.drawn, 100);
        assert!(stats.report(Sparse, "shared", &uploads::published(false)).is_err());
        stats = Stats { drawn: 100, times: vec![100; 100] };
        assert!(stats.report(Sparse, "shared", &uploads::published(true)).is_ok());
    }
}
