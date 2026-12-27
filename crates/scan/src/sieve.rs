//! Whether a part of memory may hold a camera's matrix. A game's whole memory goes through here, so many places are asked at once.

/// Between places.
pub const STEP: usize = 16;
/// Places at once, and what a matrix of doubles at the last of them still takes, in steps.
const PLACES: usize = 256;
const TAIL: usize = 8;

/// Bytes whose places are asked together.
pub const PART: usize = PLACES * STEP;
pub const WINDOW: usize = PART + TAIL * STEP;

/// `camera::facings` of every place at once, a little wider. Loops of one thing each: the compiler makes vectors of them.
pub fn may_hold(window: &[u8; WINDOW]) -> bool {
    let mut floats = [0f32; WINDOW / 4];
    for (square, bytes) in floats.iter_mut().zip(window.as_chunks().0) {
        let value = f32::from_le_bytes(*bytes);
        *square = value * value;
    }
    let mut doubles = [0f32; WINDOW / 8];
    for (square, bytes) in doubles.iter_mut().zip(window.as_chunks().0) {
        let value = f64::from_le_bytes(*bytes);
        *square = (value * value) as f32;
    }
    unit::<4, 0>(&floats) | unit::<4, 1>(&floats) | unit::<2, 0>(&doubles) | unit::<2, 1>(&doubles) != 0
}

/// `EACH` numbers lie from one place to the next. Both are known to the compiler: it is a third slower otherwise.
#[inline(always)]
fn unit<const EACH: usize, const FACING: usize>(squares: &[f32]) -> u32 {
    let [a, b, c] = camera::FACINGS[FACING].map(|at| squares[at..].iter().step_by(EACH));
    a.zip(b).zip(c).take(PLACES).fold(0, |any, ((a, b), c)| any | u32::from((a + b + c - 1.).abs() < camera::UNIT * 1.05))
}
