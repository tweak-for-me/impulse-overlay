use super::*;
use windows::Win32::System::Threading::SetEvent;

fn queue() -> Result<Rc<Queue>> {
    Ok(Rc::new(Queue::new(crate::tests::adapter()?)?))
}

#[test]
fn a_named_texture_keeps_every_byte_outside_the_patch() -> Result<()> {
    let q = queue()?;
    let session = u64::from(std::process::id()) << 32 | 12;
    let (width, height) = (67, 5);
    let picture = Picture::new(protocol::Api::D3D12, 1, width, height);
    let images = q.images(session, picture)?;
    let full = Rect::full((width, height));
    let mut pixels: Vec<u8> = (0..width * height * 4).map(|i| i as u8).collect();
    images.fill(2, &pixels, full)?;
    let mut expected = pixels.clone();
    for patch in [Rect(2, 1, 65, 4), Rect(66, 4, 67, 5)] {
        pixels.iter_mut().for_each(|byte| *byte = byte.wrapping_add(7));
        for y in patch.1..patch.3 {
            let range = ((y * width + patch.0) * 4) as usize..((y * width + patch.2) * 4) as usize;
            expected[range.clone()].copy_from_slice(&pixels[range]);
        }
        images.fill(2, &pixels, patch)?;
    }
    let name = HSTRING::from(protocol::texture_name(session, picture.surface, 2));
    // SAFETY: the readback and the reopened texture stay live through the copy fence.
    unsafe {
        let handle = Owned::new(q.device.OpenSharedHandleByName(&name, GENERIC_ALL.0)?);
        let mut image = None;
        q.device.OpenSharedHandle(*handle, &mut image)?;
        let image = image.ok_or("no texture")?;
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
        let desc = images.upload.GetDesc();
        let mut buffer = None;
        q.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut buffer)?;
        let buffer = buffer.ok_or("no readback")?;
        let [dst, src] = locations(&buffer, &image, width, height);
        if let Err(error) = q.submit(&src, &dst, 0, 0) {
            std::mem::forget((q, buffer, image));
            return Err(error);
        }
        let mut ptr = std::ptr::null_mut();
        buffer.Map(0, None, Some(&mut ptr))?;
        let ptr = NonNull::new(ptr.cast::<u8>()).ok_or("no readback mapping")?;
        for (y, row) in expected.chunks_exact(width as usize * 4).enumerate() {
            let at = ptr.as_ptr().add(y * pitch(width) as usize);
            assert_eq!(std::slice::from_raw_parts(at, row.len()), row);
        }
    }
    Ok(())
}

#[test]
fn a_new_session_reclaims_a_disconnected_copy_only_after_its_fence() -> Result<()> {
    let mut queue = queue()?;
    // Keep this simulated disconnect out of concurrent tests on the same GPU.
    Rc::get_mut(&mut queue).ok_or("shared test queue")?.adapter = u64::MAX;
    let fence = queue.fence.clone();
    queue.serial.set(1);
    queue.disconnect();
    assert!(outstanding().contains(&u64::MAX));
    // SAFETY: this test fence has no real GPU work queued.
    unsafe { fence.Signal(1)? };
    assert!(!outstanding().contains(&u64::MAX));
    Ok(())
}

#[test]
fn a_stale_wake_does_not_confirm_a_copy() -> Result<()> {
    let q = queue()?;
    let picture = Picture::new(protocol::Api::D3D12, 2, 8, 8);
    let session = u64::from(std::process::id()) << 32 | 12;
    let images = q.images(session, picture)?;
    let mapping = crate::Mapping::new(session, picture)?;
    let paint = || mapping.view().paint(0, 1, 0, || images.fill(0, &[42; 256], Rect::full((8, 8))));
    // SAFETY: the queue holds both resources after the failed wake. Release the gate before assertions.
    unsafe {
        let gate: ID3D12Fence = q.device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        SetEvent(q.event())?;
        q.queue.Wait(&gate, 1)?;
        let result = paint();
        let busy = q.in_flight();
        let retry = paint();
        drop(images);
        gate.Signal(1)?;
        assert_eq!(WaitForSingleObject(q.event(), 1000), WAIT_OBJECT_0);
        assert!(result.is_err() && retry.is_err() && busy && q.failed());
        assert!(mapping.view().acquire(0).is_none());
        assert_eq!(q.fence.GetCompletedValue(), 1);
        assert!(!q.in_flight());
        assert!(q.pending.take().is_none());
    }
    Ok(())
}
