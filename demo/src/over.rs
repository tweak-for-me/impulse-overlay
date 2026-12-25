//! The card over a running game in a window of ours, nothing in the game: F9 takes the focus and gives it back.

use std::time::{Duration, Instant};

use gpu::Sheet;
use overlay_window::{Game, GpuPriority, Window};
use windows::Win32::UI::{
    Input::KeyboardAndMouse::VK_F9,
    WindowsAndMessaging::{IDC_ARROW, IDC_SIZEALL},
};

use crate::{Result, drag::Drag, mark::pressed, picture};

/// A game may be without a window for a moment.
const GONE: Duration = Duration::from_secs(5);

pub fn run(pid: u32, time: Duration) -> Result<()> {
    let mut window = Window::over(Game::of(pid)?, None)?;
    println!("exclusive fullscreen: {:?}, F9 opens and closes", window.game().exclusive());
    // SAFETY: the device stays on this thread.
    let mut sheet = unsafe { Sheet::new(window.device()?, picture::SIZE)? };
    let mut content = picture::Card::default();
    let (started, mut key, mut drag, mut priority) = (Instant::now(), false, Drag::default(), None);
    let (mut second, mut shown) = (Instant::now(), 0);
    let mut seen = Instant::now();
    while started.elapsed() < time && seen.elapsed() < GONE {
        if window.game().window().is_some() {
            seen = Instant::now();
        }
        if pressed(VK_F9, &mut key) {
            let open = !window.has_input();
            window.take_input(open)?;
            drag.let_go();
            // Before the game's own work, or half the frames go without a new picture.
            priority = open.then(GpuPriority::realtime).transpose()?;
            println!("{}", if open { "open" } else { "closed" });
        }
        if priority.is_some() && !window.has_input() {
            priority = None;
            drag.let_go();
            println!("the focus went elsewhere");
        }
        while let Some(event) = window.input() {
            drag.take(event);
        }
        window.cursor(if drag.holds() { IDC_SIZEALL } else { IDC_ARROW })?;
        let (damage, pixels) = content.paint(started.elapsed().as_millis() as u32 / 5 + drag.turn.unsigned_abs());
        if let Some(damage) = damage {
            sheet.paint(pixels, damage)?;
        }
        window.show_layers(&[sheet.layer(drag.at)], damage.is_some())?;
        window.wait_for_frame()?;
        shown += u32::from(damage.is_some());
        if second.elapsed().as_secs() > 0 {
            println!("{shown} pictures a second, the game at {:?}", window.game().area());
            (second, shown) = (Instant::now(), 0);
        }
        window.wait_for_input(Duration::from_millis(u64::from(damage.is_none())));
    }
    Ok(())
}
