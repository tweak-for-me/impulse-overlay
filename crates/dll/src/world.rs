//! Marks on points of the game's world, seen by the camera of the very frame they go over.

mod eye;
mod places;
#[cfg(test)]
mod tests;

use std::sync::atomic::Ordering::Relaxed;

use protocol::{Api, Block, WorldCopy};

use crate::draw::{ATLAS, Quad, Scene};
use eye::Eye;
use places::Places;

#[derive(Default)]
pub struct World {
    copy: WorldCopy,
    version: u32,
    eye: Eye,
    places: Places,
}

impl World {
    /// Once per frame. `size`: of the frame.
    pub fn show(&mut self, block: &Block, api: Api, size: [f32; 2], scene: &mut Scene) {
        block.world.read(&mut self.version, &mut self.copy);
        let world = &self.copy;
        let clip = self.eye.see(world, size[0] / size[1]);
        self.places.see(world);
        let mut shown = 0;
        if let (Some(clip), Some(picture)) = (clip, block.atlas.picture().filter(|picture| picture.serves(api))) {
            let atlas = [picture.width as f32, picture.height as f32];
            let down = if world.flip { -1. } else { 1. };
            let seen = world.marks.iter().enumerate().filter_map(|(index, mark)| {
                let [x, y] = clip.project(self.places.of(index, mark, world.from_lag)?)?;
                let sprite = &mark.sprite;
                let [corner, extent, anchor] = [sprite.corner, sprite.size, sprite.anchor].map(|pair| pair.map(f32::from));
                let point = [(1. + x) / 2. * size[0], (1. - down * y) / 2. * size[1]];
                Quad::seen([point[0] - anchor[0], point[1] - anchor[1]], extent, size, corner, atlas)
            });
            shown = scene.push(ATLAS, picture, seen);
        }
        block.shown.store(shown as u32, Relaxed);
    }
}
