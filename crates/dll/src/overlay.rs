//! One Present of the game: the host's last whole frame goes over it.

#[cfg(feature = "depth")]
mod depths;
mod owner;
mod ui;
mod window;

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicIsize, Ordering},
    },
    time::Instant,
};

use protocol::{Api, Block, Status};
#[cfg(feature = "world")]
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{GA_ROOT, GetAncestor},
};

#[cfg(feature = "world")]
use crate::world::asked;
use crate::{
    draw::{Frame, Home, Renderer, Scene, Source, Target},
    error::Result,
    input,
    link::{Attach, Link},
};
#[cfg(feature = "depth")]
pub use depths::look;
use owner::{Owner, Rank};
use ui::Ui;
use window::Guess;

/// All a Present costs without a host.
static CONNECTED: AtomicBool = AtomicBool::new(false);
/// The one drawn into.
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static OVERLAY: Mutex<Option<Overlay>> = Mutex::new(None);

struct Overlay {
    // Before the link: a renderer opened by its block's names goes first.
    renderer: Option<Renderer>,
    link: Arc<Link>,
    owner: Owner,
    guess: Guess,
    scene: Scene,
    ui: Ui,
    #[cfg(feature = "world")]
    world: crate::world::World,
    errors: u32,
}

/// Until the host exits.
pub fn serve(link: Link, attach: &Attach, graphics: impl Fn(&Arc<Link>, isize)) {
    let link = Arc::new(link);
    WINDOW.store(0, Ordering::Release);
    #[cfg(feature = "world")]
    asked::reset();
    let features = if cfg!(feature = "world") { Block::WORLD } else { 0 };
    #[cfg(feature = "depth")]
    let features = features | if link.extended().is_some() { Block::DEPTH } else { 0 };
    link.block().features.store(features, Ordering::Relaxed);
    link.block().header.status.store(Status::Hooked as u32, Ordering::Release);
    *OVERLAY.lock().unwrap_or_else(PoisonError::into_inner) = Some(Overlay {
        renderer: None,
        link: link.clone(),
        owner: Owner::default(),
        guess: Guess::default(),
        scene: Scene::default(),
        ui: Ui::default(),
        #[cfg(feature = "world")]
        world: Default::default(),
        errors: 0,
    });
    #[cfg(feature = "depth")]
    depths::serve(Some(link.clone()));
    CONNECTED.store(true, Ordering::Release);
    let window = || WINDOW.load(Ordering::Acquire);
    graphics(&link, window());
    input::serve(&link, attach, window, || {
        leave(|renderer| renderer.lost());
        graphics(&link, window());
    });
    CONNECTED.store(false, Ordering::Release);
    #[cfg(feature = "depth")]
    depths::serve(None);
    OVERLAY.lock().unwrap_or_else(PoisonError::into_inner).take();
}

pub fn connected() -> bool {
    CONNECTED.load(Ordering::Relaxed)
}

/// Whether a frame of `window` may be the one drawn into. Of a swap chain older than us it is a guess, and may be none.
#[cfg(feature = "world")]
pub fn over(window: HWND) -> bool {
    let ours = HWND(WINDOW.load(Ordering::Acquire) as *mut _);
    // SAFETY: a plain query.
    let root = |window| unsafe { GetAncestor(window, GA_ROOT) };
    window == ours || window.is_invalid() || ours.is_invalid() || root(window) == root(ours)
}

/// Before the game destroys what is drawn with or into: waits for a frame under way. `goes`: the renderer too.
pub fn leave(goes: impl FnOnce(&mut Renderer) -> bool) {
    if let Some(overlay) = OVERLAY.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
        overlay.renderer.take_if(goes);
    }
}

/// The game has another swap chain instead.
pub fn retire(source: Source) {
    #[cfg(feature = "world")]
    asked::retire(source);
    if let Some(overlay) = OVERLAY.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
        overlay.owner.forget(source);
    }
}

/// Never waits for another thread and never lets a panic into the game.
pub fn draw(target: &Target) {
    let Ok(mut overlay) = OVERLAY.try_lock() else {
        #[cfg(feature = "world")]
        asked::next(target.frame().source, false);
        return;
    };
    let Some(overlay) = overlay.as_mut() else { return };
    if let Err(panic) = catch_unwind(AssertUnwindSafe(|| overlay.present(target))) {
        CONNECTED.store(false, Ordering::Release);
        let text = panic.downcast_ref::<String>().map(String::as_str).or_else(|| panic.downcast_ref::<&str>().copied());
        overlay.link.fail(&format!("panic: {}", text.unwrap_or("?")));
    }
}

impl Overlay {
    /// A lost device comes back with the game's next one; the same error over and over does not.
    const MAX_ERRORS: u32 = 10;

    fn present(&mut self, target: &Target) {
        let phase = self.link.block().timings.phase();
        let (started, frame) = (Instant::now(), target.frame());
        // Before the choice: two windows that are both unknown would pass for one.
        let window = if frame.window.is_invalid() { self.guess.of((frame.width, frame.height)) } else { frame.window };
        if !self.owner.takes(frame.source, window, Rank::of(&frame), started) {
            return;
        }
        #[cfg(feature = "world")]
        asked::next(frame.source, true);
        WINDOW.store(window.0 as isize, Ordering::Release);
        let result = self.try_present(target, &frame);
        let (block, took) = (self.link.block(), started.elapsed().as_nanos() as u64);
        if phase != 0 && !self.renderer.as_ref().is_some_and(Renderer::coming) {
            let api = block.api.load(Ordering::Relaxed) as u8;
            let drawn = matches!(result, Ok(true));
            let mut sample = protocol::Sample { phase, api, drawn, ns: took, ..Default::default() };
            // SAFETY: a local counter in the same clock domain as the host.
            let _ = unsafe { windows::Win32::System::Performance::QueryPerformanceCounter(&mut sample.at) };
            if drawn && let Some(ui) = self.renderer.as_ref().and_then(Renderer::publication) {
                sample.ui = ui;
                sample.layout = self.ui.revision;
            }
            block.timings.record(sample);
        }
        block.presents.fetch_add(1, Ordering::Relaxed);
        block.worst_ns.fetch_max(took, Ordering::Relaxed);
        match result {
            Ok(false) => {}
            Ok(true) => {
                self.errors = 0;
                block.cost_ns.fetch_add(took, Ordering::Relaxed);
                block.drawn.fetch_add(1, Ordering::Release);
            }
            Err(error) => {
                // A failed Vulkan renderer is polled until its earlier submissions finish.
                self.renderer.take_if(|renderer| !renderer.busy());
                self.errors += 1;
                block.header.note.write(&format!("draw: {error}"));
                if self.errors == Self::MAX_ERRORS {
                    CONNECTED.store(false, Ordering::Release);
                    self.link.fail(&format!("draw: {error}"));
                }
            }
        }
    }

    /// False when there is nothing to draw, or not yet.
    fn try_present(&mut self, target: &Target, frame: &Frame) -> Result<bool> {
        let block = self.link.block();
        if let Some(renderer) = &self.renderer
            && !renderer.serves(target)
        {
            if renderer.busy() {
                return Ok(false);
            }
            self.renderer = None;
        }
        let replaced = self.renderer.is_none();
        let renderer = match &mut self.renderer {
            Some(renderer) => renderer,
            none => none.insert(Renderer::new(target)?),
        };
        let known = [&block.width, &block.height, &block.format].map(|cell| cell.load(Ordering::Relaxed));
        if replaced || [frame.width, frame.height, frame.format] != known {
            tell(block, frame, renderer.home(target)?, replaced);
            self.link.tell();
        }
        if !renderer.ready()? {
            return Ok(false);
        }
        let Some(api) = Api::from_id(block.api.load(Ordering::Relaxed)) else { return Ok(false) };
        let size = [frame.width as f32, frame.height as f32];
        self.scene.clear(block);
        #[cfg(feature = "depth")]
        let extended = self.link.extended();
        #[cfg(feature = "depth")]
        if let Some(extended) = extended {
            self.world.aim(&extended.aiming, [frame.width, frame.height]);
        }
        // Marks below, the UI above.
        #[cfg(feature = "world")]
        self.world.show(block, api, size, &mut self.scene);
        #[cfg(feature = "depth")]
        if extended.is_some_and(|extended| self.world.look(extended, frame, target, renderer)) {
            self.link.tell();
        }
        if !input::silent() {
            self.ui.show(block, api, size, &mut self.scene);
        }
        renderer.draw(target, &mut self.scene, block)
    }
}

/// The host learns what the game draws with. `replaced`: by a new renderer.
fn tell(block: &Block, frame: &Frame, Home { api, adapter, copies }: Home, replaced: bool) {
    block.set_vulkan_copy_limit(copies.0, copies.1);
    block.adapter.store(adapter, Ordering::Relaxed);
    block.api.store(api as u32, Ordering::Release);
    block.width.store(frame.width, Ordering::Relaxed);
    block.height.store(frame.height, Ordering::Relaxed);
    block.format.store(frame.format, Ordering::Relaxed);
    if replaced {
        block.generation.fetch_add(1, Ordering::Release);
    }
    block.header.status.store(Status::Ready as u32, Ordering::Release);
}
