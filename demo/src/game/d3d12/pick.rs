//! Depth written by clears, as the debug layer looks on: a wall in a square, something else beside it, and both gone by the Present.

use std::mem::ManuallyDrop;

use windows::{
    Win32::Graphics::{
        Direct3D12::*,
        Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_D32_FLOAT_S8X24_UINT, DXGI_SAMPLE_DESC},
    },
    core::Interface,
};

use super::{Game, transition};
use crate::{
    Result,
    game::{
        FIXED, HWND,
        pick::{Mode, Walk, square},
    },
};

const WRITTEN: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_DEPTH_WRITE;
const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;

type Use = (D3D12_BARRIER_SYNC, D3D12_BARRIER_ACCESS, D3D12_BARRIER_LAYOUT);
const DRAWN: Use = (D3D12_BARRIER_SYNC_DEPTH_STENCIL, D3D12_BARRIER_ACCESS_DEPTH_STENCIL_WRITE, D3D12_BARRIER_LAYOUT_DEPTH_STENCIL_WRITE);
const SHOWN: Use = (D3D12_BARRIER_SYNC_PIXEL_SHADING, D3D12_BARRIER_ACCESS_SHADER_RESOURCE, D3D12_BARRIER_LAYOUT_SHADER_RESOURCE);

/// Written, read by a shader, and written again.
fn show(list: &ID3D12GraphicsCommandList, newer: Option<&ID3D12GraphicsCommandList7>, texture: &ID3D12Resource) {
    let Some(list) = newer else {
        for [from, to] in [[WRITTEN, READ], [READ, WRITTEN]] {
            // SAFETY: a live list and texture.
            unsafe { list.ResourceBarrier(&[transition(texture, from, to)]) };
        }
        return;
    };
    for [from, to] in [[DRAWN, SHOWN], [SHOWN, DRAWN]] {
        let mut barrier = D3D12_TEXTURE_BARRIER {
            SyncBefore: from.0,
            SyncAfter: to.0,
            AccessBefore: from.1,
            AccessAfter: to.1,
            LayoutBefore: from.2,
            LayoutAfter: to.2,
            pResource: ManuallyDrop::new(Some(texture.clone())),
            ..Default::default()
        };
        barrier.Subresources.IndexOrFirstMipLevel = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
        let group = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_TEXTURE,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &barrier },
        };
        // SAFETY: the barrier lives through the call, and lets go of the texture behind it.
        unsafe {
            list.Barrier(&[group]);
            ManuallyDrop::drop(&mut barrier.pResource);
        }
    }
}

fn depth(device: &ID3D12Device, format: DXGI_FORMAT, mode: &Mode) -> Result<ID3D12Resource> {
    let (width, height) = mode.texture();
    let desc = D3D12_RESOURCE_DESC1 {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: width.into(),
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made = None;
    // SAFETY: the description lives through the call.
    unsafe {
        if mode.newer {
            let device: ID3D12Device10 = device.cast()?;
            device.CreateCommittedResource3(&heap, D3D12_HEAP_FLAG_NONE, &desc, DRAWN.2, None, None, None, &mut made)?;
        } else {
            let device: ID3D12Device8 = device.cast()?;
            device.CreateCommittedResource2(&heap, D3D12_HEAP_FLAG_NONE, &desc, WRITTEN, None, None, &mut made)?;
        }
    }
    made.ok_or_else(|| "no depth texture".into())
}

pub fn run(window: HWND, mut walk: Walk, mode: &Mode) -> Result<()> {
    let mut game = Game::new(window, true)?;
    if let Some(errors) = &game.errors {
        // A clear to another value than the texture was made for is slower, no more.
        let mut slow = [D3D12_MESSAGE_ID_CLEARDEPTHSTENCILVIEW_MISMATCHINGCLEARVALUE];
        let deny = D3D12_INFO_QUEUE_FILTER_DESC { NumIDs: 1, pIDList: slow.as_mut_ptr(), ..Default::default() };
        // SAFETY: the list lives through the call.
        unsafe { errors.AddStorageFilterEntries(&D3D12_INFO_QUEUE_FILTER { DenyList: deny, ..Default::default() })? };
    }
    let (scene, other) = (depth(&game.device, DXGI_FORMAT_D32_FLOAT_S8X24_UINT, mode)?, depth(&game.device, DXGI_FORMAT_D32_FLOAT, mode)?);
    let heap = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV, NumDescriptors: 2, ..Default::default() };
    // SAFETY: two views in a heap of two.
    let (_heap, views) = unsafe {
        let heap: ID3D12DescriptorHeap = game.device.CreateDescriptorHeap(&heap)?;
        let first = heap.GetCPUDescriptorHandleForHeapStart();
        let step = game.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_DSV) as usize;
        let views = [first, D3D12_CPU_DESCRIPTOR_HANDLE { ptr: first.ptr + step }];
        game.device.CreateDepthStencilView(&scene, None, views[0]);
        game.device.CreateDepthStencilView(&other, None, views[1]);
        (heap, views)
    };
    let newer: Option<ID3D12GraphicsCommandList7> = if mode.newer { Some(game.list.cast()?) } else { None };
    let look = |list: &ID3D12GraphicsCommandList, (width, height): (u32, u32)| {
        let view = D3D12_VIEWPORT { Width: width as f32, Height: height as f32, MaxDepth: 1., ..Default::default() };
        // SAFETY: a live list.
        unsafe { list.RSSetViewports(&[view]) };
    };
    let slope: Vec<_> = mode.slope().map(|(row, part)| ([row], part)).collect();
    while walk.step().is_some() {
        let point = walk.depth();
        game.show(square(), |list| {
            // SAFETY: live objects of one device, each left in the state it began in.
            unsafe {
                let clear = |view, value, area: Option<&[_]>| list.ClearDepthStencilView(view, D3D12_CLEAR_FLAG_DEPTH, value, 0, area);
                for view in [views[1], views[0], views[0]] {
                    list.OMSetRenderTargets(0, None, false, Some(&view));
                    look(list, mode.view());
                }
                clear(views[1], 0.25, None);
                show(list, newer.as_ref(), &other);
                // Twice, as a pass before the main one does.
                for value in [point / 2., point] {
                    clear(views[0], 0., None);
                    slope.iter().for_each(|(row, part)| clear(views[0], value * part, Some(row)));
                    show(list, newer.as_ref(), &scene);
                }
                clear(views[0], 1., None);
                clear(views[1], 1., None);
                list.OMSetRenderTargets(0, None, false, None);
                look(list, FIXED);
            }
        })?;
        if mode.generated {
            game.show(square(), |_| ())?;
        }
    }
    Ok(())
}
