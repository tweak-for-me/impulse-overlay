//! The input by hand: F9 takes it and gives it back, the card goes where it is dragged, the wheel makes its square run.

use std::time::{Duration, Instant};

use overlay_host::InputEvent;
use windows::Win32::UI::{
    Input::{
        KeyboardAndMouse::VK_F9,
        XboxController::{XINPUT_STATE, XInputGetState},
    },
    WindowsAndMessaging::{IDC_ARROW, IDC_SIZEALL, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL},
};

use crate::{Report, Result, mark::pressed, picture};

const FRAME: Duration = Duration::from_millis(16);

/// Where the card is, and what the mouse does with it.
#[derive(Default)]
pub struct Drag {
    pub at: [i32; 2],
    grip: Option<[i32; 2]>,
    /// Of the wheel.
    pub turn: i32,
}

impl Drag {
    pub fn let_go(&mut self) {
        self.grip = None;
    }

    pub fn holds(&self) -> bool {
        self.grip.is_some()
    }

    pub fn take(&mut self, event: InputEvent) {
        let (InputEvent { message, wparam, .. }, point) = (event, event.point());
        match message {
            WM_LBUTTONDOWN => {
                let from = [point[0] - self.at[0], point[1] - self.at[1]];
                let (width, height) = picture::SIZE;
                let inside = (0..width as i32).contains(&from[0]) && (0..height as i32).contains(&from[1]);
                self.grip = inside.then_some(from);
                println!("press at {point:?}{}", if inside { ", on the card" } else { "" });
            }
            WM_LBUTTONUP => self.grip = None,
            WM_MOUSEMOVE => {
                self.grip = self.grip.filter(|_| wparam & 1 != 0);
                if let Some(from) = self.grip {
                    self.at = [point[0] - from[0], point[1] - from[1]];
                }
            }
            WM_MOUSEWHEEL => self.turn += (wparam >> 16) as i16 as i32 / 12,
            WM_KEYDOWN => println!("key {wparam:x}"),
            _ => {}
        }
    }
}

pub fn run(pid: u32, time: Duration, pads: bool) -> Result<()> {
    let mut host = crate::host::attach(pid)?;
    println!("{:?}", host.wait_until_ready(Duration::from_secs(15))?);
    let size @ (width, height) = picture::SIZE;
    let (started, mut report) = (Instant::now(), Report::new(&host));
    let (mut open, mut key) = (false, false);
    let mut content = picture::Card::default();
    let (across, down) = host.size();
    let mut drag = Drag { at: [(across as i32 - width as i32) / 2, (down as i32 - height as i32) / 2], ..Drag::default() };
    while started.elapsed() < time {
        if pressed(VK_F9, &mut key) {
            open = !open;
            drag.let_go();
            host.take_devices(open, pads)?;
            println!("{}", if open { "open" } else { "closed" });
        }
        host.beat();
        host.wait_for_input(FRAME);
        while let Some(event) = host.input() {
            drag.take(event);
        }
        if pads && host.has_input() {
            let mut state = XINPUT_STATE::default();
            // SAFETY: a plain query for the first controller.
            if unsafe { XInputGetState(0, &mut state) } == 0 {
                let (across, down) = host.size();
                let [x, y] = drag.at;
                drag.at = [
                    (x + i32::from(state.Gamepad.sThumbLX) / 8192).clamp(0, across.saturating_sub(width) as i32),
                    (y - i32::from(state.Gamepad.sThumbLY) / 8192).clamp(0, down.saturating_sub(height) as i32),
                ];
            }
        }
        host.cursor(if drag.holds() { IDC_SIZEALL } else { IDC_ARROW })?;
        host.place(drag.at[0], drag.at[1]);
        let (damage, pixels) = content.paint(drag.turn.unsigned_abs());
        host.update(size, damage, pixels)?;
        report.tick(&host);
    }
    Ok(())
}
