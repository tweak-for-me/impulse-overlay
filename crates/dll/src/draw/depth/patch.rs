//! The texels a click reads: the one under the cursor, and a net of them around it that tells the relief there.

use std::array::from_fn;

use super::{Click, Spot};

/// Of the net, in its texels.
pub const SIDE: usize = 64;
/// How many of the steps between them the view is high or, if that is less, wide, and how many texels of the view such a step has at most.
const STEPS: u32 = 320;
pub const WIDEST: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Net {
    /// The first of its texels.
    pub corner: [u32; 2],
    pub sides: [u32; 2],
    pub step: u32,
}

/// Their centres in the picture, from the top left, and the depth of each.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    /// Under the cursor.
    pub at: [f32; 2],
    pub depth: f32,
    pub corner: [f32; 2],
    pub step: [f32; 2],
    pub sides: [usize; 2],
    /// Row after row.
    pub net: Vec<f32>,
    /// The centre and the depth of each of the click's points.
    pub points: Vec<([f32; 2], f32)>,
}

/// Both ends are for what nothing was drawn to.
pub fn shows(depth: f32) -> bool {
    (f32::MIN_POSITIVE..1.).contains(&depth)
}

impl Spot {
    /// The click is in the middle of it, or nearer to the view's edge.
    pub fn net(self) -> Net {
        let step = ((self.size[0].min(self.size[1]) + STEPS / 2) / STEPS).clamp(1, WIDEST as u32);
        let sides = self.size.map(|side| (side / step).min(SIDE as u32));
        let corner = from_fn(|i| self.texel[i].saturating_sub(sides[i] * step / 2).min(self.size[i].saturating_sub(sides[i] * step)));
        Net { corner, sides, step }
    }

    /// `net`: of a column and a row.
    pub fn sample(self, depth: f32, net: impl Fn(usize, usize) -> f32) -> Sample {
        let Net { corner, sides, step } = self.net();
        let sides = sides.map(|side| side as usize);
        Sample {
            at: self.centre(self.texel),
            depth,
            corner: self.centre(corner),
            step: self.size.map(|side| step as f32 / side as f32),
            sides,
            net: (0..sides[1])
                .flat_map(|row| (0..sides[0]).map(move |column| (column, row)))
                .map(|(column, row)| net(column, row))
                .collect(),
            points: Vec::new(),
        }
    }

    fn centre(self, texel: [u32; 2]) -> [f32; 2] {
        from_fn(|i| (texel[i] as f32 + 0.5) / self.size[i] as f32)
    }
}

impl Click {
    /// `point`: the depth of its point with that number.
    pub fn sample(&self, spot: Spot, depth: f32, net: impl Fn(usize, usize) -> f32, point: impl Fn(usize) -> f32) -> Sample {
        let points = self.texels(spot).enumerate().map(|(at, texel)| (spot.centre(texel), point(at))).collect();
        Sample { points, ..spot.sample(depth, net) }
    }
}

impl Sample {
    /// Whether nearly all of the net lies right before the camera, for a depth that grows as told. None: it is empty.
    pub fn crowds(&self, reversed: bool) -> Option<bool> {
        // Nearer than 1.11 near planes. Told the wrong way, all that is farther than ten of them comes out there.
        const NEAREST: f32 = 0.9;
        let nears = self.net.iter().filter(|depth| shows(**depth)).map(|depth| if reversed { *depth } else { 1. - depth });
        let (all, near) = nears.fold((0, 0), |(all, near), depth| (all + 1, near + usize::from(depth > NEAREST)));
        (all > 0).then_some(near * 10 > all * 9)
    }

    /// Of a texture whose top is the screen's bottom.
    pub fn turned(mut self) -> Self {
        (self.at[1], self.corner[1], self.step[1]) = (1. - self.at[1], 1. - self.corner[1], -self.step[1]);
        self.points.iter_mut().for_each(|([_, y], _)| *y = 1. - *y);
        self
    }
}

#[test]
fn a_net_stays_in_its_view() {
    let net = |size, texel| Spot { size, texel }.net();
    assert_eq!(net([1920, 1080], [960, 540]), Net { corner: [864, 444], sides: [64; 2], step: 3 });
    assert_eq!(net([3840, 2160], [3839, 0]), Net { corner: [3840 - 448, 0], sides: [64; 2], step: 7 });
    assert_eq!(net([8, 6], [7, 0]), Net { corner: [0, 0], sides: [8, 6], step: 1 });
    assert_eq!(net([4, 2160], [1, 0]), Net { corner: [0, 0], sides: [4, 64], step: 1 });
}

#[test]
fn a_turned_sample_has_its_texels_where_the_screen_does() {
    let sample = Spot { size: [1920, 1080], texel: [960, 300] }.sample(0.5, |column, row| (column + row * 100) as f32);
    let place = |sample: &Sample, row: f32| sample.corner[1] + sample.step[1] * row;
    let turned = sample.clone().turned();
    assert_eq!(sample.net[64 * 3 + 5], 305.);
    for row in [0., 63.] {
        assert!((place(&sample, row) + place(&turned, row) - 1.).abs() < 1e-6);
    }
    assert!((sample.at[1] - place(&sample, 32.)).abs() < 1e-6 && (turned.at[1] - place(&turned, 32.)).abs() < 1e-6);
}
