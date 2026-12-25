use std::sync::atomic::Ordering::Relaxed;

use windows::Win32::{Foundation::HMODULE, Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE};

use protocol::SLOTS;

use super::*;

fn fixture(number: u32) -> Result<(Block, ID3D11Device)> {
    // SAFETY: a zeroed block represents an empty local session, all outputs are local.
    unsafe {
        let block: Block = std::mem::zeroed();
        let mut device = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
        let device = device.ok_or("no device")?;
        let id = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()?.AdapterLuid;
        block.session.store(u64::from(std::process::id()) << 32 | u64::from(number), Relaxed);
        block.api.store(Api::D3D11 as u32, Relaxed);
        block.adapter.store((id.HighPart as u64) << 32 | u64::from(id.LowPart), Relaxed);
        block.generation.store(1, Relaxed);
        Ok((block, device))
    }
}

fn paint(context: &ID3D11DeviceContext, image: &ID3D11Texture2D) -> Result<()> {
    // SAFETY: this device owns the reserved BGRA render target.
    unsafe {
        let mut view = None;
        context.GetDevice()?.CreateRenderTargetView(image, None, Some(&mut view))?;
        context.ClearRenderTargetView(&view.ok_or("no render target")?, &[1., 0., 1., 1.]);
    }
    Ok(())
}

#[test]
fn pending_is_private_and_the_last_frame_needs_no_repaint() -> Result<()> {
    let (block, device) = fixture(101)?;
    // SAFETY: this test owns the device and its immediate context.
    let mut layer = unsafe { Publisher::new(&block, |b| &b.picture, 1, &device, (16, 16))? };
    assert!(layer.submit(&block, paint)?);
    assert_eq!(block.picture.picture(), None);
    assert!(layer.mapping.view().acquire(0).is_none());
    assert!(layer.submit(&block, paint)?);
    assert!(!layer.submit(&block, |_, _| panic!("pending slot overwritten"))?);
    while !layer.poll(&block)? {
        std::thread::yield_now();
    }
    let first = layer.mapping.view().acquire(0).ok_or("not released")?;
    assert_eq!((first.revision, first.handle), (1, 0));
    assert!(layer.pending());
    assert!(layer.mapping.view().acquire(1).is_none());
    assert!(layer.wait(&block)?);
    let second = layer.mapping.view().acquire(1).ok_or("not released")?;
    assert_eq!(second.revision, 2);
    assert!(!layer.pending());
    let mut others = Vec::new();
    for slot in 2..SLOTS as usize {
        others.extend(layer.mapping.view().acquire(slot - 1));
        assert!(layer.submit(&block, paint)? && layer.wait(&block)?);
    }
    assert_eq!(others.len() as u64, SLOTS - 3);
    assert!(!layer.submit(&block, |_, _| panic!("reader's slot overwritten"))?);
    assert_eq!(layer.publication().revision, SLOTS);
    layer.mapping.view().release(first);
    assert!(layer.submit(&block, paint)?);
    assert!(layer.mapping.view().acquire(0).is_none());
    block.picture.hide();
    assert!(layer.wait(&block).is_err());
    assert!(block.picture.picture().is_none());
    layer.mapping.view().release(second);
    Ok(())
}

#[test]
fn replacement_and_renderer_reset_invalidate_outstanding_writes() -> Result<()> {
    let (block, device) = fixture(102)?;
    // SAFETY: this test owns the device and its immediate context.
    let open = |n| unsafe { Publisher::new(&block, |b| &b.atlas, n, &device, (8, 8)) };
    let mut first = open(1)?;
    assert!(first.submit(&block, paint)? && first.wait(&block)?);
    assert!(first.submit(&block, paint)?);
    let mut next = open(2)?;
    assert!(next.submit(&block, paint)?);
    assert_eq!(block.atlas.picture().map(|p| p.surface), Some(1));
    assert!(next.wait(&block)?);
    assert!(first.wait(&block).is_err());
    let visible = block.atlas.picture();
    assert_eq!(visible.map(|p| p.surface), Some(2));
    assert!(block.picture.picture().is_none());
    assert!(next.submit(&block, paint)?);
    assert!(next.submit(&block, paint)?);
    block.generation.fetch_add(1, Relaxed);
    assert!(next.wait(&block).is_err());
    assert!(!next.pending());
    assert!(!next.poll(&block)?);
    assert_eq!(block.atlas.picture(), visible);
    let mut failed = open(3)?;
    assert!(failed.submit(&block, paint)?);
    failed.mapping.view().fallback();
    assert!(failed.wait(&block).is_err());
    assert_eq!(block.atlas.picture(), visible);
    Ok(())
}

#[test]
fn hiding_an_empty_layer_revokes_its_first_frame() -> Result<()> {
    let (block, device) = fixture(104)?;
    // SAFETY: this test owns the device and its immediate context.
    let mut publisher = unsafe { Publisher::new(&block, |b| &b.picture, 1, &device, (8, 8))? };
    assert!(publisher.submit(&block, paint)?);
    block.picture.hide();
    assert!(publisher.wait(&block).is_err());
    assert!(!publisher.valid(&block));
    assert!(block.picture.picture().is_none());
    Ok(())
}

#[test]
fn failed_repaint_preserves_the_readers_last_frame() -> Result<()> {
    let (block, device) = fixture(105)?;
    for number in 1..=3 {
        // SAFETY: this test owns the device and its immediate context.
        let mut publisher = unsafe { Publisher::new(&block, |b| &b.picture, number, &device, (8, 8))? };
        assert!(publisher.submit(&block, paint)? && publisher.wait(&block)?);
        let visible = block.picture.picture().ok_or("missing frame")?;
        assert!(publisher.submit(&block, paint)?);
        match number {
            1 => publisher.cancel(),
            2 => assert!(publisher.submit(&block, |_, _| Err("cancelled".into())).is_err()),
            _ => {
                let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| publisher.submit(&block, |_, _| panic!("draw"))));
                assert!(panic.is_err());
            }
        }
        assert!(!publisher.valid(&block) && !publisher.pending());
        assert!(!publisher.poll(&block)?);
        assert_eq!(block.picture.picture(), Some(visible));
        let view = publisher.mapping.view();
        assert!(!view.failed());
        let ticket = view.acquire(visible.slot as usize).ok_or("previous frame lost")?;
        view.release(ticket);
        block.picture.hide();
    }
    Ok(())
}

#[test]
fn cannot_publish_across_sessions_or_adapters() -> Result<()> {
    let (block, device) = fixture(103)?;
    // SAFETY: this test owns the device and its immediate context.
    let open = |n| unsafe { Publisher::new(&block, |b| &b.picture, n, &device, (8, 8)) };
    assert!(open(0).is_err() && open(1 << 29).is_err());
    let mut layer = open(1)?;
    assert!(layer.submit(&block, paint)?);
    block.session.fetch_add(1000, Relaxed);
    assert!(layer.wait(&block).is_err());
    block.adapter.fetch_xor(1, Relaxed);
    assert!(open(2).is_err());
    assert!(block.picture.picture().is_none());
    Ok(())
}
