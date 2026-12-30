//! Marks on points of the game's world, seen by the camera of the very frame they go over.

pub mod asked;
mod bodies;
mod eye;
pub mod pick;
mod places;
mod relief;
mod ring;
#[cfg(test)]
mod tests;
mod walls;

use std::{sync::atomic::Ordering::Relaxed, time::Instant};

use protocol::{Api, Block, Sprite, Stand, WorldCopy};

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
    /// The bodies move since then.
    begun: Option<Instant>,
    picking: Option<pick::Picking>,
    /// Frames shown while another could have looked.
    unheard: usize,
    /// The app's aim, and which one it is.
    aim: (u64, Option<protocol::Aim>),
    ring: ring::Ring,
    walls: walls::Walls,
}

impl World {
    fn read(&mut self, block: &Block) {
        block.world.read(&mut self.version, &mut self.copy);
        self.walls.follow(self.version, &self.copy.marks);
    }

    /// Once per frame. `size`: of the frame.
    pub fn aim(&mut self, aiming: &protocol::Aiming, size: [u32; 2]) {
        let (known, aim) = &mut self.aim;
        aiming.read(known, aim);
        // The app may not know the frame's new size yet.
        self.ring.aim(aim.filter(|aim| (0..2).all(|i| u32::from(aim.at[i]) < size[i])));
    }

    /// Once per frame. `size`: of the frame.
    pub fn show(&mut self, block: &Block, api: Api, size: [f32; 2], scene: &mut Scene) {
        self.read(block);
        let world = &self.copy;
        asked::follow(if api == Api::Vulkan && wine() { world.matrix } else { 0 });
        let aimed = self.ring.aimed().is_some();
        pick::found(&mut self.ring, &mut self.walls);
        self.walls.fade(world.dim);
        let clip = self.eye.see(world, size[0] / size[1], aimed || !world.marks.is_empty());
        self.places.see(world);
        let mut shown = 0;
        if let (Some(clip), Some(picture)) = (clip, block.atlas.picture().filter(|picture| picture.serves(api))) {
            let atlas = [picture.width as f32, picture.height as f32];
            let light = |index| self.walls.light(index);
            let stands = block.bodies.load(Relaxed) != 0 && !world.shape.is_empty();
            if stands {
                let seconds = self.begun.get_or_insert_with(Instant::now).elapsed().as_secs_f32();
                bodies::stand((world, &self.places), clip, (size, atlas), seconds, light, scene);
                shown = scene.bodies.len() as u32;
            }
            let quad = |Sprite { corner, size: extent, anchor }: Sprite, [x, y]: [f32; 2]| {
                let ([corner, extent], anchor) = ([corner, extent].map(|pair| pair.map(f32::from)), anchor.map(f32::from));
                Quad::seen([x - anchor[0], y - anchor[1]], extent, size, corner, atlas)
            };
            let marks = world.marks.iter().enumerate().filter_map(|(index, mark)| {
                let mut at = self.places.of(index, mark, world.from_lag)?;
                match mark.stand {
                    Stand::Over if stands => at = world.shape.head(at, world.up as usize, clip.high(at)?),
                    Stand::Over | Stand::Flat => {}
                    Stand::Body(_) => return None,
                }
                let [x, y] = clip.screen(at, world.flip)?;
                Some(quad(mark.sprite, [x * size[0], y * size[1]])?.lit(light(index)))
            });
            let quads = marks.inspect(|_| shown += 1);
            let quads = quads.chain(self.ring.sprites(clip, world.flip, size).into_iter().filter_map(|(sprite, at)| quad(sprite, at)));
            scene.push(ATLAS, picture, quads);
        }
        block.shown.store(shown, Relaxed);
    }
}
