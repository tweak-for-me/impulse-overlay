//! Where the game's frames are caught, by the API that shows them.

mod d3d9;
mod dxgi;
mod opengl;
mod vulkan;
#[cfg(feature = "world")]
mod wine;

use windows::{Win32::System::LibraryLoader::GetModuleHandleW, core::w};

use crate::{
    error::Result,
    process::{
        library::{loaded, wine},
        probe::D3D9,
    },
};

/// In every API loaded by now: a game can load another even after its first frame.
pub fn install(report: impl Fn(String)) {
    let hooked = |api: &str, result: Result<()>| {
        if let Err(error) = result {
            report(format!("{api}: {error}"));
        }
    };
    // WGL needs no device probe. Don't hold its first frame behind DXGI initialization.
    if loaded("opengl32.dll").is_some() {
        hooked("OpenGL", opengl::install());
    }
    // Direct3D shows every frame through Vulkan there.
    if !wine() {
        let d3d11 = loaded("d3d11.dll").is_some();
        if d3d11 || loaded("d3d12.dll").is_some() {
            hooked("DXGI", dxgi::install(d3d11));
        }
        if loaded(D3D9).is_some() {
            hooked("Direct3D 9", d3d9::install());
        }
    }
    // SAFETY: this is just a presence check, the handle is not retained.
    if wine() || unsafe { GetModuleHandleW(w!("vulkan-1.dll")) }.is_ok() {
        hooked("Vulkan", vulkan::install());
    }
    #[cfg(feature = "world")]
    if crate::world::asked::follows() {
        hooked("Direct3D's camera", wine::install());
        #[cfg(feature = "depth")]
        crate::world::pick::hears();
    }
}
