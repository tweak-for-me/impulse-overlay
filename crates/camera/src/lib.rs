//! A camera in any engine, by its view-projection matrix: how to tell one from other numbers, and where it shows a point.

pub type Vec3 = [f32; 3];

/// A view-projection matrix.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clip {
    pub m: [f32; 16],
    /// A clip coordinate's four factors lie together (else 16 bytes apart).
    columns: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub clip: Clip,
    pub forward: Vec3,
    /// `None` in a matrix relative to the camera.
    pub at: Option<Vec3>,
    /// The screen's up in the world, scaled. Down where y grows down the screen (Vulkan's way).
    pub up: Vec3,
}

pub fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn length(a: Vec3) -> f32 {
    dot(a, a).sqrt()
}

impl Clip {
    /// The four factors of clip coordinate `i`.
    fn part(&self, i: usize) -> [f32; 4] {
        std::array::from_fn(|j| self.m[self.slot(i, j)])
    }

    fn set_part(&mut self, i: usize, part: [f32; 4]) {
        for (j, value) in part.into_iter().enumerate() {
            self.m[self.slot(i, j)] = value;
        }
    }

    fn slot(&self, i: usize, j: usize) -> usize {
        if self.columns { i * 4 + j } else { i + j * 4 }
    }

    /// From -1, the left and bottom edge, to 1; `None` behind the camera.
    pub fn project(&self, point: Vec3) -> Option<[f32; 2]> {
        let clip = |i: usize| {
            let [x, y, z, w] = self.part(i);
            dot([x, y, z], point) + w
        };
        let w = clip(3);
        (w > 1e-3).then(|| [clip(0) / w, clip(1) / w])
    }
}

impl Camera {
    /// The matrix's w part is a unit vector, where the camera looks. Its x and y are square to that and to each other, their
    /// lengths keep the screen's aspect, and the camera is where all three are zero.
    pub fn of(m: &[f32; 16], aspect: f32) -> Option<Self> {
        let unit = |a: f32, b: f32, c: f32| (a * a + b * b + c * c - 1.).abs() < 2e-3;
        let rows = unit(m[3], m[7], m[11]).then_some(false);
        let columns = unit(m[12], m[13], m[14]).then_some(true);
        [rows, columns].into_iter().flatten().find_map(|columns| Self::laid(Clip { m: *m, columns }, aspect))
    }

    fn laid(mut clip: Clip, aspect: f32) -> Option<Self> {
        let axis = |[x, y, z, _]: [f32; 4]| [x, y, z];
        let w = clip.part(3);
        let forward = axis(w);
        let (right, up) = (axis(clip.part(0)), axis(clip.part(1)));
        let (wide, tall) = (length(right), length(up));
        let square = |a: Vec3, b: Vec3, size: f32| dot(a, b).abs() < 5e-3 * size;
        let good = (0.2..12.).contains(&wide)
            && (tall / wide / aspect - 1.).abs() < 0.01
            && square(right, forward, wide)
            && square(up, forward, tall)
            && square(right, up, wide * tall)
            && clip.m.iter().all(|value| value.is_finite());
        if !good {
            return None;
        }
        // TAA jitters the picture off centre each frame and resolves it away: take that skew out.
        for i in 0..2 {
            let part = clip.part(i);
            let skew = dot(axis(part), forward) / dot(forward, forward);
            clip.set_part(i, std::array::from_fn(|j| part[j] - skew * w[j]));
        }
        let (x, y) = (clip.part(0), clip.part(1));
        let (a, b) = (x[3] / dot(axis(x), axis(x)), y[3] / dot(axis(y), axis(y)));
        let at = [0, 1, 2].map(|i| -(a * x[i] + b * y[i] + w[3] * forward[i]));
        Some(Self { clip, forward, at: (length(at) > 1e-2).then_some(at), up: axis(y) })
    }
}

/// Unreal's camera: X forward, Y right, Z up, degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub at: Vec3,
    /// Pitch, yaw, roll.
    pub turn: Vec3,
    /// Across the width.
    pub fov: f32,
}

impl Pose {
    /// Forward, right, up.
    pub fn axes(&self) -> [Vec3; 3] {
        let [(sp, cp), (sy, cy), (sr, cr)] = self.turn.map(|degrees| degrees.to_radians().sin_cos());
        [
            [cp * cy, cp * sy, sp],
            [sr * sp * cy - cr * sy, sr * sp * sy + cr * cy, -sr * cp],
            [-(cr * sp * cy + sr * sy), cy * sr - cr * sp * sy, cr * cp],
        ]
    }

    /// A point is a row, clip = point * matrix.
    pub fn matrix(&self, aspect: f32) -> [f32; 16] {
        let [forward, right, up] = self.axes();
        let wide = 1. / (self.fov.to_radians() / 2.).tan();
        let parts = [right.map(|v| v * wide), up.map(|v| v * wide * aspect), [0.; 3], forward];
        let mut m = [0.; 16];
        for (i, axis) in parts.iter().enumerate() {
            for row in 0..3 {
                m[row * 4 + i] = axis[row];
            }
            m[12 + i] = -dot(*axis, self.at);
        }
        m[14] = 10.;
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASPECT: f32 = 16. / 9.;
    const POSE: Pose = Pose { at: [1200., -340., 560.], turn: [-20., 130., 0.], fov: 100. };

    fn near(a: &[f32], b: &[f32], by: f32) {
        assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < by), "{a:?} is not {b:?}");
    }

    #[test]
    fn the_edges_of_a_90_degree_view() {
        let pose = Pose { at: [100., 0., 0.], turn: [0.; 3], fov: 90. };
        let clip = Camera::of(&pose.matrix(ASPECT), ASPECT).unwrap().clip;
        near(&clip.project([1100., 0., 0.]).unwrap(), &[0., 0.], 1e-4);
        near(&clip.project([1100., 1000., 0.]).unwrap(), &[1., 0.], 1e-4);
        near(&clip.project([1100., 0., 562.5]).unwrap(), &[0., 1.], 1e-4);
        assert_eq!(clip.project([0.; 3]), None);
    }

    #[test]
    fn a_camera_comes_back_from_its_matrix_in_either_layout_and_with_jitter() {
        let rows = POSE.matrix(ASPECT);
        let columns = std::array::from_fn(|i| rows[i % 4 * 4 + i / 4]);
        let mut jittered = Clip { m: rows, columns: false };
        for (i, skew) in [(0, 1e-3), (1, -1.5e-3)] {
            let (part, w) = (jittered.part(i), jittered.part(3));
            jittered.set_part(i, std::array::from_fn(|j| part[j] + skew * w[j]));
        }
        let [forward, right, _] = POSE.axes();
        let point = std::array::from_fn(|i| POSE.at[i] + 500. * forward[i] + 80. * right[i]);
        let want = Clip { m: rows, columns: false }.project(point).unwrap();
        for m in [rows, columns, jittered.m] {
            let found = Camera::of(&m, ASPECT).unwrap();
            near(&found.clip.project(point).unwrap(), &want, 1e-5);
            near(&found.at.unwrap(), &POSE.at, 0.1);
            near(&found.forward, &forward, 1e-3);
        }
        assert!(Camera::of(&rows, 4. / 3.).is_none());
    }

    #[test]
    fn plain_matrices_are_no_camera() {
        assert!(Camera::of(&std::array::from_fn(|i| if i % 5 == 0 { 1. } else { 0. }), ASPECT).is_none());
        assert!(Camera::of(&[0.; 16], ASPECT).is_none());
        let mut torn = POSE.matrix(ASPECT);
        torn[15] = f32::NAN;
        assert!(Camera::of(&torn, ASPECT).is_none());
    }
}
