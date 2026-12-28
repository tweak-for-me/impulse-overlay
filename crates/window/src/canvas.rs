//! The layers of one window, over its marks. Each layer has a composition surface of its own: new pixels and every place go out in
//! one commit.

use gpu::Source;
use types::{Error, Layer};
use windows::Win32::{
    Foundation::{HWND, POINT},
    Graphics::{
        Direct3D11::{ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D},
        DirectComposition::{
            DCompositionCreateDevice2, IDCompositionDesktopDevice, IDCompositionSurface, IDCompositionSurfaceFactory, IDCompositionTarget,
            IDCompositionVisual2,
        },
        Dxgi::Common::{DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM},
    },
};

use crate::{
    Result,
    marks::{Atlas, Marks, Place},
};

/// From this side on a surface has a texture of its own, smaller ones share theirs.
const LARGE: u32 = 512;

pub struct Canvas {
    /// Back to front.
    shown: Vec<Piece>,
    layers: IDCompositionVisual2,
    marks: Marks,
    _root: IDCompositionVisual2,
    _target: IDCompositionTarget,
    /// Of the small surfaces.
    shared: IDCompositionSurfaceFactory,
    composition: IDCompositionDesktopDevice,
    context: ID3D11DeviceContext,
    device: ID3D11Device,
}

#[derive(Clone)]
struct Piece {
    /// As it was drawn last.
    layer: Layer,
    source: Source,
    surface: IDCompositionSurface,
    visual: IDCompositionVisual2,
}

impl Canvas {
    pub fn new(window: HWND, device: ID3D11Device) -> Result<Self> {
        // SAFETY: the window is ours; the device is this thread's.
        unsafe {
            let composition: IDCompositionDesktopDevice =
                DCompositionCreateDevice2(None).map_err(|error| Error::Unsupported(format!("no DirectComposition: {error}")))?;
            let target = composition.CreateTargetForHwnd(window, true)?;
            let (root, layers, marks) = (composition.CreateVisual()?, composition.CreateVisual()?, Marks::new(&composition)?);
            root.AddVisual(&marks.group, true, None)?;
            root.AddVisual(&layers, true, &marks.group)?;
            target.SetRoot(&root)?;
            let shared = composition.CreateSurfaceFactory(&device)?;
            let context = device.GetImmediateContext()?;
            Ok(Self { shown: Vec::new(), layers, marks, _root: root, _target: target, shared, composition, context, device })
        }
    }

    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    /// Until the compositor took the last commit.
    pub fn wait(&self) -> Result<()> {
        // SAFETY: a plain call on this thread's device.
        unsafe { self.composition.WaitForCommitCompletion()? };
        Ok(())
    }

    /// After an error what is on the screen stays.
    pub fn show(&mut self, layers: &[Layer], fresh: bool) -> Result<()> {
        let mut next: Vec<Piece> = Vec::with_capacity(layers.len());
        let mut painted = Vec::new();
        // One texture may be in two places.
        let mut free = vec![true; self.shown.len()];
        for layer in layers {
            // From the same place on: the order mostly stays.
            let mut places = (next.len()..free.len()).chain(0..next.len().min(free.len()));
            let known = places.find(|&at| free[at] && self.shown[at].source.is_of(layer));
            let known = known.map(|at| {
                free[at] = false;
                &self.shown[at]
            });
            let drawn = known.is_some_and(|piece| !fresh || layer.is_frame_of(&piece.layer));
            let mut piece = known.map_or_else(|| self.piece(layer), |piece| Ok(piece.clone()))?;
            if drawn {
                piece.layer.at = layer.at;
            } else {
                piece.layer = *layer;
                painted.push(next.len());
            }
            next.push(piece);
        }
        let still = |(old, new): (&Piece, &Piece)| (&old.visual, old.layer.at) == (&new.visual, new.layer.at);
        if painted.is_empty() && next.len() == self.shown.len() && self.shown.iter().zip(&next).all(still) {
            return Ok(());
        }
        // The compositor waits for the GPU with this commit alone and shows the last one meanwhile. A wait of ours before it would
        // be one more.
        for piece in painted.iter().map(|&at| &next[at]) {
            let mut corner = POINT::default();
            // SAFETY: surface and source are of the context's device, and the surface is as large as its source.
            unsafe {
                let image: ID3D11Texture2D = piece.surface.BeginDraw(None, &mut corner)?;
                let copied = piece.source.copy(&piece.layer, &self.context, &image, [corner.x as u32, corner.y as u32]);
                piece.surface.EndDraw()?;
                copied?;
            }
        }
        self.arrange(next, free.contains(&true))
    }

    /// `false`: they lie where they were.
    pub fn show_marks(&mut self, marks: Option<(Atlas, &[Place])>) -> Result<bool> {
        let changed = self.marks.show(&self.composition, (&self.device, &self.context), marks)?;
        if changed {
            // SAFETY: a plain call on this thread's device.
            unsafe { self.composition.Commit()? };
        }
        Ok(changed)
    }

    fn piece(&self, layer: &Layer) -> Result<Piece> {
        let source = Source::open(&self.device, layer)?;
        let (width, height) = (layer.texture.width, layer.texture.height);
        // SAFETY: plain calls on objects of this thread.
        unsafe {
            // Memory goes with its factory: until then a large layer once shown would keep it.
            let large = width.max(height) >= LARGE;
            let factory = if large { self.composition.CreateSurfaceFactory(&self.device)? } else { self.shared.clone() };
            let surface = factory.CreateSurface(width, height, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED)?;
            let visual = self.composition.CreateVisual()?;
            visual.SetContent(&surface)?;
            Ok(Piece { layer: *layer, source, surface, visual })
        }
    }

    /// `gone`: one of the old pieces is not in `next`.
    fn arrange(&mut self, next: Vec<Piece>, gone: bool) -> Result<()> {
        let same = |(old, new): (&Piece, &Piece)| old.visual == new.visual;
        let reordered = next.len() != self.shown.len() || !self.shown.iter().zip(&next).all(same);
        // After a failure below nothing is known to be shown.
        let before = std::mem::take(&mut self.shown);
        // SAFETY: visuals of this device, each under the root once.
        unsafe {
            for Piece { layer, visual, .. } in &next {
                visual.SetOffsetX2(layer.at[0] as f32)?;
                visual.SetOffsetY2(layer.at[1] as f32)?;
            }
            if reordered {
                self.layers.RemoveAllVisuals()?;
                let mut below = None;
                for Piece { visual, .. } in &next {
                    self.layers.AddVisual(visual, true, below)?;
                    below = Some(visual);
                }
            }
            // Before the commit: what is dropped goes with one too.
            drop(before);
            self.composition.Commit()?;
            if gone {
                // D3D11 keeps it until its next commands, and a hidden overlay sends none.
                self.context.Flush();
            }
        }
        self.shown = next;
        Ok(())
    }
}
