//! The host's UI: parts of its picture, each at a place of its own.

use protocol::{Api, Block, LayoutCopy, pixels::Rect};

use crate::draw::{Quad, Scene, UI};

#[derive(Default)]
pub struct Ui {
    copy: LayoutCopy,
    /// Of the layout in the last frame, 0 without one.
    pub revision: u32,
}

impl Ui {
    /// `size`: of the frame.
    pub fn show(&mut self, block: &Block, api: Api, size: [f32; 2], scene: &mut Scene) {
        self.revision = 0;
        let Some((picture, revision, regions)) = self.copy.read(&block.layout, &block.picture) else { return };
        if !picture.serves(api) {
            return;
        }
        self.revision = revision;
        let atlas = [picture.width as f32, picture.height as f32];
        let seen = regions.iter().filter_map(|region| {
            let Rect(x, y, right, bottom) = region.source;
            let extent = [(right - x) as f32, (bottom - y) as f32];
            Quad::seen(region.at.map(|n| n as f32), extent, size, [x as f32, y as f32], atlas)
        });
        scene.push(UI, picture, seen);
    }
}

#[cfg(test)]
mod tests {
    use protocol::{MAX_MARKS, MAX_REGIONS, Picture, Region};

    use super::*;

    #[test]
    fn the_regions_in_the_frame_are_one_batch_over_the_most_marks() -> Result<(), &'static str> {
        const FRAME: [f32; 2] = [1920., 1080.];
        // SAFETY: zero is the protocol's initial state.
        let block: Block = unsafe { std::mem::zeroed() };
        block.picture.show(Picture::new(Api::D3D12, 2, 64, 32));
        let (mut ui, mut scene) = (Ui::default(), Scene::default());
        let mut lay_out = |regions: &[Region]| {
            block.layout.regions((64, 32), regions)?;
            scene.clear(&block);
            let mark = Quad { place: [0.; 4], part: [0.; 4], tint: [1.; 4] };
            assert_eq!(scene.push(1, Picture::new(Api::D3D12, 1, 16, 16), std::iter::repeat_n(mark, MAX_MARKS)), MAX_MARKS);
            ui.show(&block, Api::D3D12, FRAME, &mut scene);
            let part = scene.quads.get(MAX_MARKS).map(|quad| quad.part);
            Ok::<_, &'static str>((
                scene.batches[1..].iter().map(|batch| (batch.layer, batch.first, batch.count)).collect::<Vec<_>>(),
                part,
            ))
        };
        let tile = Region { source: Rect(32, 0, 48, 16), at: [-1, 2] };
        let off = Region { at: [-16, 0], ..tile };
        assert_eq!(lay_out(&vec![tile; MAX_REGIONS])?, (vec![(UI, MAX_MARKS, MAX_REGIONS)], Some([0.5, 0., 0.25, 0.5])));
        assert_eq!(lay_out(&[off, tile, off])?.0, [(UI, MAX_MARKS, 1)]);
        assert_eq!(lay_out(&[])?, (vec![], None));
        Ok(())
    }
}
