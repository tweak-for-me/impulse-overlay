//! Cumulative GPU 3D running time of one process, read from PDH at the phase boundaries of a benchmark.

use std::ptr::null_mut;

use windows::{
    Win32::System::Performance::{
        PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PDH_RAW_COUNTER_ITEM_W,
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetRawCounterArrayW, PdhOpenQueryW,
    },
    core::{PCWSTR, w},
};

use crate::Result;

const MAX_BYTES: u32 = 8 << 20;

pub(super) struct Engine {
    pid: u32,
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

impl Engine {
    pub(super) fn new(pid: u32) -> Result<Self> {
        let mut query = PDH_HQUERY(null_mut());
        // SAFETY: local output, no data source means the live counters.
        check(unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) }, "PdhOpenQueryW")?;
        let mut engine = Self { pid, query, counter: PDH_HCOUNTER(null_mut()) };
        // SAFETY: the query is open and owned by the engine, which closes it if this fails, local output.
        let status = unsafe { PdhAddEnglishCounterW(engine.query, w!("\\GPU Engine(*)\\Running Time"), 0, &mut engine.counter) };
        check(status, "PdhAddEnglishCounterW")?;
        Ok(engine)
    }

    /// 100 ns ticks since the instances began, summed over the 3D engines of the pid. An error when none is there, as before the
    /// first GPU work or after the exit.
    pub(super) fn ticks(&self) -> Result<u64> {
        // SAFETY: the query is open.
        check(unsafe { PdhCollectQueryData(self.query) }, "PdhCollectQueryData")?;
        let mut size = 0;
        let mut count = 0;
        // SAFETY: local outputs, a null buffer asks for the size.
        let status = unsafe { PdhGetRawCounterArrayW(self.counter, &mut size, &mut count, None) };
        if status != PDH_MORE_DATA {
            check(status, "PdhGetRawCounterArrayW")?;
            return Err("no GPU engine instances".into());
        }
        // Instances may appear between the two calls.
        size = size.saturating_add(size / 4 + 4096);
        if size > MAX_BYTES {
            return Err(format!("GPU engine counters need {size} bytes").into());
        }
        // Aligned for the items, which point at their names behind them in the same buffer.
        let mut buffer = vec![0u64; (size as usize).div_ceil(size_of::<u64>())];
        let items = buffer.as_mut_ptr().cast::<PDH_RAW_COUNTER_ITEM_W>();
        // SAFETY: the buffer is at least `size` bytes, local outputs.
        check(unsafe { PdhGetRawCounterArrayW(self.counter, &mut size, &mut count, Some(items)) }, "PdhGetRawCounterArrayW")?;
        if count as usize * size_of::<PDH_RAW_COUNTER_ITEM_W>() > size as usize {
            return Err("GPU engine counters are cut".into());
        }
        // SAFETY: filled by PDH above, `count` items fit in the buffer, which outlives the slice.
        let items = unsafe { std::slice::from_raw_parts(items, count as usize) };

        let prefix = format!("pid_{}_", self.pid);
        let mut total = 0u64;
        let mut found = false;
        for item in items {
            // SAFETY: a terminated name inside the buffer.
            let name = String::from_utf16_lossy(unsafe { item.szName.as_wide() });
            if !name.starts_with(&prefix) || !name.ends_with("_engtype_3D") {
                continue;
            }
            let raw = item.RawValue;
            if raw.CStatus != PDH_CSTATUS_VALID_DATA && raw.CStatus != PDH_CSTATUS_NEW_DATA {
                return Err(format!("{name}: counter status {:#010x}", raw.CStatus).into());
            }
            let ticks = u64::try_from(raw.FirstValue).map_err(|_| format!("{name}: negative running time"))?;
            total = total.checked_add(ticks).ok_or("GPU running time overflows")?;
            found = true;
        }
        if !found {
            return Err(format!("no 3D engine for pid {}", self.pid).into());
        }
        Ok(total)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // SAFETY: ours, and unused after. Closing the query closes its counter.
        let _ = unsafe { PdhCloseQuery(self.query) };
    }
}

fn check(status: u32, call: &str) -> Result<()> {
    if status != 0 {
        return Err(format!("{call}: PDH status {status:#010x}").into());
    }
    Ok(())
}
