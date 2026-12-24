//! Process-owned update progress. Readers use receipts for the latest frame.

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
/// current mount and publication, and discard expired reads. A current check
/// is point-in-time, not a lock across rendering. Display only recognized
/// frames from an available publication.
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
/// let _ = feed.record(serde_json::json!({"status":"downloading","percentage":37}));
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
    /// Record a frame for readers and return its receipt if the feed is available.
    pub fn record(&self, frame: Value) -> Option<ProgressReceipt> {
        self.latest.lock().ok().map(|mut latest| {
            let receipt = ProgressReceipt(Arc::new(frame));
            *latest = Some(receipt.clone());
            receipt
        })
    }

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
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn equal_frames_and_other_feeds_cannot_reuse_a_publication_receipt() {
        let feed = ProgressFeed::default();
        let other = ProgressFeed::default();
        let frame = json!({"status": "downloading", "percentage": 23});
        assert!(feed.receipt().is_none());
        let first = feed.record(frame.clone()).unwrap();
        assert!(feed.is_current(&first.clone()));
        let _ = other.record(frame.clone());
        assert!(!other.is_current(&first));
        assert!(feed.is_current(&first));
        let latest = feed.record(frame.clone()).unwrap();
        assert!(!feed.is_current(&first));
        assert!(feed.is_current(&latest));
        assert_eq!(feed.snapshot(), Some(frame));
    }

    #[test]
    fn older_receipt_keeps_its_display_without_changing_the_latest_publication() {
        let feed = ProgressFeed::default();
        let old = json!({
            "status":"downloading", "percentage":48, "receivedBytes":11,
            "updateInfo":{"version":"v1.2.3","fileSize":37,"downloadUrl":"/fixture/private"}
        });
        let newer = json!({
            "status":"downloaded", "percentage":100, "filePath":"/fixture/private",
            "verified": true, "updateInfo":{"version":"v1.2.4","fileSize":53}
        });
        let _ = feed.record(old);
        let receipt = feed.receipt().unwrap();
        let new_receipt = feed.record(newer.clone()).unwrap();
        assert!(feed.is_current(&new_receipt));
        assert_eq!(
            new_receipt.display().unwrap().phase,
            ProgressDisplayPhase::Downloaded
        );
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
    }

    #[test]
    fn display_does_not_invent_a_phase_or_accept_out_of_range_percentage() {
        let feed = ProgressFeed::default();
        let idle = feed.record(json!({"status":"idle"})).unwrap();
        assert!(idle.display().is_none());
        let receipt = feed
            .record(json!({"status":"error","percentage":101,"errorDetail":"/fixture/private"}))
            .unwrap();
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
    fn failed_store_does_not_mint_a_receipt() {
        let feed = ProgressFeed::default();
        let _ = std::panic::catch_unwind(|| {
            let _lock = feed.latest.lock().unwrap();
            panic!("test store failure");
        });
        assert!(feed.record(json!({"status":"downloaded"})).is_none());
        assert!(feed.receipt().is_none());
        assert!(feed.snapshot().is_none());
    }

    #[test]
    fn replacing_a_view_keeps_the_process_terminal_receipt() {
        let feed = Arc::new(ProgressFeed::default());
        let view = Arc::clone(&feed);
        let _ = feed.record(json!({"status":"downloading","percentage": 48}));
        assert!(view.receipt().is_some());
        let terminal =
            json!({"status":"downloaded","filePath":"/fake/fixture.pkg","verified":true});
        let receipt = feed.record(terminal.clone()).unwrap();
        drop(view);
        let rebuilt_view = Arc::clone(&feed);
        assert!(rebuilt_view.is_current(&receipt));
        assert_eq!(rebuilt_view.snapshot(), Some(terminal));
        assert!(ProgressFeed::default().snapshot().is_none());
    }
}
