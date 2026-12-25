use std::rc::Rc;

use protocol::{
    Api, Picture,
    pixels::{Rect, View},
};

use windows::Win32::Graphics::Direct3D11::D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION;

use super::{
    copy,
    painter::{Painter, Texture},
};
use crate::{Result, storage};

pub(super) fn check_size((width, height): (u32, u32)) -> Result<()> {
    if width.max(height) > D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION {
        return Err("texture exceeds the D3D dimension limit".into());
    }
    Ok(())
}

pub(super) enum Images {
    Copy(copy::Images),
    Shared(Rc<Painter>, Vec<Texture>),
}

impl Images {
    pub fn failed(&self) -> bool {
        match self {
            Self::Copy(images) => images.failed(),
            Self::Shared(painter, _) => !painter.usable(),
        }
    }

    pub fn tell(&self, view: &View) {
        if let Self::Shared(_, textures) = self {
            storage::tell(view, textures);
        }
    }

    pub fn paint(&self, view: &View, picture: Picture, revision: u64, pixels: &[u8], patch: Rect) -> Result<bool> {
        let slot = picture.slot as usize;
        match self {
            Self::Copy(images) => view.paint(slot, revision, || images.fill(slot, pixels, patch)),
            Self::Shared(painter, textures) => {
                let texture = &textures[slot];
                view.paint(slot, revision, || painter.fill(texture, picture.width, pixels, patch))
            }
        }
    }
}

pub(super) struct Cache {
    painter: Option<Rc<Painter>>,
    copy: Option<Rc<copy::Queue>>,
    force_d3d11: bool,
    rejected: Vec<u64>,
    failed_imports: Vec<(Api, u64)>,
    retiring: Vec<Rc<copy::Queue>>,
}

impl Drop for Cache {
    fn drop(&mut self) {
        self.retire();
        for queue in self.retiring.drain(..) {
            queue.disconnect();
        }
    }
}

impl Cache {
    pub fn new(force_d3d11: bool) -> Self {
        Self { painter: None, copy: None, force_d3d11, rejected: copy::outstanding(), failed_imports: Vec::new(), retiring: Vec::new() }
    }

    /// The renderer could not import a COPY surface. Other reader APIs on the adapter keep COPY.
    pub fn reject_import(&mut self, api: Api, adapter: u64) {
        if !self.failed_imports.contains(&(api, adapter)) {
            self.failed_imports.push((api, adapter));
        }
    }

    pub fn reject_adapter(&mut self, adapter: u64) {
        if !self.rejected.contains(&adapter) {
            self.rejected.push(adapter);
        }
    }

    pub fn retire(&mut self) {
        if let Some(queue) = self.copy.take_if(|q| q.failed()) {
            self.reject_adapter(queue.adapter);
            self.retiring.push(queue);
        }
        self.retiring.retain(|q| q.in_flight());
    }

    pub fn images(&mut self, block: &protocol::Block, api: Api, adapter: u64, picture: Picture) -> Result<(Picture, Images)> {
        check_size((picture.width, picture.height))?;
        self.retire();
        let session = block.session.load(std::sync::atomic::Ordering::Relaxed);
        if block.can_copy(api, picture)
            && !self.force_d3d11
            && !gpu::wine()
            && !self.rejected.contains(&adapter)
            && !self.failed_imports.contains(&(api, adapter))
        {
            let copy = picture.d3d12();
            if let Ok(images) = self.native(session, adapter, copy) {
                return Ok((copy, Images::Copy(images)));
            }
        }
        let painter = match &self.painter {
            Some(painter) if painter.adapter == adapter && painter.usable() => painter,
            _ => self.painter.insert(Rc::new(Painter::new(adapter)?)),
        };
        Ok((picture, Images::Shared(painter.clone(), painter.textures(session, picture)?)))
    }

    fn native(&mut self, session: u64, adapter: u64, picture: Picture) -> Result<copy::Images> {
        let queue = match &self.copy {
            Some(q) if q.adapter == adapter => q,
            _ => {
                let queue = copy::Queue::new(adapter).inspect_err(|error| {
                    use windows::Win32::{Foundation::E_NOINTERFACE, Graphics::Dxgi::DXGI_ERROR_UNSUPPORTED};
                    let code = error.downcast_ref::<windows::core::Error>().map(windows::core::Error::code);
                    if matches!(code, Some(DXGI_ERROR_UNSUPPORTED | E_NOINTERFACE)) {
                        self.reject_adapter(adapter);
                    }
                })?;
                self.copy.insert(Rc::new(queue))
            }
        };
        queue.images(session, picture)
    }
}

#[test]
fn a_rejected_adapter_does_not_disable_another() -> Result<()> {
    let adapter = crate::tests::adapter()?;
    let host = crate::Host::connect(crate::tests::target(8))?;
    let block = host.session.block();
    let mut cache = Cache::new(false);
    let open = |cache: &mut Cache, number| cache.images(block, Api::D3D12, adapter, Picture::new(Api::D3D12, number, 8, 8));
    cache.reject_adapter(adapter ^ 1);
    let oversized = Picture::new(Api::D3D12, 1, D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION + 1, 1);
    assert!(cache.images(block, Api::D3D12, adapter, oversized).is_err());
    let (picture, images) = open(&mut cache, 1)?;
    assert!(Picture::is_d3d12(picture.surface) && matches!(images, Images::Copy(_)));
    // A name collision fails this allocation, not the queue.
    let (_, duplicate) = open(&mut cache, 1)?;
    assert!(matches!(duplicate, Images::Shared(..)));
    let (_, next) = open(&mut cache, 2)?;
    assert!(matches!(next, Images::Copy(_)));
    cache.reject_adapter(adapter);
    let (picture, images) = open(&mut cache, 3)?;
    assert!(!Picture::is_d3d12(picture.surface) && matches!(images, Images::Shared(..)));
    Ok(())
}
