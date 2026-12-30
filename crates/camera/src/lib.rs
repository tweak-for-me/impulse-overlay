//! A camera in any engine, by its view-projection matrix: how to tell one from other numbers, and where it shows a point.

mod depth;

pub use depth::Depth;

pub type Vec3 = [f32; 3];

/// Set in the address of a matrix of doubles, where it is free. Unreal 5 has its world in those: its floats are relative to the camera.
pub const DOUBLES: usize = 1;

/// Where the doubles lie, `None` for a matrix of floats.
pub fn doubles(address: usize) -> Option<usize> {
    (address & DOUBLES != 0).then_some(address & !DOUBLES)
}

pub fn narrow(m: [f64; 16]) -> [f32; 16] {
    m.map(|value| value as f32)
}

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

#[inline]
pub fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn length(a: Vec3) -> f32 {
    dot(a, a).sqrt()
}

/// The world's upward axis, by the `Camera::up`s of many frames added up, and whether the screen shows it upside down. One frame
/// looking down can mislead: over many the others cancel out.
pub fn upward(ups: Vec3) -> (usize, bool) {
    let axis = (0..3).max_by(|&a, &b| f32::total_cmp(&ups[a].abs(), &ups[b].abs())).unwrap_or(2);
    (axis, ups[axis] < 0.)
}

/// Where a matrix has its facing, as rows and as columns, and how far from a unit its square may be.
pub const FACINGS: [[usize; 3]; 2] = [[3, 7, 11], [12, 13, 14]];
pub const UNIT: f32 = 2e-3;

/// Whether the numbers hold a facing. Almost no other memory does: a search asks this before the rest.
#[inline]
pub fn facings(m: impl Fn(usize) -> f32) -> [bool; 2] {
    FACINGS.map(|at| {
        let facing = at.map(&m);
        (dot(facing, facing) - 1.).abs() < UNIT
    })
}

fn axis([x, y, z, _]: [f32; 4]) -> Vec3 {
    [x, y, z]
}

impl Clip {
    fn layouts(m: &[f32; 16]) -> impl Iterator<Item = Self> {
        let [rows, columns] = facings(|i| m[i]);
        [rows.then_some(false), columns.then_some(true)].into_iter().flatten().map(|columns| Self { m: *m, columns })
    }

    fn fits(&self, aspect: f32) -> bool {
        let (right, up, forward) = (axis(self.part(0)), axis(self.part(1)), axis(self.part(3)));
        let (wide, tall) = (length(right), length(up));
        let square = |a: Vec3, b: Vec3, size: f32| dot(a, b).abs() < 5e-3 * size;
        (0.2..12.).contains(&wide)
            && (tall / wide / aspect - 1.).abs() < 0.01
            && square(right, forward, wide)
            && square(up, forward, tall)
            && square(right, up, wide * tall)
            && self.m.iter().all(|value| value.is_finite())
    }

    /// TAA jitters the picture off centre each frame and resolves it away.
    fn stabilized(mut self) -> Self {
        let w = self.part(3);
        let forward = axis(w);
        for i in 0..2 {
            let part = self.part(i);
            let skew = dot(axis(part), forward) / dot(forward, forward);
            self.set_part(i, std::array::from_fn(|j| part[j] - skew * w[j]));
        }
        self
    }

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

    /// From the top left (0, 0) to the bottom right (1, 1), not clipped. `flip`: matrix Y grows down.
    #[inline]
    pub fn screen(&self, point: Vec3, flip: bool) -> Option<[f32; 2]> {
        let [x, y] = self.project(point)?;
        Some([(1. + x) * 0.5, (1. + vertical(flip) * y) * 0.5])
    }

    /// The way from the camera that goes through `uv` of the screen, one deep. As exact far from the world's origin as near it.
    pub fn way(&self, uv: [f32; 2], flip: bool) -> Vec3 {
        let [right, up, forward] = self.axes();
        let [x, y] = uv.map(|v| 2. * v - 1.);
        let (x, y) = (x / dot(right, right), y * vertical(flip) / dot(up, up));
        [0, 1, 2].map(|i| forward[i] + x * right[i] + y * up[i])
    }

    /// Where a way from the camera meets the screen, as `screen`.
    pub fn along(&self, way: Vec3, flip: bool) -> Option<[f32; 2]> {
        let [x, y, w] = self.axes().map(|axis| dot(axis, way));
        (w > 1e-3).then(|| [(1. + x / w) * 0.5, (1. + vertical(flip) * y / w) * 0.5])
    }

    /// From the camera to a point, as exact as `project` is.
    pub fn to(&self, point: Vec3) -> Vec3 {
        let [x, y, w] = [0, 1, 3].map(|i| dot(axis(self.part(i)), point) + self.part(i)[3]);
        let [right, up, forward] = self.axes();
        let (x, y) = (x / dot(right, right), y / dot(up, up));
        [0, 1, 2].map(|i| forward[i] * w + right[i] * x + up[i] * y)
    }

    /// How much of the world the picture holds from bottom to top, as deep as a point is. `None` behind the camera.
    pub fn high(&self, point: Vec3) -> Option<f32> {
        let [x, y, z, w] = self.part(3);
        let deep = dot([x, y, z], point) + w;
        (deep > 1e-3).then(|| 2. * deep * self.tall())
    }

    /// Where the camera is.
    pub fn eye(&self) -> Vec3 {
        let (x, y, w) = (self.part(0), self.part(1), self.part(3));
        let (a, b) = (x[3] / dot(axis(x), axis(x)), y[3] / dot(axis(y), axis(y)));
        [0, 1, 2].map(|i| -(a * x[i] + b * y[i] + w[3] * w[i]))
    }

    /// Half of the picture's height, one deep.
    pub fn tall(&self) -> f32 {
        1. / length(axis(self.part(1)))
    }

    /// Right and up by the lens, and forward. Square to each other in a `Camera`'s.
    pub fn axes(&self) -> [Vec3; 3] {
        [0, 1, 3].map(|i| axis(self.part(i)))
    }
}

fn vertical(flip: bool) -> f32 {
    if flip { 1. } else { -1. }
}

impl Camera {
    /// The matrix's w part is a unit vector, where the camera looks. Its x and y are square to that and to each other, their
    /// lengths keep the screen's aspect, and the camera is where all three are zero.
    pub fn of(m: &[f32; 16], aspect: f32) -> Option<Self> {
        let mut layouts = Clip::layouts(m).filter(|raw| raw.fits(aspect));
        let first = layouts.next()?;
        // Two plausible layouts: agree with the picker if only one has a usable Z row.
        let raw = match layouts.next() {
            Some(other) if Depth::from_clip(first, false).is_none() && Depth::from_clip(other, false).is_some() => other,
            _ => first,
        };
        let clip = raw.stabilized();
        let (at, [_, up, forward]) = (clip.eye(), clip.axes());
        Some(Self { clip, forward, at: (length(at) > 1e-2).then_some(at), up })
    }

    /// The screen's right in the world, a unit long.
    pub fn right(&self) -> Vec3 {
        let x = axis(self.clip.part(0));
        x.map(|part| part / length(x))
    }

    /// How far its near plane is. `None` in a matrix relative to the camera.
    pub fn near(&self) -> Option<f32> {
        let z = self.clip.part(2);
        Some((dot(axis(z), self.at?) + z[3]).abs())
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
            near(&found.right(), &right, 1e-3);
            near(&[found.near().unwrap()], &[10.], 1e-3);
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
