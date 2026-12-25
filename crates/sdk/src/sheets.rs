//! The app's pixels on the GPU, a sheet for each layer that has some.

use std::collections::BTreeMap;

use gpu::Sheet;
use types::{Layer, Rect};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;

use crate::{
    Picture, Result, Texture,
    desk::{Key, Wanted},
};

#[derive(Default)]
pub struct Sheets {
    device: Option<ID3D11Device>,
    sheets: BTreeMap<Key, Sheet>,
}

impl Sheets {
    /// `device`: the one that copies them, asked for only when there are pixels. After an error start with new sheets: these may have
    /// lost what was painted.
    pub fn layers<'a>(&mut self, device: impl FnOnce() -> Result<&'a ID3D11Device>, wanted: &[Wanted]) -> Result<Vec<Layer>> {
        let has = |layer: &Wanted| matches!(layer.picture, Picture::Pixels(_));
        self.sheets.retain(|key, _| wanted.iter().any(|layer| layer.key == *key && has(layer)));
        if wanted.iter().any(has) {
            let device = device()?;
            if self.device.as_ref() != Some(device) {
                *self = Self { device: Some(device.clone()), ..Self::default() };
            }
        }
        wanted.iter().map(|layer| self.layer(layer)).collect()
    }

    fn layer(&mut self, wanted: &Wanted) -> Result<Layer> {
        let pixels = match &wanted.picture {
            Picture::Texture(Texture { shared, ready }) => return Ok(Layer { texture: *shared, at: wanted.at, ready: *ready }),
            Picture::Pixels(pixels) => pixels,
        };
        let mut damage = wanted.damage;
        if self.sheets.get(&wanted.key).is_none_or(|sheet| sheet.size() != pixels.size) {
            let device = self.device.as_ref().ok_or("no device")?;
            // SAFETY: the device is of this thread.
            self.sheets.insert(wanted.key, unsafe { Sheet::new(device, pixels.size)? });
            damage = Some(Rect::full(pixels.size));
        }
        let sheet = self.sheets.get_mut(&wanted.key).ok_or("no sheet")?;
        if let Some(damage) = damage {
            sheet.paint(&pixels.bgra, damage)?;
        }
        Ok(sheet.layer(wanted.at))
    }
}
