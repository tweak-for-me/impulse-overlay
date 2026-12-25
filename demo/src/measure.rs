use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

use crate::Result;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Workload {
    Bare,
    Empty,
    Static,
    Sparse,
    Full,
    Replace,
}

impl Workload {
    pub const CONNECTED: [Self; 5] = [Self::Empty, Self::Static, Self::Sparse, Self::Full, Self::Replace];
    /// Of all phases under load.
    pub const NAMES: [&str; 6] = ["bare", "empty", "static", "sparse", "full", "replace"];

    pub fn name(self) -> &'static str {
        Self::NAMES[self as usize]
    }
}

pub fn now() -> Result<i64> {
    let mut value = 0;
    // SAFETY: local output, same QPC clock in the stand-in and host.
    unsafe { QueryPerformanceCounter(&mut value)? };
    Ok(value)
}

pub fn frequency() -> Result<u64> {
    let mut hz = 0;
    // SAFETY: local output.
    unsafe { QueryPerformanceFrequency(&mut hz)? };
    Ok(hz as u64)
}

pub fn ns(ticks: u64, hz: u64) -> u64 {
    (ticks as u128 * 1_000_000_000 / hz as u128) as u64
}

pub fn distribution(mut times: Vec<u64>) -> String {
    times.sort_unstable();
    let mean = times.iter().sum::<u64>() as f64 / times.len() as f64 / 1000.;
    let [p50, p95, p99, max] = [50, 95, 99, 100].map(|p| percentile(&times, p) as f64 / 1000.);
    format!("{mean:8.2} {p50:8.2} {p95:8.2} {p99:8.2} {max:9.2}")
}

fn percentile(sorted: &[u64], percent: usize) -> u64 {
    sorted[(sorted.len() * percent).div_ceil(100) - 1]
}

#[test]
fn nearest_rank_keeps_the_tail_and_singletons() {
    let sorted: Vec<_> = (1..=101).collect();
    assert_eq!([50, 95, 99, 100].map(|p| percentile(&sorted, p)), [51, 96, 100, 101]);
    assert_eq!(percentile(&[12], 99), 12);
}
