//! Where marks come out and what they cost, with a synthetic camera in this test process.

use std::time::Instant;

use camera::Pose;
use protocol::{MAX_MARKS, Mark, Picture, Sprite};

use super::*;

const FRAME: [f32; 2] = [1920., 1080.];
const COUNTS: [usize; 3] = [100, 500, MAX_MARKS];

fn camera(yaw: f32) -> [f32; 16] {
    Pose { at: [0.; 3], turn: [0., yaw, 0.], fov: 90. }.matrix(FRAME[0] / FRAME[1])
}

fn fixture() -> (Block, Box<[f32; 16]>, WorldCopy) {
    // SAFETY: zero is the protocol's initial state.
    let block: Block = unsafe { std::mem::zeroed() };
    block.atlas.show(Picture::new(Api::D3D12, 1, 16, 16));
    let matrix = Box::new(camera(0.));
    let world = WorldCopy { matrix: matrix.as_ptr() as u64, ..WorldCopy::default() };
    (block, matrix, world)
}

/// As the overlay lays out a frame.
fn lay_out(world: &mut World, scene: &mut Scene, block: &Block) {
    scene.clear(block);
    world.show(block, Api::D3D12, FRAME, scene);
}

fn populate(world: &mut WorldCopy, count: usize) {
    let sprite = Sprite { corner: [0; 2], size: [16; 2], anchor: [8; 2] };
    world.marks.clear();
    for i in 0..count {
        let y = ((i % 32) as f32 - 15.5) * 0.6;
        let z = ((i / 32) as f32 - 15.5) * 0.4;
        world.marks.push(Mark { at: [20., y, z], from: 0, sprite });
    }
}

#[test]
fn a_turn_and_a_shorter_list_move_every_visible_anchor() {
    let (block, mut matrix, mut world) = fixture();
    let (mut ours, mut scene) = (World::default(), Scene::default());
    for count in COUNTS.into_iter().chain([100]) {
        populate(&mut world, count);
        block.world.write(&world);
        for yaw in [-10_f32, 10.] {
            *matrix = camera(yaw);
            lay_out(&mut ours, &mut scene, &block);
            assert_eq!(block.shown.load(Relaxed) as usize, count);
            assert_eq!(scene.quads.len(), count);
            assert_eq!(scene.batches.len(), 1);
            assert_eq!(scene.batches[0].count, count);
            let (sin, cos) = yaw.to_radians().sin_cos();
            for (mark, quad) in world.marks.iter().zip(&scene.quads) {
                let [x, y, z] = mark.at;
                let focal = FRAME[0] / 2.;
                let scale = focal / (x * cos + y * sin);
                let [left, top, ..] = quad.place;
                assert!((left * focal + 8. - (y * cos - x * sin) * scale).abs() < 0.01);
                assert!((top * FRAME[1] / 2. - 8. - z * scale).abs() < 0.01);
            }
        }
    }
}

#[test]
#[ignore = "opt-in release timing"]
fn mark_cost() {
    let (block, mut matrix, mut world) = fixture();
    let (mut ours, mut scene) = (World::default(), Scene::default());
    for count in COUNTS {
        populate(&mut world, count);
        block.world.write(&world);
        for changed in [false, true] {
            let mut times = Vec::with_capacity(10_000);
            for i in 0..10_500 {
                *matrix = camera(10. * (i as f32 * 0.01).sin());
                if changed {
                    block.world.write(&world);
                }
                let start = Instant::now();
                lay_out(&mut ours, &mut scene, &block);
                std::hint::black_box(&scene.quads);
                let ns = start.elapsed().as_nanos();
                assert_eq!(block.shown.load(Relaxed) as usize, count);
                if i >= 500 {
                    times.push(ns);
                }
            }
            times.sort_unstable();
            let mean = times.iter().sum::<u128>() / times.len() as u128;
            let [p50, p95, p99, max] = [50, 95, 99, 100].map(|p| times[times.len() * p / 100 - 1]);
            println!("marks {count}, republished {changed}: ns mean {mean}, p50 {p50}, p95 {p95}, p99 {p99}, max {max}");
        }
    }
}
