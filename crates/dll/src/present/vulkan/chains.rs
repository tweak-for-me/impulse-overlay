//! The game's swap chains, known from their making. Of one made before we came nothing can be asked.

use std::{
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use ash::vk;
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, RECT},
        System::Threading::GetCurrentProcessId,
        UI::WindowsAndMessaging::{EnumWindows, GetClientRect, GetWindowThreadProcessId, IsWindowVisible},
    },
    core::BOOL,
};

use crate::{
    draw::vulkan::Chain,
    error::{Error, Result},
    process::driver::Driver,
};

static CHAINS: Mutex<Vec<Known>> = Mutex::new(Vec::new());

struct Known {
    chain: Chain,
    /// Can be drawn into. False for one that the driver takes only as the game asked, and for one replaced by another: of its
    /// images only those the game still holds exist.
    target: bool,
    checked: Option<Instant>,
    /// By image, once it is drawn into. A Present may be on its way with one after our renderer is gone.
    signals: Vec<(u32, vk::Semaphore)>,
}

pub fn add(mut chain: Chain, target: bool) {
    // Only a surface created before we arrived needs a window-size estimate.
    let checked = chain.window.is_invalid().then(|| {
        chain.window = window_of(chain.extent);
        Instant::now()
    });
    let mut chains = chains();
    chains.retain(|known| known.chain.chain != chain.chain);
    // A handle may come back.
    unseen().retain(|known| known.chain != chain.chain);
    chains.push(Known { chain, target, checked, signals: Vec::new() });
}

/// Gives back its signals, to go after it.
pub fn remove(chain: vk::SwapchainKHR) -> impl ExactSizeIterator<Item = vk::Semaphore> {
    unseen().retain(|known| known.chain != chain);
    let mut chains = chains();
    let at = chains.iter().position(|known| known.chain.chain == chain);
    let signals = at.map(|at| chains.swap_remove(at).signals).unwrap_or_default();
    signals.into_iter().map(|(_, signal)| signal)
}

/// Another one takes its place.
pub fn retire(chain: vk::SwapchainKHR) {
    if let Some(known) = chains().iter_mut().find(|known| known.chain.chain == chain) {
        known.target = false;
    }
}

pub fn known(chain: vk::SwapchainKHR) -> bool {
    chains().iter().any(|known| known.chain.chain == chain)
}

/// What is drawn into, if it can be.
pub fn target(chain: vk::SwapchainKHR) -> Option<Chain> {
    let mut chains = chains();
    let found = chains.iter_mut().find(|known| known.chain.chain == chain && known.target)?;
    if found.checked.is_some_and(|last| last.elapsed() >= Duration::from_secs(1)) {
        found.chain.window = window_of(found.chain.extent);
        found.checked = Some(Instant::now());
    }
    Some(found.chain)
}

/// For our list to set and the Present of this image to wait for. Free again when the game has got the image back.
pub fn signal(driver: &Driver, chain: &Chain, index: u32) -> Result<vk::Semaphore> {
    let mut chains = chains();
    let known = chains.iter_mut().find(|known| known.chain.chain == chain.chain);
    let known = known.ok_or_else(|| Error::new("the swap chain is gone"))?;
    if let Some(&(_, signal)) = known.signals.iter().find(|(image, _)| *image == index) {
        return Ok(signal);
    }
    let signal = driver.semaphore(chain.device)?;
    known.signals.push((index, signal));
    Ok(signal)
}

fn chains() -> MutexGuard<'static, Vec<Known>> {
    CHAINS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Swap chains made before we came.
static UNSEEN: Mutex<Vec<Unseen>> = Mutex::new(Vec::new());

fn unseen() -> MutexGuard<'static, Vec<Unseen>> {
    UNSEEN.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Unseen {
    chain: vk::SwapchainKHR,
    presents: u32,
    /// Its Present was refused, its next image is yet to be.
    refused: bool,
}

/// For a Present. True a few times: a game told that its swap chain is out of date makes another, and that one is seen. Every game
/// must cope with it: a resize of its window does the same.
pub fn ask_for_another(chain: vk::SwapchainKHR) -> bool {
    const TIMES: u32 = 3;
    const PRESENTS_APART: u32 = 120;
    let mut unseen = unseen();
    let at = unseen.iter().position(|known| known.chain == chain).unwrap_or_else(|| {
        unseen.push(Unseen { chain, presents: 0, refused: false });
        unseen.len() - 1
    });
    let known = &mut unseen[at];
    let asks = known.presents.is_multiple_of(PRESENTS_APART) && known.presents / PRESENTS_APART < TIMES;
    known.presents = known.presents.saturating_add(1);
    known.refused |= asks;
    asks
}

/// For the next image, once after a refused Present: some games listen only here.
pub fn ask_again(chain: vk::SwapchainKHR) -> bool {
    let mut unseen = unseen();
    unseen.iter_mut().find(|known| known.chain == chain).is_some_and(|known| std::mem::take(&mut known.refused))
}

/// The game's window that a frame of this size fills, else its largest: a driver tells no one which it is.
fn window_of(extent: vk::Extent2D) -> HWND {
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
    let mut search = Search { extent: (extent.width as i32, extent.height as i32), best: (false, 0, HWND::default()) };
    // SAFETY: as above.
    let _ = unsafe { EnumWindows(Some(look), LPARAM(&raw mut search as isize)) };
    search.best.2
}
