use gpu::Completion;
use protocol::{Picture, pixels::Rect};
use windows::{Win32::Graphics::Direct3D11::*, core::Interface};

pub(super) use crate::storage::Texture;
use crate::{Result, storage};

pub(super) struct Painter {
    pub adapter: u64,
    device: ID3D11Device,
    completion: Completion,
}

impl Painter {
    pub fn new(adapter: u64) -> Result<Self> {
        let device = gpu::d3d11(adapter)?;
        // SAFETY: this painter owns the only context on the host thread.
        let completion = unsafe { Completion::new(&device)? };
        Ok(Self { adapter, completion, device })
    }

    pub fn usable(&self) -> bool {
        self.completion.usable()
    }

    pub fn textures(&self, session: u64, picture: Picture) -> Result<Vec<Texture>> {
        storage::textures(&self.device, session, picture)
    }

    pub fn fill(&self, texture: &Texture, width: u32, pixels: &[u8], patch: Rect) -> Result<()> {
        let Some(mutex) = &texture.mutex else { return self.upload(texture, width, pixels, patch) };
        // SAFETY: the host owns the slot. WAIT_TIMEOUT and WAIT_ABANDONED are not failing HRESULTs.
        unsafe {
            let status = (mutex.vtable().AcquireSync)(mutex.as_raw(), 0, 0);
            if status.0 != 0 {
                return Err(format!("shared texture lock: {status:?}").into());
            }
            let uploaded = self.upload(texture, width, pixels, patch);
            mutex.ReleaseSync(0)?;
            uploaded
        }
    }

    fn upload(&self, texture: &Texture, width: u32, pixels: &[u8], patch: Rect) -> Result<()> {
        self.completion.finish(|context| {
            // SAFETY: the slot and its accumulated patch use the validated BGRA image dimensions.
            unsafe { gpu::write(context, &texture.image, width, pixels, patch) };
            Ok(())
        })
    }
}

#[test]
fn a_late_signal_cannot_publish_the_next_upload() -> Result<()> {
    let painter = Painter::new(crate::tests::adapter()?)?;
    let picture = Picture::new(protocol::Api::D3D11, 1, 8, 8);
    let session = u64::from(std::process::id()) << 32;
    let mapping = super::Mapping::new(session, picture)?;
    let textures = painter.textures(session, picture)?;
    let paint =
        |slot, revision| mapping.view().paint(slot, revision, 0, || painter.fill(&textures[slot], 8, &[42; 256], Rect::full((8, 8))));
    assert!(paint(0, 1)?);
    assert!(paint(1, 2)?);
    assert!(painter.usable());
    painter.completion.record(|_| Ok(()))?;
    assert!(!painter.usable());
    assert!(paint(2, 3).is_err());
    assert!(mapping.view().acquire(2).is_none());
    assert!(painter.completion.ready(true)?);
    assert!(paint(2, 3)?);
    Ok(())
}
