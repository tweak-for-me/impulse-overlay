//! Which of the game's swap chains is drawn into: a game may present to a splash screen, a tool or a second window too.

use std::time::{Duration, Instant};

use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::IsWindow};

use crate::draw::{Frame, Source};

/// A swap chain this long without a frame gives way: a splash screen is gone, a window closed.
const SILENT: Duration = Duration::from_secs(2);
/// To the next one of its window: DXGI does not tell that a chain is gone, and two may show frames there in turn.
const REPLACED: Duration = Duration::from_millis(250);

/// By its pixels, and among equals the game's own: a driver may show Vulkan's frames through a swap chain of DXGI.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
pub struct Rank {
    area: u64,
    own: bool,
}

impl Rank {
    pub fn of(frame: &Frame) -> Self {
        Self { area: u64::from(frame.width) * u64::from(frame.height), own: frame.own }
    }
}

#[derive(Default)]
pub struct Owner(Option<Chain>);

struct Chain {
    /// `None`: gone, and its window may get another.
    address: Option<Source>,
    window: isize,
    rank: Rank,
    seen: Instant,
}

impl Owner {
    /// The highest one, and among equals the first.
    pub fn takes(&mut self, address: Source, HWND(window): HWND, rank: Rank, now: Instant) -> bool {
        let window = window as isize;
        let gives = |owner: &Chain| {
            // SAFETY: any handle is a valid question.
            let free = || owner.window == window || !unsafe { IsWindow(Some(HWND(owner.window as _))) }.as_bool();
            let limit = if owner.window == window { REPLACED } else { SILENT };
            owner.address == Some(address) || owner.rank < rank || now - owner.seen > limit || owner.address.is_none() && free()
        };
        let takes = self.0.as_ref().is_none_or(gives);
        if takes {
            self.0 = Some(Chain { address: Some(address), window, rank, seen: now });
        }
        takes
    }

    /// It shows nothing more. The next one of its window takes its place at once, others wait for its silence.
    pub fn forget(&mut self, address: Source) {
        if let Some(owner) = self.0.as_mut().filter(|owner| owner.address == Some(address)) {
            owner.address = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::GetDesktopWindow;

    use super::*;

    /// No window has such a number.
    fn window(number: usize) -> HWND {
        HWND((number * 4 + 1) as _)
    }

    #[test]
    fn a_retired_chain_cannot_displace_a_window_with_the_same_number() {
        let (mut owner, now) = (Owner::default(), Instant::now());
        assert!(owner.takes(Source::OpenGl(1), window(1), Rank { area: 900, own: true }, now));
        owner.forget(Source::Vulkan(1));
        assert!(!owner.takes(Source::Dxgi(1), window(1), Rank { area: 100, own: false }, now));
    }

    #[test]
    fn a_window_that_changes_its_size_keeps_the_overlay() {
        // SAFETY: no arguments.
        let (main, now) = (unsafe { GetDesktopWindow() }, Instant::now());
        let mut owner = Owner::default();
        let mut takes = |address, window, area| owner.takes(Source::Vulkan(address), window, Rank { area, own: true }, now);
        assert!(takes(1, main, 900));
        assert!(!takes(2, window(2), 100));
        owner.forget(Source::Vulkan(1));
        let mut takes = |address, window, area| owner.takes(Source::Vulkan(address), window, Rank { area, own: true }, now);
        assert!(!takes(2, window(2), 100), "between two chains of the main one");
        assert!(takes(3, main, 500));
        assert!(!takes(2, window(2), 100));
    }

    #[test]
    fn a_chain_made_anew_for_a_window_waits_for_a_short_silence() {
        let (mut owner, start) = (Owner::default(), Instant::now());
        let mut takes =
            |address, area, ms| owner.takes(Source::Dxgi(address), window(1), Rank { area, own: false }, start + Duration::from_millis(ms));
        assert!(takes(1, 900, 0));
        for ms in [100, 200, 300] {
            assert!(!takes(2, 900, ms), "both show frames");
            assert!(takes(1, 900, ms));
        }
        assert!(!takes(2, 500, 400));
        assert!(takes(2, 500, 600));
    }

    #[test]
    fn a_window_that_is_gone_waits_for_nothing() {
        let (mut owner, now) = (Owner::default(), Instant::now());
        assert!(owner.takes(Source::Vulkan(1), window(1), Rank { area: 900, own: true }, now));
        owner.forget(Source::Vulkan(1));
        assert!(owner.takes(Source::Vulkan(2), window(2), Rank { area: 100, own: true }, now));
    }

    #[test]
    fn a_larger_one_takes_over_at_once_a_smaller_one_after_silence() {
        let (mut owner, start) = (Owner::default(), Instant::now());
        let mut takes = |address, area, ms| {
            owner.takes(Source::Dxgi(address), window(address), Rank { area, own: address == 4 }, start + Duration::from_millis(ms))
        };
        assert!(takes(1, 100, 0));
        assert!(takes(2, 900, 10));
        assert!(!takes(1, 100, 20));
        assert!(!takes(3, 900, 30));
        assert!(takes(2, 50, 40));
        assert!(takes(1, 100, 50));
        assert!(!takes(2, 50, 2000));
        assert!(takes(2, 50, 2100));
        assert!(takes(4, 50, 2110));
        assert!(!takes(2, 50, 2120));
    }
}
