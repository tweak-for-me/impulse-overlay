//! What stands in the world at the marks with a body, for the frame's camera.

use camera::Clip;
use protocol::{Stand, WorldCopy};

use super::places::Places;
use crate::draw::{
    Quad, Scene,
    body::{Body, Stage},
};

/// Below every sprite, in the order of the marks. What is off the screen too: only the app's shader knows how far a body reaches.
/// `light`: of a mark.
pub fn stand(
    (world, places): (&WorldCopy, &Places),
    clip: Clip,
    (frame, atlas): ([f32; 2], [f32; 2]),
    seconds: f32,
    light: impl Fn(usize) -> f32,
    scene: &mut Scene,
) {
    scene.bodies.extend(world.marks.iter().enumerate().filter_map(|(index, mark)| {
        let Stand::Body(own) = mark.stand else { return None };
        let at = places.of(index, mark, world.from_lag)?;
        let size = world.shape.size(clip.high(at)?);
        let [corner, extent] = [mark.sprite.corner, mark.sprite.size].map(|pair| pair.map(f32::from));
        Some(Body {
            at: four(clip.to(at), size),
            place: four(mark.at, light(index)),
            sprite: Quad::cut(corner, extent, atlas),
            own: own.map(|byte| f32::from(byte) / 255.),
        })
    }));
    let [right, up, forward] = clip.axes();
    let up = if world.flip { up.map(|v| -v) } else { up };
    let mut upward = [0.; 4];
    upward[world.up as usize] = 1.;
    scene.stage = Stage {
        right: four(right, 0.),
        up: four(up, 0.),
        forward: four(forward, 0.),
        upward,
        frame: [frame[0], frame[1], seconds, 0.],
        numbers: world.shape.numbers,
        ..Stage::default()
    };
}

fn four([x, y, z]: [f32; 3], w: f32) -> [f32; 4] {
    [x, y, z, w]
}
