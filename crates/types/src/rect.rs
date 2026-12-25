/// Left and top inclusive, right and bottom exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect(pub u32, pub u32, pub u32, pub u32);

impl Rect {
    pub fn full((width, height): (u32, u32)) -> Self {
        Self(0, 0, width, height)
    }

    pub fn union(self, other: Self) -> Self {
        Self(self.0.min(other.0), self.1.min(other.1), self.2.max(other.2), self.3.max(other.3))
    }

    pub fn valid(self, (width, height): (u32, u32)) -> bool {
        self.0 < self.2 && self.1 < self.3 && self.2 <= width && self.3 <= height
    }

    /// Of its first byte in a BGRA8 image `width` pixels wide, its rows without gaps.
    pub fn offset(self, width: u32) -> usize {
        (self.1 as usize * width as usize + self.0 as usize) * 4
    }
}
