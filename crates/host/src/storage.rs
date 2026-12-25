//! Slot storage shared by the CPU uploader and the D3D11 producer.

use protocol::{Block, Picture, Region, SLOTS, pixels};
use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GENERIC_ALL, GetLastError, HANDLE, INVALID_HANDLE_VALUE},
        Graphics::{
            Direct3D11::*,
            Dxgi::{
                Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
                IDXGIKeyedMutex, IDXGIResource, IDXGIResource1,
            },
        },
        System::Memory::{
            CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READWRITE, UnmapViewOfFile,
        },
    },
    core::{HSTRING, Interface, Owned},
};

use crate::Result;

/// Where a picture is published.
#[derive(Clone, Copy)]
pub enum Onto<'a> {
    Atlas,
    /// `Some`: its regions go out along with it.
    Picture(Option<&'a [Region]>),
}

impl Onto<'_> {
    fn current(self, block: &Block) -> Option<Picture> {
        match self {
            Self::Atlas => block.atlas.picture(),
            Self::Picture(_) => block.picture.picture(),
        }
    }

    fn show(self, block: &Block, picture: Picture) -> Result<()> {
        match self {
            Self::Atlas => block.atlas.show(picture),
            Self::Picture(None) => block.picture.show(picture),
            Self::Picture(Some(regions)) => {
                block.layout.swap((picture.width, picture.height), regions, || block.picture.show(picture))?;
            }
        }
        Ok(())
    }
}

pub struct Mapping {
    view: pixels::View,
    _name: Owned<HANDLE>,
    next: Picture,
    pub(crate) revision: u64,
}

impl Mapping {
    pub fn new(session: u64, picture: Picture) -> Result<Self> {
        let bytes = pixels::size((picture.width, picture.height), picture.surface).ok_or("invalid surface size")?;
        let name = HSTRING::from(pixels::name(session, picture.surface));
        // SAFETY: the new, zeroed view keeps its mapping alive until the surface goes.
        unsafe {
            let handle = Owned::new(CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, bytes as u32, &name)?);
            if GetLastError() == ERROR_ALREADY_EXISTS {
                return Err("surface already in use".into());
            }
            let address = MapViewOfFile(*handle, FILE_MAP_ALL_ACCESS, 0, 0, bytes);
            let view = pixels::View::new(address.Value, bytes).ok_or_else(windows::core::Error::from_thread)?;
            Ok(Self { view, _name: handle, next: picture, revision: 0 })
        }
    }

    pub fn publication(&self) -> protocol::Publication {
        protocol::Publication { surface: self.next.surface, revision: self.revision }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.next.width, self.next.height)
    }

    pub fn view(&self) -> &pixels::View {
        &self.view
    }

    pub(crate) fn select<T>(
        &mut self,
        current: Option<Picture>,
        mut claim: impl FnMut(&pixels::View, Picture, u64) -> Result<Option<T>>,
    ) -> Result<Option<(Picture, T)>> {
        for _ in 0..SLOTS {
            let picture = self.next;
            self.next.slot = (picture.slot + 1) % SLOTS as u32;
            if Some(picture) != current
                && let Some(value) = claim(&self.view, picture, self.revision + 1)?
            {
                return Ok(Some((picture, value)));
            }
        }
        Ok(None)
    }

    pub fn publish(
        &mut self,
        block: &Block,
        onto: Onto,
        paint: impl Fn(&pixels::View, Picture, u64) -> Result<bool>,
    ) -> Result<Option<usize>> {
        let chosen = self.select(onto.current(block), |view, picture, revision| Ok(paint(view, picture, revision)?.then_some(())))?;
        let Some((picture, ())) = chosen else { return Ok(None) };
        onto.show(block, picture)?;
        self.revision += 1;
        Ok(Some(picture.slot as usize))
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: ours, unused after.
        let _ = unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.view.address() }) };
    }
}

pub struct Texture {
    pub image: ID3D11Texture2D,
    pub mutex: Option<IDXGIKeyedMutex>,
    _name: Option<Owned<HANDLE>>,
    /// A KMT handle lives with the texture, not with CloseHandle.
    pub kmt: u64,
}

pub fn tell(view: &pixels::View, textures: &[Texture]) {
    for (slot, texture) in textures.iter().enumerate() {
        view.tell(slot, texture.kmt);
    }
}

pub fn textures(device: &ID3D11Device, session: u64, picture: Picture) -> Result<Vec<Texture>> {
    let interop = Picture::interop(picture.surface);
    let keyed = interop && !picture.kmt();
    // Nothing there opens a texture by its name.
    let unnamed = picture.kmt() || !interop && gpu::wine();
    let sharing = if keyed { D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX } else { D3D11_RESOURCE_MISC_SHARED };
    let desc = D3D11_TEXTURE2D_DESC {
        Width: picture.width,
        Height: picture.height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        MiscFlags: (sharing.0 | if unnamed { 0 } else { D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 }) as u32,
        ..Default::default()
    };
    let mut slots = Vec::with_capacity(SLOTS as usize);
    for slot in 0..SLOTS {
        let mut image = None;
        // SAFETY: the description and the name live through the calls.
        unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut image))?;
            let image: ID3D11Texture2D = image.ok_or("no texture")?;
            let mutex = keyed.then(|| image.cast::<IDXGIKeyedMutex>()).transpose()?;
            let (name, kmt) = if unnamed {
                (None, image.cast::<IDXGIResource>()?.GetSharedHandle()?.0 as u64)
            } else {
                let name = HSTRING::from(protocol::texture_name(session, picture.surface, slot));
                (Some(Owned::new(image.cast::<IDXGIResource1>()?.CreateSharedHandle(None, GENERIC_ALL.0, &name)?)), 0)
            };
            slots.push(Texture { image, mutex, _name: name, kmt });
        }
    }
    Ok(slots)
}
