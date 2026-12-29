use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::NonNull,
    sync::{
        Arc,
        atomic::Ordering::{Acquire, Relaxed, Release},
    },
    thread::sleep,
    time::{Duration, Instant},
};

use protocol::{Block, Extended, Picture, Status, VERSION};
use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LUID},
        Security::AllocateLocallyUniqueId,
        System::{
            Memory::{CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READWRITE, UnmapViewOfFile},
            Threading::{CreateEventW, SetEvent, WaitForSingleObject},
        },
    },
    core::{HSTRING, Owned, PCWSTR},
};

use crate::{Aim, Api, Error, Host, InputEvent, Result, WorldCopy};

pub(crate) struct Session {
    block: NonNull<Extended>,
    _mapping: Owned<HANDLE>,
    call: Owned<HANDLE>,
    events: Waker,
    surfaces: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct Game {
    pub api: Api,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub adapter: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct Counters {
    pub presents: u64,
    pub drawn: u64,
    pub cost_ns: u64,
    /// Since the last call.
    pub worst_ns: u64,
    pub shown: u32,
}

/// Ends the host's `wait_for_input`, from any thread.
#[derive(Clone)]
pub struct Waker(Arc<OwnedHandle>);

impl Waker {
    pub fn wake(&self) {
        // SAFETY: open while the waker lives.
        let _ = unsafe { SetEvent(self.handle()) };
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }
}

/// Host controls and samples for the renderer's optional timing stream.
pub struct Timings<'a>(&'a Session);

impl Timings<'_> {
    /// Zero stops recording.
    pub fn select(&self, phase: u8) {
        self.0.block().timings.select(phase);
    }

    pub fn drain(&self) -> impl Iterator<Item = crate::Sample> {
        self.0.block().timings.drain()
    }

    pub fn pop(&self) -> Option<crate::Sample> {
        self.0.block().timings.pop()
    }

    pub fn lost(&self) -> u32 {
        self.0.block().timings.lost()
    }
}

impl Session {
    pub fn new(pid: u32, renderer: &str) -> Result<Self> {
        if pid == 0 || renderer.is_empty() || renderer.contains(['/', '\\', '\0']) {
            return Err("expected a nonzero PID and renderer basename".into());
        }
        let mut id = LUID::default();
        // SAFETY: the mapping is fresh, Extended-sized and zeroed. No fallible setup between mapping the view and owning it.
        let session = unsafe {
            AllocateLocallyUniqueId(&mut id)?;
            let name = HSTRING::from(protocol::block_name(pid));
            let mapping =
                Owned::new(CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, size_of::<Extended>() as u32, &name)?);
            if GetLastError() == ERROR_ALREADY_EXISTS {
                return Err(Error::Busy.into());
            }
            let call = Owned::new(CreateEventW(None, false, false, &HSTRING::from(protocol::attach_name(pid, renderer)))?);
            let events = CreateEventW(None, false, false, &HSTRING::from(protocol::input_name(pid)))?;
            let events = Waker(Arc::new(OwnedHandle::from_raw_handle(events.0)));
            let view = MapViewOfFile(*mapping, FILE_MAP_ALL_ACCESS, 0, 0, size_of::<Extended>());
            let block = NonNull::new(view.Value.cast()).ok_or_else(windows::core::Error::from_thread)?;
            Self { block, _mapping: mapping, call, events, surfaces: 0 }
        };
        let block = session.block();
        block.session.store((id.HighPart as u64) << 32 | u64::from(id.LowPart), Relaxed);
        block.features.store(Block::OFFERS_PICKS, Relaxed);
        block.header.host_pid.store(std::process::id(), Relaxed);
        Ok(session)
    }

    pub fn start(&self) -> Result<()> {
        self.block().header.version.store(VERSION, Release);
        self.wake()
    }

    fn shared(&self) -> &Extended {
        // SAFETY: mapped until drop. Only atomic fields are shared with the renderer.
        unsafe { self.block.as_ref() }
    }

    pub fn block(&self) -> &Block {
        &self.shared().block
    }

    pub fn target(&self) -> Result<(Api, u64)> {
        let block = self.block();
        let api = Api::from_id(block.api.load(Acquire)).ok_or("no frame")?;
        Ok((api, block.adapter.load(Relaxed)))
    }

    pub fn generation(&self) -> u64 {
        self.block().generation.load(Acquire)
    }

    pub fn next_surface(&mut self) -> Result<u32> {
        if !Picture::valid_number(self.surfaces + 1) {
            return Err("no more surface numbers".into());
        }
        self.surfaces += 1;
        Ok(self.surfaces)
    }

    fn wake(&self) -> Result<()> {
        // SAFETY: the session owns the event.
        unsafe { SetEvent(*self.call)? };
        Ok(())
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let block = self.session.block();
        block.input.wanted.store(0, Release);
        block.picture.hide();
        block.atlas.hide();
        block.world.write(&WorldCopy::default());
        block.header.version.store(0, Release);
        let _ = self.session.wake();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: ours and unused after this point.
        let _ = unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.block.as_ptr().cast() }) };
    }
}

impl Host {
    /// Nonblocking readiness check. `None` means the renderer hasn't reported a frame yet.
    pub fn game(&self) -> Result<Option<Game>> {
        let block = self.session.block();
        match block.header.status.load(Acquire) {
            status if status == Status::Ready as u32 => {
                let (api, adapter) = self.session.target()?;
                let (width, height) = self.size();
                Ok(Some(Game { api, adapter, width, height, format: block.format.load(Relaxed) }))
            }
            status if status == Status::Failed as u32 => Err(self.note().into()),
            status if status == Status::Version as u32 => Err(Error::Version(self.note()).into()),
            _ => Ok(None),
        }
    }

    pub fn wait_until_ready(&self, limit: Duration) -> Result<Game> {
        let started = Instant::now();
        loop {
            if let Some(game) = self.game()? {
                return Ok(game);
            }
            let left = limit.saturating_sub(started.elapsed());
            if left.is_zero() {
                let block = self.session.block();
                let status = block.header.status.load(Acquire);
                return Err(format!("no frame: status {status}, {} presents, {}", block.presents.load(Relaxed), self.note()).into());
            }
            sleep(left.min(Duration::from_millis(20)));
        }
    }

    pub fn api(&self) -> Option<Api> {
        Api::from_id(self.session.block().api.load(Acquire))
    }

    pub fn size(&self) -> (u32, u32) {
        let block = self.session.block();
        (block.width.load(Relaxed), block.height.load(Relaxed))
    }

    pub fn generation(&self) -> u64 {
        self.session.generation()
    }

    /// Show the whole UI at this render-target pixel, replacing any region list.
    pub fn place(&self, x: i32, y: i32) {
        self.session.block().layout.place(x, y);
    }

    /// Place up to [`crate::MAX_REGIONS`] parts of the UI, back to front. Returns the layout revision for [`crate::Sample`].
    /// An empty list hides the UI without cancelling writes. A different picture size stays hidden.
    /// Set before the first upload. To change packing, `hide`, set the new list, then publish again.
    pub fn regions(&self, size: (u32, u32), regions: &[crate::Region]) -> Result<u32> {
        Ok(self.session.block().layout.regions(size, regions)?)
    }

    pub fn counters(&self) -> Counters {
        let block = self.session.block();
        Counters {
            drawn: block.drawn.load(Acquire),
            presents: block.presents.load(Relaxed),
            cost_ns: block.cost_ns.load(Relaxed),
            worst_ns: block.worst_ns.swap(0, Relaxed),
            shown: block.shown.load(Relaxed),
        }
    }

    pub fn note(&self) -> String {
        self.session.block().header.note.read()
    }

    pub fn timings(&self) -> Timings<'_> {
        Timings(&self.session)
    }

    /// Marks on points of the game's world. Needs a frame, and a renderer built with the feature `world`.
    pub fn show(&self, world: &WorldCopy) -> Result<()> {
        self.session.target()?;
        let block = self.session.block();
        if block.features.load(Relaxed) & Block::WORLD == 0 {
            return Err(Error::Unsupported("the renderer draws no marks: build overlay-dll with the feature world".into()).into());
        }
        block.world.write(world);
        Ok(())
    }

    /// Asks for the point of the world under a pixel of the frame, from the top left. A new question replaces the one before.
    /// `show` must have given the camera, with no lag.
    pub fn pick(&self, [x, y]: [u32; 2]) -> Result<()> {
        let frame = self.deep()?;
        if x >= frame.width || y >= frame.height {
            return Err("pixel outside the frame".into());
        }
        self.session.shared().picks.ask([x.try_into()?, y.try_into()?]).ok_or_else(|| "no more pick numbers".into())
    }

    /// Shows a ring that lies on what a pixel of the frame shows, until `None`: where `pick` finds a point, it lies there. It needs the
    /// same, and parts of the atlas.
    pub fn aim(&self, aim: Option<Aim>) -> Result<()> {
        if aim.is_some() {
            self.deep()?;
        }
        self.session.shared().aiming.write(aim);
        Ok(())
    }

    /// The frame, when the DLL can read its depth.
    fn deep(&self) -> Result<Game> {
        let frame = self.game()?.ok_or("no frame")?;
        if !matches!(frame.api, Api::D3D11 | Api::D3D12 | Api::Vulkan) || self.session.block().features.load(Relaxed) & Block::DEPTH == 0 {
            return Err(Error::Unsupported("picking needs D3D11, D3D12 or Vulkan and overlay-dll built with depth".into()).into());
        }
        Ok(frame)
    }

    /// The latest request's result, or `None` until answered. A paused game may not present again.
    pub fn picked(&self) -> Option<crate::Pick> {
        self.session.shared().picks.result()
    }

    pub fn take_input(&self, take: bool) -> Result<()> {
        self.take_devices(take, false)
    }

    pub fn take_devices(&self, take: bool, pads: bool) -> Result<()> {
        let flags = protocol::Input::KEYS | if pads { protocol::Input::PADS } else { 0 };
        self.want(|wanted| protocol::Input::hiding(if take { flags } else { 0 }, protocol::Input::hidden(wanted)))
    }

    /// Keeps a mouse button, by its virtual key, out of the game's raw input until 0: a low-level hook of the host's, which takes its
    /// messages, cannot.
    pub fn hide_button(&self, button: u8) -> Result<()> {
        self.want(|wanted| protocol::Input::hiding(wanted, button))
    }

    fn want(&self, wish: impl Fn(u32) -> u32) -> Result<()> {
        let wanted = &self.session.block().input.wanted;
        wanted.store(wish(wanted.load(Relaxed)), Release);
        self.session.wake()
    }

    pub fn has_input(&self) -> bool {
        self.session.block().input.taken.load(Acquire) != 0
    }

    /// At least once a second while input is taken.
    pub fn beat(&self) {
        self.session.block().input.beat.fetch_add(1, Relaxed);
    }

    /// `IDC_*`
    pub fn cursor(&self, shape: PCWSTR) -> Result<()> {
        let shape = shape.0 as usize as u32;
        if self.session.block().input.cursor.swap(shape, Relaxed) == shape { Ok(()) } else { self.session.wake() }
    }

    pub fn waker(&self) -> Waker {
        self.session.events.clone()
    }

    /// Returns early on input, taken or given back, a `Waker`, another renderer or frame size, or a failure of the renderer. Take all of `input`
    /// first: several events may be one wake.
    pub fn wait_for_input(&self, limit: Duration) {
        let millis = limit.as_millis().min(u128::from(u32::MAX - 1)) as u32;
        // SAFETY: the session owns the event.
        unsafe { WaitForSingleObject(self.session.events.handle(), millis) };
    }

    pub fn input(&self) -> Option<InputEvent> {
        self.session.block().input.pop()
    }
}
