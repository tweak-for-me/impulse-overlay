//! A sample belongs to the projection that wrote it, including its subpixel jitter.

use super::{Clip, Vec3, vertical};

type Axis = [f64; 3];

/// Perspective depth in [0, 1], ordinary or reversed. No viewport depth remapping.
#[derive(Clone, Copy, Debug)]
pub struct Depth {
    z: Axis,
    z_at_eye: f64,
    origin: Axis,
    rays: [Axis; 3],
    flip: bool,
}

fn dot(a: Axis, b: Axis) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Axis, b: Axis) -> Axis {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

impl Depth {
    /// The raw world-to-clip matrix of the depth buffer, not the stabilized `Camera::clip`.
    /// `flip`: matrix Y grows down. A view at the origin is indistinguishable from a relative one.
    pub fn of(m: &[f32; 16], aspect: f32, flip: bool) -> Option<Self> {
        Clip::layouts(m).filter(|raw| raw.stabilized().fits(aspect)).find_map(|raw| Self::from_clip(raw, flip))
    }

    pub(super) fn from_clip(clip: Clip, flip: bool) -> Option<Self> {
        let [x, y, z, w] = [0, 1, 2, 3].map(|i| clip.part(i).map(f64::from));
        if [x[3], y[3], w[3]] == [0.; 3] {
            return None;
        }
        let [right, up, depth, forward] = [x, y, z, w].map(|[x, y, z, _]| [x, y, z]);

        // Invert X, Y and W once. The jittered axes need not be perpendicular.
        let inverse = [cross(up, forward), cross(forward, right), cross(right, up)];
        let volume = dot(right, inverse[0]);
        let rays = [0, 1, 2].map(|i| inverse.map(|axis| axis[i] / volume));
        let origin = rays.map(|ray| dot(ray, [-x[3], -y[3], -w[3]]));

        // Z and W are parallel up to rounding. Far from the origin the residual matters, so keep all of Z.
        let a = dot(depth, forward) / dot(forward, forward);
        let z_at_eye = dot(depth, origin) + z[3];
        let epsilon = 4. * f64::from(f32::EPSILON);
        let parallel = (0..3).all(|i| (depth[i] - a * forward[i]).abs() <= epsilon * a.abs());
        if !parallel || !(z_at_eye > 0. && a <= epsilon || z_at_eye < 0. && a >= 1. - epsilon) {
            return None;
        }
        Some(Self { z: depth, z_at_eye, origin, rays, flip })
    }

    /// It grows towards the camera.
    pub fn reversed(&self) -> bool {
        self.z_at_eye > 0.
    }

    /// The point to mark, in world units. `uv` is the sample centre from the top left, e.g. (0.5, 0.5) for the crosshair.
    /// Both depth endpoints are reserved for clears: a game can clear the scene and the UI in opposite directions.
    pub fn pick(&self, uv: [f32; 2], sample: f32) -> Option<Vec3> {
        if !(sample > 0. && sample < 1. && uv.iter().all(|v| (0.0..=1.0).contains(v))) {
            return None;
        }
        let [x, y] = uv.map(|v| 2. * f64::from(v) - 1.);
        let direction = self.rays.map(|row| dot(row, [x, y * f64::from(vertical(self.flip)), 1.]));
        let w = self.z_at_eye / (f64::from(sample) - dot(self.z, direction));
        if !w.is_finite() || w <= 1e-3 {
            return None;
        }
        let point = [0, 1, 2].map(|i| (self.origin[i] + w * direction[i]) as f32);
        point.iter().all(|v| v.is_finite()).then_some(point)
    }
}
