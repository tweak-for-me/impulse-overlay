//! Direct3D under Wine: its frames are drawn over in Vulkan, but their depth is found here, in the game's own Present, as on Windows.
//! Below Direct3D another thread records them, ahead of what is shown, and nobody hears of a depth that no shader reads.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, PoisonError, atomic::Ordering::Relaxed},
};

use crate::{
    draw::{Frame, Renderer, Target},
    error::Result,
    link::Link,
    process::library::wine,
    world::{World, pick},
};

static DEPTHS: Mutex<Option<Depths>> = Mutex::new(None);

struct Depths {
    link: Arc<Link>,
    world: World,
    /// It holds the game's device: only while someone waits for the depth.
    renderer: Option<Renderer>,
}

/// While the host is there.
pub(super) fn serve(link: Option<Arc<Link>>) {
    pick::apart((!wine()).then_some(false));
    *DEPTHS.lock().unwrap_or_else(PoisonError::into_inner) = link.map(|link| Depths { link, world: World::looking(), renderer: None });
}

/// Before the game's own Present of a frame that is drawn over.
pub fn look(target: &Target) {
    let Ok(mut held) = DEPTHS.try_lock() else { return };
    let Some(depths) = held.as_mut() else { return };
    let looks = matches!(catch_unwind(AssertUnwindSafe(|| depths.look(target))), Ok(Ok(())));
    pick::apart(Some(looks));
    // Without a renderer here the frame is looked at where it is shown.
    held.take_if(|_| !looks);
}

impl Depths {
    fn look(&mut self, target: &Target) -> Result<()> {
        let Some(extended) = self.link.extended() else { return Ok(()) };
        // As the host sees it: the game's own may have another size.
        let [width, height] = [&extended.block.width, &extended.block.height].map(|side| side.load(Relaxed));
        let frame = Frame { width, height, ..target.frame() };
        if !self.world.awaited(extended, [width, height]) {
            self.renderer = None;
            return Ok(());
        }
        self.renderer.take_if(|renderer| !renderer.serves(target));
        let renderer = match &mut self.renderer {
            Some(renderer) => renderer,
            none => none.insert(Renderer::new(target)?),
        };
        if renderer.ready()? && self.world.look(extended, &frame, target, renderer) {
            self.link.tell();
        }
        Ok(())
    }
}
