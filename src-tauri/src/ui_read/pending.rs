//! The read-only side of the existing saved/runtime comparison. The owner
//! stamps publications without a Web emitter; this adapter adds no listener
//! or timer and consumes no reversible capability or native debt identifiers.

use super::UiReadDispatch;

impl UiReadDispatch<'_> {
    /// Read the banner facts, never return revert receipts or debt identities.
    /// The existing shell's cursor invalidates snapshots between owner changes.
    pub(crate) fn pending_banner_if_changed(
        &self,
        cursor: &mut SlintPendingCursor,
    ) -> SlintPendingRead {
        let proxy = self.owner.proxy();
        let config = self.owner.config();
        cursor.read(
            || PendingStamp {
                runtime_generation: proxy.core_generation(),
                saved_revision: config.saved_revision(),
                publication: proxy.slint_pending_publication(),
                running: proxy.core_running(),
                busy: proxy.core_lifecycle_busy(),
            },
            || {
                let summary = proxy.slint_pending_changes();
                SlintPendingView::from_facts(
                    summary.added.len(),
                    summary.modified.len(),
                    summary.removed.len(),
                    summary.restart_deferred,
                    summary.pending_apply,
                    !summary.native_retirements.is_empty(),
                )
            },
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PendingStamp {
    runtime_generation: u64,
    saved_revision: u64,
    publication: u64,
    running: bool,
    busy: bool,
}

/// Owned by the existing application-shell reader, not the current tab.
/// Recreating it only requests a fresh, read-only projection.
#[derive(Default)]
pub struct SlintPendingCursor {
    latest: Option<PendingStamp>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SlintPendingRead {
    Unchanged,
    Snapshot(SlintPendingSnapshot),
    /// A changing owner invalidates the old receipt before it can be rendered.
    Superseded,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SlintPendingSnapshot {
    stamp: PendingStamp,
    pub view: SlintPendingView,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SlintPendingView {
    Empty,
    SavedNodes(u32),
    SavedConfig,
    NativeRetirement,
    Unconfirmed,
}

impl SlintPendingView {
    fn from_facts(
        added: usize,
        modified: usize,
        removed: usize,
        restart_deferred: bool,
        pending_apply: bool,
        native_retirement: bool,
    ) -> Self {
        if native_retirement {
            return Self::NativeRetirement;
        }
        let count = added.saturating_add(modified).saturating_add(removed);
        if count != 0 {
            return Self::SavedNodes(u32::try_from(count).unwrap_or(u32::MAX));
        }
        if restart_deferred {
            return Self::SavedConfig;
        }
        if pending_apply {
            return Self::Unconfirmed;
        }
        Self::Empty
    }
}

impl SlintPendingCursor {
    fn read(
        &mut self,
        stamp: impl Fn() -> PendingStamp,
        capture: impl FnOnce() -> SlintPendingView,
    ) -> SlintPendingRead {
        let before = stamp();
        if self.latest == Some(before) {
            return SlintPendingRead::Unchanged;
        }
        // A restarting Core, for example, cannot supply a fresh accepted
        // baseline. Hide a prior receipt until we have a stable owner.
        if before.busy {
            self.latest = Some(before);
            return SlintPendingRead::Superseded;
        }
        let view = match capture() {
            SlintPendingView::SavedConfig | SlintPendingView::SavedNodes(_) if !before.running => {
                // A formerly running baseline is not proof of saved-vs-running debt
                // while a core has just exited. Native cleanup is a different owner.
                SlintPendingView::Empty
            }
            view => view,
        };
        if stamp() != before {
            self.latest = None;
            return SlintPendingRead::Superseded;
        }
        self.latest = Some(before);
        SlintPendingRead::Snapshot(SlintPendingSnapshot {
            stamp: before,
            view,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn stamp() -> PendingStamp {
        PendingStamp {
            runtime_generation: 7,
            saved_revision: 9,
            publication: 12,
            running: true,
            busy: false,
        }
    }

    #[test]
    fn normal_home_reads_do_not_recalculate_until_a_real_invalidation() {
        let mut cursor = SlintPendingCursor::default();
        let owner = Cell::new(stamp());
        let calls = Cell::new(0);
        let capture = || {
            calls.set(calls.get() + 1);
            SlintPendingView::SavedNodes(3)
        };
        assert!(matches!(
            cursor.read(|| owner.get(), capture),
            SlintPendingRead::Snapshot(_)
        ));
        for _ in 0..200 {
            assert_eq!(
                cursor.read(|| owner.get(), capture),
                SlintPendingRead::Unchanged
            );
        }
        owner.set(PendingStamp {
            publication: 13,
            ..stamp()
        });
        assert!(matches!(
            cursor.read(|| owner.get(), capture),
            SlintPendingRead::Snapshot(_)
        ));
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn same_bytes_new_saved_revision_and_unannounced_core_exit_invalidate() {
        let mut cursor = SlintPendingCursor::default();
        let owner = Cell::new(stamp());
        let mut updates = 0;
        for (revision, running) in [(9, true), (10, true), (10, false)] {
            owner.set(PendingStamp {
                saved_revision: revision,
                running,
                ..stamp()
            });
            assert!(matches!(
                cursor.read(
                    || owner.get(),
                    || {
                        updates += 1;
                        SlintPendingView::Empty
                    }
                ),
                SlintPendingRead::Snapshot(_)
            ));
        }
        assert_eq!(updates, 3);
    }

    #[test]
    fn busy_or_mid_read_owner_change_never_republishes_old_data() {
        let mut cursor = SlintPendingCursor::default();
        let owner = Cell::new(PendingStamp {
            busy: true,
            ..stamp()
        });
        assert_eq!(
            cursor.read(|| owner.get(), || panic!()),
            SlintPendingRead::Superseded
        );
        assert_eq!(
            cursor.read(|| owner.get(), || panic!()),
            SlintPendingRead::Unchanged
        );
        owner.set(stamp());
        assert_eq!(
            cursor.read(
                || owner.get(),
                || {
                    owner.set(PendingStamp {
                        runtime_generation: 8,
                        ..stamp()
                    });
                    SlintPendingView::SavedNodes(42)
                }
            ),
            SlintPendingRead::Superseded
        );
        assert!(matches!(
            cursor.read(|| owner.get(), || SlintPendingView::NativeRetirement),
            SlintPendingRead::Snapshot(SlintPendingSnapshot {
                view: SlintPendingView::NativeRetirement,
                ..
            })
        ));
    }

    #[test]
    fn stopped_snapshot_cannot_report_saved_node_debt_but_preserves_native_retirement() {
        let mut cursor = SlintPendingCursor::default();
        let mut stopped = PendingStamp {
            running: false,
            ..stamp()
        };
        assert!(matches!(
            cursor.read(|| stopped, || SlintPendingView::SavedNodes(4)),
            SlintPendingRead::Snapshot(SlintPendingSnapshot {
                view: SlintPendingView::Empty,
                ..
            })
        ));
        stopped.publication += 1;
        assert!(matches!(
            cursor.read(|| stopped, || SlintPendingView::NativeRetirement),
            SlintPendingRead::Snapshot(SlintPendingSnapshot {
                view: SlintPendingView::NativeRetirement,
                ..
            })
        ));
    }

    #[test]
    fn zero_node_config_debt_and_native_closure_have_distinct_meanings() {
        use SlintPendingView::*;
        let view = SlintPendingView::from_facts;
        assert_eq!(view(0, 0, 0, false, false, false), Empty);
        assert_eq!(view(1, 2, 3, true, true, false), SavedNodes(6));
        assert_eq!(view(0, 0, 0, true, true, false), SavedConfig);
        assert_eq!(view(0, 0, 0, false, true, false), Unconfirmed);
        assert_eq!(view(2, 0, 0, true, true, true), NativeRetirement);
    }
}
