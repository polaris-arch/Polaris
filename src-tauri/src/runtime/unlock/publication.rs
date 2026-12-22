//! One local FIFO for already-admitted detector publications. The host owns
//! the consumer/executor; this queue owns only attachment and final close.
use std::sync::Mutex;
use tokio::{sync::mpsc, task::AbortHandle};

pub(super) struct PublicationQueue<T>(Mutex<QueueState<T>>);

struct QueueState<T> {
    sender: Option<mpsc::UnboundedSender<T>>,
    task: Option<AbortHandle>,
    closed: bool,
}

impl<T> Default for PublicationQueue<T> {
    fn default() -> Self {
        Self(Mutex::new(QueueState {
            sender: None,
            task: None,
            closed: false,
        }))
    }
}

impl<T> PublicationQueue<T> {
    /// Start exactly one consumer under the owner lock. The host callback may
    /// only enqueue the receiver task; it must not reenter the owner or block.
    pub(super) fn attach(
        &self,
        spawn: impl FnOnce(mpsc::UnboundedReceiver<T>) -> AbortHandle,
    ) -> Option<mpsc::UnboundedSender<T>> {
        let mut queue = self.0.lock().ok()?;
        if queue.closed {
            return None;
        }
        if queue.sender.is_none() {
            let (sender, receiver) = mpsc::unbounded_channel();
            queue.task = Some(spawn(receiver));
            queue.sender = Some(sender);
        }
        queue.sender.clone()
    }

    /// Final app exit only. Ordinary invalidation is ordered within the FIFO.
    pub(super) fn close(&self) {
        if let Ok(mut queue) = self.0.lock() {
            queue.closed = true;
            queue.sender.take();
            if let Some(task) = queue.task.take() {
                task.abort();
            }
        }
    }
}
