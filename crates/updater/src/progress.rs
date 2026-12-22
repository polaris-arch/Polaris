//! Process-wide update progress. The operation supplies a host observer;
//! the process owner stores the latest frame but never retains that observer.

use serde_json::Value;
use std::sync::Mutex;

#[derive(Default)]
pub struct ProgressFeed {
    latest: Mutex<Option<Value>>,
}

impl ProgressFeed {
    /// No progress is represented by None, not by a fabricated idle event.
    #[must_use]
    pub fn snapshot(&self) -> Option<Value> {
        self.latest.lock().ok()?.clone()
    }

    /// Store the same facts delivered to the observer. The observer may
    /// synchronously read the feed or notify a window, so no mutex is held
    /// during delivery. An unwound observer cannot poison the snapshot.
    pub fn publish(&self, frame: Value, observer: impl FnOnce(Value)) {
        if let Ok(mut latest) = self.latest.lock() {
            *latest = Some(frame.clone());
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
