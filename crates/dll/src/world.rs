//! Marks on points of the game's world, seen by the camera of the very frame they go over.

pub mod asked;
mod eye;
#[cfg(feature = "depth")]
pub mod pick;
mod places;
#[cfg(feature = "depth")]
mod relief;
#[cfg(feature = "depth")]
mod ring;
#[cfg(test)]
mod tests;

use std::sync::atomic::Ordering::Relaxed;

use protocol::{Api, Block, Sprite, WorldCopy};

use crate::{
    draw::{ATLAS, Quad, Scene},
    process::library::wine,
};
use eye::Eye;
use places::Places;

#[derive(Default)]
pub struct World {
    copy: WorldCopy,
    version: u32,
    eye: Eye,
    places: Places,
    #[cfg(feature = "depth")]
    picking: Option<pick::Picking>,
    /// Frames shown while another could have looked.
    #[cfg(feature = "depth")]
    unheard: usize,
    /// The app's aim, and which one it is.
    #[cfg(feature = "depth")]
    aim: (u64, Option<protocol::Aim>),
    #[cfg(feature = "depth")]
    ring: ring::Ring,
}

impl World {
    /// Once per frame. `size`: of the frame.
    #[cfg(feature = "depth")]
    pub fn aim(&mut self, aiming: &protocol::Aiming, size: [u32; 2]) {
        let (known, aim) = &mut self.aim;
        aiming.read(known, aim);
        // The app may not know the frame's new size yet.
        self.ring.aim(aim.filter(|aim| (0..2).all(|i| u32::from(aim.at[i]) < size[i])));
    }

    /// Once per frame. `size`: of the frame.
    pub fn show(&mut self, block: &Block, api: Api, size: [f32; 2], scene: &mut Scene) {
        block.world.read(&mut self.version, &mut self.copy);
        let world = &self.copy;
        asked::follow(if api == Api::Vulkan && wine() { world.matrix } else { 0 });
        #[cfg(feature = "depth")]
        let aimed = self.ring.aimed().is_some();
        #[cfg(not(feature = "depth"))]
        let aimed = false;
        #[cfg(feature = "depth")]
        pick::found(&mut self.ring);
        let clip = self.eye.see(world, size[0] / size[1], aimed || !world.marks.is_empty());
        self.places.see(world);
        let mut shown = 0;
        if let (Some(clip), Some(picture)) = (clip, block.atlas.picture().filter(|picture| picture.serves(api))) {
            let atlas = [picture.width as f32, picture.height as f32];
            let quad = |Sprite { corner, size: extent, anchor }: Sprite, [x, y]: [f32; 2]| {
                let ([corner, extent], anchor) = ([corner, extent].map(|pair| pair.map(f32::from)), anchor.map(f32::from));
                Quad::seen([x - anchor[0], y - anchor[1]], extent, size, corner, atlas)
            };
            let marks = world.marks.iter().enumerate().filter_map(|(index, mark)| {
                let [x, y] = clip.screen(self.places.of(index, mark, world.from_lag)?, world.flip)?;
                quad(mark.sprite, [x * size[0], y * size[1]])
            });
            let quads = marks.inspect(|_| shown += 1);
            #[cfg(feature = "depth")]
            let quads = quads.chain(self.ring.sprites(clip, world.flip, size).into_iter().filter_map(|(sprite, at)| quad(sprite, at)));
            scene.push(ATLAS, picture, quads);
        }
        block.shown.store(shown, Relaxed);
    }
}
