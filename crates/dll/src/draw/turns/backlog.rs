//! Two D3D12 queues with independent completion gates. No swap chain or draw calls.

use windows::{
    Win32::{
        Foundation::{CloseHandle, E_FAIL, HANDLE, WAIT_OBJECT_0},
        Graphics::{Direct3D::D3D_FEATURE_LEVEL_11_0, Direct3D12::*},
        System::Threading::{CreateEventW, WaitForSingleObject},
    },
    core::Error,
};

use super::{tests::Mapped, *};

struct Queue {
    commands: ID3D12CommandQueue,
    gate: ID3D12Fence,
    done: ID3D12Fence,
    event: HANDLE,
}

impl Queue {
    fn new(device: &ID3D12Device) -> Result<Self> {
        // SAFETY: the queue is idle and all outputs are ours.
        unsafe {
            Ok(Self {
                commands: device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default())?,
                gate: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                done: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                event: CreateEventW(None, false, false, None)?,
            })
        }
    }

    fn submit(&self, turns: &mut Turns, turn: usize) -> Result<()> {
        // SAFETY: Drop opens the gate on early exit too.
        unsafe {
            self.commands.Wait(&self.gate, 1)?;
            self.commands.Signal(&self.done, turns.submit(turn))
        }
    }

    fn ready(&self, serial: u64) -> bool {
        // SAFETY: the fence belongs to this queue.
        let completed = unsafe { self.done.GetCompletedValue() };
        assert_ne!(completed, u64::MAX, "device removed");
        completed >= serial
    }

    fn finish(&self) -> Result<()> {
        // SAFETY: one submission per queue, with a private auto-reset event.
        unsafe {
            self.gate.Signal(1)?;
            self.done.SetEventOnCompletion(1, self.event)?;
            if WaitForSingleObject(self.event, 5000) != WAIT_OBJECT_0 || !self.ready(1) {
                return Err(Error::new(E_FAIL, "a queue did not finish in time"));
            }
        }
        Ok(())
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        // SAFETY: no buffers are in flight, only a wait and a signal.
        unsafe {
            let _ = self.gate.Signal(1);
            let _ = CloseHandle(self.event);
        }
    }
}

fn device() -> Result<ID3D12Device> {
    let mut device = None;
    // SAFETY: local output on the same default adapter as the stand-in.
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device)? };
    device.ok_or_else(Error::empty)
}

struct Fixture {
    mapped: Mapped,
    block: protocol::Block,
    batch: Batch,
}

impl Fixture {
    fn new(tag: u64) -> Result<Self> {
        let session = u64::from(std::process::id()) << 32 | tag;
        // SAFETY: zero is the initial state of the protocol.
        let block: protocol::Block = unsafe { std::mem::zeroed() };
        let batch = Batch { session, layer: 0, surface: 1, size: (8, 8), slot: 0, first: 0, count: 1 };
        let fixture = Self { mapped: Mapped::new(session, 1)?, block, batch };
        assert!(fixture.paint(1)?);
        Ok(fixture)
    }

    fn paint(&self, revision: u64) -> Result<bool> {
        self.mapped.view.paint(0, revision, 0, || Ok::<_, Error>(()))
    }

    fn pass(&self, turns: &mut Turns, visible: bool, ready: impl FnMut(usize, u64) -> bool) -> Result<bool> {
        let mut scene = Scene::default();
        if visible {
            self.block.picture.show(protocol::Picture::new(protocol::Api::D3D12, self.batch.surface, 8, 8));
            scene.batches.push(self.batch);
        } else {
            self.block.picture.hide();
        }
        turns.acquire(&mut scene, &self.block, ready)?;
        Ok(!scene.batches.is_empty())
    }
}

#[test]
fn a_hidden_slot_waits_for_both_queues_in_either_order() -> Result<()> {
    let device = device()?;
    for [first, second] in [[0, 1], [1, 0]] {
        let (fixture, mut turns) = (Fixture::new(100)?, Turns::default());
        let queues = [Queue::new(&device)?, Queue::new(&device)?];
        let ready = |turn: usize, serial| queues[turn].ready(serial);
        for (turn, queue) in queues.iter().enumerate() {
            assert!(fixture.pass(&mut turns, true, |_, _| panic!("same picture"))?);
            queue.submit(&mut turns, turn)?;
        }
        assert_eq!(turns.publication(), Some(protocol::Publication { surface: 1, revision: 1 }));
        assert!(!fixture.pass(&mut turns, false, ready)? && !fixture.paint(2)?);
        assert_eq!(turns.publication(), None);
        queues[first].finish()?;
        assert!(!queues[second].ready(1));
        assert!(!fixture.pass(&mut turns, false, ready)? && !fixture.paint(2)?);
        queues[second].finish()?;
        assert!(!fixture.pass(&mut turns, false, ready)? && fixture.paint(2)?);
    }
    Ok(())
}

#[test]
fn a_slot_without_a_submit_returns_on_hide() -> Result<()> {
    let (fixture, mut turns) = (Fixture::new(200)?, Turns::default());
    assert!(fixture.pass(&mut turns, true, |_, _| panic!("nothing submitted"))?);
    assert!(!fixture.paint(2)?);
    assert!(!fixture.pass(&mut turns, false, |_, _| panic!("no fence to ask"))?);
    assert!(fixture.paint(2)?);
    Ok(())
}

#[test]
fn rejecting_an_import_blocks_only_that_surface() -> Result<()> {
    let (mut fixture, mut turns) = (Fixture::new(400)?, Turns::default());
    let idle = |_, _| panic!("nothing submitted");
    assert!(fixture.pass(&mut turns, true, idle)?);
    let replacement = Batch { surface: 2, ..fixture.batch };
    let failed = || Err::<(), _>(Error::empty());
    assert!(turns.reads.import(&fixture.block, &replacement, failed(), || panic!("stale name"))?.is_none());
    assert!(turns.reads.import(&fixture.block, &fixture.batch, failed(), failed).is_err());
    assert!(!fixture.mapped.view.failed());
    assert!(turns.reads.import(&fixture.block, &fixture.batch, failed(), || Ok(()))?.is_none());
    assert!(fixture.mapped.view.failed());
    assert!(!fixture.pass(&mut turns, true, idle)?);
    assert!(fixture.paint(2)?);
    let fresh = Mapped::new(fixture.batch.session, 2)?;
    assert!(fresh.view.paint(0, 1, 0, || Ok::<_, Error>(()))?);
    fixture.batch = replacement;
    assert!(fixture.pass(&mut turns, true, idle)?);
    Ok(())
}

#[test]
fn a_restart_cannot_release_an_abandoned_ticket() -> Result<()> {
    let (fixture, mut turns) = (Fixture::new(300)?, Turns::default());
    let queue = Queue::new(&device()?)?;
    assert!(fixture.pass(&mut turns, true, |_, _| panic!("nothing submitted"))?);
    queue.submit(&mut turns, 0)?;
    drop(turns);
    let mut restarted = Turns::default();
    assert!(!fixture.pass(&mut restarted, true, |_, _| panic!("nothing held"))?);
    assert!(!fixture.paint(2)?);
    let fresh = Fixture::new(301)?;
    let mut new_session = Turns::default();
    assert!(fresh.pass(&mut new_session, true, |_, _| panic!("nothing held"))?);
    queue.finish()?;
    assert!(!fixture.paint(2)? && !fresh.paint(2)?);
    Ok(())
}
