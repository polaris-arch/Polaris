use super::*;

fn candidate(runtime: &Arc<ProxyRuntime>) -> PendingOperation {
    runtime.bump_generation();
    runtime
        .config
        .save_full(&super::super::tests::runnable_config_fixture())
        .unwrap();
    let raw = runtime.config.current().unwrap();
    *runtime.current_config.write().unwrap() = Some(raw.clone());
    let mut pending = super::super::tests::ts_pending_raw_fixture(runtime, raw);
    let mut capabilities = super::super::tests::paired_capabilities();
    capabilities.supported_client_impact_policy_versions = vec![1];
    pending.pairing = super::super::observe_runtime_pairing(&capabilities).unwrap();
    pending.plan.plan_id = "private-original-plan".into();
    pending.plan.client_impact_policy_version = 1;
    pending.plan.impact_confirmation_required = true;
    pending.plan.expires_at_unix_milli = (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 60_000) as i64;
    pending
}

#[tokio::test]
async fn cancel_and_wrong_token_never_admit_or_replace_the_retained_plan() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let pending = candidate(&runtime);
    let result = runtime.prepare_runtime_impact_choice(pending);
    assert_eq!(result.status, "impactConfirmationRequired");
    let encoded = serde_json::to_string(&result).unwrap();
    assert!(!encoded.contains("private-original-plan"));
    let token = result.impact_confirmation.unwrap();
    assert_eq!(
        runtime
            .confirm_runtime_impact_choice("wrong".into())
            .await
            .status,
        "conflict"
    );
    {
        let state = runtime.runtime_config_apply.lock().unwrap();
        assert_eq!(
            state.impact.as_ref().unwrap().pending.plan.plan_id,
            "private-original-plan"
        );
        assert!(state.pending.is_none());
    }
    assert_eq!(
        runtime.cancel_runtime_impact_choice(&token).status,
        "cancelled"
    );
    assert_eq!(
        runtime.confirm_runtime_impact_choice(token).await.status,
        "conflict"
    );
    assert!(runtime
        .runtime_config_apply
        .lock()
        .unwrap()
        .pending
        .is_none());
}

#[test]
fn rule_source_reconcile_can_pass_only_a_listener_port_preview() {
    use super::super::{
        daemon,
        host_effects::{HostEffectKind, HostEffectPlan, HostEffectPreview, HostEffectStrategy},
    };
    use serde_json::json;

    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut pending = candidate(&runtime);
    let running = pending.desired.clone();
    pending.candidate["mixedPort"] = json!(19999);
    pending.desired = pending.candidate.clone();
    pending.plan.impacts = vec![daemon::RuntimeImpact {
        effective_path: "inbounds".into(),
        update_class: daemon::RuntimeUpdateClass::LocalReplace as i32,
        reconnect_required: true,
        ..Default::default()
    }];
    pending.host_plan = Some(HostEffectPlan {
        effect_digest: String::new(),
        physical_facts_digest: String::new(),
        host_epoch: 1,
        effects: Vec::new(),
        strategy: HostEffectStrategy::AfterCoreCommit,
        recipe: Value::Null,
    });
    let mut choice = PreparedImpactChoice {
        token: "listener-preview".into(),
        pending,
        running,
        saved_revision: runtime.config.saved_revision(),
        expires: Instant::now() + Duration::from_secs(60),
    };
    assert!(choice.only_changes_proxy_listener_ports());

    choice.pending.plan.impacts[0].effective_path = "services".into();
    assert!(!choice.only_changes_proxy_listener_ports());
    choice.pending.plan.impacts[0].effective_path = "inbounds".into();

    for path in ["route", "route.rule_set", "dns"] {
        choice.pending.plan.impacts.push(daemon::RuntimeImpact {
            effective_path: path.into(),
            update_class: daemon::RuntimeUpdateClass::LocalReplace as i32,
            ..Default::default()
        });
        assert!(choice.only_changes_proxy_listener_ports());

        choice.pending.plan.impacts[1].reconnect_required = true;
        assert!(!choice.only_changes_proxy_listener_ports());
        choice.pending.plan.impacts[1].reconnect_required = false;
        choice.pending.plan.impacts[1].update_class =
            daemon::RuntimeUpdateClass::RestartRequired as i32;
        assert!(!choice.only_changes_proxy_listener_ports());
        choice.pending.plan.impacts.pop();
    }

    choice.pending.plan.impacts.push(daemon::RuntimeImpact {
        effective_path: "services".into(),
        update_class: daemon::RuntimeUpdateClass::LocalReplace as i32,
        ..Default::default()
    });
    assert!(!choice.only_changes_proxy_listener_ports());
    choice.pending.plan.impacts.pop();

    choice.pending.desired["logLevel"] = json!("debug");
    assert!(!choice.only_changes_proxy_listener_ports());
    choice.pending.desired = choice.pending.candidate.clone();

    choice
        .pending
        .host_plan
        .as_mut()
        .unwrap()
        .effects
        .push(HostEffectPreview {
            kind: HostEffectKind::Dns,
            scope_digest: String::new(),
            before_digest: "old".into(),
            target_digest: "new".into(),
        });
    assert!(!choice.only_changes_proxy_listener_ports());
    let plan = choice.pending.host_plan.as_mut().unwrap();
    plan.effects[0].kind = HostEffectKind::SystemProxy;
    assert!(choice.only_changes_proxy_listener_ports());

    choice.pending.host_plan.as_mut().unwrap().strategy = HostEffectStrategy::HostOnly;
    assert!(!choice.only_changes_proxy_listener_ports());
    choice.pending.host_plan.as_mut().unwrap().strategy = HostEffectStrategy::AfterCoreCommit;

    choice.pending.candidate["bypassLAN"] = json!(true);
    choice.pending.desired = choice.pending.candidate.clone();
    assert!(!choice.only_changes_proxy_listener_ports());
}

#[tokio::test]
async fn expired_choice_and_changed_desired_running_generation_or_intent_fail_before_rpc() {
    for drift in 0..6 {
        let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
        let pending = candidate(&runtime);
        let result = runtime.prepare_runtime_impact_choice(pending);
        let token = result.impact_confirmation.expect("real retained choice");
        match drift {
            0 => {
                runtime
                    .runtime_config_apply
                    .lock()
                    .unwrap()
                    .impact
                    .as_mut()
                    .unwrap()
                    .expires = Instant::now() - Duration::from_secs(1);
            }
            1 | 5 => {
                let original = runtime.config.current().unwrap();
                let intent = runtime.selector_reconcile.intent_generation();
                let mut newer = original.clone();
                newer["mixedPort"] = serde_json::json!(3090);
                runtime.config.save_full(&newer).unwrap();
                if drift == 5 {
                    runtime.config.save_full(&original).unwrap();
                    assert_eq!(runtime.config.current().unwrap(), original);
                    assert_eq!(runtime.selector_reconcile.intent_generation(), intent);
                }
            }
            2 => {
                *runtime.current_config.write().unwrap() =
                    Some(serde_json::json!({"newRuntime": true}));
            }
            3 => {
                runtime.bump_generation();
            }
            _ => {
                runtime.register_selector_intent();
            }
        }
        assert_eq!(
            runtime.confirm_runtime_impact_choice(token).await.status,
            "conflict"
        );
        let state = runtime.runtime_config_apply.lock().unwrap();
        assert!(state.impact.is_none());
        assert!(state.pending.is_none());
    }
}

#[tokio::test]
async fn superseded_impact_confirmation_reports_only_current_pending_changes() {
    for (revert, baseline_known) in [(true, true), (false, true), (true, false)] {
        let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
        let pending = candidate(&runtime);
        let mut running = pending.desired.clone();
        running["logLevel"] = serde_json::json!("debug");
        *runtime.current_config.write().unwrap() = Some(running.clone());
        *runtime.startup_snapshot.write().unwrap() = Some(running.clone());
        runtime.status.write().unwrap().running = true;
        let choice = runtime.prepare_runtime_impact_choice(pending);
        let token = choice.impact_confirmation.unwrap();

        let summary = runtime.pending_changes();
        assert!(summary.pending_apply);
        if revert {
            assert!(
                runtime
                    .revert_saved_proxy_settings(
                        &summary.saved_settings_revert_token.unwrap(),
                        |_| {}
                    )
                    .await
            );
        } else {
            let mut newer = running.clone();
            newer["logLevel"] = serde_json::json!("warn");
            runtime.config.save_full(&newer).unwrap();
        }
        assert_eq!(runtime.pending_changes().pending_apply, !revert);
        if !baseline_known {
            *runtime.startup_snapshot.write().unwrap() = None;
        }
        let saved_revision = runtime.config.saved_revision();
        let saved = runtime.config.current().unwrap();

        let result = runtime.confirm_runtime_impact_choice(token.clone()).await;
        let restored = revert && baseline_known;
        assert_eq!(result.status, if restored { "skipped" } else { "conflict" });
        assert_eq!(result.pending_apply, !restored);
        assert!(!result.restart_required);
        assert!(result.restart_confirmation.is_none());
        assert_eq!(runtime.apply_required_restart(result).await.apply_id, None);
        assert_eq!(runtime.pending_changes().pending_apply, !revert);
        assert_eq!(runtime.current_config_snapshot(), Some(running));
        assert_eq!(runtime.config.saved_revision(), saved_revision);
        assert_eq!(runtime.config.current().unwrap(), saved);
        assert!(runtime.pending_force_restart.read().unwrap().is_none());
        assert_eq!(
            runtime.confirm_runtime_impact_choice(token).await.status,
            "conflict"
        );

        let state = runtime.runtime_config_apply.lock().unwrap();
        assert!(state.impact.is_none());
        assert!(state.pending.is_none());
        assert!(state.kernel.is_none());
        assert!(state.restart.is_none());
        assert!(state.last.is_none());
    }
}

#[test]
fn already_expired_kernel_plan_does_not_create_a_confirmation_choice() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut pending = candidate(&runtime);
    pending.plan.expires_at_unix_milli = 1;
    assert_eq!(
        runtime.prepare_runtime_impact_choice(pending).status,
        "conflict"
    );
    assert!(runtime
        .runtime_config_apply
        .lock()
        .unwrap()
        .impact
        .is_none());
}
