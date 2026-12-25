use super::*;

const SIZE: (u32, u32) = (16, 8);
const LEFT: Tile = Tile { bounds: Rect(1, 1, 4, 4), revision: 0 };
const RIGHT: Tile = Tile { bounds: Rect(10, 2, 14, 7), revision: 0 };

fn update(history: &mut TileHistory, tiles: &[Tile], expected: Option<Rect>) -> Result<()> {
    let mut called = false;
    history.repaint(SIZE, tiles, |damage| {
        assert_eq!(damage, expected);
        called = true;
        Ok(())
    })?;
    assert!(called);
    Ok(())
}

#[test]
fn damage_is_relative_to_each_slot() -> Result<()> {
    let full = Some(Rect::full(SIZE));
    let [mut first, mut second] = Default::default();
    let mut tiles = [LEFT, RIGHT];
    update(&mut first, &tiles, full)?;
    tiles[0].revision += 1;
    update(&mut second, &tiles, full)?;
    tiles[1].revision += 1;
    update(&mut first, &tiles, Some(LEFT.bounds.union(RIGHT.bounds)))?;
    update(&mut second, &tiles, Some(RIGHT.bounds))?;
    update(&mut first, &tiles, None)?;
    update(&mut second, &tiles, None)
}

#[test]
fn new_packing_or_extent_requires_the_whole_image() -> Result<()> {
    let mut slot = TileHistory::default();
    let full = Some(Rect::full(SIZE));
    for tiles in [&[LEFT, RIGHT][..], &[RIGHT, LEFT], &[LEFT], &[RIGHT], &[]] {
        update(&mut slot, tiles, full)?;
        update(&mut slot, tiles, None)?;
    }
    slot.repaint((17, 8), &[], |patch| {
        assert_eq!(patch, Some(Rect::full((17, 8))));
        Ok(())
    })?;
    slot.invalidate();
    update(&mut slot, &[], full)
}

#[test]
fn an_interrupted_draw_invalidates_the_slot() -> Result<()> {
    let mut slot = TileHistory::default();
    let full = Some(Rect::full(SIZE));
    update(&mut slot, &[LEFT], full)?;
    let changed = [Tile { revision: 1, ..LEFT }];
    assert!(slot.repaint(SIZE, &changed, |_| Err("failed after clear".into())).is_err());
    update(&mut slot, &[LEFT], full)?;
    let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = slot.repaint(SIZE, &changed, |_| panic!("failed after clear"));
    }));
    assert!(unwind.is_err());
    update(&mut slot, &[LEFT], full)
}
