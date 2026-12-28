//! When the game's memory is searched: while someone plays, for then they turn the camera.

use std::{mem::size_of, time::Duration};

use windows::Win32::UI::WindowsAndMessaging::{CURSOR_SHOWING, CURSORINFO, GetCursorInfo, GetForegroundWindow, GetWindowThreadProcessId};

use crate::Sight;

/// Most cameras are found sooner, by the turns of play alone.
const ASK_AFTER: Duration = Duration::from_secs(10);
const GIVE_UP: Duration = Duration::from_secs(60);
/// In front this long with its cursor shown, it may be a game that is played so.
const PATIENCE: Duration = Duration::from_secs(120);

/// When memory is searched for a camera that no known way leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// Once the game is played: it is in front and hides the system's cursor.
    InPlay,
    Now,
}

pub struct Hunt {
    start: Start,
    searching: bool,
    searched: Duration,
    waited: Duration,
    asked: bool,
    over: bool,
}

impl Hunt {
    pub fn new(start: Start) -> Self {
        Self { start, searching: false, searched: Duration::ZERO, waited: Duration::ZERO, asked: false, over: false }
    }

    /// Whether to search now, and what there is to tell; `passed` since the last time.
    pub fn next(&mut self, passed: Duration, Play { front, hidden }: Play) -> (bool, Option<Sight>) {
        if self.over {
            return (false, None);
        }
        if self.searching {
            self.searched += passed;
        } else if front {
            self.waited += passed;
        }
        if self.searched > GIVE_UP {
            self.over = true;
            return (false, Some(Sight::Unfound));
        }
        let now = self.start == Start::Now;
        self.searching = now || front && (hidden || self.waited > PATIENCE);
        let ask = self.searching && !self.asked && (now || self.searched > ASK_AFTER);
        self.asked |= ask;
        (self.searching, ask.then_some(Sight::Turn))
    }
}

#[derive(Clone, Copy)]
pub struct Play {
    front: bool,
    /// The system's cursor: a menu shows it.
    hidden: bool,
}

impl Play {
    pub fn of(pid: u32) -> Self {
        let mut front = 0;
        let mut cursor = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        // SAFETY: plain queries. One refused leaves the cursor hidden, and no window in front of a locked screen.
        unsafe {
            GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut front));
            let _ = GetCursorInfo(&mut cursor);
        }
        Self { front: front == pid, hidden: cursor.flags != CURSOR_SHOWING || cursor.hCursor.is_invalid() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);
    const MENU: Play = Play { front: true, hidden: false };
    const PLAYED: Play = Play { front: true, hidden: true };

    /// The seconds from the first of `play` to each thing told.
    fn told(hunt: &mut Hunt, play: Play, seconds: usize) -> Vec<(usize, Sight)> {
        (0..seconds).filter_map(|at| Some((at, hunt.next(SECOND, play).1?))).collect()
    }

    #[test]
    fn a_menu_is_not_searched_and_play_is_until_it_is_hopeless() {
        let mut hunt = Hunt::new(Start::InPlay);
        assert_eq!(told(&mut hunt, MENU, 100), []);
        assert!(!hunt.next(SECOND, MENU).0);
        assert_eq!(told(&mut hunt, PLAYED, 200), [(11, Sight::Turn), (61, Sight::Unfound)]);
        assert!(!hunt.next(SECOND, PLAYED).0);
    }

    #[test]
    fn a_game_with_its_cursor_always_shown_is_searched_after_a_while() {
        let mut hunt = Hunt::new(Start::InPlay);
        let away = Play { front: false, hidden: true };
        assert_eq!(told(&mut hunt, away, 500), []);
        assert_eq!(told(&mut hunt, MENU, 200), [(131, Sight::Turn), (181, Sight::Unfound)]);
    }

    #[test]
    fn a_search_asked_for_waits_for_nothing() {
        assert_eq!(Hunt::new(Start::Now).next(SECOND, MENU), (true, Some(Sight::Turn)));
    }
}
