//! The queue a swap chain presents a buffer from: a list for the buffer on any other costs the game its device. DXGI has no call for
//! it, and the game may give new ones with `ResizeBuffers1`, but the swap chain holds a pointer for each buffer: the place is found
//! on a swap chain of our own, and holds for every other from the same dxgi.dll.

use std::{ffi::c_void, sync::Mutex};

use windows::{
    Win32::{
        Foundation::E_FAIL,
        Graphics::{
            Direct3D12::ID3D12CommandQueue,
            Dxgi::{Common::DXGI_FORMAT_UNKNOWN, DXGI_MAX_SWAP_CHAIN_BUFFERS, DXGI_SWAP_CHAIN_FLAG, IDXGISwapChain1, IDXGISwapChain3},
        },
    },
    core::{Error, Interface, Result},
};

use crate::process::{
    library::class_module,
    memory::{Reader, read, words},
    probe::{d3d12_chain, d3d12_queue},
};

#[derive(Clone, Copy)]
struct Place {
    /// Of the first buffer's queue, the others follow.
    offset: usize,
    /// Of a queue: what lies at `offset` elsewhere is one only with the same.
    vtable: usize,
}

static PLACE: Mutex<Option<Place>> = Mutex::new(None);

pub(super) struct Queues {
    place: Place,
    /// For each buffer: of its place in the swap chain and of its queue.
    readers: [[Reader; 2]; DXGI_MAX_SWAP_CHAIN_BUFFERS as usize],
}

impl Queues {
    /// Renderer construction only: the driver can stall during discovery.
    pub fn new() -> Result<Self> {
        let mut known = PLACE.lock().map_err(|_| Error::empty())?;
        if known.is_none() {
            *known = Some(find()?.1);
        }
        Ok(Self { place: known.ok_or_else(Error::empty)?, readers: Default::default() })
    }

    pub fn of(&mut self, chain: &IDXGISwapChain3, buffer: u32) -> Result<ID3D12CommandQueue> {
        let Place { offset, vtable } = self.place;
        let [held, class] = self.readers.get_mut(buffer as usize).ok_or_else(Error::empty)?;
        let queue = held.read(chain.as_raw() as usize + offset + buffer as usize * size_of::<usize>());
        let queue = queue.filter(|&queue| class.read(queue) == Some(vtable));
        let queue = queue.ok_or_else(|| Error::new(E_FAIL, "no queue in the swap chain"))? as *mut c_void;
        // SAFETY: an object with a queue's vtable, which the swap chain keeps alive.
        unsafe { ID3D12CommandQueue::from_raw_borrowed(&queue) }.cloned().ok_or_else(Error::empty)
    }
}

fn find() -> Result<(IDXGISwapChain1, Place)> {
    const WORDS: usize = 512;
    let (chain, device) = d3d12_chain()?;
    let chain: IDXGISwapChain3 = chain.cast()?;
    let queues = [d3d12_queue(&device)?, d3d12_queue(&device)?];
    let given = [Some(queues[0].cast()?), Some(queues[1].cast()?)];
    // SAFETY: a mask and a queue for each of the two buffers.
    unsafe { chain.ResizeBuffers1(2, 8, 8, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0), [1; 2].as_ptr(), given.as_ptr())? };
    let (address, queues) = (chain.as_raw() as usize, queues.map(|queue| queue.as_raw() as usize));
    let held: Vec<usize> = words(address, WORDS).collect();
    match (held.windows(2).position(|pair| pair == queues), read(queues[0])) {
        (Some(index), Some(vtable)) => Ok((chain.cast()?, Place { offset: index * size_of::<usize>(), vtable })),
        _ => {
            let of = |object| class_module(object).unwrap_or_default();
            Err(Error::new(E_FAIL, format!("a swap chain of {} does not hold its queues of {}", of(address), of(queues[0]))))
        }
    }
}

#[test]
fn pending_discovery_skips_a_frame_and_never_locks_a_ready_renderer() -> Result<()> {
    use crate::{
        draw::{Renderer, Scene, Target},
        process::probe::d3d11_chain,
    };
    use std::{
        sync::mpsc::channel,
        thread,
        time::{Duration, Instant},
    };
    use windows::Win32::Graphics::Dxgi::IDXGISwapChain;

    let _d3d11 = d3d11_chain()?;
    let chain: IDXGISwapChain = find()?.0.cast()?;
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
    let mut renderer = Renderer::new(&target)?;
    assert_eq!(renderer.home(&target)?.api, protocol::Api::D3D12);
    assert!(!renderer.ready()? && !renderer.draw(&target, &mut scene, &block)?);
    assert!(renderer.coming());
    release();
    let started = Instant::now();
    while !renderer.ready()? {
        assert!(started.elapsed() < limit);
        thread::yield_now();
    }
    let release = hold_cache();
    assert!(!renderer.draw(&target, &mut scene, &block)?);
    let Renderer::D3D12(ready) = &mut renderer else { panic!("wrong renderer") };
    let chain = chain.cast()?;
    let first = ready.queues.of(&chain, 0)?;
    let second = ready.queues.of(&chain, 1)?;
    release();
    assert_ne!(first, second);
    Ok(())
}
