//! One independent D3D11 producer, on the stand-in's own HWND. No second window.

use std::{sync::mpsc, thread, time::Duration};

use windows::{
    Win32::{
        Foundation::{HMODULE, HWND, LUID, RECT, S_OK},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0},
            Direct3D11::*,
            DirectComposition::{DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget},
            Dxgi::{
                Common::{DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM},
                CreateDXGIFactory1, DXGI_ERROR_WAS_STILL_DRAWING, DXGI_FRAME_STATISTICS_MEDIA, DXGI_PRESENT, DXGI_PRESENT_DO_NOT_WAIT,
                DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, IDXGIAdapter, IDXGIDevice, IDXGIFactory2, IDXGIFactory4,
                IDXGISwapChain1, IDXGISwapChainMedia,
            },
        },
    },
    core::Interface,
};

use super::super::chain_desc;
use crate::{Result, measure};

pub(crate) const SIZE: (u32, u32) = (320, 100);

pub(crate) fn draw(clear: &ID3D11DeviceContext1, view: &ID3D11RenderTargetView, frame: u64) {
    let t = (frame % 120) as f32 / 120.0;
    let alpha = 0.8;
    let color = [t * alpha, (1.0 - t) * alpha, 0.5 * alpha, alpha];
    let left = (frame * 3 % u64::from(SIZE.0 - 80)) as i32;
    let region = RECT { left, top: 30, right: left + 80, bottom: 70 };
    // SAFETY: our view on our context; premultiplied colours never exceed their alpha.
    unsafe {
        clear.ClearView(view, &[0.0, 0.0, 0.0, 0.5], None);
        clear.ClearView(view, &color, Some(&[region]));
        let probe = if (frame / 10).is_multiple_of(2) { [1., 0., 1., 1.] } else { [0., 1., 1., 1.] };
        clear.ClearView(view, &probe, Some(&[RECT { left: 4, top: 4, right: 16, bottom: 16 }]));
    }
}

/// One media query and the QPC time it was made. `None` is an unavailable record.
struct Record {
    at: i64,
    stats: Option<DXGI_FRAME_STATISTICS_MEDIA>,
}

/// Records every query for the whole run. The one capture interval arrives afterwards and selects the fresh ones.
pub(super) struct Modes {
    media: Option<IDXGISwapChainMedia>,
    every: usize,
    records: Vec<Record>,
}

impl Modes {
    pub(super) fn new(media: Option<IDXGISwapChainMedia>, every: usize) -> Self {
        Self { media, every, records: Vec::new() }
    }

    pub(super) fn sample(&mut self, frame: usize) -> Result<()> {
        let Some(media) = &self.media else { return Ok(()) };
        if !frame.is_multiple_of(self.every) {
            return Ok(());
        }
        let at = measure::now()?;
        let mut stats = DXGI_FRAME_STATISTICS_MEDIA::default();
        // SAFETY: a local out value.
        let read = unsafe { media.GetFrameStatisticsMedia(&mut stats) }.is_ok();
        self.records.push(Record { at, stats: read.then_some(stats) });
        Ok(())
    }

    /// Only a record sampled inside the interval, with a new present count and a sync time inside it, is fresh.
    pub(super) fn report(&self, label: &str, start: i64, end: i64) {
        if self.media.is_none() {
            println!("{label} media: unavailable, no IDXGISwapChainMedia on this chain");
            return;
        }
        // composed, overlay, other, duplicate, stale, zero time, unavailable
        let mut counts = [0u64; 7];
        let mut last: Option<(u32, i64)> = None;
        for record in &self.records {
            let slot = match record.stats {
                None => 6,
                Some(s) if s.SyncQPCTime <= 0 => 5,
                Some(s) => match last {
                    Some((count, _)) if s.PresentCount == count => 3,
                    Some((count, sync)) if (s.PresentCount.wrapping_sub(count) as i32) < 0 || s.SyncQPCTime < sync => 4,
                    _ => {
                        last = Some((s.PresentCount, s.SyncQPCTime));
                        if (start..=end).contains(&s.SyncQPCTime) { (s.CompositionMode.0 as usize).min(2) } else { 4 }
                    }
                },
            };
            if (start..=end).contains(&record.at) {
                counts[slot] += 1;
            }
        }
        let [composed, overlay, other, duplicate, stale, zero, unavailable] = counts;
        println!(
            "{label} media: fresh {} (composed {composed}, overlay {overlay}, other {other}); rejected duplicate {duplicate}, stale {stale}, zero time {zero}; unavailable {unavailable}",
            composed + overlay + other
        );
    }
}

/// One worker present, in QPC ticks.
struct Present {
    at: i64,
    ticks: i64,
    busy: bool,
    missed: i64,
}

struct Done {
    presents: Vec<Present>,
    modes: Modes,
}

fn adapter_label(game: Option<LUID>, panel: LUID) -> String {
    let id = |l: LUID| format!("{:08x}:{:08x}", l.HighPart, l.LowPart);
    match game {
        Some(game) if game == panel => format!("match {}", id(panel)),
        Some(game) => format!("FOREIGN, game {} but panel {}", id(game), id(panel)),
        None => format!("UNVERIFIED, game adapter unknown, panel {}", id(panel)),
    }
}

pub(super) struct Panel {
    stop: mpsc::Sender<()>,
    done: mpsc::Receiver<std::result::Result<Done, String>>,
    game: Option<LUID>,
    adapter: LUID,
    _target: IDCompositionTarget,
    _device: IDCompositionDevice,
}

impl Panel {
    /// Prefers the game's adapter. The adapter actually used is read back and reported, never assumed.
    pub(super) fn new(window: HWND, game: Option<LUID>) -> Result<Self> {
        let (mut device, mut context) = (None, None);
        // SAFETY: this thread owns the window, all graphics objects belong to the panel device.
        unsafe {
            let wanted = game.and_then(|luid| CreateDXGIFactory1::<IDXGIFactory4>().ok()?.EnumAdapterByLuid::<IDXGIAdapter>(luid).ok());
            D3D11CreateDevice(
                wanted.as_ref(),
                if wanted.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { D3D_DRIVER_TYPE_HARDWARE },
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device = device.ok_or("no composition D3D11 device")?;
            let clear = context.ok_or("no composition context")?.cast::<ID3D11DeviceContext1>()?;
            let dxgi: IDXGIDevice = device.cast()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: SIZE.0,
                Height: SIZE.1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                ..chain_desc()
            };
            let adapter = dxgi.GetAdapter()?;
            let luid = adapter.GetDesc()?.AdapterLuid;
            let factory: IDXGIFactory2 = adapter.GetParent()?;
            let chain = factory.CreateSwapChainForComposition(&device, &desc, None)?;
            let buffer: ID3D11Texture2D = chain.GetBuffer(0)?;
            let mut view = None;
            device.CreateRenderTargetView(&buffer, None, Some(&mut view))?;
            let view = view.ok_or("no composition render target view")?;
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let target = dcomp.CreateTargetForHwnd(window, true)?;
            let visual = dcomp.CreateVisual()?;
            visual.SetOffsetX2(64.0)?;
            visual.SetOffsetY2(64.0)?;
            visual.SetContent(&chain)?;
            target.SetRoot(&visual)?;
            draw(&clear, &view, 0);
            let status = chain.Present(0, DXGI_PRESENT(0));
            if status != S_OK {
                return Err(format!("first composition Present: {status:?}").into());
            }
            dcomp.Commit()?;
            let (stop, quit) = mpsc::channel();
            let (result, done) = mpsc::channel();
            thread::Builder::new().spawn(move || {
                let status = animate(chain, clear, view, quit).map_err(|e| e.to_string());
                let _ = result.send(status);
            })?;
            Ok(Self { stop, done, game, adapter: luid, _target: target, _device: dcomp })
        }
    }

    /// Statistics cover only presents inside the parent's interval, not warmup or drain.
    pub(super) fn finish(self, start: i64, end: i64) -> Result<()> {
        let _ = self.stop.send(());
        let done = self.done.recv_timeout(Duration::from_secs(2))??;
        let hz = measure::frequency()?;
        let inside: Vec<_> = done.presents.iter().filter(|p| p.at >= start && p.at + p.ticks <= end).collect();
        let busy = inside.iter().filter(|p| p.busy).count();
        let count = inside.len() - busy;
        if count < 2 {
            return Err("no animated composition frames in the interval".into());
        }
        let missed: i64 = inside.iter().map(|p| p.missed).sum();
        let rate = count as f64 * hz as f64 / (end - start) as f64;
        let times = inside.iter().map(|p| measure::ns(p.ticks as u64, hz)).collect();
        println!("panel: {count} presents ({rate:.2}/s), {busy} busy, {missed} missed; worker us {}", measure::distribution(times));
        done.modes.report("panel", start, end);
        println!("panel adapter: {}", adapter_label(self.game, self.adapter));
        Ok(())
    }
}

fn animate(chain: IDXGISwapChain1, clear: ID3D11DeviceContext1, view: ID3D11RenderTargetView, stop: mpsc::Receiver<()>) -> Result<Done> {
    let mut modes = Modes::new(chain.cast().ok(), 1);
    let hz = measure::frequency()?;
    let period = (hz / 60) as i64;
    let mut due = measure::now()? + period;
    let mut presents = Vec::new();
    while let Err(mpsc::TryRecvError::Empty) = stop.try_recv() {
        let now = measure::now()?;
        if now < due {
            thread::sleep(Duration::from_nanos(measure::ns((due - now) as u64, hz)));
            continue;
        }
        let late = (now - due) / period;
        due += (late + 1) * period;
        draw(&clear, &view, presents.len() as u64 + 1);
        // SAFETY: this worker exclusively owns the immediate context and chain.
        let status = unsafe { chain.Present(1, DXGI_PRESENT_DO_NOT_WAIT) };
        let busy = status == DXGI_ERROR_WAS_STILL_DRAWING;
        if !busy && status != S_OK {
            return Err(format!("composition Present: {status:?}").into());
        }
        if !busy {
            modes.sample(presents.len())?;
        }
        presents.push(Present { at: now, ticks: measure::now()? - now, busy, missed: late });
    }
    Ok(Done { presents, modes })
}
