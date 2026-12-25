//! Layers in a window of ours over a stand-in that resizes itself: their pixels, their places, and that it follows. Behind the
//! user's windows, as the stand-in is.

use std::time::{Duration, Instant};

use gpu::Sheet;
use overlay_window::{Game, Layer, Rect, Window};
use windows::{
    Win32::{
        Foundation::{HWND, POINT, RECT},
        Graphics::{
            Dxgi::{DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3},
            Gdi::ClientToScreen,
        },
        UI::WindowsAndMessaging::{GetClientRect, IsWindowVisible},
    },
    core::Interface,
};

use super::{Running, find, until};
use crate::{Result, built, game, shot::Shot};

const LIMIT: Duration = Duration::from_secs(5);
const LARGE: (u32, u32) = (200, 100);
const SMALL: (u32, u32) = (40, 30);
/// 16 MB
const HUGE: (u32, u32) = (2048, 2048);
/// Blue, green, red: opaque, so premultiplied.
const RED: [u8; 3] = [0, 0, 255];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [255, 0, 0];
const NOTHING: [u8; 3] = [0; 3];

fn sheet(window: &Window, size: (u32, u32)) -> Result<Sheet> {
    // SAFETY: the device is the sheet's alone.
    unsafe { Sheet::apart(&gpu::d3d11(window.adapter())?, size) }
}

fn fill(sheet: &mut Sheet, [blue, green, red]: [u8; 3]) -> Result<()> {
    let size = sheet.size();
    sheet.paint(&[blue, green, red, 255].repeat((size.0 * size.1) as usize), Rect::full(size))
}

pub fn run() -> Result<()> {
    let mut stand = Running(built::game()?.args(["d3d11", "8"]).spawn()?);
    let pid = stand.0.id();
    let main = until(LIMIT, "the game's window", || find(&game::title(pid)))?;
    let mut window = Window::over(Game::of(pid)?, None)?;
    // Its small window opens first.
    until(LIMIT, "the game's largest window", || {
        window.wait_for_input(Duration::ZERO);
        (window.game().window() == Some(main)).then_some(())
    })?;
    let (mut large, mut small) = (sheet(&window, LARGE)?, sheet(&window, SMALL)?);
    fill(&mut large, RED)?;
    fill(&mut small, GREEN)?;
    if shows(&window) {
        return Err("a window without layers".into());
    }

    // Back to front.
    window.show_layers(&[large.layer([20, 30]), small.layer([50, 60])], true)?;
    see(&window, "two layers", &[([20, 30], RED), ([219, 129], RED), ([50, 60], GREEN), ([89, 89], GREEN), ([19, 30], NOTHING)])?;
    follows(&mut window, main)?;
    window.show_layers(&[small.layer([50, 60]), large.layer([20, 30])], false)?;
    see(&window, "another order", &[([50, 60], RED), ([20, 30], RED)])?;
    window.show_layers(&[large.layer([0, 0]), small.layer([300, 200])], false)?;
    see(&window, "a move", &[([0, 0], RED), ([199, 99], RED), ([200, 100], NOTHING), ([300, 200], GREEN), ([50, 60], RED)])?;
    window.show_layers(&[small.layer([0, 0]), small.layer([90, 0])], false)?;
    see(&window, "one texture in two places", &[([0, 0], GREEN), ([39, 29], GREEN), ([90, 0], GREEN), ([60, 0], NOTHING)])?;
    fill(&mut small, BLUE)?;
    window.show_layers(&[large.layer([0, 0]), small.layer([300, 200])], false)?;
    see(&window, "a place without the new pixels", &[([0, 0], RED), ([300, 200], GREEN)])?;
    window.show_layers(&[large.layer([0, 0]), small.layer([300, 200])], true)?;
    see(&window, "new pixels", &[([0, 0], RED), ([300, 200], BLUE), ([339, 229], BLUE)])?;
    let gone = Layer { ready: None, texture: overlay_window::Shared { handle: 0xBAD, width: 8, height: 8 }, at: [0; 2] };
    if window.show_layers(&[gone], true).is_ok() {
        return Err("a texture that is not there".into());
    }
    see(&window, "the last picture after an error", &[([0, 0], RED), ([300, 200], BLUE)])?;
    window.show_layers(&[small.layer([300, 200])], false)?;
    see(&window, "one layer less", &[([0, 0], NOTHING), ([300, 200], BLUE)])?;

    let mut huge = sheet(&window, HUGE)?;
    fill(&mut huge, RED)?;
    let before = memory(window.adapter())?;
    window.show_layers(&[small.layer([300, 200]), huge.layer([0, 0])], false)?;
    see(&window, "a huge layer", &[([0, 0], RED), ([300, 200], RED)])?;
    window.show_layers(&[small.layer([300, 200])], false)?;
    until(LIMIT, "the memory of a layer that went", || (memory(window.adapter()).ok()? < before + (1 << 22)).then_some(()))?;

    on_a_device_of_the_app(pid, window.adapter())?;

    window.show_layers(&[], false)?;
    if shows(&window) {
        return Err("a window without layers".into());
    }
    window.show_layers(&[large.layer([5, 5])], false)?;
    see(&window, "layers again", &[([5, 5], RED), ([4, 5], NOTHING)])?;
    // Both sizes of the stand-in.
    for _ in 0..2 {
        let before = window.game().area();
        let started = Instant::now();
        while window.game().area() == before {
            if started.elapsed() > LIMIT {
                return Err("the game's window stays".into());
            }
            window.wait_for_input(LIMIT);
        }
        follows(&mut window, main)?;
    }
    drop(stand.0.kill());
    let started = Instant::now();
    while window.game().window().is_some() || shows(&window) {
        if started.elapsed() > LIMIT {
            return Err("it stays without the game".into());
        }
        window.wait_for_input(LIMIT);
    }
    println!("over: ok");
    Ok(())
}

/// For an app with a loop of its own: `follow` in place of a wait, and no fence.
fn on_a_device_of_the_app(pid: u32, adapter: u64) -> Result<()> {
    let device = gpu::d3d11(adapter)?;
    let mut window = Window::on(Game::of(pid)?, &device)?;
    // SAFETY: the device is this thread's.
    let mut sheet = unsafe { Sheet::new(&device, SMALL)? };
    if window.follow().is_some() {
        return Err("a window without layers wants to be called".into());
    }
    for color in [RED, BLUE] {
        fill(&mut sheet, color)?;
        let layer = Layer { ready: None, ..sheet.layer([10, 20]) };
        window.show_layers(&[layer], true)?;
        see(&window, "a layer of the app's device", &[([10, 20], color), ([49, 49], color), ([50, 50], NOTHING)])?;
    }
    window.follow().map(drop).ok_or_else(|| "a window with a layer wants no call".into())
}

/// What this process takes on the GPU, in bytes.
fn memory(adapter: u64) -> Result<u64> {
    let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    // SAFETY: a local output.
    unsafe {
        gpu::adapter(adapter)?.cast::<IDXGIAdapter3>()?.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)?;
    }
    Ok(info.CurrentUsage)
}

fn shows(window: &Window) -> bool {
    // SAFETY: a plain query.
    unsafe { IsWindowVisible(window.handle()) }.as_bool()
}

/// The compositor takes a commit with its next frame.
fn see(window: &Window, what: &str, expected: &[([i32; 2], [u8; 3])]) -> Result<()> {
    let mut last = Vec::new();
    until(Duration::from_secs(2), what, || {
        let shot = Shot::take(window.handle()).ok()?;
        last = expected.iter().map(|&([x, y], _)| shot.at(x, y)).collect();
        expected.iter().zip(&last).all(|((_, expected), seen)| expected == seen).then_some(())
    })
    .map_err(|error| format!("{error}, {last:?}").into())
}

/// Ours lies over the game's frame to the pixel.
fn follows(window: &mut Window, game: HWND) -> Result<()> {
    let place = |window| {
        let (mut size, mut at) = (RECT::default(), POINT::default());
        // SAFETY: local outputs.
        unsafe {
            GetClientRect(window, &mut size).ok()?;
            ClientToScreen(window, &mut at).ok().ok()?;
        }
        Some((at.x, at.y, size.right, size.bottom))
    };
    window.wait_for_input(Duration::ZERO);
    let (ours, theirs) = (place(window.handle()), place(game));
    if ours != theirs {
        return Err(format!("ours at {ours:?}, the game at {theirs:?}").into());
    }
    Ok(())
}
