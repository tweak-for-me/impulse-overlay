use windows::Win32::{
    Foundation::{HMODULE, LUID},
    Graphics::{
        Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
        Direct3D11::{D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device},
        Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4},
    },
};

use crate::Result;

/// By its LUID. 0, which no GPU has, is the first one.
pub fn adapter(id: u64) -> Result<IDXGIAdapter> {
    let luid = LUID { LowPart: id as u32, HighPart: (id >> 32) as i32 };
    // SAFETY: local outputs.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
        Ok(if id == 0 { factory.EnumAdapters(0)? } else { factory.EnumAdapterByLuid(luid)? })
    }
}

pub fn d3d11(id: u64) -> Result<ID3D11Device> {
    let mut device = None;
    let gpu = adapter(id)?;
    // SAFETY: every out pointer is ours.
    unsafe {
        D3D11CreateDevice(
            &gpu,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
    }
    device.ok_or_else(|| "no device".into())
}

/// `false` once its GPU was reset or went: only a new one draws.
pub fn alive(device: &ID3D11Device) -> bool {
    // SAFETY: a plain query.
    unsafe { device.GetDeviceRemovedReason() }.is_ok()
}

/// Its LUID, as `adapter` and `d3d11` take it.
pub fn id_of(adapter: &IDXGIAdapter) -> Result<u64> {
    // SAFETY: a plain query.
    let LUID { LowPart, HighPart } = unsafe { adapter.GetDesc()? }.AdapterLuid;
    Ok((HighPart as u64) << 32 | u64::from(LowPart))
}
