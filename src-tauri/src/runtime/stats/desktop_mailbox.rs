//! Latest-frame handoff from the status relay to one desktop UI attachment.
//! A window label is reusable; a lease ID is not. The relay never calls the
//! native engine or queues an unbounded number of frames from its worker thread.

use std::sync::Mutex;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct LeaseId(u64);

/// Same lease plus one uninterrupted visit to the real Home view. A
/// Settings round trip cannot reauthorize frames from an earlier visit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct HomeVisit {
    lease: LeaseId,
    sequence: u64,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum AttachError {
    Busy,
    Unavailable,
}

struct Active<T> {
    id: LeaseId,
    visible: bool,
    latest: Option<Latest<T>>,
    home_visit: Option<u64>,
    last_home_visit: u64,
}

struct Latest<T> {
    value: T,
    is_boundary: bool,
    boundary_before: bool,
    /// Scoped to the generation that produced the real counter rollback.
    counter_rebase: Option<(u64, u64)>,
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
            home_visit: None,
            last_home_visit: 0,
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
                active.home_visit = None;
            }
            changed
        })
        .unwrap_or(false)
    }

    #[cfg(any(test, feature = "slint-desktop-host"))]
    pub(super) fn set_home_visible(&self, id: LeaseId, visible: bool) -> Option<HomeVisit> {
        self.with_active(id, |active| {
            if !visible || !active.visible {
                active.home_visit = None;
                return None;
            }
            let sequence = if let Some(sequence) = active.home_visit {
                sequence
            } else {
                let sequence = active.last_home_visit.checked_add(1)?;
                active.last_home_visit = sequence;
                active.home_visit = Some(sequence);
                sequence
            };
            Some(HomeVisit { lease: id, sequence })
        }).flatten()
    }

    // A receipt consumer must also check the exact connection source,
    // confirmed Core, privacy and actual card mount. This is only its window proof.
    #[cfg(any(test, feature = "slint-desktop-host"))]
    #[allow(dead_code, reason = "used when the real Home connection card attaches")]
    pub(super) fn accepts_home_visit(&self, visit: HomeVisit) -> bool {
        self.with_active(visit.lease, |active| {
            active.visible && active.home_visit == Some(visit.sequence)
        }).unwrap_or(false)
    }

    pub(super) fn is_visible(&self, id: LeaseId) -> bool {
        self.with_active(id, |active| active.visible)
            .unwrap_or(false)
    }

    #[cfg(test)]
    fn publish(&self, id: LeaseId, value: T) -> bool {
        self.publish_with_boundary(id, value, false)
    }

    #[cfg(test)]
    fn publish_with_boundary(&self, id: LeaseId, value: T, is_boundary: bool) -> bool {
        self.publish_rate(id, value, is_boundary, None)
    }

    pub(super) fn publish_rate(
        &self,
        id: LeaseId,
        value: T,
        is_boundary: bool,
        counter_rebase: Option<(u64, u64)>,
    ) -> bool {
        self.with_active(id, |active| {
            if active.visible {
                let boundary_before = active
                    .latest
                    .as_ref()
                    .is_some_and(|old| old.is_boundary || old.boundary_before);
                let counter_rebase = counter_rebase
                    .or_else(|| active.latest.as_ref().and_then(|old| old.counter_rebase));
                active.latest = Some(Latest {
                    value,
                    is_boundary,
                    boundary_before,
                    counter_rebase,
                });
            }
            active.visible
        })
        .unwrap_or(false)
    }

    pub(super) fn take_latest(&self, id: LeaseId) -> Option<T> {
        self.take_latest_rate(id).map(|(value, _, _)| value)
    }

    #[cfg(test)]
    fn take_latest_with_boundary(&self, id: LeaseId) -> Option<(T, bool)> {
        self.take_latest_rate(id).map(|(value, boundary, _)| (value, boundary))
    }

    /// A discarded reprime splits the curve. A discarded true rollback must
    /// still clear old history, before the latest recovered rate is published.
    pub(super) fn take_latest_rate(&self, id: LeaseId) -> Option<(T, bool, Option<(u64, u64)>)> {
        self.with_active(id, |active| active.latest.take())
            .flatten()
            .map(|latest| (latest.value, latest.boundary_before, latest.counter_rebase))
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
    fn dropped_counter_rollback_is_sticky_only_until_visible_lease_drain() {
        let mailbox = DesktopMailbox::<u32>::default();
        let lease = mailbox.attach().unwrap();
        assert!(mailbox.set_visible(lease, true));
        assert!(mailbox.publish_rate(lease, 1, true, Some((8, 4000))));
        assert!(mailbox.publish_rate(lease, 2, false, None));
        assert_eq!(mailbox.take_latest_rate(lease), Some((2, true, Some((8, 4000)))));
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
        let reopened = mailbox.attach().unwrap();
        assert!(mailbox.set_visible(reopened, true));
        assert!(mailbox.publish_rate(reopened, 8, false, None));
        assert_eq!(mailbox.take_latest_rate(reopened), Some((8, false, None)));
    }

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
    fn home_route_is_an_exact_visit_and_does_not_close_status() {
        let mailbox = DesktopMailbox::<u8>::default();
        let id = mailbox.attach().unwrap();
        assert_eq!(mailbox.set_home_visible(id, true), None);
        assert!(mailbox.set_visible(id, true));
        let first = mailbox.set_home_visible(id, true).unwrap();
        assert_eq!(mailbox.set_home_visible(id, true), Some(first));
        assert!(mailbox.accepts_home_visit(first));
        assert_eq!(mailbox.set_home_visible(id, false), None);
        assert!(mailbox.is_visible(id));
        assert!(mailbox.publish(id, 1));
        assert!(!mailbox.accepts_home_visit(first));
        let returned = mailbox.set_home_visible(id, true).unwrap();
        assert_ne!(returned, first);
        assert!(!mailbox.accepts_home_visit(first));
        assert!(mailbox.accepts_home_visit(returned));
        assert_eq!(mailbox.take_latest(id), Some(1));
        assert!(mailbox.set_visible(id, false));
        assert!(!mailbox.accepts_home_visit(returned));
        assert!(mailbox.detach(id));
        let replacement = mailbox.attach().unwrap();
        assert!(mailbox.set_visible(replacement, true));
        assert_eq!(mailbox.set_home_visible(id, true), None);
        let newer = mailbox.set_home_visible(replacement, true).unwrap();
        assert!(!mailbox.accepts_home_visit(returned));
        assert!(mailbox.accepts_home_visit(newer));
    }

    #[test]
    fn coalescing_retains_a_boundary_exactly_until_this_lease_drains_or_hides() {
        let mailbox = DesktopMailbox::default();
        let id = mailbox.attach().unwrap();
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
        let reopened = mailbox.attach().unwrap();
        assert!(mailbox.set_visible(reopened, true));
        assert!(!mailbox.publish_with_boundary(id, 9, true));
        assert!(mailbox.publish(reopened, 10));
        assert_eq!(
            mailbox.take_latest_with_boundary(reopened),
            Some((10, false))
        );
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
