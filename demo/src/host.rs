//! The demo controls renderer startup and diagnostic overrides, not the SDK.

pub mod mirror;

use overlay_host::Options;
pub use overlay_host::{Counters, Host};

use crate::{Result, built};

pub fn attach(pid: u32) -> Result<Host> {
    let dll = overlay_inject::copy(&built::file(built::DLL, !overlay_inject::is_x64(pid)?)?)?;
    let file = dll.file_name().ok_or("no file name")?.to_string_lossy();
    let options = Options {
        force_pixels: std::env::var_os("IMPULSE_PIXELS").is_some(),
        force_d3d11: std::env::var_os("IMPULSE_D3D11_UPLOAD").is_some(),
        shader: None,
    };
    let host = Host::with_options(pid, &file, &options)?;
    if !overlay_inject::has_module(pid, &file)? {
        overlay_inject::load(pid, &dll)?;
    }
    Ok(host)
}
