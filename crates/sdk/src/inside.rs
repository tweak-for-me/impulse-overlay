//! In the game's frames, through the DLL.

mod stage;

#[cfg(feature = "inject")]
use std::path::PathBuf;
use std::{
    thread::sleep,
    time::{Duration, Instant},
};

use overlay_host::{Host, Options};
use types::{Error, InputEvent, Layer, Shader};
use windows::{Win32::Graphics::Direct3D11::ID3D11Device, core::PCWSTR};

use crate::{
    Event, Result,
    desk::Scene,
    serve::{Frame, Way},
};
use stage::Stage;

/// The game lets go of the overlay before in less.
const LINK_WITHIN: Duration = Duration::from_secs(2);
const LINK_EVERY: Duration = Duration::from_millis(50);
/// The DLL gives the input back after a second without a beat.
const BEAT: Duration = Duration::from_millis(250);

type Load = Box<dyn FnOnce() -> Result<()> + Send>;
/// The name it has in the game, and what brings it there.
type Ready = (String, Load);

/// `impulse_overlay.dll` of `overlay-dll`, built of the same sources as the app.
pub struct Dll {
    find: Find,
    shader: Option<Shader>,
}

type Find = Box<dyn FnOnce(u32) -> Result<Ready> + Send>;

impl Dll {
    fn new(find: impl FnOnce(u32) -> Result<Ready> + Send + 'static) -> Self {
        Self { find: Box::new(find), shader: None }
    }

    /// What draws the marks with `Stand::Body`, by `overlay-shader`. Without it `World::draws_bodies` is false.
    pub fn shader(self, shader: Shader) -> Self {
        Self { shader: Some(shader), ..self }
    }

    /// For 64-bit games. Loads it unless the game has it. A copy, where its folder lets us make one: the game holds the file until it
    /// ends.
    #[cfg(feature = "inject")]
    pub fn at(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        Self::new(move |pid| {
            if !overlay_inject::is_x64(pid)? {
                return Err(Error::Unsupported("a 32-bit game".into()).into());
            }
            file(pid, path)
        })
    }

    /// For 32-bit games: the same DLL, built for `i686-pc-windows-msvc`.
    #[cfg(feature = "inject")]
    pub fn or_x86(self, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let x64 = self.find;
        Self { find: Box::new(move |pid| if overlay_inject::is_x64(pid)? { x64(pid) } else { file(pid, path) }), shader: self.shader }
    }

    /// For an app with a loader of its own, which runs on the overlay's thread once the game is this overlay's alone. `name`: the
    /// DLL's file name in the game.
    pub fn by<E>(name: impl Into<String>, load: impl FnOnce() -> std::result::Result<(), E> + Send + 'static) -> Self
    where
        E: Into<Box<dyn std::error::Error>>,
    {
        let name = name.into();
        let load = || load().map_err(Into::into);
        Self::new(|_| Ok((name, Box::new(load) as Load)))
    }
}

#[cfg(feature = "inject")]
fn file(pid: u32, path: PathBuf) -> Result<Ready> {
    let dll = match overlay_inject::copy(&path) {
        Err(_) if path.is_file() => path,
        copy => copy?,
    };
    let name = dll.file_name().ok_or("the DLL has no name")?.to_string_lossy().into_owned();
    let known = name.clone();
    let load = move || if overlay_inject::has_module(pid, &known)? { Ok(()) } else { overlay_inject::load(pid, &dll) };
    Ok((name, Box::new(load)))
}

pub struct Inside {
    host: Host,
    stage: Stage,
    taking: bool,
    /// The first GPU, for a game that does not say which one it is on.
    first: u64,
}

impl Inside {
    pub fn open(pid: u32, Dll { find, shader }: Dll, alive: &dyn Fn() -> Result<bool>) -> Result<Option<Self>> {
        let (name, load) = find(pid)?;
        let options = Options { shader, ..Options::default() };
        let first = gpu::id_of(&gpu::adapter(0)?)?;
        let started = Instant::now();
        while alive()? {
            match Host::with_options(pid, &name, &options) {
                Ok(host) => {
                    // Only now: a game another host draws in gets no DLL.
                    load()?;
                    return Ok(Some(Self { host, stage: Stage::default(), taking: false, first }));
                }
                Err(error) if error.downcast_ref() != Some(&Error::Busy) || started.elapsed() > LINK_WITHIN => return Err(error),
                Err(_) => sleep(LINK_EVERY),
            }
        }
        Ok(None)
    }

    fn beat(&self) {
        if self.taking {
            self.host.beat();
        }
    }
}

impl Way for Inside {
    /// The DLL takes it again by itself, as when the game has a new window.
    const LOSES: bool = false;

    fn waker(&self) -> Box<dyn Fn() + Send> {
        let waker = self.host.waker();
        Box::new(move || waker.wake())
    }

    fn frame(&self) -> Result<Option<Frame>> {
        let adapter = |known| if known == 0 { self.first } else { known };
        let bodies = self.host.draws_bodies();
        Ok(self.host.game()?.map(|game| Frame { size: (game.width, game.height), adapter: adapter(game.adapter), bodies }))
    }

    /// The renderer takes the newest picture with each frame of the game.
    fn pace(&self) {}

    fn device(&mut self) -> Result<&ID3D11Device> {
        self.host.layers_device()
    }

    fn show(&mut self, layers: &[Layer], fresh: bool) -> Result<bool> {
        self.beat();
        self.host.show_layers(layers, fresh)
    }

    fn show_world(&mut self, scene: &Scene, tell: &mut dyn FnMut(Event)) -> Result<bool> {
        self.stage.show(&mut self.host, scene, tell)
    }

    fn take_input(&mut self, take: bool) -> Result<()> {
        self.taking = take;
        self.host.take_devices(take, take)
    }

    fn has_input(&self) -> bool {
        self.host.has_input()
    }

    fn hide_button(&self, button: u8) -> Result<()> {
        self.host.hide_button(button)
    }

    fn cursor(&self, shape: PCWSTR) -> Result<()> {
        self.host.cursor(shape)
    }

    fn input(&self) -> Option<InputEvent> {
        self.host.input()
    }

    fn wait(&mut self, limit: Duration) {
        self.beat();
        self.host.wait_for_input(if self.taking { limit.min(BEAT) } else { limit });
    }
}
