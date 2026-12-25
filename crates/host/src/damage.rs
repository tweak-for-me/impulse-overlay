use protocol::SLOTS;

use crate::Rect;

pub(super) type Patches = [Option<Rect>; SLOTS as usize];

pub(super) fn full(size: (u32, u32)) -> Patches {
    [Some(Rect::full(size)); SLOTS as usize]
}

pub(super) fn accumulate(patches: &mut Patches, size: (u32, u32), damage: Rect) -> Rect {
    let damage = if damage.valid(size) { damage } else { Rect::full(size) };
    for patch in patches {
        *patch = Some(patch.map_or(damage, |old| old.union(damage)));
    }
    damage
}
