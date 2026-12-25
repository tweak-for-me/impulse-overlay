//! GPUI cards over a running game, drawn straight into its shared slots.

mod cards;
mod stats;

use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

use demo::{
    Result,
    measure::{frequency, now},
};
use gpui_kit::{
    AsyncApp, Bounds, D3D11Frame, D3D11Output, Point, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions,
    prelude::*,
};
use overlay_host::{Host, Publication};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowPos,
};

use crate::output;
use cards::Cards;
use stats::{Stats, paired};

const WARM: Duration = Duration::from_secs(1);
const SETTLE: Duration = Duration::from_millis(250);
const BLOCK: Duration = Duration::from_secs(1);
const UP_WITHIN: Duration = Duration::from_secs(5);
const FRONT_WITHIN: Duration = Duration::from_secs(600);
const FIGURES_EVERY: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    /// The renderer is in the game and has nothing to draw.
    Hidden,
    Still,
    /// Every card repainted 60 times a second.
    Live,
}

/// The same forth and back: a scene that drifts evenly cancels out.
const ROUND: [Phase; 6] = [Phase::Hidden, Phase::Still, Phase::Live, Phase::Live, Phase::Still, Phase::Hidden];

struct Feed {
    host: Host,
    size: (u32, u32),
    armed: bool,
    // Of the renderer the last frame was drawn for.
    generation: u64,
    tag: u8,
    published: usize,
    busy: usize,
    /// When each repaint on the GPU began, then which picture it became.
    began: VecDeque<i64>,
    awaited: Vec<(Publication, i64)>,
    error: Option<Box<dyn std::error::Error>>,
}

impl Feed {
    fn frame(&mut self, frame: D3D11Frame<'_>) {
        if !self.armed {
            return;
        }
        let size = frame.size;
        if size != self.size {
            self.error = Some(format!("GPUI drew {size:?}, expected {:?}", self.size).into());
            return;
        }
        let generation = self.host.generation();
        if self.generation != generation {
            // What was on its way went with the renderer.
            self.began.clear();
            self.generation = generation;
        }
        let began = now();
        // SAFETY: GPUI's context, the writer and every poll run on this one thread.
        match unsafe { self.host.render_on(frame.device, size, |_, target| Ok(frame.write(target)?)) } {
            Ok(true) => {
                self.armed = false;
                self.began.extend(began);
            }
            Ok(false) => self.busy += 1,
            Err(error) => self.error = self.ours(error),
        }
    }

    fn poll(&mut self) -> Result<()> {
        if self.host.pending() {
            match self.host.poll() {
                Ok(None) => {}
                Ok(Some(picture)) => {
                    self.published += 1;
                    self.awaited.extend(self.began.pop_front().map(|began| (picture, began)));
                }
                Err(error) => self.error = self.ours(error),
            }
        } else {
            self.began.clear();
        }
        self.error.take().map_or(Ok(()), Err)
    }

    /// A renderer made anew refuses what was drawn for the old one: no error of ours.
    fn ours(&self, error: Box<dyn std::error::Error>) -> Option<Box<dyn std::error::Error>> {
        (self.host.generation() == self.generation).then_some(error)
    }
}

/// Of a phase, from when its picture settled.
struct Take {
    start: Instant,
    published: usize,
    busy: usize,
    lost: u32,
}

struct Stage {
    feed: Rc<RefCell<Feed>>,
    window: WindowHandle<Cards>,
    scale: f32,
    hz: u64,
    pid: u32,
    front: bool,
}

impl Stage {
    async fn open(host: Host, pid: u32, front: bool, cx: &mut AsyncApp) -> Result<Self> {
        let game = host.game()?.ok_or("the game has no frame")?;
        let target = format!("{:?}, {} x {}", game.api, game.width, game.height);
        let options = WindowOptions {
            titlebar: None,
            focus: false,
            show: false,
            kind: WindowKind::PopUp,
            is_resizable: false,
            // GPUI holds a window without the focus to 30 frames a second.
            inactive_frame_interval: None,
            low_power_frame_interval: None,
            window_background: WindowBackgroundAppearance::Transparent,
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(Point::default(), cards::extent()))),
            ..Default::default()
        };
        let window = cx.open_window(options, |_, cx| cx.new(|_| Cards::new(target))).await?;
        let (hwnd, scale) = window.update(cx, |_, window, _| output::cloak(window, true).map(|hwnd| (hwnd, window.scale_factor())))??;
        let size = cards::extent().to_device_pixels(scale);
        // SAFETY: our own window, cloaked already, outside a GPUI update.
        unsafe { SetWindowPos(hwnd, None, 0, 0, size.width.0, size.height.0, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW)? };
        let size = (size.width.0 as u32, size.height.0 as u32);
        let feed = Feed {
            host,
            size,
            armed: false,
            generation: 0,
            tag: 0,
            published: 0,
            busy: 0,
            began: VecDeque::new(),
            awaited: Vec::new(),
            error: None,
        };
        let feed = Rc::new(RefCell::new(feed));
        let weak = Rc::downgrade(&feed);
        let supported = window.update(cx, |_, window, _| {
            window.d3d11_output(Some(D3D11Output::Offscreen(Box::new(move |frame| {
                if let Some(feed) = weak.upgrade() {
                    feed.borrow_mut().frame(frame);
                }
            }))))
        })?;
        if !supported {
            return Err("GPUI has no D3D11 output".into());
        }
        Ok(Self { feed, window, scale, hz: frequency()?, pid, front })
    }

    fn in_front(&self) -> bool {
        let mut pid = 0;
        // SAFETY: a query on whichever window is in front, null included.
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
        !self.front || pid == self.pid
    }

    async fn wait_for_game(&self, cx: &mut AsyncApp) -> Result<()> {
        if self.in_front() {
            return Ok(());
        }
        println!("waiting for the game in front");
        let since = Instant::now();
        while !self.in_front() {
            if since.elapsed() > FRONT_WITHIN {
                return Err("the game never came to the front".into());
            }
            cx.background_executor().timer(Duration::from_millis(100)).await;
        }
        Ok(())
    }

    /// `None` when the game lost the front or made its renderer anew: what it measured is of no use.
    async fn play(&self, phase: Phase, time: Duration, cx: &mut AsyncApp) -> Result<Option<Stats>> {
        let entered = Instant::now();
        let (generation, first, tag) = {
            let feed = &mut *self.feed.borrow_mut();
            feed.armed = phase != Phase::Hidden;
            // Its own for every try, or samples of the last one would count.
            feed.tag = feed.tag % u8::MAX + 1;
            (feed.host.generation(), feed.published, feed.tag)
        };
        let (mut stats, mut take, mut up, mut placed) = (Stats::default(), None::<Take>, None, None);
        let (mut tick, mut shown, mut mark) = (0, entered, 0);
        loop {
            let repaint = {
                let feed = &mut *self.feed.borrow_mut();
                feed.poll()?;
                let timings = feed.host.timings();
                let over = take.as_ref().filter(|take| take.start.elapsed() >= time);
                if over.is_some() {
                    timings.select(0);
                }
                for sample in timings.drain().filter(|sample| sample.phase == tag) {
                    stats.add(&sample, self.hz);
                    stats.arrived(&sample, &mut feed.awaited, self.hz);
                }
                if !self.in_front() || feed.host.generation() != generation {
                    timings.select(0);
                    return Ok(None);
                }
                if let Some(take) = over {
                    if timings.lost() != take.lost {
                        return Err("timing samples lost".into());
                    }
                    (stats.published, stats.busy) = (feed.published - take.published, feed.busy - take.busy);
                    return Ok(Some(stats));
                }
                if up.is_none() && (phase == Phase::Hidden || feed.published != first) {
                    up = Some(Instant::now());
                }
                if up.is_none() && entered.elapsed() > UP_WITHIN {
                    return Err("the cards never reached the game".into());
                }
                if take.is_none() && up.is_some_and(|up| up.elapsed() >= SETTLE) {
                    // Shown before the samples begin, it would look late.
                    feed.awaited.clear();
                    timings.select(tag);
                    take = Some(Take { start: Instant::now(), published: feed.published, busy: feed.busy, lost: timings.lost() });
                }
                let size = feed.host.size();
                if placed.replace(size) != Some(size) {
                    let regions = cards::regions(size, self.scale);
                    feed.host.regions(feed.size, if phase == Phase::Hidden { &[] } else { &regions })?;
                }
                let next = (entered.elapsed().as_nanos() * 60 / 1_000_000_000) as u32;
                if phase == Phase::Live && next >= tick {
                    (tick, feed.armed) = (next + 1, true);
                }
                feed.armed
            };
            if repaint {
                self.window.update(cx, |cards, _, cx| {
                    cards.tick = tick;
                    let frames = stats.intervals();
                    if !frames.is_empty() {
                        cards.frames = frames[frames.len().saturating_sub(cards::BARS)..].to_vec();
                    }
                    if shown.elapsed() >= FIGURES_EVERY && frames.len() > mark {
                        cards.figures = stats.figures(mark);
                        (shown, mark) = (Instant::now(), frames.len());
                    }
                    cx.notify();
                })?;
            }
            cx.background_executor().timer(Duration::from_millis(1)).await;
        }
    }
}

async fn attach(stage: &Stage, time: Duration, cx: &mut AsyncApp) -> Result<()> {
    loop {
        if let Some(stats) = stage.play(Phase::Live, time, cx).await? {
            return stats.report("Live", true).map(|_| ());
        }
        println!("the game changed its frame, once more");
    }
}

/// Differences are taken within a round of a few seconds: the scene moves the frame rate more than the overlay does.
async fn measure(stage: &Stage, time: Duration, cx: &mut AsyncApp) -> Result<()> {
    let rounds = (time.as_secs_f32() / (BLOCK + SETTLE).as_secs_f32() / ROUND.len() as f32).round().max(2.) as usize;
    let mut totals: [Stats; 3] = Default::default();
    let mut added: [Vec<f64>; 2] = Default::default();
    let mut warm = false;
    while added[0].len() < rounds {
        stage.wait_for_game(cx).await?;
        if !warm {
            warm = stage.play(Phase::Live, WARM, cx).await?.is_some();
            continue;
        }
        let mut blocks: [Stats; 3] = Default::default();
        let mut whole = true;
        for phase in ROUND {
            let Some(block) = stage.play(phase, BLOCK, cx).await? else {
                println!("the game lost the front or changed its frame, this round once more");
                whole = false;
                break;
            };
            blocks[phase as usize].merge(block);
        }
        if !whole {
            continue;
        }
        let [hidden, still, live] = blocks.each_ref().map(Stats::mean);
        added[0].push(still - hidden);
        added[1].push(live - hidden);
        for (total, block) in totals.iter_mut().zip(blocks) {
            total.merge(block);
        }
    }
    let hidden = totals[Phase::Hidden as usize].mean();
    let mut known = None;
    for (phase, total) in [Phase::Hidden, Phase::Still, Phase::Live].into_iter().zip(totals) {
        let api = total.report(&format!("{phase:?}"), phase != Phase::Hidden)?;
        if *known.get_or_insert(api) != api {
            return Err("the API changed between phases".into());
        }
    }
    for (phase, added) in [Phase::Still, Phase::Live].into_iter().zip(added) {
        let (mean, error) = paired(&added);
        println!("{phase:?} adds {mean:+.1} us to a frame, standard error {error:.1}, {:+.2}%, {rounds} rounds", mean / hidden * 100.);
    }
    Ok(())
}

/// `measure` needs the game in front, but for `now`.
pub fn run(measures: bool, args: &[String]) -> Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (game, seconds, now) = match args[..] {
        [game] => (game, "60", false),
        [game, seconds] => (game, seconds, false),
        [game, seconds, "now"] => (game, seconds, true),
        _ => return Err("mirror attach|measure <exe|pid> [seconds] [now]".into()),
    };
    let time = Duration::from_secs(seconds.parse()?);
    let (pid, host) = demo::connect(game)?;
    println!("{:?}", host.wait_until_ready(Duration::from_secs(15))?);
    let (done, result) = mpsc::channel();
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        tweak_ui::look::open(cx, None, None, |_, _| {});
        cx.spawn(async move |cx| {
            let played: Result<()> = async {
                let stage = Stage::open(host, pid, measures && !now, cx).await?;
                println!("us: mean p50 p95 p99 max");
                if measures { measure(&stage, time, cx).await } else { attach(&stage, time, cx).await }
            }
            .await;
            let _ = done.send(played);
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    result.try_recv()?
}
