use crate::{Mapping, Result, storage::Onto};
use protocol::{Api, Block, Picture, SLOTS, pixels::View};
use std::sync::atomic::Ordering::Relaxed;

#[test]
fn busy_or_cancelled_snapshot_preserves_the_current_picture() -> Result<()> {
    // SAFETY: zero is the initial state of a stand-in's shared block.
    let block: Block = unsafe { std::mem::zeroed() };
    let picture = Picture::new(Api::D3D11, 1, 16, 16);
    let mut mapping = Mapping::new(u64::from(std::process::id()) << 32 | 42, picture)?;
    mapping.view().set_generation(1);
    let paint = |view: &View, picture: Picture, revision| {
        view.paint(picture.slot as usize, revision, 0, || -> Result<()> {
            if !view.serves(block.generation.load(Relaxed)) {
                return Err("stale".into());
            }
            Ok(())
        })
    };
    block.generation.store(1, Relaxed);
    assert_eq!(mapping.publish(&block, Onto::Picture(None), paint)?, Some(0));
    let first = mapping.view().acquire(0).ok_or("no first snapshot")?;
    assert_eq!(mapping.publish(&block, Onto::Picture(None), paint)?, Some(1));
    let second = mapping.view().acquire(1).ok_or("no second snapshot")?;
    for slot in 2..SLOTS as usize {
        assert_eq!(mapping.publish(&block, Onto::Picture(None), paint)?, Some(slot));
        // The last one stays the current picture: never repainted, read or not.
        assert!(slot + 1 == SLOTS as usize || mapping.view().acquire(slot).is_some());
    }
    let last = block.picture.picture();
    assert_eq!(mapping.publish(&block, Onto::Picture(None), paint)?, None);
    mapping.view().release(first);
    block.generation.store(2, Relaxed);
    assert!(mapping.publish(&block, Onto::Picture(None), paint).is_err());
    assert!(mapping.view().acquire(0).is_none());
    assert_eq!((block.picture.picture(), mapping.publication().revision), (last, SLOTS));
    mapping.view().release(second);
    Ok(())
}
