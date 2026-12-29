//! A world's scene, as the DLL has it.

use std::{mem, sync::Arc};

use overlay_host::{Host, WorldCopy};
use types::Error;

use crate::{Aim, Distance, Event, Mark, Pick, Pixels, Result, Sight, desk::Scene, world::Lens};

#[derive(Default)]
pub struct Stage {
    /// Out for the marks to be cut from.
    atlas: Option<Arc<Pixels>>,
    lens: Option<Lens>,
    marks: Arc<[Mark]>,
    aim: Option<Aim>,
    markless: bool,
    asked: u32,
    /// Not answered yet.
    picking: Option<[u32; 2]>,
}

impl Stage {
    pub fn show(&mut self, host: &mut Host, scene: &Scene, tell: &mut dyn FnMut(Event)) -> Result<bool> {
        if let Some(atlas) = &scene.atlas {
            let damage = atlas.differs(self.atlas.as_deref());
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
        let aim = scene.aim.filter(|_| scene.atlas.is_some());
        if self.aim != aim {
            match host.aim(aim.map(aimed)).map_err(Error::from) {
                Ok(()) => {
                    host.hide_button(aim.map_or(0, |aim| aim.button))?;
                    self.aim = aim;
                }
                Err(Error::Unsupported(_)) => {}
                Err(error) => return Err(error.into()),
            }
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

fn copy(lens: Option<Lens>, marks: &[Mark]) -> WorldCopy {
    let (matrix, flip) = lens.map_or((0, false), |lens| (lens.matrix as u64, lens.flip));
    let marks = marks.iter().map(|&Mark { at, sprite }| overlay_host::Mark { at, from: 0, sprite }).collect();
    WorldCopy { matrix, flip, marks, ..Default::default() }
}

fn aimed(Aim { at, edge, line, middle, distance, reach, .. }: Aim) -> overlay_host::Aim {
    let (at, dots) = (at.map(|at| at.min(u16::MAX.into()) as u16), [edge, line, middle]);
    match distance {
        Some(Distance { ends, digits, from, scale }) => overlay_host::Aim { at, dots, ends, digits, from, scale, reach },
        None => overlay_host::Aim { at, dots, reach, ..Default::default() },
    }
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
