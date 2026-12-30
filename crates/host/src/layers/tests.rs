use std::time::{Duration, Instant};

use gpu::Completion;
use protocol::{Api, LayoutCopy, SLOTS};
use types::{Fence, Shared};
use windows::{
    Win32::{
        Foundation::{GENERIC_ALL, GENERIC_READ, HANDLE},
        Graphics::{
            Direct3D11::*,
            Dxgi::{
                Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
                IDXGIResource,
            },
        },
    },
    core::{HSTRING, Interface, Owned},
};

use super::*;
use crate::{
    Options,
    tests::{adapter, ready, target},
};

struct Drawn {
    texture: Shared,
    _owner: ID3D11Texture2D,
}

/// Filled with one byte by a device that is not the host's.
fn drawn(device: &ID3D11Device, (width, height): (u32, u32), byte: u8) -> Result<Drawn> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
        ..Default::default()
    };
    let mut image = None;
    // SAFETY: local outputs; the pixels outlive the call.
    unsafe {
        device.CreateTexture2D(&desc, None, Some(&mut image))?;
        let image: ID3D11Texture2D = image.ok_or("no texture")?;
        fill(device, &image, (width, height), byte)?;
        let handle = image.cast::<IDXGIResource>()?.GetSharedHandle()?.0 as usize;
        Ok(Drawn { texture: Shared { handle, width, height }, _owner: image })
    }
}

fn write(context: &ID3D11DeviceContext, image: &ID3D11Texture2D, (width, height): (u32, u32), byte: u8) {
    let pixels = vec![byte; (width * height * 4) as usize];
    // SAFETY: the pixels cover the texture.
    unsafe { context.UpdateSubresource(image, 0, None, pixels.as_ptr().cast(), width * 4, 0) };
}

/// Complete on return: a layer without a fence promises that.
///
/// # Safety
/// The device's context is used by this thread alone.
unsafe fn fill(device: &ID3D11Device, image: &ID3D11Texture2D, size: (u32, u32), byte: u8) -> Result<()> {
    // SAFETY: the caller's promise.
    let done = unsafe { Completion::new(device)? };
    done.record(|context| {
        write(context, image, size, byte);
        Ok(())
    })?;
    done.ready(true)?;
    Ok(())
}

/// A fence of `device` and its handle for the others.
fn fence(device: &ID3D11Device) -> Result<(ID3D11Fence, Owned<HANDLE>)> {
    let mut fence: Option<ID3D11Fence> = None;
    // SAFETY: a local output; the handle is new.
    unsafe {
        device.cast::<ID3D11Device5>()?.CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut fence)?;
        let fence = fence.ok_or("no fence")?;
        let handle = Owned::new(fence.CreateSharedHandle(None, GENERIC_ALL.0, None)?);
        Ok((fence, handle))
    }
}

/// What the renderer would draw: each region's place and the byte of its first and last pixel.
type Seen = Vec<([i32; 2], [u8; 2])>;

fn seen(host: &Host, device: &ID3D11Device) -> Result<Seen> {
    let block = host.session.block();
    let mut copy = LayoutCopy::default();
    let (picture, _, regions) = copy.read(&block.layout, &block.picture).ok_or("nothing to draw")?;
    let session = block.session.load(std::sync::atomic::Ordering::Relaxed);
    let name = HSTRING::from(protocol::texture_name(session, picture.surface, picture.slot.into()));
    let mut staging = None;
    let mut map = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: the copy is mapped before it is read, inside the rows it has.
    unsafe {
        let image: ID3D11Texture2D = device.cast::<ID3D11Device1>()?.OpenSharedResourceByName(&name, GENERIC_READ.0)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        image.GetDesc(&mut desc);
        (desc.Usage, desc.BindFlags, desc.MiscFlags) = (D3D11_USAGE_STAGING, 0, 0);
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        device.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.ok_or("no staging")?;
        let context = device.GetImmediateContext()?;
        context.CopyResource(&staging, &image);
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let at = |x: u32, y: u32| *map.pData.cast::<u8>().add((y * map.RowPitch + x * 4) as usize);
        let seen = regions.iter().map(|Region { source, at: place }| (*place, [at(source.0, source.1), at(source.2 - 1, source.3 - 1)]));
        let seen = seen.collect();
        context.Unmap(&staging, 0);
        Ok(seen)
    }
}

#[test]
fn layers_of_another_device_show_move_change_and_go() -> Result<()> {
    let adapter = adapter()?;
    let device = gpu::d3d11(adapter)?;
    let mut host = Host::connect(target(16))?;
    ready(&host, Api::D3D11, adapter);
    let (big, small) = (drawn(&device, (64, 32), 10)?, drawn(&device, (16, 8), 20)?);
    let layer = |drawn: &Drawn, at| Layer { texture: drawn.texture, at, ready: None };

    assert!(host.show_layers(&[layer(&big, [0, 0]), layer(&small, [5, 6])], true)?);
    assert_eq!(seen(&host, &device)?, [([0, 0], [10, 10]), ([5, 6], [20, 20])]);
    let first = host.publication();

    // A move, a new order and a layer gone copy nothing.
    assert!(host.show_layers(&[layer(&small, [7, 8]), layer(&big, [1, 1])], false)?);
    assert_eq!(seen(&host, &device)?, [([7, 8], [20, 20]), ([1, 1], [10, 10])]);
    assert!(host.show_layers(&[layer(&small, [7, 8])], false)?);
    assert_eq!(seen(&host, &device)?, [([7, 8], [20, 20])]);
    assert_eq!(host.publication(), first);

    // SAFETY: this thread alone uses the device.
    unsafe { fill(&device, &small._owner, (16, 8), 30)? };
    assert!(host.show_layers(&[layer(&small, [7, 8])], true)?);
    assert_eq!(seen(&host, &device)?, [([7, 8], [30, 30])]);

    // One that comes back is copied unasked, with what was drawn meanwhile.
    assert!(host.show_layers(&[layer(&small, [7, 8]), layer(&big, [0, 0])], false)?);
    assert!(host.show_layers(&[layer(&small, [7, 8])], false)?);
    // SAFETY: as above.
    unsafe { fill(&device, &big._owner, (64, 32), 40)? };
    assert!(host.show_layers(&[layer(&small, [7, 8]), layer(&big, [0, 0])], false)?);
    assert_eq!(seen(&host, &device)?, [([7, 8], [30, 30]), ([0, 0], [40, 40])]);

    host.hide();
    assert!(host.show_layers(&[layer(&small, [7, 8]), layer(&big, [0, 0])], false)?);
    assert_eq!(seen(&host, &device)?.len(), 2, "hidden, all is copied again");

    let gone = Layer { texture: Shared { handle: 0xBAD, ..small.texture }, at: [0, 0], ready: None };
    assert!(host.show_layers(&[gone], true).is_err());
    assert_eq!(seen(&host, &device)?.len(), 2, "the last picture stays");
    assert!(host.show_layers(&[layer(&big, [3, 3])], true)?);
    assert_eq!(seen(&host, &device)?, [([3, 3], [40, 40])]);

    assert!(host.show_layers(&[], false)?);
    assert!(seen(&host, &device).is_err());
    assert!(host.show_layers(&[layer(&big, [3, 3])], false)?, "after nothing, all is copied again");
    assert_eq!(seen(&host, &device)?.len(), 1);
    Ok(())
}

#[test]
fn a_copy_waits_for_the_frame_its_owner_still_draws() -> Result<()> {
    let adapter = adapter()?;
    let device = gpu::d3d11(adapter)?;
    let mut host = Host::connect(target(18))?;
    ready(&host, Api::D3D11, adapter);
    let size = (64, 32);
    let (shown, other) = (drawn(&device, size, 0)?, gpu::d3d11(adapter)?);
    let ((gate, opens), (done, handle)) = (fence(&other)?, fence(&device)?);
    // SAFETY: this thread alone uses `device`, the opener alone `other`; the handles live through the test.
    unsafe {
        let context: ID3D11DeviceContext4 = device.GetImmediateContext()?.cast()?;
        let opener: ID3D11DeviceContext4 = other.GetImmediateContext()?.cast()?;
        let mut waits: Option<ID3D11Fence> = None;
        device.cast::<ID3D11Device5>()?.OpenSharedFence(*opens, &mut waits)?;
        let waits = waits.ok_or("no gate")?;
        for value in 1..=3 {
            // The owner's GPU stands here until the host has long asked for its copy.
            context.Wait(&waits, value)?;
            write(&context, &shown._owner, size, value as u8);
            context.Signal(&done, value)?;
            context.Flush();
            let layer = Layer { texture: shown.texture, at: [0, 0], ready: Some(Fence { handle: handle.0 as usize, value }) };
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    std::thread::sleep(Duration::from_millis(50));
                    opener.Signal(&gate, value).unwrap();
                    opener.Flush();
                });
                assert!(host.show_layers(&[layer], true)?);
                Ok::<_, Box<dyn std::error::Error>>(())
            })?;
            assert_eq!(seen(&host, &device)?, [([0, 0], [value as u8; 2])]);
        }
    }
    Ok(())
}

#[test]
fn a_layer_gone_from_the_end_keeps_the_textures() {
    let layer = |handle, height| Layer { texture: Shared { handle, width: 8, height }, at: [0, 0], ready: None };
    let first = Pack::new(&[layer(1, 4), layer(2, 6)], None);
    assert_eq!(first.size, (8, 10));
    let left = Pack { parts: first.parts[..1].to_vec(), ..first };
    assert_eq!(Pack::new(&[layer(1, 4)], Some(&left)).size, (8, 10));
    assert_eq!(Pack::new(&[layer(3, 4)], Some(&left)).size, (8, 10), "another texture of the same size");
    assert_eq!(Pack::new(&[layer(3, 5)], Some(&left)).size, (8, 5));
}

/// What a renderer that takes only pixels would draw, as `seen`, and what it takes anew after `last`.
fn printed(host: &Host, last: u64) -> Result<(Seen, Rect)> {
    let block = host.session.block();
    let mut copy = LayoutCopy::default();
    let (picture, _, regions) = copy.read(&block.layout, &block.picture).ok_or("nothing to draw")?;
    let surface = host.picture.as_ref().ok_or("no surface")?;
    let pixels = surface.mapping.view().read(picture.slot as usize).ok_or("no pixels")?;
    let at = |x, y| pixels[Rect(x, y, x, y).offset(picture.width)];
    let seen = regions.iter().map(|Region { source, at: place }| (*place, [at(source.0, source.1), at(source.2 - 1, source.3 - 1)]));
    Ok((seen.collect(), pixels.damage(last, (picture.width, picture.height))))
}

#[test]
fn a_renderer_that_takes_only_pixels_gets_the_layers_too() -> Result<()> {
    let device = gpu::d3d11(adapter()?)?;
    let mut host = Host::with_options(target(20), "test.dll", &Options { force_pixels: true, ..Options::default() })?;
    // Direct3D 9 does not say which GPU it is on.
    ready(&host, Api::D3D9, 0);
    let (big, small) = (drawn(&device, (64, 32), 10)?, drawn(&device, (16, 8), 20)?);
    let (done, handle) = fence(&device)?;
    let reach = |value| -> Result<()> {
        // SAFETY: this thread alone uses the device.
        unsafe { device.GetImmediateContext()?.cast::<ID3D11DeviceContext4>()?.Signal(&done, value)? };
        Ok(())
    };
    let layer = |drawn: &Drawn, at, value| Layer { texture: drawn.texture, at, ready: Some(Fence { handle: handle.0 as usize, value }) };
    reach(1)?;
    assert!(host.show_layers(&[layer(&big, [0, 0], 1), layer(&small, [5, 6], 1)], true)?);
    assert_eq!(printed(&host, 0)?.0, [([0, 0], [10, 10]), ([5, 6], [20, 20])]);

    let first = host.publication();
    assert!(host.show_layers(&[layer(&small, [7, 8], 1), layer(&big, [1, 1], 1)], true)?);
    assert_eq!(printed(&host, 0)?.0, [([7, 8], [20, 20]), ([1, 1], [10, 10])]);
    assert_eq!(host.publication(), first, "nothing new to copy");

    // SAFETY: as above.
    unsafe { fill(&device, &small._owner, (16, 8), 30)? };
    reach(2)?;
    let layers = [layer(&big, [1, 1], 1), layer(&small, [9, 9], 2)];
    assert!(host.show_layers(&layers, true)?);
    let expected = vec![([1, 1], [10, 10]), ([9, 9], [30, 30])];
    assert_eq!(printed(&host, first.revision)?, (expected.clone(), Rect(0, 32, 16, 40)));

    // One comes back with the frame it had.
    assert!(host.show_layers(&layers[..1], true)?);
    assert!(host.show_layers(&layers, true)?);
    assert_eq!(printed(&host, 0)?.0, expected);

    // The renderer reads all it has.
    for value in 3..3 + SLOTS {
        reach(value)?;
        host.show_layers(&[layer(&big, [1, 1], value), layer(&small, [9, 9], value)], true)?;
    }
    let surface = host.picture.as_ref().ok_or("no surface")?;
    let view: *const protocol::pixels::View = surface.mapping.view();
    // SAFETY: the surface stays: every later call finds the same size and renderer.
    let reads: Vec<_> = (0..SLOTS as usize).filter_map(|slot| unsafe { &*view }.read(slot)).collect();
    // SAFETY: as above.
    unsafe { fill(&device, &small._owner, (16, 8), 40)? };
    reach(20)?;
    let layers = [layer(&big, [1, 1], 20), layer(&small, [3, 3], 20)];
    let before = host.publication();
    assert!(!host.show_layers(&layers, true)?);
    assert_eq!(host.publication(), before);
    drop(reads);
    assert_eq!(printed(&host, 0)?.0, expected, "the old places stay with the old pixels");
    assert!(host.show_layers(&layers, true)?);
    assert_eq!(printed(&host, 0)?.0, [([1, 1], [10, 10]), ([3, 3], [40, 40])]);

    assert!(host.show_layers(&[], false)?);
    assert!(printed(&host, 0).is_err());
    assert!(host.show_layers(&layers[1..], false)?);
    assert_eq!(printed(&host, 0)?.0, [([3, 3], [40, 40])]);
    Ok(())
}

#[test]
fn a_waker_ends_the_wait_from_another_thread() -> Result<()> {
    let host = Host::connect(target(17))?;
    let waker = host.waker();
    let started = Instant::now();
    host.wait_for_input(Duration::from_millis(100));
    assert!(started.elapsed() >= Duration::from_millis(90), "nobody woke it");
    std::thread::spawn(move || waker.wake());
    host.wait_for_input(Duration::from_secs(20));
    assert!(started.elapsed().as_secs() < 10);
    Ok(())
}
