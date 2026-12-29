use camera::{Camera, Clip, Pose, length};

use super::*;
use crate::draw::depth::Spot;

const SIZE: [u32; 2] = [1920, 1080];
const ASPECT: f32 = 16. / 9.;
const EYE: Vec3 = [5000., -300., 170.];
const RADIUS: f32 = 12.;
/// The centre of texel (960, 540).
const AIM: [f32; 2] = [960.5 / 1920., 540.5 / 1080.];

/// A camera over a floor at 0.
fn matrix(at: Vec3, turn: Vec3) -> [f32; 16] {
    let mut m = Pose { at, turn, fov: 90. }.matrix(ASPECT);
    // Reversed and endless, as Unreal has it.
    m.as_chunks_mut::<4>().0.iter_mut().for_each(|row| row[2] = 0.);
    m[14] = 10.;
    m
}

fn clip(at: Vec3, turn: Vec3) -> Clip {
    Camera::of(&matrix(at, turn), ASPECT).map_or_else(|| panic!("camera"), |camera| camera.clip)
}

/// What a frame around `texel` sees: `world` tells how far along a way from the eye something is.
fn relief(at: Vec3, turn: Vec3, texel: [u32; 2], world: impl Fn(Vec3, Vec3) -> f32) -> Relief {
    let Some(view) = Depth::of(&matrix(at, turn), ASPECT, false) else { panic!("depth") };
    let spot = Spot { size: SIZE, texel };
    let (net, camera) = (spot.net(), clip(at, turn));
    let depth = |texel: [u32; 2]| {
        let far = world(at, camera.way(from_fn(|i| (texel[i] as f32 + 0.5) / SIZE[i] as f32), false));
        if far > 0. && far.is_finite() { 10. / far } else { 0. }
    };
    let place = |column: usize, row: usize| [net.corner[0] + column as u32 * net.step, net.corner[1] + row as u32 * net.step];
    Relief::new(view, spot.sample(depth(texel), |column, row| depth(place(column, row))))
}

fn floor(eye: Vec3, way: Vec3) -> f32 {
    if way[2] < 0. { -eye[2] / way[2] } else { f32::INFINITY }
}

/// Facing the camera, `x` of the world; as high as `top`, over the floor.
fn wall(x: f32, top: f32) -> impl Fn(Vec3, Vec3) -> f32 {
    move |eye, way| {
        let far = (x - eye[0]) / way[0];
        if far > 0. && eye[2] + way[2] * far < top { far.min(floor(eye, way)) } else { floor(eye, way) }
    }
}

fn near(got: f32, want: f32, by: f32) {
    assert!((got - want).abs() < by, "{got} instead of {want}");
}

/// The middle and the ring around it, in the world, for a camera that has moved since.
fn ring(relief: &Relief, eye: Vec3, turn: Vec3) -> (Vec3, Vec<Option<Vec3>>) {
    let way = clip(eye, turn).way(AIM, false);
    let Some(far) = relief.meets(eye, way) else { panic!("nothing there") };
    let middle = on(eye, way, far);
    let Some(ring) = relief.around(eye, way, far, RADIUS) else { panic!("no ring") };
    (middle, ring.iter().map(|off| off.map(|off| on(middle, off, 1.))).collect())
}

#[test]
fn a_floor_has_all_of_it_for_a_camera_that_moved_on() {
    let turn = [-20., 0., 0.];
    let relief = relief(EYE, turn, [960, 540], floor);
    // Walked and turned; then so far that the aim is off the net.
    for (moved, turned) in [([0.; 3], [0.; 3]), ([14., 9., 2.], [-1., 2., 0.]), ([0.; 3], [2., 9., 0.])] {
        let (middle, ring) = ring(&relief, on(EYE, moved, 1.), on(turn, turned, 1.));
        near(middle[2], 0., 0.05);
        for place in ring {
            let Some(place) = place else { panic!("a gap") };
            near(place[2], 0., 0.05);
            near(length(on(place, middle, -1.)), RADIUS, 0.05);
        }
    }
}

#[test]
fn it_climbs_a_wall() {
    // The aim is on the floor, 5 before the wall.
    let far = EYE[2] / 20f32.to_radians().tan();
    let x = EYE[0] + far + 5.;
    let (middle, ring) = ring(&relief(EYE, [-20., 0., 0.], [960, 540], wall(x, 1000.)), EYE, [-20., 0., 0.]);
    near(middle[2], 0., 0.05);
    let (mut lowest, mut highest) = (f32::MAX, f32::MIN);
    for place in ring {
        let Some(place) = place else { panic!("a gap") };
        near(length(on(place, middle, -1.)), RADIUS, 0.05);
        // The net rounds off the corner.
        assert!(place[2].abs() < 0.6 || (place[0] - x).abs() < 0.6, "{place:?} is in the air");
        (lowest, highest) = (lowest.min(place[0]), highest.max(place[2]));
    }
    near(highest, (RADIUS * RADIUS - (x - middle[0]).powi(2)).sqrt(), 0.1);
    near(lowest, middle[0] - RADIUS, 0.1);
}

#[test]
fn it_ends_where_the_surface_does() {
    // On the top edge of a wall, with the floor far behind it, and a post between the camera and the floor.
    let half = |ring: Vec<Option<Vec3>>| ring.iter().flatten().count();
    let edge = |eye: Vec3, way: Vec3| {
        let far = (100. - eye[2]) / way[2];
        if far > 0. && eye[0] + way[0] * far < EYE[0] + 195. { far } else { floor(eye, way) }
    };
    let (middle, cliff) = ring(&relief(EYE, [-20., 0., 0.], [960, 540], edge), EYE, [-20., 0., 0.]);
    near(middle[2], 100., 0.05);
    // Between the edge's texels and those behind it the net is not torn.
    assert!(cliff.iter().flatten().all(|place| (96. ..100.1).contains(&place[2])), "{cliff:?}");
    let seen = half(cliff);
    assert!((30..60).contains(&seen), "{seen}");

    let post = |eye: Vec3, way: Vec3| {
        let far = 200. / way[0];
        let aside = way[1] * far;
        if (3. ..5.).contains(&aside) { far } else { floor(eye, way) }
    };
    let (middle, behind) = ring(&relief(EYE, [-20., 0., 0.], [960, 540], post), EYE, [-20., 0., 0.]);
    assert!(behind.iter().flatten().filter(|place| place[2].abs() > 0.05).count() < 4, "{behind:?}");
    let seen = half(behind);
    assert!((50..72).contains(&seen), "{seen} around {middle:?}");
}

#[test]
fn what_is_too_thin_for_the_net_is_met_and_the_sky_is_not() {
    let wire = |eye: Vec3, way: Vec3| if way[1].abs() < 0.0005 { 100. } else { floor(eye, way) };
    let way = clip(EYE, [-20., 0., 0.]).way(AIM, false);
    // The texel of the click lies half a pixel aside.
    let thin = relief(EYE, [-20., 0., 0.], [960, 540], |eye, way| wire(eye, [way[0], way[1] - 1. / 1920., way[2]]));
    near(thin.meets(EYE, way).unwrap_or_default(), 100., 0.5);
    let sky = relief(EYE, [20., 0., 0.], [960, 540], floor);
    assert_eq!(sky.meets(EYE, clip(EYE, [20., 0., 0.]).way(AIM, false)), None);
}

#[test]
fn a_camera_that_flew_far_aside_still_meets_a_steep_wall() {
    // 10 deeper for each 1 to the right.
    let steep = |eye: Vec3, way: Vec3| (100. + 10. * (eye[1] - EYE[1]) - (eye[0] - EYE[0])) / (way[0] - 10. * way[1]);
    let relief = relief(EYE, [0.; 3], [960, 540], steep);
    let eye = on(EYE, [0., 9., 0.], 1.);
    let way = clip(eye, [0.; 3]).way(AIM, false);
    near(relief.meets(eye, way).unwrap_or_default(), steep(eye, way), 0.5);
}

#[test]
fn it_is_whole_away_from_the_middle_of_the_picture() {
    let uv = [0.9, 0.5];
    let way = clip(EYE, [0.; 3]).way(uv, false);
    // It faces the aim.
    let wall = |_: Vec3, to: Vec3| 100. * dot(way, way) / dot(way, to);
    let relief = relief(EYE, [0.; 3], [1728, 540], wall);
    let ring = relief.meets(EYE, way).and_then(|far| relief.around(EYE, way, far, 3.375));
    assert_eq!(ring.map(|ring| ring.iter().flatten().count()), Some(RAYS));
}
