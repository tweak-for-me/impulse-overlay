//! The overlay's thread: shows what the app wants and hands it the input. It never waits for the app.

use std::time::Duration;

use gpu::GpuPriority;
use types::{InputEvent, Layer};
use windows::{Win32::Graphics::Direct3D11::ID3D11Device, core::PCWSTR};

use crate::{
    Cursor, Event, Result,
    desk::{Desk, Order, Scene},
    route::Route,
    sheets::Sheets,
};

/// To see whether the game still runs.
const IDLE: Duration = Duration::from_secs(1);
/// Between tries to show, twice as long each time: inside, the renderer still reads the last pictures, a frame of the game away.
const RETRY: Duration = Duration::from_millis(2);
const RETRY_AT_MOST: Duration = Duration::from_millis(64);
/// Some 2 s: a texture of another GPU, or a renderer made over and over.
const FAILURES: u32 = 36;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    pub size: (u32, u32),
    pub adapter: u64,
    /// What a `Shape` gives stands in its world.
    pub bodies: bool,
}

/// Inside the game or over it. Dropped, it gives everything back.
pub trait Way {
    /// Who loses the input lost it to a person, who went elsewhere: it is not taken again unasked.
    const LOSES: bool;

    fn waker(&self) -> Box<dyn Fn() + Send>;
    /// `None`: the game shows nothing yet.
    fn frame(&self) -> Result<Option<Frame>>;
    /// Until a new picture would be seen.
    fn pace(&self);
    /// The one `show` copies with.
    fn device(&mut self) -> Result<&ID3D11Device>;
    /// `false`: not now.
    fn show(&mut self, layers: &[Layer], fresh: bool) -> Result<bool>;
    /// The marks of `scene`, and its pick. `false`: not now.
    fn show_world(&mut self, scene: &Scene, tell: &mut dyn FnMut(Event)) -> Result<bool>;
    fn take_input(&mut self, take: bool) -> Result<()>;
    fn has_input(&self) -> bool;
    fn cursor(&self, shape: PCWSTR) -> Result<()>;
    fn input(&self) -> Option<InputEvent>;
    fn hide_from_capture(&self, _on: bool) {}
    fn hide_button(&self, _button: u8) -> Result<()> {
        Ok(())
    }
    /// Less than `limit` on input or by the waker.
    fn wait(&mut self, limit: Duration);
}

/// Until `alive` ends it.
pub fn serve<W: Way>(mut way: W, desk: &Desk, alive: impl Fn() -> Result<bool>, mut tell: impl FnMut(Event)) -> Result<()> {
    desk.wake_by(way.waker());
    let (mut order, mut sheets, mut route) = (Order::default(), Sheets::default(), Route::default());
    let (mut frame, mut hurried, mut cursor) = (None, None, None);
    let (mut owed, mut failures, mut retry) = (false, 0, RETRY);
    let (mut asked, mut held, mut hidden, mut button) = (None, false, false, 0);
    while alive()? {
        loop {
            // First the event, then whose it is: it came once the input was ours.
            let event = way.input();
            if way.has_input() != held {
                held = !held;
                (route, cursor) = (Route::default(), None);
                if let Some(ask) = asked.filter(|_| W::LOSES && !held) {
                    desk.lose(ask);
                }
                tell(Event::Interactive(held));
            }
            match event {
                Some(event) if held => route.send(event, &order.layers, &mut tell),
                Some(_) => {}
                None => break,
            }
        }
        if desk.changed() {
            way.pace();
            order = desk.order();
            owed |= order.fresh;
            order.told.drain(..).for_each(&mut tell);
            if order.hidden != hidden {
                hidden = order.hidden;
                way.hide_from_capture(hidden);
            }
            if order.button != button {
                button = order.button;
                way.hide_button(button)?;
            }
        }
        // Beside a busy game the panes it is played under wait for their turn, a user who works in one does not.
        if order.ask.is_some() != hurried.is_some() {
            hurried = order.ask.map(|_| GpuPriority::realtime());
        }
        let mut limit = IDLE;
        if let Some(now) = way.frame()? {
            if frame != Some(now) {
                frame = Some(now);
                desk.framed(now.size, now.bodies);
                tell(Event::Frame { size: now.size, adapter: now.adapter });
            }
            // Before the copy, which may wait for the GPU.
            if asked.is_some() && order.ask.is_none() {
                asked = None;
                way.take_input(false)?;
            }
            let shown = sheets.layers(|| way.device(), &order.layers).and_then(|layers| way.show(&layers, owed));
            match shown.and_then(|shown| Ok(way.show_world(&order.scene, &mut tell)? && shown)) {
                Ok(shown) => (owed, failures) = (!shown, 0),
                Err(error) if failures == FAILURES => return Err(error),
                Err(_) => (sheets, owed, failures) = (Sheets::default(), true, failures + 1),
            }
            // Painted once.
            order.layers.iter_mut().for_each(|layer| layer.damage = None);
            if owed {
                limit = retry;
                retry = (retry * 2).min(RETRY_AT_MOST);
            } else {
                retry = RETRY;
                // Never before its layer is up.
                if order.ask != asked {
                    asked = order.ask;
                    if let Some(ask) = asked
                        && way.take_input(true).is_err()
                    {
                        desk.lose(ask);
                        tell(Event::Interactive(false));
                    }
                    // Told before a message comes: the user may go elsewhere at once.
                    continue;
                }
            }
            let shape = shape(&order, &route);
            if held && cursor != shape {
                cursor = shape;
                way.cursor(PCWSTR(shape.unwrap_or_default() as usize as _))?;
            }
        }
        way.wait(limit);
    }
    Ok(())
}

/// Of the layer under the mouse, else of the front one.
fn shape(order: &Order, route: &Route) -> Option<Cursor> {
    let mut layers = order.layers.iter().rev().filter(|layer| layer.input);
    let front = layers.clone().next();
    layers.find(|layer| Some(layer.key) == route.over).or(front).map(|layer| layer.cursor)
}
