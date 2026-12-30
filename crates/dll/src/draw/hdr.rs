//! The host paints premultiplied sRGB. The display, not the texture format, sets its paper white.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use ash::vk;
use windows::Win32::{
    Devices::Display::*,
    Foundation::{ERROR_SUCCESS, HWND},
    Graphics::{
        Dxgi::Common::*,
        Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow},
    },
};

const DEFAULT_WHITE: f32 = 203.;
static WHITE: AtomicU32 = AtomicU32::new(DEFAULT_WHITE.to_bits());
static NEEDED: AtomicBool = AtomicBool::new(false);

/// One register in both shaders: transfer, white in nits, padding.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Output(pub [u32; 4]);

impl Output {
    fn linear(white: f32) -> Self {
        Self([1, white.to_bits(), 0, 0])
    }

    fn hdr(pq: bool) -> Self {
        NEEDED.store(true, Relaxed);
        Self([if pq { 2 } else { 1 }, WHITE.load(Relaxed), 0, 0])
    }

    pub fn dxgi(space: DXGI_COLOR_SPACE_TYPE) -> Self {
        match space {
            DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709 => Self::hdr(false),
            DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 => Self::hdr(true),
            _ => Self::default(),
        }
    }

    pub fn vulkan(format: vk::Format, space: vk::ColorSpaceKHR) -> Self {
        use vk::Format as F;
        match (format, space) {
            (F::B8G8R8A8_SRGB | F::R8G8B8A8_SRGB | F::A8B8G8R8_SRGB_PACK32, _) => Self::linear(80.),
            (_, vk::ColorSpaceKHR::EXTENDED_SRGB_LINEAR_EXT) => Self::hdr(false),
            (_, vk::ColorSpaceKHR::HDR10_ST2084_EXT) => Self::hdr(true),
            _ => Self::default(),
        }
    }
}

/// Display enumeration belongs on the service thread, never inside Present.
pub fn refresh(window: HWND) {
    if NEEDED.swap(false, Relaxed) {
        WHITE.store(white(window).unwrap_or(DEFAULT_WHITE).to_bits(), Relaxed);
    }
}

fn white(window: HWND) -> Option<f32> {
    if window.is_invalid() {
        return None;
    }
    let mut monitor = MONITORINFOEXW::default();
    monitor.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    let (mut paths, mut modes) = (0, 0);
    let flags = QDC_ONLY_ACTIVE_PATHS;
    // SAFETY: Windows gets the size of each output and both buffer capacities.
    unsafe {
        let display = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(display, &mut monitor.monitorInfo).ok().ok()?;
        if GetDisplayConfigBufferSizes(flags, &mut paths, &mut modes) != ERROR_SUCCESS {
            return None;
        }
        let mut path = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        if QueryDisplayConfig(flags, &mut paths, path.as_mut_ptr(), &mut modes, mode.as_mut_ptr(), None) != ERROR_SUCCESS {
            return None;
        }
        for path in path.iter().take(paths as usize) {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            source.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of_val(&source) as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            };
            if DisplayConfigGetDeviceInfo(&mut source.header) != 0 || source.viewGdiDeviceName != monitor.szDevice {
                continue;
            }
            let mut level = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                SDRWhiteLevel: 0,
            };
            if DisplayConfigGetDeviceInfo(&mut level.header) == 0 && level.SDRWhiteLevel != 0 {
                return Some(level.SDRWhiteLevel as f32 * 80. / 1000.);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_format_can_be_sdr_or_hdr() {
        let format = vk::Format::A2B10G10R10_UNORM_PACK32;
        let output = |space| Output::vulkan(format, space).0[0];
        assert_eq!(output(vk::ColorSpaceKHR::SRGB_NONLINEAR), 0);
        assert_eq!(output(vk::ColorSpaceKHR::HDR10_ST2084_EXT), 2);
        assert_eq!(output(vk::ColorSpaceKHR::EXTENDED_SRGB_LINEAR_EXT), 1);
        let srgb = Output::vulkan(vk::Format::B8G8R8A8_SRGB, vk::ColorSpaceKHR::SRGB_NONLINEAR);
        assert_eq!(srgb.0, Output::linear(80.).0);
    }
}
