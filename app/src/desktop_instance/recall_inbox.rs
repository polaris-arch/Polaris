//! Bounded wake admission for the installed process. The window is a consumer.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, SyncSender, TrySendError},
};

pub(crate) struct RecallInbox {
    sender: SyncSender<()>,
    accepting: AtomicBool,
}

impl RecallInbox {
    pub(crate) fn new() -> (Self, Receiver<()>) {
        let (sender, receiver) = mpsc::sync_channel(1);
        (
            Self {
                sender,
                accepting: AtomicBool::new(true),
            },
            receiver,
        )
    }

    /// Full is an acknowledgement of the already-pending wake.
    pub(crate) fn offer(&self) -> bool {
        self.accepting.load(Ordering::Acquire)
            && !matches!(self.sender.try_send(()), Err(TrySendError::Disconnected(_)))
    }

    pub(crate) fn stop(&self) {
        self.accepting.store(false, Ordering::Release);
    }
}
