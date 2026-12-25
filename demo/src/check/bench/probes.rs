//! DWM may scale a full-resolution swap chain down to the client area.

use overlay_host::Rect;
use windows::Win32::Foundation::HWND;

use crate::{
    check,
    picture::{self, Card},
    shot::Shot,
};

fn scaled(pixel: u32, extent: u32, client: i32) -> i32 {
    ((u64::from(pixel) * client as u64) / u64::from(extent)) as i32
}

pub(super) fn ready(window: HWND, config: crate::game::load::Config) -> Option<()> {
    let shot = Shot::take(window).ok()?;
    let (w, h) = config.target();
    config
        .probes()
        .iter()
        .all(|area| {
            let x = scaled((area.left + area.right) as u32 / 2, w, shot.width);
            let y = scaled((area.top + area.bottom) as u32 / 2, h, shot.height);
            check::is_clear(shot.at(x, y))
        })
        .then_some(())
}

pub(super) fn visible(window: HWND, size: (u32, u32)) -> Option<()> {
    if size == picture::SIZE {
        return check::drawn(window);
    }
    let shot = Shot::take(window).ok()?;
    let (w, h) = size;
    let edge = Card::edge(w) / 2;
    let [b, g, r, _] = picture::BAND;
    let sample = |x, y| shot.at(scaled(x, w, shot.width), scaled(y, h, shot.height));
    let border = [(edge, edge), (w - edge, edge), (edge, h - edge), (w - edge, h - edge)];
    (border.into_iter().all(|(x, y)| sample(x, y) == [255; 3])
        && [w / 8, w / 2, w * 7 / 8].into_iter().all(|x| sample(x, h / 2) == [b, g, r]))
    .then_some(())
}

pub(super) fn square(window: HWND, size: (u32, u32), rect: Rect) -> bool {
    let Ok(shot) = Shot::take(window) else { return false };
    let (w, h) = size;
    let card = size == picture::SIZE;
    let map = |p, extent: u32, client: i32| if card { (client - extent as i32) / 2 + p as i32 } else { scaled(p, extent, client) };
    let x = |n| map(n, w, shot.width);
    let y = |n| map(n, h, shot.height);
    let (left, right) = (x(rect.0), x(rect.2));
    let margin = x(Card::edge(w)) + 2;
    let mut rows = y(rect.1) + 1..y(rect.3) - 1;
    if margin < 0
        || left < margin
        || right > shot.width - margin
        || right - left < 5
        || rows.start < 0
        || rows.end > shot.height
        || rows.is_empty()
    {
        return false;
    }
    rows.all(|y| {
        (margin..shot.width - margin).all(|at| {
            let edge = !card && ((at - left).abs() <= 1 || (at - right).abs() <= 1);
            edge || (left..right).contains(&at) == (shot.at(at, y) == [255; 3])
        })
    })
}
