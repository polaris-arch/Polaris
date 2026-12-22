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

    pub(crate) fn window(&self) -> Option<&str> {
        self.active.as_ref().map(|active| active.window.as_str())
    }

    pub(crate) fn prepare(&self, window: &str, privacy: LogPrivacyStamp) -> Option<LogReadLease> {
        let active = self
            .active
            .as_ref()
            .filter(|active| active.window == window)?;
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

    #[test]
    fn stale_cleanup_preserves_remounted_main_and_rejects_second_window() {
        let mut lease = LogViewLeases::default();
        assert!(lease.register("main", "old", 10));
        let old = lease.prepare("main", OPEN).unwrap();
        assert!(lease.register("main", "new", 20));
        assert!(!lease.register("other", "other", 40));
        assert!(!lease.unregister("main", "old"));
        assert!(!lease.commit(old, 14, OPEN));
        assert_eq!(lease.window(), Some("main"));
        assert_eq!(lease.prepare("main", OPEN).unwrap().next_seq(), 10);
        assert!(lease.unregister("main", "new"));
        assert_eq!(lease.window(), None);
    }

    #[test]
    fn reload_or_destroy_can_reuse_a_window_label_without_reusing_a_read() {
        let mut lease = LogViewLeases::default();
        assert!(lease.register("main", "same", 10));
        let old = lease.prepare("main", OPEN).unwrap();
        assert!(lease.clear_window("main"));
        assert!(!lease.clear_window("main"));
        assert!(lease.prepare("main", OPEN).is_none());
        assert!(lease.register("main", "same", 12));
        assert!(!lease.commit(old, 15, OPEN));
        assert_eq!(lease.prepare("main", OPEN).unwrap().next_seq(), 12);
    }

    #[test]
    fn a_late_read_does_not_advance_through_a_privacy_transition_or_round_trip() {
        let mut lease = LogViewLeases::default();
        assert!(lease.register("main", "a", 11));
        let before_lock = lease.prepare("main", OPEN).unwrap();
        let before_round_trip = lease.prepare("main", OPEN).unwrap();
        assert!(!lease.commit(before_lock, 15, LOCKED));
        assert!(!lease.commit(before_round_trip, 15, OPEN_AFTER));
        let fresh = lease.prepare("main", OPEN_AFTER).unwrap();
        assert_eq!(fresh.next_seq(), 11);
        assert!(lease.commit(fresh, 16, OPEN_AFTER));
        assert_eq!(lease.prepare("main", OPEN_AFTER).unwrap().next_seq(), 16);
    }

    #[test]
    fn failed_or_duplicate_read_cannot_roll_back_the_cursor() {
        let mut lease = LogViewLeases::default();
        assert!(lease.register("main", "a", 10));
        let abandoned = lease.prepare("main", OPEN).unwrap();
        let live = lease.prepare("main", OPEN).unwrap();
        assert!(lease.commit(live, 13, OPEN));
        assert!(!lease.commit(abandoned, 20, OPEN));
        let rollback = lease.prepare("main", OPEN).unwrap();
        assert!(!lease.commit(rollback, 12, OPEN));
        assert!(lease.register("main", "a", 40));
        assert_eq!(lease.prepare("main", OPEN).unwrap().next_seq(), 13);
    }
}
