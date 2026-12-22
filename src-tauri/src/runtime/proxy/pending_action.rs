//! Apply of already-saved configuration. This is not the editor's unsaved
//! draft Reset, saved-settings Revert, or a capability to start a new Core.

use std::{future::Future, sync::Arc};

#[cfg(any(test, feature = "slint-desktop-host"))]
use super::ProxyLifecycleEvent;
use super::{
    runtime_config::{RuntimeApplyResult, TakeoverApplyOwner},
    ProxyRuntime,
};

/// Match the existing command envelope without giving precedence to one
/// capability when multiple incompatible actions are supplied.
pub(crate) struct PendingApplyRequest<Owner> {
    pub restart_confirmation: Option<String>,
    pub retry_persistence_transaction_id: Option<String>,
    pub impact_confirmation: Option<String>,
    pub cancel_impact_confirmation: Option<String>,
    pub cancel_restart_confirmation: Option<String>,
    pub takeover_owner: Option<Owner>,
}

/// Typed Rust intent. Opaque confirmations and transaction IDs remain
/// in Rust and are checked by their original owners.
#[derive(Debug, Eq, PartialEq)]
enum PendingApplyAction<Owner> {
    ApplySaved,
    ConfirmRestart(String),
    RetryPersistence(String),
    ConfirmImpact(String),
    CancelImpact(String),
    CancelRestart(String),
    Takeover(Owner),
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct ConflictingPendingApplyActions;

impl<Owner> PendingApplyRequest<Owner> {
    fn into_action(
        self,
    ) -> Result<PendingApplyAction<Owner>, ConflictingPendingApplyActions> {
        use PendingApplyAction::*;
        match (
            self.restart_confirmation,
            self.retry_persistence_transaction_id,
            self.impact_confirmation,
            self.cancel_impact_confirmation,
            self.cancel_restart_confirmation,
            self.takeover_owner,
        ) {
            (None, None, None, None, None, None) => Ok(ApplySaved),
            (Some(token), None, None, None, None, None) => Ok(ConfirmRestart(token)),
            (None, Some(transaction), None, None, None, None) => Ok(RetryPersistence(transaction)),
            (None, None, Some(token), None, None, None) => Ok(ConfirmImpact(token)),
            (None, None, None, Some(token), None, None) => Ok(CancelImpact(token)),
            (None, None, None, None, Some(token), None) => Ok(CancelRestart(token)),
            (None, None, None, None, None, Some(owner)) => Ok(Takeover(owner)),
            _ => Err(ConflictingPendingApplyActions),
        }
    }
}

/// A preserved exact reply plus the attribution needed only for a scheduled
/// restart. HOT durability, host-side work, and opaque confirmation fields
/// are intentionally neither flattened into nor confused with restart state.
pub(crate) struct PendingApplyDispatch {
    receipt: RuntimeApplyResult,
    #[cfg(any(test, feature = "slint-desktop-host"))]
    pub(crate) restart: Option<PendingRestartExpectation>,
}

impl PendingApplyDispatch {
    pub(crate) fn into_legacy_receipt(self) -> RuntimeApplyResult {
        // Tauri already correlates its real lifecycle notifications in the
        // web shell, so this adapter must not wait or change the wire reply.
        #[cfg(any(test, feature = "slint-desktop-host"))]
        if let Some(restart) = self.restart {
            debug_assert_eq!(self.receipt.apply_id, Some(restart.apply_id));
        }
        self.receipt
    }
}

/// Rust-side only: a scheduled Apply receipt does not settle a restart. The
/// application shell may retain this owner across window and tab changes.
#[cfg(any(test, feature = "slint-desktop-host"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PendingRestartExpectation {
    apply_id: u64,
    scheduled_generation: u64,
    generation_floor: u64,
}

#[cfg(any(test, feature = "slint-desktop-host"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PendingRestartState {
    Awaiting,
    Ready,
    Failed,
    CancelledByNewerStop,
}

#[cfg(any(test, feature = "slint-desktop-host"))]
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
        if event.kind == "stop"
            && event.phase == "stopped"
            && live_generation > self.scheduled_generation
        {
            return PendingRestartState::CancelledByNewerStop;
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
    /// Check the request shape and prepare the original owner's typed Apply.
    /// Preparing does not authorize a confirmation or run an operation; those
    /// checks and effects are performed by the existing runtime when polled.
    pub(crate) fn prepare_pending_apply_request(
        self: &Arc<Self>,
        request: PendingApplyRequest<TakeoverApplyOwner>,
    ) -> Result<
        impl Future<Output = PendingApplyDispatch> + Send + '_,
        ConflictingPendingApplyActions,
    > {
        let action = request.into_action()?;
        Ok(self.dispatch_pending_apply(action))
    }

    /// A reply saying a restart was scheduled is not a ready/stopped receipt;
    /// the shell must follow the actual attributed lifecycle event.
    async fn dispatch_pending_apply(
        self: &Arc<Self>,
        action: PendingApplyAction<TakeoverApplyOwner>,
    ) -> PendingApplyDispatch {
        // Keep the existing indirection: the full branch futures are large,
        // particularly when constructed on a Win32 UI thread.
        let receipt = match action {
            PendingApplyAction::Takeover(owner) => Box::pin(self.apply_owned_takeover(owner)).await,
            PendingApplyAction::CancelImpact(token) => self.cancel_runtime_impact_choice(&token),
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
            PendingApplyAction::ApplySaved => Box::pin(self.apply_pending_transaction(None)).await,
        };
        // Preserve the existing accepted-command policy: only the original
        // Rust owner can validate an automatically required restart once.
        let receipt = Box::pin(self.apply_required_restart(receipt)).await;
        #[cfg(any(test, feature = "slint-desktop-host"))]
        let restart = PendingRestartExpectation::from_receipt(
            receipt.status,
            receipt.apply_id,
            receipt.scheduled_restart_generation,
        );
        PendingApplyDispatch {
            receipt,
            #[cfg(any(test, feature = "slint-desktop-host"))]
            restart,
        }
    }

    /// Reads the real lifecycle owner already used by runtime reconciliation,
    /// without subscribing or treating an unobserved terminal as success. A
    /// native shell must keep its existing no-proof timeout until an exact
    /// terminal lands. This API performs no dispatch or retry.
    #[cfg(feature = "slint-desktop-host")]
    pub(crate) fn observe_pending_restart(
        &self,
        expected: &mut PendingRestartExpectation,
    ) -> PendingRestartState {
        let subject = self.runtime_apply_events.borrow();
        expected.observe(self.core_generation(), subject.pending_lifecycle())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(mask: u8) -> PendingApplyRequest<u8> {
        let token = |index| ((mask & (1_u8 << index)) != 0_u8).then(|| format!("token-{index}"));
        PendingApplyRequest {
            restart_confirmation: token(0),
            retry_persistence_transaction_id: token(1),
            impact_confirmation: token(2),
            cancel_impact_confirmation: token(3),
            cancel_restart_confirmation: token(4),
            takeover_owner: (mask & 32 != 0).then_some(42),
        }
    }

    #[test]
    fn every_exclusive_command_maps_to_the_original_typed_owner() {
        use PendingApplyAction::*;
        for (mask, action) in [
            (0, ApplySaved),
            (1, ConfirmRestart("token-0".into())),
            (2, RetryPersistence("token-1".into())),
            (4, ConfirmImpact("token-2".into())),
            (8, CancelImpact("token-3".into())),
            (16, CancelRestart("token-4".into())),
            (32, Takeover(42)),
        ] {
            assert_eq!(input(mask).into_action(), Ok(action));
        }
    }

    #[test]
    fn all_conflicting_envelopes_reject_without_choosing_an_action() {
        for mask in 0_u8..64 {
            if mask.count_ones() > 1 {
                assert_eq!(
                    input(mask).into_action(),
                    Err(ConflictingPendingApplyActions)
                );
            }
        }
    }

    #[test]
    fn empty_confirmation_does_not_become_an_unconfirmed_apply_request() {
        let mut request = input(0);
        request.restart_confirmation = Some(String::new());
        assert_eq!(
            request.into_action(),
            Ok(PendingApplyAction::ConfirmRestart(String::new()))
        );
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
    fn typed_apply_envelope_keeps_the_existing_wire_receipts() {
        use crate::response::ApiResponse;
        use crate::runtime::proxy::runtime_config::{
            host_effects::{HostEffectKind, HostEffectOutcome, HostEffectPreview, HostEffectResult},
            NativeRetirementDebt, RuntimeApplyReason, RuntimeImpactPreview,
        };
        use serde_json::{json, Value};

        // Compare Tauri's JSON encoding of the typed data with the old
        // intermediate Value. The command's opaque tokens and owner stamps
        // must keep the same presence, names, and values in both shapes.
        let encode = |receipt: RuntimeApplyResult| {
            let legacy = ApiResponse::ok(serde_json::to_value(&receipt).unwrap());
            let typed = ApiResponse::ok(receipt);
            let wire: Value = serde_json::from_str(&serde_json::to_string(&typed).unwrap()).unwrap();
            assert_eq!(wire, serde_json::to_value(legacy).unwrap());
            wire
        };
        assert_eq!(
            encode(RuntimeApplyResult::status("skipped")),
            json!({"success": true, "data": {
                "status": "skipped", "ok": false, "reasons": [],
                "pendingApply": false, "restartRequired": false
            }})
        );

        let mut scheduled = RuntimeApplyResult::status("deferred");
        scheduled.apply_id = Some(17);
        scheduled.runtime_generation = Some(8);
        scheduled.scheduled_restart_generation = Some(7);
        scheduled.selection_intent_generation = Some(0);
        let scheduled = encode(scheduled);
        assert_eq!(scheduled["data"]["applyId"], 17);
        assert_eq!(scheduled["data"]["runtimeGeneration"], 8);
        assert!(scheduled["data"].get("scheduledRestartGeneration").is_none());
        assert_eq!(scheduled["data"]["selectionIntentGeneration"], 0);

        let mut restart = RuntimeApplyResult::status("restartRequired");
        restart.restart_confirmation = Some("opaque-restart-fixture".into());
        let restart = encode(restart);
        assert_eq!(restart["data"]["restartConfirmation"], "opaque-restart-fixture");
        assert_eq!(restart["data"]["restartRequired"], true);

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
        assert_eq!(impact["data"]["impactConfirmation"], "opaque-impact-fixture");
        assert_eq!(impact["data"]["coreImpacts"][0]["reconnectRequired"], true);

        let mut durability = RuntimeApplyResult::status("hotDurabilityPending");
        durability.transaction_id = Some("txn-fixture".into());
        durability.configuration_durable = Some(false);
        durability.persistence_retryable = Some(true);
        let durability = encode(durability);
        assert_eq!(durability["data"]["transactionId"], "txn-fixture");
        assert_eq!(durability["data"]["configurationDurable"], false);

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
        assert_eq!(cleanup["data"]["hostEffects"][0]["outcome"], "failedRestored");
        assert_eq!(
            cleanup["data"]["nativeRetirements"][0]["reason"]["code"],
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
        let mut owner = PendingRestartExpectation::from_receipt("applied", Some(8), Some(3)).unwrap();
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
        let mut owner = PendingRestartExpectation::from_receipt("applied", Some(8), Some(7)).unwrap();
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
        let mut owner = PendingRestartExpectation::from_receipt("applied", Some(8), Some(3)).unwrap();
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
            CancelledByNewerStop
        );
        assert_eq!(
            owner.observe(5, Some(&event("restart", "ready", Some(8), 5))),
            Awaiting
        );
    }
}
