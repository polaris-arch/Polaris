//! Window identity owned by the dashboard adapter, without a UI or raw preload.
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

/// A snapshot of the last native user-close event, independent of when a host
/// releases the old window label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CloseStamp(u64);

pub(super) struct DashboardCloseAuthority(AtomicU64);

impl DashboardCloseAuthority {
    pub(super) const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    pub(super) fn stamp(&self) -> CloseStamp {
        CloseStamp(self.0.load(Ordering::Acquire))
    }

    pub(super) fn observe_native_close(&self) {
        self.0.fetch_add(1, Ordering::AcqRel);
    }
}

/// The completed window binding and the ongoing replacement it may own.
/// The adapter supplies only a fixed-size preload fingerprint, never the
/// document script, endpoint, or any webview data.
pub(super) struct DashboardBinding<E> {
    epoch: Arc<E>,
    preload_fingerprint: [u8; 32],
    language: &'static str,
    close_stamp: CloseStamp,
    replacement_pending: bool,
}

impl<E> DashboardBinding<E> {
    pub(super) fn new(
        epoch: Arc<E>,
        preload_fingerprint: [u8; 32],
        language: &'static str,
        close_stamp: CloseStamp,
    ) -> Self {
        Self {
            epoch,
            preload_fingerprint,
            language,
            close_stamp,
            replacement_pending: false,
        }
    }

    pub(super) fn epoch(&self) -> &Arc<E> {
        &self.epoch
    }

    pub(super) fn language(&self) -> &'static str {
        self.language
    }

    pub(super) fn close_stamp(&self) -> CloseStamp {
        self.close_stamp
    }

    pub(super) fn matches_preload(&self, current: &Self) -> bool {
        self.close_stamp == current.close_stamp
            && Arc::ptr_eq(&self.epoch, &current.epoch)
            && self.preload_fingerprint == current.preload_fingerprint
    }

    pub(super) fn mark_replacement_pending(&mut self) {
        self.replacement_pending = true;
    }

    pub(super) fn allows_refresh(&self, close_stamp: CloseStamp, window_is_open: bool) -> bool {
        self.close_stamp == close_stamp && (window_is_open || self.replacement_pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_epoch_and_exact_preload_are_both_needed_to_reuse_a_window() {
        let clock = DashboardCloseAuthority::new();
        let epoch = Arc::new(8);
        let stamped = clock.stamp();
        let existing = DashboardBinding::new(epoch.clone(), [1; 32], "zh-Hans", stamped);
        assert!(existing.matches_preload(&DashboardBinding::new(
            epoch.clone(),
            [1; 32],
            "zh-Hans",
            stamped,
        )));
        assert!(!existing.matches_preload(&DashboardBinding::new(
            Arc::new(8),
            [1; 32],
            "zh-Hans",
            stamped,
        )));
        assert!(!existing.matches_preload(&DashboardBinding::new(
            epoch.clone(),
            [2; 32],
            "zh-Hans",
            stamped,
        )));
        assert!(Arc::ptr_eq(existing.epoch(), &epoch));
        assert_eq!(existing.language(), "zh-Hans");
    }

    #[test]
    fn explicit_same_epoch_reopen_does_not_reuse_a_window_with_an_invalidated_close_stamp() {
        let clock = DashboardCloseAuthority::new();
        let epoch = Arc::new(());
        let closing = DashboardBinding::new(epoch.clone(), [1; 32], "en", clock.stamp());
        clock.observe_native_close();
        let reopened = DashboardBinding::new(epoch.clone(), [1; 32], "en", clock.stamp());
        assert!(!closing.matches_preload(&reopened));
        assert!(reopened.matches_preload(&DashboardBinding::new(
            epoch,
            [1; 32],
            "en",
            clock.stamp()
        )));
    }

    #[test]
    fn ordinary_label_release_is_not_a_background_reopen() {
        let clock = DashboardCloseAuthority::new();
        let original_stamp = clock.stamp();
        let mut existing = DashboardBinding::new(Arc::new(()), [1; 32], "en", original_stamp);
        assert!(existing.allows_refresh(original_stamp, true));
        assert!(!existing.allows_refresh(original_stamp, false));
        existing.mark_replacement_pending();
        assert!(existing.allows_refresh(original_stamp, false));
    }

    #[test]
    fn user_close_invalidates_inflight_replacement_before_label_release() {
        let clock = DashboardCloseAuthority::new();
        let old_stamp = clock.stamp();
        let mut existing = DashboardBinding::new(Arc::new(()), [1; 32], "en", old_stamp);
        existing.mark_replacement_pending();
        clock.observe_native_close();
        let new_stamp = clock.stamp();
        assert_ne!(existing.close_stamp(), new_stamp);
        assert!(!existing.allows_refresh(new_stamp, true));
        assert!(!existing.allows_refresh(new_stamp, false));
        let deliberate = DashboardBinding::new(Arc::new(()), [1; 32], "en", new_stamp);
        assert!(deliberate.allows_refresh(new_stamp, true));
    }
}
