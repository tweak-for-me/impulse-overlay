use camera::{Camera, Depth, Pose};

use super::*;
use crate::draw::depth::Spot;

const SIZE: [f32; 2] = [1920., 1080.];
const EYE: Vec3 = [50000., -3000., 170.];

fn sprite(size: u16) -> Sprite {
    Sprite { corner: [0; 2], size: [size, 22], anchor: [-4, 11] }
}

/// Over a floor at 0, whose depth a frame of the same camera saw.
fn sprites(turn: Vec3, scale: Vec3, reach: f32, flip: bool) -> Vec<(Sprite, [f32; 2])> {
    let mut m = Pose { at: EYE, turn, fov: 90. }.matrix(SIZE[0] / SIZE[1]);
    m.as_chunks_mut::<4>().0.iter_mut().for_each(|row| (row[1], row[2]) = (if flip { -row[1] } else { row[1] }, 0.));
    m[14] = 10.;
    let aspect = SIZE[0] / SIZE[1];
    let (Some(camera), Some(view)) = (Camera::of(&m, aspect), Depth::of(&m, aspect, flip)) else { panic!("camera") };
    let spot = Spot { size: [1920, 1080], texel: [960, 540] };
    let net = spot.net();
    let depth = |texel: [u32; 2]| {
        let way = camera.clip.way([0, 1].map(|i| (texel[i] as f32 + 0.5) / SIZE[i]), flip);
        (10. * way[2] / -EYE[2]).max(0.)
    };
    let place = |column: usize, row: usize| depth([net.corner[0] + column as u32 * net.step, net.corner[1] + row as u32 * net.step]);
    let mut ring = Ring::default();
    let (ends, digits) = ([100, 101].map(sprite), from_fn(|digit| sprite(102 + digit as u16)));
    ring.aim(Some(Aim { at: [960, 540], ends, digits, from: EYE, scale, reach, ..Aim::default() }));
    assert!(ring.sprites(camera.clip, flip, SIZE).is_empty(), "nothing is known yet");
    ring.lies(Some(Relief::new(view, spot.sample(depth(spot.texel), place))));
    ring.sprites(camera.clip, flip, SIZE)
}

#[test]
fn it_is_even_and_lies_on_the_ground() {
    let radius = RADIUS * SIZE[1] / 2.;
    for (turn, flat, flip) in [([-90., 0., 0.], 1., false), ([-20., 30., 0.], 20f32.to_radians().sin(), true)] {
        let dots = sprites(turn, [0.; 3], f32::INFINITY, flip);
        assert_eq!(dots.len(), 2 * DOTS + 1);
        let dots: Vec<_> = dots.iter().map(|(_, at)| [at[0] - 960.5, at[1] - 540.5]).collect();
        assert_eq!(dots[2 * DOTS], [0.; 2]);
        let most = |axis: usize| dots.iter().map(|dot| dot[axis].abs()).fold(0., f32::max);
        assert!((most(0) - radius).abs() < 1. && (most(1) - radius * flat).abs() < 1.5, "{} {}", most(0), most(1));
        let gaps = || dots[..DOTS].windows(2).map(|pair| (pair[1][0] - pair[0][0]).hypot(pair[1][1] - pair[0][1]));
        let (least, widest) = (gaps().fold(f32::MAX, f32::min), gaps().fold(0., f32::max));
        assert!(widest < 3. && widest - least < 0.5, "{least} to {widest}");
    }
}

#[test]
fn it_tells_how_far_along_the_ground() {
    let far = 170. / 20f32.to_radians().tan() * 0.1;
    let told = sprites([-20., 30., 0.], [0.1, 0.1, 0.], 500., false).split_off(2 * DOTS + 1);
    let widths: Vec<_> = told.iter().map(|(piece, _)| piece.size[0]).collect();
    let digits = format!("{far:.0}").bytes().map(|digit| 102 + u16::from(digit - b'0')).collect::<Vec<_>>();
    assert_eq!(widths, [&[100], &digits[..], &[101]].concat());
    assert!(sprites([-20., 30., 0.], [0.1, 0.1, 0.], 490., false).is_empty(), "too far: 497");
    let mut at = told[0].1[0];
    assert!((at - 960.5 - RADIUS * SIZE[1] / 2.).abs() < 1.);
    for (piece, place) in told {
        assert_eq!(place, [at, 540.]);
        at += f32::from(piece.size[0]);
    }
}

#[test]
fn a_part_that_is_not_seen_has_no_dots() {
    let square = |hidden: usize| -> Vec<_> {
        (0..4).map(|at| [[0., 0.], [9., 0.], [9., 9.], [0., 9.]].get(at).copied().filter(|_| at != hidden)).collect()
    };
    assert_eq!(evenly(&square(9), 10.).len(), DOTS);
    let two = evenly(&square(3), 10.);
    assert!(two.len() == DOTS && two.iter().all(|&[x, y]| y == 0. || x == 9.));
    assert!(evenly(&square(9), 5.).is_empty(), "too far from each other");
}
