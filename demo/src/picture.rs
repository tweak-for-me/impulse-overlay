//! What the demo shows, premultiplied BGRA.

use overlay_host::{Rect, Sprite};

pub const SIZE: (u32, u32) = (480, 270);
/// Of the band across the middle, where nothing moves: opaque.
pub const BAND: [u8; 4] = [255, 128, 0, 255];
const CARD: [u8; 4] = [16, 12, 10, 200];
const WHITE: [u8; 4] = [255; 4];

/// A test card: translucent, a white frame, a square that moves.
pub struct Card {
    size: (u32, u32),
    pixels: Vec<[u8; 4]>,
    square: Option<Rect>,
}

impl Default for Card {
    fn default() -> Self {
        Self::new(SIZE)
    }
}

impl Card {
    pub fn new(size: (u32, u32)) -> Self {
        Self { size, pixels: Vec::new(), square: None }
    }

    pub fn square(&self, frame: u32) -> Rect {
        let left = frame.wrapping_mul(3) % (self.size.0 - 40);
        Rect(left, 30, left + 40, 70)
    }

    pub fn edge(width: u32) -> u32 {
        if width == SIZE.0 { 3 } else { 16 }
    }

    pub fn paint(&mut self, frame: u32) -> (Option<Rect>, &[u8]) {
        let (width, height) = self.size;
        let square = self.square(frame);
        if self.square == Some(square) {
            return (None, self.pixels.as_flattened());
        }
        let patch = match self.square.replace(square) {
            Some(old) => old.union(square),
            None => {
                self.pixels.resize((width * height) as usize, CARD);
                Rect::full(self.size)
            }
        };
        let border = Self::edge(width);
        for y in patch.1..patch.3 {
            for x in patch.0..patch.2 {
                let edge = x < border || y < border || x >= width - border || y >= height - border;
                let moving = (square.0..square.2).contains(&x) && (square.1..square.3).contains(&y);
                let band = (height / 2 - 12..height / 2 + 12).contains(&y);
                self.pixels[(y * width + x) as usize] = if edge || moving {
                    WHITE
                } else if band {
                    BAND
                } else {
                    CARD
                };
            }
        }
        (Some(patch), self.pixels.as_flattened())
    }
}

#[test]
fn moving_and_wrapping_match_a_clean_repaint() {
    for size in [SIZE, (1920, 1080)] {
        let mut card = Card::new(size);
        let wrap = (size.0 - 40).div_ceil(3);
        for frame in [0, 1, 2, wrap - 1, wrap, 1, u32::MAX] {
            let (damage, pixels) = card.paint(frame);
            assert!(damage.is_some_and(|rect| rect.valid(size)));
            assert_eq!(pixels.len(), (size.0 * size.1 * 4) as usize);
            assert_eq!(pixels, Card::new(size).paint(frame).1);
            assert!(card.paint(frame).0.is_none());
        }
    }
}

/// The atlas: a disc with a dark rim.
pub const DISC: Sprite = Sprite { corner: [0, 0], size: [ATLAS as u16; 2], anchor: [ATLAS as i16 / 2; 2] };
pub const DISC_COLOUR: [u8; 4] = [255, 0, 255, 255];
pub const ATLAS: u32 = 16;

pub fn atlas() -> Vec<u8> {
    let middle = (ATLAS - 1) as f32 / 2.;
    let far = |x: u32, y: u32| (x as f32 - middle).hypot(y as f32 - middle);
    let pixels = (0..ATLAS * ATLAS).map(|at| match far(at % ATLAS, at / ATLAS) {
        far if far < 5.5 => DISC_COLOUR,
        far if far < 7.5 => [0, 0, 0, 255],
        _ => [0; 4],
    });
    pixels.flatten().collect()
}
