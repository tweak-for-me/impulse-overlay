//! The game's swap chains, known from their making. Of one made before we came nothing can be asked.

use std::sync::{Mutex, MutexGuard, PoisonError};

use ash::vk;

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
    /// By image, once it is drawn into. A Present may be on its way with one after our renderer is gone.
    signals: Vec<(u32, vk::Semaphore)>,
}

pub fn add(chain: Chain, target: bool) {
    let mut chains = chains();
    chains.retain(|known| known.chain.chain != chain.chain);
    // A handle may come back.
    unseen().retain(|known| known.chain != chain.chain);
    chains.push(Known { chain, target, signals: Vec::new() });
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
    chains().iter().find(|known| known.chain.chain == chain && known.target).map(|known| known.chain)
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
