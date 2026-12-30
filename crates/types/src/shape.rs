//! What stands in the game's world at a mark. Here is how large it is; how it looks the app's `Shader` knows.

/// One for all the marks of a world with a body. In its own units: 0 is the place it stands on. The default has nothing in it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    /// How high it is, and its middle.
    pub top: f32,
    pub middle: f32,
    /// What its unit is in the game's.
    pub life: f32,
    /// Far away and up close it takes no less and no more of the picture's height.
    pub least: f32,
    pub most: f32,
    /// For the shader alone, its `Numbers`.
    pub numbers: [f32; Self::NUMBERS],
}

/// How a mark stands at its place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stand {
    #[default]
    Flat,
    /// The sprite's anchor is on the top of the shape that stands there.
    Over,
    /// The world's shape stands there. The shader gets the sprite and these bytes.
    Body([u8; 4]),
}

impl Default for Shape {
    fn default() -> Self {
        Self { top: 0., middle: 0., life: 0., least: 0., most: 0., numbers: [0.; Self::NUMBERS] }
    }
}

impl Shape {
    pub const NUMBERS: usize = 128;

    /// Nothing stands anywhere.
    pub fn is_empty(&self) -> bool {
        self.top <= 0.
    }

    /// Of its unit in the game's, where the picture is `tall` of those from bottom to top.
    pub fn size(&self, tall: f32) -> f32 {
        let of = |share: f32| share * tall / self.top;
        self.life.max(of(self.least)).min(of(self.most))
    }

    /// Where the middle of the one is that stands `at` a place, and where its top is. `up`: the world's axis.
    pub fn middle(&self, at: [f32; 3], up: usize, tall: f32) -> [f32; 3] {
        Self::raise(at, up, self.middle * self.size(tall))
    }

    pub fn head(&self, at: [f32; 3], up: usize, tall: f32) -> [f32; 3] {
        Self::raise(at, up, self.top * self.size(tall))
    }

    fn raise(mut at: [f32; 3], up: usize, by: f32) -> [f32; 3] {
        at[up] += by;
        at
    }
}

#[test]
fn it_is_life_size_between_its_least_and_its_most() {
    let shape = Shape { top: 2., middle: 1., life: 1., least: 0.1, most: 0.5, ..Shape::default() };
    assert_eq!([2., 10., 40.].map(|tall| shape.size(tall)), [0.5, 1., 2.]);
    assert_eq!(shape.middle([5.; 3], 2, 40.), [5., 5., 7.]);
    assert_eq!(shape.head([5.; 3], 1, 40.), [5., 9., 5.]);
    assert!(Shape::default().is_empty());
}
