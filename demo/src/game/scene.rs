use camera::{Pose, Vec3};
use windows::Win32::Foundation::RECT;

pub const AT: Vec3 = [120., 40., 3.];
/// The one thing in the world, ahead of a camera that looks along X, 20 away and 6 up. It goes up and down.
const POINT: Vec3 = [140., 40., 9.];
/// Degrees to each side.
const SWING: f32 = 35.;
/// Over 200 degrees a second at the fastest: a picture one frame late is far off.
const SPEED: f32 = 6.;
/// Of the thing, to each side. At its fastest a picture one frame late is off by over 3 pixels at 180 frames a second.
const CLIMB: f32 = 2.5;
const HASTE: f32 = 12.;
const HALF: i32 = 12;

pub struct Scene {
    /// Where games keep it: on the heap, row by row.
    matrix: Box<[f32; 16]>,
    thing: Box<Vec3>,
}

impl Scene {
    pub fn new() -> Self {
        Self { matrix: Box::new([0.; 16]), thing: Box::new(POINT) }
    }

    /// Of the camera's matrix and of the thing's place.
    pub fn addresses(&self) -> [u64; 2] {
        [self.matrix.as_ptr() as u64, self.thing.as_ptr() as u64]
    }

    /// Turns the camera, moves the thing and gives the square around it. By its own sums: the overlay's are under test.
    pub fn step(&mut self, time: f32, (width, height): (u32, u32), grid: bool) -> RECT {
        // Keep all grid centres inside their discs while the camera moves.
        let swing = if grid { 0.15 } else { SWING };
        let yaw = swing * (time * SPEED).sin();
        let (width, height) = (width as f32, height as f32);
        *self.matrix = Pose { at: AT, turn: [0., yaw, 0.], fov: 90. }.matrix(width / height);
        self.thing[2] = POINT[2] + if grid { 0. } else { CLIMB * (time * HASTE).sin() };
        std::hint::black_box((&self.matrix, &self.thing));
        let [ahead, _, up] = [0, 1, 2].map(|i| self.thing[i] - AT[i]);
        let (sin, cos) = yaw.to_radians().sin_cos();
        let (depth, right) = (ahead * cos, -ahead * sin);
        let x = (width / 2. * (1. + right / depth)).round() as i32;
        let y = (height / 2. - width / 2. * up / depth).round() as i32;
        RECT { left: x - HALF, top: y - HALF, right: x + HALF, bottom: y + HALF }
    }
}
