//! Four cards of the UI kit in one atlas.

use gpui_kit::{Bounds, Context, DevicePixels, Div, IntoElement, Pixels, Render, Size, Window, div, point, prelude::*, px, size};
use overlay_host::{Rect, Region};
use tweak_ui::{
    Role, tokens,
    widgets::{badge, eyebrow, hint, plate, progress, readout},
};

const WIDTH: f32 = 280.;
const HEIGHTS: [f32; 4] = [100., 120., 68., 104.];
const MARGIN: f32 = 32.;
pub const BARS: usize = 60;

pub fn extent() -> Size<Pixels> {
    size(px(WIDTH), px(HEIGHTS.iter().sum()))
}

fn bounds(card: usize) -> Bounds<Pixels> {
    Bounds::new(point(px(0.), px(HEIGHTS[..card].iter().sum())), size(px(WIDTH), px(HEIGHTS[card])))
}

/// Two cards on the left, one in each right corner. In a tiny window they overlap.
pub fn regions((width, height): (u32, u32), scale: f32) -> [Region; 4] {
    let margin = (MARGIN * scale) as i32;
    let (width, height) = (width as i32, height as i32);
    std::array::from_fn(|card| {
        let Bounds { origin, size } = bounds(card).to_device_pixels(scale);
        let [left, top, across, down] = [origin.x, origin.y, size.width, size.height].map(|DevicePixels(n)| n);
        let right = width - across - margin;
        let at = match card {
            0 => [margin, margin],
            1 => [margin, margin + down + margin],
            2 => [right, margin],
            _ => [right, height - down - margin],
        };
        Region { source: Rect(left as u32, top as u32, (left + across) as u32, (top + down) as u32), at }
    })
}

pub struct Cards {
    pub target: String,
    pub tick: u32,
    /// The last `BARS` frame times.
    pub frames: Vec<u64>,
    /// Frames a second, then microseconds of ours in each.
    pub figures: (f32, f32),
}

impl Cards {
    pub fn new(target: String) -> Self {
        Self { target, tick: 0, frames: Vec::new(), figures: (0., 0.) }
    }
}

impl Render for Cards {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens(cx);
        let (fps, cost) = self.figures;
        let peak = self.frames.iter().copied().max().unwrap_or(1).max(1) as f32;
        let part = (self.tick % 240) as f32 / 240.;
        let accent = t.color.tone(Role::Accent).ink;
        let bars = self.frames.iter().map(|ns| div().flex_none().w(px(3.)).h(px((*ns as f32 / peak * 56.).max(1.))).bg(accent));
        let graph = div().flex().items_end().gap(px(1.)).h(px(56.)).children(bars);
        let speed = readout("FPS", format!("{fps:.0}"), Role::Success, cx);
        let ours = readout("Overlay", format!("{cost:.1} us"), Role::Accent, cx);
        let contents: [Div; 4] = [
            div().child(eyebrow("Game", cx)).child(speed).child(ours),
            div().child(eyebrow("Frame time", cx)).child(graph),
            div().child(eyebrow("Moving", cx)).child(progress("moving", "Moving", part)),
            div()
                .child(div().flex().child(badge("GPUI", Role::Accent)))
                .child(hint(self.target.clone(), cx))
                .child(hint("No copy, no Present of ours", cx)),
        ];
        div().relative().size_full().children(contents.into_iter().enumerate().map(|(card, content)| {
            let Bounds { origin, size } = bounds(card);
            let face = plate(cx).size_full().p(t.u(4.)).child(content.flex().flex_col().gap(t.u(2.)));
            div().absolute().left(origin.x).top(origin.y).w(size.width).h(size.height).child(face)
        }))
    }
}

#[test]
fn every_scale_packs_whole_cards_without_overlap() {
    for scale in [1., 1.25, 1.5, 1.75, 2.] {
        let atlas = extent().to_device_pixels(scale);
        let mut top = 0;
        for Region { source: Rect(l, t, r, b), at } in regions((1920, 1080), scale) {
            assert_eq!((l, t), (0, top));
            assert_eq!(r, atlas.width.0 as u32);
            assert!(at[0] >= 0 && at[0] + r as i32 <= 1920 && at[1] >= 0 && at[1] + (b - t) as i32 <= 1080);
            top = b;
        }
        assert_eq!(top, atlas.height.0 as u32);
    }
}
