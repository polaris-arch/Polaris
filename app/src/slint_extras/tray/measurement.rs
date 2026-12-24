//! Present the admitted tray run in the main window without starting it again.
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};

use serde_json::Value;

use crate::{
    events::channel::{EVENT_SPEED_TEST_DONE, EVENT_SPEED_TEST_PROGRESS},
    slint_host::actions::{ManualMeasurementReceipt, MeasurementProgress},
};

#[derive(Default)]
pub(crate) struct TrayMeasurements(Mutex<Option<TrayMeasurement>>);

struct TrayMeasurement {
    run_id: u64,
    requested: Arc<[String]>,
    progress: Arc<MeasurementProgress>,
    finished: Option<(Instant, ManualMeasurementReceipt)>,
}

pub(crate) enum TrayMeasurementRead {
    Progress {
        run_id: u64,
        progress: Arc<MeasurementProgress>,
    },
    Finished {
        requested: Arc<[String]>,
        progress: Arc<MeasurementProgress>,
        receipt: ManualMeasurementReceipt,
        at: Instant,
    },
}

impl TrayMeasurements {
    pub(super) fn publish(&self, run: &AtomicU64, ids: &Arc<[String]>, event: &str, frame: &Value) {
        if event != EVENT_SPEED_TEST_PROGRESS && event != EVENT_SPEED_TEST_DONE {
            return;
        }
        let Some(run_id) = frame["runId"]
            .as_str()
            .and_then(|id| id.parse::<u64>().ok())
            .filter(|&id| id > 0)
        else {
            return;
        };
        let Ok(mut slot) = self.0.lock() else {
            return;
        };
        if event == EVENT_SPEED_TEST_PROGRESS && frame["phase"] == "started" {
            run.store(run_id, Ordering::Relaxed);
            *slot = Some(TrayMeasurement {
                run_id,
                requested: ids.clone(),
                progress: Arc::default(),
                finished: None,
            });
        } else if let Some(current) = slot.as_mut().filter(|current| {
            current.run_id == run_id
                && run.load(Ordering::Relaxed) == run_id
                && current.finished.is_none()
        }) {
            if let Some(progress) = MeasurementProgress::from_event(event, frame) {
                current.progress = Arc::new(progress);
            }
        }
    }

    pub(super) fn finish(&self, run_id: u64, receipt: Option<ManualMeasurementReceipt>) {
        let Ok(mut slot) = self.0.lock() else {
            return;
        };
        let Some(current) = slot.as_mut().filter(|current| current.run_id == run_id) else {
            return;
        };
        if let Some(receipt) =
            receipt.filter(|receipt| receipt.run_id.parse::<u64>().ok() == Some(run_id))
        {
            current.finished = Some((Instant::now(), receipt));
        } else {
            slot.take();
        }
    }

    pub(crate) fn read(&self) -> Option<TrayMeasurementRead> {
        let mut slot = self.0.lock().ok()?;
        let current = slot.as_ref()?;
        if current.finished.is_none() {
            return Some(TrayMeasurementRead::Progress {
                run_id: current.run_id,
                progress: current.progress.clone(),
            });
        }
        let TrayMeasurement {
            requested,
            progress,
            finished,
            ..
        } = slot.take()?;
        let (at, receipt) = finished?;
        Some(TrayMeasurementRead::Finished {
            requested,
            progress,
            receipt,
            at,
        })
    }

    pub(crate) fn clear(&self) {
        if let Ok(mut slot) = self.0.lock() {
            slot.take();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn started(slot: &TrayMeasurements, run: &AtomicU64, ids: &Arc<[String]>, id: &str) {
        slot.publish(
            run,
            ids,
            EVENT_SPEED_TEST_PROGRESS,
            &json!({"phase":"started", "runId":id}),
        );
    }

    #[test]
    fn tray_frame_and_receipt_reach_the_consumer_once_for_the_same_run() {
        let slot = TrayMeasurements::default();
        let run = AtomicU64::new(0);
        let ids = Arc::from(["one".to_owned(), "two".to_owned()]);
        started(&slot, &run, &ids, "7");
        let done = json!({
            "runId":"7", "outcome":"interrupted", "tested":1, "total":2, "ok":1,
            "serverIds":["one", "two"], "pending":["two"],
        });
        slot.publish(&run, &ids, EVENT_SPEED_TEST_DONE, &done);
        let receipt = ManualMeasurementReceipt::from_response(json!({
            "runId":"7", "outcome":"interrupted", "results":{"one":35},
        }));
        slot.finish(run.load(Ordering::Relaxed), receipt);
        let Some(TrayMeasurementRead::Finished {
            receipt,
            progress,
            requested,
            ..
        }) = slot.read()
        else {
            panic!("the admitted run's receipt is available");
        };
        assert_eq!(receipt.run_id, "7");
        assert_eq!(&*requested, &*ids);
        assert!(
            matches!(&*progress, MeasurementProgress::Counts { done: Some(frame), .. }
            if frame.run_id == receipt.run_id && frame.pending == ["two"])
        );
        assert!(slot.read().is_none());
    }

    #[test]
    fn a_late_tray_finish_cannot_replace_the_newer_run() {
        let slot = TrayMeasurements::default();
        let ids = Arc::from(["one".to_owned(), "two".to_owned()]);
        let old = AtomicU64::new(0);
        started(&slot, &old, &ids, "7");
        let new = AtomicU64::new(0);
        started(&slot, &new, &ids, "8");
        let stale = json!({"runId":"7","tested":1,"total":2,"ok":1});
        slot.publish(&old, &ids, EVENT_SPEED_TEST_PROGRESS, &stale);
        slot.finish(old.load(Ordering::Relaxed), None);
        assert!(
            matches!(slot.read(), Some(TrayMeasurementRead::Progress { run_id: 8, progress })
            if matches!(&*progress, MeasurementProgress::Preparing))
        );
    }
}
