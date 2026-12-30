//! CPU images use the same session-wide surface numbers as direct renders.

#[cfg(test)]
mod tests;

use std::sync::atomic::Ordering::Relaxed;

use protocol::{Picture, pixels};

use crate::{
    Api, Direct, Host, Mapping, Options, Publication, Rect, Region, Result, Session,
    damage::{self, Patches},
    images,
    storage::Onto,
};

fn validate(size: (u32, u32), pixels: &[u8]) -> Result<()> {
    if !pixels::valid_size(size) {
        return Err("invalid surface size".into());
    }
    if pixels.len() != size.0 as usize * size.1 as usize * 4 {
        return Err("wrong number of pixels".into());
    }
    Ok(())
}

pub(crate) struct Uploads {
    gpu: images::Cache,
    force_pixels: bool,
}

pub(crate) struct Surface {
    target: (Api, u64),
    generation: u64,
    gpu: Option<images::Images>,
    pub(crate) mapping: Mapping,
    patches: Patches,
    missed: u32,
}

pub(crate) enum Change {
    Update(Option<Rect>),
    Replace,
}

impl Host {
    /// Supply the complete, tightly packed premultiplied BGRA8 image. Damage is relative to the last attempt.
    /// `None` means unchanged. Returns `true` only on publication. Retry a busy write with `None`.
    pub fn update(&mut self, size: (u32, u32), damage: Option<Rect>, pixels: &[u8]) -> Result<bool> {
        self.upload(size, Change::Update(damage), pixels, None)
    }

    /// Queue a complete BGRA8 image on D3D11. Damage is relative to the last attempt.
    /// On `false` retry the latest image, repeating the rectangle if unchanged.
    /// On `true` drive `poll` while `pending()` or use `wait`, even after the last repaint.
    pub fn submit_pixels(&mut self, size: (u32, u32), damage: Rect, pixels: &[u8]) -> Result<bool> {
        validate(size, pixels)?;
        images::check_size(size)?;
        if let Some(surface) = &mut self.picture {
            surface.invalidate_for_async();
        }
        self.direct.submit_pixels(&mut self.session, size, damage, pixels).inspect_err(|_| self.direct.reset_pixels())
    }

    /// Force fresh storage, even at the same size. Keep the last image on failure.
    pub fn replace(&mut self, size: (u32, u32), pixels: &[u8]) -> Result<()> {
        if self.upload(size, Change::Replace, pixels, None)? { Ok(()) } else { Err("renderer changed during upload".into()) }
    }

    /// `regions` go out along with the pixels.
    pub(crate) fn upload(&mut self, size: (u32, u32), change: Change, pixels: &[u8], regions: Option<&[Region]>) -> Result<bool> {
        self.direct.reset_pixels();
        let onto = Onto::Picture(regions);
        let changed = self.uploads.write(&mut self.session, &mut self.picture, onto, size, change, pixels)?;
        if changed {
            self.direct = Direct::default();
        }
        Ok(changed)
    }

    /// Same damage rules as `update`, independent of the UI picture.
    pub fn update_atlas(&mut self, size: (u32, u32), damage: Option<Rect>, pixels: &[u8]) -> Result<bool> {
        self.uploads.write(&mut self.session, &mut self.atlas, Onto::Atlas, size, Change::Update(damage), pixels)
    }

    pub fn copy_queue(&self) -> bool {
        self.picture.as_ref().is_some_and(Surface::copy_queue)
    }

    pub fn transport(&self) -> &'static str {
        let block = self.session.block();
        let Some(picture) = block.picture.picture().or_else(|| block.atlas.picture()) else { return "idle" };
        if Picture::interop(picture.surface) {
            "interop"
        } else if Picture::pixels(picture.surface) {
            "pixels"
        } else {
            "shared"
        }
    }
}

impl Uploads {
    pub fn new(options: &Options) -> Self {
        Self { gpu: images::Cache::new(options.force_d3d11), force_pixels: options.force_pixels }
    }

    fn open(&mut self, session: &mut Session, size: (u32, u32), interop: bool) -> Result<Surface> {
        let generation = session.generation();
        let target @ (api, adapter) = session.target()?;
        let next = Picture::new(api, session.next_surface()?, size.0, size.1);
        let id = session.block().session.load(Relaxed);
        let images = if !api.supports_pixels() {
            Some(self.gpu.images(session.block(), api, adapter, next)?)
        } else if interop && adapter != 0 && !self.force_pixels {
            self.gpu.images(session.block(), api, adapter, next.shared(api)).ok()
        } else {
            None
        };
        let (next, gpu) = images.map_or((next, None), |(picture, images)| (picture, Some(images)));
        let mapping = Mapping::new(id, next)?;
        mapping.view().set_generation(generation);
        if let Some(images) = &gpu {
            images.tell(mapping.view());
        }
        Ok(Surface { target, generation, gpu, mapping, patches: damage::full(size), missed: 0 })
    }

    fn write(
        &mut self,
        session: &mut Session,
        current: &mut Option<Surface>,
        onto: Onto,
        size: (u32, u32),
        change: Change,
        pixels: &[u8],
    ) -> Result<bool> {
        validate(size, pixels)?;
        self.gpu.retire();
        let mut interop = true;
        let mut recovering = false;
        if let Some(surface) = current.as_mut().filter(|s| s.matches(session)) {
            let failed = surface.mapping.view().failed();
            if failed && surface.copy_queue() {
                self.gpu.reject_import(surface.target.0, surface.target.1);
            }
            // A pixel fallback applies only to this layer on this renderer.
            interop = surface.gpu.is_some() && !failed;
            if let Change::Update(damage) = change
                && !failed
                && surface.mapping.size() == size
            {
                // Old pixels may still go to new places.
                if damage.is_none() && surface.missed == 0 && !matches!(onto, Onto::Picture(Some(_))) {
                    return Ok(false);
                }
                let shared = Picture::interop(surface.publication().surface);
                match surface.fill(session, onto, pixels, damage) {
                    Ok(()) if !shared || surface.missed < 8 => return Ok(surface.missed == 0),
                    Err(_) if !surface.matches(session) => interop = true,
                    Err(_) if !shared && surface.lost_device() => recovering = true,
                    Err(error) if !shared => return Err(error),
                    _ => interop = false,
                }
            }
        }
        let full = Some(Rect::full(size));
        let mut next = self.open(session, size, interop)?;
        if let Err(error) = next.fill(session, onto, pixels, full) {
            let stale = !next.matches(session);
            let shared = Picture::interop(next.publication().surface);
            if !stale && !shared && (!next.lost_device() || recovering && !next.copy_queue()) {
                return Err(error);
            }
            next = self.open(session, size, stale)?;
            if let Err(error) = next.fill(session, onto, pixels, full) {
                // Changed once more: the next update starts anew.
                return if next.matches(session) { Err(error) } else { Ok(false) };
            }
        }
        if next.publication().revision == 0 {
            return Err("no free slot on a new surface".into());
        }
        *current = Some(next);
        Ok(true)
    }
}

impl Surface {
    fn invalidate_for_async(&mut self) {
        if !self.target.0.supports_pixels() {
            // A switch back before poll must catch up even on an unchanged retry.
            self.patches = damage::full(self.mapping.size());
            self.missed = 1;
        }
    }

    fn matches(&self, session: &Session) -> bool {
        self.generation == session.generation() && session.target().ok() == Some(self.target)
    }

    /// Its picture is out and the renderer can draw it.
    pub fn valid(&self, session: &Session) -> bool {
        self.matches(session) && !self.mapping.view().failed() && self.publication().revision != 0
    }

    fn lost_device(&self) -> bool {
        self.gpu.as_ref().is_some_and(images::Images::failed)
    }

    fn copy_queue(&self) -> bool {
        matches!(self.gpu, Some(images::Images::Copy(_)))
    }

    pub fn publication(&self) -> Publication {
        self.mapping.publication()
    }

    fn fill(&mut self, session: &Session, onto: Onto, pixels: &[u8], damage: Option<Rect>) -> Result<()> {
        let size = self.mapping.size();
        let full = Rect::full(size);
        let damage = damage.map(|r| damage::accumulate(&mut self.patches, size, r));
        let slot = self.mapping.publish(session.block(), onto, |view, picture, revision| {
            let slot = picture.slot as usize;
            let patch = self.patches[slot].unwrap_or(full);
            let written = if let Some(images) = &self.gpu {
                images.paint(view, picture, revision, pixels, patch)?
            } else {
                // Pixel readers patch their last publication, not the slot's last contents.
                let damage = damage.filter(|_| self.missed == 0).unwrap_or(full);
                view.write(slot, pixels, size.0, revision, patch, damage)
            };
            if written && (self.generation != session.generation() || self.target != session.target()?) {
                return Err("renderer changed during upload".into());
            }
            Ok(written)
        })?;
        if let Some(slot) = slot {
            self.patches[slot] = None;
            self.missed = 0;
        } else {
            self.missed = self.missed.saturating_add(1);
        }
        Ok(())
    }
}
