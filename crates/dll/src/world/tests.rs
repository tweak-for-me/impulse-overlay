//! Where marks come out and what they cost, with a synthetic camera in this test process.

use std::time::Instant;

use camera::Pose;
use protocol::{MAX_MARKS, Mark, Picture, Shape, Sprite};

use super::*;
use crate::draw::depth::Spot;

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
        world.marks.push(Mark { at: [20., y, z], sprite, ..Mark::default() });
    }
}

#[test]
fn only_a_fresh_camera_can_pick_even_when_the_mark_is_still_visible() {
    let (block, mut matrix, mut world) = fixture();
    let (mut ours, mut scene) = (World::default(), Scene::default());
    let aspect = FRAME[0] / FRAME[1];
    *matrix = Pose { at: [1., 0., 0.], turn: [0.; 3], fov: 90. }.matrix(aspect);
    populate(&mut world, 1);
    block.world.write(&world);
    ours.show(&block, Api::D3D12, FRAME, &mut scene);
    assert!(ours.eye.depth(&world, aspect).is_some());
    world.lag = 1;
    assert!(ours.eye.depth(&world, aspect).is_none());
    world.lag = 0;
    *matrix = [0.; 16];
    scene.clear(&block);
    ours.show(&block, Api::D3D12, FRAME, &mut scene);
    assert_eq!(scene.quads.len(), 1);
    assert!(ours.eye.depth(&world, aspect).is_none());
}

#[test]
fn a_depth_that_grows_the_other_way_is_told_by_most_samples() {
    let aspect = FRAME[0] / FRAME[1];
    let matrix = Pose { at: [1., 0., 0.], turn: [0.; 3], fov: 90. }.matrix(aspect);
    let Some(depth) = camera::Depth::of(&matrix, aspect, false) else { panic!("projection") };
    let far = |eye: &mut Eye, value| {
        let sample = Spot { size: [1920, 1080], texel: [960, 540] }.sample(value, |_, _| value);
        (1. / eye.drew(depth, &sample).near(sample.at, value)).round()
    };
    // The near plane is 10 away.
    let mut usual = Eye::default();
    assert_eq!([0.05, 0.05, 0.95, 0.05].map(|value| far(&mut usual, value)), [200., 200., 11., 200.], "a weapon turns nothing");
    let mut backwards = Eye::default();
    assert_eq!([0., 0.95, 0.99, 0.6, 0.95].map(|value| far(&mut backwards, value)), [f32::INFINITY, 200., 1000., 25., 200.]);
}

#[test]
fn a_camera_of_doubles_shows_the_marks_where_one_of_floats_does() {
    let (block, matrix, mut world) = fixture();
    let (mut ours, mut scene) = (World::default(), Scene::default());
    let doubles = Box::new(matrix.map(f64::from));
    populate(&mut world, 40);
    let mut places = [world.matrix, (doubles.as_ptr() as usize | camera::DOUBLES) as u64].map(|address| {
        world.matrix = address;
        block.world.write(&world);
        lay_out(&mut ours, &mut scene, &block);
        scene.quads.iter().map(|quad| quad.place).collect::<Vec<_>>()
    });
    assert_eq!(places[0].len(), 40);
    assert_eq!(std::mem::take(&mut places[0]), places[1]);
}

#[cfg(target_pointer_width = "32")]
#[test]
fn a_camera_address_must_fit_with_or_without_marks() {
    let (block, mut matrix, mut world) = fixture();
    let (mut ours, mut scene) = (World::default(), Scene::default());
    let aspect = FRAME[0] / FRAME[1];
    *matrix = Pose { at: [1., 0., 0.], turn: [0.; 3], fov: 90. }.matrix(aspect);
    world.matrix |= 1 << 32;
    for count in [0, 1] {
        populate(&mut world, count);
        block.world.write(&world);
        ours.show(&block, Api::D3D12, FRAME, &mut scene);
        assert!(ours.eye.depth(&world, aspect).is_none());
        assert!(scene.quads.is_empty());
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
fn a_body_stands_below_the_sprites_with_one_over_its_head() {
    let (block, _matrix, mut world) = fixture();
    let sprite = Sprite { corner: [4, 8], size: [8; 2], anchor: [4; 2] };
    let body = Stand::Body([255, 0, 51, 0]);
    let mark = |ahead: f32, stand| Mark { at: [ahead, 0., 0.], sprite, stand, ..Mark::default() };
    world.shape = Shape { top: 2., middle: 1., life: 1., least: 0.1, most: 0.5, numbers: [7.; Shape::NUMBERS] };
    world.up = 2;
    let beside = Mark { at: [20., 90., 0.], ..mark(0., body) };
    world.marks = vec![mark(20., body), mark(20., Stand::Over), mark(5., body), beside, mark(-5., body)];
    let lay_out = |world: &WorldCopy, drawn: bool| {
        let (mut ours, mut scene) = (World::default(), Scene::default());
        block.world.write(world);
        block.bodies.store(drawn.into(), Relaxed);
        lay_out(&mut ours, &mut scene, &block);
        (scene, block.shown.load(Relaxed))
    };
    let (scene, shown) = lay_out(&world, true);
    // The picture holds 22.5 of the world 20 away. What is beside it may reach into it, what is behind the camera does not.
    assert_eq!(
        scene.bodies.iter().map(|body| body.at).collect::<Vec<_>>(),
        [[20., 0., 0., 1.125], [5., 0., 0., 1.], [20., 90., 0., 1.125]]
    );
    let first = scene.bodies[0];
    assert_eq!((first.place, first.sprite, first.own), ([20., 0., 0., 1.], [0.25, 0.5, 0.5, 0.5], [1., 0., 0.2, 0.]));
    assert_eq!(scene.stage.numbers, world.shape.numbers);
    assert_eq!((shown, scene.batches.len(), scene.batches[0].count, scene.batches[0].bodies), (4, 1, 1, 3));
    let middle = |scene: &Scene| scene.quads[0].place[1] - scene.quads[0].place[3] / 2.;
    assert!((middle(&scene) - 2. * 1.125 / 11.25).abs() < 1e-4);
    // Nothing can stand there: the label is where it would be without.
    for (world, drawn) in [(&world, false), (&WorldCopy { shape: Shape::default(), ..world.clone() }, true)] {
        let (scene, shown) = lay_out(world, drawn);
        assert!(scene.bodies.is_empty() && shown == 1 && middle(&scene).abs() < 1e-4);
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
