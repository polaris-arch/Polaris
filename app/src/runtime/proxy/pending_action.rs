//! Apply of already-saved configuration. This is not the editor's unsaved
//! draft Reset, saved-settings Revert, or a capability to start a new Core.

use std::sync::Arc;

#[cfg(desktop)]
use super::runtime_config::TakeoverApplyOwner;
use super::ProxyLifecycleEvent;
use super::{runtime_config::RuntimeApplyResult, ProxyRuntime};

/// Identify an outstanding application by the receipt from its original
/// owner. Reading progress must never dispatch another Apply.
#[derive(Clone, Debug, Eq, PartialEq)]
enum PendingExecution {
    Core(String),
    Host(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PendingReadback {
    execution: PendingExecution,
    generation: u64,
    intent: u64,
}

impl PendingReadback {
    pub(crate) fn core(receipt: &RuntimeApplyResult) -> Option<Self> {
        let transaction = receipt
            .persistence_transaction_id
            .as_ref()
            .or(receipt.transaction_id.as_ref())?;
        if matches!(
            receipt.status,
            "conflict" | "rejected" | "skipped" | "cancelled" | "superseded"
        ) || receipt.configuration_durable == Some(true)
            || !(matches!(receipt.status, "hotDurabilityPending" | "unconfirmed")
                || receipt.configuration_durable == Some(false))
        {
            return None;
        }
        Self::new(receipt, PendingExecution::Core(transaction.clone()))
    }

    pub(crate) fn host(receipt: &RuntimeApplyResult) -> Option<Self> {
        let id = receipt.host_execution_id.clone()?;
        Self::new(receipt, PendingExecution::Host(id))
    }

    fn new(receipt: &RuntimeApplyResult, execution: PendingExecution) -> Option<Self> {
        Some(Self {
            execution,
            generation: receipt.runtime_generation?,
            intent: receipt.selection_intent_generation?,
        })
    }

    pub(crate) fn current(&self, runtime: &ProxyRuntime) -> bool {
        runtime.core_running()
            && runtime.core_generation() == self.generation
            && (matches!(self.execution, PendingExecution::Core(_))
                || runtime.selector_intent_is_current(self.intent))
    }

    pub(crate) fn owns(&self, receipt: &RuntimeApplyResult) -> bool {
        match &self.execution {
            PendingExecution::Core(id) => {
                if receipt.transaction_id.as_ref() != Some(id) {
                    return false;
                }
                if matches!(receipt.status, "conflict" | "rejected" | "skipped") {
                    return true;
                }
            }
            PendingExecution::Host(id) if receipt.host_execution_id.as_ref() != Some(id) => {
                return false
            }
            PendingExecution::Host(_) => {}
        }
        receipt.runtime_generation == Some(self.generation)
            && receipt.selection_intent_generation == Some(self.intent)
    }

    pub(crate) async fn read(self, runtime: &Arc<ProxyRuntime>) -> RuntimeApplyResult {
        match self.execution {
            PendingExecution::Core(id) => Box::pin(runtime.runtime_apply_status(id)).await,
            PendingExecution::Host(id) => Box::pin(runtime.runtime_host_apply_status(id)).await,
        }
    }
}

/// Typed Rust intent. Opaque confirmations and transaction IDs remain
/// in Rust and are checked by their original owners.
pub(crate) enum PendingApplyAction {
    ApplySaved(super::runtime_config::StagedSaveOwner),
    ConfirmRestart(String),
    RetryPersistence(String),
    ConfirmImpact(String),
    CancelImpact(String),
    CancelRestart(String),
    #[cfg(desktop)]
    ConfirmedTakeover(TakeoverApplyOwner),
}

/// A preserved exact reply plus the attribution needed only for a scheduled
/// restart. HOT durability, host-side work, and opaque confirmation fields
/// are intentionally neither flattened into nor confused with restart state.
pub(crate) struct PendingApplyDispatch {
    receipt: RuntimeApplyResult,
    pub(crate) restart: Option<PendingRestartExpectation>,
}

impl PendingApplyDispatch {
    pub(crate) fn into_native_receipt(
        self,
    ) -> (RuntimeApplyResult, Option<PendingRestartExpectation>) {
        (self.receipt, self.restart)
    }
}

/// Rust-side only: a scheduled Apply receipt does not settle a restart. The
/// application shell may retain this owner across window and tab changes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PendingRestartExpectation {
    apply_id: u64,
    scheduled_generation: u64,
    generation_floor: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PendingRestartState {
    Awaiting,
    Ready,
    Failed,
    Superseded,
}

impl PendingRestartExpectation {
    fn from_receipt(
        status: &str,
        apply_id: Option<u64>,
        scheduled_generation: Option<u64>,
    ) -> Option<Self> {
        if !matches!(status, "applied" | "deferred") {
            return None;
        }
        let apply_id = apply_id.filter(|id| *id != 0)?;
        let scheduled_generation = scheduled_generation.filter(|generation| *generation != 0)?;
        Some(Self {
            apply_id,
            scheduled_generation,
            generation_floor: scheduled_generation,
        })
    }

    #[cfg(test)]
    pub(crate) fn scheduled_for_test(apply_id: u64, generation: u64) -> Self {
        Self::from_receipt("applied", Some(apply_id), Some(generation)).unwrap()
    }

    pub(super) fn observe(
        &mut self,
        live_generation: u64,
        event: Option<&ProxyLifecycleEvent>,
    ) -> PendingRestartState {
        self.generation_floor = self.generation_floor.max(live_generation);
        let Some(event) = event.filter(|event| {
            event.main_generation != 0
                && event.main_generation == live_generation
                && live_generation == self.generation_floor
                && event.terminal
        }) else {
            return PendingRestartState::Awaiting;
        };
        // The watch retains only the latest event. An explicit start can replace
        // a stop between UI frames, but neither belongs to this Apply.
        if live_generation > self.scheduled_generation
            && ((event.kind == "stop" && event.phase == "stopped")
                || (event.kind == "start" && event.apply_id.is_none()))
        {
            return PendingRestartState::Superseded;
        }
        if event.kind != "restart" || event.apply_id != Some(self.apply_id) {
            return PendingRestartState::Awaiting;
        }
        match event.phase {
            // A real restart claims a new generation before publishing ready.
            // The scheduler can still refuse preflight in the old generation.
            "ready" if live_generation > self.scheduled_generation => PendingRestartState::Ready,
            "failed" => PendingRestartState::Failed,
            _ => PendingRestartState::Awaiting,
        }
    }
}

impl ProxyRuntime {
    /// Only check the original listeners shown in the review. The runtime
    /// independently rechecks ownership and retains any unresolved debts.
    pub(crate) async fn check_pending_listeners(
        self: &Arc<Self>,
        displayed: &[super::runtime_config::NativeRetirementDebt],
    ) -> super::PendingChangesSummary {
        for listener in displayed {
            Box::pin(self.runtime_native_retirement_status(listener.transaction_id.clone())).await;
        }
        self.pending_changes()
    }

    /// A reply saying a restart was scheduled is not a ready/stopped receipt;
    /// the shell must follow the actual attributed lifecycle event.
    pub(crate) async fn dispatch_pending_apply(
        self: &Arc<Self>,
        action: PendingApplyAction,
    ) -> PendingApplyDispatch {
        // Keep the existing indirection: the full branch futures are large,
        // particularly when constructed on a Win32 UI thread.
        #[cfg(desktop)]
        let confirmed_takeover = matches!(&action, PendingApplyAction::ConfirmedTakeover(_));
        #[cfg(not(desktop))]
        let confirmed_takeover = false;
        let native_staged_block = !confirmed_takeover
            && self.config.has_staged_pending()
            && !matches!(
                &action,
                PendingApplyAction::CancelImpact(_)
                    | PendingApplyAction::CancelRestart(_)
                    | PendingApplyAction::RetryPersistence(_)
            );
        let receipt = if native_staged_block {
            RuntimeApplyResult::status("blockedByStaged")
        } else {
            match action {
                #[cfg(desktop)]
                PendingApplyAction::ConfirmedTakeover(owner) => {
                    // The owner is from the save that the user confirmed.
                    let receipt = Box::pin(self.apply_owned_takeover(owner)).await;
                    Box::pin(self.apply_required_restart(receipt)).await
                }
                PendingApplyAction::CancelImpact(token) => {
                    self.cancel_runtime_impact_choice(&token)
                }
                PendingApplyAction::CancelRestart(token) => {
                    let receipt = self.cancel_runtime_restart_choice(&token);
                    self.push_pending_changes();
                    receipt
                }
                PendingApplyAction::ConfirmImpact(token) => {
                    Box::pin(self.confirm_runtime_impact_choice(token)).await
                }
                PendingApplyAction::RetryPersistence(transaction) => {
                    Box::pin(self.retry_runtime_persistence(transaction)).await
                }
                PendingApplyAction::ConfirmRestart(token) => {
                    Box::pin(self.apply_pending_transaction(Some(token))).await
                }
                PendingApplyAction::ApplySaved(saved) => {
                    Box::pin(self.apply_pending_saved(Some(saved))).await
                }
            }
        };
        let restart = PendingRestartExpectation::from_receipt(
            receipt.status,
            receipt.apply_id,
            receipt.scheduled_restart_generation,
        );
        PendingApplyDispatch { receipt, restart }
    }

    /// Reads the real lifecycle owner already used by runtime reconciliation,
    /// without subscribing or treating an unobserved terminal as success. A
    /// native shell must keep its existing no-proof timeout until an exact
    /// terminal lands. This API performs no dispatch or retry.
    pub(crate) fn observe_pending_restart(
        &self,
        expected: &mut PendingRestartExpectation,
    ) -> (PendingRestartState, u64) {
        let subject = self.runtime_apply_events.borrow();
        let generation = self.core_generation();
        (
            expected.observe(generation, subject.pending_lifecycle()),
            generation,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_status_reads_keep_core_and_host_ownership_separate() {
        let mut receipt = RuntimeApplyResult::status("hostEffectsPending");
        receipt.transaction_id = Some("tx".into());
        receipt.configuration_durable = Some(false);
        receipt.host_execution_id = Some("os".into());
        receipt.runtime_generation = Some(8);
        receipt.selection_intent_generation = Some(1);
        let core = PendingReadback::core(&receipt).unwrap();
        let host = PendingReadback::host(&receipt).unwrap();
        assert!(core.owns(&receipt) && host.owns(&receipt));
        receipt.host_execution_id = Some("other".into());
        assert!(core.owns(&receipt) && !host.owns(&receipt));
        receipt.host_execution_id = Some("os".into());
        receipt.selection_intent_generation = Some(2);
        assert!(!core.owns(&receipt) && !host.owns(&receipt));
        receipt.status = "rejected";
        receipt.runtime_generation = None;
        assert!(core.owns(&receipt) && !host.owns(&receipt));
        receipt.transaction_id = Some("other".into());
        assert!(!core.owns(&receipt));
    }

    #[test]
    fn only_a_reply_stamped_at_the_accepted_claim_can_be_correlated_to_restart() {
        for status in [
            "hotApplied",
            "hotDurabilityPending",
            "impactConfirmationRequired",
            "restartRequired",
            "hostEffectsPending",
            "skipped",
            "rejected",
        ] {
            assert!(PendingRestartExpectation::from_receipt(status, Some(8), Some(3)).is_none());
        }
        for status in ["applied", "deferred"] {
            assert!(PendingRestartExpectation::from_receipt(status, None, Some(3)).is_none());
            assert!(PendingRestartExpectation::from_receipt(status, Some(0), Some(3)).is_none());
            assert!(PendingRestartExpectation::from_receipt(status, Some(8), None).is_none());
            assert!(PendingRestartExpectation::from_receipt(status, Some(8), Some(0)).is_none());
            assert!(PendingRestartExpectation::from_receipt(status, Some(8), Some(3)).is_some());
        }
    }

    #[test]
    fn native_apply_receipts_keep_their_status_and_owner_fields() {
        use crate::runtime::proxy::runtime_config::{
            host_effects::{
                HostEffectKind, HostEffectOutcome, HostEffectPreview, HostEffectResult,
            },
            NativeRetirementDebt, RuntimeApplyReason, RuntimeImpactPreview,
        };
        use serde_json::json;

        let encode = |receipt: RuntimeApplyResult| serde_json::to_value(receipt).unwrap();
        assert_eq!(
            encode(RuntimeApplyResult::status("skipped")),
            json!({
                "status": "skipped", "ok": false, "reasons": [],
                "pendingApply": false, "restartRequired": false
            })
        );

        let mut scheduled = RuntimeApplyResult::status("deferred");
        scheduled.apply_id = Some(17);
        scheduled.runtime_generation = Some(8);
        scheduled.scheduled_restart_generation = Some(7);
        scheduled.selection_intent_generation = Some(0);
        let scheduled = encode(scheduled);
        assert_eq!(scheduled["applyId"], 17);
        assert_eq!(scheduled["runtimeGeneration"], 8);
        assert!(scheduled.get("scheduledRestartGeneration").is_none());
        assert_eq!(scheduled["selectionIntentGeneration"], 0);

        let mut restart = RuntimeApplyResult::status("restartRequired");
        restart.restart_confirmation = Some("opaque-restart-fixture".into());
        let restart = encode(restart);
        assert_eq!(restart["restartConfirmation"], "opaque-restart-fixture");
        assert_eq!(restart["restartRequired"], true);

        let mut impact = RuntimeApplyResult::status("impactConfirmationRequired");
        impact.impact_confirmation = Some("opaque-impact-fixture".into());
        impact.core_impacts.push(RuntimeImpactPreview {
            path: "inbounds".into(),
            update_class: 2,
            reason: "listener".into(),
            affected_session_classes: vec!["tcp".into()],
            reconnect_required: true,
        });
        let impact = encode(impact);
        assert_eq!(impact["impactConfirmation"], "opaque-impact-fixture");
        assert_eq!(impact["coreImpacts"][0]["reconnectRequired"], true);

        let mut durability = RuntimeApplyResult::status("hotDurabilityPending");
        durability.transaction_id = Some("txn-fixture".into());
        durability.configuration_durable = Some(false);
        durability.persistence_retryable = Some(true);
        let durability = encode(durability);
        assert_eq!(durability["transactionId"], "txn-fixture");
        assert_eq!(durability["configurationDurable"], false);

        let preview = HostEffectPreview {
            kind: HostEffectKind::SystemProxy,
            scope_digest: "scope".into(),
            before_digest: "old".into(),
            target_digest: "new".into(),
        };
        let mut cleanup = RuntimeApplyResult::status("nativeCleanupUnknown");
        cleanup.host_execution_id = Some("execution-fixture".into());
        cleanup.host_effect_previews.push(preview.clone());
        cleanup.host_effects.push(HostEffectResult {
            preview,
            outcome: HostEffectOutcome::FailedRestored,
            receipt_id: None,
            cleanup_pending: true,
            retryable: false,
            reason_code: None,
        });
        cleanup.native_retirements.push(NativeRetirementDebt {
            transaction_id: "native-fixture".into(),
            runtime_generation: 8,
            selection_intent_generation: 2,
            retirement_state: "unknown",
            reason: RuntimeApplyReason {
                code: "LISTENER_RETIREMENT_FAILED",
                path: "inbounds".into(),
            },
        });
        let cleanup = encode(cleanup);
        assert_eq!(cleanup["hostEffects"][0]["outcome"], "failedRestored");
        assert_eq!(
            cleanup["nativeRetirements"][0]["reason"]["code"],
            "LISTENER_RETIREMENT_FAILED"
        );
    }

    fn event(
        kind: &'static str,
        phase: &'static str,
        apply_id: Option<u64>,
        generation: u64,
    ) -> ProxyLifecycleEvent {
        ProxyLifecycleEvent {
            kind,
            phase,
            apply_id,
            main_generation: generation,
            terminal: true,
            error_code: None,
            message: None,
        }
    }

    #[test]
    fn event_proof_requires_the_exact_id_current_generation_and_terminal_restart() {
        use PendingRestartState::*;
        let mut owner =
            PendingRestartExpectation::from_receipt("applied", Some(8), Some(3)).unwrap();
        assert_eq!(owner.observe(5, None), Awaiting);
        for not_proof in [
            event("restart", "ready", Some(8), 4),
            event("restart", "ready", Some(9), 5),
            event("start", "ready", Some(8), 5),
            ProxyLifecycleEvent {
                terminal: false,
                ..event("restart", "stopped", Some(8), 5)
            },
        ] {
            assert_eq!(owner.observe(5, Some(&not_proof)), Awaiting);
        }
        assert_eq!(
            owner.observe(5, Some(&event("restart", "ready", Some(8), 5))),
            Ready
        );
    }

    #[test]
    fn queued_apply_uses_claim_generation_and_accepts_same_generation_preflight_failure_only() {
        use PendingRestartState::*;
        // The request may have waited behind another apply: the actual owner
        // was generation 7, not the generation when the button was clicked.
        let mut owner =
            PendingRestartExpectation::from_receipt("applied", Some(8), Some(7)).unwrap();
        assert_eq!(
            owner.observe(6, Some(&event("restart", "failed", Some(8), 6))),
            Awaiting
        );
        assert_eq!(
            owner.observe(7, Some(&event("stop", "stopped", None, 7))),
            Awaiting
        );
        assert_eq!(
            owner.observe(7, Some(&event("restart", "ready", Some(8), 7))),
            Awaiting
        );
        assert_eq!(
            owner.observe(7, Some(&event("restart", "failed", Some(8), 7))),
            Failed
        );
    }

    #[test]
    fn exact_failure_and_newer_explicit_stop_are_not_success_or_a_retry() {
        use PendingRestartState::*;
        let mut owner =
            PendingRestartExpectation::from_receipt("applied", Some(8), Some(3)).unwrap();
        assert_eq!(
            owner.observe(3, Some(&event("stop", "stopped", None, 3))),
            Awaiting
        );
        assert_eq!(
            owner.observe(5, Some(&event("restart", "failed", Some(8), 5))),
            Failed
        );
        assert_eq!(
            owner.observe(6, Some(&event("stop", "stopped", None, 6))),
            Superseded
        );
        assert_eq!(
            owner.observe(5, Some(&event("restart", "ready", Some(8), 5))),
            Awaiting
        );
    }

    #[test]
    fn explicit_start_can_replace_the_stop_before_the_ui_observes_it() {
        use PendingRestartState::*;
        let mut owner =
            PendingRestartExpectation::from_receipt("applied", Some(8), Some(3)).unwrap();
        assert_eq!(
            owner.observe(3, Some(&event("start", "ready", None, 3))),
            Awaiting
        );
        assert_eq!(
            owner.observe(5, Some(&event("start", "ready", None, 5))),
            Superseded
        );
    }
}
