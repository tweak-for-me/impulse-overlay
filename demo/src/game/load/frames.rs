use crate::{
    Result,
    measure::{distribution, frequency, ns},
};

pub(in crate::game) struct Frame {
    pub start: i64,
    pub end: i64,
    pub pending: u64,
    pub wait_ns: u64,
    pub gpu_ns: u64,
}

/// `phases`: their names, in order.
pub(super) fn report(frames: &[Frame], intervals: &str, phases: &[&str]) -> Result<()> {
    let hz = frequency()?;
    println!("whole frames and game GPU work, us: mean p50 p95 p99 max");
    let mut last = 0;
    let mut lines = intervals.lines();
    for name in phases {
        let (start, end) = interval(lines.next(), name)?;
        if start < last {
            return Err("invalid load interval".into());
        }
        let frames = inside(frames, start, end);
        last = end;
        if frames.len() < 100 {
            return Err(format!("{name}: only {} complete frames, increase seconds or lower passes", frames.len()).into());
        }
        if frames.iter().any(|f| f.gpu_ns == 0 || f.start <= 0 || f.end <= f.start) {
            return Err("missing game or GPU time".into());
        }
        let count = frames.len();
        let duration = frames[count - 1].end - frames[0].start;
        let fps = count as f64 * hz as f64 / duration as f64;
        let overlapping = frames.iter().filter(|f| f.pending >= 2).count();
        let span = frames.iter().map(|f| f.gpu_ns).sum::<u64>() as f64 / ns(duration as u64, hz) as f64;
        let depth = frames.iter().map(|f| f.pending).sum::<u64>() as f64 / count as f64;
        let max = frames.iter().map(|f| f.pending).max().unwrap_or_default();
        let wait = frames.iter().map(|f| f.wait_ns).sum::<u64>() as f64 / count as f64 / 1000.;
        let wall = distribution(frames.iter().map(|f| ns((f.end - f.start) as u64, hz)).collect());
        let gpu = distribution(frames.iter().map(|f| f.gpu_ns).collect());
        println!(
            "{name:8} {count:5} {fps:7.2} fps, overlap {overlapping}/{count}, depth mean/max {depth:.2}/{max}, reuse wait {wait:.2} us"
        );
        println!("  frame {wall}\n  GPU   {gpu}  GPU/frame {span:.3}");
        if overlapping * 2 < count || span < 0.90 {
            return Err(format!(
                "{name}: insufficient GPU load or backlog (GPU/frame {span:.3}, need 0.90; overlap {overlapping}/{count}, need half). Check CPU contention or increase shader passes"
            ).into());
        }
    }
    if lines.next().is_some() {
        return Err("extra load interval".into());
    }
    Ok(())
}

pub(super) fn producer(intervals: &str) -> Result<(i64, i64)> {
    interval(Some(intervals), "producer")
}

fn interval(line: Option<&str>, name: &str) -> Result<(i64, i64)> {
    let mut fields = line.ok_or("incomplete load capture")?.split_whitespace();
    if fields.next() != Some(name) {
        return Err(format!("expected load phase {name}").into());
    }
    let start: i64 = fields.next().ok_or("missing start")?.parse()?;
    let end: i64 = fields.next().ok_or("missing end")?.parse()?;
    if start <= 0 || end <= start || fields.next().is_some() {
        return Err("invalid load interval".into());
    }
    Ok((start, end))
}

fn inside(frames: &[Frame], start: i64, end: i64) -> &[Frame] {
    let first = frames.partition_point(|f| f.start < start);
    let rest = &frames[first..];
    &rest[..rest.partition_point(|f| f.end <= end)]
}

#[test]
fn producer_has_one_bounded_capture_interval() -> Result<()> {
    assert_eq!(producer("producer 10 20\n")?, (10, 20));
    for bad in ["bare 10 20", "producer 20 10", "producer 0 20", "producer 10 10", "producer 1 2\nproducer 2 3"] {
        assert!(producer(bad).is_err());
    }
    Ok(())
}

#[test]
fn excludes_frames_straddling_either_boundary() {
    let frames = [0, 10, 20, 30].map(|start| Frame { start, end: start + 10, pending: 2, wait_ns: 0, gpu_ns: 100 });
    assert_eq!(inside(&frames, 1, 39).len(), 2);
    assert_eq!(inside(&frames, 10, 30).len(), 2);
    assert!(inside(&frames, 11, 19).is_empty());
    assert!(inside(&frames, 41, 50).is_empty());
}
