use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use camera::{Pose, Vec3};
use windows::Win32::Foundation::RECT;

pub const AT: Vec3 = [120., 40., 3.];
/// The one thing in the world, ahead of a camera that looks along X, 20 away and 6 up. It goes up and down.
pub const POINT: Vec3 = [140., 40., 9.];
/// Degrees to each side.
const SWING: f32 = 35.;
/// Over 200 degrees a second at the fastest: a picture one frame late is far off.
const SPEED: f32 = 6.;
/// Of the thing, to each side. At its fastest a picture one frame late is off by over 3 pixels at 180 frames a second.
const CLIMB: f32 = 2.5;
const HASTE: f32 = 12.;
const HALF: i32 = 12;
const START: Pose = Pose { at: AT, turn: [0.; 3], fov: 90. };

/// Depth and sample centre at time zero, before the camera turns or moves.
pub fn depth_sample(aspect: f32) -> ([f32; 16], [f32; 2], f32) {
    let m = START.matrix(aspect);
    let [ahead, side, up] = [0, 1, 2].map(|i| POINT[i] - START.at[i]);
    let uv = screen(ahead, side, up, aspect);
    (m, uv, m[14] / ahead)
}

fn screen(depth: f32, right: f32, up: f32, aspect: f32) -> [f32; 2] {
    let span = 2. * depth * (START.fov.to_radians() / 2.).tan();
    [0.5 + right / span, 0.5 - up * aspect / span]
}

/// Where a module of the game knows its camera.
static CAMERA: AtomicUsize = AtomicUsize::new(0);

pub fn known(matrix: *const f32) {
    CAMERA.store(matrix as usize, Relaxed);
    std::hint::black_box(&CAMERA);
}

pub struct Scene {
    /// Where games keep it: on the heap, row by row.
    matrix: Box<[f32; 16]>,
    thing: Box<Vec3>,
}

impl Scene {
    pub fn new() -> Self {
        let scene = Self { matrix: Box::new([0.; 16]), thing: Box::new(POINT) };
        known(scene.matrix.as_ptr());
        scene
    }

    /// Of the camera's matrix and of the thing's place.
    pub fn addresses(&self) -> [u64; 2] {
        [self.matrix.as_ptr() as u64, self.thing.as_ptr() as u64]
    }

    /// Turns the camera, moves the thing and gives the square around it. By its own sums: the overlay's are under test.
    pub fn step(&mut self, time: f32, (width, height): (u32, u32), mode: super::Mode) -> RECT {
        let wave = (time * SPEED).sin();
        let mut at = AT;
        let yaw = match mode {
            // Keep all grid centres inside their discs while the camera moves.
            super::Mode::Grid => 0.15 * wave,
            // A turn alone cannot tell two points on the same ray apart.
            super::Mode::Depth => {
                at[1] += 5. * wave;
                12. * wave
            }
            _ => {
                self.thing[2] = POINT[2] + CLIMB * (time * HASTE).sin();
                SWING * wave
            }
        };
        let (width, height) = (width as f32, height as f32);
        *self.matrix = Pose { at, turn: [0., yaw, 0.], ..START }.matrix(width / height);
        std::hint::black_box((&self.matrix, &self.thing));
        let [ahead, side, up] = [0, 1, 2].map(|i| self.thing[i] - at[i]);
        let (sin, cos) = yaw.to_radians().sin_cos();
        let (depth, right) = (ahead * cos + side * sin, side * cos - ahead * sin);
        let [u, v] = screen(depth, right, up, width / height);
        let (x, y) = ((width * u).round() as i32, (height * v).round() as i32);
        RECT { left: x - HALF, top: y - HALF, right: x + HALF, bottom: y + HALF }
    }
}
