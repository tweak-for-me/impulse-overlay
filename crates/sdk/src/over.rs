//! In a window over the game's.

use std::{cell::Cell, thread::sleep, time::Duration};

use overlay_window::{Game, Window};
use types::{InputEvent, Layer};
use windows::{Win32::Graphics::Direct3D11::ID3D11Device, core::PCWSTR};

use crate::{
    Event, Pick, Result, Sight,
    desk::Scene,
    serve::{Frame, Way},
};

/// A game takes seconds to open its window.
const LOOK_EVERY: Duration = Duration::from_millis(100);

pub struct Over {
    window: Window,
    /// Stays while the game is minimized: some do that to themselves without the focus, and the user works in ours.
    frame: Cell<Option<Frame>>,
    told: bool,
    picked: u32,
}

impl Over {
    pub fn open(pid: u32, alive: &dyn Fn() -> Result<bool>) -> Result<Option<Self>> {
        let game = Game::of(pid)?;
        while alive()? {
            // Its monitor tells the GPU.
            if game.window().is_some() {
                return Ok(Some(Self { window: Window::over(game, None)?, frame: Cell::new(None), told: false, picked: 0 }));
            }
            sleep(LOOK_EVERY);
        }
        Ok(None)
    }
}

impl Way for Over {
    const LOSES: bool = true;

    fn waker(&self) -> Box<dyn Fn() + Send> {
        let waker = self.window.waker();
        Box::new(move || waker.wake())
    }

    fn frame(&self) -> Result<Option<Frame>> {
        if let Some(area) = self.window.game().area() {
            self.frame.set(Some(Frame { size: (area.width, area.height), adapter: self.window.adapter() }));
        }
        Ok(self.frame.get())
    }

    fn pace(&self) {
        // A GPU that was lost is for `show` to find.
        let _ = self.window.wait_for_frame();
    }

    fn device(&mut self) -> Result<&ID3D11Device> {
        self.window.device()
    }

    fn show(&mut self, layers: &[Layer], fresh: bool) -> Result<bool> {
        self.window.show_layers(layers, fresh).map(|()| true)
    }

    fn show_world(&mut self, scene: &Scene, tell: &mut dyn FnMut(Event)) -> Result<bool> {
        if !scene.marks.is_empty() && !std::mem::replace(&mut self.told, true) {
            tell(Event::Sight(Sight::Markless));
        }
        if let Some((count, at)) = scene.pick.filter(|(count, _)| *count != self.picked) {
            self.picked = count;
            tell(Event::Picked { at, pick: Pick::Unsupported });
        }
        Ok(true)
    }

    fn take_input(&mut self, take: bool) -> Result<()> {
        self.window.take_input(take)
    }

    fn has_input(&self) -> bool {
        self.window.has_input()
    }

    fn cursor(&self, shape: PCWSTR) -> Result<()> {
        self.window.cursor(shape)
    }

    fn input(&self) -> Option<InputEvent> {
        self.window.input()
    }

    fn wait(&mut self, limit: Duration) {
        self.window.wait_for_input(limit);
    }
}
