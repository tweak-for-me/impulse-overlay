use super::*;
use crate::tests::{adapter, ready, target};
use protocol::SLOTS;
use windows::{
    Win32::{
        Foundation::GENERIC_READ,
        Graphics::{Direct3D11::*, Dxgi::DXGI_ERROR_WAS_STILL_DRAWING},
    },
    core::{HSTRING, Interface},
};

fn visible(host: &Host, reader: &ID3D11Device1) -> Result<Vec<u8>> {
    let block = host.session.block();
    let picture = block.picture.picture().ok_or("no picture")?;
    let name = HSTRING::from(protocol::texture_name(block.session.load(Relaxed), picture.surface, picture.slot.into()));
    // SAFETY: this test owns the second context and holds the publication unchanged through readback.
    unsafe {
        let source: ID3D11Texture2D = reader.OpenSharedResourceByName(&name, GENERIC_READ.0)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        source.GetDesc(&mut desc);
        let desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            ..desc
        };
        let mut staging = None;
        reader.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.ok_or("no staging texture")?;
        let ctx = reader.GetImmediateContext()?;
        ctx.CopyResource(&staging, &source);
        ctx.Flush();
        let start = std::time::Instant::now();
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        while let Err(error) = ctx.Map(&staging, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut mapped)) {
            if error.code() != DXGI_ERROR_WAS_STILL_DRAWING || start.elapsed().as_secs() >= 1 {
                return Err(error.into());
            }
            std::thread::yield_now();
        }
        let mut bytes = Vec::new();
        for y in 0..desc.Height as usize {
            let row = mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize);
            bytes.extend_from_slice(std::slice::from_raw_parts(row, desc.Width as usize * 4));
        }
        ctx.Unmap(&staging, 0);
        Ok(bytes)
    }
}

#[test]
fn queued_patches_survive_rotation_and_a_busy_attempt() -> Result<()> {
    let mut host = Host::connect(target(11))?;
    let gpu = adapter()?;
    ready(&host, Api::D3D11, gpu);
    let reader = gpu::d3d11(gpu)?.cast()?;
    let size = (67, 3);
    let mut pixels = [17; 67 * 3 * 4];
    let patch = |x| Rect(x, 1, x + 1, 2);
    for _ in 0..SLOTS {
        assert!(host.submit_pixels(size, patch(0), &pixels)?);
        assert!(host.wait()?.is_some());
    }
    let first = host.publication();
    let mut expected = std::collections::VecDeque::new();
    for x in [2, 3, 64, 5, 6, 7, 8] {
        pixels[patch(x).offset(size.0)] = x as u8;
        let accepted = host.submit_pixels(size, patch(x), &pixels)?;
        assert_eq!(accepted, x != 64);
        if accepted {
            expected.push_back(pixels);
        }
        if x == 64 {
            assert_eq!(host.publication(), first);
            assert!(host.pending());
        } else if x < 5 {
            continue;
        }
        assert!(host.wait()?.is_some());
        assert_eq!(visible(&host, &reader)?, expected.pop_front().ok_or("missing frame")?);
    }
    assert!(host.wait()?.is_some());
    assert_eq!(visible(&host, &reader)?, pixels);
    assert!(!host.pending());
    Ok(())
}

#[test]
fn tiled_rendering_publishes_complete_slots_after_skips_and_mode_changes() -> Result<()> {
    let mut host = Host::connect(target(15))?;
    let gpu = adapter()?;
    ready(&host, Api::D3D11, gpu);
    let device = gpu::d3d11(gpu)?;
    let reader = gpu::d3d11(gpu)?.cast()?;
    let size = (16, 4);
    let full = Some(Rect::full(size));
    let a = Rect(1, 1, 2, 2);
    let b = Rect(12, 2, 13, 3);
    let mut tiles = [a, b].map(|bounds| crate::Tile { bounds, revision: 0 });
    let mut bytes = [13; 16 * 4 * 4];
    let submit = |host: &mut Host, tiles: &[crate::Tile], data: &[u8; 256], expected| {
        // SAFETY: the test owns both contexts and serializes their use on this thread.
        unsafe {
            host.render_tiles_on(&device, size, tiles, |ctx, image, damage| {
                assert_eq!(damage, expected);
                if let Some(patch) = damage {
                    gpu::write(ctx, image, size.0, data, patch);
                }
                Ok(())
            })
        }
    };
    for patch in [full; SLOTS as usize].into_iter().chain([None]) {
        assert!(submit(&mut host, &tiles, &bytes, patch)?);
        assert!(host.wait()?.is_some());
        assert_eq!(visible(&host, &reader)?, bytes);
    }
    let current = host.publication();
    tiles[0].revision += 1;
    bytes[a.offset(size.0)] = 22;
    let first = bytes;
    assert!(submit(&mut host, &tiles, &bytes, Some(a))?);
    tiles[1].revision += 1;
    bytes[b.offset(size.0)] = 23;
    let second = bytes;
    assert!(submit(&mut host, &tiles, &bytes, Some(a.union(b)))?);
    tiles[0].revision += 1;
    bytes[a.offset(size.0)] = 24;
    assert!(!submit(&mut host, &tiles, &bytes, None)?);
    assert_eq!(host.publication(), current);
    for frame in [first, second] {
        assert!(host.wait()?.is_some());
        assert_eq!(visible(&host, &reader)?, frame);
    }
    let invalid = crate::Tile { bounds: Rect(0, 0, 17, 1), revision: 0 };
    assert!(submit(&mut host, &[invalid], &bytes, None).is_err());
    assert!(submit(&mut host, &tiles, &bytes, Some(a.union(b)))?);
    assert!(host.wait()?.is_some());
    assert_eq!(visible(&host, &reader)?, bytes);

    bytes[0] = 99;
    // SAFETY: the writer owns this context and the complete BGRA image.
    unsafe {
        assert!(host.render_on(&device, size, |ctx, image| {
            gpu::write(ctx, image, size.0, &bytes, Rect::full(size));
            Ok(())
        })?);
    }
    assert!(host.wait()?.is_some());
    assert!(submit(&mut host, &tiles, &bytes, full)?);
    assert!(host.wait()?.is_some());
    assert_eq!(visible(&host, &reader)?, bytes);
    Ok(())
}

#[test]
fn switching_writers_repairs_the_cpu_baseline() -> Result<()> {
    let mut host = Host::connect(target(12))?;
    let gpu = adapter()?;
    ready(&host, Api::D3D11, gpu);
    let reader = gpu::d3d11(gpu)?.cast()?;
    let size = (8, 2);
    let mut pixels = [31; 64];
    let small = Rect(0, 0, 1, 1);
    host.update_atlas(size, None, &pixels)?;
    let atlas = host.session.block().atlas.picture();
    assert!(host.update(size, None, &pixels)?);
    pixels[0] = 16;
    assert!(host.submit_pixels(size, small, &pixels)?);
    assert!(host.update(size, None, &pixels)?);
    assert_eq!(host.wait()?, None);
    assert_eq!(visible(&host, &reader)?, pixels);
    for _ in 0..SLOTS {
        assert!(host.submit_pixels(size, small, &pixels)?);
        assert!(host.wait()?.is_some());
    }
    let session = host.session.block().session.load(Relaxed);
    let next = Picture::new(Api::D3D11, host.publication().surface + 1, size.0, size.1);
    let _collision = Mapping::new(session, next)?;
    pixels[60] = 75;
    assert!(host.update(size, Some(Rect(7, 1, 8, 2)), &pixels).is_err());
    pixels[0] = 42;
    assert!(host.submit_pixels(size, small, &pixels)?);
    assert!(host.wait()?.is_some());
    assert_eq!(visible(&host, &reader)?, pixels);
    assert!(host.render(size, |ctx, image| {
        // SAFETY: the full 8x2 BGRA slot holds exactly 64 bytes.
        unsafe { gpu::write(ctx, image, 8, &[99; 64], Rect::full(size)) };
        Ok(())
    })?);
    assert!(host.wait()?.is_some());
    assert_eq!(visible(&host, &reader)?, [99; 64]);
    for _ in 0..SLOTS {
        assert!(host.submit_pixels(size, small, &pixels)?);
        assert!(host.wait()?.is_some());
        assert_eq!(visible(&host, &reader)?, pixels);
    }
    assert_eq!(host.session.block().atlas.picture(), atlas);
    Ok(())
}

#[test]
fn failed_async_resize_requires_a_full_baseline() -> Result<()> {
    let mut host = Host::connect(target(14))?;
    let gpu = adapter()?;
    ready(&host, Api::D3D11, gpu);
    let reader = gpu::d3d11(gpu)?.cast()?;
    let mut pixels = [12; 72];
    for _ in 0..SLOTS {
        assert!(host.submit_pixels((8, 2), Rect::full((8, 2)), &pixels[..64])?);
        assert!(host.wait()?.is_some());
    }
    let session = host.session.block().session.load(Relaxed);
    let last = host.publication();
    let _collision = Mapping::new(session, Picture::new(Api::D3D11, last.surface + 1, 9, 2))?;
    pixels[0] = 42;
    assert!(host.submit_pixels((9, 2), Rect(0, 0, 1, 1), &pixels).is_err());
    assert_eq!(host.publication(), last);
    pixels[60] = 99;
    assert!(host.submit_pixels((8, 2), Rect(7, 1, 8, 2), &pixels[..64])?);
    assert!(host.wait()?.is_some());
    assert_eq!(visible(&host, &reader)?, pixels[..64]);
    Ok(())
}

#[test]
fn invalid_or_stale_queued_pixels_never_replace_the_last_frame() -> Result<()> {
    let mut host = Host::connect(target(13))?;
    let gpu = adapter()?;
    ready(&host, Api::D3D11, gpu);
    let small = Rect(1, 1, 2, 2);
    assert!(host.submit_pixels((4, 4), small, &[31; 64])?);
    let current = host.wait()?.ok_or("missing publication")?;
    assert!(host.submit_pixels((8, 2), small, &[65; 64])?);
    assert!(host.submit_pixels((5, 4), small, &[0; 64]).is_err());
    assert!(host.submit_pixels((16385, 1), small, &[0; 16385 * 4]).is_err());
    assert_eq!(host.publication(), current);
    host.session.block().generation.fetch_add(1, Relaxed);
    assert!(host.wait().is_err());
    assert!(!host.pending());
    assert_eq!(host.publication(), current);
    assert!(host.submit_pixels((8, 2), small, &[65; 64])?);
    assert_ne!(host.wait()?.ok_or("no replacement")?.surface, current.surface);
    assert!(host.submit_pixels((8, 2), small, &[66; 64])?);
    host.hide();
    assert_eq!(host.wait()?, None);
    assert_eq!(host.session.block().picture.picture(), None);
    Ok(())
}

#[test]
fn rotating_slots_keep_changes_from_all_intervening_frames() -> Result<()> {
    let mut host = Host::connect(target(4))?;
    ready(&host, Api::OpenGl, 0);
    let size = (SLOTS as u32 + 3, 2);
    let mut pixels = vec![17; size.0 as usize * 8];
    for x in 0..size.0 {
        pixels[Rect(x, 1, x + 1, 2).offset(size.0)] = x as u8;
        assert!(host.update(size, Some(Rect(x, 1, x + 1, 2)), &pixels)?);
        let slot = host.session.block().picture.picture().ok_or("no picture")?.slot;
        let view = host.picture.as_ref().ok_or("no surface")?.mapping.view();
        let read = view.read(slot as usize).ok_or("no pixels")?;
        assert_eq!(&*read, pixels);
    }
    let published = host.session.block().picture.picture().ok_or("no picture")?;
    assert_eq!(published.slot, 2);
    let bytes = pixels::size(size, published.surface).ok_or("invalid size")?;
    let address = host.picture.as_ref().ok_or("no surface")?.mapping.view().address();
    // SAFETY: a second reader of the same mapping, dropped before the producer.
    let view = unsafe { pixels::View::new(address, bytes) }.ok_or("no view")?;
    let first = view.read(0).ok_or("no first slot")?;
    let others: Vec<_> = (1..SLOTS as usize).filter(|&slot| slot != 2).filter_map(|slot| view.read(slot)).collect();
    assert_eq!(others.len() as u64, SLOTS - 2);
    pixels[0] = 92;
    assert!(!host.update(size, Some(Rect(0, 0, 1, 1)), &pixels)?);
    assert_eq!(host.session.block().picture.picture(), Some(published));
    assert_eq!(host.publication().revision, SLOTS + 3);
    pixels[4] = 93;
    assert!(!host.update(size, Some(Rect(1, 0, 2, 1)), &pixels)?);
    assert_eq!(host.picture.as_ref().ok_or("no surface")?.missed, 2);
    drop(first);
    assert!(host.update(size, None, &pixels)?);
    let surface = host.picture.as_ref().ok_or("no retry")?;
    assert_eq!((surface.publication().revision, surface.missed), (SLOTS + 4, 0));
    assert_eq!(surface.patches[2], Some(Rect(0, 0, 2, 1)));
    let read = view.read(0).ok_or("no retry")?;
    assert_eq!(&*read, pixels);
    assert_eq!(read.damage(SLOTS + 3, size), Rect::full(size));
    Ok(())
}

#[test]
fn a_stale_upload_does_not_replace_a_completed_frame() -> Result<()> {
    let mut host = Host::connect(target(5))?;
    ready(&host, Api::D3D11, adapter()?);
    let size = (8, 8);
    let pixels = [32; 256];
    host.update(size, None, &pixels)?;
    let last = host.session.block().picture.picture();
    let mut next = host.uploads.open(&mut host.session, size, true)?;
    host.session.block().generation.fetch_add(1, Relaxed);
    assert!(next.fill(&host.session, Onto::Picture(None), &pixels, None).is_err());
    assert_eq!(next.publication().revision, 0);
    assert_eq!(host.session.block().picture.picture(), last);
    assert!(host.update(size, None, &pixels)?);
    assert_ne!(host.session.block().picture.picture(), last);
    Ok(())
}

#[test]
fn vulkan_import_limits_apply_before_the_first_upload_and_per_size() -> Result<()> {
    let mut host = Host::connect(target(9))?;
    ready(&host, Api::Vulkan, adapter()?);
    assert!(host.update((8, 8), None, &[11; 256])?);
    assert!(!host.copy_queue());
    host.session.block().set_vulkan_copy_limit(8, 8);
    host.replace((9, 8), &[12; 288])?;
    assert!(!host.copy_queue());
    host.replace((8, 8), &[13; 256])?;
    assert!(host.copy_queue());
    Ok(())
}

#[test]
fn rejected_d3d11_imports_can_recover_on_both_layers() -> Result<()> {
    let mut host = Host::with_options(target(10), "test.dll", &Options { force_d3d11: true, ..Options::default() })?;
    ready(&host, Api::D3D12, adapter()?);
    let size = (8, 8);
    let pixels = [42; 256];
    host.replace(size, &pixels)?;
    assert!(host.update_atlas(size, None, &pixels)?);
    let ui = host.publication();
    let atlas = host.session.block().atlas.picture();
    host.picture.as_ref().ok_or("no UI")?.mapping.view().fallback();
    host.atlas.as_ref().ok_or("no atlas")?.mapping.view().fallback();
    host.replace(size, &pixels)?;
    assert!(host.update_atlas(size, None, &pixels)?);
    assert_ne!(ui, host.publication());
    assert_ne!(atlas, host.session.block().atlas.picture());
    assert!(!host.copy_queue());
    Ok(())
}

#[test]
fn copy_rejection_republishes_static_pixels_with_d3d11() -> Result<()> {
    let mut host = Host::connect(target(7))?;
    let gpu = adapter()?;
    ready(&host, Api::Vulkan, gpu);
    host.session.block().set_vulkan_copy_limit(8, 8);
    let size = (8, 8);
    let pixels = [31; 256];
    assert!(host.update_atlas(size, None, &pixels)?);
    let first = host.session.block().atlas.picture().ok_or("no atlas")?;
    assert!(Picture::is_d3d12(first.surface));
    host.atlas.as_ref().ok_or("no mapping")?.mapping.view().fallback();
    assert!(host.update_atlas(size, None, &pixels)?);
    let replacement = host.session.block().atlas.picture().ok_or("missing fallback")?;
    assert!(!Picture::is_d3d12(replacement.surface));
    assert_ne!(first.surface, replacement.surface);
    assert!(!host.update_atlas(size, None, &pixels)?);
    ready(&host, Api::D3D12, gpu);
    assert!(host.update_atlas(size, None, &pixels)?);
    let direct = host.session.block().atlas.picture().ok_or("no D3D12 atlas")?;
    assert!(Picture::is_d3d12(direct.surface));
    ready(&host, Api::Vulkan, gpu);
    assert!(host.update_atlas(size, None, &pixels)?);
    let again = host.session.block().atlas.picture().ok_or("no Vulkan atlas")?;
    assert!(!Picture::is_d3d12(again.surface));
    Ok(())
}

#[test]
fn a_rejected_picture_does_not_replace_the_shared_atlas() -> Result<()> {
    let mut host = Host::connect(target(6))?;
    ready(&host, Api::OpenGl, adapter()?);
    let size = (8, 8);
    let pixels = [32; 256];
    host.update(size, None, &pixels)?;
    host.update_atlas(size, None, &pixels)?;
    assert_eq!(host.transport(), "interop");
    let atlas = host.session.block().atlas.picture();
    host.picture.as_ref().ok_or("no picture")?.mapping.view().fallback();
    host.replace(size, &pixels)?;
    assert_eq!(host.transport(), "pixels");
    assert!(!host.update_atlas(size, None, &pixels)?);
    assert_eq!(host.session.block().atlas.picture(), atlas);
    host.hide();
    assert_eq!(host.transport(), "interop");
    Ok(())
}
