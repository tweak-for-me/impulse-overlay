//! A publication can survive a phase change. A slot alone would name another picture every three updates.

use overlay_host::{Publication, Sample};
use windows::Win32::System::{Threading::GetCurrentThread, WindowsProgramming::QueryThreadCycleTime};

use crate::{
    Result,
    host::Host,
    measure::{self, distribution, now},
};

#[derive(Default)]
pub(super) struct Uploads {
    commits: Vec<Commit>,
    first: usize,
    ages: Vec<i64>,
    missed: usize,
}

struct Commit {
    ui: Publication,
    start: i64,
    wall: i64,
    cycles: u64,
    replacement: bool,
    age: Option<i64>,
}

struct Start {
    ui: Publication,
    at: i64,
    cycles: u64,
}

impl Start {
    fn new(ui: Publication) -> Result<Self> {
        Ok(Self { ui, cycles: cycles()?, at: now()? })
    }
}

impl Uploads {
    pub fn begin(&mut self) {
        self.first = self.commits.len();
        self.ages.clear();
        self.missed = 0;
    }

    /// Brackets `write` with the clock. The first publication is always measured, later ones only when `repeats`.
    pub fn timed(&mut self, host: &mut Host, repeats: bool, write: impl FnOnce(&mut Host) -> Result<()>) -> Result<()> {
        let before = host.publication();
        let measurement = (before.revision == 0 || repeats).then(|| Start::new(before)).transpose()?;
        write(host)?;
        if let Some(start) = measurement {
            self.finish(start, host.publication())?;
        }
        Ok(())
    }

    fn finish(&mut self, start: Start, ui: Publication) -> Result<()> {
        let wall = now()? - start.at;
        let cycles = cycles()? - start.cycles;
        if ui == start.ui {
            self.missed += 1;
        } else {
            let replacement = start.ui.revision != 0 && ui.surface != start.ui.surface;
            self.commits.push(Commit { ui, start: start.at, wall, cycles, replacement, age: None });
        }
        Ok(())
    }

    pub fn counts(&self) -> (usize, usize) {
        let current = &self.commits[self.first..];
        (current.len(), current.iter().filter(|c| c.replacement).count())
    }

    pub fn observe(&mut self, sample: &Sample, timed: bool) -> Result<()> {
        if !sample.drawn || sample.ui.revision == 0 {
            return Ok(());
        }
        let index = self.commits.binary_search_by_key(&sample.ui, |c| c.ui).map_err(|_| "draw of unknown publication")?;
        let commit = &mut self.commits[index];
        if sample.at < commit.start {
            return Err("draw precedes the host update".into());
        }
        let age = sample.at - commit.start;
        commit.age.get_or_insert(age);
        if timed {
            self.ages.push(age);
        }
        Ok(())
    }

    pub fn last_seen(&self) -> bool {
        self.commits[self.first..].last().is_none_or(|c| c.age.is_some())
    }

    pub fn report(&self, shared: bool, draws: usize) -> Result<()> {
        let current = &self.commits[self.first..];
        let hz = measure::frequency()?;
        let ns = |ticks: i64| measure::ns(ticks as u64, hz);
        if !current.is_empty() {
            let wall = current.iter().map(|c| ns(c.wall)).collect();
            let cycles = current.iter().map(|c| c.cycles).sum::<u64>() as f64 / current.len() as f64;
            println!("  host {} missed {}, mean {:.1} kcycles, us {}", current.len(), self.missed, cycles / 1000., distribution(wall));
            if shared {
                let age: Vec<_> = current.iter().filter_map(|c| c.age.map(ns)).collect();
                if age.is_empty() {
                    return Err("no measured publication reached a draw".into());
                }
                println!("  first draw {} unseen {}, us {}", age.len(), current.len() - age.len(), distribution(age));
                let (_, replaced) = self.counts();
                if replaced > 0 {
                    let seen = current.iter().filter(|c| c.replacement && c.age.is_some()).count();
                    println!("  replacement first revisions seen {seen}/{replaced}");
                    if seen == 0 {
                        return Err("no initial replacement revision reached a draw".into());
                    }
                }
            }
        }
        if shared && draws != self.ages.len() {
            return Err("missing UI ages".into());
        }
        if !self.ages.is_empty() {
            let all = self.ages.iter().copied().map(ns).collect();
            println!("  UI age {} draws incl. repeats, us {}", self.ages.len(), distribution(all));
        }
        Ok(())
    }
}

fn cycles() -> Result<u64> {
    let mut value = 0;
    // SAFETY: the current thread is live.
    unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut value)? };
    Ok(value)
}

/// A repaint since the phase began, and 100 draws of it or of the one before.
#[cfg(test)]
pub(super) fn published(seen: bool) -> Uploads {
    let commit =
        |revision| Commit { ui: Publication { surface: 1, revision }, start: 200, wall: 50, cycles: 100, replacement: false, age: None };
    let mut uploads = Uploads { commits: vec![commit(1)], ..Default::default() };
    uploads.begin();
    uploads.commits.push(commit(2));
    for at in 300..400 {
        let ui = Publication { surface: 1, revision: 1 + u64::from(seen) };
        assert!(uploads.observe(&Sample { ui, at, drawn: true, ..Default::default() }, true).is_ok());
    }
    uploads
}

#[test]
fn warmup_and_repeat_draws_count_toward_age_but_not_first_use() -> Result<()> {
    let mut uploads = Uploads::default();
    let commit = |surface, revision| Commit {
        ui: Publication { surface, revision },
        start: 200,
        wall: 50,
        cycles: 100,
        replacement: surface == 2,
        age: None,
    };
    uploads.commits.push(commit(1, 1));
    uploads.begin();
    uploads.commits.extend([commit(1, 4), commit(2, 1)]);
    let mut sample = Sample { ui: Publication { surface: 1, revision: 1 }, at: 250, drawn: true, ..Default::default() };
    uploads.observe(&sample, true)?;
    sample.ui = Publication { surface: 2, revision: 1 };
    sample.drawn = false;
    uploads.observe(&sample, true)?;
    assert!(!uploads.last_seen());
    sample.drawn = true;
    for at in [300, 500] {
        sample.at = at;
        uploads.observe(&sample, true)?;
    }
    sample.at = 600;
    uploads.observe(&sample, false)?;
    assert_eq!(uploads.counts(), (2, 1));
    assert_eq!(uploads.ages, [50, 100, 300]);
    assert!(uploads.last_seen());
    assert_eq!(uploads.commits[2].age, Some(100));
    Ok(())
}
