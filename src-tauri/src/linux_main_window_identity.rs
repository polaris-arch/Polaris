//! Identity of the current native Linux main window, independent of document
//! load/readiness. The window host owns one tracker and lends its observations
//! to close and tray intents.

use std::sync::atomic::{AtomicU64, Ordering};

/// A concrete window incarnation, not the reusable label or page epoch.
#[derive(Clone, Copy)]
pub(crate) struct LinuxCloseWindowEpoch(u64);

/// The default epoch is meaningful: a tray action can be issued before the
/// first window exists, but cannot affect a window built after that action.
#[derive(Default)]
pub(crate) struct LinuxMainWindowIdentity(AtomicU64);

impl LinuxMainWindowIdentity {
    /// Publish once after a successful native build, never on reload.
    pub(crate) fn register_built_window(&self) -> LinuxCloseWindowEpoch {
        let previous = self.0.fetch_add(1, Ordering::SeqCst);
        LinuxCloseWindowEpoch(previous.wrapping_add(1))
    }

    pub(crate) fn snapshot(&self) -> LinuxCloseWindowEpoch {
        LinuxCloseWindowEpoch(self.0.load(Ordering::SeqCst))
    }

    pub(crate) fn owns(&self, owner: LinuxCloseWindowEpoch) -> bool {
        self.0.load(Ordering::SeqCst) == owner.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_successful_build_invalidates_a_pre_window_intent() {
        let identity = LinuxMainWindowIdentity::default();
        let tray_intent = identity.snapshot();
        assert!(identity.owns(tray_intent));
        // No successful build has happened yet.
        assert!(identity.owns(identity.snapshot()));
        let first = identity.register_built_window();
        assert!(!identity.owns(tray_intent));
        assert!(identity.owns(first));
    }

    #[test]
    fn a_replacement_discards_both_old_close_and_queued_tray_intents() {
        let identity = LinuxMainWindowIdentity::default();
        let close_intent = identity.register_built_window();
        let tray_intent = identity.snapshot();
        assert!(identity.owns(close_intent));
        assert!(identity.owns(tray_intent));
        let replacement = identity.register_built_window();
        assert!(!identity.owns(close_intent));
        assert!(!identity.owns(tray_intent));
        assert!(identity.owns(replacement));
    }
}
