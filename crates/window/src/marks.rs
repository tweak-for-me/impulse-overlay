//! Parts of one picture, each on a place of its own. They move with no pixel drawn anew.

use types::{Rect, Sprite};
use windows::Win32::{
    Foundation::{POINT, RECT},
    Graphics::{
        Direct2D::Common::D2D_RECT_F,
        Direct3D11::{D3D11_BOX, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D},
        DirectComposition::{
            DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR, IDCompositionDesktopDevice, IDCompositionSurface, IDCompositionVisual2,
        },
        Dxgi::Common::{DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM},
    },
};

use crate::Result;

/// What marks are cut from: premultiplied BGRA, the rows without gaps.
#[derive(Clone, Copy)]
pub struct Atlas<'a> {
    pub size: (u32, u32),
    pub bgra: &'a [u8],
    /// Since the one before. `None`: nothing.
    pub damage: Option<Rect>,
}

/// The pixel of the frame that a sprite's anchor lies on.
pub type Place = ([f32; 2], Sprite);

pub struct Marks {
    atlas: Option<((u32, u32), IDCompositionSurface)>,
    /// Back to front. More than are shown: the rest are clipped to nothing.
    pieces: Vec<Piece>,
    pub group: IDCompositionVisual2,
}

struct Piece {
    corner: [f32; 2],
    part: [u16; 4],
    visual: IDCompositionVisual2,
}

impl Marks {
    pub fn new(composition: &IDCompositionDesktopDevice) -> Result<Self> {
        // SAFETY: plain calls on objects of this thread.
        let group = unsafe {
            let group = composition.CreateVisual()?;
            // Between two pixels as well.
            group.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR)?;
            group
        };
        Ok(Self { atlas: None, pieces: Vec::new(), group })
    }

    /// Whether there is something new to commit.
    pub fn show(
        &mut self,
        composition: &IDCompositionDesktopDevice,
        (device, context): (&ID3D11Device, &ID3D11DeviceContext),
        marks: Option<(Atlas, &[Place])>,
    ) -> Result<bool> {
        let (mut changed, places) = match marks {
            Some((atlas, places)) => (self.paint(composition, (device, context), atlas)?, places),
            None => (false, &[][..]),
        };
        let Some((_, surface)) = &self.atlas else { return Ok(false) };
        let shown = places.iter().map(|&([x, y], Sprite { corner: [left, top], size: [width, height], anchor })| {
            let corner = [x - f32::from(anchor[0]) - f32::from(left), y - f32::from(anchor[1]) - f32::from(top)];
            (corner, [left, top, left + width, top + height])
        });
        let nothing = std::iter::repeat_n(([0.; 2], [0; 4]), self.pieces.len().saturating_sub(places.len()));
        for (index, (corner, part)) in shown.chain(nothing).enumerate() {
            // SAFETY: visuals of this device, each under the group once.
            unsafe {
                if index == self.pieces.len() {
                    let visual = composition.CreateVisual()?;
                    visual.SetContent(surface)?;
                    self.group.AddVisual(&visual, true, self.pieces.last().map(|piece| &*piece.visual))?;
                    // What no visual has yet.
                    self.pieces.push(Piece { corner: [f32::NAN; 2], part: [u16::MAX; 4], visual });
                }
                let piece = &mut self.pieces[index];
                if piece.part != part {
                    let [left, top, right, bottom] = part.map(f32::from);
                    piece.visual.SetClip2(&D2D_RECT_F { left, top, right, bottom })?;
                    (piece.part, changed) = (part, true);
                }
                if piece.corner != corner {
                    piece.visual.SetOffsetX2(corner[0])?;
                    piece.visual.SetOffsetY2(corner[1])?;
                    (piece.corner, changed) = (corner, true);
                }
            }
        }
        Ok(changed)
    }

    fn paint(
        &mut self,
        composition: &IDCompositionDesktopDevice,
        (device, context): (&ID3D11Device, &ID3D11DeviceContext),
        Atlas { size, bgra, damage }: Atlas,
    ) -> Result<bool> {
        assert_eq!(bgra.len(), size.0 as usize * size.1 as usize * 4, "the bytes of {size:?} pixels");
        let known = self.atlas.as_ref().is_some_and(|(known, _)| *known == size);
        let Some(area) = (if known { damage } else { Some(Rect::full(size)) }) else { return Ok(false) };
        if !known {
            // SAFETY: as above.
            unsafe {
                let factory = composition.CreateSurfaceFactory(device)?;
                let surface = factory.CreateSurface(size.0, size.1, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED)?;
                self.pieces.iter().try_for_each(|piece| piece.visual.SetContent(&surface))?;
                self.atlas = Some((size, surface));
            }
        }
        let Some((_, surface)) = &self.atlas else { return Ok(false) };
        let Rect(left, top, right, bottom) = area;
        let sides = RECT { left: left as i32, top: top as i32, right: right as i32, bottom: bottom as i32 };
        let mut corner = POINT::default();
        // SAFETY: the surface is of the context's device; `bgra` has the rows of `area`.
        unsafe {
            let image: ID3D11Texture2D = surface.BeginDraw(Some(&sides), &mut corner)?;
            let (x, y) = (corner.x as u32, corner.y as u32);
            let to = D3D11_BOX { left: x, top: y, front: 0, right: x + right - left, bottom: y + bottom - top, back: 1 };
            context.UpdateSubresource(&image, 0, Some(&to), bgra[area.offset(size.0)..].as_ptr().cast(), size.0 * 4, 0);
            surface.EndDraw()?;
        }
        Ok(true)
    }
}
