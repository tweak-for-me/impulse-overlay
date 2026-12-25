//! Objects of our own, made to look into: what a swap chain holds and where its functions lie.

use std::ffi::c_void;

use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0},
            Direct3D9::*,
            Direct3D11::{D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_FLAG, D3D11_SDK_VERSION, ID3D11Device},
            Direct3D12::{D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_QUEUE_DESC, ID3D12CommandQueue, ID3D12Device},
            Dxgi::{
                Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
                DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
                IDXGIFactory2, IDXGISwapChain1,
            },
        },
        UI::WindowsAndMessaging::GetDesktopWindow,
    },
    core::{GUID, HRESULT, IUnknown, Interface},
};

use super::{
    library::{class_module, function, lies_in, pointer_on_disk},
    memory::words,
};
use crate::error::{Error, Result};

pub const DXGI: &str = "dxgi.dll";
pub const D3D9: &str = "d3d9.dll";

/// With its swap chain, if the driver gives a device now: one made without the driver has none.
pub fn d3d9_device() -> Result<(IDirect3DDevice9Ex, Option<IDirect3DSwapChain9>)> {
    type Create = unsafe extern "system" fn(u32, *mut *mut c_void) -> HRESULT;
    // The thread's floating point and the window stay as they are.
    let flags = D3DCREATE_SOFTWARE_VERTEXPROCESSING | D3DCREATE_FPU_PRESERVE | D3DCREATE_NOWINDOWCHANGES;
    // SAFETY: the function has the type its name says, every pointer is to a live local.
    unsafe {
        let create: Create = std::mem::transmute(function(D3D9, c"Direct3DCreate9Ex")?);
        let mut factory: Option<IDirect3D9Ex> = None;
        create(D3D_SDK_VERSION, (&raw mut factory).cast()).ok()?;
        let (factory, window) = (factory.ok_or_else(Error::empty)?, GetDesktopWindow());
        // Windows may put its layer for old games there, and a device of its has functions of apphelp.dll.
        let mut create_device = factory.vtable().CreateDeviceEx;
        let place = &raw const factory.vtable().CreateDeviceEx as usize;
        if let Some(own) = pointer_on_disk(place).filter(|&own| lies_in(D3D9, own).is_ok()) {
            create_device = std::mem::transmute_copy(&own);
        }
        let make = |kind| {
            let mut params = D3DPRESENT_PARAMETERS {
                BackBufferWidth: 8,
                BackBufferHeight: 8,
                SwapEffect: D3DSWAPEFFECT_DISCARD,
                hDeviceWindow: window,
                Windowed: true.into(),
                ..Default::default()
            };
            let mut device: Option<IDirect3DDevice9Ex> = None;
            let (none, to) = (std::ptr::null_mut(), (&raw mut device).cast());
            create_device(factory.as_raw(), D3DADAPTER_DEFAULT, kind, window, flags as u32, &mut params, none, to).ok()?;
            device.ok_or_else(Error::empty)
        };
        let device = make(D3DDEVTYPE_HAL).or_else(|_| make(D3DDEVTYPE_NULLREF))?;
        let chain = device.GetSwapChain(0).ok();
        Ok((device, chain))
    }
}

pub fn d3d11_chain() -> Result<IDXGISwapChain1> {
    type CreateDevice = unsafe extern "system" fn(
        *mut c_void,
        D3D_DRIVER_TYPE,
        HMODULE,
        D3D11_CREATE_DEVICE_FLAG,
        *const c_void,
        u32,
        u32,
        *mut *mut c_void,
        *mut c_void,
        *mut *mut c_void,
    ) -> HRESULT;
    let mut device: Option<ID3D11Device> = None;
    // SAFETY: the function has the type its name says.
    unsafe {
        let create: CreateDevice = std::mem::transmute(function("d3d11.dll", c"D3D11CreateDevice")?);
        create(
            std::ptr::null_mut(),
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            std::ptr::null(),
            0,
            D3D11_SDK_VERSION,
            (&raw mut device).cast(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
        .ok()?;
    }
    small_chain(&device.ok_or_else(Error::empty)?.cast()?)
}

/// With its device. A game with D3D12 alone should not load D3D11 because of us.
pub fn d3d12_chain() -> Result<(IDXGISwapChain1, ID3D12Device)> {
    type CreateDevice = unsafe extern "system" fn(*mut c_void, D3D_FEATURE_LEVEL, *const GUID, *mut *mut c_void) -> HRESULT;
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: the function has the type its name says.
    let device = unsafe {
        let create: CreateDevice = std::mem::transmute(function("d3d12.dll", c"D3D12CreateDevice")?);
        create(std::ptr::null_mut(), D3D_FEATURE_LEVEL_11_0, &ID3D12Device::IID, (&raw mut device).cast()).ok()?;
        device.ok_or_else(Error::empty)?
    };
    let chain = small_chain(&d3d12_queue(&device)?.cast()?)?;
    Ok((chain, device))
}

pub fn d3d12_queue(device: &ID3D12Device) -> Result<ID3D12CommandQueue> {
    let desc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() };
    // SAFETY: a live device.
    Ok(unsafe { device.CreateCommandQueue(&desc) }?)
}

/// A swap chain without a window, to look into. `device`: a D3D11 device or a D3D12 queue.
fn small_chain(device: &IUnknown) -> Result<IDXGISwapChain1> {
    type CreateFactory = unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT;
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: 8,
        Height: 8,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        ..Default::default()
    };
    // SAFETY: the function has the type its name says.
    unsafe {
        let create: CreateFactory = std::mem::transmute(function(DXGI, c"CreateDXGIFactory1")?);
        let mut factory: Option<IDXGIFactory2> = None;
        create(&IDXGIFactory2::IID, (&raw mut factory).cast()).ok()?;
        behind_proxy(factory.ok_or_else(Error::empty)?.CreateSwapChainForComposition(device, &desc, None)?)
    }
}

/// Streamline gives out a proxy, even to us. It holds DXGI's own swap chain.
fn behind_proxy(chain: IDXGISwapChain1) -> Result<IDXGISwapChain1> {
    const WORDS: usize = 64;
    let address = chain.as_raw() as usize;
    let module = class_module(address).unwrap_or_default();
    if module == DXGI {
        return Ok(chain);
    }
    words(address, WORDS)
        .filter(|&inner| class_module(inner).is_some_and(|module| module == DXGI))
        .find_map(|inner| {
            let inner = inner as *mut c_void;
            // SAFETY: an object of dxgi.dll the proxy keeps alive.
            unsafe { IUnknown::from_raw_borrowed(&inner) }?.cast().ok()
        })
        .ok_or_else(|| Error::new(format!("a swap chain of {module}")))
}
