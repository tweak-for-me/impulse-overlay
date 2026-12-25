//! Tile snapshots: what one physical slot has already drawn.

#[cfg(test)]
mod tests;

use protocol::pixels;

use crate::{Rect, Result, images};

/// One tile of the caller's frame. A new `revision` says its pixels differ from the last frame that carried the old one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tile {
    pub bounds: Rect,
    pub revision: u64,
}

/// The last successful snapshot of one physical slot. Keep one per slot, in the order the slots are written.
///
/// The inputs are authoritative: the caller's tiles must cover every changed pixel, old footprints included, and any change
/// outside the tiles must go through a full write. Cold, resized, repacked, reordered and recounted frames repaint fully.
#[derive(Default)]
pub struct TileHistory {
    /// `(0, 0)` is no snapshot: it is never a valid size.
    size: (u32, u32),
    tiles: Vec<Tile>,
}

pub(crate) fn validate(size: (u32, u32), tiles: &[Tile]) -> Result<()> {
    if !pixels::valid_size(size) {
        return Err("invalid surface size".into());
    }
    images::check_size(size)?;
    if tiles.iter().any(|tile| !tile.bounds.valid(size)) {
        return Err("tile outside the surface".into());
    }
    Ok(())
}

impl TileHistory {
    /// Call `draw` with the bounding union of the tiles this slot has not seen: `None` when nothing changed,
    /// the whole surface when there is no comparable snapshot. The snapshot is kept only if `draw` succeeds.
    pub fn repaint(&mut self, size: (u32, u32), tiles: &[Tile], draw: impl FnOnce(Option<Rect>) -> Result<()>) -> Result<()> {
        validate(size, tiles).inspect_err(|_| self.invalidate())?;
        self.repaint_validated(size, tiles, draw)
    }

    fn damage(&self, size: (u32, u32), tiles: &[Tile]) -> Option<Rect> {
        if self.size != size || self.tiles.len() != tiles.len() {
            return Some(Rect::full(size));
        }
        let mut damage: Option<Rect> = None;
        for (old, new) in self.tiles.iter().zip(tiles) {
            if old.bounds != new.bounds {
                return Some(Rect::full(size));
            }
            if old.revision != new.revision {
                damage = Some(damage.map_or(new.bounds, |r| r.union(new.bounds)));
            }
        }
        damage
    }

    pub(crate) fn repaint_validated(
        &mut self,
        size: (u32, u32),
        tiles: &[Tile],
        draw: impl FnOnce(Option<Rect>) -> Result<()>,
    ) -> Result<()> {
        let stale = self.damage(size, tiles);
        // An error or unwind in `draw` leaves the slot unknown.
        self.invalidate();
        draw(stale)?;
        self.size = size;
        self.tiles.extend_from_slice(tiles);
        Ok(())
    }

    /// Forget the slot's contents without releasing its storage.
    pub fn invalidate(&mut self) {
        self.size = (0, 0);
        self.tiles.clear();
    }
}
