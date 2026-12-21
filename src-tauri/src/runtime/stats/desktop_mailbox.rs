//! Latest-frame handoff from the status relay to one desktop UI attachment.
//! A window label is reusable; a lease ID is not. The relay never calls the
//! native engine or queues an unbounded number of frames from its worker thread.

use std::sync::Mutex;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct LeaseId(u64);

#[derive(Debug, Eq, PartialEq)]
pub(super) enum AttachError {
    Busy,
    Unavailable,
}

struct Active<T> {
    id: LeaseId,
    visible: bool,
    latest: Option<T>,
}

struct State<T> {
    last_id: u64,
    active: Option<Active<T>>,
}

pub(super) struct DesktopMailbox<T> {
    state: Mutex<State<T>>,
}

impl<T> Default for DesktopMailbox<T> {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                last_id: 0,
                active: None,
            }),
        }
    }
}

impl<T> DesktopMailbox<T> {
    /// Attach only after the engine has a ready listener. A new window starts hidden.
    pub(super) fn attach(&self) -> Result<LeaseId, AttachError> {
        let mut state = self.state.lock().map_err(|_| AttachError::Unavailable)?;
        if state.active.is_some() {
            return Err(AttachError::Busy);
        }
        let id = state
            .last_id
            .checked_add(1)
            .map(LeaseId)
            .ok_or(AttachError::Unavailable)?;
        state.last_id = id.0;
        state.active = Some(Active {
            id,
            visible: false,
            latest: None,
        });
        Ok(id)
    }

    /// Detach the exact lease. Late cleanup of a closed window is a no-op.
    pub(super) fn detach(&self, id: LeaseId) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if state.active.as_ref().is_some_and(|active| active.id == id) {
            state.active = None;
            true
        } else {
            false
        }
    }

    pub(super) fn set_visible(&self, id: LeaseId, visible: bool) -> bool {
        self.with_active(id, |active| {
            let changed = active.visible != visible;
            active.visible = visible;
            if !visible {
                active.latest = None;
            }
            changed
        })
        .unwrap_or(false)
    }

    pub(super) fn is_visible(&self, id: LeaseId) -> bool {
        self.with_active(id, |active| active.visible)
            .unwrap_or(false)
    }

    pub(super) fn publish(&self, id: LeaseId, value: T) -> bool {
        self.with_active(id, |active| {
            if active.visible {
                active.latest = Some(value);
            }
            active.visible
        })
        .unwrap_or(false)
    }

    pub(super) fn take_latest(&self, id: LeaseId) -> Option<T> {
        self.with_active(id, |active| active.latest.take())
            .flatten()
    }

    fn with_active<R>(&self, id: LeaseId, f: impl FnOnce(&mut Active<T>) -> R) -> Option<R> {
        let mut state = self.state.lock().ok()?;
        let active = state.active.as_mut().filter(|active| active.id == id)?;
        Some(f(active))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_viewer_at_a_time() {
        let mailbox = DesktopMailbox::<u32>::default();
        let first = mailbox.attach().unwrap();
        std::thread::scope(|scope| {
            let later = scope.spawn(|| mailbox.attach());
            assert_eq!(later.join().unwrap(), Err(AttachError::Busy));
        });
        assert!(mailbox.detach(first));
        assert_ne!(mailbox.attach().unwrap(), first);
    }

    #[test]
    fn delayed_old_detach_and_old_frame_cannot_touch_reopened_window() {
        let mailbox = DesktopMailbox::default();
        let old = mailbox.attach().unwrap();
        assert!(mailbox.set_visible(old, true));
        assert!(mailbox.publish(old, 10));
        assert!(mailbox.detach(old));
        let current = mailbox.attach().unwrap();
        assert!(mailbox.set_visible(current, true));
        std::thread::scope(|scope| {
            let delayed = scope.spawn(|| {
                assert!(!mailbox.detach(old));
                assert!(!mailbox.publish(old, 20));
                assert!(!mailbox.set_visible(old, false));
                assert_eq!(mailbox.take_latest(old), None);
            });
            delayed.join().unwrap();
        });
        assert!(mailbox.is_visible(current));
        assert!(mailbox.publish(current, 30));
        assert_eq!(mailbox.take_latest(current), Some(30));
    }

    #[test]
    fn frame_queue_is_bounded_and_hidden_window_cannot_read_old_data() {
        let mailbox = DesktopMailbox::default();
        let id = mailbox.attach().unwrap();
        assert!(!mailbox.is_visible(id));
        assert!(!mailbox.publish(id, 1));
        assert!(mailbox.set_visible(id, true));
        assert!(mailbox.publish(id, 2));
        assert!(mailbox.publish(id, 3));
        assert_eq!(mailbox.take_latest(id), Some(3));
        assert_eq!(mailbox.take_latest(id), None);
        assert!(mailbox.publish(id, 4));
        assert!(mailbox.set_visible(id, false));
        assert_eq!(mailbox.take_latest(id), None);
        assert!(!mailbox.publish(id, 5));
        assert!(mailbox.set_visible(id, true));
        assert_eq!(mailbox.take_latest(id), None);
    }
}
