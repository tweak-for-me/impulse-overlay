//! Panels of GPUI over a game that fills the GPU: windows of GPUI's own against layers of `overlay-window` on its device.
//! `over [seconds] [passes] [panels] [back]`: how many of the three, and the ways in the opposite order. The stand-in covers the screen, in front: the first key or move of the mouse ends it.

use std::{
    cell::RefCell,
    collections::VecDeque,
    io::Write,
    process::{Child, Command, Stdio},
    rc::Rc,
    time::{Duration, Instant},
};

use demo::{
    Result,
    measure::{distribution, frequency, now, ns},
};
use gpui_kit::{
    AsyncApp, Bounds, Context, DevicePixels, IntoElement, Point, Render, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, div, point, prelude::*, px, rgb, size,
};
use overlay_window::{Area, Game, Layer, Shared, Window as Over, place};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::{
    Win32::{
        Foundation::{HWND, S_OK},
        Graphics::Direct3D11::*,
        UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
    },
    core::Interface,
};

const PANELS: [((i32, i32), [i32; 2]); 3] = [((256, 128), [60, 60]), ((256, 128), [1500, 80]), ((512, 128), [700, 900])];
const WARMUP: Duration = Duration::from_millis(1000);
const REFRESH: Duration = Duration::from_micros(5555);
/// As the stand-in names its phases, then what each is here.
const NAMES: [&str; 7] = ["bare", "still", "moved", "painted", "together", "realtime", "hidden"];
const WAYS: [(Way, Option<u64>); 5] =
    [(Way::Windows, Some(33)), (Way::Layers, Some(33)), (Way::Windows, None), (Way::Paced, None), (Way::Layers, None)];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    Nothing,
    /// As fast as GPUI paints them.
    Windows,
    /// Windows, each picture once the GPU is done with the last.
    Paced,
    /// The next picture once the GPU is done with the last.
    Layers,
}

struct Panels {
    tick: u32,
    count: usize,
    /// `None`: all, below each other.
    only: Option<usize>,
    /// Repaints itself with each frame of its own.
    runs: bool,
}

impl Render for Panels {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if self.runs {
            self.tick += 1;
            window.request_animation_frame();
        }
        let tick = self.tick;
        let mut top = 0;
        div().relative().size_full().children(PANELS.iter().take(self.count).enumerate().filter_map(move |(at, &((width, height), _))| {
            if self.only.is_some_and(|only| only != at) {
                return None;
            }
            top += height;
            let across = (tick * 3 % 200) as f32;
            Some(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px((top - height) as f32))
                    .w(px(width as f32))
                    .h(px(height as f32))
                    .bg(rgb(0x20_30_40 + tick % 64))
                    .text_color(rgb(0xff_ff_ff))
                    .child(format!("panel {at}, {tick}"))
                    .child(div().absolute().left(px(across)).top(px(60.)).size(px(30.)).bg(rgb(0xff_80_20))),
            )
        }))
    }
}

/// When the GPU was done with each picture.
#[derive(Default)]
struct Done {
    waiting: VecDeque<(ID3D11Query, Instant)>,
    seen: Vec<(Instant, Duration)>,
}

impl Done {
    fn mark(&mut self, device: &ID3D11Device, begun: Instant) -> Result<()> {
        let mut query = None;
        // SAFETY: GPUI's device on GPUI's thread.
        unsafe {
            device.CreateQuery(&D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 }, Some(&mut query))?;
            let query = query.ok_or("no query")?;
            let context = device.GetImmediateContext()?;
            context.End(&query);
            context.Flush();
            self.waiting.push_back((query, begun));
        }
        Ok(())
    }

    fn poll(&mut self, device: &ID3D11Device) -> Result<()> {
        // SAFETY: as above; the wrapper loses S_FALSE.
        let context = unsafe { device.GetImmediateContext()? };
        while let Some((query, begun)) = self.waiting.front() {
            let flags = D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32;
            // SAFETY: an event query without data.
            let status = unsafe { (context.vtable().GetData)(context.as_raw(), query.as_raw(), std::ptr::null_mut(), 0, flags) };
            if status != S_OK {
                break;
            }
            self.seen.push((Instant::now(), begun.elapsed()));
            self.waiting.pop_front();
        }
        Ok(())
    }
}

fn hwnd(window: &Window) -> Result<HWND> {
    match HasWindowHandle::window_handle(window).map_err(|error| error.to_string())?.as_raw() {
        RawWindowHandle::Win32(handle) => Ok(HWND(handle.hwnd.get() as _)),
        _ => Err("expected a Windows window".into()),
    }
}

fn options(size: (i32, i32), background: WindowBackgroundAppearance, every: Option<u64>) -> WindowOptions {
    let extent = gpui_kit::size(px(size.0 as f32), px(size.1 as f32));
    WindowOptions {
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_resizable: false,
        inactive_frame_interval: every.map(Duration::from_millis),
        low_power_frame_interval: None,
        window_background: background,
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(Point::default(), extent))),
        ..Default::default()
    }
}

struct Stage {
    windows: Vec<WindowHandle<Panels>>,
    over: Option<Rc<RefCell<Over>>>,
    done: Rc<RefCell<Done>>,
    device: ID3D11Device,
}

impl Stage {
    async fn open(way: Way, count: usize, every: Option<u64>, pid: u32, frame: Area, cx: &mut AsyncApp) -> Result<Option<Self>> {
        let done = Rc::new(RefCell::new(Done::default()));
        let clear = WindowBackgroundAppearance::Transparent;
        let place = |at: [i32; 2], (width, height): (i32, i32)| Area {
            left: frame.left + at[0],
            top: frame.top + at[1],
            width: width as u32,
            height: height as u32,
        };
        let mut windows = Vec::new();
        match way {
            Way::Nothing => return Ok(None),
            Way::Windows | Way::Paced => {
                for (only, (size, at)) in PANELS.into_iter().take(count).enumerate() {
                    let panel = Panels { tick: 0, count, only: Some(only), runs: way == Way::Windows };
                    let window = cx.open_window(options(size, clear, every), |_, cx| cx.new(|_| panel)).await?;
                    let handle = window.update(cx, |_, window, _| hwnd(window))??;
                    place::passive(handle, true);
                    let game = Game::of(pid)?.window().ok_or("no game")?;
                    place::over(handle, game, place(at, size));
                    windows.push(window);
                }
            }
            Way::Layers => {
                let size = (512, PANELS.iter().take(count).map(|((_, height), _)| height).sum());
                let panel = Panels { tick: 0, count, only: None, runs: false };
                let window = cx.open_window(options(size, clear, every), |_, cx| cx.new(|_| panel)).await?;
                let handle = window.update(cx, |_, window, _| hwnd(window))??;
                if !place::cloak(handle, true) {
                    return Err("no cloak".into());
                }
                let game = Game::of(pid)?.window().ok_or("no game")?;
                place::over(handle, game, place([0, 0], size));
                windows.push(window);
            }
        }
        let device = windows[0].update(cx, |_, window, _| window.d3d11_device())?.ok_or("no device")?;
        let mut over = None;
        if way == Way::Layers {
            let window = Rc::new(RefCell::new(Over::on(Game::of(pid)?, &device)?));
            over = Some(window.clone());
            let (done, device) = (done.clone(), device.clone());
            let mut top = 0;
            let crops = PANELS.map(|((width, height), _)| {
                top += height;
                Bounds::new(point(DevicePixels(0), DevicePixels(top - height)), size(DevicePixels(width), DevicePixels(height)))
            });
            windows[0].update(cx, |_, gpui, _| {
                gpui.mirror_regions(
                    crops[..count].to_vec(),
                    Box::new(move |frames| {
                        let begun = Instant::now();
                        let layers: Vec<_> = frames
                            .iter()
                            .zip(PANELS)
                            .map(|(frame, (_, at))| {
                                let texture = Shared { handle: frame.handle, width: frame.width, height: frame.height };
                                Layer { texture, at, ready: None }
                            })
                            .collect();
                        window.borrow_mut().show_layers(&layers, true).unwrap();
                        done.borrow_mut().mark(&device, begun).unwrap();
                    }),
                )
            })?;
        }
        Ok(Some(Self { windows, over, done, device }))
    }

    fn repaint(&self, cx: &mut AsyncApp) -> Result<()> {
        for window in &self.windows {
            window.update(cx, |panel, _, cx| {
                panel.tick += 1;
                cx.notify();
            })?;
        }
        Ok(())
    }

    fn close(self, cx: &mut AsyncApp) {
        for window in self.windows {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    }
}

struct Stand(Child);

impl Drop for Stand {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

fn last_input() -> u32 {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: a local output of a told size.
    let _ = unsafe { GetLastInputInfo(&mut info) };
    info.dwTime
}

async fn measure(seconds: u64, passes: String, count: usize, back: bool, cx: &mut AsyncApp) -> Result<()> {
    let demo = std::env::var("DEMO").map_err(|_| "set DEMO to demo.exe")?;
    let lifetime = ((seconds + 2) * NAMES.len() as u64 + 20).to_string();
    let mut stand = Command::new(demo);
    stand.args(["game", "d3d11", &lifetime, "front", &passes, "1080p"]).stdin(Stdio::piped());
    let mut stand = Stand(stand.spawn()?);
    let pid = stand.0.id();
    let game = Game::of(pid)?;
    let timer = cx.background_executor().clone();
    let begun = Instant::now();
    let area = loop {
        timer.timer(Duration::from_millis(100)).await;
        if let Some(area) = game.area().filter(|area| area.width > 1000 && begun.elapsed() > Duration::from_secs(3)) {
            break area;
        }
        if begun.elapsed() > Duration::from_secs(10) {
            return Err("no stand-in".into());
        }
    };
    if !game.in_front() {
        return Err("the stand-in is not in front".into());
    }
    let (touched, hz) = (last_input(), frequency()?);
    println!("pictures/s; ms to the GPU's end: mean p50 p95 p99 max; ms the UI thread was held: the same");
    let mut ways = WAYS;
    if back {
        ways.reverse();
    }
    let nothing = [(Way::Nothing, None)];
    for (name, (way, every)) in NAMES.into_iter().zip(nothing.into_iter().chain(ways).chain(nothing)) {
        let stage = Stage::open(way, count, every, pid, area, cx).await?;
        let (begun, mut start, mut last, mut due) = (Instant::now(), None, Instant::now(), Instant::now());
        let (mut held, mut armed, mut painted) = (Vec::new(), Instant::now(), false);
        let end = loop {
            timer.timer(Duration::from_millis(1)).await;
            let at = now()?;
            held.push(last.elapsed().as_nanos() as u64);
            last = Instant::now();
            if last_input() != touched || !game.in_front() {
                return Err("someone is at the computer".into());
            }
            if start.is_none() && begun.elapsed() >= WARMUP {
                start = Some(at);
                held.clear();
                if let Some(stage) = &stage {
                    stage.done.borrow_mut().seen.clear();
                }
            }
            if start.is_some_and(|start| ns((at - start) as u64, hz) >= seconds * 1_000_000_000) {
                break at;
            }
            let Some(stage) = &stage else { continue };
            stage.done.borrow_mut().poll(&stage.device)?;
            match way {
                Way::Layers => {
                    if let Some(over) = &stage.over {
                        over.borrow_mut().follow();
                    }
                    let free = stage.done.borrow().waiting.is_empty();
                    if free && due.elapsed() >= Duration::from_millis(every.unwrap_or(5)) {
                        due = Instant::now();
                        stage.repaint(cx)?;
                    }
                }
                Way::Paced => {
                    let waits = stage.done.borrow().waiting.len();
                    // Painted at the refresh after it was asked for.
                    if waits == 0 && due.elapsed() >= Duration::from_millis(8) {
                        if painted {
                            stage.done.borrow_mut().mark(&stage.device, due)?;
                        } else {
                            due = Instant::now();
                            stage.repaint(cx)?;
                        }
                        painted = !painted;
                    }
                }
                // The first window stands for the three: its picture ends with the frame before the next one.
                _ => {
                    if armed.elapsed() >= Duration::from_micros(500) {
                        armed = Instant::now();
                        let (done, device) = (stage.done.clone(), stage.device.clone());
                        stage.windows[0].update(cx, |panel, window, _| {
                            let tick = panel.tick;
                            thread_local!(static LAST: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
                            if LAST.replace(tick) != tick {
                                let _ = window;
                                done.borrow_mut().mark(&device, Instant::now()).unwrap();
                            }
                        })?;
                    }
                }
            }
        };
        let start = start.ok_or("no capture")?;
        writeln!(stand.0.stdin.as_mut().ok_or("no pipe")?, "{name} {start} {end}")?;
        if let Some(stage) = stage {
            let done = stage.done.borrow();
            // Two within one refresh are seen as one.
            let mut shown: Vec<Instant> = Vec::new();
            for (at, _) in &done.seen {
                if shown.last().is_none_or(|last| at.duration_since(*last) >= REFRESH) {
                    shown.push(*at);
                }
            }
            let millis = |times: Vec<u64>| distribution(times.into_iter().map(|time| time / 1000).collect());
            let waits = done.seen.iter().map(|(_, wait)| wait.as_nanos() as u64).collect();
            println!("{name:8} {way:?} {every:?}: {} | {} | {}", shown.len() as u64 / seconds, millis(waits), millis(held));
            drop(done);
            stage.close(cx);
        }
    }
    drop(stand.0.stdin.take());
    if !stand.0.wait()?.success() {
        return Err("the stand-in failed".into());
    }
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let seconds = args.next().map_or(Ok(3), |text| text.parse())?;
    let passes = args.next().unwrap_or_else(|| "40".into());
    let panels = args.next().map_or(Ok(PANELS.len()), |text| text.parse())?.clamp(1, PANELS.len());
    let back = args.next().is_some();
    let result = Rc::new(RefCell::new(None));
    let ended = result.clone();
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        cx.spawn(async move |cx| {
            // The last window of a phase must not end the app.
            let keep = cx.open_window(options((8, 8), WindowBackgroundAppearance::Opaque, None), |_, cx| {
                cx.new(|_| Panels { tick: 0, count: 0, only: None, runs: false })
            });
            let _keep = keep.await;
            *ended.borrow_mut() = Some(measure(seconds, passes, panels, back, cx).await);
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    result.take().ok_or("no result")?
}
