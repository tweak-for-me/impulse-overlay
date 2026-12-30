//! The window of frames that do not say it: of a swap chain for DirectComposition, or of a Vulkan surface made before we came.

use std::time::{Duration, Instant};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, RECT},
        System::Threading::GetCurrentProcessId,
        UI::WindowsAndMessaging::{EnumWindows, GetClientRect, GetWindowThreadProcessId, IsWindowVisible},
    },
    core::BOOL,
};

#[derive(Default)]
pub struct Guess(Vec<((u32, u32), isize, Instant)>);

impl Guess {
    /// For frames of this size, looked for again once a second.
    pub fn of(&mut self, size: (u32, u32)) -> HWND {
        const FRESH: Duration = Duration::from_secs(1);
        self.0.retain(|(.., seen)| seen.elapsed() < FRESH);
        if let Some(&(_, window, _)) = self.0.iter().find(|(known, ..)| *known == size) {
            return HWND(window as *mut _);
        }
        let window = window_of(size);
        self.0.push((size, window.0 as isize, Instant::now()));
        window
    }
}

/// The game's window that a frame of this size fills, else its largest: a driver tells no one which it is.
fn window_of(size: (u32, u32)) -> HWND {
    struct Search {
        extent: (i32, i32),
        best: (bool, i64, HWND),
    }
    unsafe extern "system" fn look(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: the search outlives the enumeration, the rest are plain queries.
        unsafe {
            let search = &mut *(search.0 as *mut Search);
            let (mut pid, mut area) = (0, RECT::default());
            GetWindowThreadProcessId(window, Some(&mut pid));
            if pid == GetCurrentProcessId() && IsWindowVisible(window).as_bool() && GetClientRect(window, &mut area).is_ok() {
                let found = ((area.right, area.bottom) == search.extent, area.right as i64 * area.bottom as i64, window);
                match (found.0, found.1).cmp(&(search.best.0, search.best.1)) {
                    std::cmp::Ordering::Greater => search.best = found,
                    // No window is safer than taking input or paper white from the wrong monitor.
                    std::cmp::Ordering::Equal => search.best.2 = HWND::default(),
                    std::cmp::Ordering::Less => {}
                }
            }
        }
        true.into()
    }
    let mut search = Search { extent: (size.0 as i32, size.1 as i32), best: (false, 0, HWND::default()) };
    // SAFETY: as above.
    let _ = unsafe { EnumWindows(Some(look), LPARAM(&raw mut search as isize)) };
    search.best.2
}
