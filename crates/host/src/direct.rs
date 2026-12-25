use protocol::SLOTS;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D};

use crate::{
    Host, Publication, Rect, Region, Result, Session,
    damage::{self, Patches},
    publisher::Publisher,
    tiles::{self, Tile, TileHistory},
};

struct Writer {
    publisher: Publisher,
    device: ID3D11Device,
    owned: bool,
    size: (u32, u32),
    patches: Option<Patches>,
    tiles: Option<[TileHistory; SLOTS as usize]>,
}

#[derive(Default)]
pub(crate) struct Direct {
    writer: Option<Writer>,
    previous: Option<Publisher>,
}

impl Direct {
    pub fn publication(&self) -> Publication {
        self.previous
            .as_ref()
            .or_else(|| self.writer.as_ref().map(|w| &w.publisher))
            .map(Publisher::publication)
            .filter(|p| p.revision != 0)
            .unwrap_or_default()
    }

    /// Its picture is out and the renderer can draw it.
    pub fn valid(&self, session: &Session) -> bool {
        self.previous.is_none() && self.writer.as_ref().is_some_and(|w| w.publisher.valid(session.block()))
    }

    pub fn reset_pixels(&mut self) {
        if let Some(writer) = &mut self.writer {
            writer.patches = None;
        }
    }

    pub fn submit_pixels(&mut self, session: &mut Session, size: (u32, u32), damage: Rect, pixels: &[u8]) -> Result<bool> {
        let writer = self.prepare(session, None, size)?;
        let patches = writer.patches.get_or_insert_with(|| damage::full(size));
        damage::accumulate(patches, size, damage);
        writer.publisher.submit_slot(session.block(), |slot, context, image| {
            // Later damage must survive even if this submission is still pending.
            let patch = patches[slot].take().unwrap_or(Rect::full(size));
            // SAFETY: the writer owns BGRA slots of the validated size; patches never span resizes.
            unsafe { gpu::write(context, image, size.0, pixels, patch) };
            Ok(())
        })
    }

    fn prepare(&mut self, session: &mut Session, supplied: Option<&ID3D11Device>, size: (u32, u32)) -> Result<&mut Writer> {
        let reusable = self.writer.as_ref().filter(|w| {
            let matches = supplied.map_or(w.owned, |device| !w.owned && device == &w.device);
            // The adapter's LUID can outlive the host's device.
            matches && w.publisher.valid(session.block()) && (!w.owned || gpu::alive(&w.device))
        });
        if reusable.is_none_or(|w| w.size != size) {
            let device = match supplied {
                Some(device) => device.clone(),
                None => {
                    let (api, adapter) = session.target()?;
                    if api.supports_pixels() || adapter == 0 {
                        return Err("direct rendering needs a D3D11, D3D12 or Vulkan target".into());
                    }
                    match reusable {
                        Some(w) => w.device.clone(),
                        None => gpu::d3d11(adapter)?,
                    }
                }
            };
            let number = session.next_surface()?;
            // SAFETY: this thread owns the device or the render_on caller guarantees serialization.
            let publisher = unsafe { Publisher::new(session.block(), |b| &b.picture, number, &device, size)? };
            let next = Writer { publisher, device, owned: supplied.is_none(), size, patches: None, tiles: None };
            // Two resizes may arrive before even the first replacement is ready.
            if let Some(mut old) = self.writer.replace(next)
                && old.publisher.publication().revision != 0
            {
                old.publisher.cancel();
                self.previous = Some(old.publisher);
            }
        }
        self.writer.as_mut().ok_or_else(|| "no producer".into())
    }
}

impl Host {
    /// Draw the whole premultiplied BGRA8 frame. A busy host returns `false` without calling `draw`.
    /// The target belongs to the host. Do not write it after the callback returns.
    pub fn render(&mut self, size: (u32, u32), draw: impl FnOnce(&ID3D11DeviceContext, &ID3D11Texture2D) -> Result<()>) -> Result<bool> {
        self.draw(None, size, draw)
    }

    /// Like `render`, using the application's own device on the renderer's adapter.
    ///
    /// # Safety
    /// Serialize every use of the device's immediate context on this thread, including `poll` and `wait`.
    pub unsafe fn render_on(
        &mut self,
        device: &ID3D11Device,
        size: (u32, u32),
        draw: impl FnOnce(&ID3D11DeviceContext, &ID3D11Texture2D) -> Result<()>,
    ) -> Result<bool> {
        self.draw(Some(device), size, draw)
    }

    fn draw(
        &mut self,
        device: Option<&ID3D11Device>,
        size: (u32, u32),
        draw: impl FnOnce(&ID3D11DeviceContext, &ID3D11Texture2D) -> Result<()>,
    ) -> Result<bool> {
        let writer = self.direct.prepare(&mut self.session, device, size)?;
        writer.patches = None;
        writer.publisher.submit(self.session.block(), |context, image| {
            writer.tiles = None;
            draw(context, image)
        })
    }

    /// Like `render_on` for a frame of tiles. `draw` gets the bounding union of the tiles the reserved slot has not drawn,
    /// `None` when nothing changed, or the whole surface when it has no comparable history. Busy skips `draw` and keeps the history.
    ///
    /// The tiles must cover every changed pixel, old footprints included. Any other change needs `render_on` or `submit_pixels`,
    /// which make every slot repaint fully. Invalid tiles fail before the producer is touched.
    ///
    /// # Safety
    /// As `render_on`.
    pub unsafe fn render_tiles_on(
        &mut self,
        device: &ID3D11Device,
        size: (u32, u32),
        tiles: &[Tile],
        draw: impl FnOnce(&ID3D11DeviceContext, &ID3D11Texture2D, Option<Rect>) -> Result<()>,
    ) -> Result<bool> {
        tiles::validate(size, tiles)?;
        let writer = self.direct.prepare(&mut self.session, Some(device), size)?;
        writer.patches = None;
        let histories = writer.tiles.get_or_insert_with(Default::default);
        writer.publisher.submit_slot(self.session.block(), |slot, context, image| {
            histories[slot].repaint_validated(size, tiles, |damage| draw(context, image, damage))
        })
    }

    pub fn pending(&self) -> bool {
        self.direct.writer.as_ref().is_some_and(|w| w.publisher.pending())
    }

    /// Publish at most one completed frame. Keep polling while pending, even without further paints.
    pub fn poll(&mut self) -> Result<Option<Publication>> {
        self.finish(false)
    }

    /// Wait up to one second for the oldest write. Prefer `poll` on a UI thread.
    pub fn wait(&mut self) -> Result<Option<Publication>> {
        self.finish(true)
    }

    fn finish(&mut self, wait: bool) -> Result<Option<Publication>> {
        let Some(writer) = &mut self.direct.writer else { return Ok(None) };
        let block = self.session.block();
        let published = if wait { writer.publisher.wait(block)? } else { writer.publisher.poll(block)? };
        if !published {
            return Ok(None);
        }
        let publication = writer.publisher.publication();
        self.release_previous();
        Ok(Some(publication))
    }

    /// Like `wait`, with the picture's regions told along with it.
    pub(crate) fn wait_with(&mut self, regions: Option<&[Region]>) -> Result<()> {
        let Some(regions) = regions else { return self.wait().map(drop) };
        let Some(writer) = &mut self.direct.writer else { return Err("no producer".into()) };
        writer.publisher.wait_with(self.session.block(), regions)?;
        self.release_previous();
        Ok(())
    }

    fn release_previous(&mut self) {
        self.direct.previous = None;
        self.picture = None;
    }
}
