//! One static atlas drawn as 1 to 256 tiles of the stand-in's window, and the pixels that must show.

use std::time::Duration;

use overlay_host::{Publication, Rect, Region};
use windows::Win32::Foundation::HWND;

use crate::{
    Result,
    check::{is_clear, until},
    host::Host,
    shot::Shot,
};

const FRAME: (i32, i32) = (crate::game::FIXED.0 as i32, crate::game::FIXED.1 as i32);
const CELL: (u32, u32) = (44, 24);
const SIDE: u32 = 4;
const CELLS: u32 = SIDE * SIDE;
pub(super) const SIZE: (u32, u32) = (CELL.0 * SIDE, CELL.1 * SIDE);
pub(super) const COUNTS: [usize; 5] = [1, 4, 16, 64, 256];
/// 16 columns of tiles, 16 rows at most, centred in the frame with room to move.
const COLUMNS: usize = 16;
const ORIGIN: [i32; 2] = [38, 28];
const PITCH: [i32; 2] = [52, 32];
const MOVE: [i32; 2] = [20, 12];
const GREEN: [u8; 3] = [0, 255, 0];
const LIMIT: Duration = Duration::from_secs(5);
const RETRY: Duration = Duration::from_secs(2);
const ATTEMPTS: usize = 3;

fn source(cell: u32) -> Rect {
    let (left, top) = (cell % SIDE * CELL.0, cell / SIDE * CELL.1);
    Rect(left, top, left + CELL.0, top + CELL.1)
}

/// Opaque BGRA. Red is never under 8 and green never near the clear colour's, so nothing in it passes for the game's own pixels.
fn texel(cell: u32, x: u32, y: u32, alternate: bool) -> [u8; 4] {
    let (width, height) = CELL;
    let (across, down) = if alternate { (width - 1 - x, height - 1 - y) } else { (x, y) };
    let stripe = ((x + y) / 4 + cell).is_multiple_of(2);
    let [blue, green, red] = if x < 6 && y < 6 {
        if alternate { [255, 20, 10] } else { [0, 20, 255] }
    } else if x >= width - 6 && y >= height - 6 {
        if alternate { [0, 20, 255] } else { [255, 20, 10] }
    } else if x < 2 || y < 2 || x >= width - 2 || y >= height - 2 {
        if alternate { [200 - cell * 8, 140, 20 + cell * 10] } else { [cell * 15, 230, 255 - cell * 10] }
    } else if stripe != alternate {
        [255 - down * 10, 150 + cell * 6, 8 + across * 5]
    } else {
        [20 + down * 10, 20 + cell * 3, 8 + across * 5]
    };
    [blue as u8, green as u8, red as u8, 255]
}

/// The complete atlas image. The alternate has the stripes the other way, the gradients mirrored and the corner marks swapped.
pub(super) fn pixels(alternate: bool) -> Vec<u8> {
    let mut image = Vec::with_capacity((SIZE.0 * SIZE.1 * 4) as usize);
    for y in 0..SIZE.1 {
        for x in 0..SIZE.0 {
            image.extend(texel(y / CELL.1 * SIDE + x / CELL.0, x % CELL.0, y % CELL.1, alternate));
        }
    }
    image
}

/// The first `count` places of a grid, bottom to top in index order. Cells repeat, in an order that differs along rows and columns.
pub(super) fn layout(count: usize, moved: bool) -> Vec<Region> {
    let shift = if moved { MOVE } else { [0, 0] };
    (0..count)
        .map(|i| {
            let (column, row) = ((i % COLUMNS) as i32, (i / COLUMNS) as i32);
            Region {
                source: source(((i * 5 + i / COLUMNS) % CELLS as usize) as u32),
                at: [ORIGIN[0] + column * PITCH[0] + shift[0], ORIGIN[1] + row * PITCH[1] + shift[1]],
            }
        })
        .collect()
}

fn near(got: [u8; 3], want: [u8; 3]) -> bool {
    got.iter().zip(want).all(|(&got, want)| got.abs_diff(want) <= 2)
}

/// What is wrong with the shot: the whole frame is the regions over the game, so a trail is as wrong as a missing tile.
fn mismatch(shot: &Shot, regions: &[Region], atlas: &[u8]) -> Option<String> {
    let (width, height) = FRAME;
    if (shot.width, shot.height) != FRAME {
        return Some(format!("the window is {}x{}", shot.width, shot.height));
    }
    let mut expected = vec![None; (width * height) as usize];
    for region in regions {
        let Rect(left, top, right, bottom) = region.source;
        for y in top..bottom {
            let to_y = region.at[1] + (y - top) as i32;
            for x in left..right {
                let to_x = region.at[0] + (x - left) as i32;
                if (0..width).contains(&to_x) && (0..height).contains(&to_y) {
                    let from = ((y * SIZE.0 + x) * 4) as usize;
                    expected[(to_y * width + to_x) as usize] = Some([atlas[from], atlas[from + 1], atlas[from + 2]]);
                }
            }
        }
    }
    let (mut wrong, mut first) = (0, None);
    for y in 0..height {
        for x in 0..width {
            let got = shot.at(x, y);
            let want = expected[(y * width + x) as usize];
            // The game's own target moves about, over and under nothing of ours.
            if !want.map_or_else(|| is_clear(got) || near(got, GREEN), |want| near(got, want)) {
                wrong += 1;
                first.get_or_insert((x, y, want, got));
            }
        }
    }
    first.map(|(x, y, want, got)| {
        format!("{wrong} wrong pixels of {} regions, first at {x},{y}: expected {want:?}, got {got:?}", regions.len())
    })
}

/// Two screenshots in a row, for as long as it takes the frame to arrive.
fn settle(window: HWND, regions: &[Region], alternate: bool, limit: Duration) -> Result<()> {
    let atlas = pixels(alternate);
    let (mut seen, mut streak) = (String::new(), 0);
    let settled = until(limit, "the region pixels", || {
        let wrong = match Shot::take(window) {
            Ok(shot) => mismatch(&shot, regions, &atlas),
            Err(error) => Some(error.to_string()),
        };
        streak = if wrong.is_none() { streak + 1 } else { 0 };
        if let Some(wrong) = wrong {
            seen = wrong;
        }
        (streak == 2).then_some(())
    });
    settled.map_err(|error| format!("{error}, {seen}"))?;
    Ok(())
}

pub(super) fn verify(window: HWND, count: usize, moved: bool, alternate: bool) -> Result<()> {
    settle(window, &layout(count, moved), alternate, LIMIT)
}

/// The atlas until the host takes it. A busy write is repeated as unchanged.
fn upload(host: &mut Host, alternate: bool, mut damage: Option<Rect>) -> Result<()> {
    let atlas = pixels(alternate);
    until(LIMIT, "the atlas upload", || match host.update(SIZE, damage.take(), &atlas) {
        Ok(true) => Some(Ok(())),
        Ok(false) => None,
        Err(error) => Some(Err(error)),
    })??;
    Ok(())
}

/// The regions and a picture that must not be published again for them.
fn show(host: &Host, window: HWND, what: &str, regions: &[Region], base: Publication) -> Result<()> {
    host.regions(SIZE, regions)?;
    settle(window, regions, false, LIMIT).map_err(|error| format!("{what}: {error}"))?;
    held(host, what, base)
}

/// The whole picture at a place.
fn whole(host: &Host, window: HWND, what: &str, at: [i32; 2], base: Publication) -> Result<()> {
    host.place(at[0], at[1]);
    settle(window, &[Region { source: Rect::full(SIZE), at }], false, LIMIT).map_err(|error| format!("{what}: {error}"))?;
    held(host, what, base)
}

fn held(host: &Host, what: &str, base: Publication) -> Result<()> {
    let now = host.publication();
    if now != base {
        return Err(format!("{what}: the picture was published again, {base:?} to {now:?}").into());
    }
    Ok(())
}

/// Regions before the first upload. A failed import is answered by the next update with a new surface, perhaps on pixels.
fn start(host: &mut Host, window: HWND) -> Result<Publication> {
    let first = layout(1, false);
    host.regions(SIZE, &first)?;
    upload(host, false, None)?;
    let mut last = None;
    for _ in 0..ATTEMPTS {
        match settle(window, &first, false, RETRY) {
            Ok(()) => return Ok(host.publication()),
            Err(error) => last = Some(error),
        }
        host.update(SIZE, None, &pixels(false))?;
    }
    Err(last.map_or_else(|| "no attempt".into(), |error| format!("the first picture: {error}").into()))
}

/// Ends with one static tile, unmoved, of the first atlas.
pub(super) fn check(host: &mut Host, window: HWND) -> Result<()> {
    let base = start(host, window)?;

    for count in COUNTS {
        for moved in [false, true] {
            show(host, window, &format!("{count} tiles, moved {moved}"), &layout(count, moved), base)?;
        }
    }

    let sixteen = layout(16, false);
    let mut rotated = sixteen.clone();
    rotated.rotate_left(1);
    for (region, original) in rotated.iter_mut().zip(&sixteen) {
        region.at = original.at;
    }
    show(host, window, "reordered sources", &rotated, base)?;

    let (a, b) = (Region { source: source(0), at: [300, 200] }, Region { source: source(5), at: [320, 210] });
    show(host, window, "overlap, second on top", &[a, b], base)?;
    show(host, window, "overlap, first on top", &[b, a], base)?;

    show(host, window, "empty", &[], base)?;
    show(host, window, "restored", &layout(4, true), base)?;

    whole(host, window, "whole", [100, 80], base)?;
    whole(host, window, "whole moved", [240, 150], base)?;
    show(host, window, "regions after whole", &layout(16, true), base)?;
    show(host, window, "empty before whole", &[], base)?;
    whole(host, window, "whole after empty", [100, 80], base)?;

    let clipped = [
        Region { source: source(3), at: [-20, -10] },
        Region { source: source(6), at: [-43, 100] },
        Region { source: source(9), at: [880, 545] },
        Region { source: source(12), at: [450, -23] },
        Region { source: source(1), at: [700, 300] },
    ];
    show(host, window, "clipped", &clipped, base)?;

    let full = Some(Rect::full(SIZE));
    host.regions(SIZE, &sixteen)?;
    upload(host, true, full)?;
    settle(window, &sixteen, true, LIMIT).map_err(|error| format!("alternate atlas: {error}"))?;
    upload(host, false, full)?;
    let base = host.publication();
    show(host, window, "first atlas again", &layout(1, false), base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_atlas_is_opaque_and_never_the_game() {
        for alternate in [false, true] {
            let atlas = pixels(alternate);
            assert_eq!(atlas.len(), (SIZE.0 * SIZE.1 * 4) as usize);
            assert!(atlas.chunks(4).all(|p| p[3] == 255 && !is_clear([p[0], p[1], p[2]]) && !near([p[0], p[1], p[2]], GREEN)));
        }
        assert_ne!(pixels(false), pixels(true));
    }

    #[test]
    fn every_layout_stays_in_the_frame() {
        for count in COUNTS {
            for moved in [false, true] {
                let regions = layout(count, moved);
                assert_eq!(regions.len(), count);
                for region in regions {
                    assert!(region.source.valid(SIZE));
                    assert!(region.at[0] >= 0 && region.at[0] + CELL.0 as i32 <= FRAME.0);
                    assert!(region.at[1] >= 0 && region.at[1] + CELL.1 as i32 <= FRAME.1);
                }
            }
        }
    }
}
