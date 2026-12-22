//! Lifetime and cursor of the single foreground log window.
//!
//! This checks a batch's ownership, not a renderer's entitlement to display
//! sensitive content. The existing foreground renderer still owns display and
//! clipboard masking. A native surface must establish that policy independently.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LogPrivacyStamp {
    epoch: u64,
    locked: bool,
}

impl LogPrivacyStamp {
    pub(crate) const fn new(epoch: u64, locked: bool) -> Self {
        Self { epoch, locked }
    }
}

struct ActiveView {
    window: String,
    token: String,
    generation: u64,
    next_seq: u64,
}

/// A scheduling witness from the existing foreground lease. It has no
/// rows, privacy decision, cursor or ability to register a new subscriber.
pub(crate) struct LogTarget {
    window: String,
    generation: u64,
}

impl LogTarget {
    pub(crate) fn window(&self) -> &str {
        &self.window
    }
}

pub(crate) struct LogReadLease {
    generation: u64,
    next_seq: u64,
    privacy: LogPrivacyStamp,
}

impl LogReadLease {
    pub(crate) fn next_seq(&self) -> u64 {
        self.next_seq
    }
}

#[derive(Default)]
pub(crate) struct LogViewLeases {
    active: Option<ActiveView>,
    last_generation: u64,
}

impl LogViewLeases {
    /// Current product accepts only its foreground main window. Renewing a
    /// token does not rewind the active stream. Refuse a second window.
    pub(crate) fn register(&mut self, window: &str, token: &str, hydrated_seq: u64) -> bool {
        let next_seq = match &self.active {
            Some(active) if active.window != window => return false,
            Some(active) if active.token == token => return true,
            Some(active) => active.next_seq,
            None => hydrated_seq,
        };
        let Some(generation) = self.last_generation.checked_add(1) else {
            return false;
        };
        self.last_generation = generation;
        self.active = Some(ActiveView {
            window: window.to_owned(),
            token: token.to_owned(),
            generation,
            next_seq,
        });
        true
    }

    pub(crate) fn unregister(&mut self, window: &str, token: &str) -> bool {
        if !self
            .active
            .as_ref()
            .is_some_and(|active| active.window == window && active.token == token)
        {
            return false;
        }
        self.active.take();
        true
    }

    pub(crate) fn clear_window(&mut self, window: &str) -> bool {
        if !self
            .active
            .as_ref()
            .is_some_and(|active| active.window == window)
        {
            return false;
        }
        self.active.take();
        true
    }

    pub(crate) fn target(&self) -> Option<LogTarget> {
        self.active.as_ref().map(|active| LogTarget {
            window: active.window.clone(),
            generation: active.generation,
        })
    }

    pub(crate) fn prepare(
        &self,
        target: &LogTarget,
        privacy: LogPrivacyStamp,
    ) -> Option<LogReadLease> {
        let active = self.active.as_ref().filter(|active| {
            active.window == target.window && active.generation == target.generation
        })?;
        Some(LogReadLease {
            generation: active.generation,
            next_seq: active.next_seq,
            privacy,
        })
    }

    /// Consume only a receipt still owned by the same window mount and policy.
    /// Rejected receipts do not advance the new lease or burn the old cursor.
    pub(crate) fn commit(
        &mut self,
        read: LogReadLease,
        next_seq: u64,
        current_privacy: LogPrivacyStamp,
    ) -> bool {
        if read.privacy != current_privacy || next_seq <= read.next_seq {
            return false;
        }
        let Some(active) = self.active.as_mut() else {
            return false;
        };
        if active.generation != read.generation || active.next_seq != read.next_seq {
            return false;
        }
        active.next_seq = next_seq;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPEN: LogPrivacyStamp = LogPrivacyStamp::new(1, false);
    const LOCKED: LogPrivacyStamp = LogPrivacyStamp::new(2, true);
    const OPEN_AFTER: LogPrivacyStamp = LogPrivacyStamp::new(3, false);

    fn prepare_current(lease: &LogViewLeases, privacy: LogPrivacyStamp) -> LogReadLease {
        lease.prepare(&lease.target().unwrap(), privacy).unwrap()
    }

    #[test]
    fn stale_cleanup_preserves_remounted_main_and_rejects_second_window() {
        let mut lease = LogViewLeases::default();
        assert!(lease.register("main", "old", 10));
        let old = prepare_current(&lease, OPEN);
        assert!(lease.register("main", "new", 20));
        assert!(!lease.register("other", "other", 40));
        assert!(!lease.unregister("main", "old"));
        assert!(!lease.commit(old, 14, OPEN));
        assert_eq!(lease.target().as_ref().map(LogTarget::window), Some("main"));
        assert_eq!(prepare_current(&lease, OPEN).next_seq(), 10);
        assert!(lease.unregister("main", "new"));
        assert!(lease.target().is_none());
    }

    #[test]
    fn reload_or_destroy_can_reuse_a_window_label_without_reusing_a_read() {
        let mut lease = LogViewLeases::default();
        assert!(lease.register("main", "same", 10));
        let old = prepare_current(&lease, OPEN);
        assert!(lease.clear_window("main"));
        assert!(!lease.clear_window("main"));
        assert!(lease.target().is_none());
        assert!(lease.register("main", "same", 12));
        assert!(!lease.commit(old, 15, OPEN));
        assert_eq!(prepare_current(&lease, OPEN).next_seq(), 12);
    }

    #[test]
    fn a_scheduled_target_is_not_rebound_to_a_new_main_mount() {
        let mut lease = LogViewLeases::default();
        assert!(lease.register("main", "a", 10));
        let target = lease.target().unwrap();
        assert_eq!(target.window(), "main");
        assert!(lease.register("main", "a", 20));
        assert_eq!(lease.prepare(&target, OPEN).unwrap().next_seq(), 10);

        assert!(lease.clear_window("main"));
        assert!(lease.prepare(&target, OPEN).is_none());
        assert!(lease.register("main", "a", 30));
        assert!(lease.prepare(&target, OPEN_AFTER).is_none());
        let replacement = lease.target().unwrap();
        assert_eq!(
            lease.prepare(&replacement, OPEN_AFTER).unwrap().next_seq(),
            30
        );

        assert!(lease.register("main", "b", 40));
        assert!(lease.prepare(&replacement, OPEN_AFTER).is_none());
        let latest = lease.target().unwrap();
        assert_eq!(lease.prepare(&latest, OPEN_AFTER).unwrap().next_seq(), 30);
    }

    #[test]
    fn a_late_read_does_not_advance_through_a_privacy_transition_or_round_trip() {
        let mut lease = LogViewLeases::default();
        assert!(lease.register("main", "a", 11));
        let before_lock = prepare_current(&lease, OPEN);
        let before_round_trip = prepare_current(&lease, OPEN);
        assert!(!lease.commit(before_lock, 15, LOCKED));
        assert!(!lease.commit(before_round_trip, 15, OPEN_AFTER));
        let fresh = prepare_current(&lease, OPEN_AFTER);
        assert_eq!(fresh.next_seq(), 11);
        assert!(lease.commit(fresh, 16, OPEN_AFTER));
        assert_eq!(prepare_current(&lease, OPEN_AFTER).next_seq(), 16);
    }

    #[test]
    fn failed_or_duplicate_read_cannot_roll_back_the_cursor() {
        let mut lease = LogViewLeases::default();
        assert!(lease.register("main", "a", 10));
        let abandoned = prepare_current(&lease, OPEN);
        let live = prepare_current(&lease, OPEN);
        assert!(lease.commit(live, 13, OPEN));
        assert!(!lease.commit(abandoned, 20, OPEN));
        let rollback = prepare_current(&lease, OPEN);
        assert!(!lease.commit(rollback, 12, OPEN));
        assert!(lease.register("main", "a", 40));
        assert_eq!(prepare_current(&lease, OPEN).next_seq(), 13);
    }
}
