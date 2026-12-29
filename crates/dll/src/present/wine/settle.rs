//! Until the GPU has done all the game gave it: every frame asked for before is shown then.

use std::{
    ffi::c_void,
    thread::sleep,
    time::{Duration, Instant},
};

use windows::{
    Win32::Graphics::{
        Direct3D9::{D3DGETDATA_FLUSH, D3DISSUE_END, D3DQUERYTYPE_EVENT, IDirect3DSwapChain9},
        Direct3D11::{D3D11_QUERY_DESC, D3D11_QUERY_EVENT, ID3D11Device},
        Direct3D12::{D3D12_FENCE_FLAG_NONE, ID3D12CommandQueue, ID3D12Device, ID3D12Fence},
        Dxgi::IDXGISwapChain1,
    },
    core::{BOOL, Interface},
};

use crate::{
    error::{Error, Result},
    process::{
        memory::{read, words},
        probe::d3d12_queue,
    },
};

/// A queue may wait for what the game does only after its Present.
const LONGEST: Duration = Duration::from_millis(250);

pub fn dxgi(chain: &IDXGISwapChain1) -> Result<()> {
    // SAFETY: a live swap chain on the thread that presents, and objects of its device.
    unsafe {
        if let Ok(device) = chain.GetDevice::<ID3D11Device>() {
            let (context, mut query) = (device.GetImmediateContext()?, None);
            device.CreateQuery(&D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 }, Some(&mut query))?;
            let query = query.ok_or_else(Error::empty)?;
            context.End(&query);
            context.Flush();
            return wait(|done| Ok(context.GetData(&query, Some(done.cast()), size_of::<BOOL>() as u32, 0)?));
        }
        let device: ID3D12Device = chain.GetDevice()?;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        queue(chain, &device)?.Signal(&fence, 1)?;
        wait(|done| {
            *done = (fence.GetCompletedValue() != 0).into();
            Ok(())
        })
    }
}

pub fn d3d9(chain: &IDirect3DSwapChain9) -> Result<()> {
    // SAFETY: as above.
    unsafe {
        let query = chain.GetDevice()?.CreateQuery(D3DQUERYTYPE_EVENT)?;
        query.Issue(D3DISSUE_END)?;
        wait(|done| Ok(query.GetData(done.cast(), size_of::<BOOL>() as u32, D3DGETDATA_FLUSH)?))
    }
}

/// DXGI has no call for the queue a swap chain presents from, but the chain holds it.
fn queue(chain: &IDXGISwapChain1, device: &ID3D12Device) -> Result<ID3D12CommandQueue> {
    const WORDS: usize = 512;
    let any = d3d12_queue(device)?;
    let class = read(any.as_raw() as usize).ok_or_else(Error::empty)?;
    let held = words(chain.as_raw() as usize, WORDS).find(|&held| read(held) == Some(class));
    let held = held.ok_or_else(|| Error::new("no queue in the swap chain"))? as *mut c_void;
    // SAFETY: an object with a queue's vtable, which the swap chain keeps alive.
    unsafe { ID3D12CommandQueue::from_raw_borrowed(&held) }.cloned().ok_or_else(Error::empty)
}

fn wait(ask: impl Fn(*mut BOOL) -> Result<()>) -> Result<()> {
    let (started, mut done) = (Instant::now(), BOOL(0));
    while started.elapsed() < LONGEST {
        ask(&mut done)?;
        if done.as_bool() {
            return Ok(());
        }
        sleep(Duration::from_millis(1));
    }
    Err(Error::new("the GPU goes on"))
}

#[test]
fn every_direct3d_tells_when_the_gpu_is_done() -> Result<()> {
    use crate::process::probe::{d3d9_device, d3d11_chain, d3d12_chain};
    use windows::{Win32::System::LibraryLoader::LoadLibraryW, core::w};
    dxgi(&d3d11_chain()?)?;
    let (chain, own) = d3d12_chain()?;
    // SAFETY: a live swap chain, and a library that stays.
    unsafe {
        assert_eq!(queue(&chain, &chain.GetDevice()?)?, own);
        LoadLibraryW(w!("d3d9.dll"))?;
    }
    dxgi(&chain)?;
    d3d9(&d3d9_device()?.1.ok_or_else(Error::empty)?)
}
