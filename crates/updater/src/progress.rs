//! Process-wide update progress. The operation supplies a host observer;
//! the process owner stores the latest frame but never retains that observer.

use serde_json::Value;
use std::sync::{Arc, Mutex};

/// Opaque identity of a stored progress publication. Equal frame contents
/// from two publications, or from two runtimes, are not the same receipt.
#[derive(Clone)]
pub struct ProgressReceipt(Arc<Value>);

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
        if let Ok(mut latest) = self.latest.lock() {
            *latest = Some(ProgressReceipt(Arc::new(frame.clone())));
        }
        observer(frame);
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
