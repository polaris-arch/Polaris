//! Latest-frame handoff from the status relay to the shared desktop UI model.
//! A window label is reusable; a lease ID is not. The relay never calls the
//! native engine or queues an unbounded number of frames from its worker thread.

use std::sync::Mutex;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct LeaseId(u64);

#[derive(Clone, Copy)]
pub(super) enum NativeViewer {
    Primary,
    #[cfg(any(desktop, all(test, not(target_os = "ios"))))]
    Dashboard,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum AttachError {
    Busy,
    Unavailable,
}

struct Active {
    id: LeaseId,
    visible: bool,
}

type CounterRebase = (u64, u64);

struct Latest<T> {
    value: T,
    #[cfg(any(not(target_os = "ios"), test))]
    is_boundary: bool,
    boundary_before: bool,
    /// Scoped to the generation that produced the real counter rollback.
    counter_rebase: Option<CounterRebase>,
}

struct State<T> {
    last_id: u64,
    worker: Option<LeaseId>,
    active: [Option<Active>; 2],
    latest: Option<Latest<T>>,
}

pub(super) struct DesktopMailbox<T> {
    state: Mutex<State<T>>,
}

impl<T> Default for DesktopMailbox<T> {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                last_id: 0,
                worker: None,
                active: [None, None],
                latest: None,
            }),
        }
    }
}

impl<T> DesktopMailbox<T> {
    /// Attach only after the engine has a ready listener. A new window starts hidden.
    pub(super) fn attach(&self, viewer: NativeViewer) -> Result<LeaseId, AttachError> {
        let mut state = self.state.lock().map_err(|_| AttachError::Unavailable)?;
        let slot = viewer as usize;
        if state.active[slot].is_some() {
            return Err(AttachError::Busy);
        }
        let id = state
            .last_id
            .checked_add(1)
            .map(LeaseId)
            .ok_or(AttachError::Unavailable)?;
        state.last_id = id.0;
        state.worker.get_or_insert(id);
        state.active[slot] = Some(Active { id, visible: false });
        Ok(id)
    }

    /// Detach the exact lease. Late cleanup of a closed window is a no-op.
    pub(super) fn detach(&self, id: LeaseId) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        let Some(slot) = state
            .active
            .iter_mut()
            .find(|slot| slot.as_ref().is_some_and(|active| active.id == id))
        else {
            return false;
        };
        *slot = None;
        if state.active.iter().all(Option::is_none) {
            state.worker = None;
            state.latest = None;
        }
        state.discard_if_hidden();
        true
    }

    pub(super) fn set_visible(&self, id: LeaseId, visible: bool) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        let Some(active) = state.active_mut(id) else {
            return false;
        };
        let changed = active.visible != visible;
        active.visible = visible;
        state.discard_if_hidden();
        changed
    }

    #[cfg(test)]
    fn is_visible(&self, id: LeaseId) -> bool {
        self.state
            .lock()
            .unwrap()
            .active_mut(id)
            .is_some_and(|active| active.visible)
    }

    pub(super) fn has_viewers(&self) -> bool {
        self.state.lock().is_ok_and(|state| state.worker.is_some())
    }

    pub(super) fn worker_has_visible_viewer(&self, worker: LeaseId) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| state.worker == Some(worker) && state.has_visible_viewer())
    }

    #[cfg(any(desktop, all(test, not(target_os = "ios"))))]
    pub(super) fn other_visible(&self, id: LeaseId) -> bool {
        self.state.lock().is_ok_and(|state| {
            let mut viewers = state.active.iter().flatten();
            viewers.clone().any(|viewer| viewer.id == id)
                && viewers.any(|viewer| viewer.id != id && viewer.visible)
        })
    }

    #[cfg(test)]
    fn publish(&self, id: LeaseId, value: T) -> bool {
        self.publish_with_boundary(id, value, false)
    }

    #[cfg(test)]
    fn publish_with_boundary(&self, id: LeaseId, value: T, is_boundary: bool) -> bool {
        self.publish_rate(id, value, is_boundary, None)
    }

    #[cfg(any(not(target_os = "ios"), test))]
    pub(super) fn publish_rate(
        &self,
        worker: LeaseId,
        value: T,
        is_boundary: bool,
        counter_rebase: Option<CounterRebase>,
    ) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if state.worker != Some(worker) || !state.has_visible_viewer() {
            return false;
        }
        let boundary_before = state
            .latest
            .as_ref()
            .is_some_and(|old| old.is_boundary || old.boundary_before);
        let counter_rebase =
            counter_rebase.or_else(|| state.latest.as_ref().and_then(|old| old.counter_rebase));
        state.latest = Some(Latest {
            value,
            is_boundary,
            boundary_before,
            counter_rebase,
        });
        true
    }

    /// A provider history receipt can carry a delta, so leave a pending
    /// delivery intact until the native reader drains it.
    #[cfg(any(target_os = "ios", test))]
    pub(super) fn publish_if_empty(&self, worker: LeaseId, value: T) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if state.worker != Some(worker) || !state.has_visible_viewer() || state.latest.is_some() {
            return false;
        }
        state.latest = Some(Latest {
            value,
            #[cfg(any(not(target_os = "ios"), test))]
            is_boundary: false,
            boundary_before: false,
            counter_rebase: None,
        });
        true
    }

    #[cfg(any(target_os = "ios", test))]
    pub(super) fn take_latest(&self, id: LeaseId) -> Option<T> {
        self.take_latest_rate(id).map(|(value, _, _)| value)
    }

    #[cfg(all(test, not(target_os = "ios")))]
    fn take_latest_with_boundary(&self, id: LeaseId) -> Option<(T, bool)> {
        self.take_latest_rate(id)
            .map(|(value, boundary, _)| (value, boundary))
    }

    /// A discarded reprime splits the curve. A discarded true rollback must
    /// still clear old history, before the latest recovered rate is published.
    pub(super) fn take_latest_rate(&self, id: LeaseId) -> Option<(T, bool, Option<CounterRebase>)> {
        let mut state = self.state.lock().ok()?;
        if !state.active_mut(id)?.visible {
            return None;
        }
        state
            .latest
            .take()
            .map(|latest| (latest.value, latest.boundary_before, latest.counter_rebase))
    }
}

impl<T> State<T> {
    fn active_mut(&mut self, id: LeaseId) -> Option<&mut Active> {
        self.active
            .iter_mut()
            .flatten()
            .find(|active| active.id == id)
    }

    fn has_visible_viewer(&self) -> bool {
        self.active.iter().flatten().any(|active| active.visible)
    }

    fn discard_if_hidden(&mut self) {
        // iOS keeps the unread provider delta across a temporary hide. A
        // hidden lease cannot drain it and destroying the lease clears it.
        if !cfg!(target_os = "ios") && !self.has_visible_viewer() {
            self.latest = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(target_os = "ios"))]
    fn dropped_counter_rollback_is_sticky_only_until_visible_lease_drain() {
        let mailbox = DesktopMailbox::<u32>::default();
        let lease = mailbox.attach(NativeViewer::Primary).unwrap();
        assert!(mailbox.set_visible(lease, true));
        assert!(mailbox.publish_rate(lease, 1, true, Some((8, 4000))));
        assert!(mailbox.publish_rate(lease, 2, false, None));
        assert_eq!(
            mailbox.take_latest_rate(lease),
            Some((2, true, Some((8, 4000))))
        );
        assert!(mailbox.publish_rate(lease, 3, true, None));
        assert!(mailbox.publish_rate(lease, 4, false, None));
        assert_eq!(mailbox.take_latest_rate(lease), Some((4, true, None)));

        assert!(mailbox.publish_rate(lease, 5, true, Some((8, 7000))));
        assert!(mailbox.set_visible(lease, false));
        assert!(mailbox.set_visible(lease, true));
        assert!(mailbox.publish_rate(lease, 6, false, None));
        assert_eq!(mailbox.take_latest_rate(lease), Some((6, false, None)));

        assert!(mailbox.publish_rate(lease, 7, true, Some((8, 9000))));
        assert!(mailbox.detach(lease));
        let reopened = mailbox.attach(NativeViewer::Primary).unwrap();
        assert!(mailbox.set_visible(reopened, true));
        assert!(mailbox.publish_rate(reopened, 8, false, None));
        assert_eq!(mailbox.take_latest_rate(reopened), Some((8, false, None)));
    }

    #[test]
    fn one_viewer_at_a_time() {
        let mailbox = DesktopMailbox::<u32>::default();
        let first = mailbox.attach(NativeViewer::Primary).unwrap();
        std::thread::scope(|scope| {
            let later = scope.spawn(|| mailbox.attach(NativeViewer::Primary));
            assert_eq!(later.join().unwrap(), Err(AttachError::Busy));
        });
        assert!(mailbox.detach(first));
        assert_ne!(mailbox.attach(NativeViewer::Primary).unwrap(), first);
    }

    #[test]
    #[cfg(not(target_os = "ios"))]
    fn two_windows_consume_one_receipt_and_only_the_last_visibility_closes_its_gate() {
        let mailbox = DesktopMailbox::default();
        let primary = mailbox.attach(NativeViewer::Primary).unwrap();
        let dashboard = mailbox.attach(NativeViewer::Dashboard).unwrap();
        assert_eq!(
            mailbox.attach(NativeViewer::Dashboard),
            Err(AttachError::Busy)
        );
        assert!(mailbox.has_viewers());
        assert!(mailbox.set_visible(primary, true));
        assert!(mailbox.set_visible(dashboard, true));
        assert!(mailbox.other_visible(primary) && mailbox.other_visible(dashboard));
        assert!(mailbox.publish_rate(primary, 1, true, Some((8, 4000))));
        assert!(mailbox.publish(primary, 2));
        assert_eq!(
            mailbox.take_latest_rate(dashboard),
            Some((2, true, Some((8, 4000))))
        );
        assert_eq!(mailbox.take_latest_rate(primary), None);

        assert!(mailbox.publish(primary, 3));
        assert!(mailbox.detach(primary));
        assert!(mailbox.worker_has_visible_viewer(primary));
        assert_eq!(mailbox.take_latest(primary), None);
        assert_eq!(mailbox.take_latest(dashboard), Some(3));
        assert!(mailbox.publish(primary, 4));
        let reopened = mailbox.attach(NativeViewer::Primary).unwrap();
        assert_eq!(mailbox.take_latest(reopened), None);
        assert!(mailbox.set_visible(dashboard, false));
        assert!(!mailbox.worker_has_visible_viewer(primary));
        assert!(mailbox.set_visible(reopened, true));
        assert_eq!(mailbox.take_latest(reopened), None);
        assert!(mailbox.publish(primary, 5));
        assert_eq!(mailbox.take_latest(reopened), Some(5));

        assert!(mailbox.detach(dashboard));
        assert!(mailbox.detach(reopened));
        assert!(!mailbox.has_viewers());
        let replacement = mailbox.attach(NativeViewer::Dashboard).unwrap();
        assert!(mailbox.set_visible(replacement, true));
        assert!(!mailbox.worker_has_visible_viewer(primary));
        assert!(!mailbox.publish(primary, 6));
        assert!(mailbox.publish(replacement, 7));
        assert_eq!(mailbox.take_latest(replacement), Some(7));
    }

    #[test]
    fn delayed_old_detach_and_old_frame_cannot_touch_reopened_window() {
        let mailbox = DesktopMailbox::default();
        let old = mailbox.attach(NativeViewer::Primary).unwrap();
        assert!(mailbox.set_visible(old, true));
        assert!(mailbox.publish(old, 10));
        assert!(mailbox.detach(old));
        let current = mailbox.attach(NativeViewer::Primary).unwrap();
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
    #[cfg(not(target_os = "ios"))]
    fn coalescing_retains_a_boundary_exactly_until_this_lease_drains_or_hides() {
        let mailbox = DesktopMailbox::default();
        let id = mailbox.attach(NativeViewer::Primary).unwrap();
        assert!(mailbox.set_visible(id, true));
        assert!(mailbox.publish_with_boundary(id, 1, true));
        assert!(mailbox.publish(id, 2));
        assert!(mailbox.publish(id, 3));
        assert_eq!(mailbox.take_latest_with_boundary(id), Some((3, true)));
        assert_eq!(mailbox.take_latest_with_boundary(id), None);
        assert!(mailbox.publish(id, 4));
        assert_eq!(mailbox.take_latest_with_boundary(id), Some((4, false)));
        assert!(mailbox.publish_with_boundary(id, 5, true));
        assert!(mailbox.set_visible(id, false));
        assert!(!mailbox.publish_with_boundary(id, 6, true));
        assert!(mailbox.set_visible(id, true));
        assert!(mailbox.publish(id, 7));
        assert_eq!(mailbox.take_latest_with_boundary(id), Some((7, false)));
        assert!(mailbox.publish_with_boundary(id, 8, true));
        assert!(mailbox.detach(id));
        let reopened = mailbox.attach(NativeViewer::Primary).unwrap();
        assert!(mailbox.set_visible(reopened, true));
        assert!(!mailbox.publish_with_boundary(id, 9, true));
        assert!(mailbox.publish(reopened, 10));
        assert_eq!(
            mailbox.take_latest_with_boundary(reopened),
            Some((10, false))
        );
    }

    #[test]
    #[cfg(not(target_os = "ios"))]
    fn frame_queue_is_bounded_and_hidden_window_cannot_read_old_data() {
        let mailbox = DesktopMailbox::default();
        let id = mailbox.attach(NativeViewer::Primary).unwrap();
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

    #[test]
    fn provider_delta_cannot_supersede_an_unread_receipt() {
        let mailbox = DesktopMailbox::default();
        let worker = mailbox.attach(NativeViewer::Primary).unwrap();
        assert!(mailbox.set_visible(worker, true));
        assert!(mailbox.publish_if_empty(worker, 1));
        assert!(!mailbox.publish_if_empty(worker, 2));
        assert_eq!(mailbox.take_latest(worker), Some(1));
        assert!(mailbox.publish_if_empty(worker, 2));
        assert!(mailbox.set_visible(worker, false));
        assert!(!mailbox.publish_if_empty(worker, 3));
        assert_eq!(mailbox.take_latest(worker), None);
        assert!(mailbox.set_visible(worker, true));
        if cfg!(target_os = "ios") {
            assert_eq!(mailbox.take_latest(worker), Some(2));
        }
        assert!(mailbox.detach(worker));
        let replacement = mailbox.attach(NativeViewer::Primary).unwrap();
        assert!(mailbox.set_visible(replacement, true));
        assert_eq!(mailbox.take_latest(replacement), None);
        assert!(!mailbox.publish_if_empty(worker, 4));
    }
}
