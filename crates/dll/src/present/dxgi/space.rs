//! DXGI has a setter but no getter. Keep accepted changes on the chain itself, not in a table of reusable addresses.

use std::{ffi::c_void, sync::OnceLock};

use windows::{
    Win32::Graphics::Dxgi::{Common::*, IDXGISwapChain, IDXGISwapChain1, IDXGISwapChain3},
    core::{GUID, HRESULT, Interface},
};

use crate::process::{detour, library::module_at, memory, probe::DXGI};

const KEY: GUID = GUID::from_u128(0xa8c39020_14af_42cb_a77c_17e141043a34);
const SIZE: u32 = size_of::<DXGI_COLOR_SPACE_TYPE>() as u32;
const SDR: DXGI_COLOR_SPACE_TYPE = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
const PQ: DXGI_COLOR_SPACE_TYPE = DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
const LINEAR: DXGI_COLOR_SPACE_TYPE = DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709;

type Set = unsafe extern "system" fn(*mut c_void, DXGI_COLOR_SPACE_TYPE) -> HRESULT;
static SET: OnceLock<Set> = OnceLock::new();
static PLACE: OnceLock<Place> = OnceLock::new();

struct Place {
    table: usize,
    offset: usize,
}

pub fn install(chain: &IDXGISwapChain1) {
    let Ok(chain) = chain.cast::<IDXGISwapChain3>() else { return };
    let target = chain.vtable().SetColorSpace1 as *mut c_void;
    if module_at(target as usize).as_deref() != Some(DXGI) {
        return;
    }
    if let Some(place) = locate(&chain) {
        let _ = PLACE.set(place);
    }
    // SAFETY: the method is DXGI's, of the signature above. HDR is optional.
    let _ = unsafe { detour::put_before(target, set as Set, &SET) };
}

unsafe extern "system" fn set(raw: *mut c_void, value: DXGI_COLOR_SPACE_TYPE) -> HRESULT {
    let Some(original) = SET.get() else { return windows::Win32::Foundation::E_FAIL };
    // SAFETY: the caller keeps the chain alive for this call. DXGI copies the four bytes.
    unsafe {
        let result = original(raw, value);
        if result.is_ok()
            && let Some(chain) = IDXGISwapChain3::from_raw_borrowed(&raw)
        {
            let _ = chain.SetPrivateData(&KEY, SIZE, (&raw const value).cast());
        }
        result
    }
}

pub fn of(chain: &IDXGISwapChain, format: DXGI_FORMAT) -> DXGI_COLOR_SPACE_TYPE {
    known(chain, format, PLACE.get())
}

fn known(chain: &IDXGISwapChain, format: DXGI_FORMAT, place: Option<&Place>) -> DXGI_COLOR_SPACE_TYPE {
    if !matches!(format, DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R10G10B10A2_UNORM) {
        return SDR;
    }
    let (mut size, mut value) = (SIZE, SDR);
    // SAFETY: the output is exactly `size` writable bytes.
    if unsafe { chain.GetPrivateData(&KEY, &mut size, (&raw mut value).cast()) }.is_ok() && size == SIZE {
        return value;
    }
    if format == DXGI_FORMAT_R16G16B16A16_FLOAT {
        return LINEAR;
    }
    let at = chain.as_raw() as usize;
    if let Some(place) = place
        && memory::read(at) == Some(place.table)
        && word(at + place.offset) == Some(PQ)
    {
        return PQ;
    }
    SDR
}

fn word(at: usize) -> Option<DXGI_COLOR_SPACE_TYPE> {
    memory::read_u32(at).map(|word| DXGI_COLOR_SPACE_TYPE(word as i32))
}

/// A 10-bit chain created before we came may still be SDR. Accept only a unique field that follows every change on our own.
fn locate(chain: &IDXGISwapChain3) -> Option<Place> {
    let at = chain.as_raw() as usize;
    let table = memory::read(at)?;
    if module_at(table).as_deref() != Some(DXGI) {
        return None;
    }
    // SAFETY: no outstanding buffers of the probe. PQ need not be accepted on the original 8-bit surface.
    unsafe { chain.ResizeBuffers(0, 8, 8, DXGI_FORMAT_R10G10B10A2_UNORM, Default::default()) }.ok()?;
    let mut offsets: Vec<_> = (0..4096).step_by(SIZE as usize).collect();
    for space in [PQ, SDR, PQ, SDR] {
        // SAFETY: the probe is our own, never presented.
        unsafe { chain.SetColorSpace1(space) }.ok()?;
        offsets.retain(|offset| word(at + offset) == Some(space));
    }
    let [offset] = offsets[..] else { return None };
    Some(Place { table, offset })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::probe::d3d11_chain;
    use windows::Win32::Foundation::{E_INVALIDARG, S_OK};

    #[test]
    fn late_attach_does_not_assume_that_ten_bits_mean_pq() -> windows::core::Result<()> {
        let probe = d3d11_chain()?.cast::<IDXGISwapChain3>()?;
        let chain = d3d11_chain()?.cast::<IDXGISwapChain3>()?;
        let format = DXGI_FORMAT_R10G10B10A2_UNORM;
        let place = locate(&probe);
        // SAFETY: a second, private chain with no borrowed buffers.
        unsafe {
            chain.ResizeBuffers(0, 8, 8, format, Default::default())?;
            assert_eq!(of(&chain, format), SDR);
            for space in [PQ, SDR] {
                chain.SetColorSpace1(space)?;
                // This Windows may keep it where nothing of ours finds it.
                assert_eq!(known(&chain, format, place.as_ref()), if place.is_some() { space } else { SDR });
            }
        }
        Ok(())
    }

    #[test]
    fn an_accepted_change_belongs_to_one_chain_only() -> windows::core::Result<()> {
        unsafe extern "system" fn accept_except_linear(_: *mut c_void, value: DXGI_COLOR_SPACE_TYPE) -> HRESULT {
            if value == LINEAR { E_INVALIDARG } else { S_OK }
        }
        let _ = SET.set(accept_except_linear);
        let first = d3d11_chain()?;
        let second = d3d11_chain()?;
        let format = DXGI_FORMAT_R10G10B10A2_UNORM;
        let change = |space| {
            // SAFETY: a live chain, with a test setter in place of the driver.
            unsafe { set(first.as_raw(), space) }
        };
        assert_eq!(of(&first, format), SDR);
        change(PQ).ok()?;
        assert_eq!(of(&first, format), PQ);
        assert_eq!(of(&second, format), SDR);
        assert!(change(LINEAR).is_err());
        assert_eq!(of(&first, format), PQ);
        change(SDR).ok()?;
        assert_eq!(of(&first, format), SDR);
        Ok(())
    }
}
