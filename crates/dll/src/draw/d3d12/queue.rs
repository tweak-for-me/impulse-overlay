//! The queue a swap chain presents a buffer from: a list for the buffer on any other costs the game its device. DXGI has no call for
//! it, and the game may give new ones with `ResizeBuffers1`, but the swap chain holds a pointer for each buffer: the place is found
//! on a swap chain of our own, and holds for every other from the same dxgi.dll, whatever its GPU.

use std::{ffi::c_void, sync::Mutex};

use windows::{
    Win32::Graphics::{
        Direct3D12::{ID3D12CommandQueue, ID3D12Device},
        Dxgi::{DXGI_MAX_SWAP_CHAIN_BUFFERS, IDXGISwapChain3},
    },
    core::Interface,
};

use crate::{
    error::{Error, Result},
    process::{
        library::{class_module, wine},
        memory::{Reader, read, words},
        probe::{BUFFERS, d3d12_chain, d3d12_queue},
    },
};

#[derive(Clone, Copy)]
struct Place {
    /// Of the first buffer's queue.
    offset: usize,
    /// To the next buffer's. Under Wine they have one for all.
    step: usize,
}

static PLACE: Mutex<Option<Place>> = Mutex::new(None);

pub(super) struct Queues {
    place: Place,
    /// Of a queue: what lies at `place` is one only with the same.
    vtable: usize,
    /// For each buffer: of its place in the swap chain and of its queue.
    readers: [[Reader; 2]; DXGI_MAX_SWAP_CHAIN_BUFFERS as usize],
}

impl Queues {
    /// Renderer construction only: the driver can stall during discovery.
    pub fn new(device: &ID3D12Device) -> Result<Self> {
        let mut known = PLACE.lock().map_err(|_| Error::empty())?;
        if known.is_none() {
            *known = Some(find()?);
        }
        Ok(Self { place: known.ok_or_else(Error::empty)?, vtable: vtable(device)?, readers: Default::default() })
    }

    pub fn of(&mut self, chain: &IDXGISwapChain3, buffer: u32) -> Result<ID3D12CommandQueue> {
        let Place { offset, step } = self.place;
        let [held, class] = self.readers.get_mut(buffer as usize).ok_or_else(Error::empty)?;
        let queue = held.read(chain.as_raw() as usize + offset + buffer as usize * step);
        let queue = queue.filter(|&queue| class.read(queue) == Some(self.vtable));
        let queue = queue.ok_or_else(|| Error::new("no queue in the swap chain"))? as *mut c_void;
        // SAFETY: an object with a queue's vtable, which the swap chain keeps alive.
        unsafe { ID3D12CommandQueue::from_raw_borrowed(&queue) }.cloned().ok_or_else(Error::empty)
    }
}

/// By a queue of the device's own: a game may bring a D3D12 of its own beside the system's.
fn vtable(device: &ID3D12Device) -> Result<usize> {
    read(d3d12_queue(device)?.as_raw() as usize).ok_or_else(Error::empty)
}

fn find() -> Result<Place> {
    const WORDS: usize = 512;
    const WORD: usize = size_of::<usize>();
    let (chain, own) = d3d12_chain()?;
    let address = chain.as_raw() as usize;
    let held: Vec<usize> = words(address, WORDS).collect();
    let (first, step) = if wine() {
        (held.iter().position(|&queue| queue == own.as_raw() as usize), 0)
    } else {
        // Its device and queues are D3D12's own, while ReShade gives us wrappers of them.
        // SAFETY: a live swap chain.
        let class = vtable(&unsafe { chain.GetDevice()? })?;
        // One pointer for each buffer and no more: with another beside them the first is anyone's guess.
        let alone = |&first: &usize| {
            let queue = held[first];
            held[first..first + BUFFERS] == [queue; BUFFERS] && held.get(first + BUFFERS) != Some(&queue) && read(queue) == Some(class)
        };
        ((0..held.len().saturating_sub(BUFFERS)).find(alone), WORD)
    };
    let place = first.map(|first| Place { offset: first * WORD, step });
    place.ok_or_else(|| Error::new(format!("a swap chain of {} does not hold its queues", class_module(address).unwrap_or_default())))
}

#[test]
fn pending_discovery_skips_a_frame_and_never_locks_a_ready_renderer() -> Result<()> {
    use crate::{
        draw::{Renderer, Scene, Target},
        process::probe::{d3d11_chain, d3d12_game, d3d12_queue, small_chain},
    };
    use std::{
        sync::mpsc::channel,
        thread,
        time::{Duration, Instant},
    };
    use windows::Win32::Graphics::Dxgi::{Common::DXGI_FORMAT_UNKNOWN, IDXGISwapChain};

    let _d3d11 = d3d11_chain()?;
    // The place is found on WARP and has to hold on the GPU.
    let device = d3d12_game()?;
    let queues = [d3d12_queue(&device)?, d3d12_queue(&device)?];
    let chain: IDXGISwapChain3 = small_chain(&queues[0].cast()?)?.cast()?;
    let given = [Some(queues[0].cast()?), Some(queues[1].cast()?)];
    // SAFETY: a mask and a queue for each of the two buffers.
    unsafe { chain.ResizeBuffers1(2, 8, 8, DXGI_FORMAT_UNKNOWN, Default::default(), [1; 2].as_ptr(), given.as_ptr())? };
    let chain: IDXGISwapChain = chain.cast()?;
    // SAFETY: a live composition swap chain.
    let target = Target::Dxgi(&chain, unsafe { chain.GetDesc()? }, Default::default());
    let limit = Duration::from_secs(5);
    let hold_cache = || {
        let (held, locked) = channel();
        let (release, gate) = channel();
        let controller = thread::spawn(move || {
            let Ok(_guard) = PLACE.lock() else { return false };
            held.send(()).is_ok() && gate.recv_timeout(limit).is_ok()
        });
        assert!(locked.recv_timeout(limit).is_ok());
        move || assert!(release.send(()).is_ok() && matches!(controller.join(), Ok(true)))
    };
    // SAFETY: zero initializes the shared block.
    let block: protocol::Block = unsafe { std::mem::zeroed() };
    let mut scene = Scene::default();
    let release = hold_cache();
    let _bootstrap = d3d12_chain()?;
    let shader = std::sync::Arc::new(crate::draw::body::sample()?);
    let mut renderer = Renderer::new(&target, Some(&shader))?;
    assert_eq!(renderer.home(&target)?.api, protocol::Api::D3D12);
    assert!(!renderer.ready()? && !renderer.draw(&target, &mut scene, &block)?);
    assert!(renderer.coming());
    release();
    let started = Instant::now();
    while !renderer.ready()? {
        assert!(started.elapsed() < limit);
        thread::yield_now();
    }
    assert_eq!(renderer.bodiless(), None);
    let release = hold_cache();
    assert!(!renderer.draw(&target, &mut scene, &block)?);
    let Renderer::D3D12(ready) = &mut renderer else { panic!("wrong renderer") };
    let chain = chain.cast()?;
    let found = [ready.queues.of(&chain, 0)?, ready.queues.of(&chain, 1)?];
    release();
    assert_eq!(found, queues);
    Ok(())
}
