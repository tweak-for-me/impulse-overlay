//! The drivers in the game. Hooked and called themselves, below the loader and every layer: a game that runs already gets us too.

use std::{
    ffi::{CStr, c_char, c_void},
    mem::transmute,
    ptr::null,
};

use ash::{
    Device, Instance, khr,
    vk::{self, Handle},
};
use windows::{
    Win32::{
        Foundation::HMODULE,
        System::{LibraryLoader::GetProcAddress, ProcessStatus::K32EnumProcessModules, Threading::GetCurrentProcess},
    },
    core::s,
};

use super::library;
use crate::error::{Error, Result};

type GetInstanceFunction = unsafe extern "system" fn(vk::Instance, *const c_char) -> vk::PFN_vkVoidFunction;

pub struct Driver {
    device_function: vk::PFN_vkGetDeviceProcAddr,
    pub gpu: Gpu,
}

/// The driver's first one. Which of several a device is of, no one tells.
pub struct Gpu {
    pub luid: u64,
    pub families: Vec<vk::QueueFamilyProperties>,
    pub memory: vk::PhysicalDeviceMemoryProperties,
    pub d3d12: Option<vk::Extent3D>,
}

/// What a game's device calls for its swap chains.
pub struct Targets {
    pub present: *mut c_void,
    pub acquire: *mut c_void,
    /// Null in a driver before 1.1.
    pub acquire2: *mut c_void,
    pub create_chain: *mut c_void,
    pub destroy_chain: *mut c_void,
    pub destroy_device: *mut c_void,
    pub surfaces: Option<(*mut c_void, *mut c_void)>,
}

/// Every loaded library that says it is a Vulkan driver.
pub fn loaded() -> Vec<HMODULE> {
    let (mut modules, mut size) = ([HMODULE::default(); 1024], 0);
    // SAFETY: the size is the array's; a library that is being unloaded only loses its functions.
    unsafe {
        if !K32EnumProcessModules(GetCurrentProcess(), modules.as_mut_ptr(), size_of_val(&modules) as u32, &mut size).as_bool() {
            return Vec::new();
        }
        let count = (size as usize / size_of::<HMODULE>()).min(modules.len());
        modules[..count].iter().copied().filter(|&module| GetProcAddress(module, s!("vk_icdGetInstanceProcAddr")).is_some()).collect()
    }
}

impl Driver {
    /// Looks at a device of our own: the functions of one device are those of all.
    pub fn new(module: HMODULE) -> Result<(Self, Targets)> {
        // The game may let go of its last instance, and the loader then of the driver.
        library::pin(module.0 as usize);
        // SAFETY: the loader's own way in, which gives functions of the types their names say; what is made here is ours.
        unsafe {
            let get: GetInstanceFunction =
                transmute(GetProcAddress(module, s!("vk_icdGetInstanceProcAddr")).ok_or_else(Error::from_thread)?);
            let look = |instance, name: &CStr| get(instance, name.as_ptr()).map_or(null(), |function| function as *const c_void);
            let create = look(vk::Instance::null(), c"vkCreateInstance");
            if create.is_null() {
                return Err(Error::new("no vkCreateInstance"));
            }
            let create: vk::PFN_vkCreateInstance = transmute(create);
            let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_1);
            let mut handle = vk::Instance::null();
            let extensions = [khr::surface::NAME.as_ptr(), khr::win32_surface::NAME.as_ptr()];
            let desc = vk::InstanceCreateInfo::default().application_info(&app).enabled_extension_names(&extensions);
            let result = create(&desc, null(), &mut handle);
            let win32 = result != vk::Result::ERROR_EXTENSION_NOT_PRESENT;
            if win32 {
                result.result().map_err(error)?;
            } else {
                create(&desc.enabled_extension_names(&extensions[..1]), null(), &mut handle).result().map_err(error)?;
            }
            let instance = Instance::load_with(|name| look(handle, name), handle);
            let mut made = Self::look(&instance);
            if win32 && let Ok((_, targets)) = &mut made {
                let make = look(handle, c"vkCreateWin32SurfaceKHR");
                let destroy = look(handle, c"vkDestroySurfaceKHR");
                if !make.is_null() && !destroy.is_null() {
                    targets.surfaces = Some((make.cast_mut(), destroy.cast_mut()));
                }
            }
            instance.destroy_instance(None);
            made
        }
    }

    unsafe fn look(instance: &Instance) -> Result<(Self, Targets)> {
        // SAFETY: a live instance; the device is ours and goes at the end.
        unsafe {
            let physical = instance.enumerate_physical_devices().map_err(error)?;
            let physical = *physical.first().ok_or_else(|| Error::new("no GPU"))?;
            let mut id = vk::PhysicalDeviceIDProperties::default();
            instance.get_physical_device_properties2(physical, &mut vk::PhysicalDeviceProperties2::default().push_next(&mut id));
            let gpu = Gpu {
                luid: u64::from_le_bytes(id.device_luid),
                families: instance.get_physical_device_queue_family_properties(physical),
                memory: instance.get_physical_device_memory_properties(physical),
                d3d12: d3d12_import(instance, physical),
            };
            let queue = [vk::DeviceQueueCreateInfo::default().queue_priorities(&[1.])];
            let extensions = [khr::swapchain::NAME.as_ptr()];
            let desc = vk::DeviceCreateInfo::default().queue_create_infos(&queue).enabled_extension_names(&extensions);
            let device = instance.create_device(physical, &desc, None).map_err(error)?;
            let driver = Self { device_function: instance.fp_v1_0().get_device_proc_addr, gpu };
            let target = |name: &CStr| match driver.function(device.handle(), name) {
                function if function.is_null() => Err(Error::new(format!("no {}", name.to_string_lossy()))),
                function => Ok(function.cast_mut()),
            };
            let targets: Result<_> = (|| {
                Ok(Targets {
                    present: target(c"vkQueuePresentKHR")?,
                    acquire: target(c"vkAcquireNextImageKHR")?,
                    acquire2: driver.function(device.handle(), c"vkAcquireNextImage2KHR").cast_mut(),
                    create_chain: target(c"vkCreateSwapchainKHR")?,
                    destroy_chain: target(c"vkDestroySwapchainKHR")?,
                    destroy_device: target(c"vkDestroyDevice")?,
                    surfaces: None,
                })
            })();
            device.destroy_device(None);
            Ok((driver, targets?))
        }
    }

    pub fn images(&self, device: &Device, chain: vk::SwapchainKHR) -> Result<Vec<vk::Image>> {
        let functions = khr::swapchain::DeviceFn::load(|name| self.function(device.handle(), name));
        let mut count = 0;
        // SAFETY: a live swap chain of this device; the second call fills as many as the first counted.
        unsafe {
            let get = |count: &mut u32, images| (functions.get_swapchain_images_khr)(device.handle(), chain, count, images).result();
            get(&mut count, std::ptr::null_mut()).map_err(error)?;
            let mut images = vec![vk::Image::null(); count as usize];
            get(&mut count, images.as_mut_ptr()).map_err(error)?;
            Ok(images)
        }
    }

    /// Looks up this one function alone: all of them take Wine milliseconds of the game's frame.
    pub fn semaphore(&self, device: vk::Device) -> Result<vk::Semaphore> {
        let mut made = vk::Semaphore::null();
        // SAFETY: the game's device, alive as its swap chain is; the function has the type its name says.
        unsafe {
            let create: Option<vk::PFN_vkCreateSemaphore> = transmute(self.function(device, c"vkCreateSemaphore"));
            let create = create.ok_or_else(|| Error::new("no vkCreateSemaphore"))?;
            create(device, &vk::SemaphoreCreateInfo::default(), null(), &mut made).result().map_err(error)?;
        }
        Ok(made)
    }

    /// Those of a swap chain that is gone.
    pub fn destroy(&self, device: vk::Device, semaphores: impl ExactSizeIterator<Item = vk::Semaphore>) {
        if semaphores.len() > 0 {
            // SAFETY: as above; made on this device, and nothing presents with them any more.
            unsafe {
                let destroy: Option<vk::PFN_vkDestroySemaphore> = transmute(self.function(device, c"vkDestroySemaphore"));
                if let Some(destroy) = destroy {
                    semaphores.for_each(|semaphore| destroy(device, semaphore, null()));
                }
            }
        }
    }

    /// The driver's own functions for the game's device.
    pub fn device(&self, device: vk::Device) -> Device {
        // SAFETY: a live device of this driver.
        unsafe { Device::load_with(|name| self.function(device, name), device) }
    }

    /// Null when the driver has none.
    pub fn function(&self, device: vk::Device, name: &CStr) -> *const c_void {
        // SAFETY: a live device of this driver.
        unsafe { (self.device_function)(device, name.as_ptr()) }.map_or(null(), |function| function as *const c_void)
    }
}

fn d3d12_import(instance: &Instance, physical: vk::PhysicalDevice) -> Option<vk::Extent3D> {
    let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default().handle_type(vk::ExternalMemoryHandleTypeFlags::D3D12_RESOURCE);
    let info = vk::PhysicalDeviceImageFormatInfo2::default()
        .push_next(&mut external)
        .ty(vk::ImageType::TYPE_2D)
        .format(vk::Format::B8G8R8A8_UNORM)
        .tiling(vk::ImageTiling::OPTIMAL)
        .usage(vk::ImageUsageFlags::SAMPLED);
    let mut result = vk::ExternalImageFormatProperties::default();
    let mut properties = vk::ImageFormatProperties2::default().push_next(&mut result);
    // SAFETY: the instance owns this physical device and the output chain is local.
    unsafe { instance.get_physical_device_image_format_properties2(physical, &info, &mut properties) }.ok()?;
    let max = properties.image_format_properties.max_extent;
    result.external_memory_properties.external_memory_features.contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE).then_some(max)
}

impl Gpu {
    /// A family that draws, if `queue` is of one. Others are never asked for: the game may not have them.
    pub fn family_of(&self, device: &Device, queue: vk::Queue) -> Option<u32> {
        let draws = |family: &(u32, &vk::QueueFamilyProperties)| family.1.queue_flags.contains(vk::QueueFlags::GRAPHICS);
        (0..).zip(&self.families).filter(draws).find_map(|(index, family)| {
            // SAFETY: a live device.
            let is = |at| unsafe { device.get_device_queue(index, at) }.as_raw() == queue.as_raw();
            (0..family.queue_count).any(is).then_some(index)
        })
    }

    pub fn memory_type(&self, allowed: u32, wanted: vk::MemoryPropertyFlags) -> Result<u32> {
        (0..self.memory.memory_type_count)
            .find(|&index| allowed & 1 << index != 0 && self.memory.memory_types[index as usize].property_flags.contains(wanted))
            .ok_or_else(|| Error::new("no such memory"))
    }
}

pub fn error(result: vk::Result) -> Error {
    Error::new(format!("Vulkan: {result:?}"))
}
