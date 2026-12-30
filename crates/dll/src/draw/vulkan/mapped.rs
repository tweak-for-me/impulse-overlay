//! A buffer the CPU writes or reads, mapped for good.

use std::sync::Arc;

use ash::{Device, vk};

use crate::{
    error::Result,
    process::driver::{Gpu, error},
};

/// Unused by the GPU when it goes.
pub struct Mapped<T> {
    device: Arc<Device>,
    pub buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    pub at: *mut T,
}

impl<T> Mapped<T> {
    /// For `count` of them, in memory that is `better` too where there is such.
    pub fn new(
        device: &Arc<Device>,
        gpu: &Gpu,
        count: usize,
        usage: vk::BufferUsageFlags,
        better: vk::MemoryPropertyFlags,
    ) -> Result<Self> {
        // Whatever fails, what was made goes with it.
        let mut made =
            Self { device: device.clone(), buffer: vk::Buffer::null(), memory: vk::DeviceMemory::null(), at: std::ptr::null_mut() };
        // SAFETY: a live device; every description lives through its call.
        unsafe {
            let desc = vk::BufferCreateInfo::default().size((count * size_of::<T>()) as u64).usage(usage);
            made.buffer = device.create_buffer(&desc, None).map_err(error)?;
            let needs = device.get_buffer_memory_requirements(made.buffer);
            let mapped = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let best = gpu.memory_type(needs.memory_type_bits, mapped | better);
            let kind = best.or_else(|_| gpu.memory_type(needs.memory_type_bits, mapped))?;
            let desc = vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(kind);
            made.memory = device.allocate_memory(&desc, None).map_err(error)?;
            device.bind_buffer_memory(made.buffer, made.memory, 0).map_err(error)?;
            made.at = device.map_memory(made.memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()).map_err(error)?.cast();
        }
        Ok(made)
    }
}

impl<T> Drop for Mapped<T> {
    fn drop(&mut self) {
        // SAFETY: ours, unused by now; null is allowed.
        unsafe {
            self.device.destroy_buffer(self.buffer, None);
            self.device.free_memory(self.memory, None);
        }
    }
}
