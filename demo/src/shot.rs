//! A window's client area as DWM shows it, whatever covers it. Under Wine as the screen does.

use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
        DeleteObject, GetDC, GetDIBits, ReleaseDC, SRCCOPY, SelectObject,
    },
    Storage::Xps::{PRINT_WINDOW_FLAGS, PW_CLIENTONLY, PrintWindow},
    UI::WindowsAndMessaging::{GetClientRect, PW_RENDERFULLCONTENT},
};

use crate::Result;

pub struct Shot {
    pixels: Vec<u8>,
    pub width: i32,
    pub height: i32,
}

impl Shot {
    pub fn take(window: HWND) -> Result<Self> {
        let mut area = RECT::default();
        // SAFETY: GDI objects made and freed here, `pixels` holds what the header says.
        unsafe {
            GetClientRect(window, &mut area)?;
            let (width, height) = (area.right, area.bottom);
            if width == 0 || height == 0 {
                return Err("the window has no area yet".into());
            }
            let mut pixels = vec![0; (width * height * 4) as usize];
            let screen = GetDC(None);
            let memory = CreateCompatibleDC(Some(screen));
            let bitmap = CreateCompatibleBitmap(screen, width, height);
            let before = SelectObject(memory, bitmap.into());
            let taken = if gpu::wine() {
                let mut corner = POINT::default();
                let _ = ClientToScreen(window, &mut corner);
                BitBlt(memory, 0, 0, width, height, Some(screen), corner.x, corner.y, SRCCOPY)
            } else {
                PrintWindow(window, memory, PRINT_WINDOW_FLAGS(PW_CLIENTONLY.0 | PW_RENDERFULLCONTENT)).ok()
            };
            SelectObject(memory, before);
            let header = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let mut info = BITMAPINFO { bmiHeader: header, ..Default::default() };
            GetDIBits(memory, bitmap, 0, height as u32, Some(pixels.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(memory);
            ReleaseDC(None, screen);
            taken?;
            Ok(Self { pixels, width, height })
        }
    }

    /// Blue, green, red.
    pub fn at(&self, x: i32, y: i32) -> [u8; 3] {
        let at = ((y * self.width + x) * 4) as usize;
        [self.pixels[at], self.pixels[at + 1], self.pixels[at + 2]]
    }

    /// The middle of all pixels of a colour, if there are any.
    pub fn middle_of(&self, colour: [u8; 3]) -> Option<[f32; 2]> {
        let (mut low, mut high) = ([i32::MAX; 2], [i32::MIN; 2]);
        for at in (0..self.width * self.height).map(|at| [at % self.width, at / self.width]) {
            if self.at(at[0], at[1]) == colour {
                low = [low[0].min(at[0]), low[1].min(at[1])];
                high = [high[0].max(at[0]), high[1].max(at[1])];
            }
        }
        (low[0] <= high[0]).then(|| [0, 1].map(|i| (low[i] + high[i]) as f32 / 2.))
    }
}
