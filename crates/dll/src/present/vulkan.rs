//! Vulkan: the driver's own functions for swap chains, hooked in its code.

mod chains;
#[cfg(test)]
mod tests;

use std::{
    cell::Cell,
    mem::offset_of,
    sync::{Mutex, OnceLock, PoisonError},
};

use ash::vk::{self, Handle};
use windows::Win32::Foundation::HWND;

use crate::{
    draw::{
        Source, Target,
        vulkan::{Chain, Image},
    },
    error::Result,
    overlay,
    process::{
        detour::{enable, put_before},
        driver::{Driver, Targets, loaded},
        memory::{read, read_as},
    },
};

/// A laptop has one for each of its GPUs. Each has functions of its own, and we have a set for each.
const DRIVERS: usize = 3;
static HOOKS: [Hooks; DRIVERS] = [const { Hooks::new() }; DRIVERS];

struct Hooks {
    driver: OnceLock<Driver>,
    present: OnceLock<vk::PFN_vkQueuePresentKHR>,
    acquire: OnceLock<vk::PFN_vkAcquireNextImageKHR>,
    acquire2: OnceLock<vk::PFN_vkAcquireNextImage2KHR>,
    create_chain: OnceLock<vk::PFN_vkCreateSwapchainKHR>,
    destroy_chain: OnceLock<vk::PFN_vkDestroySwapchainKHR>,
    destroy_device: OnceLock<vk::PFN_vkDestroyDevice>,
    create_surface: OnceLock<vk::PFN_vkCreateWin32SurfaceKHR>,
    destroy_surface: OnceLock<vk::PFN_vkDestroySurfaceKHR>,
    windows: Mutex<Vec<(vk::SurfaceKHR, usize)>>,
}

impl Hooks {
    const fn new() -> Self {
        Self {
            driver: OnceLock::new(),
            present: OnceLock::new(),
            acquire: OnceLock::new(),
            acquire2: OnceLock::new(),
            create_chain: OnceLock::new(),
            destroy_chain: OnceLock::new(),
            destroy_device: OnceLock::new(),
            create_surface: OnceLock::new(),
            destroy_surface: OnceLock::new(),
            windows: Mutex::new(Vec::new()),
        }
    }
}

/// Once per game and driver. A game without Vulkan has no driver.
pub fn install() -> Result<()> {
    static DONE: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    let mut done = DONE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut result = Ok(());
    let before = done.len();
    for module in loaded() {
        if done.len() == DRIVERS || done.contains(&(module.0 as usize)) {
            continue;
        }
        let hooked = Driver::new(module).and_then(|(driver, targets)| {
            done.push(module.0 as usize);
            match done.len() {
                1 => hook::<0>(driver, &targets),
                2 => hook::<1>(driver, &targets),
                _ => hook::<2>(driver, &targets),
            }
        });
        // The loader brings every driver there is: one without a GPU must not keep us from the game's.
        result = result.and(hooked);
    }
    if done.len() != before {
        enable()?;
    }
    result
}

/// The last one draws: no picture unless we also hear of what goes.
fn hook<const D: usize>(driver: Driver, targets: &Targets) -> Result<()> {
    let hooks = &HOOKS[D];
    let _ = hooks.driver.set(driver);
    // SAFETY: the driver's functions, of the types their names say.
    unsafe {
        put_before(targets.destroy_device, destroy_device::<D> as vk::PFN_vkDestroyDevice, &hooks.destroy_device)?;
        put_before(targets.destroy_chain, destroy_chain::<D> as vk::PFN_vkDestroySwapchainKHR, &hooks.destroy_chain)?;
        if let Some((make, destroy)) = targets.surfaces
            && put_before(destroy, destroy_surface::<D> as vk::PFN_vkDestroySurfaceKHR, &hooks.destroy_surface).is_ok()
        {
            let _ = put_before(make, create_surface::<D> as vk::PFN_vkCreateWin32SurfaceKHR, &hooks.create_surface);
        }
        // Without them only a game that listens to its Present is asked.
        let _ = put_before(targets.acquire, acquire::<D> as vk::PFN_vkAcquireNextImageKHR, &hooks.acquire);
        if !targets.acquire2.is_null() {
            let _ = put_before(targets.acquire2, acquire2::<D> as vk::PFN_vkAcquireNextImage2KHR, &hooks.acquire2);
        }
        put_before(targets.create_chain, create_chain::<D> as vk::PFN_vkCreateSwapchainKHR, &hooks.create_chain)?;
        put_before(targets.present, present::<D> as vk::PFN_vkQueuePresentKHR, &hooks.present)
    }
}

unsafe extern "system" fn create_surface<const D: usize>(
    instance: vk::Instance,
    info: *const vk::Win32SurfaceCreateInfoKHR<'_>,
    allocator: *const vk::AllocationCallbacks<'_>,
    made: *mut vk::SurfaceKHR,
) -> vk::Result {
    let Some(original) = HOOKS[D].create_surface.get() else { return vk::Result::ERROR_INITIALIZATION_FAILED };
    // SAFETY: the game's arguments. Only a successful call produces a surface handle.
    let result = unsafe { original(instance, info, allocator, made) };
    if result == vk::Result::SUCCESS
        && let Some(handle) = read_as(made as usize, false)
        && let Some(window) = read(info as usize + offset_of!(vk::Win32SurfaceCreateInfoKHR, hwnd))
    {
        let surface = vk::SurfaceKHR::from_raw(handle);
        let mut windows = HOOKS[D].windows.lock().unwrap_or_else(PoisonError::into_inner);
        windows.retain(|&(id, _)| id != surface);
        windows.push((surface, window));
    }
    result
}

unsafe extern "system" fn destroy_surface<const D: usize>(
    instance: vk::Instance,
    surface: vk::SurfaceKHR,
    allocator: *const vk::AllocationCallbacks<'_>,
) {
    HOOKS[D].windows.lock().unwrap_or_else(PoisonError::into_inner).retain(|&(id, _)| id != surface);
    if let Some(original) = HOOKS[D].destroy_surface.get() {
        // SAFETY: the game's arguments, without holding the map lock.
        unsafe { original(instance, surface, allocator) };
    }
}

unsafe extern "system" fn present<const D: usize>(queue: vk::Queue, info: *const vk::PresentInfoKHR<'_>) -> vk::Result {
    let Some(original) = HOOKS[D].present.get() else { return vk::Result::ERROR_DEVICE_LOST };
    let Some(driver) = HOOKS[D].driver.get().filter(|_| overlay::connected()) else {
        // SAFETY: the game's own arguments.
        return unsafe { original(queue, info) };
    };
    // SAFETY: the game's own arrays, as long as it says.
    let (info, chains, indices, waits) = unsafe {
        let info = &*info;
        let count = info.swapchain_count as usize;
        (
            info,
            slice(info.p_swapchains, count),
            slice(info.p_image_indices, count),
            slice(info.p_wait_semaphores, info.wait_semaphore_count as usize),
        )
    };
    #[cfg(feature = "depth")]
    chains.iter().for_each(|chain| crate::draw::depth::presenting(chain.as_raw() as usize));
    // Rank all swap chains before consuming the Present's single set of waits.
    let candidates = chains.iter().zip(indices).filter_map(|(&id, &index)| Some((chains::target(id)?, index)));
    let area = |chain: &Chain| u64::from(chain.extent.width) * u64::from(chain.extent.height);
    let mut sent = None;
    let largest = candidates.clone().map(|(chain, _)| area(&chain)).max();
    for (chain, index) in candidates.filter(|(chain, _)| Some(area(chain)) == largest) {
        let signal = || chains::signal(driver, &chain, index);
        let image = Image { driver, chain, index, queue, waits, signal: &signal, sent: Cell::new(None) };
        overlay::draw(&Target::Vulkan(&image));
        sent = image.sent.get();
        if sent.is_some() {
            break;
        }
    }
    let ours = sent.as_slice();
    let instead = vk::PresentInfoKHR { wait_semaphore_count: 1, p_wait_semaphores: ours.as_ptr(), ..*info };
    // SAFETY: the game's own arguments, with its semaphores replaced once they are taken.
    let mut result = unsafe { original(queue, if ours.is_empty() { info } else { &instead }) };
    let success = matches!(result, vk::Result::SUCCESS | vk::Result::SUBOPTIMAL_KHR);
    #[cfg(feature = "depth")]
    crate::draw::depth::presented(success);
    if success {
        for (at, &chain) in chains.iter().enumerate() {
            if !chains::known(chain) && chains::ask_for_another(chain) {
                result = vk::Result::ERROR_OUT_OF_DATE_KHR;
                if !info.p_results.is_null() {
                    // SAFETY: the game's array, one for each chain.
                    unsafe { *info.p_results.add(at) = result };
                }
            }
        }
    }
    result
}

unsafe extern "system" fn acquire<const D: usize>(
    device: vk::Device,
    chain: vk::SwapchainKHR,
    timeout: u64,
    semaphore: vk::Semaphore,
    fence: vk::Fence,
    index: *mut u32,
) -> vk::Result {
    let Some(original) = HOOKS[D].acquire.get() else { return vk::Result::ERROR_DEVICE_LOST };
    // SAFETY: the game's own arguments.
    let result = unsafe { original(device, chain, timeout, semaphore, fence, index) };
    // After the driver's own answer: the game may have sent work that waits for the semaphore, and waits for it before it makes another.
    let got = matches!(result, vk::Result::SUCCESS | vk::Result::SUBOPTIMAL_KHR);
    if got && overlay::connected() && chains::ask_again(chain) { vk::Result::ERROR_OUT_OF_DATE_KHR } else { result }
}

unsafe extern "system" fn acquire2<const D: usize>(
    device: vk::Device,
    info: *const vk::AcquireNextImageInfoKHR<'_>,
    index: *mut u32,
) -> vk::Result {
    let Some(original) = HOOKS[D].acquire2.get() else { return vk::Result::ERROR_DEVICE_LOST };
    // SAFETY: the game's own arguments.
    unsafe {
        let result = original(device, info, index);
        let got = matches!(result, vk::Result::SUCCESS | vk::Result::SUBOPTIMAL_KHR);
        if got && overlay::connected() && chains::ask_again((*info).swapchain) { vk::Result::ERROR_OUT_OF_DATE_KHR } else { result }
    }
}

unsafe extern "system" fn create_chain<const D: usize>(
    device: vk::Device,
    info: *const vk::SwapchainCreateInfoKHR<'_>,
    allocator: *const vk::AllocationCallbacks<'_>,
    made: *mut vk::SwapchainKHR,
) -> vk::Result {
    let Some(original) = HOOKS[D].create_chain.get() else { return vk::Result::ERROR_DEVICE_LOST };
    // SAFETY: the game's own arguments.
    unsafe {
        let desc = &*info;
        // Replaced from here on, whatever comes of the new one.
        chains::retire(desc.old_swapchain);
        overlay::retire(Source::vulkan(desc.old_swapchain));
        let usage = desc.image_usage | vk::ImageUsageFlags::COLOR_ATTACHMENT;
        let mut result = original(device, &vk::SwapchainCreateInfoKHR { image_usage: usage, ..*desc }, allocator, made);
        let mut target = true;
        if result != vk::Result::SUCCESS && usage != desc.image_usage {
            let again = vk::SwapchainCreateInfoKHR { old_swapchain: vk::SwapchainKHR::null(), ..*desc };
            (result, target) = (original(device, &again, allocator, made), false);
        }
        if result == vk::Result::SUCCESS {
            let (format, extent) = (desc.image_format, desc.image_extent);
            let window = HOOKS[D]
                .windows
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .find(|(id, _)| *id == desc.surface)
                .map(|&(_, window)| HWND(window as *mut _))
                .unwrap_or_default();
            chains::add(Chain { chain: *made, device, format, space: desc.image_color_space, extent, window }, target);
        }
        result
    }
}

unsafe extern "system" fn destroy_chain<const D: usize>(
    device: vk::Device,
    chain: vk::SwapchainKHR,
    allocator: *const vk::AllocationCallbacks<'_>,
) {
    let signals = chains::remove(chain);
    overlay::retire(Source::vulkan(chain));
    overlay::leave(|renderer| {
        renderer.leave_chain(chain);
        false
    });
    if let Some(original) = HOOKS[D].destroy_chain.get() {
        // SAFETY: the game's own arguments.
        unsafe { original(device, chain, allocator) }
    }
    if let Some(driver) = HOOKS[D].driver.get() {
        driver.destroy(device, signals);
    }
}

unsafe extern "system" fn destroy_device<const D: usize>(device: vk::Device, allocator: *const vk::AllocationCallbacks<'_>) {
    overlay::leave(|renderer| renderer.uses(device));
    #[cfg(feature = "depth")]
    crate::draw::vulkan::depth::leave(device);
    if let Some(original) = HOOKS[D].destroy_device.get() {
        // SAFETY: the game's own arguments.
        unsafe { original(device, allocator) }
    }
}

/// # Safety
/// `at` has `count` of them, which may be none.
unsafe fn slice<'a, T>(at: *const T, count: usize) -> &'a [T] {
    // SAFETY: as the caller says.
    if count == 0 { &[] } else { unsafe { std::slice::from_raw_parts(at, count) } }
}
