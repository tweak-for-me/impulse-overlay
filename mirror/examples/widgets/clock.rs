use std::{
    thread,
    time::{Duration, Instant},
};

use demo::Result;
use windows::{
    Win32::{
        Foundation::{S_FALSE, S_OK},
        Graphics::Direct3D11::*,
    },
    core::Interface,
};

use super::SLOTS;

const TIMEOUT: Duration = Duration::from_secs(3);

fn query(device: &ID3D11Device, kind: D3D11_QUERY) -> Result<ID3D11Query> {
    let mut q = None;
    // SAFETY: the device writes one query to our option.
    unsafe { device.CreateQuery(&D3D11_QUERY_DESC { Query: kind, MiscFlags: 0 }, Some(&mut q))? };
    q.ok_or_else(|| "missing D3D11 query".into())
}

fn read<T: Default>(ctx: &ID3D11DeviceContext1, q: &ID3D11Query) -> Result<T> {
    let mut data = T::default();
    let start = Instant::now();
    loop {
        // SAFETY: callers match T to the query kind. The wrapper loses S_FALSE.
        let status = unsafe {
            (ctx.vtable().base__.GetData)(
                ctx.as_raw(),
                q.as_raw(),
                std::ptr::from_mut(&mut data).cast(),
                size_of::<T>() as u32,
                D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32,
            )
        };
        match status {
            S_OK => return Ok(data),
            S_FALSE if start.elapsed() < TIMEOUT => thread::yield_now(),
            S_FALSE => return Err("D3D11 query timeout".into()),
            error => return Err(format!("D3D11 GetData: {error:?}").into()),
        }
    }
}

pub fn drain(device: &ID3D11Device, ctx: &ID3D11DeviceContext1) -> Result<()> {
    let done = query(device, D3D11_QUERY_EVENT)?;
    // SAFETY: the event follows all writes on this immediate context.
    unsafe {
        ctx.End(&done);
        ctx.Flush();
    }
    if read::<windows::core::BOOL>(ctx, &done)?.as_bool() { Ok(()) } else { Err("incomplete D3D11 event".into()) }
}

pub struct Clock {
    disjoint: ID3D11Query,
    pairs: Vec<(ID3D11Query, ID3D11Query)>,
}

#[derive(Default)]
pub struct Samples {
    pub cpu: Vec<f64>,
    pub gpu: Vec<f64>,
}

impl Clock {
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        let disjoint = query(device, D3D11_QUERY_TIMESTAMP_DISJOINT)?;
        let stamp = || query(device, D3D11_QUERY_TIMESTAMP);
        let mut pairs = Vec::new();
        for _ in 0..SLOTS {
            pairs.push((stamp()?, stamp()?));
        }
        Ok(Self { disjoint, pairs })
    }

    pub fn measure(
        &self,
        ctx: &ID3D11DeviceContext1,
        batches: usize,
        reset: impl Fn(),
        mut draw: impl FnMut(usize, bool) -> Result<()>,
    ) -> Result<Samples> {
        let warmup = 20;
        let mut samples = Samples::default();
        for batch in 0..warmup + batches {
            // SAFETY: every query and writable slot retires before the next batch.
            unsafe { ctx.Begin(&self.disjoint) };
            for (slot, (before, after)) in self.pairs.iter().enumerate() {
                reset();
                let alternate = (batch * SLOTS + slot).is_multiple_of(2);
                // SAFETY: timestamps need End only, both are on the same queue.
                unsafe { ctx.End(before) };
                let start = Instant::now();
                draw(slot, alternate)?;
                let cpu = start.elapsed();
                // SAFETY: same timestamp pair.
                unsafe { ctx.End(after) };
                if batch >= warmup {
                    samples.cpu.push(cpu.as_secs_f64() * 1e6);
                }
            }
            // SAFETY: offscreen draws do not have a Present to flush the batch.
            unsafe {
                ctx.End(&self.disjoint);
                ctx.Flush();
            }
            let clock: D3D11_QUERY_DATA_TIMESTAMP_DISJOINT = read(ctx, &self.disjoint)?;
            if clock.Disjoint.as_bool() || clock.Frequency == 0 {
                return Err("invalid D3D11 timestamp clock".into());
            }
            for (before, after) in &self.pairs {
                let a: u64 = read(ctx, before)?;
                let b: u64 = read(ctx, after)?;
                if b <= a {
                    return Err("invalid GPU timestamp span".into());
                }
                if batch >= warmup {
                    samples.gpu.push((b - a) as f64 * 1e6 / clock.Frequency as f64);
                }
            }
        }
        Ok(samples)
    }
}
