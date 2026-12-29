//! A stand-in for a game: a window cleared to one colour, with one thing in its world and a camera that swings fast. It resizes
//! its buffers every second, in D3D12 onto a queue for each, in Vulkan to another format, and has a small window beside, as a tool or a splash screen would. It
//! fails as soon as the overlay leaves a trace: a state changed, a buffer held, an error of the debug layer.

mod d3d11;
mod d3d12;
mod d3d9;
pub mod load;
mod opengl;
pub mod pick;
mod scene;
mod shader;
pub mod talk;
mod vulkan;

use std::time::{Duration, Instant};

use overlay_host::Api;
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Dxgi::{
            Common::{DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC},
            DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_DISCARD, DXGI_SWAP_EFFECT_FLIP_DISCARD,
            DXGI_USAGE_RENDER_TARGET_OUTPUT,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            AdjustWindowRect, CS_OWNDC, CreateWindowExW, DefWindowProcW, DispatchMessageW, HWND_BOTTOM, MSG, PM_REMOVE, PeekMessageW,
            RegisterClassW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SetWindowPos, ShowWindow, TranslateMessage, WNDCLASSW,
            WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW, WS_POPUP,
        },
    },
    core::{HSTRING, w},
};

use crate::Result;

/// Red, green, blue.
pub const CLEAR: [f32; 4] = [0.2, 0.4, 0.6, 1.0];
pub const TARGET: [f32; 4] = [0., 1., 0., 1.];
pub use scene::{AT, POINT, depth_sample};
/// Of one shape: a camera is known by it.
pub const FIXED: (u32, u32) = (900, 560);
const SIZES: [(u32, u32); 2] = [FIXED, (720, 448)];
pub const SIDE: (u32, u32) = (240, 160);
const RESIZE_EVERY: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    D3D11,
    /// As games did before the flip model: one buffer, copied to the screen, in sRGB.
    D3D11Old,
    D3D12,
    Vulkan,
    OpenGl,
    OpenGlCore,
    D3D9,
    D3D9Ex,
}

impl Kind {
    const NAMES: [(Self, &str); 8] = [
        (Self::D3D11, "d3d11"),
        (Self::D3D11Old, "d3d11-old"),
        (Self::D3D12, "d3d12"),
        (Self::Vulkan, "vulkan"),
        (Self::OpenGl, "opengl"),
        (Self::OpenGlCore, "opengl-core"),
        (Self::D3D9, "d3d9"),
        (Self::D3D9Ex, "d3d9ex"),
    ];

    pub fn names() -> String {
        Self::NAMES.map(|(_, name)| name).join("|")
    }

    pub fn parse(name: &str) -> Result<Self> {
        let found = Self::NAMES.into_iter().find(|(_, known)| *known == name);
        found.map(|(kind, _)| kind).ok_or_else(|| format!("{name}: {}", Self::names()).into())
    }

    /// Of the frames on the screen: Wine shows Direct3D's through Vulkan.
    pub fn api(self) -> Api {
        match self {
            Self::OpenGl | Self::OpenGlCore => Api::OpenGl,
            _ if gpu::wine() => Api::Vulkan,
            Self::D3D11 | Self::D3D11Old => Api::D3D11,
            Self::D3D12 => Api::D3D12,
            Self::Vulkan => Api::Vulkan,
            Self::D3D9 | Self::D3D9Ex => Api::D3D9,
        }
    }

    pub fn name(self) -> &'static str {
        Self::NAMES.into_iter().find(|(kind, _)| *kind == self).map_or("", |(_, name)| name)
    }
}

trait Game {
    /// Cleared, with `target` in `TARGET`'s colour.
    fn frame(&mut self, target: RECT) -> Result<()>;
    fn resize(&mut self, width: u32, height: u32) -> Result<()>;
}

pub fn title(pid: u32) -> HSTRING {
    HSTRING::from(format!("impulse-overlay test {pid}"))
}

/// Of the small window, where the overlay has no business.
pub fn side_title(pid: u32) -> HSTRING {
    HSTRING::from(format!("impulse-overlay side {pid}"))
}

fn game(kind: Kind, window: HWND, mode: Mode) -> Result<Box<dyn Game>> {
    Ok(match kind {
        Kind::D3D11 | Kind::D3D11Old => Box::new(d3d11::Game::new(window, kind == Kind::D3D11Old)?),
        Kind::D3D12 => Box::new(d3d12::Game::new(window, !mode.fixed())?),
        Kind::Vulkan => Box::new(vulkan::Game::new(window)?),
        Kind::OpenGl | Kind::OpenGlCore => Box::new(opengl::Game::new(window, kind == Kind::OpenGlCore)?),
        Kind::D3D9 | Kind::D3D9Ex => Box::new(d3d9::Game::new(window, kind == Kind::D3D9Ex)?),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Talk,
    Fixed,
    Grid,
    Depth,
}

impl Mode {
    fn fixed(self) -> bool {
        matches!(self, Self::Fixed | Self::Grid | Self::Depth)
    }
}

pub fn run(kind: Kind, time: Duration, mode: Mode) -> Result<()> {
    let talks = mode == Mode::Talk;
    let pid = std::process::id();
    let mut side = if mode.fixed() { None } else { Some(game(kind, window(SIDE, &side_title(pid))?, mode)?) };
    let window = window(SIZES[0], &title(pid))?;
    let mut game = game(kind, window, mode)?;
    if talks {
        talk::start(window)?;
    }
    let started = Instant::now();
    let mut resizes = 0;
    let mut scene = scene::Scene::new();
    if matches!(mode, Mode::Grid | Mode::Normal | Mode::Depth) {
        use std::io::Write;
        let [matrix, thing] = scene.addresses();
        writeln!(std::io::stdout(), "{matrix} {thing}")?;
        std::io::stdout().flush()?;
    }
    while started.elapsed() < time {
        pump(talks);
        if talk::frozen() {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }
        if !mode.fixed() && started.elapsed() > RESIZE_EVERY * (resizes + 1) {
            resizes += 1;
            let size = SIZES[resizes as usize % SIZES.len()];
            resize(window, size)?;
            game.resize(size.0, size.1)?;
        }
        if let Some(side) = &mut side {
            side.frame(RECT { left: 0, top: 0, right: 8, bottom: 8 })?;
        }
        let size = SIZES[resizes as usize % SIZES.len()];
        game.frame(scene.step(started.elapsed().as_secs_f32(), size, mode))?;
    }
    Ok(())
}

fn old_chain_desc() -> DXGI_SWAP_CHAIN_DESC1 {
    DXGI_SWAP_CHAIN_DESC1 { Format: DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, BufferCount: 1, SwapEffect: DXGI_SWAP_EFFECT_DISCARD, ..chain_desc() }
}

fn chain_desc() -> DXGI_SWAP_CHAIN_DESC1 {
    DXGI_SWAP_CHAIN_DESC1 {
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        ..Default::default()
    }
}

fn outer((width, height): (u32, u32)) -> Result<(i32, i32)> {
    let mut area = RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 };
    // SAFETY: a plain call.
    unsafe { AdjustWindowRect(&mut area, WS_OVERLAPPEDWINDOW, false)? };
    Ok((area.right - area.left, area.bottom - area.top))
}

/// Behind the user's windows, and never active.
fn window(size: (u32, u32), title: &HSTRING) -> Result<HWND> {
    unsafe extern "system" fn procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        talk::reached(message);
        // SAFETY: the system's own arguments.
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }
    // Windows clamps a resizable frame to the desktop. Vulkan needs the exact load extent.
    let (style, (width, height)) =
        if size.0 > SIZES[0].0 { (WS_POPUP, (size.0 as i32, size.1 as i32)) } else { (WS_OVERLAPPEDWINDOW, outer(size)?) };
    // The small one beside the others: under Wine a picture shows what lies above.
    let left = if size == SIDE { 1000 } else { 60 };
    let name = w!("impulse-overlay-test");
    // SAFETY: the class and the title live through the calls.
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW {
            style: CS_OWNDC,
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: name,
            ..Default::default()
        });
        let window = CreateWindowExW(WS_EX_NOACTIVATE, name, title, style, left, 60, width, height, None, None, Some(instance), None)?;
        SetWindowPos(window, Some(HWND_BOTTOM), 0, 0, width, height, SWP_NOMOVE | SWP_NOACTIVATE)?;
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        Ok(window)
    }
}

fn resize(window: HWND, size: (u32, u32)) -> Result<()> {
    let (width, height) = outer(size)?;
    // SAFETY: our own window.
    unsafe { SetWindowPos(window, Some(HWND_BOTTOM), 0, 0, width, height, SWP_NOMOVE | SWP_NOACTIVATE)? };
    Ok(())
}

fn pump(talks: bool) {
    let mut message = MSG::default();
    // SAFETY: a plain message loop of this thread.
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            if talks {
                talk::hear(&message);
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}
