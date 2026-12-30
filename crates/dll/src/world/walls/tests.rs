use camera::Pose;
use protocol::{Shape, Sprite};

use super::*;

const SIZE: [u32; 2] = [1920, 1080];

fn turned(turn: [f32; 3]) -> Depth {
    let aspect = SIZE[0] as f32 / SIZE[1] as f32;
    let matrix = Pose { at: [1., 0., 0.], turn, fov: 90. }.matrix(aspect);
    let Some(depth) = Depth::of(&matrix, aspect, false) else { panic!("projection") };
    depth
}

fn camera() -> Depth {
    turned([0.; 3])
}

/// Ahead of the camera, 20 units deep.
fn mark(aside: f32, slack: f32) -> Mark {
    let sprite = Sprite { corner: [0; 2], size: [40; 2], anchor: [20, 100] };
    Mark { at: [21., aside, 0.], sprite, slack, ..Mark::default() }
}

fn world(marks: &[Mark]) -> WorldCopy {
    WorldCopy { marks: marks.to_vec(), ..WorldCopy::default() }
}

/// With a surface that deep at each point asked of, 0 for the sky.
fn seen(camera: &Depth, pixels: &[[u32; 2]], deep: impl Fn(usize) -> f32) -> Sample {
    let points = pixels.iter().enumerate().map(|(index, pixel)| {
        let uv = from_fn(|i| (pixel[i] as f32 + 0.5) / SIZE[i] as f32);
        // How near a surface is changes evenly with its sample.
        let [far, near] = [0.25, 0.75].map(|sample| camera.near(uv, sample));
        let sample = |deep: f32| 0.25 + 0.5 * (1. / deep - far) / (near - far);
        (uv, if deep(index) == 0. { 0. } else { sample(deep(index)) })
    });
    let net = Sample { at: [0.5; 2], depth: 0., corner: [0.; 2], step: [0.; 2], sides: [0; 2], net: Vec::new(), points: Vec::new() };
    Sample { points: points.collect(), ..net }
}

fn covered(marks: &[Mark], deep: impl Fn(usize) -> f32) -> Vec<bool> {
    let (camera, mut walls) = (camera(), Walls::default());
    walls.follow(1, marks);
    let (pixels, _) = walls.ask(&camera, &Places::default(), &world(marks), SIZE);
    walls.tell(&camera, &seen(&camera, &pixels, deep)).into_iter().map(|(_, covered)| covered).collect()
}

#[test]
fn a_mark_is_covered_only_when_its_place_and_its_sprite_are() {
    let one = [mark(0., 1.)];
    assert_eq!(covered(&one, |_| 10.), [true]);
    for deep in [[10., 30.], [30., 10.], [10., 0.], [0., 0.], [19., 19.], [18.6, 18.6]] {
        assert_eq!(covered(&one, |at| deep[at]), [false], "{deep:?}");
    }
    assert_eq!(covered(&one, |_| 18.), [true]);
    assert_eq!(covered(&[mark(0., 5.)], |_| 18.), [false]);
    assert!(covered(&[mark(0., 0.)], |_| 10.).is_empty(), "it never fades");
    let (mut walls, marks) = (Walls::default(), [mark(1000., 1.), mark(0., 1.)]);
    walls.follow(1, &marks);
    let (pixels, off) = walls.ask(&camera(), &Places::default(), &world(&marks), SIZE);
    assert_eq!((pixels.len(), off), (2, vec![(key(&marks[0]), false)]), "it is not on the screen");
}

#[test]
fn a_body_seen_from_above_is_covered_only_by_what_is_before_its_middle_too() {
    let camera = turned([-45., 0., 0.]);
    // 20 units deep, and its middle 14.3.
    let marks = [Mark { at: [15.14, 0., -14.14], stand: Stand::Body([0; 4]), ..mark(0., 1.) }];
    let shape = Shape { top: 10., middle: 8., life: 1., most: 9., ..Shape::default() };
    let covered = [15., 12.].map(|deep| {
        let mut walls = Walls::default();
        walls.follow(1, &marks);
        let (pixels, _) = walls.ask(&camera, &Places::default(), &WorldCopy { shape, up: 2, ..world(&marks) }, SIZE);
        walls.tell(&camera, &seen(&camera, &pixels, |_| deep))[0].1
    });
    assert_eq!(covered, [false, true]);
    // From nearer only the middle is on the screen.
    let near = [Mark { at: [1.5, 0., -5.], ..marks[0] }];
    let mut walls = Walls::default();
    walls.follow(1, &near);
    let shape = Shape { middle: 3.5, ..shape };
    let (pixels, off) = walls.ask(&camera, &Places::default(), &WorldCopy { shape, up: 2, ..world(&near) }, SIZE);
    assert!(pixels[0] == pixels[1] && off.is_empty(), "{pixels:?}");
}

#[test]
fn it_looks_at_the_place_and_at_the_middle_of_the_sprite() {
    let (camera, mut walls, marks) = (camera(), Walls::default(), [mark(0., 1.), mark(0., 1.)]);
    walls.follow(1, &marks);
    let (pixels, _) = walls.ask(&camera, &Places::default(), &world(&marks), SIZE);
    let [[x, y], head] = pixels[..] else { panic!("{pixels:?}") };
    assert!(x.abs_diff(960) < 2 && y.abs_diff(540) < 2 && head[0] == x && head[1].abs_diff(y - 80) < 2, "{pixels:?}");
}

#[test]
fn a_sprite_still_on_the_screen_is_covered_though_its_place_is_below_it() {
    let below = Mark { at: [21., 0., -11.5], ..mark(0., 1.) };
    assert_eq!([covered(&[below], |_| 10.), covered(&[below], |_| 30.)], [[true], [false]]);
}

#[test]
fn an_answer_to_a_camera_that_turned_away_since_is_dropped() {
    let (camera, mut walls, marks) = (camera(), Walls::default(), [mark(0., 1.)]);
    walls.follow(1, &marks);
    // A degree is about 17 pixels here, and 2% of the picture 38.
    for (turn, told) in [(0., 1), (1., 1), (4., 0)] {
        let (pixels, _) = walls.ask(&camera, &Places::default(), &world(&marks), SIZE);
        assert_eq!(walls.tell(&turned([0., turn, 0.]), &seen(&camera, &pixels, |_| 10.)).len(), told, "{turn} degrees");
    }
}

#[test]
fn marks_of_one_place_fade_together_and_stay_so_in_another_list() {
    let mut walls = Walls::default();
    walls.follow(1, &[mark(0., 1.), mark(3., 1.), mark(0., 1.), mark(0., 0.)]);
    let lights = |walls: &mut Walls, dim| {
        walls.fade(dim);
        walls.lit = walls.lit.and_then(|lit| lit.checked_sub(Duration::from_secs(1)));
        walls.fade(dim);
        (0..4).map(|mark| (walls.light(mark) * 100.).round() / 100.).collect::<Vec<_>>()
    };
    assert_eq!(lights(&mut walls, 0.35), [1.; 4]);
    walls.stand(vec![(key(&mark(0., 1.)), true), (key(&mark(7., 1.)), true)]);
    for dim in [0.35, 0., 0.75] {
        assert_eq!(lights(&mut walls, dim), [dim, 1., dim, 1.]);
    }
    walls.follow(2, &[mark(3., 1.), mark(0., 1.)]);
    assert_eq!([0, 1, 2].map(|mark| walls.light(mark) < 1.), [false, true, false]);
    walls.stand(walls.none());
    assert_eq!(lights(&mut walls, 0.35)[1], 1.);
}

#[test]
fn a_frame_too_small_for_them_all_leaves_the_rest_to_the_next() {
    let marks: Vec<_> = (0..100).map(|n| mark(n as f32 * 0.1 - 5., 1.)).collect();
    let (camera, mut walls) = (camera(), Walls::default());
    walls.follow(1, &marks);
    // A frame that tells nothing takes nobody's turn.
    walls.ask(&camera, &Places::default(), &world(&marks), SIZE);
    for _ in 0..2 {
        let (pixels, _) = walls.ask(&camera, &Places::default(), &world(&marks), SIZE);
        assert_eq!(pixels.len(), POINTS);
        let covered = walls.tell(&camera, &seen(&camera, &pixels, |_| 10.));
        walls.stand(covered);
    }
    assert!(walls.all.iter().all(|wall| wall.covered));
}
