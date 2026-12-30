#[cfg(desktop)]
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

#[cfg(desktop)]
use polaris_slint_desktop_surface::{NodeMeasurementRecovery, NodeMeasurementRecoveryAction};

use crate::i18n::Lang;
use slint::SharedString;

use super::{actions, words};

pub(super) fn skipped_detail(lang: Lang, reason: &str) -> SharedString {
    match reason {
        "notInPool" => words(lang, "nodes", "speedTestSkipped")
            .replace("{{count}}", "1")
            .into(),
        "tsNotReady" => words(lang, "nodes", "speedTestSkippedTsNotReady")
            .replace("{{count}}", "1")
            .into(),
        "dirty" => words(lang, "nodes", "speedTestSkippedDirty").into(),
        _ => SharedString::default(),
    }
}

#[cfg(desktop)]
pub(in crate::slint_host) const RECOVERY_VISIBILITY: Duration = Duration::from_secs(15);

#[cfg(desktop)]
pub(in crate::slint_host) struct RecoveryOffer {
    pub run_id: String,
    pub expires_at: Instant,
    cancelled: bool,
    message: String,
    resume: Vec<String>,
    retry: Vec<String>,
}

#[cfg(desktop)]
impl RecoveryOffer {
    pub(in crate::slint_host) fn from_receipt(
        receipt: &actions::ManualMeasurementReceipt,
        progress: &actions::MeasurementProgress,
        requested: &[String],
        message: String,
        now: Instant,
    ) -> Option<Self> {
        use actions::{MeasurementOutcome::Interrupted, MeasurementProgress::Counts};
        if requested.len() <= 1 || !matches!(receipt.outcome, Interrupted) {
            return None;
        }
        let mut resume = Vec::new();
        let mut retry = Vec::new();
        if let Counts {
            tested,
            total,
            done: Some(done),
            ..
        } = progress
        {
            if *total > 1 && *tested < *total && done.interrupted && done.run_id == receipt.run_id {
                let original = requested.iter().map(String::as_str).collect::<HashSet<_>>();
                retry = intersect_ids(&done.server_ids, &original);
                let remaining_scope = if done.server_ids.is_empty() {
                    original
                } else {
                    retry.iter().map(String::as_str).collect()
                };
                resume = intersect_ids(&done.pending, &remaining_scope);
                resume.retain(|id| !receipt.results.contains_key(id));
                if resume.len() == retry.len() {
                    resume.clear();
                }
            }
        }
        Some(Self {
            run_id: receipt.run_id.clone(),
            expires_at: now + RECOVERY_VISIBILITY,
            cancelled: interruption_reason(receipt, progress) == Some("cancelled"),
            message,
            resume,
            retry,
        })
    }

    pub(in crate::slint_host) fn model(&self, lang: Lang) -> NodeMeasurementRecovery {
        NodeMeasurementRecovery {
            run_id: self.run_id.as_str().into(),
            message: self.message.as_str().into(),
            cancelled: self.cancelled,
            resume_label: if self.resume.is_empty() {
                ""
            } else {
                words(lang, "nodes", "speedTestResume")
            }
            .into(),
            retry_label: if self.retry.is_empty() {
                ""
            } else {
                words(lang, "nodes", "speedTestRetry")
            }
            .into(),
            dismiss_label: words(lang, "nodes", "speedTestDismiss").into(),
        }
    }

    pub(in crate::slint_host) fn scope(&self, action: NodeMeasurementRecoveryAction) -> &[String] {
        match action {
            NodeMeasurementRecoveryAction::Resume => &self.resume,
            NodeMeasurementRecoveryAction::Retry => &self.retry,
            NodeMeasurementRecoveryAction::Dismiss => &[],
        }
    }

    pub(in crate::slint_host) fn is_current(&self, run_id: &str, now: Instant) -> bool {
        self.run_id == run_id && now < self.expires_at
    }
}

#[cfg(desktop)]
pub(in crate::slint_host) fn intersect_ids(
    scope: &[String],
    eligible: &HashSet<&str>,
) -> Vec<String> {
    let mut seen = HashSet::new();
    scope
        .iter()
        .filter(|id| eligible.contains(id.as_str()) && seen.insert(id.as_str()))
        .cloned()
        .collect()
}

pub(in crate::slint_host) fn measurement_progress(
    lang: Lang,
    progress: &actions::MeasurementProgress,
) -> String {
    use actions::MeasurementProgress::*;
    match progress {
        Preparing => words(lang, "mobileSpeedTest", "preparing").into(),
        Connecting => words(lang, "prerequisite", "preparingConnection").into(),
        WaitingForReady => words(lang, "prerequisite", "waitingForReady").into(),
        Counts {
            tested, total, ok, ..
        } => format!(
            "{} · {}",
            measurement_fraction(lang, "speedTestingNodes", *tested, *total),
            measured_counts(lang, *tested, *ok),
        ),
    }
}

pub(in crate::slint_host) fn measurement_error(lang: Lang, code: Option<&str>) -> &'static str {
    #[cfg(target_os = "ios")]
    if let Some(message) = crate::slint_ios::vpn_start_permission_text(lang, code) {
        return message;
    }
    let (section, key) = match code.unwrap_or_default() {
        "IOS_READY_UNKNOWN" | "apiViewStale" | "readyUnknown" => ("prerequisite", "readyUnknown"),
        "IOS_START_CANCELLED" | "cancelled" => ("prerequisite", "cancelled"),
        "configurationPending" | "unsavedConfiguration" => ("prerequisite", "saveConfiguration"),
        "ANDROID_NATIVE_LEDGER_CAPACITY_CLOSED" => ("errors", "androidNativeCapacityClosed"),
        "SYSTEM_INTERFACE_UNSUPPORTED" => ("errors", "systemInterfaceUnsupported"),
        "SPEEDTEST_NO_ACTIVE_EXIT" => ("nodes", "speedTestNoActiveExit"),
        "SPEEDTEST_PROBE_POOL_UNWIRED" => ("nodes", "speedTestOnlyActive"),
        "SPEEDTEST_NONE_IN_POOL" | "SPEEDTEST_TEMP_CORE_NONE_TESTABLE" => {
            ("nodes", "speedTestNotApplicable")
        }
        "SPEEDTEST_TEMP_CORE_OVERSIZED" => ("nodes", "speedTestTooManyNaive"),
        "SPEEDTEST_ALL_DIRTY" => ("nodes", "speedTestSkippedDirty"),
        "SPEEDTEST_TS_NOT_READY" => ("nodes", "speedTestBlockedTsCoreNotReady"),
        "SPEED_TEST_URL_INVALID" => ("errors", "speedTestUrlInvalid"),
        _ => ("nodes", "speedTestInterrupted"),
    };
    words(lang, section, key)
}

pub(in crate::slint_host) fn measurement_feedback(
    lang: Lang,
    receipt: &actions::ManualMeasurementReceipt,
    progress: &actions::MeasurementProgress,
    requested: usize,
) -> String {
    let mut lines = Vec::new();
    if matches!(receipt.outcome, actions::MeasurementOutcome::Interrupted) {
        let key = match interruption_reason(receipt, progress) {
            Some("core_exited") => "speedTestCoreExited",
            Some("core_unresponsive") => "speedTestCoreUnresponsive",
            Some("cancelled") => "speedTestCancelled",
            Some("preempted") => "speedTestPreempted",
            Some("native_pending") => "speedTestNativePending",
            _ => "speedTestInterrupted",
        };
        lines.push(words(lang, "nodes", key).into());
        if let (
            true,
            actions::MeasurementProgress::Counts {
                tested,
                total,
                done,
                ..
            },
        ) = (requested > 1, progress)
        {
            lines.push(measurement_fraction(
                lang,
                "speedTestInterruptedSummary",
                *tested,
                *total,
            ));
            if let Some(count) = done
                .as_ref()
                .filter(|done| done.interrupted && done.run_id == receipt.run_id)
                .map(|done| done.pending.len())
                .filter(|count| *count > 0)
            {
                lines.push(
                    words(lang, "mobileSpeedTest", "pendingCount")
                        .replace("{{count}}", &count.to_string()),
                );
            }
        }
    } else if cfg!(desktop) && requested > 1 {
        lines.push(words(lang, "nodes", "speedTestDone").into());
        let tested = receipt.results.len() as u64;
        let ok = receipt
            .results
            .values()
            .filter(|latency| **latency >= 0)
            .count() as u64;
        lines.push(measured_counts(lang, tested, ok));
    }
    for (key, count) in [
        ("speedTestSkipped", receipt.not_in_pool.len()),
        ("speedTestSkippedTsNotReady", receipt.ts_not_ready.len()),
        ("speedTestSkippedDirty", receipt.dirty.len()),
    ] {
        if count > 0 {
            lines.push(words(lang, "nodes", key).replace("{{count}}", &count.to_string()));
        }
    }
    if !receipt.system_interface_blocked.is_empty() {
        lines.push(words(lang, "errors", "systemInterfaceUnsupported").into());
    }
    // A network change can invalidate the only sample even for Test All.
    if cfg!(mobile) && lines.is_empty() && receipt.results.is_empty() {
        return words(lang, "dashboardTools", "interrupted").into();
    }
    lines.join("\n")
}

fn interruption_reason<'a>(
    receipt: &'a actions::ManualMeasurementReceipt,
    progress: &'a actions::MeasurementProgress,
) -> Option<&'a str> {
    receipt.reason.as_deref().or(match progress {
        actions::MeasurementProgress::Counts { reason, .. } => reason.as_deref(),
        _ => None,
    })
}

fn measurement_fraction(lang: Lang, key: &str, tested: u64, total: u64) -> String {
    words(lang, "nodes", key)
        .replace("{{tested}}", &tested.to_string())
        .replace("{{total}}", &total.to_string())
}

fn measured_counts(lang: Lang, tested: u64, ok: u64) -> String {
    words(lang, "mobileSpeedTest", "measuredCounts")
        .replace("{{ok}}", &ok.to_string())
        .replace("{{failed}}", &tested.saturating_sub(ok).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn interrupted_single_test_keeps_reason_without_batch_counts() {
        let receipt = serde_json::from_value(json!({
            "runId":"8", "outcome":"interrupted", "reason":"core_exited", "results":{},
        }))
        .unwrap();
        let progress = actions::MeasurementProgress::Counts {
            tested: 0,
            total: 1,
            ok: 0,
            reason: None,
            done: None,
        };
        assert_eq!(
            measurement_feedback(Lang::EnUS, &receipt, &progress, 1),
            words(Lang::EnUS, "nodes", "speedTestCoreExited")
        );
    }

    #[test]
    fn completed_batch_keeps_skipped_reasons_and_only_desktop_summarizes_results() {
        let receipt = serde_json::from_value(json!({
            "runId":"1", "outcome":"completed", "results":{"success": 40, "failed": -1},
            "notInPool":["unadmitted"], "tsNotReady":["signed-out"], "dirty":["changed"]
        }))
        .unwrap();
        let text = measurement_feedback(
            Lang::EnUS,
            &receipt,
            &actions::MeasurementProgress::Preparing,
            5,
        );
        assert_eq!(text.contains("Succeeded 1 · Failed 1"), !cfg!(mobile));
        assert!(text.contains("outside the running core's test pool: 1"));
        assert!(text.contains("1 Tailscale node"));
        assert!(text.contains("changes that haven’t taken effect"));
        assert!(!text.contains("{{"));
    }

    #[cfg(desktop)]
    #[test]
    fn cancelled_batch_offers_only_unmeasured_ids_and_keeps_the_original_retry_order() {
        let receipt = serde_json::from_value(json!({
            "runId":"7", "outcome":"interrupted", "reason":"cancelled", "results":{"done":30},
        }))
        .unwrap();
        let progress = actions::MeasurementProgress::Counts {
            tested: 1,
            total: 2,
            ok: 1,
            reason: None,
            done: Some(actions::MeasurementDone {
                run_id: "7".into(),
                interrupted: true,
                server_ids: ["pending", "done", "foreign"].map(str::to_owned).to_vec(),
                pending: ["pending", "done", "foreign", "pending"]
                    .map(str::to_owned)
                    .to_vec(),
            }),
        };
        let now = Instant::now();
        let offer = RecoveryOffer::from_receipt(
            &receipt,
            &progress,
            &["done".into(), "pending".into()],
            "Cancelled".into(),
            now,
        )
        .unwrap();
        assert!(offer.cancelled);
        assert_eq!(offer.expires_at, now + Duration::from_secs(15));
        assert!(offer.is_current("7", now));
        assert!(!offer.is_current("8", now));
        assert!(!offer.is_current("7", offer.expires_at));
        assert_eq!(
            offer.scope(NodeMeasurementRecoveryAction::Resume),
            ["pending"]
        );
        assert_eq!(
            offer.scope(NodeMeasurementRecoveryAction::Retry),
            ["pending", "done"]
        );
        assert_eq!(
            intersect_ids(&offer.retry, &HashSet::from(["done", "replacement-id"])),
            ["done"]
        );
        assert!(intersect_ids(&offer.resume, &HashSet::from(["replacement-id"])).is_empty());
    }

    #[cfg(desktop)]
    #[test]
    fn untouched_batch_offers_only_retry_and_mismatched_run_offers_no_action() {
        let receipt =
            serde_json::from_value(json!({"runId":"7", "outcome":"interrupted"})).unwrap();
        let request = ["first".into(), "second".into()];
        let progress = |run_id: &str| actions::MeasurementProgress::Counts {
            tested: 0,
            total: 2,
            ok: 0,
            reason: None,
            done: Some(actions::MeasurementDone {
                run_id: run_id.into(),
                interrupted: true,
                server_ids: request.to_vec(),
                pending: request.to_vec(),
            }),
        };
        let summary = |id| measurement_feedback(Lang::EnUS, &receipt, &progress(id), request.len());
        assert_ne!(
            summary("7"),
            summary("8"),
            "pending count belongs to the matching run"
        );
        let now = Instant::now();
        let offer =
            RecoveryOffer::from_receipt(&receipt, &progress("7"), &request, String::new(), now)
                .unwrap();
        assert!(offer.resume.is_empty());
        assert_eq!(offer.retry, request);
        let newer =
            RecoveryOffer::from_receipt(&receipt, &progress("8"), &request, String::new(), now)
                .unwrap();
        assert!(newer.resume.is_empty() && newer.retry.is_empty());
        assert!(RecoveryOffer::from_receipt(
            &receipt,
            &progress("7"),
            &request[..1],
            String::new(),
            now
        )
        .is_none());
    }
}
