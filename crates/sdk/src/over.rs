//! In a window over the game's.

use std::{cell::Cell, mem, sync::Arc, thread::sleep, time::Duration};

use overlay_window::{Atlas, Game, Place, Window, place};
use types::{InputEvent, Layer};
use windows::{Win32::Graphics::Direct3D11::ID3D11Device, core::PCWSTR};

use crate::{
    Event, Mark, Pick, Pixels, Result,
    desk::Scene,
    serve::{Frame, Way},
    world::View,
};

/// A game takes seconds to open its window.
const LOOK_EVERY: Duration = Duration::from_millis(100);
/// A camera that stands may turn with the next frame.
const STILL: Duration = Duration::from_millis(4);

pub struct Over {
    window: Window,
    /// Stays while the game is minimized: some do that to themselves without the focus, and the user works in ours.
    frame: Cell<Option<Frame>>,
    picked: u32,
    /// The window has it.
    atlas: Option<Arc<Pixels>>,
    marks: Marks,
}

enum Marks {
    None,
    Still,
    /// With a commit under way.
    Moved,
}

impl Over {
    pub fn open(pid: u32, alive: &dyn Fn() -> Result<bool>) -> Result<Option<Self>> {
        let game = Game::of(pid)?;
        while alive()? {
            // Its monitor tells the GPU.
            if game.window().is_some() {
                return Ok(Some(Self {
                    window: Window::over(game, None)?,
                    frame: Cell::new(None),
                    picked: 0,
                    atlas: None,
                    marks: Marks::None,
                }));
            }
            sleep(LOOK_EVERY);
        }
        Ok(None)
    }
}

fn places(scene: &Scene, size: (u32, u32)) -> Vec<Place> {
    let view = scene.memory.as_ref().zip(scene.lens).and_then(|(memory, lens)| View::by(memory, lens, size));
    let Some(view) = view else { return Vec::new() };
    let place = |&Mark { at, sprite, .. }: &Mark| {
        let pixel = view.pixel(at)?;
        // Not of one far beyond the frame, as beside the camera.
        let near = |at: f32, side: u32| (-(side as f32)..2. * side as f32).contains(&at);
        (near(pixel[0], size.0) && near(pixel[1], size.1)).then_some((pixel, sprite))
    };
    scene.marks.iter().filter_map(place).collect()
}

impl Way for Over {
    const LOSES: bool = true;

    fn waker(&self) -> Box<dyn Fn() + Send> {
        let waker = self.window.waker();
        Box::new(move || waker.wake())
    }

    fn frame(&self) -> Result<Option<Frame>> {
        if let Some(area) = self.window.game().area() {
            self.frame.set(Some(Frame { size: (area.width, area.height), adapter: self.window.adapter(), bodies: false }));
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
        if let Some((count, at)) = scene.pick.filter(|(count, _)| *count != self.picked) {
            self.picked = count;
            tell(Event::Picked { at, pick: Pick::Unsupported });
        }
        // Unlike the layers they mean nothing without the game's picture.
        let frame = self.frame.get().filter(|_| !scene.marks.is_empty() && self.window.game().area().is_some());
        let Some((atlas, Frame { size, .. })) = scene.atlas.as_ref().zip(frame) else {
            self.marks = Marks::None;
            return self.window.show_marks(None).map(|_| true);
        };
        let places = places(scene, size);
        let damage = atlas.differs(self.atlas.as_deref());
        let moved = self.window.show_marks(Some((Atlas { size: atlas.size, bgra: &atlas.bgra, damage }, &places)))?;
        self.atlas = Some(atlas.clone());
        self.marks = if moved { Marks::Moved } else { Marks::Still };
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

    fn hide_from_capture(&self, on: bool) {
        place::hide_from_capture(self.window.handle(), on);
    }

    fn wait(&mut self, limit: Duration) {
        // Taken: after a failure the next try is `limit` away.
        let limit = match mem::replace(&mut self.marks, Marks::None) {
            Marks::None => limit,
            Marks::Still => limit.min(STILL),
            // The next picture goes with the compositor's next frame.
            Marks::Moved => {
                self.pace();
                Duration::ZERO
            }
        };
        self.window.wait_for_input(limit);
    }
}
