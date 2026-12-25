//! Textures drawn elsewhere on the game's GPU, as one picture with a region for each.

mod print;
#[cfg(test)]
mod tests;

use gpu::Source;
use types::{Layer, Rect};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;

use crate::{Host, MAX_REGIONS, Region, Result, upload::Change};
use print::Print;

#[derive(Default)]
pub(crate) struct Layers {
    /// Taken for a draw and put back once it went well.
    copier: Option<Copier>,
    /// The picture that is out.
    shown: Option<Shown>,
}

struct Copier {
    adapter: u64,
    device: ID3D11Device,
    /// One for each part of the last pack.
    sources: Vec<Source>,
    /// For a renderer that takes only pixels.
    print: Option<Print>,
}

struct Shown {
    pack: Pack,
    regions: Vec<Region>,
}

/// One under another, each as it was copied.
struct Pack {
    size: (u32, u32),
    parts: Vec<(Layer, Rect)>,
}

impl Pack {
    fn new(layers: &[Layer], old: Option<&Self>) -> Self {
        let mut size = (0, 0);
        let mut parts: Vec<(Layer, Rect)> = Vec::with_capacity(layers.len());
        for layer in layers {
            let texture = layer.texture;
            if parts.iter().all(|(known, _)| known.texture != texture) {
                let top = size.1;
                size = (size.0.max(texture.width), top + texture.height);
                parts.push((*layer, Rect(0, top, texture.width, size.1)));
            }
        }
        // Another size is another set of textures.
        if let Some(old) = old.filter(|old| old.parts.iter().map(|part| part.1).eq(parts.iter().map(|part| part.1))) {
            size = old.size;
        }
        Self { size, parts }
    }

    /// `None`: the pixels of one are not in the picture.
    fn regions(&self, layers: &[Layer], fresh: bool) -> Option<Vec<Region>> {
        let has = |layer: &Layer, drawn: &Layer| drawn.texture == layer.texture && (!fresh || layer.is_frame_of(drawn));
        let place = |layer| self.parts.iter().find(|(drawn, _)| has(layer, drawn)).map(|(_, place)| *place);
        layers.iter().map(|layer| Some(Region { source: place(layer)?, at: layer.at })).collect()
    }
}

impl Copier {
    fn new(adapter: u64) -> Result<Self> {
        Ok(Self { adapter, device: gpu::d3d11(adapter)?, sources: Vec::new(), print: None })
    }

    fn open(&mut self, pack: &Pack) -> Result<()> {
        let mut sources = Vec::with_capacity(pack.parts.len());
        for (layer, _) in &pack.parts {
            let known = self.sources.iter().find(|known| known.is_of(layer));
            sources.push(known.map_or_else(|| Source::open(&self.device, layer), |known| Ok(known.clone()))?);
        }
        self.sources = sources;
        Ok(())
    }
}

impl Host {
    /// The device layers are copied with, for textures drawn on this thread: beside a busy game a copy that waits for another
    /// device takes twice as long. Another one after an error of `show_layers`, for another renderer, or once the GPU was lost.
    pub fn layers_device(&mut self) -> Result<&ID3D11Device> {
        let copier = self.copier()?;
        Ok(&self.layers.copier.insert(copier).device)
    }

    /// For the renderer there is now. Put it back.
    fn copier(&mut self) -> Result<Copier> {
        let (_, adapter) = self.session.target()?;
        match self.layers.copier.take() {
            Some(copier) if copier.adapter == adapter && gpu::alive(&copier.device) => Ok(copier),
            _ => Copier::new(adapter),
        }
    }

    /// Shows `layers`, back to front, and nothing else: use it instead of the other ways to draw and place. `fresh`: the
    /// pixels of one changed; without it a move or a layer gone copies nothing. New pixels are
    /// waited for, one second at most. After `false`, the renderer still reads every slot, or an error the last picture stays:
    /// ask again, as fresh.
    pub fn show_layers(&mut self, layers: &[Layer], fresh: bool) -> Result<bool> {
        if layers.is_empty() {
            self.hide();
            if let Some(copier) = self.layers.copier.as_mut().filter(|copier| !copier.sources.is_empty()) {
                copier.sources.clear();
                copier.print = None;
                // D3D11 frees what was let go of with the next commands, and none may come for long.
                // SAFETY: the device is ours and never leaves this thread.
                unsafe { copier.device.GetImmediateContext()?.Flush() };
            }
            return Ok(true);
        }
        if layers.len() > MAX_REGIONS {
            return Err("too many layers".into());
        }
        if self.stands()
            && let Some(shown) = &mut self.layers.shown
            && let Some(regions) = shown.pack.regions(layers, fresh)
        {
            // One that comes back is copied again, and its owner may let go of it meanwhile.
            let up = |texture| layers.iter().any(|layer| layer.texture == texture);
            shown.pack.parts.retain(|(layer, _)| up(layer.texture));
            if let Some(copier) = &mut self.layers.copier {
                copier.sources.retain(|source| up(source.texture()));
            }
            if shown.regions != regions {
                self.session.block().layout.regions(shown.pack.size, &regions)?;
                shown.regions = regions;
            }
            return Ok(true);
        }
        self.draw_layers(layers)
    }

    fn draw_layers(&mut self, layers: &[Layer]) -> Result<bool> {
        let shown = self.layers.shown.as_ref();
        let pack = Pack::new(layers, shown.map(|shown| &shown.pack));
        let regions = pack.regions(layers, false).ok_or("a layer without a place")?;
        // A layout left alone is never found half-written.
        let told = shown.is_some_and(|shown| shown.pack.size == pack.size && shown.regions == regions);
        let told = (!told).then_some(&*regions);
        let (api, _) = self.session.target()?;
        let mut copier = self.copier()?;
        copier.open(&pack)?;
        let drawn = if api.supports_pixels() {
            let print = copier.print.take().filter(|print| print.size() == pack.size);
            let mut print = print.map_or_else(|| Print::new(&copier.device, pack.size), Ok)?;
            let changed = print.read(&pack.parts, &copier.sources)?;
            let drawn = self.upload(pack.size, Change::Update(changed), print.pixels(), told)?;
            copier.print = Some(print);
            drawn
        } else {
            let draw = |context: &_, image: &_| {
                for (source, (layer, place)) in copier.sources.iter().zip(&pack.parts) {
                    // SAFETY: the context is of the sources' device, on this thread; the places lie inside the picture.
                    unsafe { source.copy(layer, context, image, [place.0, place.1])? };
                }
                Ok(())
            };
            // SAFETY: the device is ours and never leaves this thread.
            let drawn = unsafe { self.render_on(&copier.device, pack.size, draw)? };
            if drawn {
                self.wait_with(told)?;
            }
            drawn
        };
        if drawn {
            self.layers.shown = Some(Shown { pack, regions });
        }
        self.layers.copier = Some(copier);
        Ok(drawn)
    }
}
