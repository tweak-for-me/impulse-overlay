use std::{
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    thread,
};

use types::Error;
use windows::{
    Win32::{
        Foundation::{ERROR_INVALID_PARAMETER, HANDLE, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    },
    core::Owned,
};

#[cfg(feature = "inside")]
use crate::inside::{Dll, Inside};
#[cfg(feature = "over")]
use crate::over::Over;
use crate::{
    Cursor, Event, Path, Picture, Result, Start, World,
    desk::{Desk, Key},
    serve::{Way, serve},
};

/// Shows its layers until it is dropped, and gives everything back then. No call waits, and any thread may make it.
pub struct Overlay {
    desk: Arc<Desk>,
    pid: u32,
}

/// One picture of an overlay, the latest wins. Dropped, it is gone.
#[must_use = "a layer that is dropped is gone"]
pub struct Layer {
    desk: Arc<Desk>,
    key: Key,
}

impl Overlay {
    /// In the game's own frames, which the game keeps its focus for. One at a time for a game, of whatever app.
    #[cfg(feature = "inside")]
    pub fn inside(pid: u32, dll: Dll, on_event: impl FnMut(Event) + Send + 'static) -> io::Result<Self> {
        Self::open(pid, on_event, move |alive| Inside::open(pid, dll, alive))
    }

    /// In a window over the game's largest one: not seen in exclusive fullscreen, and `interactive` takes the focus.
    #[cfg(feature = "over")]
    pub fn over(pid: u32, on_event: impl FnMut(Event) + Send + 'static) -> io::Result<Self> {
        Self::open(pid, on_event, move |alive| Over::open(pid, alive))
    }

    /// `open`: `None` once `alive` says no.
    fn open<W: Way>(
        pid: u32,
        mut on_event: impl FnMut(Event) + Send + 'static,
        open: impl FnOnce(&dyn Fn() -> Result<bool>) -> Result<Option<W>> + Send + 'static,
    ) -> io::Result<Self> {
        let desk = Arc::new(Desk::default());
        let run = move |desk: &Desk, tell: &mut dyn FnMut(Event)| {
            let game = process(pid)?;
            let alive = || {
                // SAFETY: the handle is ours.
                let ended = game.as_ref().is_some_and(|game| unsafe { WaitForSingleObject(**game, 0) } == WAIT_OBJECT_0);
                if ended { Err(Error::Gone.into()) } else { Ok(!desk.closed()) }
            };
            match open(&alive)? {
                Some(way) => serve(way, desk, alive, tell),
                None => Ok(()),
            }
        };
        let ours = desk.clone();
        thread::Builder::new().name("overlay".into()).spawn(move || {
            // Without an end the app would wait for good.
            let ended =
                catch_unwind(AssertUnwindSafe(|| run(&ours, &mut on_event))).unwrap_or_else(|_| Err("a panic on its thread".into()));
            // Ends its world.
            ours.close();
            on_event(Event::Closed(ended.map_err(Error::from)));
        })?;
        Ok(Self { desk, pid })
    }

    /// A new layer over those of a lower and the same `order`, by which its input comes. It shows nothing yet.
    pub fn layer(&self, order: i32) -> Layer {
        Layer { desk: self.desk.clone(), key: self.desk.add(order) }
    }

    /// Asks for the mouse and the keyboard for its layers, inside for pads too, or gives them back: `Event::Interactive` answers.
    /// They stay the game's while no layer that wants input shows.
    pub fn interactive(&self, on: bool) {
        self.desk.interact(on);
    }

    /// Whether recordings and shares of the screen go without it: only over the game, inside it is a part of the game's picture.
    pub fn hide_from_capture(&self, on: bool) {
        self.desk.hide_from_capture(on);
    }

    /// Keeps a mouse button, by its virtual key, out of the game's raw input until 0. A low-level hook of the app's, which takes its
    /// messages, cannot. Only inside the game.
    pub fn hide_button(&self, button: u8) {
        self.desk.hide_button(button);
    }

    /// Looks for the game's camera, by the ways `known` from the time before: they ask little and go on in menus too. A search of the
    /// game's memory begins on `start`. `Event::Sight` tells how it goes. Inside,
    /// marks need a DLL built with `world` and picks one with `depth`. Over the game marks may be a frame or two off a camera that
    /// turns, and nothing can be picked. A new one takes the place of the one before.
    pub fn world(&self, known: Vec<Path>, start: Start) -> io::Result<World> {
        World::open(self.pid, self.desk.clone(), known, start)
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.desk.close();
    }
}

impl Layer {
    /// New pixels with their place, seen together.
    ///
    /// # Panics
    /// Without four bytes for each pixel of `Pixels`.
    pub fn show(&self, at: [i32; 2], picture: impl Into<Picture>) {
        let picture = picture.into();
        let (width, height) = picture.size();
        if let Picture::Pixels(pixels) = &picture {
            assert_eq!(pixels.bgra.len(), width as usize * height as usize * 4, "the bytes of {width}x{height} pixels");
        }
        // An app's layout may leave it no place.
        let picture = (width > 0 && height > 0).then_some(picture);
        self.desk.wish(self.key, true, |wish| wish.show(at, picture));
    }

    /// Moves it. Nothing is copied for that.
    pub fn place(&self, at: [i32; 2]) {
        self.desk.wish(self.key, false, |wish| wish.at = at);
    }

    pub fn hide(&self) {
        self.desk.wish(self.key, false, |wish| wish.show(wish.at, None));
    }

    /// Whether it gets input while the overlay is interactive. At first it does.
    pub fn input(&self, on: bool) {
        self.desk.wish(self.key, false, |wish| wish.input = on);
    }

    /// For the mouse over it.
    pub fn cursor(&self, cursor: Cursor) {
        self.desk.wish(self.key, false, |wish| wish.cursor = cursor);
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        self.desk.remove(self.key);
    }
}

/// Only to know its end. `None`: Windows does not let us.
fn process(pid: u32) -> Result<Option<Owned<HANDLE>>> {
    // SAFETY: the handle is new and ours.
    match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid).map(|process| Owned::new(process)) } {
        Ok(process) => Ok(Some(process)),
        Err(error) if error.code() == ERROR_INVALID_PARAMETER.to_hresult() => Err(Error::Gone.into()),
        Err(_) => Ok(None),
    }
}
