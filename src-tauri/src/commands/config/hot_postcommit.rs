//! Publish effects for an already accepted HOT edit, never authorize or apply an edit.

pub(super) struct HotConfigPostcommit {
    revision: u64,
    changed: bool,
}

impl HotConfigPostcommit {
    pub(super) fn new(revision: u64, changed: bool) -> Self {
        Self { revision, changed }
    }

    /// Only the current saved revision may update process-local projections.
    /// An accepted edit superseded before publication still signals a reread
    /// of the latest state, then queues the owning runtime's mobile refresh.
    pub(super) fn publish(
        self,
        check_latest: impl FnOnce(u64) -> bool,
        log_validator_changes: impl FnOnce(),
        project_current: impl FnOnce(),
        notify_config_changed: impl FnOnce(),
        enqueue_pending_push: impl FnOnce(),
    ) {
        if !self.changed {
            return;
        }
        log_validator_changes();
        if check_latest(self.revision) {
            project_current();
        }
        notify_config_changed();
        enqueue_pending_push();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn accepted_current_edit_projects_before_notify_then_queues_its_refresh() {
        let trace = RefCell::new(Vec::new());
        HotConfigPostcommit::new(9, true).publish(
            |revision| {
                trace.borrow_mut().push("version");
                revision == 9
            },
            || trace.borrow_mut().push("validators"),
            || trace.borrow_mut().push("project"),
            || trace.borrow_mut().push("notify"),
            || trace.borrow_mut().push("push"),
        );
        assert_eq!(
            trace.into_inner(),
            ["validators", "version", "project", "notify", "push"]
        );
    }

    #[test]
    fn superseded_edit_notifies_and_refreshes_without_projecting_the_old_edit() {
        let trace = RefCell::new(Vec::new());
        HotConfigPostcommit::new(9, true).publish(
            |revision| {
                assert_eq!(revision, 9);
                false
            },
            || trace.borrow_mut().push("validators"),
            || panic!("superseded edit projected"),
            || trace.borrow_mut().push("notify"),
            || trace.borrow_mut().push("push"),
        );
        assert_eq!(trace.into_inner(), ["validators", "notify", "push"]);
    }

    #[test]
    fn unchanged_edit_has_no_postcommit_effects() {
        HotConfigPostcommit::new(9, false).publish(
            |_| panic!("unchanged edit checked"),
            || panic!("unchanged edit invalidated validators"),
            || panic!("unchanged edit projected"),
            || panic!("unchanged edit notified"),
            || panic!("unchanged edit queued a push"),
        );
    }
}
