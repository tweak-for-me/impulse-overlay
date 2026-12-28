//! A world's scene, as the DLL has it.

use std::{mem, sync::Arc};

use overlay_host::{Host, WorldCopy};
use types::{Error, Rect};

use crate::{Event, Mark, Pick, Pixels, Result, Sight, desk::Scene, world::Lens};

#[derive(Default)]
pub struct Stage {
    /// Out for the marks to be cut from.
    atlas: Option<Arc<Pixels>>,
    lens: Option<Lens>,
    marks: Arc<[Mark]>,
    markless: bool,
    asked: u32,
    /// Not answered yet.
    picking: Option<[u32; 2]>,
}

impl Stage {
    pub fn show(&mut self, host: &mut Host, scene: &Scene, tell: &mut dyn FnMut(Event)) -> Result<bool> {
        if let Some(atlas) = &scene.atlas {
            let known = self.atlas.as_ref().is_some_and(|known| Arc::ptr_eq(known, atlas));
            let damage = if known { None } else { damage(self.atlas.as_deref(), atlas) };
            // Asked anew each time: another renderer needs it again.
            if !host.update_atlas(atlas.size, damage, &atlas.bgra)? && damage.is_some() {
                return Ok(false);
            }
            self.atlas = Some(atlas.clone());
        }
        // Only now: a new mark may lie in a new part of the atlas.
        // Without an atlas of its own a world would show the parts of the one before.
        let marks = if scene.atlas.is_some() { scene.marks.clone() } else { Arc::default() };
        let same = Arc::ptr_eq(&self.marks, &marks) || self.marks.is_empty() && marks.is_empty();
        if self.lens != scene.lens || !same {
            match host.show(&copy(scene.lens, &marks)).map_err(Error::from) {
                Err(Error::Unsupported(_)) if !mem::replace(&mut self.markless, true) => tell(Event::Sight(Sight::Markless)),
                Ok(()) | Err(Error::Unsupported(_)) => {}
                Err(error) => return Err(error.into()),
            }
            (self.lens, self.marks) = (scene.lens, marks);
        }
        if let Some((count, at)) = scene.pick.filter(|(count, _)| *count != self.asked) {
            self.asked = count;
            self.picking = Some(at);
            if let Err(error) = host.pick(at) {
                self.picking = None;
                let pick = match Error::from(error) {
                    Error::Unsupported(_) => Pick::Unsupported,
                    error => Pick::Missed(error.to_string()),
                };
                tell(Event::Picked { at, pick });
            }
        }
        if let Some(at) = self.picking
            && let Some(pick) = host.picked()
        {
            self.picking = None;
            // Of a world that has ended otherwise.
            if scene.pick.is_some() {
                tell(Event::Picked { at, pick: answer(pick) });
            }
        }
        Ok(true)
    }
}

/// The rows that differ: an atlas grows by a sprite at a time, and the game's thread copies what is new.
fn damage(old: Option<&Pixels>, new: &Pixels) -> Option<Rect> {
    let Some(old) = old.filter(|old| old.size == new.size) else { return Some(Rect::full(new.size)) };
    let row = new.size.0 as usize * 4;
    let differs = |row: &(usize, (&[u8], &[u8]))| row.1.0 != row.1.1;
    let mut rows = old.bgra.chunks(row).zip(new.bgra.chunks(row)).enumerate().filter(differs).map(|(at, _)| at as u32);
    let first = rows.next()?;
    Some(Rect(0, first, new.size.0, rows.next_back().unwrap_or(first) + 1))
}

fn copy(lens: Option<Lens>, marks: &[Mark]) -> WorldCopy {
    let (matrix, flip) = lens.map_or((0, false), |lens| (lens.matrix as u64, lens.flip));
    let marks = marks.iter().map(|&Mark { at, sprite }| overlay_host::Mark { at, from: 0, sprite }).collect();
    WorldCopy { matrix, flip, marks, ..Default::default() }
}

fn answer(pick: overlay_host::Pick) -> Pick {
    use overlay_host::Pick as Answer;
    match pick {
        Answer::Point(at) => Pick::Point(at),
        Answer::Clear => Pick::Sky,
        Answer::NoCamera => Pick::Missed("no camera in this frame".into()),
        Answer::NoDepth(why) => Pick::Missed(why),
        Answer::Changed => Pick::Missed("the camera changed meanwhile".into()),
        Answer::Failed => Pick::Missed("the DLL could not read it".into()),
    }
}

#[cfg(test)]
#[test]
fn only_the_rows_that_differ_go_to_the_game() {
    let pixels = |lit: &[usize]| {
        let mut bgra = vec![0; 4 * 4 * 8];
        lit.iter().for_each(|&at| bgra[at] = 1);
        Pixels { size: (4, 8), bgra, damage: None }
    };
    let old = pixels(&[0]);
    assert_eq!(damage(None, &old), Some(Rect::full((4, 8))));
    assert_eq!(damage(Some(&old), &pixels(&[0])), None);
    assert_eq!(damage(Some(&old), &pixels(&[0, 16 * 3 + 5])), Some(Rect(0, 3, 4, 4)));
    assert_eq!(damage(Some(&old), &pixels(&[0, 16 * 2, 16 * 5 + 15])), Some(Rect(0, 2, 4, 6)));
}
