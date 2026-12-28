//! The overlay without Impulse.
//! `demo attach <exe|pid> [seconds]` - a test picture in a running game.
//! `demo mark <exe|pid> [seconds]` - turn the camera until it is found. F5 marks the surface at the crosshair, F6 a point ahead, F7 and
//!  F8 adjust the camera lag.
//! `demo input <exe|pid> [seconds]` - a card to drag with the game's mouse. F9 takes the input and gives it back.
//! `demo over <exe|pid> [seconds]` - the same card in a window of ours over the game, nothing in it.
//! `demo check <api|input|over|sdk api|sdk over|world <api|over>|depth api|pick <scene>>` - the overlay against a window of ours, pixels included.
//! `demo bench <api> [seconds]` - CPU time per attempt in a fixed window, seconds per workload.
//! `demo load <d3d12|d3d11|vulkan> [seconds] [passes] [card|1080p|1440p|2160p]` - frame time and GPU backlog under sustained shader load.
//! `demo load over [seconds] [passes] [size]` - the price of a window over a game in front, on the whole screen.
//! `demo game <api> [seconds]` - that window alone.

mod built;
mod check;
mod drag;
mod game;
mod host;
mod mark;
pub mod measure;
mod over;
mod picture;
mod shot;

use std::{
    error::Error,
    time::{Duration, Instant},
};

pub use check::preview::Preview;
use game::Kind;
pub use shot::Shot;

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let seconds = |at: usize, default| args.get(at).map_or(Ok(default), |text| text.parse().map(Duration::from_secs));
    match args[..] {
        ["attach", game, ..] => attach(pid(game)?, seconds(2, Duration::from_secs(20))?),
        ["mark", game, _, kind, thing] => mark::run(game, seconds(2, Duration::ZERO)?, Some((Kind::parse(kind)?, thing.parse()?))),
        ["mark", game, ..] => mark::run(game, seconds(2, Duration::from_secs(600))?, None),
        [mode @ ("input" | "input-pad"), game, ..] => drag::run(pid(game)?, seconds(2, Duration::from_secs(600))?, mode == "input-pad"),
        ["over", game, ..] => over::run(pid(game)?, seconds(2, Duration::from_secs(600))?),
        ["hold", game] => check::input::hold(pid(game)?),
        ["check", "input"] => check::input::run(),
        ["check", "over"] => check::over::run(),
        ["check", "sdk", way] => check::sdk::run(way),
        ["check", "world", "over"] => check::world::over(),
        ["check", "world", kind] => check::world::run(Kind::parse(kind)?),
        ["check", "world", "pick", how] => check::world::pick(game::pick::Mode::parse(how)?),
        ["check", "depth", kind] => check::marks::depth(Kind::parse(kind)?),
        ["check", "pick"] => game::pick::MODES.iter().try_for_each(check::marks::pick),
        ["check", "pick", how] => check::marks::pick(game::pick::Mode::parse(how)?),
        ["game", "pick", _, how] => game::pick::run(seconds(2, Duration::ZERO)?, game::pick::Mode::parse(how)?),
        ["check", kind] => check::run(Kind::parse(kind)?),
        ["bench", kind, ..] => check::bench::run(Kind::parse(kind)?, seconds(2, Duration::from_secs(4))?, None),
        ["marks", api] => check::marks::run(Kind::parse(api)?),
        ["regions", api, "check"] => check::regions::run(Kind::parse(api)?, None),
        ["regions", api] | ["regions", api, _] => check::regions::run(Kind::parse(api)?, Some(seconds(2, Duration::from_secs(2))?)),
        ["gpu", api, mode, ..] => check::gpu::run(Kind::parse(api)?, mode, seconds(3, Duration::from_secs(4))?),
        ["upload", mode, phase, ..] => {
            let config = game::load::Config::parse(Kind::D3D11, args.get(4..).unwrap_or_default())?;
            check::bench::transfer::run(mode, phase, seconds(3, Duration::from_secs(4))?, config)
        }
        ["game", api, _, "grid"] => game::run(Kind::parse(api)?, seconds(2, Duration::ZERO)?, game::Mode::Grid),
        ["game", api, _, "depth"] => game::run(Kind::parse(api)?, seconds(2, Duration::ZERO)?, game::Mode::Depth),
        ["load", "over", ..] => {
            let options = args.get(3..).filter(|options| !options.is_empty()).unwrap_or(&["40", "1080p"]);
            let config = game::load::Config::parse(Kind::D3D11, options)?;
            check::bench::over::run(seconds(2, Duration::from_secs(4))?, config)
        }
        ["load", api, ..] => {
            let kind = Kind::parse(api)?;
            let config = game::load::Config::parse(kind, args.get(3..).unwrap_or_default())?;
            check::bench::run(kind, seconds(2, Duration::from_secs(6))?, Some(config))
        }
        ["game", api, _, mode @ ("load" | "producer" | "panel" | "front"), ref options @ ..] => {
            let kind = Kind::parse(api)?;
            game::load::run(kind, seconds(2, Duration::ZERO)?, game::load::Config::parse(kind, options)?, mode)
        }
        ["game", kind, _, "fixed"] => game::run(Kind::parse(kind)?, seconds(2, Duration::ZERO)?, game::Mode::Fixed),
        ["game", kind, _, "talk"] => game::run(Kind::parse(kind)?, seconds(2, Duration::ZERO)?, game::Mode::Talk),
        ["game", kind, ..] => game::run(Kind::parse(kind)?, seconds(2, Duration::from_secs(3600))?, game::Mode::Normal),
        _ => {
            let (names, scenes) = (Kind::names(), game::pick::Mode::names());
            Err(format!("demo attach|mark|input|input-pad|over <exe|pid> [seconds] | check <{names}|input|over|sdk <{names}|over>|world <{names}|over>|world pick <{scenes}>|depth <{names}>|pick <{scenes}>> | game|bench <{names}> [seconds] | regions <api> [check|seconds] | marks <d3d11|d3d12|vulkan> | gpu <d3d11|d3d12|vulkan> <bare|direct|sync|dcomp|hybrid> [seconds] | upload <sync|async> <sparse|full> [seconds] [passes] [size] | load <d3d12|d3d11|vulkan|over> [seconds] [passes] [card|1080p|1440p|2160p]")
                .into())
        }
    }
}

fn pid(game: &str) -> Result<u32> {
    game.parse().or_else(|_| overlay_inject::pid_of(game))
}

/// Loads the renderer into a running game, `<exe|pid>`, for a UI outside this crate.
pub fn connect(game: &str) -> Result<(u32, host::Host)> {
    let pid = pid(game)?;
    Ok((pid, host::attach(pid)?))
}

fn attach(pid: u32, time: Duration) -> Result<()> {
    let mut host = host::attach(pid)?;
    println!("{:?}", host.wait_until_ready(Duration::from_secs(15))?);
    let size @ (width, height) = picture::SIZE;
    let mut report = Report::new(&host);
    let mut content = picture::Card::default();
    for frame in 0..time.as_secs() as u32 * 60 {
        // As a UI that changes its size: the game must not notice.
        let (across, down) = host.size();
        host.place((across as i32 - width as i32) / 2, (down as i32 - height as i32) / 2);
        let (damage, pixels) = content.paint(frame);
        if frame % 20 == 19 {
            host.replace(size, pixels)?;
        } else {
            host.update(size, damage, pixels)?;
        }
        std::thread::sleep(Duration::from_millis(16));
        report.tick(&host);
    }
    Ok(())
}

/// A line a second.
struct Report {
    since: Instant,
    last: host::Counters,
}

impl Report {
    fn new(host: &host::Host) -> Self {
        Self { since: Instant::now(), last: host.counters() }
    }

    fn tick(&mut self, host: &host::Host) {
        if self.since.elapsed() < Duration::from_secs(1) {
            return;
        }
        let now = host.counters();
        let (presents, drawn) = (now.presents - self.last.presents, now.drawn - self.last.drawn);
        let each = (now.cost_ns - self.last.cost_ns) as f64 / 1000. / drawn.max(1) as f64;
        let worst = now.worst_ns as f64 / 1000.;
        let api = host.api().map_or(String::new(), |api| format!("{api:?} {}: ", host.transport()));
        println!("{api}presents {presents}, drawn {drawn}, {each:.1} us each, {worst:.0} the worst, {} marks {}", now.shown, host.note());
        *self = Self { since: Instant::now(), last: now };
    }
}
