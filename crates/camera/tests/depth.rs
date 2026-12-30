#![allow(clippy::unwrap_used, reason = "a test that fails says where")]

use overlay_camera::{Camera, Depth, Pose, Vec3, dot, length};

const ASPECT: f32 = 16. / 9.;
const POSE: Pose = Pose { at: [120., -34., 56.], turn: [-20., 130., 5.], fov: 90. };

fn near(got: Vec3, want: Vec3, tolerance: f32) {
    assert!(length([0, 1, 2].map(|i| got[i] - want[i])) < tolerance, "{got:?} instead of {want:?}");
}

#[test]
fn one_surface_in_both_layouts_and_both_depth_directions() {
    let [forward, right, up] = POSE.axes();
    let point = [0, 1, 2].map(|i| POSE.at[i] + forward[i] * 25. - right[i] * 10. + up[i] * 5.);
    let uv = [0.3, 0.5 - ASPECT * 0.1];
    let (near_plane, far_plane) = (1., 1000.);
    for far in [far_plane, f32::INFINITY] {
        let scale = 1. / (1. - near_plane / far);
        for reversed in [false, true] {
            let (a, b) = if reversed { (1. - scale, scale * near_plane) } else { (scale, -scale * near_plane) };
            for flip in [false, true] {
                let mut m = POSE.matrix(ASPECT);
                for row in m.as_chunks_mut::<4>().0 {
                    row[2] = a * row[3];
                    if flip {
                        row[1] = -row[1];
                    }
                }
                m[14] += b;
                for m in [m, std::array::from_fn(|i| m[i % 4 * 4 + i / 4])] {
                    let at = Depth::of(&m, ASPECT, flip).unwrap().pick(uv, a + b / 25.).unwrap();
                    near(at, point, 0.002);
                    let other = Depth::of(&m, ASPECT, flip).unwrap().backwards();
                    assert_eq!(other.reversed(), !reversed);
                    near(other.pick(uv, 1. - (a + b / 25.)).unwrap(), point, 0.002);
                    let [x, y] = Camera::of(&m, ASPECT).unwrap().clip.screen(at, flip).unwrap();
                    assert!((x - uv[0]).abs() < 1e-5 && (y - uv[1]).abs() < 1e-5);
                }
            }
        }
    }
}

#[test]
fn a_flat_surface_nears_evenly_and_a_way_meets_its_pixel() {
    let [forward, right, up] = POSE.axes();
    let point = [0, 1, 2].map(|i| POSE.at[i] + forward[i] * 25. - right[i] * 10. + up[i] * 5.);
    let floor = [0.1, -0.2, 0.97];
    let floor = floor.map(|v| v / length(floor));
    for flip in [false, true] {
        let mut m = POSE.matrix(ASPECT);
        for row in m.as_chunks_mut::<4>().0 {
            row[2] = -1e-4 * row[3];
            row[1] *= if flip { -1. } else { 1. };
        }
        m[14] += 0.1;
        let (clip, depth) = (Camera::of(&m, ASPECT).unwrap().clip, Depth::of(&m, ASPECT, flip).unwrap());
        // Where on the floor through `point` a pixel looks, and its depth there.
        let sample = |uv: [f32; 2]| {
            let way = clip.way(uv, flip);
            let from = [0, 1, 2].map(|i| point[i] - POSE.at[i]);
            0.1 / (dot(from, floor) / dot(way, floor)) - 1e-4
        };
        let uv = [0.3, 0.5 - ASPECT * 0.1];
        let [x, y] = clip.along(clip.way(uv, flip), flip).unwrap();
        assert!((x - uv[0]).abs() < 1e-6 && (y - uv[1]).abs() < 1e-6);
        near(depth.pick(uv, sample(uv)).unwrap(), point, 0.002);
        let to = depth.to(point);
        near(depth.way(uv).map(|v| v / depth.near(uv, sample(uv))), to, 0.002);
        let ([x, y], deep) = depth.along(to).unwrap();
        assert!((x - uv[0]).abs() < 1e-5 && (y - uv[1]).abs() < 1e-5 && (deep - 25.).abs() < 1e-3);
        let nears = [0., 0.1, 0.2].map(|by| [uv[0] + by, uv[1] - by / 2.]).map(|uv| depth.near(uv, sample(uv)));
        assert!((nears[1] * 2. - nears[0] - nears[2]).abs() < 1e-5 && nears[0] != nears[2], "{nears:?}");
        assert_eq!([0., 1., f32::NAN].map(|clear| depth.near(uv, clear)), [0.; 3]);
        assert!(depth.unit().into_iter().zip([0.5, 0.5 * ASPECT]).all(|(got, want)| (got - want).abs() < 1e-5));
    }
}

#[test]
fn pick_on_the_jittered_depth_draw_on_the_resolved_image() {
    let pose = Pose { at: [3753., 845.3, 1449.9], turn: [0.; 3], fov: 90. };
    let mut m = pose.matrix(ASPECT);
    let [dx, dy] = [0.5 / 1114., -0.25 / 626.];
    for row in m.as_chunks_mut::<4>().0 {
        row[0] += 2. * dx * row[3];
        row[1] -= 2. * dy * row[3];
        row[2] = -1e-6 * row[3];
    }
    m[14] += 0.01;
    let at = Depth::of(&m, ASPECT, false).unwrap().pick([0.5 + dx, 0.5 + dy], 0.01 / 50. - 1e-6).unwrap();
    near(at, [pose.at[0] + 50., pose.at[1], pose.at[2]], 0.001);
    let [x, y] = Camera::of(&m, ASPECT).unwrap().clip.screen(at, false).unwrap();
    assert!((x - 0.5).abs() < 1e-5 && (y - 0.5).abs() < 1e-5);
}

#[test]
fn no_marks_on_clears_outside_the_picture_or_at_infinity() {
    let depth = Depth::of(&POSE.matrix(ASPECT), ASPECT, false).unwrap();
    for sample in [0., 1., -0.01, 1.01, f32::NAN, f32::INFINITY, f32::from_bits(1)] {
        assert_eq!(depth.pick([0.5; 2], sample), None);
    }
    for uv in [[0., -0.1], [1.1, 0.5], [f32::NAN, 0.], [0., f32::INFINITY]] {
        assert_eq!(depth.pick(uv, 0.5), None);
    }
}

#[test]
fn picking_uses_the_raw_projection_not_the_search_heuristics() {
    let origin = Pose { at: [0.005, 0., 0.], turn: [0.; 3], fov: 90. }.matrix(1.);
    let pick = |m, uv| Depth::of(m, 1., false).unwrap().pick(uv, 0.5).unwrap();
    near(pick(&origin, [0.5; 2]), [20.005, 0., 0.], 1e-5);

    // Both layouts look like cameras. Only one has positive depth in front.
    let ambiguous = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 0., 1., 0., 0., -1., 5.];
    let at = pick(&ambiguous, [0.75, 0.5]);
    near(at, [1., 0., 3.], 1e-5);
    assert_eq!(Camera::of(&ambiguous, 1.).unwrap().clip.screen(at, false), Some([0.75, 0.5]));

    let mut small = Pose { at: [120., 0., 0.], turn: [0.; 3], fov: 90. }.matrix(1.);
    for row in small.as_chunks_mut::<4>().0 {
        row[0] += row[3] / 128.;
    }
    near(pick(&small, [129. / 256.; 2]), [140., 0., -0.15625], 1e-5);
}

#[test]
fn a_rounded_z_axis_matters_far_from_the_origin() {
    let rows = [[0.8, -0.6, 0., -33554432.], [0., 0., 1., 0.], [0.60006005, 0.80008, 0., -1.79996], [0.6, 0.8, 0., 0.]];
    let view = Depth::of(rows.as_flattened().try_into().unwrap(), 1., false).unwrap();
    assert_eq!(view.pick([0.58, 0.5], 0.9001), Some([26843552., -20132652., 0.]));
}

#[test]
fn marks_need_no_z_row_but_a_depth_sample_does() {
    let pose = Pose { turn: [0.; 3], ..POSE };
    for z in [[0.; 4], [0., 1., 0., 1.], [0.5, 0., 0., 1.], [1., 0., 0., 0.]] {
        let mut m = pose.matrix(ASPECT);
        for (row, value) in m.as_chunks_mut::<4>().0.iter_mut().zip(z) {
            row[2] = value;
        }
        assert!(Camera::of(&m, ASPECT).is_some());
        assert!(Depth::of(&m, ASPECT, false).is_none());
    }
    let origin = Pose { at: [0.; 3], ..POSE };
    assert!(Depth::of(&origin.matrix(ASPECT), ASPECT, false).is_none());
}
