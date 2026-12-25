//! Named D3D11 images in the overlay's GL context. No D3D device in the game.

use std::{
    ffi::{CStr, c_void},
    mem::transmute,
};

use protocol::{SLOTS, pixels::Ticket};
use windows::{
    Win32::Graphics::OpenGL::{GL_BLUE, GL_EXTENSIONS, GL_RED, GL_RGBA8, GL_TEXTURE_2D},
    core::HSTRING,
};

use super::gl::Gl;
use crate::draw::{
    pixels::{Pixels, Published},
    scene::{Batch, LAYERS, Scene},
};

const GL_DEVICE_LUID_EXT: u32 = 0x9599;
const GL_DEDICATED_MEMORY_OBJECT_EXT: u32 = 0x9581;
const GL_HANDLE_TYPE_D3D11_IMAGE_EXT: u32 = 0x958B;
const GL_TEXTURE_SWIZZLE_R: u32 = 0x8E42;
const GL_TEXTURE_SWIZZLE_B: u32 = 0x8E44;
const GL_SYNC_GPU_COMMANDS_COMPLETE: u32 = 0x9117;
const GL_ALREADY_SIGNALED: u32 = 0x911A;
const GL_TIMEOUT_EXPIRED: u32 = 0x911B;
const GL_CONDITION_SATISFIED: u32 = 0x911C;

type Sync = *mut c_void;

type Create = unsafe extern "system" fn(i32, *mut u32);
type Delete = unsafe extern "system" fn(i32, *const u32);
type Parameter = unsafe extern "system" fn(u32, u32, *const i32);
type Import = unsafe extern "system" fn(u32, u64, u32, *const c_void);
type Storage = unsafe extern "system" fn(u32, i32, u32, i32, i32, u32, u64);
type Acquire = unsafe extern "system" fn(u32, u64, u32) -> u8;
type Release = unsafe extern "system" fn(u32, u64) -> u8;
type Fence = unsafe extern "system" fn(u32, u32) -> Sync;
type Poll = unsafe extern "system" fn(Sync, u32, u64) -> u32;
type Discard = unsafe extern "system" fn(Sync);

pub struct Interop {
    pub adapter: u64,
    create: Create,
    delete: Delete,
    parameter: Parameter,
    import: Import,
    storage: Storage,
    acquire: Acquire,
    release: Release,
    fence: Fence,
    poll: Poll,
    discard: Discard,
    layers: [Layer; LAYERS],
}

#[derive(Default)]
struct Layer {
    surface: u32,
    slots: [Slot; SLOTS as usize],
}

#[derive(Default)]
struct Slot {
    id: u32,
    memory: u32,
    ticket: Option<Ticket>,
    fence: Option<Sync>,
}

impl Interop {
    pub fn probe(gl: &Gl) -> Option<Self> {
        let entry = |name: &CStr| {
            // SAFETY: the result is only used with this context.
            let ptr = unsafe { (gl.wglGetProcAddress)(name.as_ptr()) };
            (4..usize::MAX).contains(&(ptr as usize)).then_some(ptr)
        };
        // SAFETY: extension signatures as specified by EXT_memory_object_win32, EXT_win32_keyed_mutex and ARB_sync.
        unsafe {
            let extensions = (gl.glGetString)(GL_EXTENSIONS);
            if extensions.is_null() {
                return None;
            }
            let extensions = CStr::from_ptr(extensions.cast()).to_bytes();
            for name in [b"GL_EXT_memory_object".as_slice(), b"GL_EXT_memory_object_win32", b"GL_EXT_win32_keyed_mutex"] {
                if !extensions.split(|b| *b == b' ').any(|ext| ext == name) {
                    return None;
                }
            }
            let get: unsafe extern "system" fn(u32, *mut u8) = transmute(entry(c"glGetUnsignedBytevEXT")?);
            let mut luid = [0u8; 8];
            get(GL_DEVICE_LUID_EXT, luid.as_mut_ptr());
            let adapter = u64::from_le_bytes(luid);
            if gl.check().is_err() || adapter == 0 {
                return None;
            }
            Some(Self {
                adapter,
                create: transmute::<*const c_void, Create>(entry(c"glCreateMemoryObjectsEXT")?),
                delete: transmute::<*const c_void, Delete>(entry(c"glDeleteMemoryObjectsEXT")?),
                parameter: transmute::<*const c_void, Parameter>(entry(c"glMemoryObjectParameterivEXT")?),
                import: transmute::<*const c_void, Import>(entry(c"glImportMemoryWin32NameEXT")?),
                storage: transmute::<*const c_void, Storage>(entry(c"glTexStorageMem2DEXT")?),
                acquire: transmute::<*const c_void, Acquire>(entry(c"glAcquireKeyedMutexWin32EXT")?),
                release: transmute::<*const c_void, Release>(entry(c"glReleaseKeyedMutexWin32EXT")?),
                fence: transmute::<*const c_void, Fence>(entry(c"glFenceSync")?),
                poll: transmute::<*const c_void, Poll>(entry(c"glClientWaitSync")?),
                discard: transmute::<*const c_void, Discard>(entry(c"glDeleteSync")?),
                layers: Default::default(),
            })
        }
    }

    pub fn pending(&self) -> bool {
        self.layers.iter().any(|layer| layer.slots.iter().any(|slot| slot.ticket.is_some()))
    }

    pub fn finish_reads(&mut self, gl: &Gl, pixels: &Pixels, scene: &Scene) {
        for (index, layer) in self.layers.iter_mut().enumerate() {
            let Some(view) = pixels.current(index, layer.surface) else { continue };
            let visible = scene.batches.iter().find(|batch| batch.surface == layer.surface);
            for (at, slot) in layer.slots.iter_mut().enumerate() {
                if slot.ticket.is_none() || visible.is_some_and(|batch| batch.slot == at) {
                    continue;
                }
                // A published slot cannot be repainted. Fence only when switching away from it.
                // SAFETY: all syncs and acquired objects belong to the current context.
                unsafe {
                    let Some(fence) = slot.fence else {
                        let fence = (self.fence)(GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
                        if fence.is_null() {
                            view.fallback();
                            let _ = gl.check();
                        } else {
                            slot.fence = Some(fence);
                        }
                        continue;
                    };
                    match (self.poll)(fence, 0, 0) {
                        GL_ALREADY_SIGNALED | GL_CONDITION_SATISFIED => {
                            (self.discard)(fence);
                            slot.fence = None;
                            // The host independently requires AcquireSync to succeed before every write.
                            (self.release)(slot.memory, 0);
                            if let Some(ticket) = slot.ticket.take() {
                                if gl.check().is_err() {
                                    view.fallback();
                                } else {
                                    view.release(ticket);
                                }
                            }
                        }
                        GL_TIMEOUT_EXPIRED => {}
                        _ => {
                            view.fallback();
                            let _ = gl.check();
                        }
                    }
                }
            }
        }
    }

    pub fn retire(&mut self, gl: &Gl, batch: &Batch) {
        let layer = &mut self.layers[batch.layer];
        if layer.surface == batch.surface {
            return;
        }
        // SAFETY: deletion defers to already submitted work. The old surface is not published again.
        unsafe {
            for slot in &layer.slots {
                if let Some(fence) = slot.fence {
                    (self.discard)(fence);
                }
                if slot.ticket.is_some() {
                    (self.release)(slot.memory, 0);
                }
                if slot.id != 0 {
                    (gl.glDeleteTextures)(1, &slot.id);
                }
                if slot.memory != 0 {
                    (self.delete)(1, &slot.memory);
                }
            }
        }
        *layer = Layer { surface: batch.surface, ..Default::default() };
    }

    pub fn draw(&mut self, gl: &Gl, published: &Published<'_>, draw: impl FnOnce(u32)) -> Option<u64> {
        let (batch, view) = (published.batch, published.view);
        if view.failed() {
            return None;
        }
        let slot = &mut self.layers[batch.layer].slots[batch.slot];
        // SAFETY: imported storage belongs to this context and a zero-timeout lock transfers visibility from D3D11.
        unsafe {
            if let Some(fence) = slot.fence.take() {
                (self.discard)(fence);
            }
            if slot.ticket.is_none() {
                let ticket = published.acquire()?;
                if slot.id == 0 {
                    let name = HSTRING::from(protocol::texture_name(batch.session, batch.surface, batch.slot as u64));
                    (self.create)(1, &mut slot.memory);
                    (self.parameter)(slot.memory, GL_DEDICATED_MEMORY_OBJECT_EXT, &1);
                    (self.import)(slot.memory, 0, GL_HANDLE_TYPE_D3D11_IMAGE_EXT, name.as_ptr().cast());
                    if gl.check().is_err() || slot.memory == 0 {
                        view.fallback();
                        return None;
                    }
                    slot.id = gl.texture();
                    (self.storage)(GL_TEXTURE_2D, 1, GL_RGBA8, batch.size.0 as i32, batch.size.1 as i32, slot.memory, 0);
                    (gl.glTexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_SWIZZLE_R, GL_BLUE as i32);
                    (gl.glTexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_SWIZZLE_B, GL_RED as i32);
                    if gl.check().is_err() || slot.id == 0 {
                        view.fallback();
                        return None;
                    }
                }
                let acquired = (self.acquire)(slot.memory, 0, 0) != 0;
                if gl.check().is_err() || !acquired {
                    view.fallback();
                    return None;
                }
                slot.ticket = Some(ticket);
            }
            draw(slot.id);
        }
        slot.ticket.as_ref().map(|ticket| ticket.revision)
    }
}
