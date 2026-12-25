//! A skipped GPUI paint must leave the last complete picture visible.

mod game;
mod output;

use std::{
    cell::RefCell,
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

use demo::{Preview, Result, Shot};
use gpui_kit::{
    AsyncApp, Bounds, Context, Hsla, IntoElement, Pixels, Render, Size, Window, WindowBounds, WindowKind, WindowOptions, div, point,
    prelude::*, px, rgb, size,
};
use output::{Feed, Mode, Paint};
use tweak_ui::widgets::progress;

const CYAN: [u8; 3] = [255, 255, 0];
const PINK: [u8; 3] = [128, 0, 255];
const TIMEOUT: Duration = Duration::from_secs(3);

struct Meter(bool);

impl Render for Meter {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let part = if self.0 { 0.75 } else { 0.25 };
        div()
            .size_full()
            .flex()
            .items_center()
            .bg(rgb(0x101620))
            .child(progress("meter", "Progress", part).parts([(part, Hsla::from(rgb(0x00ffff))), (1. - part, Hsla::from(rgb(0xff0080)))]))
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let api = args.next().ok_or(
        "mirror <d3d11|d3d12|vulkan> [check|sync|async] [mirror|single|zero] [card|1080p|2160p] [cloak [active]]\n\
         mirror attach|measure <exe|pid> [seconds] [now]",
    )?;
    if let "attach" | "measure" = api.as_str() {
        return game::run(api == "measure", &args.collect::<Vec<_>>());
    }
    let bench = match args.next().as_deref() {
        None | Some("check") => None,
        Some("sync") => Some(true),
        Some("async") => Some(false),
        _ => return Err("choose check, sync or async".into()),
    };
    let name = args.next().unwrap_or_else(|| "mirror".into());
    let mode = match name.as_str() {
        "mirror" => Mode::Mirror,
        "single" => Mode::Single,
        "zero" => Mode::Zero,
        _ => return Err("choose mirror, single or zero".into()),
    };
    if mode != Mode::Mirror && bench == Some(true) {
        return Err("only mirror supports sync".into());
    }
    let extent = match args.next().as_deref() {
        None | Some("card") => size(px(320.), px(100.)),
        Some("1080p") => size(px(1920.), px(1080.)),
        Some("2160p") => size(px(3840.), px(2160.)),
        _ => return Err("choose card, 1080p or 2160p".into()),
    };
    let cloak = match args.next().as_deref() {
        Some("cloak") => true,
        None => mode == Mode::Zero,
        _ => return Err("expected cloak".into()),
    };
    let active = match args.next().as_deref() {
        Some("active") => true,
        None => false,
        _ => return Err("expected active".into()),
    };
    if args.next().is_some() {
        return Err("extra meter argument".into());
    }
    let preview = Rc::new(RefCell::new(Preview::new(&api, bench.is_some())?));
    let (done, result) = mpsc::channel();
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        tweak_ui::look::open(cx, None, None, |_, _| {});
        let centre = cx.primary_display().map_or(point(px(30.), px(30.)), |d| d.bounds().center());
        let options = WindowOptions {
            titlebar: None,
            focus: false,
            kind: WindowKind::PopUp,
            is_resizable: false,
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered_at(centre, extent))),
            ..Default::default()
        };
        let opened = gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Meter(false)));
        cx.spawn(async move |cx| {
            let check: Result<()> = async {
                let (window, meter) = opened.await?;
                let mut feed = window.update(cx, |_, window, cx| -> Result<_> {
                    if cloak {
                        output::cloak(window, true)?;
                    }
                    if active {
                        window.hold_active(true, cx);
                    }
                    Feed::install(window, mode, &preview)
                })??;
                let repaint = |cx: &mut AsyncApp, feed: &Feed, paint, full: Option<bool>| {
                    window.update(cx, |_, window, cx| {
                        feed.request(window, paint);
                        meter.update(cx, |meter, cx| {
                            meter.0 = full.unwrap_or(!meter.0);
                            cx.notify();
                        });
                    })
                };
                let verify = async |cx: &mut AsyncApp, feed: &mut Feed, label: &str, extent: Size<Pixels>| -> Result<()> {
                    let expected_size = window.update(cx, |_, window, _| extent.to_device_pixels(window.scale_factor()))?;
                    for (full, paint, expected) in
                        [(false, Paint::Publish, PINK), (true, Paint::Hold(CYAN), PINK), (true, Paint::Publish, CYAN)]
                    {
                        let before = preview.borrow().publication();
                        let start = Instant::now();
                        let mut served = false;
                        loop {
                            if !served && !feed.pending() {
                                repaint(cx, feed, paint, Some(full))?;
                            }
                            cx.background_executor().timer(Duration::from_millis(30)).await;
                            if let Some(accepted) = feed.receive()? {
                                served = accepted;
                                let actual = feed.size()?;
                                if actual != (expected_size.width.0 as u32, expected_size.height.0 as u32) {
                                    return Err(format!("GPUI substituted {actual:?} for {expected_size:?}").into());
                                }
                            }
                            let ready = preview.borrow_mut().poll()?;
                            let colour = if served && ready { preview.borrow().centre(feed.size()?)? } else { None };
                            if colour == Some(expected) {
                                if (preview.borrow().publication() != before) != matches!(paint, Paint::Publish) {
                                    return Err("unexpected publication across repaint".into());
                                }
                                break;
                            }
                            if start.elapsed() > TIMEOUT {
                                return Err(format!("expected {expected:?}, got {colour:?}").into());
                            }
                        }
                    }
                    let (width, height) = feed.size()?;
                    println!("GPUI {label} {width}x{height}");
                    Ok(())
                };
                verify(cx, &mut feed, &name, extent).await?;
                if bench.is_none() && mode != Mode::Mirror {
                    let resized = extent + size(px(116.), px(26.));
                    let viewport = window.update(cx, |_, window, _| {
                        let before = window.viewport_size();
                        window.resize(resized);
                        before
                    })?;
                    // Windows schedules SetWindowPos after this update.
                    let start = Instant::now();
                    while window.update(cx, |_, window, _| window.viewport_size())? == viewport {
                        if start.elapsed() > TIMEOUT {
                            return Err("GPUI viewport did not resize".into());
                        }
                        cx.background_executor().timer(Duration::from_millis(10)).await;
                    }
                    feed.resized();
                    verify(cx, &mut feed, &name, resized).await?;
                    if cloak {
                        let hwnd = window.update(cx, |_, window, _| output::cloak(window, false))??;
                        let start = Instant::now();
                        loop {
                            cx.background_executor().timer(Duration::from_millis(30)).await;
                            let shot = Shot::take(hwnd)?;
                            let colour = shot.at(shot.width / 2, shot.height / 2);
                            if colour == CYAN {
                                break;
                            }
                            if start.elapsed() > TIMEOUT {
                                return Err(format!("idle GPUI reveal: expected {CYAN:?}, got {colour:?}").into());
                            }
                        }
                    }
                    feed = window.update(cx, |_, window, _| Feed::install(window, Mode::Mirror, &preview))??;
                    verify(cx, &mut feed, "restored", resized).await?;
                }
                if let Some(sync) = bench {
                    let duration = Duration::from_secs(4);
                    preview.borrow_mut().begin(sync, duration)?;
                    let start = Instant::now();
                    let mut tick = 0;
                    loop {
                        feed.receive()?;
                        let idle = preview.borrow_mut().poll()?;
                        let elapsed = start.elapsed();
                        let now = elapsed.as_nanos() * 60 / 1_000_000_000;
                        if elapsed >= duration {
                            feed.stop();
                            if idle {
                                break;
                            }
                            if elapsed >= Duration::from_secs(6) {
                                return Err("unfinished GPUI frame".into());
                            }
                        } else if now >= tick && !feed.pending() {
                            tick = now + 1;
                            preview.borrow_mut().request()?;
                            repaint(cx, &feed, Paint::Publish, None)?;
                        }
                        cx.background_executor().timer(Duration::from_millis(1)).await;
                    }
                    println!("GPUI: {} callbacks in {} s", preview.borrow().callbacks(), duration.as_secs());
                    preview.borrow_mut().finish()?;
                }
                Ok(())
            }
            .await;
            drop(preview);
            let _ = done.send(check);
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    result.try_recv()??;
    println!("{api}: GPUI meter and unchanged published image after repaint verified");
    Ok(())
}
