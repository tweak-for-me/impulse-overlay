use std::ptr::null;

use super::*;

#[test]
fn surface_identity_survives_swapchain_creation_but_not_surface_destruction() {
    const D: usize = 2;
    unsafe extern "system" fn surface(
        _: vk::Instance,
        _: *const vk::Win32SurfaceCreateInfoKHR<'_>,
        _: *const vk::AllocationCallbacks<'_>,
        out: *mut vk::SurfaceKHR,
    ) -> vk::Result {
        // SAFETY: the test's output slot.
        unsafe { out.write(vk::SurfaceKHR::from_raw(12)) };
        vk::Result::SUCCESS
    }
    unsafe extern "system" fn chain(
        _: vk::Device,
        _: *const vk::SwapchainCreateInfoKHR<'_>,
        _: *const vk::AllocationCallbacks<'_>,
        out: *mut vk::SwapchainKHR,
    ) -> vk::Result {
        // SAFETY: the test's output slot.
        unsafe { out.write(vk::SwapchainKHR::from_raw(34)) };
        vk::Result::SUCCESS
    }
    let hooks = &HOOKS[D];
    assert!(hooks.create_surface.set(surface).is_ok());
    assert!(hooks.create_chain.set(chain).is_ok());
    let (mut made, mut swap) = (vk::SurfaceKHR::null(), vk::SwapchainKHR::null());
    let window = vk::Win32SurfaceCreateInfoKHR::default().hwnd(56);
    // SAFETY: synthetic handles are used only by our two test functions.
    unsafe {
        assert_eq!(create_surface::<D>(vk::Instance::null(), &window, null(), &mut made), vk::Result::SUCCESS);
        let info = vk::SwapchainCreateInfoKHR::default().surface(made);
        assert_eq!(create_chain::<D>(vk::Device::null(), &info, null(), &mut swap), vk::Result::SUCCESS);
        assert_eq!(chains::target(swap).map(|chain| chain.window.0 as usize), Some(56));
        drop(chains::remove(swap));
        destroy_surface::<D>(vk::Instance::null(), made, null());
    }
    assert!(hooks.windows.lock().is_ok_and(|windows| windows.is_empty()));
}

#[test]
fn an_unknown_chain_is_refused_at_a_present_and_once_more_at_the_next_image() {
    let chain = vk::SwapchainKHR::from_raw(0x51);
    assert!(!chains::ask_again(chain));
    let asked = (0..1000).filter(|_| {
        let asks = chains::ask_for_another(chain);
        assert_eq!([chains::ask_again(chain), chains::ask_again(chain)], [asks, false]);
        asks
    });
    assert_eq!(asked.count(), 3);
    drop(chains::remove(chain));
    assert!(chains::ask_for_another(chain));
    drop(chains::remove(chain));
    assert!(!chains::ask_again(chain));
}
