use std::sync::atomic::{
    AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

/// A picture the host repaints. One number says all of it: a reader never gets half of a change.
#[repr(transparent)]
pub struct Layer(AtomicU64);

/// The last whole frame of a layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Picture {
    /// The set of textures it lies in, from 1. A new size is a new surface; two layers never have the same. The one before lives
    /// until a frame of the next is shown.
    pub surface: u32,
    pub slot: u32,
    /// Up to 32767.
    pub width: u32,
    pub height: u32,
}

impl Picture {
    /// A previous API's surface can still be published when the game changes renderers.
    const MAPPED: u32 = 1 << 30;
    const GPU: u32 = 1 << 29;
    const KMT: u32 = 1 << 28;
    const COPY: u32 = 1 << 27;

    pub fn valid_number(number: u32) -> bool {
        (1..Self::COPY).contains(&number)
    }

    pub fn d3d12(mut self) -> Self {
        self.surface |= Self::COPY;
        self
    }

    /// A named D3D12 resource, not a D3D11 texture, regardless of the reader API.
    pub fn is_d3d12(surface: u32) -> bool {
        surface & Self::COPY != 0
    }

    pub fn new(api: crate::Api, number: u32, width: u32, height: u32) -> Self {
        let surface = number | if api.supports_pixels() { Self::MAPPED } else { 0 };
        Self { surface, slot: 0, width, height }
    }

    pub fn shared(mut self, api: crate::Api) -> Self {
        self.surface |= Self::GPU | if api == crate::Api::D3D9 { Self::KMT } else { 0 };
        self
    }

    pub fn pixels(surface: u32) -> bool {
        surface & (Self::MAPPED | Self::GPU) == Self::MAPPED
    }

    pub fn kmt(self) -> bool {
        self.surface & Self::KMT != 0
    }

    pub fn interop(surface: u32) -> bool {
        surface & (Self::MAPPED | Self::GPU) == Self::MAPPED | Self::GPU
    }

    pub fn serves(self, api: crate::Api) -> bool {
        (!Self::is_d3d12(self.surface) || api.supports_copy())
            && (self.surface & Self::MAPPED != 0) == api.supports_pixels()
            && (!Self::interop(self.surface) || self.kmt() == (api == crate::Api::D3D9))
    }
}

impl Layer {
    fn encode(Picture { surface, slot, width, height }: Picture) -> u64 {
        (surface as u64) << 33 | (width as u64) << 18 | (height as u64) << 3 | slot as u64
    }

    pub fn show(&self, picture: Picture) {
        self.0.store(Self::encode(picture), Release);
    }

    pub fn snapshot(&self) -> LayerState {
        LayerState(self.0.load(Acquire))
    }

    /// A late GPU completion must not undo a hide or replacement.
    pub fn replace(&self, previous: LayerState, picture: Picture) -> Option<LayerState> {
        let next = Self::encode(picture);
        self.0.compare_exchange(previous.0, next, Release, Acquire).ok().map(|_| LayerState(next))
    }

    pub fn hide(&self) {
        // Surface zero stays invisible. The low word revokes even the first pending frame.
        static HIDDEN: AtomicU32 = AtomicU32::new(1);
        let stamp = HIDDEN.fetch_add(1, Relaxed);
        self.0.store(u64::from(stamp), Release);
    }

    pub fn picture(&self) -> Option<Picture> {
        self.snapshot().picture()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct LayerState(u64);

impl LayerState {
    pub fn picture(self) -> Option<Picture> {
        let all = self.0;
        let part = |shift: u32, bits: u32| (all >> shift) as u32 & ((1 << bits) - 1);
        let picture = Picture { surface: (all >> 33) as u32, slot: part(0, 3), width: part(18, 15), height: part(3, 15) };
        (picture.surface != 0 && picture.width != 0 && picture.height != 0 && picture.slot < crate::SLOTS as u32).then_some(picture)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_surface_does_not_change_transport() {
        use crate::Api::*;
        let layer = Layer(AtomicU64::new(0));
        let pixels = Picture::new(OpenGl, 1, 32, 32);
        layer.show(pixels);
        assert_eq!(layer.picture(), Some(pixels));
        assert!(Picture::pixels(pixels.surface));
        assert!(!Picture::pixels(pixels.shared(OpenGl).surface));
        assert!(!Picture::pixels(Picture::new(D3D12, 1, 32, 32).surface));
        assert!(pixels.serves(D3D9));
        let gpu = Picture::new(Vulkan, 1, 32, 32);
        assert!(!Picture::is_d3d12(gpu.surface));
        assert!(Picture::is_d3d12(gpu.d3d12().surface));
        assert!(!Picture::valid_number(Picture::COPY));
        assert!(!Picture::interop(gpu.d3d12().surface));
        assert!(gpu.d3d12().serves(Vulkan));
        assert!(gpu.d3d12().serves(D3D12));
        assert!(!gpu.d3d12().serves(D3D11));
        assert!(!gpu.d3d12().serves(OpenGl));
        assert!(!gpu.d3d12().serves(D3D9));
        layer.show(gpu.d3d12());
        assert_eq!(layer.picture(), Some(gpu.d3d12()));
        assert!(!pixels.serves(D3D11));
        assert!(!pixels.shared(D3D9).serves(OpenGl));
        assert!(!pixels.shared(OpenGl).serves(D3D9));
        assert!(pixels.shared(OpenGl).serves(OpenGl));
        assert!(pixels.shared(D3D9).serves(D3D9));
        layer.show(Picture { slot: crate::SLOTS as u32, ..pixels });
        assert_eq!(layer.picture(), None);
    }

    #[test]
    fn a_picture_comes_back_whole() {
        let layer = Layer(AtomicU64::new(0));
        assert_eq!(layer.picture(), None);
        for picture in
            [Picture { surface: 1, slot: 0, width: 1, height: 1 }, Picture { surface: u32::MAX >> 1, slot: 5, width: 16384, height: 32767 }]
        {
            layer.show(picture);
            assert_eq!(layer.picture(), Some(picture));
        }
        layer.hide();
        assert_eq!(layer.picture(), None);
    }
}
