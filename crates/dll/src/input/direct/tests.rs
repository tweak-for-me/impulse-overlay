use super::*;

#[test]
fn immediate_layouts_are_device_specific() {
    assert!(standard(Kind::Keyboard, 256));
    assert!(!standard(Kind::Mouse, 256));
    assert!(standard(Kind::Mouse, 16));
    assert!(standard(Kind::Mouse, 20));
    assert!(!standard(Kind::Keyboard, 20));
    assert!(!standard(Kind::Mouse, 24));
}

#[test]
fn peek_count_partial_read_and_flush_are_per_device() {
    *UP.lock().unwrap_or_else(PoisonError::into_inner) =
        Some(Releases { time: 32, keys: vec![DIK_A, DIK_LSHIFT], buttons: vec![12, 16], devices: Vec::new() });
    unsafe fn read(id: usize, kind: Kind, size: u32, out: *mut DIDEVICEOBJECTDATA, limit: u32, flags: u32) -> u32 {
        // SAFETY: the test supplies the records. Its mouse has no fifth button.
        unsafe { emit(id, kind, size, out, limit, flags, |offset| kind == Kind::Keyboard || offset < 16) }
    }
    let mut events = [DIDEVICEOBJECTDATA::default(); 2];
    let out = events.as_mut_ptr();
    let key = Kind::Keyboard;
    // SAFETY: two full records, or a null buffer for count and flush.
    unsafe {
        assert_eq!(read(1, key, FULL, null_mut(), u32::MAX, DIGDD_PEEK), 2);
        assert_eq!(read(1, key, FULL, out, 1, DIGDD_PEEK), 1);
        let first = events[0];
        assert_eq!(read(1, key, FULL, out, 1, 0), 1);
        assert_eq!(first, events[0]);
        assert_eq!((first.dwOfs, first.dwData, first.dwTimeStamp), (DIK_A, 0, 32));
        assert_eq!(read(1, key, FULL, out, 2, 0), 1);
        assert_eq!(events[0].dwOfs, DIK_LSHIFT);
        assert_eq!(read(1, key, FULL, out, 2, 0), 0);
        assert_eq!(read(2, key, FULL, null_mut(), u32::MAX, 0), 2);
        assert_eq!(read(2, key, FULL, out, 2, 0), 0);
        assert_eq!(read(3, Kind::Mouse, FULL, out, 2, 0), 1);
        assert_eq!(events[0].dwOfs, 12);
        let mut old = [DIDEVICEOBJECTDATA_DX3::default(); 3];
        assert_eq!(read(4, key, OLD, old.as_mut_ptr().cast(), 2, 0), 2);
        assert_eq!(old.map(|e| e.dwOfs), [DIK_A, DIK_LSHIFT, 0]);
        give_back();
        assert_eq!(read(1, key, FULL, out, 2, 0), 0);
        assert_eq!(read(5, key, FULL, out, 2, DIGDD_PEEK), 2);
        assert_eq!(read(5, key, FULL, out, 2, 0), 2);
        assert_eq!(read(5, key, FULL, out, 2, 0), 0);
    }
}

#[test]
fn only_the_pre_close_prefix_is_discarded_even_across_tick_wrap() {
    unsafe extern "system" fn queue(this: *mut c_void, _: u32, out: *mut DIDEVICEOBJECTDATA, count: *mut u32, flags: u32) -> HRESULT {
        // SAFETY: the test provides the count and storage for at least three records.
        unsafe {
            if flags == DIGDD_PEEK {
                for (i, time) in [u32::MAX, 2, 5].into_iter().enumerate() {
                    (*out.add(i)).dwTimeStamp = time;
                }
                *count = 3;
            } else {
                *this.cast::<u32>() = *count;
            }
        }
        HRESULT(DI_OK)
    }
    let mut discarded = 0u32;
    // SAFETY: the fake device only stores how many records were discarded.
    assert_eq!(unsafe { discard_stale(queue, (&raw mut discarded).cast(), FULL, 2) }, HRESULT(DI_OK));
    assert_eq!(discarded, 2);
}

#[test]
fn a_fresh_record_after_a_full_batch_is_ready_on_the_same_call() {
    unsafe extern "system" fn queue(this: *mut c_void, _: u32, out: *mut DIDEVICEOBJECTDATA, count: *mut u32, flags: u32) -> HRESULT {
        // SAFETY: this test queue contains 33 stale timestamps and a fresh one.
        unsafe {
            let removed = &mut *this.cast::<u32>();
            if flags == DIGDD_PEEK {
                *count = (*count).min(34 - *removed);
                for i in 0..*count {
                    (*out.add(i as usize)).dwTimeStamp = *removed + i;
                }
            } else {
                *removed += *count;
            }
        }
        HRESULT(DI_OK)
    }
    let mut removed = 0u32;
    // SAFETY: our fake queue never writes more than requested.
    assert_eq!(unsafe { discard_stale(queue, (&raw mut removed).cast(), FULL, 32) }, HRESULT(DI_OK));
    assert_eq!(removed, 33);
}
