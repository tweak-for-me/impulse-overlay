//! A signalled fence does not make vkFreeMemory cheap. At most one set leaves the renderer at a time.

use std::{
    sync::{
        Arc,
        atomic::{
            AtomicBool,
            Ordering::{Acquire, Release},
        },
        mpsc::{SyncSender, TrySendError, sync_channel},
    },
    thread::{Builder, JoinHandle},
};

pub(super) struct Retirement<T> {
    send: SyncSender<T>,
    busy: Arc<AtomicBool>,
    worker: JoinHandle<()>,
}

impl<T: Send + 'static> Retirement<T> {
    pub fn start() -> Option<Self> {
        let (send, receive) = sync_channel(1);
        let busy = Arc::new(AtomicBool::new(false));
        let pending = busy.clone();
        let worker = Builder::new()
            .spawn(move || {
                for textures in receive {
                    // Give Present a head start: some drivers serialize it with vkFreeMemory.
                    std::thread::sleep(std::time::Duration::from_millis(1));
                    drop(textures);
                    pending.store(false, Release);
                }
            })
            .ok()?;
        Some(Self { send, busy, worker })
    }

    pub fn busy(&self) -> bool {
        self.busy.load(Acquire)
    }

    pub fn retire(&mut self, textures: T) -> Option<T> {
        if self.busy() {
            return Some(textures);
        }
        self.busy.store(true, Release);
        match self.send.try_send(textures) {
            Ok(()) => None,
            Err(TrySendError::Full(textures) | TrySendError::Disconnected(textures)) => {
                self.busy.store(false, Release);
                Some(textures)
            }
        }
    }

    pub fn stop(self) {
        drop(self.send);
        let _ = self.worker.join();
    }
}

#[test]
fn a_slow_free_refuses_another_set_and_finishes_before_shutdown_returns() {
    use std::{sync::mpsc::channel, time::Duration};
    struct Gate(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);
    impl Drop for Gate {
        fn drop(&mut self) {
            let _ = self.0.send(());
            let _ = self.1.recv_timeout(Duration::from_secs(2));
            let _ = self.0.send(());
        }
    }
    let mut retirement = Retirement::start().expect("no worker");
    let (send, gate) = channel();
    let (notify, events) = channel();
    assert!(retirement.retire(Gate(notify.clone(), gate)).is_none());
    events.recv_timeout(Duration::from_secs(1)).expect("drop not started");
    let refused = retirement.retire(Gate(notify, channel().1));
    assert!(refused.is_some() && retirement.busy());
    assert!(events.try_recv().is_err());
    send.send(()).expect("worker already stopped");
    retirement.stop();
    events.try_recv().expect("shutdown returned before drop finished");
}
