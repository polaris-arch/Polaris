//! Process-wide update progress. The operation supplies a host observer;
//! the process owner stores the latest frame but never retains that observer.

use serde_json::Value;
use std::sync::{Arc, Mutex};

/// Opaque identity of a stored progress publication. Equal frame contents
/// from two publications, or from two runtimes, are not the same receipt.
/// Only the feed can mint this process-local identity.
///
/// ```compile_fail,E0423
/// use polaris_updater::progress::ProgressReceipt;
/// fn forge() {
///     let _forged = ProgressReceipt(Default::default());
/// }
/// ```
///
/// ```compile_fail,E0277
/// use polaris_updater::progress::ProgressReceipt;
/// fn send_as_json(receipt: ProgressReceipt) {
///     let _ = serde_json::to_value(receipt);
/// }
/// ```
#[derive(Clone)]
pub struct ProgressReceipt(Arc<Value>);

/// Read-only presentation data. No package path, download target, error
/// diagnostic or integrity state leaves the updater through this projection.
///
/// A host attaches a read-only view to its existing updater feed only after
/// it has a real mounted consumer. Keep the feed and mount identity in the
/// host; hand the view only the typed projection. At GUI delivery check the
/// current mount and publication; discard expired deliveries and detach the
/// observer on unmount. A current check is point-in-time, not a lock across
/// rendering: newer publications still require their own delivery. No
/// publication (or unknown frame) makes no display claim.
///
/// ```
/// use polaris_updater::progress::{ProgressDisplay, ProgressFeed};
///
/// fn deliver(
///     feed: &ProgressFeed,
///     mount_is_current: impl FnOnce() -> bool,
///     render: impl FnOnce(ProgressDisplay<'_>),
/// ) {
///     let Some(receipt) = feed.receipt() else { return };
///     if !mount_is_current() || !feed.is_current(&receipt) {
///         return;
///     }
///     if let Some(display) = receipt.display() {
///         render(display);
///     }
/// }
///
/// let feed = ProgressFeed::default();
/// deliver(&feed, || true, |_| panic!("no publication must not render"));
/// feed.publish(serde_json::json!({"status":"downloading","percentage":37}), |_| {});
/// deliver(&feed, || false, |_| panic!("detached mount must not render"));
/// deliver(&feed, || true, |display| assert_eq!(display.percentage, Some(37)));
/// ```
///
/// ```compile_fail,E0609
/// use polaris_updater::progress::ProgressDisplay;
/// fn raw_package_path(display: ProgressDisplay<'_>) {
///     let _ = display.file_path;
/// }
/// ```
///
/// ```compile_fail,E0515
/// use polaris_updater::progress::{ProgressDisplay, ProgressFeed};
/// fn outlive_receipt(feed: &ProgressFeed) -> Option<ProgressDisplay<'static>> {
///     let receipt = feed.receipt()?;
///     receipt.display()
/// }
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct ProgressDisplay<'receipt> {
    pub phase: ProgressDisplayPhase,
    pub version: Option<&'receipt str>,
    pub percentage: Option<u8>,
    pub received_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressDisplayPhase {
    Downloading,
    Downloaded,
    Failed,
}

impl ProgressReceipt {
    /// Project only the immutable publication described by this receipt.
    /// Unknown frames have no display projection; they are not idle frames.
    #[must_use]
    pub fn display(&self) -> Option<ProgressDisplay<'_>> {
        let frame = &*self.0;
        let phase = match frame.get("status")?.as_str()? {
            "downloading" => ProgressDisplayPhase::Downloading,
            "downloaded" => ProgressDisplayPhase::Downloaded,
            "error" => ProgressDisplayPhase::Failed,
            _ => return None,
        };
        let manifest = frame.get("updateInfo");
        Some(ProgressDisplay {
            phase,
            version: manifest
                .and_then(|m| m.get("version"))
                .and_then(Value::as_str),
            percentage: frame
                .get("percentage")
                .and_then(Value::as_u64)
                .and_then(|n| u8::try_from(n).ok())
                .filter(|&n| n <= 100),
            received_bytes: frame.get("receivedBytes").and_then(Value::as_u64),
            total_bytes: manifest
                .and_then(|m| m.get("fileSize"))
                .and_then(Value::as_u64),
        })
    }
}

#[derive(Default)]
pub struct ProgressFeed {
    latest: Mutex<Option<ProgressReceipt>>,
}

impl ProgressFeed {
    /// No progress is represented by None, not by a fabricated idle event.
    #[must_use]
    pub fn snapshot(&self) -> Option<Value> {
        self.receipt().map(|receipt| receipt.0.as_ref().clone())
    }

    /// Capture the current publication without exporting its raw payload.
    #[must_use]
    pub fn receipt(&self) -> Option<ProgressReceipt> {
        self.latest.lock().ok()?.clone()
    }

    /// Does the owner still hold this publication? A lost or replaced
    /// owner fails closed. This is not a window-mount or operation receipt.
    #[must_use]
    pub fn is_current(&self, receipt: &ProgressReceipt) -> bool {
        self.latest
            .lock()
            .ok()
            .and_then(|latest| latest.as_ref().map(|now| Arc::ptr_eq(&now.0, &receipt.0)))
            .unwrap_or(false)
    }

    /// Store the same facts delivered to the observer. The observer may
    /// synchronously read the feed or notify a window, so no mutex is held
    /// during delivery. An unwound observer cannot poison the snapshot.
    pub fn publish(&self, frame: Value, observer: impl FnOnce(Value)) {
        self.publish_with_receipt(frame, |payload, _| observer(payload));
    }

    /// An in-process observer can receive the exact receipt that this call
    /// stored, not whichever receipt happens to be current when it runs.
    /// A failed store still delivers the legacy frame, but without a receipt.
    pub fn publish_with_receipt(
        &self,
        frame: Value,
        observer: impl FnOnce(Value, Option<ProgressReceipt>),
    ) {
        let receipt = self.latest.lock().ok().map(|mut latest| {
            let receipt = ProgressReceipt(Arc::new(frame.clone()));
            *latest = Some(receipt.clone());
            receipt
        });
        observer(frame, receipt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::Cell;
    use std::sync::Arc;

    #[test]
    fn publishes_one_exact_frame_after_storing_it_without_holding_the_lock() {
        let feed = ProgressFeed::default();
        let frame = json!({"status": "downloading", "percentage": 23, "receivedBytes": 12});
        let calls = Cell::new(0);

        assert!(feed.snapshot().is_none());
        feed.publish(frame.clone(), |out| {
            calls.set(calls.get() + 1);
            assert_eq!(out, frame);
            assert_eq!(feed.snapshot(), Some(out));
        });
        assert_eq!(calls.get(), 1);
        assert_eq!(feed.snapshot(), Some(frame));
    }

    #[test]
    fn equal_frames_and_other_feeds_cannot_reuse_a_publication_receipt() {
        let feed = ProgressFeed::default();
        let other = ProgressFeed::default();
        let frame = json!({"status": "downloading", "percentage": 23});
        assert!(feed.receipt().is_none());
        feed.publish(frame.clone(), |_| {});
        let first = feed.receipt().unwrap();
        assert!(feed.is_current(&first.clone()));
        other.publish(frame.clone(), |_| {});
        assert!(!other.is_current(&first));
        assert!(feed.is_current(&first));
        feed.publish(frame.clone(), |_| {});
        assert!(!feed.is_current(&first));
        assert!(feed.is_current(&feed.receipt().unwrap()));
        assert_eq!(feed.snapshot(), Some(frame));
    }

    #[test]
    fn newer_publication_invalidates_a_delayed_observer() {
        let feed = ProgressFeed::default();
        let first = json!({"status": "downloading", "percentage": 48});
        let terminal = json!({"status": "downloaded", "filePath": "/fixture.pkg"});
        feed.publish(first.clone(), |old_frame| {
            let stale = feed.receipt().unwrap();
            feed.publish(terminal.clone(), |frame| {
                assert_eq!(frame, terminal);
                assert!(feed.is_current(&feed.receipt().unwrap()));
            });
            assert_eq!(old_frame, first); // Existing observers still receive the same bytes.
            assert!(!feed.is_current(&stale));
            assert_eq!(feed.snapshot(), Some(terminal));
        });
    }

    #[test]
    fn delayed_observer_preserves_its_exact_display_publication() {
        let feed = ProgressFeed::default();
        let old = json!({
            "status":"downloading", "percentage":48, "receivedBytes":11,
            "updateInfo":{"version":"v1.2.3","fileSize":37,"downloadUrl":"/fixture/private"}
        });
        let newer = json!({
            "status":"downloaded", "percentage":100, "filePath":"/fixture/private",
            "verified": true, "updateInfo":{"version":"v1.2.4","fileSize":53}
        });
        feed.publish_with_receipt(old.clone(), |payload, receipt| {
            feed.publish_with_receipt(newer.clone(), |latest, new_receipt| {
                assert_eq!(latest, newer);
                let new_receipt = new_receipt.unwrap();
                assert!(feed.is_current(&new_receipt));
                assert_eq!(
                    new_receipt.display().unwrap().phase,
                    ProgressDisplayPhase::Downloaded
                );
            });
            assert_eq!(payload, old);
            let receipt = receipt.unwrap();
            assert!(!feed.is_current(&receipt));
            assert_eq!(
                receipt.display(),
                Some(ProgressDisplay {
                    phase: ProgressDisplayPhase::Downloading,
                    version: Some("v1.2.3"),
                    percentage: Some(48),
                    received_bytes: Some(11),
                    total_bytes: Some(37),
                })
            );
            assert_eq!(feed.snapshot(), Some(newer));
        });
    }

    #[test]
    fn display_does_not_invent_a_phase_or_accept_out_of_range_percentage() {
        let feed = ProgressFeed::default();
        feed.publish(json!({"status":"idle"}), |_| {});
        assert!(feed.receipt().unwrap().display().is_none());
        feed.publish(
            json!({"status":"error","percentage":101,"errorDetail":"/fixture/private"}),
            |_| {},
        );
        let receipt = feed.receipt().unwrap();
        assert_eq!(
            receipt.display(),
            Some(ProgressDisplay {
                phase: ProgressDisplayPhase::Failed,
                version: None,
                percentage: None,
                received_bytes: None,
                total_bytes: None,
            })
        );
    }

    #[test]
    fn failed_store_does_not_mint_a_receipt_or_block_legacy_delivery() {
        let feed = ProgressFeed::default();
        let _ = std::panic::catch_unwind(|| {
            let _lock = feed.latest.lock().unwrap();
            panic!("test store failure");
        });
        let frame = json!({"status":"downloaded"});
        feed.publish_with_receipt(frame.clone(), |payload, receipt| {
            assert_eq!(payload, frame);
            assert!(receipt.is_none());
        });
        assert!(feed.snapshot().is_none());
    }

    #[test]
    fn replacing_a_view_does_not_clear_or_reemit_the_process_terminal_receipt() {
        let feed = Arc::new(ProgressFeed::default());
        let observer_feed = Arc::clone(&feed);
        observer_feed.publish(json!({"status":"downloading","percentage": 48}), |_| {});
        let terminal =
            json!({"status":"downloaded","filePath":"/fake/fixture.pkg","verified":true});
        observer_feed.publish(terminal.clone(), |_| {});
        drop(observer_feed);
        let rebuilt_view = Arc::clone(&feed);
        assert_eq!(rebuilt_view.snapshot(), Some(terminal));
        assert!(ProgressFeed::default().snapshot().is_none());
    }

    #[test]
    fn failed_delivery_does_not_poison_later_progress() {
        let feed = ProgressFeed::default();
        let lost = std::panic::catch_unwind(|| {
            feed.publish(json!({"status":"error","errorCode":"fixture"}), |_| {
                panic!("test host disappeared")
            });
        });
        assert!(lost.is_err());
        assert_eq!(feed.snapshot().unwrap()["status"], "error");
        feed.publish(json!({"status":"downloading"}), |_| {});
        assert_eq!(feed.snapshot().unwrap()["status"], "downloading");
    }
}
