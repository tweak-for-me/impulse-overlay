//! One UI picture, placed whole or in ordered, pixel-aligned pieces.

use std::{
    hint::spin_loop,
    sync::atomic::{
        AtomicI32, AtomicU32, AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
        fence,
    },
};

use crate::{
    Layer, Picture,
    pixels::{self, Rect},
};

pub const MAX_REGIONS: usize = 1024;

/// Looks at a layout being written: microseconds, unless its writer was switched out. Then a frame goes without the UI.
const LOOKS: usize = 256;

/// A rectangle in UI texture pixels, placed 1:1 at a render-target pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub source: Rect,
    pub at: [i32; 2],
}

#[repr(C)]
struct Cell {
    source: AtomicU64,
    at: [AtomicI32; 2],
}

/// One writer serializes `regions`, `swap` and `place`. To repack, `swap`, or hide the picture, set the layout and publish.
#[repr(C)]
pub struct Layout {
    version: AtomicU32,
    /// Zero selects the entire picture, including after a resize.
    extent: AtomicU32,
    origin: [AtomicI32; 2],
    count: AtomicU32,
    cells: [Cell; MAX_REGIONS],
}

fn extent((w, h): (u32, u32)) -> u32 {
    w << 16 | h
}

impl Layout {
    pub fn place(&self, x: i32, y: i32) {
        self.write(|| {
            self.extent.store(0, Relaxed);
            self.origin[0].store(x, Relaxed);
            self.origin[1].store(y, Relaxed);
        });
    }

    pub fn regions(&self, size: (u32, u32), regions: &[Region]) -> Result<u32, &'static str> {
        self.swap(size, regions, || {})
    }

    /// `picture` publishes the picture of `regions`: a reader gets both or neither.
    pub fn swap(&self, size: (u32, u32), regions: &[Region], picture: impl FnOnce()) -> Result<u32, &'static str> {
        if !pixels::valid_size(size) {
            return Err("invalid UI atlas size");
        }
        if regions.len() > MAX_REGIONS {
            return Err("too many UI regions");
        }
        if !regions.iter().all(|r| r.source.valid(size)) {
            return Err("empty or out-of-bounds UI source");
        }
        Ok(self.write(|| {
            picture();
            self.extent.store(extent(size), Relaxed);
            self.count.store(regions.len() as u32, Relaxed);
            for (cell, region) in self.cells.iter().zip(regions) {
                cell.source.store(pixels::pack(region.source), Relaxed);
                cell.at[0].store(region.at[0], Relaxed);
                cell.at[1].store(region.at[1], Relaxed);
            }
        }))
    }

    fn write(&self, update: impl FnOnce()) -> u32 {
        let odd = self.version.load(Relaxed) | 1;
        self.version.store(odd, Relaxed);
        fence(Release);
        update();
        let next = odd.wrapping_add(1);
        self.version.store(next, Release);
        next
    }
}

#[derive(Default)]
pub struct LayoutCopy {
    known: Option<(u32, u32)>,
    regions: Vec<Region>,
}

impl LayoutCopy {
    /// The picture sample must be inside the version check even on a cache hit: a repack can keep the same size.
    pub fn read(&mut self, layout: &Layout, layer: &Layer) -> Option<(Picture, u32, &[Region])> {
        for _ in 0..LOOKS {
            let version = layout.version.load(Acquire);
            if version & 1 == 0 {
                let picture = self.look(layout, layer, version);
                fence(Acquire);
                if layout.version.load(Relaxed) == version {
                    return picture.map(|picture| (picture, version, &*self.regions));
                }
                self.known = None;
            }
            spin_loop();
        }
        None
    }

    fn look(&mut self, layout: &Layout, layer: &Layer, version: u32) -> Option<Picture> {
        let picture = layer.picture()?;
        let size = (picture.width, picture.height);
        let key = (version, extent(size));
        if self.known != Some(key) {
            self.known = None;
            self.regions.clear();
            let expected = layout.extent.load(Relaxed);
            if expected == 0 {
                self.regions.push(Region { source: Rect::full(size), at: layout.origin.each_ref().map(|v| v.load(Relaxed)) });
            } else {
                if expected != key.1 {
                    return None;
                }
                let cells = layout.cells.get(..layout.count.load(Relaxed) as usize)?;
                self.regions.reserve(cells.len());
                for cell in cells {
                    let source = pixels::unpack(cell.source.load(Relaxed));
                    if !source.valid(size) {
                        return None;
                    }
                    self.regions.push(Region { source, at: cell.at.each_ref().map(|v| v.load(Relaxed)) });
                }
            }
            self.known = Some(key);
        }
        Some(picture)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::Api;

    fn fixture() -> (Box<Layout>, Layer, LayoutCopy) {
        // SAFETY: both shared structures contain only atomics and start zeroed.
        let (layout, layer): (Box<Layout>, Layer) = unsafe { (Box::new_zeroed().assume_init(), std::mem::zeroed()) };
        layer.show(Picture::new(Api::D3D11, 1, 8, 4));
        (layout, layer, LayoutCopy::default())
    }

    #[test]
    fn whole_tracks_resize_but_regions_require_their_own_size() {
        let (layout, layer, mut copy) = fixture();
        let source = Rect(0, 0, 8, 4);
        assert_eq!(copy.read(&layout, &layer).unwrap().2, &[Region { source, at: [0, 0] }]);
        let region = Region { source: Rect(3, 0, 6, 4), at: [-2, 40] };
        let id = layout.regions((8, 4), &[region]).unwrap();
        assert_eq!(copy.read(&layout, &layer), Some((layer.picture().unwrap(), id, &[region][..])));
        layer.show(Picture::new(Api::D3D11, 2, 9, 4));
        assert!(copy.read(&layout, &layer).is_none());
        layout.place(-1, 2);
        assert_eq!(copy.read(&layout, &layer).unwrap().2, &[Region { source: Rect(0, 0, 9, 4), at: [-1, 2] }]);
        layout.regions((9, 4), &[]).unwrap();
        assert!(copy.read(&layout, &layer).unwrap().2.is_empty());
        assert!(layer.picture().is_some());
    }

    #[test]
    fn a_picture_never_comes_with_the_regions_of_another() {
        const SLOTS: u32 = crate::SLOTS as u32;
        let (layout, layer, mut copy) = fixture();
        let show = |step: u32| {
            let region = Region { source: Rect(0, 0, 8, 4), at: [(step % SLOTS) as i32, 0] };
            layout.swap((8, 4), &[region], || layer.show(Picture { slot: step % SLOTS, ..Picture::new(Api::D3D11, 1, 8, 4) })).unwrap();
        };
        show(0);
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| (0..200_000).for_each(show));
            let mut seen = 0;
            while !writer.is_finished() {
                if let Some((picture, _, regions)) = copy.read(&layout, &layer) {
                    assert_eq!(picture.slot as i32, regions[0].at[0]);
                    seen += 1;
                }
            }
            assert!(seen > 0);
        });
    }

    #[test]
    fn invalid_input_keeps_the_previous_list_and_corrupt_memory_is_not_drawn() {
        let (layout, layer, mut copy) = fixture();
        let r = Region { source: Rect(0, 0, 8, 4), at: [i32::MIN, i32::MAX] };
        let id = layout.regions((8, 4), &[r]).unwrap();
        assert!(layout.regions((8, 4), &vec![r; MAX_REGIONS + 1]).is_err());
        assert!(layout.regions((0, 0), &[]).is_err());
        for source in [Rect(1, 1, 1, 3), Rect(1, 0, u32::MAX, 2), Rect(0, 0, 8, 5)] {
            assert!(layout.regions((8, 4), &[Region { source, ..r }]).is_err());
        }
        assert_eq!(copy.read(&layout, &layer), Some((layer.picture().unwrap(), id, &[r][..])));
        layout.version.store(id + 1, Release);
        assert!(copy.read(&layout, &layer).is_none());
        layout.count.store(u32::MAX, Relaxed);
        layout.version.store(id + 2, Release);
        assert!(copy.read(&layout, &layer).is_none());
        layout.count.store(1, Relaxed);
        layout.cells[0].source.store(0, Relaxed);
        assert!(copy.read(&layout, &layer).is_none());
    }
}
