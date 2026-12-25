//! One mirrored UI layer. Only the independent pixel check reads back.

use windows::Win32::{
    Foundation::HWND,
    Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D},
};

use super::{
    Running,
    gpu::{self, Capture},
};
use crate::{
    Result, built,
    game::Kind,
    host::{Host, mirror::Mirror},
    shot::Shot,
};

enum Placement {
    Pending,
    Centred(i32, i32),
    Regions,
}

pub struct Preview {
    host: Host,
    mirror: Option<Mirror>,
    capture: Capture,
    native: Option<(ID3D11Device, (u32, u32))>,
    placement: Placement,
    kind: Kind,
    window: HWND,
    after: u64,
    game: Running,
}

impl Preview {
    pub fn new(api: &str, load: bool) -> Result<Self> {
        let kind = Kind::parse(api)?;
        if !matches!(kind, Kind::D3D11 | Kind::D3D12 | Kind::Vulkan) {
            return Err("mirror supports d3d11, d3d12 or vulkan".into());
        }
        let game = if load { gpu::load(kind, false)? } else { Running(built::game()?.args([api, "30", "fixed"]).spawn()?) };
        let (host, window) = super::connect(kind, game.0.id())?;
        Ok(Self {
            host,
            mirror: None,
            capture: Capture::default(),
            native: None,
            placement: Placement::Pending,
            kind,
            window,
            after: 0,
            game,
        })
    }

    /// # Safety
    /// Only call on the producer's immediate-context thread with a live mirror handle.
    pub unsafe fn copy(&mut self, device: &ID3D11Device, handle: usize, width: u32, height: u32, pci: u32) -> Result<bool> {
        let size = (width, height);
        if self.mirror.as_ref().is_none_or(|m| !m.matches(device, handle, size)) {
            self.capture.replacing()?;
            self.mirror = Some(Mirror::new(device, handle, size, pci)?);
            self.native = None;
            self.place_once(size);
        }
        let mirror = self.mirror.as_ref().ok_or("no mirror")?;
        // SAFETY: GPUI serializes the context. Mirror checked the source device, dimensions and format.
        self.capture.submit(&mut self.host, |host| unsafe {
            host.render_on(device, size, |context, image| {
                context.CopyResource(image, &mirror.source);
                Ok(())
            })
        })
    }

    /// Draw GPUI frame data on the callback thread. The host owns the target; it is not kept after the callback.
    ///
    /// # Safety
    /// Only call on the producer's immediate-context thread, serialized with `poll` and the device context.
    pub unsafe fn write(
        &mut self,
        device: &ID3D11Device,
        size: (u32, u32),
        write: impl FnOnce(&ID3D11Texture2D) -> Result<()>,
    ) -> Result<bool> {
        // SAFETY: the caller serializes the context.
        self.submit(device, size, |host| unsafe { host.render_on(device, size, |_, image| write(image)) })
    }

    /// # Safety
    /// As for `write`, serialize all immediate-context operations on the producer thread.
    pub unsafe fn write_tiles(
        &mut self,
        device: &ID3D11Device,
        size: (u32, u32),
        tiles: &[overlay_host::Tile],
        draw: impl FnOnce(&ID3D11Texture2D, Option<overlay_host::Rect>) -> Result<()>,
    ) -> Result<bool> {
        // SAFETY: the caller serializes the context.
        self.submit(device, size, |host| unsafe { host.render_tiles_on(device, size, tiles, |_, image, damage| draw(image, damage)) })
    }

    fn submit(&mut self, device: &ID3D11Device, size: (u32, u32), draw: impl FnOnce(&mut Host) -> Result<bool>) -> Result<bool> {
        if self.native.as_ref().is_none_or(|(owner, extent)| owner != device || *extent != size) {
            self.capture.replacing()?;
            self.native = Some((device.clone(), size));
            self.mirror = None;
            self.place_once(size);
        }
        self.capture.submit(&mut self.host, draw)
    }

    fn place_once(&mut self, size: (u32, u32)) {
        // Moving the layer during resize would shift the still-published frame.
        if matches!(self.placement, Placement::Pending) {
            let (w, h) = self.host.size();
            let x = (w as i32 - size.0 as i32) / 2;
            let y = (h as i32 - size.1 as i32) / 2;
            self.host.place(x, y);
            self.placement = Placement::Centred(x, y);
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.host.size()
    }

    pub fn regions(&mut self, size: (u32, u32), regions: &[overlay_host::Region]) -> Result<()> {
        self.host.regions(size, regions)?;
        self.placement = Placement::Regions;
        Ok(())
    }

    /// Call just before requesting a paint that the next submission answers.
    pub fn request(&mut self) -> Result<()> {
        self.capture.request()
    }

    pub fn poll(&mut self) -> Result<bool> {
        self.capture.poll(&mut self.host)
    }

    pub fn begin(&mut self, sync: bool, duration: std::time::Duration) -> Result<()> {
        self.capture.begin(&self.host, sync, duration)
    }

    pub fn callbacks(&self) -> usize {
        self.capture.attempts()
    }

    pub fn finish(&mut self) -> Result<()> {
        std::mem::take(&mut self.capture).finish(&self.host, self.kind, &mut self.game)
    }

    pub fn repainted(&mut self, expected: [u8; 3]) -> Result<bool> {
        let colour = self.mirror.as_ref().ok_or("no published source")?.source_centre()?;
        if colour != expected {
            return Err(format!("GPUI source: expected {expected:?}, got {colour:?}").into());
        }
        self.held()
    }

    /// A skipped paint without a mirror: wait for three more draws before `centre`.
    pub fn held(&mut self) -> Result<bool> {
        self.after = self.host.counters().drawn + 3;
        Ok(true)
    }

    /// Surface and revision of the last visible picture.
    pub fn publication(&self) -> (u32, u64) {
        let publication = self.host.publication();
        (publication.surface, publication.revision)
    }

    pub fn centre(&self, size: (u32, u32)) -> Result<Option<[u8; 3]>> {
        if self.host.counters().drawn < self.after {
            return Ok(None);
        }
        if self.host.api() != Some(self.kind.api()) {
            return Err("wrong preview renderer".into());
        }
        let Placement::Centred(left, top) = self.placement else { return Err("no centred picture".into()) };
        let (x, y) = (left + (size.0 / 2) as i32, top + (size.1 / 2) as i32);
        let shot = Shot::take(self.window)?;
        if !(0..shot.width).contains(&x) || !(0..shot.height).contains(&y) {
            return Err("meter centre outside the game".into());
        }
        Ok(Some(shot.at(x, y)))
    }
}
