use super::*;
use polaris_config_engine::user_config::dns_constants::DIRECT_SERVER_ID;
use serde_json::json;

#[test]
fn exit_ip_probe_requires_unique_manual_leaf_and_the_exact_core_receipt() {
    let mut snapshot = super::super::hot_switch::SwitchSnapshot::default();
    snapshot.id_to_tag.insert("p".into(), "leaf".into());
    let config = json!({
        "proxyMode": "smart",
        "selectedServerId": "p",
        "servers": [{"id": "p"}, {"id": "other"}],
    });
    let leaf = pinned_exit_ip_leaf(&config, &snapshot).unwrap();
    assert_eq!(leaf.server_id, "p");
    assert_eq!(leaf.tag, "leaf");
    for (field, incompatible) in [
        ("selectionIntent", json!({"mode":"auto","scope":"global"})),
        ("proxyMode", json!("direct")),
        ("selectedServerId", json!(DIRECT_SERVER_ID)),
        ("selectedServerId", json!("other")),
        ("servers", json!([{"id":"p"}, {"id":"p"}])),
    ] {
        let mut changed = config.clone();
        changed[field] = incompatible;
        assert!(pinned_exit_ip_leaf(&changed, &snapshot).is_none());
    }
    snapshot.endpoint_tags.insert("leaf".into());
    assert!(pinned_exit_ip_leaf(&config, &snapshot).is_none());
    snapshot.endpoint_tags.clear();
    snapshot.static_detours.insert("leaf".into(), "hop".into());
    assert!(pinned_exit_ip_leaf(&config, &snapshot).is_none());

    let mut caps = paired_capabilities();
    let active = caps.active.clone().unwrap();
    caps.control_revision = 8;
    assert!(!exit_ip_graph_matches(&caps, &active, 8));
    caps.exit_ip_probe_version = EXIT_IP_PROBE_VERSION;
    assert!(exit_ip_graph_matches(&caps, &active, 8));
    assert!(exit_ip_graph_matches(&caps, &active, 7));
    assert!(!exit_ip_graph_matches(&caps, &active, 9));
    caps.active.as_mut().unwrap().applied_revision += 1;
    assert!(!exit_ip_graph_matches(&caps, &active, 8));
    caps.active.as_mut().unwrap().applied_revision -= 1;
    caps.active.as_mut().unwrap().effective_digest = "d".repeat(64);
    assert!(!exit_ip_graph_matches(&caps, &active, 8));

    let request = daemon::ProbeExitIpRequest {
        version: EXIT_IP_PROBE_VERSION,
        expected: Some(active),
        expected_control_revision: 8,
        leaf_tag: "leaf".into(),
    };
    let trace = b"ip=192.0.2.8\nloc=US\n".to_vec();
    let receipt = daemon::ProbeExitIpResponse {
        active: request.expected.clone(),
        control_revision: request.expected_control_revision,
        leaf_tag: request.leaf_tag.clone(),
        trace_body: trace.clone(),
    };
    assert_eq!(
        verified_exit_ip_trace(&request, receipt.clone()),
        Some(trace)
    );
    for mutate in 0..6 {
        let mut changed = receipt.clone();
        match mutate {
            0 => changed.control_revision += 1,
            1 => changed.leaf_tag = "other".to_string(),
            2 => changed.active.as_mut().unwrap().incarnation.push('x'),
            3 => changed.active.as_mut().unwrap().applied_revision += 1,
            4 => changed.active.as_mut().unwrap().effective_digest.push('x'),
            5 => changed.active = None,
            _ => unreachable!(),
        }
        assert!(verified_exit_ip_trace(&request, changed).is_none());
    }
}

#[cfg(not(target_os = "android"))]
#[tokio::test]
async fn exit_ip_routes_reject_active_switch_and_stale_graphs() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
    let generation = pending.generation;
    runtime.status.write().unwrap().mixed_port = 7890;
    let receipt = committed_ts_receipt(&pending);
    let active = receipt.active.clone();
    let (_fixture, server) = native_retirement_rpc_peer(&runtime, &pending, receipt).await;
    runtime
        .runtime_config_baseline
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .observed_active = active;
    let mut running_config = runnable_config_fixture();
    running_config["proxyMode"] = json!("smart");
    running_config["selectedServerId"] = json!("p");
    running_config["servers"] = json!([{
        "id": "p", "name": "Probe fixture", "protocol": "socks",
        "address": "127.0.0.1", "port": 1080
    }]);
    *runtime.current_config.write().unwrap() = Some(running_config.clone());
    *runtime.switch_snapshot.write().unwrap() = Some(super::super::hot_switch::SwitchSnapshot {
        id_to_tag: BTreeMap::from([("p".into(), "leaf".into())]),
        probe_proxy_port: Some(31002),
        ..Default::default()
    });
    let route = runtime.exit_ip_http_route(generation).unwrap();
    assert_eq!(route.proxy.port, 31002);
    assert_eq!(route.proxy.inbound, super::super::LocalInbound::ProbeProxy);
    assert!(runtime.exit_ip_http_route(generation + 1).is_none());
    assert_eq!(runtime.with_exit_ip_http_route(&route, || ()), Some(()));
    let pinned = runtime.pinned_exit_ip_route().unwrap();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        // The same running Core and graph are insufficient during native route
        // cleanup. Neither a new request nor an old reply may use that route.
        {
            let _publication = runtime.gate.lock_generation_publication();
            runtime.defer_scoped_exit_probe(generation);
        }
        assert!(runtime.exit_ip_probe_deferred(generation));
        assert!(runtime
            .wait_for_exit_ip_http_route(generation)
            .await
            .is_none());
        assert!(runtime.exit_ip_http_route(generation).is_none());
        assert_eq!(runtime.with_exit_ip_http_route(&route, || ()), None);
        assert_eq!(runtime.with_pinned_exit_ip_route(&pinned, || ()), None);
        assert!(runtime.reconcile_emitted_exit_route(generation).await);
        assert!(!runtime.exit_ip_probe_deferred(generation));
        assert_eq!(runtime.with_exit_ip_http_route(&route, || ()), Some(()));
    }
    let switch = runtime.switch_serial.try_lock().unwrap();
    assert!(runtime.pinned_exit_ip_route().is_none());
    assert_eq!(runtime.with_pinned_exit_ip_route(&pinned, || ()), None);
    assert_eq!(runtime.with_exit_ip_http_route(&route, || ()), None);
    let wait = runtime.wait_for_exit_ip_http_route(generation);
    tokio::pin!(wait);
    assert!(futures::poll!(&mut wait).is_pending());
    drop(switch);
    let (waited_route, waited_config) = wait.await.unwrap();
    assert!(waited_route == route);
    assert_eq!(runtime.with_pinned_exit_ip_route(&pinned, || ()), Some(()));

    let switch = runtime.switch_serial.try_lock().unwrap();
    assert_eq!(
        runtime.with_exit_ip_http_route(&waited_route, || runtime.current_config_snapshot()),
        None
    );
    assert_eq!(waited_config, Some(running_config));
    let wait = runtime.wait_for_exit_ip_http_route(generation);
    tokio::pin!(wait);
    assert!(futures::poll!(&mut wait).is_pending());
    runtime
        .runtime_config_baseline
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .observed_control_revision += 1;
    runtime.gen_changed.notify_waiters();
    assert!(futures::poll!(&mut wait).is_pending());
    drop(switch);
    let (updated_route, _) = wait.await.unwrap();
    let failed_snapshot = json!({"proxy": null, "proxyReachability": "unreachable"});
    assert_eq!(
        runtime.with_exit_ip_http_route(&route, || &failed_snapshot),
        None
    );
    assert_eq!(
        runtime.with_exit_ip_http_route(&updated_route, || &failed_snapshot),
        Some(&failed_snapshot)
    );
    let route = updated_route;
    let pinned = runtime.pinned_exit_ip_route().unwrap();

    runtime.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
    assert!(!runtime.exit_ip_probe_deferred(generation));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        pending.scoped_exit_changed = true;
        runtime.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
        assert!(runtime.exit_ip_probe_deferred(generation));
    }
    assert_eq!(runtime.with_exit_ip_http_route(&route, || ()), None);
    assert_eq!(runtime.with_pinned_exit_ip_route(&pinned, || ()), None);
    assert!(runtime.exit_ip_http_route(generation).is_none());

    runtime
        .runtime_config_baseline
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .observed_active = pending.plan.expected.clone();
    pending.published = true;
    runtime.runtime_config_apply.lock().unwrap().pending = Some(pending);
    assert_eq!(runtime.with_exit_ip_http_route(&route, || ()), None);
    assert_eq!(runtime.with_pinned_exit_ip_route(&pinned, || ()), None);
    let route = runtime.exit_ip_http_route(generation).unwrap();
    assert_eq!(runtime.with_exit_ip_http_route(&route, || ()), Some(()));
    let switch = runtime.switch_serial.try_lock().unwrap();
    let wait = runtime.wait_for_exit_ip_http_route(generation);
    tokio::pin!(wait);
    assert!(futures::poll!(&mut wait).is_pending());
    runtime.register_selector_intent();
    drop(switch);
    assert!(wait.await.is_none());

    let route = runtime.exit_ip_http_route(generation).unwrap();
    *runtime.current_config.write().unwrap() = None;
    let (route_without_config, config) = runtime
        .wait_for_exit_ip_http_route(generation)
        .await
        .unwrap();
    assert!(route_without_config == route);
    assert_eq!(config, None);
    runtime.set_login_fallback(true, Some("pending-login".into()));
    assert_eq!(runtime.with_exit_ip_http_route(&route, || ()), None);
    let switch = runtime.switch_serial.try_lock().unwrap();
    let wait = runtime.wait_for_exit_ip_http_route(generation);
    tokio::pin!(wait);
    assert!(futures::poll!(&mut wait).is_pending());
    runtime.bump_generation();
    assert!(matches!(
        futures::poll!(&mut wait),
        std::task::Poll::Ready(None)
    ));
    drop(switch);
    server.abort();
}

pub(super) fn paired_capabilities() -> daemon::RuntimeCapabilities {
    daemon::RuntimeCapabilities {
        contract_version: 1,
        connected_hot_enabled: true,
        implementation_manifest_digest: "a".repeat(64),
        active: Some(daemon::RuntimeIdentity {
            incarnation: "owned-incarnation".into(),
            applied_revision: 1,
            effective_digest: "c".repeat(64),
        }),
        fields: vec![daemon::RuntimeFieldCapability {
            effective_path: "runtime.protocol".into(),
            variant: "polaris-daily-runtime-v1".into(),
            platform_build: runtime_platform_build(),
            update_class: 0,
            adapter_version: "1".into(),
            conditions: RUNTIME_PROTOCOL_METHODS
                .iter()
                .map(|value| (*value).into())
                .collect(),
        }],
        ..Default::default()
    }
}

fn instance_reason(variant: &str, path: &str) -> daemon::RuntimeFieldCapability {
    daemon::RuntimeFieldCapability {
        effective_path: "runtime.instance".into(),
        variant: variant.into(),
        conditions: vec![path.into()],
        ..Default::default()
    }
}

#[cfg(not(target_os = "ios"))]
#[tokio::test]
async fn diagnostic_custom_keys_follow_the_exact_hot_commit_and_generation() {
    let (rt, _ticket, _dir) = ProxyRuntime::ready_commit_fixture_for_test();
    let before = ts_pending_raw_fixture(&rt, runnable_config_fixture());
    rt.capture_runtime_config_baseline(
        before.generation,
        before.deps,
        before.generated,
        before.typed,
        before.pairing,
    );
    let mut config = before.candidate;
    config["servers"] = json!([{
        "id":"custom", "name":"example", "protocol":"custom", "address":"example.org", "port":443,
        "customSettings":{"outbound":{"type":"test","tenantCredential":"fixture-secret"},"secretKeys":["tenantCredential"]}
    }]);
    let pending = ts_pending_raw_fixture(&rt, config);
    let receipt = committed_ts_receipt(&pending);
    assert!(rt
        .publish_committed_runtime_candidate(&pending, &receipt)
        .await
        .is_some());
    let mut caps = paired_capabilities();
    let generation = pending.generation;
    let mut report = DiagnosticReportSource::default();
    assert_eq!(
        rt.read_diagnostic_receipt(generation, Some(&caps), &mut report),
        Err(RuntimeOmission::Mismatch)
    );
    assert!(report.singbox_config.is_null());
    caps.active = receipt.active;
    rt.read_diagnostic_receipt(generation, Some(&caps), &mut report)
        .unwrap();
    assert_eq!(report.runtime.applied_revision, Some(2));
    assert_eq!(
        report.singbox_config,
        serde_json::to_value(&pending.generated).unwrap()
    );
    assert!(report.running_secret_keys.contains("tenantcredential"));
    assert!(!polaris_stats_engine::assemble_diagnostic_report(&report).contains("fixture-secret"));
    rt.gate.bump_generation();
    assert_eq!(
        rt.read_diagnostic_receipt(
            generation,
            Some(&caps),
            &mut DiagnosticReportSource::default()
        ),
        Err(RuntimeOmission::Transition)
    );
}

#[test]
fn paired_runtime_requires_exact_protocol_not_only_a_capability_switch() {
    let valid = paired_capabilities();
    assert!(observe_runtime_pairing(&valid).is_ok());
    for change in 0..8 {
        let mut value = valid.clone();
        match change {
            0 => value.contract_version = 2,
            1 => value.fields.clear(),
            2 => value.fields.push(value.fields[0].clone()),
            3 => value.fields[0].variant = "foreign-runtime".into(),
            4 => value.fields[0].adapter_version = "2".into(),
            5 => value.fields[0].platform_build = "foreign/target".into(),
            6 => value.fields[0].conditions.swap(0, 1),
            _ => value.implementation_manifest_digest.clear(),
        }
        assert_eq!(
            observe_runtime_pairing(&value),
            Err(RuntimePairingError::Invalid)
        );
    }
}

#[test]
fn paired_runtime_preserves_partial_support_and_unbound_owner_warning() {
    let mut value = paired_capabilities();
    assert!(!value.full_effective_schema_supported);
    value.fields.push(instance_reason(
        "OWNER_PERSISTENCE_UNBOUND",
        "runtime.persistence",
    ));
    value.fields.push(daemon::RuntimeFieldCapability {
        effective_path: "runtime.build".into(),
        variant: "with_naive_outbound".into(),
        conditions: vec!["state=unknown".into()],
        ..Default::default()
    });
    assert!(observe_runtime_pairing(&value).is_ok());
}

#[test]
fn paired_runtime_binds_incarnation_and_manifest_but_not_mutable_revisions() {
    let mut value = paired_capabilities();
    let pairing = observe_runtime_pairing(&value).unwrap();
    value.active.as_mut().unwrap().applied_revision += 1;
    value.active.as_mut().unwrap().effective_digest = "d".repeat(64);
    value.control_revision += 1;
    assert!(runtime_pairing_matches(&pairing, &value));
    value.active.as_mut().unwrap().incarnation = "replacement".into();
    assert!(!runtime_pairing_matches(&pairing, &value));
    value.active.as_mut().unwrap().incarnation = "owned-incarnation".into();
    value.implementation_manifest_digest = "b".repeat(64);
    assert!(!runtime_pairing_matches(&pairing, &value));
}

#[test]
fn paired_runtime_rejects_missing_or_zero_started_identity() {
    for change in 0..6 {
        let mut value = paired_capabilities();
        match change {
            0 => value.active = None,
            1 => value.active.as_mut().unwrap().incarnation.clear(),
            2 => value.active.as_mut().unwrap().applied_revision = 0,
            3 => value.active.as_mut().unwrap().effective_digest.clear(),
            4 => value.active.as_mut().unwrap().effective_digest = "next".into(),
            _ => value.active.as_mut().unwrap().effective_digest = "A".repeat(64),
        }
        assert_eq!(
            observe_runtime_pairing(&value),
            Err(RuntimePairingError::Invalid)
        );
    }
}

#[test]
fn paired_runtime_only_waits_for_noncontradictory_starting_state() {
    let mut value = paired_capabilities();
    value
        .fields
        .push(instance_reason("RUNTIME_STARTING", "runtime"));
    assert_eq!(
        observe_runtime_pairing(&value),
        Err(RuntimePairingError::Invalid)
    );
    value.connected_hot_enabled = false;
    assert_eq!(
        observe_runtime_pairing(&value),
        Err(RuntimePairingError::Starting)
    );
    value
        .fields
        .push(instance_reason("RUNTIME_STARTED_UNSUPPORTED", "runtime"));
    assert_eq!(
        observe_runtime_pairing(&value),
        Err(RuntimePairingError::Invalid)
    );
}

#[test]
fn paired_runtime_never_admits_stopped_or_unavailable_graph() {
    for reason in [
        "RUNTIME_STOPPED",
        "RUNTIME_GRAPH_UNAVAILABLE",
        "INITIAL_CONFIG_ENCODING_FAILED",
    ] {
        let mut value = paired_capabilities();
        value.fields.push(instance_reason(reason, "runtime"));
        assert_eq!(
            observe_runtime_pairing(&value),
            Err(RuntimePairingError::Invalid)
        );
        value.connected_hot_enabled = false;
        value.active = None;
        value
            .fields
            .push(instance_reason("RUNTIME_STARTED_UNSUPPORTED", "runtime"));
        assert_eq!(
            observe_runtime_pairing(&value),
            Err(RuntimePairingError::Invalid)
        );
    }
}

#[test]
fn unsupported_graph_needs_completed_start_and_cannot_adopt_an_incarnation() {
    let mut value = paired_capabilities();
    value.connected_hot_enabled = false;
    value.active = None;
    value
        .fields
        .push(instance_reason("PENDING_ADAPTER", "services"));
    assert_eq!(
        observe_runtime_pairing(&value),
        Err(RuntimePairingError::Invalid)
    );
    value
        .fields
        .push(instance_reason("RUNTIME_STARTED_UNSUPPORTED", "runtime"));
    let pairing = observe_runtime_pairing(&value).unwrap();
    assert_eq!(pairing.incarnation, None);
    assert_eq!(unsupported_runtime_paths(&value), ["services"]);
    let supported = paired_capabilities();
    assert!(!runtime_pairing_matches(&pairing, &supported));
}

#[test]
fn malformed_or_contradictory_dynamic_records_are_not_admission() {
    let mut value = paired_capabilities();
    value
        .fields
        .push(instance_reason("OWNER_PERSISTENCE_UNBOUND", "wrong.path"));
    assert_eq!(
        observe_runtime_pairing(&value),
        Err(RuntimePairingError::Invalid)
    );
    value.fields.pop();
    value
        .fields
        .push(instance_reason("PENDING_ADAPTER", "services"));
    assert_eq!(
        observe_runtime_pairing(&value),
        Err(RuntimePairingError::Invalid)
    );
    value.connected_hot_enabled = false;
    value.active = None;
    value
        .fields
        .push(instance_reason("RUNTIME_STARTED_UNSUPPORTED", "runtime"));
    assert!(observe_runtime_pairing(&value).is_ok());
    value
        .fields
        .push(instance_reason("RUNTIME_STARTED_UNSUPPORTED", "runtime"));
    assert_eq!(
        observe_runtime_pairing(&value),
        Err(RuntimePairingError::Invalid)
    );
    value.fields.pop();
    value.fields[1].conditions.clear();
    assert_eq!(
        observe_runtime_pairing(&value),
        Err(RuntimePairingError::Invalid)
    );
    value.fields.remove(1);
    assert_eq!(
        observe_runtime_pairing(&value),
        Err(RuntimePairingError::Invalid)
    );
}

#[test]
fn startup_pairing_precedes_running_and_uses_original_remaining_deadline() {
    let source = crate::test_support::crate_code("runtime/proxy/startup.rs");
    let gate = source
        .find(".confirm_startup_runtime_pairing(&singbox_config, my_gen, ready_deadline)")
        .unwrap();
    assert!(gate < source.find("let new_status = ProxyStatus {").unwrap());
    assert!(
        gate < source
            .find("self.capture_runtime_config_baseline(")
            .unwrap()
    );
    assert!(source.contains("t_ready + Duration::from_millis(ready_budget_ms)"));
    let body = crate::commands::guard_scan::impl_method_body(
        &source,
        "    pub(super) async fn confirm_startup_runtime_pairing(",
    );
    let compact: String = body.split_whitespace().collect();
    assert!(compact.contains("client.get_runtime_capabilities().await"));
    assert!(body.contains("tokio::time::timeout_at("));
    assert!(body.contains("self.gate.generation() != generation"));
    assert!(!body.contains("cfg(test)"));
}

#[test]
fn unverified_peers_never_receive_a_compatibility_restart_choice() {
    let source = crate::test_support::crate_code("runtime/proxy/runtime_config.rs");
    let body = crate::commands::guard_scan::impl_method_body(
        &source,
        "    async fn prepare_runtime_candidate_inner(",
    );
    assert!(body.contains("paired_runtime_capabilities(&client, &baseline.pairing)"));
    assert!(!body.contains("unsupportedCore"));
    assert!(!body.contains("RuntimeConfigError::Unsupported"));
}

#[test]
fn pairing_mismatch_is_explicit_without_authorizing_restart() {
    let result = runtime_pairing_mismatch();
    assert_eq!(result.status, "unconfirmed");
    assert_eq!(result.reasons[0].code, "CORE_BUNDLE_MISMATCH");
    assert_eq!(result.reasons[0].path, "runtime.protocol");
    assert!(!result.ok);
    assert!(!result.restart_required);
    assert!(result.restart_confirmation.is_none());
}

#[test]
fn runtime_instance_text_must_be_concrete_and_bounded() {
    for incarnation in ["   ".into(), "x".repeat(257)] {
        let mut value = paired_capabilities();
        value.active.as_mut().unwrap().incarnation = incarnation;
        assert_eq!(
            observe_runtime_pairing(&value),
            Err(RuntimePairingError::Invalid)
        );
    }
    for path in ["", "   ", "runtime"] {
        let mut value = paired_capabilities();
        value.connected_hot_enabled = false;
        value.active = None;
        value
            .fields
            .push(instance_reason("RUNTIME_STARTED_UNSUPPORTED", "runtime"));
        value.fields.push(instance_reason("PENDING_ADAPTER", path));
        assert_eq!(
            observe_runtime_pairing(&value),
            Err(RuntimePairingError::Invalid)
        );
    }
    let mut value = paired_capabilities();
    value.connected_hot_enabled = false;
    value
        .fields
        .push(instance_reason("RUNTIME_STARTING", "wrong.path"));
    assert_eq!(
        observe_runtime_pairing(&value),
        Err(RuntimePairingError::Invalid)
    );
    value.fields.last_mut().unwrap().conditions = vec!["runtime".into()];
    value
        .fields
        .push(instance_reason("UNKNOWN_FAILURE", "runtime"));
    assert_eq!(
        observe_runtime_pairing(&value),
        Err(RuntimePairingError::Invalid)
    );
}

#[test]
fn cached_results_owner_ack_and_retirement_revalidate_current_pairing() {
    let source = crate::test_support::crate_code("runtime/proxy/runtime_config.rs");
    for head in [
        "    pub(crate) async fn retry_runtime_persistence(",
        "    async fn runtime_apply_status_locked(",
        "    fn spawn_runtime_retirement_reconcile(",
    ] {
        let body = crate::commands::guard_scan::impl_method_body(&source, head);
        assert!(body.contains("verify_cached_runtime_pairing("), "{head}");
    }
    for head in [
        "    async fn acknowledge_regeneration_owner(",
        "    fn spawn_runtime_retirement_reconcile(",
    ] {
        let body = crate::commands::guard_scan::impl_method_body(&source, head);
        assert!(body.contains("paired_runtime_capabilities("), "{head}");
    }
}

#[test]
fn restart_choice_keeps_the_original_observation_generation_and_intent() {
    let source = crate::test_support::crate_code("runtime/proxy/runtime_config.rs");
    let body = crate::commands::guard_scan::impl_method_body(
        &source,
        "    fn restart_choice_at_revision(",
    );
    assert!(body.contains("selector_operation_is_current(generation, intent)"));
    assert!(!body.contains("let generation = self.gate.generation()"));
    assert!(!body.contains("let intent = self.selector_reconcile.intent_generation()"));
}

fn group(tag: &str, selected: &str, members: &[&str]) -> daemon::Group {
    daemon::Group {
        tag: tag.into(),
        selected: selected.into(),
        items: members
            .iter()
            .map(|tag| daemon::GroupItem {
                tag: (*tag).into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}
fn graph(default: &str, members: &[&str]) -> Value {
    json!({"outbounds":[{"type":"selector","tag":"scope","default":default,"outbounds":members}]})
}
#[test]
fn unchanged_controls_preserve_actual_winner() {
    let config = graph("a", &["a", "b"]);
    assert!(
        selector_intents(&config, &config, &[group("scope", "b", &["a", "b"])], false)
            .unwrap()
            .is_empty()
    );
}
#[test]
fn deleted_active_member_binds_fallback_to_observed_path() {
    let intents = selector_intents(
        &graph("a", &["a", "b"]),
        &graph("a", &["a"]),
        &[group("scope", "b", &["a", "b"])],
        false,
    )
    .unwrap();
    assert_eq!(intents[0].selected, "a");
    assert_eq!(intents[0].expected_selection_path, ["scope", "b"]);
    assert!(!intents[0].pin_current_tcp);
}
#[test]
fn freeze_requires_exact_tcp_terminal() {
    let old = graph("scope-test", &["scope-test", "a", "b"]);
    let groups = [
        group("scope", "scope-test", &["scope-test", "a", "b"]),
        group("scope-test", "a", &["a", "b"]),
    ];
    assert!(selector_intents(&old, &graph("b", &["a", "b"]), &groups, true).is_err());
    let intents = selector_intents(&old, &graph("a", &["a", "b"]), &groups, true).unwrap();
    assert!(intents[0].pin_current_tcp);
    assert_eq!(
        intents[0].expected_selection_path,
        ["scope", "scope-test", "a"]
    );
}
#[test]
fn invalid_members_and_cycles_are_rejected() {
    assert!(selector_intents(&graph("a", &["a"]), &graph("b", &[]), &[], false).is_err());
    assert!(selector_intents(
        &graph("a", &["a"]),
        &graph("b", &["b"]),
        &[group("scope", "scope", &["scope"])],
        false
    )
    .is_err());
}
#[test]
fn structural_restart_tracks_the_effective_lan_listener() {
    let mut implicit = runnable_config_fixture();
    implicit.as_object_mut().unwrap().remove("allowLan");
    let mut disabled = implicit.clone();
    disabled["allowLan"] = json!(false);
    let mut enabled = disabled.clone();
    enabled["allowLan"] = json!(true);

    assert!(!structural_runtime_change(
        &implicit,
        &disabled,
        Platform::Linux
    ));
    assert!(structural_runtime_change(
        &disabled,
        &enabled,
        Platform::Linux
    ));
}

#[test]
fn structural_restart_tracks_the_platform_takeover() {
    let mut system = runnable_config_fixture();
    system["proxyModeType"] = json!("systemProxy");
    let mut omitted = system.clone();
    omitted.as_object_mut().unwrap().remove("proxyModeType");
    let mut tun = system.clone();
    tun["proxyModeType"] = json!("tun");
    let mut manual = system.clone();
    manual["proxyModeType"] = json!("manual");

    for platform in [Platform::Android, Platform::Ios] {
        assert!(!structural_runtime_change(&omitted, &tun, platform));
        assert!(!structural_runtime_change(&system, &tun, platform));
        assert!(!structural_runtime_change(&manual, &tun, platform));
    }
    for platform in [Platform::Linux, Platform::Mac, Platform::Win] {
        assert!(!structural_runtime_change(&omitted, &system, platform));
        assert!(structural_runtime_change(&system, &tun, platform));
        assert!(structural_runtime_change(&system, &manual, platform));
    }
}

#[test]
fn saved_tun_settings_create_runtime_debt_only_when_tun_takes_over() {
    let mut before = runnable_config_fixture();
    before["tunConfig"] = json!({
        "autoRoute": true,
        "strictRoute": true,
        "macFilterMode": "exclude",
        "macFilterList": ["02:11:22:33:44:55"],
        "neighborDomains": [".lan"]
    });
    let mut after = before.clone();
    after["tunConfig"] = json!({
        "autoRoute": false,
        "strictRoute": false,
        "macFilterMode": "include",
        "macFilterList": ["02:11:22:33:44:56"],
        "neighborDomains": [".home.arpa"]
    });
    let norm = |value: &Value, platform| {
        let projected = user_config_for_runtime_comparison(value.clone(), platform).unwrap();
        polaris_config_engine::builder::orchestration::config_generation_norm(&projected, None)
    };

    for platform in [Platform::Linux, Platform::Mac, Platform::Win] {
        for mode in ["systemProxy", "manual", "tun"] {
            before["proxyModeType"] = json!(mode);
            after["proxyModeType"] = json!(mode);
            let active = mode == "tun";
            assert_eq!(
                structural_runtime_change(&before, &after, platform),
                active,
                "{platform:?} {mode}"
            );
            assert_eq!(
                norm(&before, platform) != norm(&after, platform),
                active,
                "{platform:?} {mode}"
            );
        }
    }
    assert_eq!(before["tunConfig"]["autoRoute"], true);
    assert_eq!(after["tunConfig"]["autoRoute"], false);
}

#[test]
fn unchanged_tun_and_cache_are_not_restart_reasons() {
    let mut old = runnable_config_fixture();
    old["proxyModeType"] = json!("tun");
    old["tunConfig"]["mtu"] = json!(1500);
    old["dnsConfig"]["optimisticCache"] = json!(false);
    let mut next = old.clone();
    next["dnsConfig"]["optimisticCache"] = json!(true);
    next["tunConfig"]["inboundExcludeCidrs"] = json!([]);
    assert!(!structural_runtime_change(&old, &next, Platform::Linux));
    next["tunConfig"]["mtu"] = json!(1400);
    assert!(structural_runtime_change(&old, &next, Platform::Linux));

    let norm = |value: &Value, platform| {
        let comparison = user_config_for_runtime_comparison(value.clone(), platform).unwrap();
        polaris_config_engine::builder::orchestration::config_generation_norm(&comparison, None)
    };
    old["tunConfig"]["strictRoute"] = json!(true);
    let mut legacy_edit = old.clone();
    legacy_edit["tunConfig"]["strictRoute"] = json!(false);
    for (platform, changes_runtime) in [
        (Platform::Mac, false),
        (Platform::Win, true),
        (Platform::Linux, true),
    ] {
        assert_eq!(
            structural_runtime_change(&old, &legacy_edit, platform),
            changes_runtime,
            "strictRoute preflight for {platform:?}"
        );
        assert_eq!(
            norm(&old, platform) != norm(&legacy_edit, platform),
            changes_runtime,
            "strictRoute pending debt for {platform:?}"
        );
    }
    assert_eq!(legacy_edit["tunConfig"]["strictRoute"], false);
    let mut implicit = legacy_edit.clone();
    implicit["tunConfig"]
        .as_object_mut()
        .unwrap()
        .remove("strictRoute");
    assert!(!structural_runtime_change(
        &legacy_edit,
        &implicit,
        Platform::Mac
    ));
    assert_eq!(
        norm(&legacy_edit, Platform::Mac),
        norm(&implicit, Platform::Mac)
    );
    legacy_edit["tunConfig"]["mtu"] = json!(1400);
    assert!(structural_runtime_change(&old, &legacy_edit, Platform::Mac));
    assert_ne!(norm(&old, Platform::Mac), norm(&legacy_edit, Platform::Mac));
}

fn host_dns_restart_fixture() -> (
    Arc<ProxyRuntime>,
    crate::test_support::TestDir,
    Value,
    Value,
) {
    let (rt, dir) = crate::runtime::proxy::tests::test_runtime_on(Platform::Mac);
    let mut raw = runnable_config_fixture();
    raw["proxyModeType"] = "tun".into();
    raw["dnsConfig"]["takeoverSystemDns"] = true.into();
    rt.config.save_full(&raw).unwrap();
    let running = rt.config.current().unwrap();
    let generation = rt.bump_generation();
    *rt.status.write().unwrap() = super::super::ProxyStatus {
        running: true,
        main_generation: generation,
        ..Default::default()
    };
    *rt.current_config.write().unwrap() = Some(running.clone());
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    let mut candidate = running.clone();
    candidate["dnsConfig"]["takeoverSystemDns"] = false.into();
    rt.config.save_full(&candidate).unwrap();
    let candidate = rt.config.current().unwrap();
    (rt, dir, running, candidate)
}

#[tokio::test]
async fn host_dns_baseline_rejection_and_wrong_token_preserve_running_config() {
    let (rt, _dir, running, candidate) = host_dns_restart_fixture();
    let generation = rt.gate.generation();
    let intent = rt.register_selector_intent();
    let Err(rejection) =
        rt.prepare_runtime_host_effects(&candidate, &running, generation, intent, false)
    else {
        panic!("host DNS changes require an accepted physical baseline");
    };
    assert!(rejection.restart_required);
    assert_eq!(
        rejection.reasons[0].code,
        "HOST_PHYSICAL_BASELINE_UNAVAILABLE"
    );
    assert_eq!(rejection.reasons[0].path, "runtime.hostEffects");
    let result = rt.restart_choice(
        &candidate,
        "hostEffectsRequireRestart",
        vec![rejection.reasons[0].path.clone()],
        generation,
        intent,
    );
    assert_eq!(result.status, "restartRequired");
    assert!(result.restart_confirmation.is_some());
    // Declining confirmation sends no operation: D and its debt remain, R stays old.
    assert_eq!(rt.current_config_snapshot(), Some(running.clone()));
    assert_eq!(rt.config.current().unwrap(), candidate);
    assert!(rt.pending_changes().pending_apply);
    assert!(rt.pending_force_restart.read().unwrap().is_none());

    let rejected = rt
        .apply_pending_transaction(Some("wrong-token".into()))
        .await;
    assert_eq!(rejected.status, "conflict");
    assert_eq!(rt.current_config_snapshot(), Some(running.clone()));
    assert!(rt.pending_changes().pending_apply);
    // No admitted runtime baseline: the real Apply entry fails before any RPC/spawn.
    let failed = rt.apply_pending_transaction(None).await;
    assert_eq!(failed.status, "unconfirmed");
    assert_eq!(rt.current_config_snapshot(), Some(running));
    assert_eq!(rt.config.current().unwrap(), candidate);
    assert!(rt.pending_changes().pending_apply);
    assert!(rt.pending_force_restart.read().unwrap().is_none());
}

#[tokio::test]
async fn required_restart_is_confirmed_once_by_the_backend() {
    let (rt, _dir, running, candidate) = host_dns_restart_fixture();
    let pending = ts_pending_raw_fixture(&rt, candidate.clone());
    let (_rpc, server) =
        native_retirement_rpc_peer(&rt, &pending, committed_ts_receipt(&pending)).await;
    let choice = rt.restart_choice_for_test();
    assert_eq!(choice.status, "restartRequired");
    let reasons = choice.reasons.clone();
    let initial = RuntimeApplyResult {
        transaction_id: Some(pending.plan.transaction_id.clone()),
        ..RuntimeApplyResult::status("unconfirmed")
    };
    let owner = StagedSaveOwner::capture(&rt, rt.config.saved_revision());
    let result = rt
        .apply_required_restart_from(
            choice,
            Some(TailscaleRebuildOrigin::Transaction {
                id: pending.plan.transaction_id.clone(),
                replay: None,
            }),
        )
        .await;
    assert_eq!(result.status, "applied");
    assert!(result.auto_rebuilt);
    assert_eq!(result.reasons, reasons);
    assert!(result.restart_confirmation.is_none());
    let id = result.apply_id.expect("scheduled restart id");
    assert_eq!(
        rt.runtime_apply_events
            .borrow()
            .tailscale_apply_id(owner, &initial),
        Some(id)
    );
    let scheduled = rt.pending_force_restart.read().unwrap().clone();
    let Some((scheduled_id, snapshot, super::super::ForceRestartSource::Confirmed { .. })) =
        scheduled
    else {
        panic!("automatic confirmation must use the confirmed restart path");
    };
    assert_eq!((scheduled_id, snapshot), (id, candidate));
    assert_eq!(rt.current_config_snapshot(), Some(running));
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn automatic_restart_keeps_token_and_revision_conflicts() {
    let (rt, _dir, running, candidate) = host_dns_restart_fixture();
    let pending = ts_pending_raw_fixture(&rt, candidate);
    let (_rpc, server) =
        native_retirement_rpc_peer(&rt, &pending, committed_ts_receipt(&pending)).await;
    let stale = rt.restart_choice_for_test();
    let current = rt.restart_choice_for_test();
    let result = rt.apply_required_restart(stale).await;
    assert_eq!(result.status, "conflict");
    assert!(!result.auto_rebuilt);
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    // A later save invalidates the current choice inside the confirmed path.
    rt.config.save_full(&running).unwrap();
    let result = rt.apply_required_restart(current).await;
    assert_eq!(result.status, "conflict");
    assert!(!result.auto_rebuilt);
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert_eq!(rt.current_config_snapshot(), Some(running));
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn repeated_restart_request_fails_without_another_choice() {
    let (rt, _dir, _running, _candidate) = host_dns_restart_fixture();
    let mut repeated = RuntimeApplyResult::restart_required("structuralChange", vec![]);
    repeated.restart_confirmation = Some("second".into());
    let result = rt.settle_automatic_restart(repeated, vec![]);
    assert_eq!(result.status, "rejected");
    assert!(!result.auto_rebuilt);
    assert!(result.restart_confirmation.is_none());
    assert_eq!(result.reasons[0].code, "AUTOMATIC_RESTART_REPEATED");
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert!(rt.pending_changes().pending_apply);
}

#[tokio::test]
async fn failed_automatic_confirmation_keeps_the_original_failure() {
    let (rt, _dir, running, candidate) = host_dns_restart_fixture();
    let choice = rt.restart_choice_for_test();
    // No admitted runtime baseline: the confirmed path refuses before any restart.
    let result = rt.apply_required_restart(choice).await;
    assert_eq!(result.status, "unconfirmed");
    assert!(!result.auto_rebuilt);
    assert!(result.apply_id.is_none());
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert_eq!(rt.current_config_snapshot(), Some(running));
    assert_eq!(rt.config.current().unwrap(), candidate);
    assert!(rt.pending_changes().pending_apply);
}

async fn blocked_save_fixture() -> (
    Arc<ProxyRuntime>,
    crate::test_support::TestDir,
    tokio::task::JoinHandle<Result<(), polaris_singbox_grpc::tonic::transport::Error>>,
    Value,
    Value,
) {
    let (rt, dir, running, candidate) = host_dns_restart_fixture();
    let pending = ts_pending_raw_fixture(&rt, running.clone());
    *rt.switch_snapshot.write().unwrap() = Some(ProxyRuntime::build_switch_snapshot(
        &pending.typed,
        &pending.generated,
        &pending.deps,
    ));
    let (_rpc, server) =
        native_retirement_rpc_peer(&rt, &pending, committed_ts_receipt(&pending)).await;
    (rt, dir, server, running, candidate)
}

fn save_log_level(rt: &ProxyRuntime, base: &Value) -> (Value, StagedSaveOwner) {
    let mut latest = base.clone();
    latest["logLevel"] = json!("debug");
    rt.config.save_full(&latest).unwrap();
    let owner = StagedSaveOwner::capture(rt, rt.config.saved_revision());
    (rt.config.current().unwrap(), owner)
}

fn last_runtime_apply(rt: &ProxyRuntime) -> Option<&'static str> {
    let state = rt.runtime_config_apply.lock().unwrap();
    state.last.as_ref().map(|last| last.status)
}

/// The outcome of the same Save made while the runtime is idle.
async fn idle_save_outcome(from_candidate: bool) -> Option<&'static str> {
    let (rt, _dir, server, running, candidate) = blocked_save_fixture().await;
    if !from_candidate {
        rt.config.save_full(&running).unwrap();
    }
    let (latest, owner) = save_log_level(&rt, if from_candidate { &candidate } else { &running });
    let _ = rt
        .apply_staged_save_if_current(running, latest, owner, true, |_| {})
        .await;
    server.abort();
    last_runtime_apply(&rt)
}

async fn replayed_save_outcome(rt: &ProxyRuntime) -> Option<&'static str> {
    for _ in 0..50 {
        if let Some(status) = last_runtime_apply(rt) {
            return Some(status);
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    None
}

#[tokio::test]
async fn save_behind_a_queued_rebuild_replays_the_latest_save() {
    let idle = idle_save_outcome(true).await;
    assert!(idle.is_some());
    let (rt, _dir, server, _running, candidate) = blocked_save_fixture().await;
    // The first Save's automatic rebuild waits behind the restart debounce.
    let rebuild = rt
        .apply_required_restart(rt.restart_choice_for_test())
        .await;
    assert_eq!(rebuild.status, "applied");
    let (latest, owner) = save_log_level(&rt, &candidate);
    assert!(rt
        .apply_staged_save_if_current(candidate, latest, owner, true, |_| {})
        .await
        .is_none());
    assert_eq!(last_runtime_apply(&rt), None);

    // The newer revision drops the queued rebuild; the latest Save still applies.
    assert_eq!(replayed_save_outcome(&rt).await, idle);
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    server.abort();
}

#[tokio::test]
async fn scoped_save_behind_a_queued_rebuild_leaves_later_manual_save_pending() {
    let (rt, _dir, server, running, candidate) = blocked_save_fixture().await;
    let rebuild = rt
        .apply_required_restart(rt.restart_choice_for_test())
        .await;
    assert_eq!(rebuild.status, "applied");
    let (restored, owner) = save_log_level(&rt, &candidate);
    assert!(rt
        .apply_saved_edit_if_current(candidate, restored, owner, SavedEditScope::Exact, |_| {})
        .await
        .is_none());
    assert!(rt
        .runtime_config_apply
        .lock()
        .unwrap()
        .blocked_save
        .is_none());

    let mut later = running.clone();
    later["mixedPort"] = json!(18765);
    rt.config.save_full(&later).unwrap();
    let later = rt.config.current().unwrap();
    for _ in 0..50 {
        if queued_rebuild(&rt).is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(queued_rebuild(&rt).is_none());
    assert_eq!(last_runtime_apply(&rt), None);
    assert_eq!(rt.current_config_snapshot(), Some(running));
    assert_eq!(rt.config.current().unwrap(), later);
    assert!(rt.pending_changes().pending_apply);
    server.abort();
}

#[tokio::test]
async fn save_during_a_lifecycle_operation_replays_once_it_ends() {
    let idle = idle_save_outcome(false).await;
    assert!(idle.is_some());
    let (rt, _dir, server, running, _) = blocked_save_fixture().await;
    rt.config.save_full(&running).unwrap();
    let (latest, owner) = save_log_level(&rt, &running);
    rt.gate.begin();
    assert!(rt
        .apply_staged_save_if_current(running, latest, owner, true, |_| {})
        .await
        .is_none());
    rt.gate.end(polaris_core_supervisor::LifecycleKind::Start);
    assert_eq!(last_runtime_apply(&rt), None);

    assert_eq!(replayed_save_outcome(&rt).await, idle);
    server.abort();
}

fn queued_rebuild(rt: &ProxyRuntime) -> Option<Value> {
    match rt.pending_force_restart.read().unwrap().clone() {
        Some((_, snapshot, super::super::ForceRestartSource::Confirmed { .. })) => Some(snapshot),
        _ => None,
    }
}

async fn hot_edit_runtime() -> (
    Arc<ProxyRuntime>,
    crate::test_support::TestDir,
    NativeRetirementRpcFixture,
    tokio::task::JoinHandle<Result<(), polaris_singbox_grpc::tonic::transport::Error>>,
) {
    let (rt, dir, _) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut running = runnable_config_fixture();
    running["proxyMode"] = json!("global");
    running["proxyModeType"] = json!("manual");
    running["clashApiSecret"] = json!("native-retirement-test");
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    *rt.current_config.write().unwrap() = Some(running.clone());
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    *rt.switch_snapshot.write().unwrap() = Some(Default::default());
    let pending = ts_pending_raw_fixture(&rt, running);
    let (rpc, server) = native_retirement_rpc_peer(
        &rt,
        &pending,
        daemon::RuntimeConfigOperation {
            active: pending.plan.expected.clone(),
            control_revision: pending.plan.expected_control_revision,
            ..Default::default()
        },
    )
    .await;
    *rpc.selected_group_member.lock().unwrap() = Some("direct".into());
    (rt, dir, rpc, server)
}

fn prepare_mode_edit(rt: &ProxyRuntime) -> PreparedConfigEdit {
    let (_, edit) = rt
        .config
        .prepare_config_edit(|candidate| {
            candidate["proxyMode"] = json!("smart");
            crate::runtime::config::Decision::Write(())
        })
        .unwrap();
    edit.unwrap()
}

fn restart_plan() -> daemon::RuntimeConfigPlan {
    daemon::RuntimeConfigPlan {
        contract_version: 1,
        errors: vec![daemon::RuntimePlanError {
            code: "RESTART_REQUIRED".into(),
            effective_path: "route".into(),
            ..Default::default()
        }],
        impacts: vec![daemon::RuntimeImpact {
            update_class: daemon::RuntimeUpdateClass::RestartRequired as i32,
            effective_path: "route".into(),
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn save_smart_mode(rt: &ProxyRuntime) -> (Value, Value, StagedSaveOwner) {
    let running = rt.config.current().unwrap();
    let mut candidate = running.clone();
    candidate["proxyMode"] = json!("smart");
    rt.config.save_full(&candidate).unwrap();
    let owner = StagedSaveOwner::capture(rt, rt.config.saved_revision());
    (running, rt.config.current().unwrap(), owner)
}

#[tokio::test]
async fn restart_requiring_save_rebuilds_automatically() {
    let (rt, _dir, rpc, server) = hot_edit_runtime().await;
    let (running, candidate, owner) = save_smart_mode(&rt);
    *rpc.failed_plan_reply.lock().unwrap() = Some(restart_plan());
    let result = rt
        .apply_staged_save_if_current(running, candidate.clone(), owner, true, |_| {})
        .await
        .expect("the exact Save keeps its receipt");
    assert_eq!(result.status, "applied");
    assert!(result.auto_rebuilt);
    assert_eq!(result.runtime_generation, Some(owner.generation));
    assert_eq!(result.selection_intent_generation, Some(owner.intent));
    assert_eq!(
        result
            .reasons
            .iter()
            .map(|reason| (reason.code, reason.path.as_str()))
            .collect::<Vec<_>>(),
        [("structuralChange", "route")]
    );
    assert_eq!(queued_rebuild(&rt), Some(candidate));
    server.abort();
}

#[tokio::test]
async fn blocked_restart_save_replays_into_one_rebuild() {
    let (rt, _dir, rpc, server) = hot_edit_runtime().await;
    let (running, candidate, owner) = save_smart_mode(&rt);
    *rpc.failed_plan_reply.lock().unwrap() = Some(restart_plan());
    rt.gate.begin();
    assert!(rt
        .apply_staged_save_if_current(running, candidate.clone(), owner, true, |_| {})
        .await
        .is_none());
    rt.gate.end(polaris_core_supervisor::LifecycleKind::Start);
    for _ in 0..50 {
        if queued_rebuild(&rt).is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(queued_rebuild(&rt), Some(candidate));
    // The replay consumed its single Plan and left no blocked Save to replay
    // again once the queued rebuild's own lifecycle ends.
    assert!(rpc.failed_plan_reply.lock().unwrap().is_none());
    assert!(rt
        .runtime_config_apply
        .lock()
        .unwrap()
        .blocked_save
        .is_none());
    server.abort();
}

// A legacy (policy 0) pairing promises no confirmation bit, so the client
// itself asks before a disruptive applicable plan. A mock plan that claims
// `impact_confirmation_required` under policy 0 is a protocol conflict instead.
#[tokio::test]
async fn impact_confirming_mode_edit_still_needs_manual() {
    let (rt, _dir, rpc, server) = hot_edit_runtime().await;
    *rpc.failed_plan_reply.lock().unwrap() = Some(daemon::RuntimeConfigPlan {
        contract_version: 1,
        applicable: true,
        plan_id: "plan".into(),
        transaction_id: "transaction".into(),
        candidate_digest: "candidate".into(),
        impact_digest: "impact".into(),
        expires_at_unix_milli: i64::MAX,
        impacts: vec![daemon::RuntimeImpact {
            update_class: 2,
            reconnect_required: true,
            affected_session_classes: vec!["existing TUN TCP flows".into()],
            ..Default::default()
        }],
        ..Default::default()
    });
    let revision = rt.config.saved_revision();
    let HotConfigEditOutcome::NeedsManual(reasons) = rt
        .apply_hot_config_edit(&prepare_mode_edit(&rt))
        .await
        .unwrap()
    else {
        panic!("an impact confirmation must return needsManual before writing");
    };
    assert_eq!(reasons[0].code, "impactConfirmationRequired");
    assert_eq!(rt.config.saved_revision(), revision);
    assert_eq!(queued_rebuild(&rt), None);
    server.abort();
}

// A restart that only execution discovers still belongs to the saved revision.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn saved_execution_restart_rebuilds_automatically() {
    let (rt, _dir, _rpc, server) = hot_edit_runtime().await;
    let (_, candidate, owner) = save_smart_mode(&rt);
    let mut pending = ts_pending_raw_fixture(&rt, candidate.clone());
    pending.saved_revision = Some(owner.revision);
    let (root, proof) = crate::runtime::route_binding::blocked_physical_binding_proof_for_test(
        pending.generation,
        rt.network_epoch().expect("desktop watcher epoch"),
        true,
    );
    pending.protected_physical_root = Some(root);
    pending.protected_binding_plan = Some(proof);
    let client = rt
        .runtime_management_client(pending.generation)
        .await
        .unwrap();
    let result = rt
        .execute_prepared_runtime_candidate(client, pending, None, false, 0)
        .await;
    let result = rt.apply_required_restart(result).await;
    assert_eq!(result.status, "applied");
    assert!(result.auto_rebuilt);
    assert_eq!(queued_rebuild(&rt), Some(candidate));
    server.abort();
}

// The tray's mode switch takes this path and has no Apply bar of its own.
#[tokio::test]
async fn restart_requiring_mode_edit_saves_and_rebuilds_automatically() {
    let (rt, _dir, rpc, server) = hot_edit_runtime().await;
    *rpc.failed_plan_reply.lock().unwrap() = Some(restart_plan());
    let edit = prepare_mode_edit(&rt);
    let HotConfigEditOutcome::Saved {
        runtime_apply: Some(result),
        revision,
        ..
    } = rt.apply_hot_config_edit(&edit).await.unwrap()
    else {
        panic!("a restart-requiring edit must save and rebuild");
    };
    assert_eq!(result.status, "applied");
    assert!(result.auto_rebuilt);
    assert_eq!(rt.config.saved_revision(), revision);
    assert_eq!(rt.config.current().unwrap(), edit.candidate);
    assert_eq!(queued_rebuild(&rt), Some(edit.candidate));
    server.abort();
}

// The subscription scheduler refreshes without interrupting connections.
#[tokio::test]
async fn background_refresh_restart_saves_as_pending() {
    let (rt, _dir, rpc, server) = hot_edit_runtime().await;
    *rpc.failed_plan_reply.lock().unwrap() = Some(restart_plan());
    let edit = prepare_mode_edit(&rt);
    let owner = StagedSaveOwner::capture(&rt, edit.revision);
    let HotConfigEditOutcome::NeedsManual(reasons) =
        rt.apply_hot_subscription_edit(&edit, false).await.unwrap()
    else {
        panic!("a background restart must return needsManual before writing");
    };
    assert_eq!(reasons[0].path, "route");
    assert_eq!(rt.config.saved_revision(), edit.revision);
    rt.commit_manual_resource_edit(&edit, owner)
        .await
        .unwrap()
        .expect("the caller saves the refresh as pending work");
    assert!(rt.pending_changes().pending_apply);
    assert_eq!(queued_rebuild(&rt), None);
    server.abort();
}

#[tokio::test]
async fn refresh_requiring_restart_cannot_replace_a_pending_listener() {
    let (rt, _dir, rpc, server) = hot_edit_runtime().await;
    let mut saved = rt.config.current().unwrap();
    let baseline = ts_pending_raw_fixture(&rt, saved.clone());
    *rt.switch_snapshot.write().unwrap() = Some(ProxyRuntime::build_switch_snapshot(
        &baseline.typed,
        &baseline.generated,
        &baseline.deps,
    ));
    saved["mixedPort"] = json!(40981);
    rt.config.save_full(&saved).unwrap();
    let (_, edit) = rt.config.prepare_config_edit(|config| {
        config["servers"] = json!([{"id":"a", "name":"A", "protocol":"socks", "address":"127.0.0.1", "port":18651}]);
        crate::runtime::config::Decision::Write(())
    }).unwrap();
    *rpc.failed_plan_reply.lock().unwrap() = Some(restart_plan());
    let edit = edit.unwrap();
    assert!(matches!(
        rt.apply_hot_subscription_edit(&edit, false).await.unwrap(),
        HotConfigEditOutcome::BlockedByPending
    ));
    assert!(rpc.failed_plan_reply.lock().unwrap().is_none());
    assert_eq!(rt.config.current().unwrap(), saved);
    assert_eq!(queued_rebuild(&rt), None);
    server.abort();
}

#[tokio::test]
async fn manual_refresh_restart_rebuilds_automatically() {
    let (rt, _dir, rpc, server) = hot_edit_runtime().await;
    *rpc.failed_plan_reply.lock().unwrap() = Some(restart_plan());
    let edit = prepare_mode_edit(&rt);
    let HotConfigEditOutcome::Saved {
        runtime_apply: Some(result),
        ..
    } = rt.apply_hot_subscription_edit(&edit, true).await.unwrap()
    else {
        panic!("a manual refresh must save and rebuild");
    };
    assert!(result.auto_rebuilt);
    assert_eq!(queued_rebuild(&rt), Some(edit.candidate));
    server.abort();
}

// The rule resource scheduler publishes its batch through a staged Save.
#[tokio::test]
async fn background_resource_save_restart_stays_pending() {
    let (rt, _dir, rpc, server) = hot_edit_runtime().await;
    let (running, candidate, owner) = save_smart_mode(&rt);
    *rpc.failed_plan_reply.lock().unwrap() = Some(restart_plan());
    let result = rt
        .apply_staged_save_if_current(running, candidate, owner, false, |_| {})
        .await;
    assert!(result.is_none_or(|result| result.restart_confirmation.is_none()));
    assert!(rpc.failed_plan_reply.lock().unwrap().is_none());
    assert!(rt.pending_changes().pending_apply);
    assert_eq!(queued_rebuild(&rt), None);
    server.abort();
}

#[tokio::test]
async fn blocked_background_save_replays_without_rebuild() {
    let (rt, _dir, rpc, server) = hot_edit_runtime().await;
    let (running, candidate, owner) = save_smart_mode(&rt);
    *rpc.failed_plan_reply.lock().unwrap() = Some(restart_plan());
    rt.gate.begin();
    assert!(rt
        .apply_staged_save_if_current(running, candidate, owner, false, |_| {})
        .await
        .is_none());
    rt.gate.end(polaris_core_supervisor::LifecycleKind::Start);
    // The same window in which a user Save's replay queues its rebuild.
    for _ in 0..50 {
        if queued_rebuild(&rt).is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(queued_rebuild(&rt), None);
    assert!(rpc.failed_plan_reply.lock().unwrap().is_none());
    assert!(rt.pending_changes().pending_apply);
    server.abort();
}

// The replay applies the newest saved revision, including a user's Save.
#[tokio::test]
async fn blocked_user_save_after_background_save_still_rebuilds() {
    let (rt, _dir, rpc, server) = hot_edit_runtime().await;
    let (running, candidate, owner) = save_smart_mode(&rt);
    *rpc.failed_plan_reply.lock().unwrap() = Some(restart_plan());
    rt.gate.begin();
    for auto_rebuild in [false, true] {
        assert!(rt
            .apply_staged_save_if_current(
                running.clone(),
                candidate.clone(),
                owner,
                auto_rebuild,
                |_| {}
            )
            .await
            .is_none());
    }
    rt.gate.end(polaris_core_supervisor::LifecycleKind::Start);
    for _ in 0..50 {
        if queued_rebuild(&rt).is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(queued_rebuild(&rt), Some(candidate));
    server.abort();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn background_execution_restart_stays_pending() {
    let (rt, _dir, _rpc, server) = hot_edit_runtime().await;
    let (_, candidate, owner) = save_smart_mode(&rt);
    let mut pending = ts_pending_raw_fixture(&rt, candidate);
    pending.saved_revision = Some(owner.revision);
    pending.auto_rebuild = false;
    let (root, proof) = crate::runtime::route_binding::blocked_physical_binding_proof_for_test(
        pending.generation,
        rt.network_epoch().expect("desktop watcher epoch"),
        true,
    );
    pending.protected_physical_root = Some(root);
    pending.protected_binding_plan = Some(proof);
    let client = rt
        .runtime_management_client(pending.generation)
        .await
        .unwrap();
    let result = rt
        .execute_prepared_runtime_candidate(client, pending, None, false, 0)
        .await;
    assert_eq!(result.status, "restartRequired");
    assert!(result.restart_confirmation.is_none());
    server.abort();
}

fn prepare_log_edit(rt: &ProxyRuntime) -> PreparedConfigEdit {
    let (_, edit) = rt
        .config
        .prepare_config_edit(|candidate| {
            candidate["logLevel"] = json!("debug");
            crate::runtime::config::Decision::Write(())
        })
        .unwrap();
    edit.unwrap()
}

#[tokio::test]
async fn hot_config_edit_without_pairing_never_writes_or_publishes_the_candidate() {
    let (rt, _dir, running, prior_saved) = host_dns_restart_fixture();
    let prior_owner = StagedSaveOwner::capture(&rt, rt.config.saved_revision());
    let prior_choice = rt.restart_choice(
        &prior_saved,
        "hostEffectsRequireRestart",
        vec![],
        prior_owner.generation,
        prior_owner.intent,
    );
    assert_eq!(prior_choice.status, "restartRequired");
    rt.config.save_full(&running).unwrap();
    let baseline = ts_pending_raw_fixture(&rt, running.clone());
    *rt.switch_snapshot.write().unwrap() = Some(ProxyRuntime::build_switch_snapshot(
        &baseline.typed,
        &baseline.generated,
        &baseline.deps,
    ));
    rt.config.set_staged_pending(true);
    let edit = prepare_log_edit(&rt);
    let owner = StagedSaveOwner::capture(&rt, edit.revision);
    assert!(rt.runtime_config_apply.lock().unwrap().restart.is_some());
    assert!(matches!(
        rt.hot_config_edit_projection(&edit.previous, None, owner),
        Ok(None)
    ));
    assert!(matches!(
        rt.hot_config_edit_projection(&edit.previous, None, prior_owner),
        Err(HotConfigEditOutcome::BlockedByPending),
    ));
    assert_ne!(edit.candidate, edit.previous);
    assert!(matches!(
        rt.apply_hot_config_edit(&edit).await.unwrap(),
        HotConfigEditOutcome::Retryable,
    ));
    assert_eq!(rt.config.saved_revision(), edit.revision);
    assert_eq!(rt.config.current().unwrap(), running);
    assert_eq!(rt.current_config_snapshot(), Some(running.clone()));
    assert!(!rt.pending_changes().pending_apply);
    assert!(rt.runtime_config_apply.lock().unwrap().last.is_none());
    assert!(rt.pending_force_restart.read().unwrap().is_none());

    let mut changed = running.clone();
    changed["logLevel"] = json!("warn");
    rt.config.save_full(&changed).unwrap();
    rt.config.save_full(&running).unwrap();
    assert!(matches!(
        rt.apply_hot_config_edit(&edit).await.unwrap(),
        HotConfigEditOutcome::Conflict,
    ));
    assert_eq!(rt.config.current().unwrap(), running);
}

#[tokio::test]
async fn hot_config_edit_withdraws_only_the_requested_saved_node_change() {
    use crate::runtime::config::Decision;
    use crate::runtime::node_fingerprints;

    for (unrelated_save, protocol_edit) in [(false, false), (true, false), (false, true)] {
        let (rt, _dir, mut running, _) = host_dns_restart_fixture();
        running["servers"] = json!([{
            "id": "wg-1", "name": "WG", "protocol": "wireguard",
            "address": "192.0.2.22", "port": 51820,
            "wireguardSettings": {
                "privateKey": "private", "localAddress": ["172.16.0.2/32"], "peerPublicKey": "peer",
                "allowedIPs": ["0.0.0.0/0"], "mtu": 1400, "persistentKeepalive": 15
            }
        }]);
        rt.config.save_full(&running).unwrap();
        let running = rt.config.current().unwrap();
        *rt.current_config.write().unwrap() = Some(running.clone());
        *rt.startup_snapshot.write().unwrap() = Some(running.clone());
        *rt.switch_snapshot.write().unwrap() = Some(super::super::hot_switch::SwitchSnapshot {
            fingerprints: node_fingerprints::modified_table_json(&running),
            ..Default::default()
        });
        let generation = rt.core_generation();
        let mut saved = running.clone();
        if protocol_edit {
            saved["servers"][0] = json!({
                "id": "wg-1", "name": "HTTP", "protocol": "http",
                "address": "192.0.2.22", "port": 8080
            });
        } else {
            saved["servers"][0]["port"] = json!(51821);
            saved["servers"][0]["wireguardSettings"]["persistentKeepalive"] = json!(25);
        }
        rt.config.save_full(&saved).unwrap();
        assert_eq!(rt.pending_changes().modified, vec!["wg-1"]);

        let prepare = |port| {
            rt.config
                .prepare_config_edit(|candidate| {
                    if protocol_edit {
                        candidate["servers"][0] = running["servers"][0].clone();
                    }
                    candidate["servers"][0]["port"] = json!(port);
                    candidate["servers"][0]["wireguardSettings"]["persistentKeepalive"] = json!(15);
                    Decision::Write(())
                })
                .unwrap()
                .1
                .unwrap()
        };
        assert!(matches!(
            rt.apply_hot_config_edit(&prepare(51822)).await.unwrap(),
            HotConfigEditOutcome::BlockedByPending,
        ));

        if unrelated_save {
            let stale = prepare(51820);
            saved["servers"][0]["wireguardSettings"]["mtu"] = json!(1420);
            saved["logLevel"] = json!("warn");
            rt.config.save_full(&saved).unwrap();
            assert!(matches!(
                rt.apply_hot_config_edit(&stale).await.unwrap(),
                HotConfigEditOutcome::Conflict,
            ));
        }
        assert!(matches!(
            rt.apply_hot_config_edit(&prepare(51820)).await.unwrap(),
            HotConfigEditOutcome::Saved {
                runtime_apply: None,
                saved_offline: false,
                ..
            },
        ));
        saved["servers"][0] = if unrelated_save {
            let mut expected = running["servers"][0].clone();
            expected["wireguardSettings"]["mtu"] = json!(1420);
            expected
        } else {
            running["servers"][0].clone()
        };
        assert_eq!(rt.config.current().unwrap(), saved);
        assert_eq!(rt.current_config_snapshot(), Some(running));
        assert_eq!(rt.pending_changes().pending_apply, unrelated_save);
        assert_eq!(rt.core_generation(), generation);
        assert!(rt.pending_force_restart.read().unwrap().is_none());
    }
}

#[test]
fn mesh_route_edit_keeps_pending_listener_ports() {
    let (rt, _dir) = crate::runtime::proxy::tests::test_runtime_on(Platform::Mac);
    let owner = StagedSaveOwner::capture(&rt, rt.config.saved_revision());
    let scope = |before: &Value, after: &Value| {
        rt.hot_config_edit_projection(before, Some((after, HotEditSource::Editor)), owner)
    };
    let subnet = json!(["10.42.0.0/16"]);
    let policy = json!({"mode": "block"});
    for (protocol, field, value) in [
        (
            "tailscale",
            "tailscaleSettings",
            json!({
                "routes": subnet, "acceptRoutes": true, "alwaysRouteSubnets": false,
                "advertiseRoutes": ["10.43.0.0/16"], "ephemeral": false, "sshServer": false,
                "exitNodeAllowLanAccess": false,
            }),
        ),
        (
            "wireguard",
            "wireguardSettings",
            json!({"allowedIPs": subnet, "alwaysRouteSubnets": false, "allowInternet": true}),
        ),
        ("openconnect", "meshRoutes", subnet.clone()),
        ("openvpn-client", "meshRoutes", subnet.clone()),
        ("masque-client", "meshRoutes", subnet.clone()),
        ("ikev2-client", "meshRoutes", subnet.clone()),
        ("tailscale", "meshInboundPolicy", policy),
    ] {
        let mut running = runnable_config_fixture();
        running["mixedPort"] = json!(40980);
        running["controlPort"] = json!(40982);
        running["servers"] = json!([
            {"id": "mesh", "name": "Mesh", "protocol": protocol, "address": "192.0.2.1", "port": 443}
        ]);
        if field == "tailscaleSettings" {
            running["servers"][0][field] = json!({"reverseMesh":false, "resolveByName":false});
        }
        if protocol == "openconnect" {
            running["servers"][0]["openconnectSettings"] = json!({
                "server":"192.0.2.1:443", "flavor":"anyconnect", "username":"demo",
                "password":"demo", "no_udp":false
            });
        }
        *rt.current_config.write().unwrap() = Some(running.clone());
        *rt.startup_snapshot.write().unwrap() = Some(running.clone());
        *rt.switch_snapshot.write().unwrap() = Some(super::super::hot_switch::SwitchSnapshot {
            fingerprints: crate::runtime::node_fingerprints::modified_table_json(&running),
            ..Default::default()
        });
        let mut saved = running.clone();
        saved["mixedPort"] = json!(40981);
        saved["httpPort"] = json!(40983);
        saved["controlPort"] = json!(40984);
        let mut edited = saved.clone();
        edited["servers"][0][field] = value;
        if protocol == "openconnect" {
            edited["servers"][0]["openconnectSettings"]
                .as_object_mut()
                .unwrap()
                .remove("no_udp");
        }
        let Ok(Some((base, projected))) = scope(&saved, &edited) else {
            panic!("{protocol} {field} should reach Core Plan with live ports");
        };
        assert_eq!(base, running);
        assert_eq!(projected, with_listener_ports(&edited, &running).unwrap());
        assert_eq!(rt.current_config_snapshot(), Some(running));

        let mut saved_with_other_debt = saved.clone();
        saved_with_other_debt["servers"][0]["address"] = json!("192.0.2.2");
        let mut edited_with_other_debt = edited.clone();
        edited_with_other_debt["servers"][0]["address"] = json!("192.0.2.2");
        assert!(matches!(
            scope(&saved_with_other_debt, &edited_with_other_debt),
            Err(HotConfigEditOutcome::BlockedByPending)
        ));

        edited["servers"][0]["port"] = json!(444);
        assert!(matches!(
            scope(&saved, &edited),
            Err(HotConfigEditOutcome::BlockedByPending)
        ));
    }
}

#[tokio::test]
async fn hot_config_edit_while_stopped_saves_for_next_start_without_a_runtime_receipt() {
    let (rt, _dir) = crate::runtime::proxy::tests::test_runtime_on(Platform::Mac);
    rt.config.save_full(&runnable_config_fixture()).unwrap();
    let edit = prepare_log_edit(&rt);
    assert!(matches!(
        rt.apply_hot_config_edit(&edit).await.unwrap(),
        HotConfigEditOutcome::Saved {
            runtime_apply: None,
            ..
        },
    ));
    assert_eq!(rt.config.current().unwrap(), edit.candidate);
    assert_eq!(rt.current_config_snapshot(), None);
    assert!(!rt.pending_changes().pending_apply);
}

#[tokio::test]
async fn hot_config_edit_while_stopped_consumes_deferred_deletions() {
    let (rt, _dir) = crate::runtime::proxy::tests::test_runtime_on(Platform::Mac);
    let mut raw = runnable_config_fixture();
    raw["servers"] = json!([{
        "id": "warp-1", "name": "WARP", "protocol": "wireguard",
        "address": "engage.cloudflareclient.com", "port": 2408,
        "wireguardSettings": {
            "privateKey": "private", "localAddress": ["172.16.0.2/32"],
            "peerPublicKey": "peer", "allowedIPs": ["0.0.0.0/0"],
            "warpDevice": { "deviceId": "dev-1", "token": "tok-1" }
        }
    }]);
    rt.config.save_full(&raw).unwrap();
    let (_, edit) = rt
        .config
        .prepare_config_edit(|candidate| {
            candidate["servers"] = json!([]);
            crate::runtime::config::Decision::Write(())
        })
        .unwrap();
    assert!(matches!(
        rt.apply_hot_config_edit(&edit.unwrap()).await.unwrap(),
        HotConfigEditOutcome::Saved {
            saved_offline: true,
            ..
        },
    ));
    assert!(!rt
        .config
        .dir()
        .join("pending-config-deletions.json")
        .exists());
    let queue = std::fs::read_to_string(rt.mesh.warp_queue_path()).unwrap();
    assert!(queue.contains("dev-1"));
}

#[tokio::test]
async fn hot_config_edit_retries_only_before_local_apply_admission() {
    let (rt, _dir, _, saved) = host_dns_restart_fixture();
    let expires = (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 5000) as i64;
    let owner = StagedSaveOwner::capture(&rt, rt.config.saved_revision());
    let (held, holding) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel();
    let writer = {
        let rt = Arc::clone(&rt);
        tokio::task::spawn_blocking(move || {
            rt.config
                .update_with_cleanup_revision(false, |_| {
                    held.send(()).unwrap();
                    released.recv().unwrap();
                    crate::runtime::config::Decision::Skip(())
                })
                .unwrap();
        })
    };
    holding.await.unwrap();
    assert_eq!(
        rt.config.try_with_saved_commit_classified(|_| ()),
        Err(SavedCommitError::WriterBusy),
    );
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let attempt = rt.try_runtime_saved_commit(Some(owner), Some(expires), |config| {
        calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(config, &saved);
        Ok(true)
    });
    let release = async move {
        tokio::time::sleep(HOT_EDIT_WRITER_RETRY_INTERVAL * 2).await;
        release.send(()).unwrap();
    };
    let (result, ()) = tokio::join!(attempt, release);
    writer.await.unwrap();
    assert_eq!(result, Some(true));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(rt.runtime_config_apply.lock().unwrap().pending.is_none());

    let expired = rt
        .try_runtime_saved_commit(Some(owner), Some(0), |_| {
            panic!("expired ticket cannot claim local admission")
        })
        .await;
    assert_eq!(expired, None::<()>);
    rt.register_selector_intent();
    let superseded = rt
        .try_runtime_saved_commit(Some(owner), Some(expires), |_| {
            panic!("superseded ticket cannot claim local admission")
        })
        .await;
    assert_eq!(superseded, None::<()>);
}

#[tokio::test]
async fn hot_config_edit_retries_a_contended_publication_claim_for_its_exact_owner() {
    use crate::runtime::config::Decision;
    use polaris_config_engine::user_config::dns_constants::BLOCK_SERVER_ID;

    let (rt, _dir, running, _) = host_dns_restart_fixture();
    let generation = rt.automatic_selection_generation();
    let mut selection = rt
        .config
        .update(|disk| {
            disk["selectedServerId"] = json!(DIRECT_SERVER_ID);
            let intent = rt.register_selector_intent();
            Decision::Write(
                rt.own_automatic_selection(
                    DIRECT_SERVER_ID,
                    intent,
                    generation,
                    ExitSelectionSource::Renderer,
                )
                .unwrap(),
            )
        })
        .unwrap()
        .0;
    selection.mark_committed();
    let saved = rt.config.current().unwrap();
    let mut pending = ts_pending_raw_fixture(&rt, saved);
    pending.saved_revision = Some(rt.config.saved_revision());
    let owner = pending.staged_save_owner().unwrap();
    let expiry = (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 5000) as i64;
    let retry_owner =
        rt.automatic_admission_owner(Some(owner), &pending.desired, &pending.candidate);
    let mut other_target = pending.candidate.clone();
    other_target["selectedServerId"] = json!(BLOCK_SERVER_ID);
    assert!(rt
        .automatic_admission_owner(Some(owner), &pending.desired, &other_target)
        .is_none());
    for plan_expiry in [Some(expiry), None] {
        let publication = rt.gate.lock_generation_publication();
        let admitted = std::cell::Cell::new(0);
        assert_eq!(
            rt.with_runtime_candidate_claim(true, owner.generation, owner.intent, || ()),
            Err(RuntimeClaimError::Contended)
        );
        let attempt = rt.try_runtime_saved_commit(retry_owner, plan_expiry, |_| {
            rt.with_runtime_candidate_claim(true, owner.generation, owner.intent, || {
                admitted.set(admitted.get() + 1);
            })
        });
        let release = async {
            tokio::time::sleep(HOT_EDIT_WRITER_RETRY_INTERVAL * 2).await;
            assert_eq!(admitted.get(), 0);
            drop(publication);
        };
        assert_eq!(tokio::join!(attempt, release).0, Some(()));
        assert_eq!(admitted.get(), 1);
    }

    // Exercise the R publisher used after a verified Core commit. The Plan
    // ticket can expire now, because no Core Apply is sent by this retry.
    pending.plan.expires_at_unix_milli = 0;
    rt.capture_runtime_config_baseline(
        pending.generation,
        pending.deps.clone(),
        pending.generated.clone(),
        pending.typed.clone(),
        pending.pairing.clone(),
    );
    let receipt = committed_ts_receipt(&pending);
    let publication = rt.gate.lock_generation_publication();
    let attempt = rt.publish_committed_runtime_candidate(&pending, &receipt);
    let release = async {
        tokio::time::sleep(HOT_EDIT_WRITER_RETRY_INTERVAL * 2).await;
        assert_eq!(rt.current_config_snapshot().as_ref(), Some(&running));
        drop(publication);
    };
    assert!(tokio::join!(attempt, release).0.is_some());
    assert_eq!(
        rt.current_config_snapshot().as_ref(),
        Some(&pending.candidate)
    );

    // A selector change during contention is terminal for the old owner.
    let publication = rt.gate.lock_generation_publication();
    let attempt = rt.try_runtime_saved_commit(retry_owner, Some(expiry), |_| {
        rt.with_runtime_candidate_claim(true, owner.generation, owner.intent, || {
            panic!("superseded work must not enter its saved authority")
        })
    });
    let supersede = async {
        tokio::time::sleep(HOT_EDIT_WRITER_RETRY_INTERVAL * 2).await;
        rt.register_selector_intent();
        drop(publication);
    };
    assert_eq!(tokio::join!(attempt, supersede).0, None::<()>);
}

#[test]
fn hot_config_edit_pending_projection_does_not_consume_independent_or_failed_work() {
    let (rt, _dir, running, _) = host_dns_restart_fixture();
    rt.config.save_full(&running).unwrap();
    let baseline = ts_pending_raw_fixture(&rt, running.clone());
    *rt.switch_snapshot.write().unwrap() = Some(ProxyRuntime::build_switch_snapshot(
        &baseline.typed,
        &baseline.generated,
        &baseline.deps,
    ));
    let edit = prepare_log_edit(&rt);
    let mut executing = AutomaticConfigEdit {
        runtime: &rt,
        owner: None,
    };
    let owner = StagedSaveOwner::capture(&rt, edit.revision);
    let revision = rt
        .config
        .commit_prepared_config_edit(
            &edit,
            || true,
            |revision| {
                executing.publish(
                    StagedSaveOwner { revision, ..owner },
                    AutomaticConfigEditScope::Full,
                );
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(rt.config.current().unwrap(), edit.candidate);
    let mut pending = ts_pending_raw_fixture(&rt, edit.candidate.clone());
    pending.saved_revision = Some(revision);
    rt.runtime_config_apply.lock().unwrap().pending = Some(pending);
    assert!(!rt.pending_changes().pending_apply);
    assert!(!rt.staged_save_recovery_pending());

    // Once dispatch returns without definitive success, its exact debt is real.
    drop(executing);
    assert!(rt.pending_changes().pending_apply);
    assert!(rt.staged_save_recovery_pending());

    // Equal bytes from a later writer cannot inherit the executing owner.
    let mut executing = AutomaticConfigEdit {
        runtime: &rt,
        owner: None,
    };
    executing.publish(
        StagedSaveOwner { revision, ..owner },
        AutomaticConfigEditScope::Full,
    );
    rt.config.save_full(&running).unwrap();
    rt.config.save_full(&edit.candidate).unwrap();
    assert!(rt.pending_changes().pending_apply);
    assert!(rt.staged_save_recovery_pending());
    drop(executing);
    rt.runtime_config_apply.lock().unwrap().pending = None;

    let mut saved_ports = running.clone();
    saved_ports["mixedPort"] = json!(40981);
    rt.config.save_full(&saved_ports).unwrap();
    let (_, edit) = rt
        .config
        .prepare_config_edit(|config| {
            config["dnsServers"][0]["endpoint"]["host"] = json!("resolver.example.invalid");
            crate::runtime::config::Decision::Write(())
        })
        .unwrap();
    let edit = edit.unwrap();
    let owner = StagedSaveOwner::capture(&rt, edit.revision);
    let mut executing = AutomaticConfigEdit {
        runtime: &rt,
        owner: None,
    };
    let revision = rt
        .config
        .commit_prepared_config_edit(
            &edit,
            || true,
            |revision| {
                executing.publish(
                    StagedSaveOwner { revision, ..owner },
                    AutomaticConfigEditScope::KeepListenerPorts,
                );
            },
        )
        .unwrap()
        .unwrap();
    let mut pending =
        ts_pending_raw_fixture(&rt, with_listener_ports(&edit.candidate, &running).unwrap());
    pending.desired = edit.candidate;
    pending.saved_revision = Some(revision);
    rt.runtime_config_apply.lock().unwrap().pending = Some(pending);
    let details = || serde_json::to_value(rt.pending_changes().config_changes).unwrap();
    let active = rt.pending_changes();
    assert!(active.pending_apply);
    assert!(active.saved_settings_revert_token.is_none());
    assert_eq!(details().as_array().unwrap().len(), 1);
    assert_eq!(details()[0]["field"], "mixedPort");
    assert!(!rt.staged_save_recovery_pending());

    // An uncertain publication retains its transaction and protects both
    // saved edits. A verified unapplied result releases the revert path.
    drop(executing);
    assert!(rt.staged_save_recovery_pending());
    assert!(rt.pending_changes().saved_settings_revert_token.is_none());
    rt.runtime_config_apply.lock().unwrap().pending = None;
    assert!(rt.pending_changes().saved_settings_revert_token.is_some());
    assert_eq!(details().as_array().unwrap().len(), 2);
}

#[test]
fn selected_graph_apply_only_reports_recovery_after_its_exact_owner_releases() {
    use crate::runtime::config::Decision;
    use polaris_config_engine::user_config::dns_constants::BLOCK_SERVER_ID;

    for prior_debt in [false, true] {
        let (rt, _dir, mut running, _) = host_dns_restart_fixture();
        running["selectedServerId"] = json!(BLOCK_SERVER_ID);
        *rt.current_config.write().unwrap() = Some(running.clone());
        *rt.startup_snapshot.write().unwrap() = Some(running.clone());
        let mut saved = running.clone();
        if prior_debt {
            saved["logLevel"] = json!("debug");
        }
        rt.config.save_full(&saved).unwrap();
        let generation = rt.automatic_selection_generation();
        let mut owner = rt
            .config
            .update(|disk| {
                disk["selectedServerId"] = json!(DIRECT_SERVER_ID);
                let intent = rt.register_selector_intent();
                Decision::Write(
                    rt.own_automatic_selection(
                        DIRECT_SERVER_ID,
                        intent,
                        generation,
                        ExitSelectionSource::Renderer,
                    )
                    .unwrap(),
                )
            })
            .unwrap()
            .0;
        owner.mark_committed();

        running["selectedServerId"] = json!(DIRECT_SERVER_ID);
        let mut pending = ts_pending_raw_fixture(&rt, running);
        pending.desired = rt.config.current().unwrap();
        pending.saved_revision = Some(rt.config.saved_revision());
        *rt.switch_snapshot.write().unwrap() = Some(ProxyRuntime::build_switch_snapshot(
            &pending.typed,
            &pending.generated,
            &pending.deps,
        ));
        rt.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
        assert!(!rt.staged_save_recovery_pending());
        let observed = rt.pending_changes();
        assert_eq!(observed.pending_apply, prior_debt);
        assert_eq!(observed.restart_deferred, prior_debt);

        let mut wrong_target = pending.clone();
        wrong_target.candidate["selectedServerId"] = json!(BLOCK_SERVER_ID);
        rt.runtime_config_apply.lock().unwrap().pending = Some(wrong_target);
        assert!(rt.staged_save_recovery_pending());
        rt.runtime_config_apply.lock().unwrap().pending = Some(pending);

        drop(owner);
        assert!(rt.staged_save_recovery_pending());
        assert!(rt.pending_changes().pending_apply);
    }
}

#[tokio::test]
async fn pending_projection_while_subscription_refresh_waits_for_core_admission() {
    use crate::runtime::config::Decision;

    let (rt, _dir, running, _) = host_dns_restart_fixture();
    rt.config.save_full(&running).unwrap();
    let baseline = ts_pending_raw_fixture(&rt, running.clone());
    *rt.switch_snapshot.write().unwrap() = Some(ProxyRuntime::build_switch_snapshot(
        &baseline.typed,
        &baseline.generated,
        &baseline.deps,
    ));
    let (_, edit) = rt
        .config
        .prepare_config_edit(|candidate| {
            candidate["servers"].as_array_mut().unwrap().push(json!({
                "id": "refreshed-node",
                "name": "Refreshed node",
                "protocol": "socks",
                "address": "192.0.2.18",
                "port": 1080
            }));
            Decision::Write(())
        })
        .unwrap();
    let edit = edit.unwrap();
    assert!(edit.candidate["servers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|node| node["id"] == "refreshed-node"));
    let admission = rt.switch_serial.lock().await;
    let mut prospective = Box::pin(rt.apply_hot_config_edit(&edit));
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(prospective.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    assert_eq!(rt.config.current().unwrap(), running);
    assert!(!rt.pending_changes().pending_apply);
    drop(prospective);

    // The old post-save path exposed this diff while waiting on the very same gate.
    assert!(rt
        .config
        .commit_prepared_config_edit(&edit, || true, |_| {})
        .unwrap()
        .is_some());
    let mut post_save = Box::pin(rt.apply_staged_save_if_current(
        edit.previous,
        edit.candidate,
        StagedSaveOwner::capture(&rt, rt.config.saved_revision()),
        true,
        |_| {},
    ));
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(post_save.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    let pending = rt.pending_changes();
    assert!(pending.pending_apply);
    assert_eq!(pending.added, ["refreshed-node"]);
    drop(post_save);
    drop(admission);
}

#[tokio::test]
async fn staged_save_preserves_earlier_saved_debt_and_rejects_superseded_candidates() {
    let (rt, _dir, running, prior_saved) = host_dns_restart_fixture();
    let baseline = ts_pending_raw_fixture(&rt, running.clone());
    *rt.switch_snapshot.write().unwrap() = Some(ProxyRuntime::build_switch_snapshot(
        &baseline.typed,
        &baseline.generated,
        &baseline.deps,
    ));
    let mut next = prior_saved.clone();
    next["logLevel"] = json!("debug");
    rt.config.save_full(&next).unwrap();
    let next = rt.config.current().unwrap();
    let owner = StagedSaveOwner {
        generation: rt.core_generation(),
        intent: rt.register_selector_intent(),
        revision: rt.config.saved_revision(),
    };
    let mut projected = false;
    let result = rt
        .apply_staged_save_if_current(prior_saved.clone(), next.clone(), owner, true, |_| {
            projected = true
        })
        .await;
    assert!(
        projected,
        "current App projections remain independent of runtime debt"
    );
    assert!(result.is_none());
    assert!(
        rt.runtime_config_apply.lock().unwrap().last.is_none(),
        "older debt must stop before Core Plan"
    );
    assert_eq!(rt.current_config_snapshot(), Some(running.clone()));
    assert_eq!(rt.config.current().unwrap(), next);
    assert!(rt.pending_changes().pending_apply);

    let late = rt
        .apply_staged_save_if_current(running, prior_saved, owner, true, |_| {
            panic!("stale saved candidate cannot change App projections")
        })
        .await;
    assert!(late.is_none());
    assert!(rt.pending_force_restart.read().unwrap().is_none());
}

#[tokio::test]
async fn staged_save_preserves_earlier_rule_auto_target_swaps() {
    for collection in ["trafficRules", "appRules"] {
        let (rt, _dir, mut running, _) = host_dns_restart_fixture();
        running["autoSelectEnabled"] = json!(true);
        running["servers"] = json!([{"id":"node","name":"node","protocol":"socks","address":"127.0.0.1","port":1080}]);
        running["proxyMode"] = json!("smart");
        running["appRoutingEnabled"] = json!(true);
        running[collection] = if collection == "trafficRules" {
            json!([
                {"id":"first","type":"domain","values":["one.example"],"action":"proxy","enabled":true,"targetAutoSelect":{"scope":"global"}},
                {"id":"second","type":"domain","values":["two.example"],"action":"proxy","enabled":true,"targetAutoSelect":{"scope":"manual"}}
            ])
        } else {
            json!([
                {"appId":"youtube","action":"proxy","enabled":true,"targetAutoSelect":{"scope":"global"}},
                {"appId":"telegram","action":"proxy","enabled":true,"targetAutoSelect":{"scope":"manual"}}
            ])
        };
        let baseline = ts_pending_raw_fixture(&rt, running.clone());
        *rt.current_config.write().unwrap() = Some(running.clone());
        *rt.startup_snapshot.write().unwrap() = Some(running.clone());
        *rt.switch_snapshot.write().unwrap() = Some(ProxyRuntime::build_switch_snapshot(
            &baseline.typed,
            &baseline.generated,
            &baseline.deps,
        ));
        assert!(!rt.pending_changes_against(Some(&running)).pending_apply);

        let mut prior_saved = running.clone();
        prior_saved[collection][0]["targetAutoSelect"]["scope"] = json!("manual");
        prior_saved[collection][1]["targetAutoSelect"]["scope"] = json!("global");
        rt.config.save_full(&prior_saved).unwrap();
        let prior_saved = rt.config.current().unwrap();
        assert!(
            rt.pending_changes().pending_apply,
            "swapping existing auto targets in {collection} is pending work"
        );

        let mut next = prior_saved.clone();
        next["logLevel"] = json!("debug");
        rt.config.save_full(&next).unwrap();
        let next = rt.config.current().unwrap();
        let owner = StagedSaveOwner::capture(&rt, rt.config.saved_revision());
        let result = rt
            .apply_staged_save_if_current(prior_saved, next, owner, true, |_| {})
            .await;
        assert!(result.is_none());
        assert!(rt.runtime_config_apply.lock().unwrap().last.is_none());
        assert_eq!(rt.current_config_snapshot(), Some(running));
    }
}

#[tokio::test]
async fn staged_save_never_inherits_its_grant_from_equal_bytes_written_later() {
    let (rt, _dir, running, candidate) = host_dns_restart_fixture();
    let owner = StagedSaveOwner {
        generation: rt.core_generation(),
        intent: rt.register_selector_intent(),
        revision: rt.config.saved_revision(),
    };
    rt.config.save_full(&running).unwrap();
    rt.config.save_full(&candidate).unwrap();
    assert_eq!(rt.config.current().unwrap(), candidate);
    assert!(rt.selector_intent_is_current(owner.intent));
    assert!(rt.config.saved_revision() > owner.revision);
    let receipt = rt
        .apply_staged_save_if_current(running.clone(), candidate, owner, true, |_| {
            panic!("equal bytes from a later writer do not own this Save")
        })
        .await;
    assert!(receipt.is_none());
    assert_eq!(rt.current_config_snapshot(), Some(running));
}

#[tokio::test]
async fn takeover_apply_rejects_later_saved_revisions_including_equal_bytes() {
    let (rt, _dir, running, candidate) = host_dns_restart_fixture();
    let (owner, _) = rt.takeover_preview().expect("saved takeover owner");
    let mut newer = candidate.clone();
    newer["logLevel"] = json!("warn");
    for saved in [&newer, &candidate] {
        rt.config.save_full(saved).unwrap();
        let result = rt.apply_owned_takeover(owner).await;
        assert_eq!(result.status, "conflict");
        assert!(result.restart_confirmation.is_none());
        assert!(result.impact_confirmation.is_none());
        assert!(rt.runtime_config_apply.lock().unwrap().pending.is_none());
        assert_eq!(rt.current_config_snapshot().as_ref(), Some(&running));
    }
}

#[test]
fn takeover_plan_cannot_issue_choices_after_a_saved_revision_is_replaced() {
    let (rt, _dir, running, candidate) = host_dns_restart_fixture();
    let (owner, _) = rt.takeover_preview().expect("saved takeover owner");
    let mut pending = ts_pending_raw_fixture(&rt, candidate.clone());
    pending.saved_revision = Some(owner.saved_revision);
    pending.plan.expires_at_unix_milli = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        + std::time::Duration::from_secs(60))
    .as_millis() as i64;
    rt.config.save_full(&running).unwrap();
    rt.config.save_full(&candidate).unwrap();
    let restart = rt.restart_choice_at_revision(
        &candidate,
        "structuralChange",
        vec!["proxyModeType".into()],
        owner.generation,
        owner.intent,
        Some(owner.saved_revision),
    );
    assert_eq!(restart.status, "conflict");
    assert!(restart.restart_confirmation.is_none());
    let impact = rt.prepare_runtime_impact_choice(pending);
    assert_eq!(impact.status, "conflict");
    assert!(impact.impact_confirmation.is_none());
    let ledger = rt.runtime_config_apply.lock().unwrap();
    assert!(ledger.restart.is_none());
    assert!(ledger.impact.is_none());
}

#[tokio::test]
async fn staged_save_leaves_same_id_node_debt_when_verified_fingerprints_are_unavailable() {
    let (rt, _dir, mut running, _) = host_dns_restart_fixture();
    running["servers"] =
        json!([{"id":"node","name":"node","protocol":"socks","address":"127.0.0.1","port":1080}]);
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    *rt.current_config.write().unwrap() = Some(running.clone());
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    let mut older = running.clone();
    older["servers"][0]["port"] = json!(1081);
    rt.config.save_full(&older).unwrap();
    let older = rt.config.current().unwrap();
    assert!(
        !rt.pending_changes_against(Some(&older)).pending_apply,
        "display projection cannot classify a changed same-ID node without accepted fingerprints"
    );
    let mut candidate = older.clone();
    candidate["logLevel"] = json!("debug");
    rt.config.save_full(&candidate).unwrap();
    let candidate = rt.config.current().unwrap();
    let owner = StagedSaveOwner {
        generation: rt.core_generation(),
        intent: rt.register_selector_intent(),
        revision: rt.config.saved_revision(),
    };
    let result = rt
        .apply_staged_save_if_current(older, candidate, owner, true, |_| {})
        .await;
    assert!(result.is_none());
    assert!(
        rt.runtime_config_apply.lock().unwrap().last.is_none(),
        "missing fingerprints prevent even planning"
    );
    assert_eq!(rt.current_config_snapshot(), Some(running));
    rt.selector_reconcile.mark_required();
    assert!(rt.pending_changes().pending_apply);
}

#[tokio::test]
async fn selector_reconciliation_alone_preserves_the_save_fence_without_config_debt() {
    let (rt, _dir, running, _) = host_dns_restart_fixture();
    rt.config.save_full(&running).unwrap();
    let pending = ts_pending_raw_fixture(&rt, running.clone());
    *rt.switch_snapshot.write().unwrap() = Some(ProxyRuntime::build_switch_snapshot(
        &pending.typed,
        &pending.generated,
        &pending.deps,
    ));
    rt.selector_reconcile.mark_required();
    let summary = rt.pending_changes();
    assert!(!summary.pending_apply);
    assert!(!summary.restart_deferred);
    assert!(rt.selector_reconcile.is_required());

    let mut candidate = running.clone();
    candidate["logLevel"] = json!("debug");
    rt.config.save_full(&candidate).unwrap();
    let candidate = rt.config.current().unwrap();
    let owner = StagedSaveOwner::capture(&rt, rt.config.saved_revision());
    assert!(rt
        .apply_staged_save_if_current(running.clone(), candidate, owner, true, |_| {})
        .await
        .is_none());
    assert!(
        rt.pending_changes().pending_apply,
        "the genuine saved log-level change stays visible"
    );
    assert!(rt.selector_reconcile.is_required());
    assert_eq!(rt.current_config_snapshot(), Some(running));
}

#[tokio::test]
async fn exited_provider_saves_for_next_start_without_a_hot_apply() {
    let (rt, _dir, running, _) = host_dns_restart_fixture();
    rt.config.save_full(&running).unwrap();
    let pending = ts_pending_raw_fixture(&rt, running.clone());
    *rt.switch_snapshot.write().unwrap() = Some(ProxyRuntime::build_switch_snapshot(
        &pending.typed,
        &pending.generated,
        &pending.deps,
    ));
    rt.test_provider_exited
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let mut candidate = running.clone();
    candidate["logLevel"] = json!("debug");
    rt.config.save_full(&candidate).unwrap();
    let candidate = rt.config.current().unwrap();
    let owner = StagedSaveOwner::capture(&rt, rt.config.saved_revision());
    assert!(rt
        .apply_staged_save_if_current(running.clone(), candidate, owner, true, |_| {})
        .await
        .is_none());
    assert!(rt.runtime_config_apply.lock().unwrap().last.is_none());
    assert_eq!(rt.apply_pending_transaction(None).await.status, "skipped");

    rt.config.save_full(&running).unwrap();
    let edit = prepare_log_edit(&rt);
    assert!(matches!(
        rt.apply_hot_config_edit(&edit).await.unwrap(),
        HotConfigEditOutcome::Saved {
            runtime_apply: None,
            saved_offline: true,
            ..
        },
    ));
    assert_eq!(rt.current_config_snapshot(), Some(running));
}

#[tokio::test]
async fn staged_save_retains_the_exact_recovery_owner_after_supersession() {
    let (rt, _dir, running, candidate) = host_dns_restart_fixture();
    let mut pending = ts_pending_raw_fixture(&rt, candidate);
    pending.saved_revision = Some(rt.config.saved_revision());
    let owner = pending.staged_save_owner().unwrap();
    let mut operation = listener_retirement_receipt(&pending, "DRAINED");
    operation.state = daemon::RuntimeOperationState::CommittedDurabilityPending as i32;
    operation.durable = false;
    operation.persistence_mode = "exact_configuration_file".into();
    let (rpc, server) = native_retirement_rpc_peer(&rt, &pending, operation.clone()).await;
    rt.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
    rt.config.save_full(&running).unwrap();
    rt.register_selector_intent();
    let id = pending.plan.transaction_id.clone();
    let mut receipt = RuntimeApplyResult::status("hotDurabilityPending");
    receipt.transaction_id = Some(id.clone());
    receipt.runtime_generation = Some(owner.generation);
    receipt.selection_intent_generation = Some(owner.intent);
    assert!(rt.retain_staged_save_recovery_receipt(owner, &mut receipt));
    let poll = rt.runtime_apply_status(id.clone()).await;
    let retry = rt.retry_runtime_persistence(id.clone()).await;
    for result in [receipt, poll, retry] {
        assert_eq!(result.status, "unconfirmed");
        assert!(!result.ok);
        assert_eq!(result.transaction_id.as_deref(), Some(id.as_str()));
        assert_eq!(result.runtime_generation, Some(owner.generation));
        assert_eq!(result.selection_intent_generation, Some(owner.intent));
        assert_eq!(result.persistence_retryable, Some(false));
    }
    assert!(rt.pending_changes().pending_apply);
    assert!(rt.staged_save_recovery_pending());
    assert!(!rpc.requests.lock().unwrap().is_empty());
    assert_eq!(rpc.mutations.load(Ordering::SeqCst), 0);
    assert!(rpc.acknowledgements.lock().unwrap().is_empty());

    operation.state = daemon::RuntimeOperationState::Committed as i32;
    operation.durable = true;
    *rpc.status.lock().unwrap() = native_retirement_status(operation);
    let terminal = rt.runtime_apply_status(id.clone()).await;
    assert_eq!(terminal.status, "conflict");
    assert_eq!(terminal.configuration_durable, Some(true));
    assert!(!rt.staged_save_recovery_pending());
    let cached = rt.runtime_apply_status(id.clone()).await;
    assert_eq!(cached.status, "conflict");
    assert_eq!(cached.configuration_durable, Some(true));
    assert_eq!(cached.transaction_id.as_deref(), Some(id.as_str()));
    assert!(!cached.ok);
    assert_eq!(rt.retry_runtime_persistence(id).await.status, "conflict");
    assert_eq!(rt.current_config_snapshot().as_ref(), Some(&running));
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn staged_save_stale_terminal_native_observer_cannot_report_success() {
    let (rt, _dir, running, candidate) = host_dns_restart_fixture();
    let mut pending = ts_pending_raw_fixture(&rt, candidate);
    pending.saved_revision = Some(rt.config.saved_revision());
    let operation = listener_retirement_receipt(&pending, "UNKNOWN");
    let (rpc, server) = native_retirement_rpc_peer(&rt, &pending, operation).await;
    rt.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
    rt.config.save_full(&running).unwrap();
    let id = pending.plan.transaction_id.clone();

    for receipt in [
        rt.runtime_apply_status(id.clone()).await,
        rt.runtime_apply_status(id.clone()).await,
        rt.runtime_native_retirement_status(id).await,
    ] {
        assert_eq!(receipt.status, "conflict");
        assert_eq!(receipt.configuration_durable, Some(true));
        assert_original_native_debt(&receipt, &pending);
    }
    assert_eq!(rt.current_config_snapshot().as_ref(), Some(&running));
    assert_eq!(rpc.mutations.load(Ordering::SeqCst), 0);
    assert!(!rt.staged_save_recovery_pending());
    server.abort();
    let _ = server.await;
}

#[test]
fn stale_host_dns_restart_choices_preserve_current_state_and_debt() {
    for stale in [
        "disk",
        "disk-aba",
        "running",
        "generation",
        "intent",
        "stopped",
        "busy",
    ] {
        let (rt, _dir, running, candidate) = host_dns_restart_fixture();
        let result = rt.restart_choice(
            &candidate,
            "structuralChange",
            vec!["dnsConfig.takeoverSystemDns".into()],
            rt.gate.generation(),
            rt.register_selector_intent(),
        );
        assert_eq!(result.status, "restartRequired");
        let choice = rt
            .runtime_config_apply
            .lock()
            .unwrap()
            .restart
            .take()
            .unwrap();
        match stale {
            "disk" | "disk-aba" => {
                let mut newer = candidate.clone();
                newer["logLevel"] = "warn".into();
                rt.config.save_full(&newer).unwrap();
                if stale == "disk-aba" {
                    rt.config.save_full(&candidate).unwrap();
                    assert_eq!(rt.config.current().unwrap(), candidate);
                    assert_eq!(rt.selector_reconcile.intent_generation(), choice.intent);
                }
            }
            "running" => {
                let mut newer = running.clone();
                newer["logLevel"] = "warn".into();
                *rt.current_config.write().unwrap() = Some(newer);
            }
            "generation" => {
                rt.bump_generation();
            }
            "intent" => {
                rt.register_selector_intent();
            }
            "stopped" => {
                rt.status.write().unwrap().running = false;
            }
            _ => {
                rt.gate.begin();
            }
        }
        let accepted = rt.current_config_snapshot();
        let saved = rt.config.current().unwrap();
        let result = rt.commit_confirmed_runtime_restart(choice, None);
        assert_eq!(result.status, "conflict", "{stale}");
        assert_eq!(rt.current_config_snapshot(), accepted, "{stale}");
        assert_eq!(rt.config.current().unwrap(), saved, "{stale}");
        assert!(rt.pending_changes().pending_apply, "{stale}");
        assert!(
            rt.pending_force_restart.read().unwrap().is_none(),
            "{stale}"
        );
        if stale == "busy" {
            rt.gate.end(polaris_core_supervisor::LifecycleKind::Start);
        }
    }
}
#[test]
fn stale_intent_does_not_release_generic_persistence_debt() {
    let mut operation = daemon::RuntimeConfigOperation {
        state: daemon::RuntimeOperationState::CommittedDurabilityPending as i32,
        durable: false,
        ..Default::default()
    };
    assert!(!stale_receipt_releases_pending(&operation, false));
    // Only the separate verified-newer-D check may authorize correction.
    assert!(stale_receipt_releases_pending(&operation, true));
    operation.durable = true;
    assert!(!stale_receipt_releases_pending(&operation, false));
    operation.state = daemon::RuntimeOperationState::Committed as i32;
    assert!(stale_receipt_releases_pending(&operation, false));
}

#[test]
fn completed_poll_can_satisfy_only_the_same_current_persistence_retry() {
    let mut result = RuntimeApplyResult::status("hotApplied");
    result.transaction_id = Some("original".into());
    result.runtime_generation = Some(10);
    result.selection_intent_generation = Some(7);
    assert!(terminal_persistence_receipt(Some(&result), "original", 10, 7).is_some());
    assert!(terminal_persistence_receipt(Some(&result), "other", 10, 7).is_none());
    assert!(terminal_persistence_receipt(Some(&result), "original", 11, 7).is_none());
    assert!(terminal_persistence_receipt(Some(&result), "original", 10, 8).is_none());
    result.status = "hotDurabilityPending";
    assert!(terminal_persistence_receipt(Some(&result), "original", 10, 7).is_none());
    assert!(terminal_persistence_receipt(None, "original", 10, 7).is_none());
}

#[test]
fn persistence_retry_is_bound_to_the_original_graph_control_and_mode() {
    let before = daemon::RuntimeIdentity {
        incarnation: "one".into(),
        applied_revision: 3,
        effective_digest: "before".into(),
    };
    let active = daemon::RuntimeIdentity {
        incarnation: "one".into(),
        applied_revision: 4,
        effective_digest: "after".into(),
    };
    let plan = daemon::RuntimeConfigPlan {
        transaction_id: "original".into(),
        expected: Some(before.clone()),
        candidate_digest: "after".into(),
        impact_digest: "impact".into(),
        expected_control_revision: 7,
        ..Default::default()
    };
    let operation = daemon::RuntimeConfigOperation {
        contract_version: 1,
        transaction_id: "original".into(),
        before: Some(before),
        active: Some(active.clone()),
        candidate_digest: "after".into(),
        impact_digest: "impact".into(),
        control_revision: 8,
        state: daemon::RuntimeOperationState::CommittedDurabilityPending as i32,
        persistence_mode: "exact_configuration_file".into(),
        ..Default::default()
    };
    let status = daemon::RuntimeConfigStatus {
        contract_version: 1,
        lookup_state: daemon::RuntimeLookupState::Found as i32,
        active: Some(active),
        control_revision: 8,
        operation: Some(operation),
        ..Default::default()
    };
    let request = persistence_retry_request(&plan, &status).unwrap();
    assert_eq!(request.transaction_id, "original");
    assert_eq!(request.control_revision, 8);
    assert_eq!(request.persistence_mode, "exact_configuration_file");
    let mut changed = status.clone();
    changed.control_revision += 1;
    assert!(persistence_retry_request(&plan, &changed).is_none());
    let mut changed = status.clone();
    changed.active.as_mut().unwrap().applied_revision += 1;
    assert!(persistence_retry_request(&plan, &changed).is_none());
    let mut changed = status.clone();
    changed.operation.as_mut().unwrap().transaction_id = "newer".into();
    assert!(persistence_retry_request(&plan, &changed).is_none());
    let mut changed = status.clone();
    changed.operation.as_mut().unwrap().candidate_digest = "different".into();
    assert!(persistence_retry_request(&plan, &changed).is_none());
    let mut changed = status.clone();
    changed.operation.as_mut().unwrap().persistence_mode = "unknown".into();
    assert!(persistence_retry_request(&plan, &changed).is_none());
    let mut changed = status.clone();
    changed.lookup_state = daemon::RuntimeLookupState::UnknownOrExpired as i32;
    assert!(persistence_retry_request(&plan, &changed).is_none());
    let mut noop = plan.clone();
    noop.no_op = true;
    assert!(persistence_retry_request(&noop, &status).is_none());
    let mut regeneration = status;
    regeneration.operation.as_mut().unwrap().persistence_mode =
        "app_authoritative_regeneration".into();
    assert_eq!(
        persistence_retry_request(&plan, &regeneration)
            .unwrap()
            .persistence_mode,
        "app_authoritative_regeneration"
    );
}

#[test]
fn identity_needs_all_three_axes() {
    let a = daemon::RuntimeIdentity {
        incarnation: "one".into(),
        applied_revision: 3,
        effective_digest: "digest".into(),
    };
    assert!(identity_equal(Some(&a), Some(&a)));
    let mut b = a.clone();
    b.applied_revision += 1;
    assert!(!identity_equal(Some(&a), Some(&b)));
    assert!(!identity_equal(None, None));
}

// New-install defaults are valid saved data, but a running graph needs an
// explicit exit. Construct the complete candidate before saving/typing/building
// it; the raw pending helper must never repair only a generated clone.
pub(super) fn runnable_config_fixture() -> Value {
    let mut raw = polaris_store::default_config();
    raw["selectedServerId"] = json!(DIRECT_SERVER_ID);
    raw
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn desktop_system_tailscale_edit_tracks_the_emitted_owner() {
    let empty: SingBoxConfig = serde_json::from_value(json!({
        "log": {"level": "warn", "timestamp": false},
        "inbounds": [], "outbounds": []
    }))
    .unwrap();
    let mut userspace = empty.clone();
    userspace.endpoints = Some(vec![SingBoxEndpoint {
        type_field: "tailscale".into(),
        tag: "node".into(),
        state_directory: Some("tailscale/node".into()),
        ..Default::default()
    }]);
    assert!(!system_tailscale_changed(&empty, &userspace));

    let mut system = userspace.clone();
    system.endpoints.as_mut().unwrap()[0].system_interface = Some(true);
    assert!(system_tailscale_changed(&empty, &system));
    assert!(system_tailscale_changed(&userspace, &system));
    assert!(system_tailscale_changed(&system, &empty));
    assert!(!system_tailscale_changed(&system, &system));

    let mut renamed = system.clone();
    renamed.endpoints.as_mut().unwrap()[0].tag = "renamed".into();
    assert!(system_tailscale_changed(&system, &renamed));
    renamed.endpoints.as_mut().unwrap()[0].state_directory = Some("tailscale/other".into());
    assert!(system_tailscale_changed(&system, &renamed));
}

#[tokio::test]
async fn retained_rule_rejection_does_not_hide_the_next_damaged_source() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut raw = runnable_config_fixture();
    raw["proxyMode"] = json!("smart");
    let valid = br#"{"version":3,"rules":[{"domain":["local.example"]}]}"#;
    let invalid = br#"{"version":3,"rules":[{"domain":true}]}"#;
    let resources = runtime.config.dir().join("rule-resource");
    std::fs::create_dir_all(&resources).unwrap();
    for id in ["a", "b"] {
        std::fs::write(resources.join(format!("{id}.json")), valid).unwrap();
    }
    raw["ruleResources"] = json!([{
        "id":"a", "name":"A", "category":"custom", "sourceUrl":"https://source.invalid/a.json",
        "fileName":"a.json", "format":"source", "size":valid.len(), "downloadedAt":"before"
    }, {
        "id":"b", "name":"B", "category":"custom", "sourceUrl":"https://source.invalid/b.json",
        "fileName":"b.json", "format":"source", "size":valid.len(), "downloadedAt":"before"
    }]);
    raw["trafficRules"] = json!([
        {"id":"route-a","type":"ruleSet","values":["res:a"],"action":"direct","enabled":true},
        {"id":"route-b","type":"ruleSet","values":["res:b"],"action":"direct","enabled":true}
    ]);
    raw["policyRules"] = raw["trafficRules"].clone();
    raw["customRules"] = raw["trafficRules"].clone();
    raw["dnsRules"] = json!([
        {"id":"dns-a","type":"ruleSet","values":["res:a"],"action":"direct","enabled":true,
         "effects":{"dns":{"action":{"type":"predefined","answer":["local.example. 0 IN A 192.0.2.10"]}}}},
        {"id":"dns-b","type":"ruleSet","values":["res:b"],"action":"direct","enabled":true,
         "effects":{"dns":{"action":{"type":"predefined","answer":["local.example. 0 IN A 192.0.2.20"]}}}}
    ]);
    let baseline = ts_pending_raw_fixture(&runtime, raw);
    let config = &baseline.typed;
    let deps = &baseline.deps;
    let watch = rule_resource_paths(config, deps);
    let source_index = |graph: &SingBoxConfig, id: &str| {
        let tag = format!("local-rs-{id}");
        graph
            .route
            .as_ref()?
            .rule_set
            .as_ref()?
            .iter()
            .position(|entry| entry.tag == tag)
    };
    let rejection = |accepted: &SingBoxConfig, id: &str| {
        let plan = daemon::RuntimeConfigPlan {
            candidate_digest: "candidate".into(),
            expected: paired_capabilities().active,
            errors: vec![daemon::RuntimePlanError {
                code: "INVALID_SOURCE".into(),
                effective_path: format!("route.rule_set[{}]", source_index(accepted, id).unwrap()),
                ..Default::default()
            }],
            ..Default::default()
        };
        RejectedRuleSource::from_plan(
            &plan,
            &serde_json::to_value(accepted).unwrap(),
            config,
            accepted,
            deps,
            &observe_rule_resources(&watch),
        )
        .unwrap()
    };
    let generate = |projected: &UserConfig| {
        generate_running_candidate(projected, deps, &BTreeMap::new(), &baseline.generated, None)
            .unwrap()
            .config
    };

    std::fs::write(resources.join("a.json"), invalid).unwrap();
    let a = rejection(&baseline.generated, "a");
    let a_withdrawn =
        generate(&RejectedRuleSource::project(config, std::slice::from_ref(&a)).unwrap());
    assert!(source_index(&a_withdrawn, "a").is_none());
    assert!(source_index(&a_withdrawn, "b").is_some());

    std::fs::write(resources.join("b.json"), invalid).unwrap();
    let mut rejected = RejectedRuleSource::current_sources(&[a], config, deps);
    assert_eq!(rejected.len(), 1);
    rejected.push(rejection(&a_withdrawn, "b"));
    let both = RejectedRuleSource::project(config, &rejected).unwrap();
    let both_withdrawn = generate(&both);
    assert!(source_index(&both_withdrawn, "a").is_none());
    assert!(source_index(&both_withdrawn, "b").is_none());

    std::fs::write(resources.join("a.json"), valid).unwrap();
    let retained = RejectedRuleSource::current_sources(&rejected, config, deps);
    assert_eq!(retained.len(), 1);
    assert_eq!(retained[0].id, "b");
    let projected = RejectedRuleSource::project(config, &retained).unwrap();
    let recovered = generate(&projected);
    assert!(source_index(&recovered, "a").is_some());
    assert!(source_index(&recovered, "b").is_none());
    for (saved, effective) in [
        (
            config.effective_traffic_rules(),
            projected.effective_traffic_rules(),
        ),
        (
            config.effective_dns_rules(),
            projected.effective_dns_rules(),
        ),
    ] {
        assert!(saved.iter().all(|rule| rule.enabled));
        assert!(effective[0].enabled);
        assert!(!effective[1].enabled);
    }

    let mut replaced = config.clone();
    replaced.rule_resources[1].file_name = "replacement.json".into();
    assert!(RejectedRuleSource::current_sources(&retained, &replaced, deps).is_empty());
}

fn ts_pending_fixture(rt: &Arc<ProxyRuntime>, authority: &str) -> PendingOperation {
    let mut raw = runnable_config_fixture();
    raw["servers"] = json!([{"id":"ts","name":"ts","protocol":"tailscale","tailscaleSettings":{"controlUrl":authority}}]);
    raw["proxyModeType"] = json!("manual");
    ts_pending_raw_fixture(rt, raw)
}

pub(super) fn ts_pending_raw_fixture(rt: &Arc<ProxyRuntime>, raw: Value) -> PendingOperation {
    let typed: UserConfig = serde_json::from_value(raw.clone()).unwrap();
    let deps = rt.generate_deps(9090, 0, 0, None, &[], &raw);
    let generated =
        polaris_config_engine::builder::generate_sing_box_config(&typed, &BTreeMap::new(), &deps)
            .unwrap();
    let pairing = observe_runtime_pairing(&paired_capabilities()).unwrap();
    let generation = rt.gate.generation();
    let mesh_evidence = rt.prepare_mesh_route_run(
        vec![],
        0,
        false,
        None,
        &[],
        &typed,
        &raw,
        &generated,
        None,
        "{}",
        generation,
    );
    let plan = daemon::RuntimeConfigPlan {
        contract_version: 1,
        transaction_id: "ts-operation".into(),
        // Identity of the actual generated fixture bytes, shared by Plan,
        // committed receipt and RPC capabilities; not a Core admission claim.
        candidate_digest: polaris_updater::sha256_hex(&serde_json::to_vec(&generated).unwrap()),
        impact_digest: "impact".into(),
        expected: paired_capabilities().active,
        expected_control_revision: 7,
        ..Default::default()
    };
    let tailnet_bindings = rt.tailnet_bindings(&raw, &generated);
    let targets = Arc::new(super::super::prerequisite::final_targets(
        &typed,
        &serde_json::to_value(&generated).unwrap(),
    ));
    *rt.status.write().unwrap() = crate::runtime::proxy::ProxyStatus {
        running: true,
        main_generation: generation,
        ..Default::default()
    };
    PendingOperation {
        host_plan: None,
        api_handoff: None,
        pairing,
        desired: raw.clone(),
        saved_revision: None,
        deletion_scope: vec![],
        physical_route_config: typed.clone(),
        protected_physical_root: None,
        protected_binding_plan: None,
        rejected_rule_sources: Arc::default(),
        #[cfg(target_os = "android")]
        android_runtime_writer: None,
        generation,
        intent: rt.selector_reconcile.intent_generation(),
        candidate: raw,
        typed,
        generated,
        targets,
        deps,
        plan,
        network_canary: None,
        published: false,
        rejection_feedback: RuntimeApplyRejectionFeedback::None,
        auto_rebuild: true,
        binding_plan: Default::default(),
        mesh_evidence,
        tailnet_suspended_token: None,
        tailnet_bindings,
        tailscale_claim: None,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        system_tailscale_changed: false,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        scoped_exit_changed: false,
        tailscale_replay: None,
        left_mesh_direct: None,
    }
}

/// Core marks replacing `tun-in` as reconnect-required. When the only inbound
/// difference is the forwarding form switch it applies without confirmation;
/// the same impact from an inbound edit, or any other confirming impact, still
/// needs the user.
#[test]
fn forwarding_form_switch_needs_no_confirmation_but_other_impacts_still_do() {
    let tun_in = daemon::RuntimeImpact {
        update_class: daemon::RuntimeUpdateClass::AffectedReconnect as i32,
        effective_path: "inbounds".into(),
        reconnect_required: true,
        affected_session_classes: vec![
            "existing TUN TCP flows".into(),
            "existing TUN UDP associations".into(),
            "changed ingress admissions".into(),
        ],
        ..Default::default()
    };
    let plan = daemon::RuntimeConfigPlan {
        applicable: true,
        client_impact_policy_version: CLIENT_IMPACT_POLICY_VERSION,
        impact_confirmation_required: true,
        impacts: vec![tun_in],
        ..Default::default()
    };
    assert!(runtime_plan_impacts_supported(&plan));
    assert!(!runtime_plan_needs_local_confirmation(&plan, true));
    assert!(runtime_plan_needs_local_confirmation(&plan, false));

    let mut with_vpn = plan.clone();
    with_vpn.impacts.push(daemon::RuntimeImpact {
        update_class: daemon::RuntimeUpdateClass::AffectedReconnect as i32,
        effective_path: "endpoints.vpn".into(),
        reconnect_required: true,
        affected_session_classes: vec!["connections using the changed VPN endpoint".into()],
        ..Default::default()
    });
    assert!(runtime_plan_impacts_supported(&with_vpn));
    assert!(runtime_plan_needs_local_confirmation(&with_vpn, true));

    let mut route = plan.clone();
    route.impacts.push(daemon::RuntimeImpact {
        update_class: 3,
        effective_path: "route".into(),
        ..Default::default()
    });
    assert!(runtime_plan_needs_local_confirmation(&route, true));
}

#[test]
fn incoming_plan_effects_require_known_scope_and_consistent_explicit_policy() {
    let mut plan = daemon::RuntimeConfigPlan {
        applicable: true,
        client_impact_policy_version: CLIENT_IMPACT_POLICY_VERSION,
        impact_confirmation_required: true,
        impacts: vec![daemon::RuntimeImpact {
            update_class: 2,
            reconnect_required: true,
            affected_session_classes: vec![
                "existing TUN TCP flows".into(),
                "existing TUN UDP associations".into(),
            ],
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(runtime_plan_impacts_supported(&plan));
    assert!(runtime_plan_needs_local_confirmation(&plan, false));
    for class in [
        "connections using the changed OpenConnect endpoint",
        "connections using the changed VPN endpoint",
    ] {
        let mut endpoint = plan.clone();
        endpoint.impacts[0].update_class = daemon::RuntimeUpdateClass::AffectedReconnect as i32;
        endpoint.impacts[0].affected_session_classes = vec![class.into()];
        assert!(runtime_plan_impacts_supported(&endpoint));
        assert!(runtime_plan_needs_local_confirmation(&endpoint, false));
        endpoint.impact_confirmation_required = false;
        endpoint.impacts[0].update_class = daemon::RuntimeUpdateClass::LocalReplace as i32;
        endpoint.impacts[0].reconnect_required = false;
        assert!(!runtime_plan_impacts_supported(&endpoint));
    }
    let mut bad = plan.clone();
    bad.impacts[0].update_class = 999;
    assert!(!runtime_plan_impacts_supported(&bad));
    bad = plan.clone();
    bad.impact_confirmation_required = false;
    assert!(!runtime_plan_impacts_supported(&bad));
    bad.impacts[0].reconnect_required = false;
    assert!(
        !runtime_plan_impacts_supported(&bad),
        "known session resets cannot be disguised by clearing both producer flags"
    );
    bad.impacts[0].affected_session_classes.clear();
    assert!(
        !runtime_plan_impacts_supported(&bad),
        "an unscoped effect does not authorize a live Apply"
    );
    bad = plan.clone();
    bad.impacts[0].affected_session_classes = vec!["new admissions".into()];
    assert!(!runtime_plan_impacts_supported(&bad));
    bad = plan.clone();
    bad.impacts[0]
        .affected_session_classes
        .push("future-reset-v2".into());
    assert!(!runtime_plan_impacts_supported(&bad));
    bad = plan.clone();
    bad.no_op = true;
    assert!(!runtime_plan_impacts_supported(&bad));
    // Core returns rejected mixed plans before issuing a confirmation bit.
    // Preserve their precise restart path instead of treating rejection as consent.
    let mut restart = plan.clone();
    restart.applicable = false;
    restart.impact_confirmation_required = false;
    restart.impacts.push(daemon::RuntimeImpact {
        update_class: daemon::RuntimeUpdateClass::RestartRequired as i32,
        effective_path: "dns.servers".into(),
        reconnect_required: true,
        ..Default::default()
    });
    assert!(runtime_plan_impacts_supported(&restart));
    assert!(!runtime_plan_needs_local_confirmation(&restart, false));
    restart.impact_confirmation_required = true;
    assert!(!runtime_plan_impacts_supported(&restart));
    let mut advisory = daemon::RuntimeConfigPlan {
        errors: vec![daemon::RuntimePlanError {
            code: "RESTART_REQUIRED".into(),
            effective_path: "endpoints.ts-profile".into(),
            message: "Android warm Tailscale writer admission is unavailable".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(android_writer_advisory_unavailable(&advisory, "ts-profile"));
    assert!(!android_writer_advisory_unavailable(&advisory, "other"));
    advisory.errors[0].code = "ANDROID_TAILSCALE_RUNTIME_CAPACITY".into();
    assert!(!android_writer_advisory_unavailable(
        &advisory,
        "ts-profile"
    ));
    advisory.errors[0].code = "RESTART_REQUIRED".into();
    advisory.errors[0].message = "Android warm Tailscale requires a scoped userspace endpoint with an explicit state directory".into();
    assert!(!android_writer_advisory_unavailable(
        &advisory,
        "ts-profile"
    ));
    // This is a recognized rejected reply vocabulary, never an applicable
    // authorization. Check both negotiated and legacy producer contracts.
    for policy in [0, CLIENT_IMPACT_POLICY_VERSION] {
        let mut rejected_only = daemon::RuntimeConfigPlan {
            applicable: true,
            client_impact_policy_version: policy,
            impacts: vec![daemon::RuntimeImpact {
                update_class: daemon::RuntimeUpdateClass::LocalReplace as i32,
                effective_path: "outbounds".into(),
                affected_session_classes: vec!["none; candidate not applied".into()],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(!runtime_plan_impacts_supported(&rejected_only));
        rejected_only.applicable = false;
        rejected_only.impacts[0].update_class = daemon::RuntimeUpdateClass::RestartRequired as i32;
        assert!(runtime_plan_impacts_supported(&rejected_only));
        assert!(!runtime_plan_needs_local_confirmation(
            &rejected_only,
            false
        ));
    }
    // Legacy producers do not promise the v1 confirmation bit. The new client
    // still binds its own explicit choice to a known disruptive legacy plan.
    plan.client_impact_policy_version = 0;
    plan.impact_confirmation_required = false;
    assert!(runtime_plan_impacts_supported(&plan));
    assert!(runtime_plan_needs_local_confirmation(&plan, false));
    let noop = daemon::RuntimeConfigPlan {
        no_op: true,
        applicable: true,
        client_impact_policy_version: CLIENT_IMPACT_POLICY_VERSION,
        ..Default::default()
    };
    assert!(runtime_plan_impacts_supported(&noop));
    assert!(!runtime_plan_needs_local_confirmation(&noop, false));
}

#[test]
fn verified_kernel_receipt_survives_unrelated_last_request_and_keeps_its_owner() {
    let mut state = RuntimeConfigApplyState::default();
    let active = daemon::RuntimeIdentity {
        incarnation: "kernel".into(),
        applied_revision: 2,
        effective_digest: "e".repeat(64),
    };
    state.kernel = Some(RuntimeKernelReceipt {
        generation: 7,
        intent: 11,
        publication: RuntimeReceiptPublication::Current,
        operation: daemon::RuntimeConfigOperation {
            transaction_id: "original".into(),
            active: Some(active.clone()),
            state: daemon::RuntimeOperationState::Committed as i32,
            durable: true,
            ..Default::default()
        },
    });
    let mut unrelated = RuntimeApplyResult::status("conflict");
    unrelated.transaction_id = Some("original".into());
    unrelated.runtime_generation = Some(7);
    unrelated.selection_intent_generation = Some(12);
    state.last = Some(unrelated);
    let receipt = state.core_receipt_for("original", 7).unwrap();
    assert_eq!(receipt.status, "hotApplied");
    assert_eq!(receipt.configuration_durable, Some(true));
    assert_eq!(receipt.selection_intent_generation, Some(11));
    assert!(state.core_receipt_for("different", 7).is_none());
    assert!(state.core_receipt_for("original", 8).is_none());
    let mut plan = daemon::RuntimeConfigPlan {
        no_op: true,
        expected: Some(active),
        ..Default::default()
    };
    assert!(!state.requires_regeneration_owner_restart(7, &plan));
    state.kernel.as_mut().unwrap().publication = RuntimeReceiptPublication::RegenerationSuperseded;
    assert!(state.requires_regeneration_owner_restart(7, &plan));
    assert_eq!(
        state.core_receipt_for("original", 7).unwrap().status,
        "conflict"
    );
    assert!(!state.requires_regeneration_owner_restart(8, &plan));
    plan.expected.as_mut().unwrap().applied_revision += 1;
    assert!(!state.requires_regeneration_owner_restart(7, &plan));
    plan.expected.as_mut().unwrap().applied_revision -= 1;
    plan.no_op = false;
    assert!(!state.requires_regeneration_owner_restart(7, &plan));
}

#[tokio::test]
async fn stale_intent_keeps_verified_core_fact_without_publishing_or_rebinding() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
    let running = json!({"oldRunningSnapshot": true});
    *runtime.current_config.write().unwrap() = Some(running.clone());
    runtime.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
    let mut active = pending.plan.expected.clone().unwrap();
    active.applied_revision += 1;
    active.effective_digest = pending.plan.candidate_digest.clone();
    let operation = daemon::RuntimeConfigOperation {
        contract_version: 1,
        transaction_id: pending.plan.transaction_id.clone(),
        candidate_digest: pending.plan.candidate_digest.clone(),
        impact_digest: pending.plan.impact_digest.clone(),
        before: pending.plan.expected.clone(),
        active: Some(active),
        control_revision: pending.plan.expected_control_revision,
        state: daemon::RuntimeOperationState::CommittedDurabilityPending as i32,
        durable: false,
        persistence_mode: "exact_configuration_file".into(),
        ..Default::default()
    };
    assert_ne!(runtime.selector_reconcile.register_intent(), pending.intent);
    let result = runtime.settle_runtime_operation(&pending, operation).await;
    assert_eq!(result.status, "conflict");
    assert_eq!(runtime.current_config_snapshot(), Some(running));
    let state = runtime.runtime_config_apply.lock().unwrap();
    let receipt = state
        .core_receipt_for(&pending.plan.transaction_id, pending.generation)
        .unwrap();
    assert_eq!(receipt.selection_intent_generation, Some(pending.intent));
    assert_eq!(receipt.configuration_durable, Some(false));
    assert_eq!(
        state.pending.as_ref().unwrap().plan.transaction_id,
        pending.plan.transaction_id
    );
}

#[test]
fn host_only_publication_preserves_the_original_kernel_persistence_owner() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut original = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
    original.published = true;
    original.plan.transaction_id = "original-kernel-transaction".into();
    *runtime.current_config.write().unwrap() = Some(original.candidate.clone());
    runtime.capture_runtime_config_baseline(
        original.generation,
        original.deps.clone(),
        original.generated.clone(),
        original.typed.clone(),
        original.pairing.clone(),
    );
    let mut active = original.plan.expected.clone().unwrap();
    active.applied_revision += 1;
    active.effective_digest = "e".repeat(64);
    let operation = daemon::RuntimeConfigOperation {
        transaction_id: original.plan.transaction_id.clone(),
        active: Some(active.clone()),
        control_revision: 9,
        durable: false,
        state: daemon::RuntimeOperationState::CommittedDurabilityPending as i32,
        ..Default::default()
    };
    let mut retry = original.clone();
    retry.plan.no_op = true;
    retry.plan.transaction_id = "unused-noop-plan".into();
    retry.plan.expected = Some(active.clone());
    retry.plan.candidate_digest = active.effective_digest.clone();
    retry.plan.expected_control_revision = 9;
    retry.plan.expires_at_unix_milli = i64::MAX;
    retry.host_plan = Some(host_effects::HostEffectPlan {
        effect_digest: "effect".into(),
        physical_facts_digest: "physical".into(),
        host_epoch: 2,
        effects: vec![host_effects::HostEffectPreview {
            kind: host_effects::HostEffectKind::Dns,
            scope_digest: "scope".into(),
            before_digest: "before".into(),
            target_digest: "after".into(),
        }],
        strategy: host_effects::HostEffectStrategy::HostOnly,
        recipe: json!({}),
    });
    {
        let mut state = runtime.runtime_config_apply.lock().unwrap();
        state.pending = Some(original.clone());
        state.kernel = Some(RuntimeKernelReceipt {
            generation: original.generation,
            intent: original.intent,
            operation,
            publication: RuntimeReceiptPublication::Current,
        });
        assert!(state.host_only_preserves_pending_core(&retry));
        let mut changed = retry.clone();
        changed.candidate["mixedPort"] = json!(3080);
        assert!(!state.host_only_preserves_pending_core(&changed));
        changed = retry.clone();
        changed.plan.no_op = false;
        assert!(!state.host_only_preserves_pending_core(&changed));
    }
    // Exercise the real publication reservation with a mocked already-verified
    // NoOp receipt. No RPC, persistence callback, or native worker is invoked.
    let (_, _, execution) = runtime
        .publish_prepared_runtime_candidate(&retry, None, Some(active), 9, None, None)
        .expect("same-candidate host admission");
    let execution = execution.expect("real independent host execution reservation");
    assert!(execution.transaction_id.is_none());
    let state = runtime.runtime_config_apply.lock().unwrap();
    assert_eq!(
        state.pending.as_ref().unwrap().plan.transaction_id,
        "original-kernel-transaction"
    );
    assert_eq!(
        state.kernel.as_ref().unwrap().operation.transaction_id,
        "original-kernel-transaction"
    );
}

// V04/V05: exercise the actual receipt settlement, with the original paused
// token, not a separate test-only state machine. No RPC/native action runs here.
#[tokio::test]
async fn ts_apply_unknown_stays_paused_only_proven_unapplied_resumes() {
    let (rt, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let original = ts_pending_fixture(&rt, "https://one.example");
    {
        let _publication = rt.gate.lock_generation_publication();
        rt.activate_tailnet_context(original.generation, original.tailnet_bindings.clone());
    }
    let old = rt.tailnet_context().unwrap();
    let mut pending = ts_pending_fixture(&rt, "https://two.example");
    pending.tailnet_suspended_token = rt
        .suspend_tailnet_context(&pending.tailnet_bindings)
        .map(|(token, _)| token);
    assert_eq!(pending.tailnet_suspended_token, Some(old.token));
    rt.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
    let receipt = daemon::RuntimeConfigOperation {
        contract_version: 1,
        transaction_id: pending.plan.transaction_id.clone(),
        candidate_digest: pending.plan.candidate_digest.clone(),
        impact_digest: pending.plan.impact_digest.clone(),
        before: pending.plan.expected.clone(),
        active: pending.plan.expected.clone(),
        control_revision: 7,
        state: daemon::RuntimeOperationState::AbortedUnapplied as i32,
        errors: [
            "PREPARATION_FAILED",
            "PREPARATION_DEADLINE_EXCEEDED",
            "PREPARATION_DEADLINE_EXCEEDED",
            "UNRECOGNIZED_CORE_DETAIL",
        ]
        .into_iter()
        .map(|code| daemon::RuntimePlanError {
            code: code.into(),
            effective_path: "raw Core detail".into(),
            message: "raw Core message".into(),
            ..Default::default()
        })
        .collect(),
        ..Default::default()
    };
    let mut aborting = receipt.clone();
    aborting.state = daemon::RuntimeOperationState::AbortingUnapplied as i32;
    let unconfirmed = rt.settle_runtime_operation(&pending, aborting).await;
    assert_eq!(unconfirmed.status, "unconfirmed");
    assert_eq!(unconfirmed.reasons[0].code, "ABORTING_UNAPPLIED");
    assert!(rt.tailnet_context().unwrap().suspended);
    let mut unknown = receipt.clone();
    unknown.candidate_digest = "wrong".into();
    assert_eq!(
        rt.settle_runtime_operation(&pending, unknown).await.status,
        "unconfirmed"
    );
    assert!(rt.tailnet_context().unwrap().suspended);
    let mut contradictory = receipt.clone();
    contradictory.active.as_mut().unwrap().effective_digest = "changed".into();
    assert_eq!(
        rt.settle_runtime_operation(&pending, contradictory)
            .await
            .status,
        "unconfirmed"
    );
    assert!(rt.tailnet_context().unwrap().suspended);
    let mut replaced = pending.clone();
    replaced.plan.transaction_id = "new-pending-operation".into();
    rt.runtime_config_apply.lock().unwrap().pending = Some(replaced);
    assert_eq!(
        rt.settle_runtime_operation(&pending, receipt.clone())
            .await
            .status,
        "unconfirmed"
    );
    assert!(rt.tailnet_context().unwrap().suspended);
    assert_eq!(
        rt.runtime_config_apply
            .lock()
            .unwrap()
            .pending
            .as_ref()
            .unwrap()
            .plan
            .transaction_id,
        "new-pending-operation"
    );
    rt.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
    let rejected = rt.settle_runtime_operation(&pending, receipt).await;
    assert_eq!(rejected.status, "rejected");
    assert!(rt.runtime_config_apply.lock().unwrap().pending.is_none());
    assert_eq!(
        rejected.reasons,
        ["PREPARATION_FAILED", "PREPARATION_DEADLINE_EXCEEDED"].map(|code| RuntimeApplyReason {
            code,
            path: "runtime.prepare".into(),
        })
    );
    assert!(!rt.tailnet_context().unwrap().suspended);
    assert_eq!(rt.tailnet_context().unwrap().token, old.token);
    assert!(rt
        .suspend_tailnet_context(&original.tailnet_bindings)
        .is_none());
    {
        let _publication = rt.gate.lock_generation_publication();
        assert!(!rt.activate_tailnet_context(original.generation, original.tailnet_bindings));
    }
    assert_eq!(rt.tailnet_context().unwrap().token, old.token);
}

// #14: an unapplied receipt proves the old graph, so the selector-first exit from
// mesh-direct is rolled back; an unproven rollback falls through to a rebuild.
#[tokio::test]
async fn unapplied_receipt_restores_left_mesh_direct_or_requires_rebuild() {
    use crate::runtime::management_api::GroupSelection;
    use polaris_config_engine::builder::hotswitch::{HotSwitchPlan, HotSwitchPut};
    use polaris_config_engine::user_config::dns_constants::{DIRECT_TAG, PROXY_SELECTOR_TAG};
    for restorable in [true, false] {
        let (rt, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
        let mut pending = ts_pending_raw_fixture(&rt, runnable_config_fixture());
        *rt.current_config.write().unwrap() = Some(pending.desired.clone());
        pending.left_mesh_direct = Some(HotSwitchPlan {
            puts: vec![HotSwitchPut {
                selector_tag: PROXY_SELECTOR_TAG.into(),
                member_tag: DIRECT_TAG.into(),
                old_member_tag: Some("TS Mesh".into()),
            }],
            ..Default::default()
        });
        rt.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
        let sink = Arc::new(super::super::hot_switch::TestPutSink::default());
        *sink.mode.lock().unwrap() = Some(NORMAL.into());
        sink.mode_noop.store(!restorable, Ordering::SeqCst);
        sink.follow_puts.store(true, Ordering::SeqCst);
        *sink.groups.lock().unwrap() = Some(vec![GroupSelection {
            tag: PROXY_SELECTOR_TAG.into(),
            selected: DIRECT_TAG.into(),
        }]);
        *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
        let receipt = daemon::RuntimeConfigOperation {
            contract_version: 1,
            transaction_id: pending.plan.transaction_id.clone(),
            candidate_digest: pending.plan.candidate_digest.clone(),
            impact_digest: pending.plan.impact_digest.clone(),
            before: pending.plan.expected.clone(),
            active: pending.plan.expected.clone(),
            control_revision: pending.plan.expected_control_revision,
            state: daemon::RuntimeOperationState::AbortedUnapplied as i32,
            ..Default::default()
        };
        let result = rt.settle_runtime_operation(&pending, receipt).await;
        let mode = sink.mode.lock().unwrap().clone();
        let selected = sink.groups.lock().unwrap().as_ref().unwrap()[0]
            .selected
            .clone();
        if restorable {
            assert_eq!(result.status, "rejected");
            assert_eq!(
                (mode.as_deref(), selected.as_str()),
                (Some(MESH_DIRECT), "TS Mesh")
            );
        } else {
            // The command layer confirms this choice once and rebuilds.
            assert_eq!(result.status, "restartRequired");
            assert!(result.restart_confirmation.is_some());
            assert_eq!(result.reasons[0].path, "runtime.clash_mode");
            assert_eq!(
                (mode.as_deref(), selected.as_str()),
                (Some(NORMAL), DIRECT_TAG)
            );
        }
    }
}

// #14: any decline after the selector-first exit, such as an impact confirmation
// from other staged edits, restores mesh-direct once in the wrapper; an unproven
// rollback becomes the rebuild. A stored impact choice is withdrawn and offered as
// the rebuild, so no prompt can wait while the kernel sits outside mesh-direct.
// The Core RPC fixture has no clash-mode service, so the decline is injected here.
#[tokio::test]
async fn unpublished_candidate_restores_left_mesh_direct_or_requires_rebuild() {
    use crate::runtime::management_api::GroupSelection;
    use polaris_config_engine::builder::hotswitch::{HotSwitchPlan, HotSwitchPut};
    use polaris_config_engine::user_config::dns_constants::{DIRECT_TAG, PROXY_SELECTOR_TAG};
    for (restorable, stored_choice) in [(true, false), (false, false), (true, true)] {
        let (rt, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
        rt.config.save_full(&runnable_config_fixture()).unwrap();
        let mut pending = ts_pending_raw_fixture(&rt, rt.config.current().unwrap());
        *rt.current_config.write().unwrap() = Some(pending.desired.clone());
        pending.plan.expires_at_unix_milli = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            + std::time::Duration::from_secs(60))
        .as_millis() as i64;
        let plan = HotSwitchPlan {
            puts: vec![HotSwitchPut {
                selector_tag: PROXY_SELECTOR_TAG.into(),
                member_tag: DIRECT_TAG.into(),
                old_member_tag: Some("TS Mesh".into()),
            }],
            ..Default::default()
        };
        let sink = Arc::new(super::super::hot_switch::TestPutSink::default());
        *sink.mode.lock().unwrap() = Some(NORMAL.into());
        sink.mode_noop.store(!restorable, Ordering::SeqCst);
        sink.follow_puts.store(true, Ordering::SeqCst);
        *sink.groups.lock().unwrap() = Some(vec![GroupSelection {
            tag: PROXY_SELECTOR_TAG.into(),
            selected: DIRECT_TAG.into(),
        }]);
        *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
        let declined = if stored_choice {
            rt.prepare_runtime_impact_choice(pending.clone())
        } else {
            RuntimeApplyResult::status("impactConfirmationRequired")
        };
        assert_eq!(declined.impact_confirmation.is_some(), stored_choice);
        let result = rt
            .restore_unpublished_mesh_direct(
                Err(Box::new(declined)),
                Some((plan, pending.candidate)),
                pending.generation,
                pending.intent,
                None,
            )
            .await
            .err()
            .unwrap();
        let mode = sink.mode.lock().unwrap().clone();
        let selected = sink.groups.lock().unwrap().as_ref().unwrap()[0]
            .selected
            .clone();
        if stored_choice {
            assert_eq!(result.status, "restartRequired");
            assert!(result.impact_confirmation.is_none());
            assert_eq!(result.reasons[0].path, "runtime.clash_mode");
            assert_eq!(
                (mode.as_deref(), selected.as_str()),
                (Some(MESH_DIRECT), "TS Mesh")
            );
            let state = rt.runtime_config_apply.lock().unwrap();
            assert!(state.impact.is_none());
            assert!(state.restart.is_some());
        } else if restorable {
            assert_eq!(result.status, "impactConfirmationRequired");
            assert_eq!(
                (mode.as_deref(), selected.as_str()),
                (Some(MESH_DIRECT), "TS Mesh")
            );
        } else {
            // The command layer confirms this choice once and rebuilds.
            assert_eq!(result.status, "restartRequired");
            assert!(result.restart_confirmation.is_some());
            assert_eq!(result.reasons[0].path, "runtime.clash_mode");
        }
    }
}

// I1: ABORTING_UNAPPLIED keeps the original pending only until Core settles.
// The bounded background read of the same receipt releases it on
// ABORTED_UNAPPLIED, so the next edit is no longer declined by pending.
#[tokio::test]
async fn aborting_apply_settles_in_background_and_releases_pending() {
    let action_key = crate::i18n::key::TRAY_NODES;
    for (source, expected_route) in [
        (
            ExitSelectionSource::Renderer,
            super::super::code::RUNTIME_SELECTION_REJECTED,
        ),
        (ExitSelectionSource::NativeMenu { action_key }, action_key),
    ] {
        assert_aborting_apply_settles(source, expected_route).await;
    }
}

#[allow(
    clippy::await_holding_lock,
    reason = "an unrelated writer is preparing while the rejection settles"
)]
async fn assert_aborting_apply_settles(source: ExitSelectionSource, expected_route: &str) {
    let (rt, _dir, errors) = crate::runtime::proxy::tests::test_runtime_recording_errors();
    let mut pending = ts_pending_raw_fixture(&rt, runnable_config_fixture());
    rt.config.save_full(&pending.desired).unwrap();
    pending.saved_revision = Some(rt.config.saved_revision());
    pending.rejection_feedback = RuntimeApplyRejectionFeedback::SelectedExit(source);
    let mut operation = daemon::RuntimeConfigOperation {
        contract_version: 1,
        transaction_id: pending.plan.transaction_id.clone(),
        candidate_digest: pending.plan.candidate_digest.clone(),
        impact_digest: pending.plan.impact_digest.clone(),
        before: pending.plan.expected.clone(),
        active: pending.plan.expected.clone(),
        control_revision: pending.plan.expected_control_revision,
        state: daemon::RuntimeOperationState::AbortingUnapplied as i32,
        ..Default::default()
    };
    let (rpc, server) = native_retirement_rpc_peer(&rt, &pending, operation.clone()).await;
    *rpc.apply_response.lock().unwrap() = Some(operation.clone());
    let client = rt
        .runtime_management_client(pending.generation)
        .await
        .unwrap();
    let result = rt
        .execute_prepared_runtime_candidate(client.clone(), pending.clone(), None, false, 0)
        .await;
    assert_eq!(result.status, "unconfirmed");
    assert_eq!(
        ProxyRuntime::runtime_result_outcome(&result),
        SwitchOutcome::PendingReconciliation
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while rpc.requests.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(rt.runtime_config_apply.lock().unwrap().pending.is_some());
    assert!(errors.lock().unwrap().is_empty());
    operation.state = daemon::RuntimeOperationState::AbortedUnapplied as i32;
    operation.errors.push(daemon::RuntimePlanError {
        code: "PREPARATION_FAILED".into(),
        ..Default::default()
    });
    operation.errors.push(daemon::RuntimePlanError {
        code: "TUN_SESSIONS_RESET".into(),
        effective_path: "inbounds".into(),
        ..Default::default()
    });
    *rpc.status.lock().unwrap() = native_retirement_status(operation.clone());
    let writer = rt.config.hold_write_lock_for_test();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !rt
            .runtime_config_apply
            .lock()
            .unwrap()
            .last
            .as_ref()
            .is_some_and(|result| result.status == "rejected")
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    drop(writer);
    assert_eq!(rpc.mutations.load(Ordering::SeqCst), 0);
    assert!(rt.runtime_config_apply.lock().unwrap().pending.is_none());
    let settled = rt
        .runtime_apply_status(pending.plan.transaction_id.clone())
        .await;
    assert_eq!(settled.status, "rejected");
    assert!(settled
        .reasons
        .iter()
        .any(|reason| { reason.code == "TUN_SESSIONS_RESET" && reason.path == "inbounds" }));
    assert_eq!(errors.lock().unwrap().len(), 1);
    assert_eq!(
        errors.lock().unwrap()[0],
        (pending.intent.to_string(), expected_route.into())
    );

    // The final synchronous precondition rejection has one reply and no event.
    *rpc.rejected_apply_transactions.lock().unwrap() = Some(Vec::new());
    let result = rt
        .execute_prepared_runtime_candidate(client, pending.clone(), None, false, 0)
        .await;
    let outcome = Some(ProxyRuntime::runtime_result_outcome(&result));
    assert_eq!(
        outcome,
        Some(SwitchOutcome::Rejected {
            saved_revision: rt.config.saved_revision(),
        })
    );
    assert_eq!(
        rt.settle_selected_switch_receipt(outcome, pending.generation, pending.intent),
        outcome
    );
    assert_eq!(errors.lock().unwrap().len(), 1);

    // An old transaction can still be cleaned up after the active graph changes.
    let mut newer_graph = native_retirement_status(operation.clone());
    newer_graph.active.as_mut().unwrap().applied_revision += 1;
    *rpc.status.lock().unwrap() = newer_graph;
    rt.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
    let stale = rt
        .runtime_apply_status(pending.plan.transaction_id.clone())
        .await;
    assert_eq!(stale.status, "rejected");
    assert!(!stale.reasons.iter().any(|r| r.code == "TUN_SESSIONS_RESET"));
    assert_eq!(errors.lock().unwrap().len(), 1);
    *rpc.status.lock().unwrap() = native_retirement_status(operation);

    // A later Save or a later exit choice may leave this exact native cleanup
    // owned by the original transaction, but both supersede its user feedback.
    for newer_selection in [false, true] {
        if newer_selection {
            pending.saved_revision = Some(rt.config.saved_revision());
            rt.register_selector_intent();
        } else {
            rt.config.save_full(&pending.desired).unwrap();
            assert_ne!(pending.saved_revision, Some(rt.config.saved_revision()));
            assert_eq!(
                rt.settle_selected_switch_receipt(outcome, pending.generation, pending.intent),
                None
            );
        }
        rt.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
        assert_eq!(
            rt.runtime_apply_status(pending.plan.transaction_id.clone())
                .await
                .status,
            "rejected"
        );
        assert_eq!(errors.lock().unwrap().len(), 1);
    }
    server.abort();
}

#[tokio::test]
async fn selected_only_tailnet_graph_reports_the_final_rejection_for_its_saved_owner() {
    use crate::runtime::node_fingerprints;
    use crate::runtime::proxy::hot_switch::{ClassifiedSwitch, SwitchSnapshot};
    use polaris_switch_engine::SwitchDecision;

    let (rt, _dir, errors) = crate::runtime::proxy::tests::test_runtime_recording_errors();
    let mut running = runnable_config_fixture();
    running["proxyMode"] = json!("global");
    running["proxyModeType"] = json!("manual");
    running["clashApiSecret"] = json!("native-retirement-test");
    running["selectedServerId"] = json!("node-a");
    running["servers"] = json!([
        {"id": "node-a", "name": "Node A", "protocol": "socks", "address": "127.0.0.1", "port": 1},
        {
            "id": "ts", "name": "TS Mesh", "protocol": "tailscale",
            "tailscaleSettings": {"hostname": "polaris-test"}
        }
    ]);
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    let pending = ts_pending_raw_fixture(&rt, running.clone());
    *rt.current_config.write().unwrap() = Some(running.clone());
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    *rt.switch_snapshot.write().unwrap() = Some(SwitchSnapshot {
        id_to_tag: BTreeMap::from([
            ("node-a".into(), "Node A".into()),
            ("ts".into(), "TS Mesh".into()),
        ]),
        fingerprints: node_fingerprints::modified_table(&pending.typed.servers),
        ..Default::default()
    });
    let (rpc, server) = native_retirement_rpc_peer(
        &rt,
        &pending,
        daemon::RuntimeConfigOperation {
            active: pending.plan.expected.clone(),
            control_revision: pending.plan.expected_control_revision,
            ..Default::default()
        },
    )
    .await;
    *rpc.selected_group_member.lock().unwrap() = Some("Node A".into());
    *rpc.rejected_apply_transactions.lock().unwrap() = Some(Vec::new());
    assert!(!rt
        .runtime_config_baseline
        .read()
        .unwrap()
        .as_ref()
        .unwrap()
        .dormant_mesh_modes());

    let mut desired = running.clone();
    desired["selectedServerId"] = json!("ts");
    assert!(matches!(
        rt.classify_switch(&desired, false),
        ClassifiedSwitch::Decided {
            decision: SwitchDecision::Restart,
            ..
        }
    ));
    let intent = rt.register_selector_intent();
    let mut automatic = rt
        .own_automatic_selection(
            "ts",
            intent,
            rt.automatic_selection_generation(),
            ExitSelectionSource::Renderer,
        )
        .unwrap();
    rt.config.save_full(&desired).unwrap();
    automatic.mark_committed();

    use polaris_singbox_grpc::tonic::Code;
    let capabilities = rpc.capabilities.lock().unwrap().clone();
    let mut advanced = capabilities.active.clone().unwrap();
    advanced.applied_revision += 1;
    let mut changed = advanced.clone();
    changed.effective_digest = "b".repeat(64);
    for (error, update) in [
        (Code::FailedPrecondition, None),
        (
            Code::FailedPrecondition,
            Some((changed, capabilities.control_revision)),
        ),
        (
            Code::FailedPrecondition,
            Some((advanced.clone(), capabilities.control_revision + 1)),
        ),
        (
            Code::DeadlineExceeded,
            Some((advanced.clone(), capabilities.control_revision)),
        ),
    ] {
        *rpc.failed_plans.lock().unwrap() = vec![error, Code::FailedPrecondition];
        *rpc.graph_on_failed_plan.lock().unwrap() = update;
        assert_eq!(
            rt.switch_selected_server_if_current("ts", intent)
                .await
                .unwrap(),
            Some(SwitchOutcome::Pending)
        );
        assert_eq!(rpc.failed_plans.lock().unwrap().len(), 1);
        assert_eq!(rt.current_config_snapshot().as_ref(), Some(&running));
        *rpc.capabilities.lock().unwrap() = capabilities.clone();
    }
    let stale_reply = |code: &str, path: &str| daemon::RuntimeConfigPlan {
        contract_version: 1,
        errors: vec![daemon::RuntimePlanError {
            code: code.into(),
            effective_path: path.into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let stale_selection = stale_reply("STALE_SELECTION", "outbounds");
    let mut mixed = stale_selection.clone();
    mixed.errors.push(stale_selection.errors[0].clone());
    let mut ticket = stale_selection.clone();
    ticket.plan_id = "unexpected-plan".into();
    rpc.failed_plans.lock().unwrap().clear();
    for invalid in [
        mixed,
        ticket,
        stale_reply("STALE_SELECTION", "route.rule_set"),
    ] {
        *rpc.failed_plan_reply.lock().unwrap() = Some(invalid);
        *rpc.graph_on_failed_plan.lock().unwrap() =
            Some((advanced.clone(), capabilities.control_revision));
        assert_eq!(
            rt.switch_selected_server_if_current("ts", intent)
                .await
                .unwrap(),
            Some(SwitchOutcome::Deferred)
        );
        assert!(rpc
            .rejected_apply_transactions
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .is_empty());
        *rpc.capabilities.lock().unwrap() = capabilities.clone();
    }
    for reply in [
        None,
        Some(stale_selection),
        Some(stale_reply("STALE_REVISION", "route.rule_set")),
    ] {
        *rpc.failed_plans.lock().unwrap() = if reply.is_none() {
            vec![Code::FailedPrecondition]
        } else {
            vec![]
        };
        *rpc.failed_plan_reply.lock().unwrap() = reply;
        *rpc.graph_on_failed_plan.lock().unwrap() =
            Some((advanced.clone(), capabilities.control_revision));
        *rpc.rejected_apply_transactions.lock().unwrap() = Some(Vec::new());
        let outcome = rt
            .switch_selected_server_if_current("ts", intent)
            .await
            .unwrap();
        assert_eq!(
            outcome,
            Some(SwitchOutcome::Rejected {
                saved_revision: rt.config.saved_revision()
            }),
            "last result: {:?}",
            rt.runtime_config_apply
                .lock()
                .unwrap()
                .last
                .as_ref()
                .map(|result| (result.status, result.reasons.clone()))
        );
        assert_eq!(
            rpc.rejected_apply_transactions
                .lock()
                .unwrap()
                .as_deref()
                .unwrap(),
            ["transaction-1", "transaction-2", "transaction-3"]
        );
        *rpc.capabilities.lock().unwrap() = capabilities.clone();
    }
    assert!(rpc
        .probe_select_calls
        .lock()
        .unwrap()
        .iter()
        .all(|(path, _)| !path.ends_with("/SelectOutbound")));
    assert!(errors.lock().unwrap().is_empty());
    assert_eq!(rt.current_config_snapshot().as_ref(), Some(&running));
    assert_eq!(
        rt.config.current().unwrap()["selectedServerId"],
        json!("ts")
    );
    server.abort();
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "hold the saved writer through the rejection receipt"
)]
async fn background_broadcast_reports_only_the_exhausted_apply_rejection() {
    let (rt, _dir, errors) = crate::runtime::proxy::tests::test_runtime_recording_errors();
    let mut running = runnable_config_fixture();
    running["proxyMode"] = json!("global");
    running["proxyModeType"] = json!("manual");
    running["clashApiSecret"] = json!("native-retirement-test");
    *rt.current_config.write().unwrap() = Some(running.clone());
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    *rt.switch_snapshot.write().unwrap() = Some(Default::default());
    let pending = ts_pending_raw_fixture(&rt, running.clone());
    let (rpc, server) = native_retirement_rpc_peer(
        &rt,
        &pending,
        daemon::RuntimeConfigOperation {
            active: pending.plan.expected.clone(),
            control_revision: pending.plan.expected_control_revision,
            ..Default::default()
        },
    )
    .await;
    *rpc.selected_group_member.lock().unwrap() = Some("direct".into());
    *rpc.rejected_apply_transactions.lock().unwrap() = Some(Vec::new());
    let (entered, entered_rx) = tokio::sync::oneshot::channel();
    let (release, release_rx) = tokio::sync::oneshot::channel();
    *rpc.exhausted_apply_hold.lock().unwrap() = Some((entered, release_rx));

    let mut desired = running.clone();
    desired["logLevel"] = json!("debug");
    desired["privacyPasswordHash"] = json!("salt$hash");
    desired["builtinGeoMeta"] = json!({"geoip-cn": {"updatedAt": "2026-11-24T12:00:00Z"}});
    let mut broadcast = desired.clone();
    crate::commands::config::strip_privacy_secrets(&mut broadcast);
    desired["builtinGeoMeta"]["geoip-cn"]["updatedAt"] = json!("2026-11-24T12:00:01Z");
    rt.config.save_full(&desired).unwrap();
    let revision = rt.config.saved_revision();

    let intent = rt.register_selector_intent();
    let apply = crate::commands::config::apply_config_broadcast_core(
        &rt,
        broadcast,
        false,
        intent,
        |_| {},
        |_, outcome| {
            assert_eq!(outcome, Some(SwitchOutcome::Deferred));
        },
    );
    tokio::pin!(apply);
    tokio::select! {
        entered = entered_rx => entered.unwrap(),
        () = &mut apply => panic!("broadcast returned before the final rejection"),
    }
    // A different edit can be preparing under the writer without publishing a revision.
    {
        let _writer = rt.config.hold_write_lock_for_test();
        release.send(()).unwrap();
        apply.await;
    }
    assert_eq!(rt.config.saved_revision(), revision);
    let transactions = rpc.rejected_apply_transactions.lock().unwrap();
    assert_eq!(
        transactions.as_deref().unwrap(),
        ["transaction-1", "transaction-2", "transaction-3"],
        "last result: {:?}, gRPC readback: {:?}",
        rt.runtime_config_apply
            .lock()
            .unwrap()
            .last
            .as_ref()
            .map(|result| (result.status, result.reasons.clone())),
        rpc.probe_select_calls.lock().unwrap(),
    );
    let errors = errors.lock().unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].1, super::super::code::RUNTIME_APPLY_REJECTED);
    assert!(rt.status().running);
    assert!(rt.status().error_code.is_none());
    assert_eq!(rt.current_config_snapshot().as_ref(), Some(&running));
    assert!(rt.pending_changes().pending_apply);
    assert!(!rt.gate.pending().restart_pending);
    server.abort();
}

#[tokio::test]
async fn hot_config_edit_reports_foreign_system_proxy_without_replanning() {
    use crate::runtime::proxy::{
        system_takeover::SystemProxyClearer, tests::test_runtime_with_clearer_on,
    };
    use polaris_system_integration::{
        error::SystemIntegrationError,
        proxy_ops::{PreparedProxyEffect, ProxyEnableRequest},
    };
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct ChangedProxy(Arc<AtomicUsize>);
    impl SystemProxyClearer for ChangedProxy {
        fn ensure_cleared(&mut self) -> bool {
            panic!("a rejected edit must not clear the system proxy")
        }
        fn detect_foreign_proxy(&self) -> Option<String> {
            None
        }
        fn enable_system_proxy(&mut self, _: &ProxyEnableRequest) -> Result<(), String> {
            panic!("a rejected edit must not overwrite the system proxy")
        }
        fn recover_from_marker(&mut self) -> Result<bool, String> {
            panic!("a rejected edit must not restore system proxy settings")
        }
        fn prepare_host_effect(
            &self,
            _: Option<&ProxyEnableRequest>,
        ) -> Result<PreparedProxyEffect, SystemIntegrationError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(SystemIntegrationError::ProxyOwnershipChanged)
        }
    }

    let proxy = ChangedProxy::default();
    let prepares = proxy.0.clone();
    let (rt, _dir) = test_runtime_with_clearer_on(Platform::Linux, Box::new(proxy));
    let mut config = runnable_config_fixture();
    config["proxyMode"] = json!("global");
    config["proxyModeType"] = json!("systemProxy");
    config["bypassLAN"] = json!(false);
    config["clashApiSecret"] = json!("native-retirement-test");
    rt.config.save_full(&config).unwrap();
    let running = rt.config.current().unwrap();
    *rt.current_config.write().unwrap() = Some(running.clone());
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    *rt.switch_snapshot.write().unwrap() = Some(Default::default());
    let pending = ts_pending_raw_fixture(&rt, running.clone());
    let (rpc, server) = native_retirement_rpc_peer(
        &rt,
        &pending,
        daemon::RuntimeConfigOperation {
            active: pending.plan.expected.clone(),
            control_revision: pending.plan.expected_control_revision,
            ..Default::default()
        },
    )
    .await;
    *rpc.selected_group_member.lock().unwrap() = Some("direct".into());
    *rpc.rejected_apply_transactions.lock().unwrap() = Some(Vec::new());
    let (_, edit) = rt
        .config
        .prepare_config_edit(|candidate| {
            candidate["bypassLAN"] = json!(true);
            crate::runtime::config::Decision::Write(())
        })
        .unwrap();
    let edit = edit.unwrap();
    let HotConfigEditOutcome::HostOwnershipChanged(reasons) =
        rt.apply_hot_config_edit(&edit).await.unwrap()
    else {
        panic!("host ownership change must be reported before saving")
    };
    assert_eq!(
        serde_json::to_value(reasons).unwrap(),
        json!([{"code":"HOST_OWNERSHIP_CHANGED","path":"systemProxy"}])
    );
    assert_eq!(prepares.load(Ordering::SeqCst), 1);
    assert_eq!(rt.config.saved_revision(), edit.revision);
    assert_eq!(rt.config.current().unwrap(), running);
    assert_eq!(rt.current_config_snapshot(), Some(running));
    assert!(rpc
        .rejected_apply_transactions
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .is_empty());
    server.abort();
}

// Core's source refresh can publish between the capability read and Plan.
// Prospective prepare replans against the advanced identity without writing D.
#[tokio::test]
async fn hot_config_edit_replans_when_core_publishes_before_plan() {
    let (rt, _dir, _) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut running = runnable_config_fixture();
    running["proxyMode"] = json!("global");
    running["proxyModeType"] = json!("manual");
    running["clashApiSecret"] = json!("native-retirement-test");
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    *rt.current_config.write().unwrap() = Some(running.clone());
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    *rt.switch_snapshot.write().unwrap() = Some(Default::default());
    let pending = ts_pending_raw_fixture(&rt, running.clone());
    let (rpc, server) = native_retirement_rpc_peer(
        &rt,
        &pending,
        daemon::RuntimeConfigOperation {
            active: pending.plan.expected.clone(),
            control_revision: pending.plan.expected_control_revision,
            ..Default::default()
        },
    )
    .await;
    *rpc.selected_group_member.lock().unwrap() = Some("direct".into());
    *rpc.rejected_apply_transactions.lock().unwrap() = Some(Vec::new());
    let edit = prepare_log_edit(&rt);

    let (_, invalid_resolver) = rt
        .config
        .prepare_config_edit(|candidate| {
            candidate["dnsConfig"]["resolveNodeDomainsAhead"] = json!(true);
            candidate["dnsConfig"]["nodeResolverPool"] = json!(["private-resolver"]);
            crate::runtime::config::Decision::Write(())
        })
        .unwrap();
    let HotConfigEditOutcome::Rejected(reasons) = rt
        .apply_hot_config_edit(&invalid_resolver.unwrap())
        .await
        .unwrap()
    else {
        panic!("Invalid node resolver must reject before saving")
    };
    assert_eq!(
        serde_json::to_value(reasons).unwrap(),
        json!([{"code":"NODE_RESOLVER_UNSUPPORTED","path":"dnsConfig.nodeResolverPool"}])
    );
    assert_eq!(rt.config.current().unwrap(), running);

    let rejected_plan = daemon::RuntimeConfigPlan {
        contract_version: 1,
        client_impact_policy_version: pending.pairing.client_impact_policy_version,
        errors: vec![
            daemon::RuntimePlanError {
                code: "SOURCE_PREPARATION_FAILED".into(),
                effective_path: "route.rule_set[private-tag]".into(),
                ..Default::default()
            },
            daemon::RuntimePlanError {
                code: "SOURCE_PREPARATION_FAILED".into(),
                effective_path: "route.rule_set".into(),
                message: "private validator text".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    *rpc.failed_plan_reply.lock().unwrap() = Some(rejected_plan);
    let HotConfigEditOutcome::Rejected(reasons) = rt.apply_hot_config_edit(&edit).await.unwrap()
    else {
        panic!("Unappliable prospective Plan must reject before saving")
    };
    assert_eq!(
        serde_json::to_value(&reasons).unwrap(),
        json!([{"code":"SOURCE_PREPARATION_FAILED","path":"route.rule_set"}])
    );
    assert_eq!(rt.config.current().unwrap(), running);

    use polaris_singbox_grpc::tonic::Code;
    // A stale identity is replanned only within the bound; one more would succeed.
    *rpc.failed_plans.lock().unwrap() =
        vec![Code::FailedPrecondition; usize::from(RUNTIME_APPLY_REPLANS) + 1];
    assert!(matches!(
        rt.apply_hot_config_edit(&edit).await.unwrap(),
        HotConfigEditOutcome::Retryable,
    ));
    assert!(rpc.failed_plans.lock().unwrap().is_empty());
    assert_eq!(rt.config.saved_revision(), edit.revision);
    assert_eq!(rt.config.current().unwrap(), running);
    assert!(rpc
        .rejected_apply_transactions
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .is_empty());

    // An unknown Plan outcome is never replanned: a retry would succeed here.
    *rpc.failed_plans.lock().unwrap() = vec![Code::DeadlineExceeded];
    assert!(matches!(
        rt.apply_hot_config_edit(&edit).await.unwrap(),
        HotConfigEditOutcome::Retryable,
    ));
    assert!(rpc.failed_plans.lock().unwrap().is_empty());
    assert_eq!(rt.config.current().unwrap(), running);

    *rpc.failed_plans.lock().unwrap() = vec![Code::FailedPrecondition];
    let HotConfigEditOutcome::Saved {
        runtime_apply: Some(receipt),
        ..
    } = rt.apply_hot_config_edit(&edit).await.unwrap()
    else {
        panic!("The accepted edit must be saved with its subsequent Apply receipt")
    };
    assert_eq!(receipt.status, "rejected");
    assert_eq!(receipt.runtime_generation, Some(rt.gate.generation()));
    assert_eq!(
        receipt.selection_intent_generation,
        Some(rt.selector_reconcile.intent_generation())
    );
    assert!(rpc.failed_plans.lock().unwrap().is_empty());
    assert_eq!(rt.config.current().unwrap(), edit.candidate);
    server.abort();
}

// An unconsumed plan is UNKNOWN to Core until it is applied, and Core may still
// admit it before expiry. Only an expired plan with the unchanged expected
// identity proves the transaction never published.
#[tokio::test]
async fn unknown_receipt_needs_expiry_or_exact_unapplied_rejection() {
    let (rt, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut pending = ts_pending_raw_fixture(&rt, runnable_config_fixture());
    pending.plan.expires_at_unix_milli = i64::try_from(
        (SystemTime::now() + Duration::from_secs(60))
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap();
    let operation = daemon::RuntimeConfigOperation {
        active: pending.plan.expected.clone(),
        control_revision: pending.plan.expected_control_revision,
        ..Default::default()
    };
    let (rpc, server) = native_retirement_rpc_peer(&rt, &pending, operation).await;
    let unknown = daemon::RuntimeConfigStatus {
        contract_version: 1,
        active: pending.plan.expected.clone(),
        lookup_state: daemon::RuntimeLookupState::UnknownOrExpired as i32,
        control_revision: pending.plan.expected_control_revision,
        ..Default::default()
    };
    *rpc.status.lock().unwrap() = unknown.clone();
    rt.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
    let id = pending.plan.transaction_id.clone();
    assert_eq!(
        rt.runtime_apply_status(id.clone()).await.status,
        "unconfirmed"
    );
    assert!(rt.runtime_config_apply.lock().unwrap().pending.is_some());
    let mut advanced = pending.plan.expected.clone().unwrap();
    advanced.applied_revision += 1;
    *rpc.status.lock().unwrap() = daemon::RuntimeConfigStatus {
        contract_version: 1,
        active: Some(advanced),
        lookup_state: daemon::RuntimeLookupState::Found as i32,
        operation: Some(daemon::RuntimeConfigOperation {
            contract_version: 1,
            transaction_id: id.clone(),
            candidate_digest: pending.plan.candidate_digest.clone(),
            impact_digest: pending.plan.impact_digest.clone(),
            before: pending.plan.expected.clone(),
            active: pending.plan.expected.clone(),
            control_revision: pending.plan.expected_control_revision,
            state: daemon::RuntimeOperationState::RejectedUnapplied as i32,
            errors: vec![daemon::RuntimePlanError {
                code: PLAN_PRECONDITION_CHANGED.into(),
                ..Default::default()
            }],
            ..Default::default()
        }),
        ..Default::default()
    };
    let result = rt.runtime_apply_status(id.clone()).await;
    assert_eq!(result.status, "rejected");
    assert_eq!(result.reasons[0].code, PLAN_PRECONDITION_CHANGED);
    assert!(rt.runtime_config_apply.lock().unwrap().pending.is_none());
    *rpc.status.lock().unwrap() = unknown;
    let ticket_lifetime = Duration::from_millis(500);
    let expiry = i64::try_from(
        (SystemTime::now() + ticket_lifetime)
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap();
    pending.plan.expires_at_unix_milli = expiry;
    rt.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
    let (entered, entered_rx) = tokio::sync::oneshot::channel();
    let (release, release_rx) = tokio::sync::oneshot::channel();
    *rpc.status_hold.lock().unwrap() = Some((entered, release_rx));
    let read_started = Instant::now();
    let read = tokio::spawn({
        let rt = Arc::clone(&rt);
        let id = id.clone();
        async move { rt.runtime_apply_status(id).await }
    });
    entered_rx.await.unwrap();
    assert!(runtime_plan_ticket_is_live(expiry));
    tokio::time::sleep(ticket_lifetime).await;
    assert!(!runtime_plan_ticket_is_live(expiry));
    release.send(()).unwrap();
    assert_eq!(read.await.unwrap().status, "unconfirmed");
    assert!(read_started.elapsed() < Duration::from_secs(2));
    assert!(rt.runtime_config_apply.lock().unwrap().pending.is_some());
    assert_eq!(rt.runtime_apply_status(id.clone()).await.status, "rejected");
    assert!(rt.runtime_config_apply.lock().unwrap().pending.is_none());

    rt.config.save_full(&pending.desired).unwrap();
    *rt.current_config.write().unwrap() = Some(pending.desired.clone());
    let owner = StagedSaveOwner::capture(&rt, rt.config.saved_revision());
    rt.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
    let mut abort = committed_ts_receipt(&pending);
    abort.active = abort.before.clone();
    abort.control_revision = pending.plan.expected_control_revision;
    abort.state = daemon::RuntimeOperationState::AbortingUnapplied as i32;
    abort.errors.push(daemon::RuntimePlanError {
        code: "TUN_SESSIONS_RESET".into(),
        effective_path: "inbounds".into(),
        ..Default::default()
    });
    *rpc.status.lock().unwrap() = native_retirement_status(abort.clone());
    let before_deadline = Instant::now() + Duration::from_secs(60);
    assert_eq!(
        rt.runtime_apply_status_inner(id.clone(), Some((owner, before_deadline)))
            .await
            .status,
        "unconfirmed"
    );
    let expired = Instant::now();
    let restart = rt
        .runtime_apply_status_inner(id.clone(), Some((owner, expired)))
        .await;
    assert_eq!(restart.reasons[0].code, "ABORTING_UNAPPLIED");
    assert_eq!(restart.reasons[1].code, "TUN_SESSIONS_RESET");
    rt.cancel_runtime_restart_choice(&restart.restart_confirmation.unwrap());
    abort.state = daemon::RuntimeOperationState::AbortedDegraded as i32;
    abort.errors.push(daemon::RuntimePlanError {
        code: "TUN_RESTORATION_INCOMPLETE".into(),
        effective_path: "inbounds".into(),
        ..Default::default()
    });
    *rpc.status.lock().unwrap() = native_retirement_status(abort);
    let restart = rt
        .runtime_apply_status_inner(id.clone(), Some((owner, before_deadline)))
        .await;
    assert_eq!(
        restart.reasons.iter().map(|r| r.code).collect::<Vec<_>>(),
        [
            "ABORTED_DEGRADED",
            "TUN_RESTORATION_INCOMPLETE",
            "TUN_SESSIONS_RESET"
        ]
    );
    rt.cancel_runtime_restart_choice(&restart.restart_confirmation.unwrap());
    rt.config.save_full(&pending.desired).unwrap();
    assert_eq!(
        rt.runtime_apply_status_inner(id, Some((owner, expired)))
            .await
            .status,
        "conflict"
    );
    server.abort();
}

#[tokio::test]
async fn tailnet_reconnect_is_only_required_for_a_current_excluded_peer() {
    for (platform, tag) in [(Platform::Android, "android"), (Platform::Ios, "ios")] {
        for reverse_peers in [false, true] {
            assert_tailnet_reconnect_for_excluded_peer(platform, tag, reverse_peers).await;
        }
    }
}

async fn assert_tailnet_reconnect_for_excluded_peer(
    platform: Platform,
    tag: &str,
    reverse_peers: bool,
) {
    use polaris_config_engine::builder::generate_sing_box_config;
    use polaris_config_engine::user_config::cidr::cidr_contains;

    let (rt, _dir) = crate::runtime::proxy::tests::test_runtime_on(platform);
    let mut raw = runnable_config_fixture();
    raw["servers"] = json!([{"id":"ts","name":"ts","protocol":"tailscale","tailscaleSettings":{}}]);
    raw["selectedServerId"] = json!("ts");
    raw["enableIPv6"] = json!(false);
    let config: UserConfig = serde_json::from_value(raw.clone()).unwrap();
    let generation = rt.gate.generation();
    rt.write_tailnet_rule_files_for_generation(&config, &raw, generation)
        .await
        .unwrap();

    let start = |generation, own_lan: Option<&str>| {
        let mut deps = rt.generate_deps(9090, 0, 0, None, &[], &raw);
        deps.platform = tag.into();
        deps.own_lan_cidrs = own_lan.map(str::to_owned).into_iter().collect();
        let generated = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
        let covered = generated
            .inbounds
            .iter()
            .find(|inbound| inbound.type_field == "tun")
            .and_then(|inbound| inbound.route_exclude_address.as_ref())
            .is_some_and(|excludes| {
                excludes
                    .iter()
                    .any(|cidr| cidr_contains(cidr, "100.64.0.29/32"))
            });
        let bindings = rt.tailnet_bindings(&raw, &generated);
        let _publication = rt.gate.lock_generation_publication();
        rt.capture_runtime_config_baseline(
            generation,
            deps,
            generated,
            config.clone(),
            observe_runtime_pairing(&paired_capabilities()).unwrap(),
        );
        rt.commit_coex_current_config(raw.clone());
        rt.activate_tailnet_context(generation, bindings);
        assert!(!rt.tailnet_reconnect_required(generation));
        (rt.tailnet_context().unwrap(), covered)
    };

    let frame = |peer: Option<(&str, bool)>| daemon::TailscaleStatusUpdate {
        endpoints: vec![daemon::TailscaleEndpointStatus {
            endpoint_tag: "ts".into(),
            backend_state: "Running".into(),
            self_: Some(daemon::TailscalePeer {
                tailscale_i_ps: vec!["100.64.0.28".into()],
                stable_id: "self".into(),
                ..Default::default()
            }),
            user_groups: peer
                .into_iter()
                .map(|(ip, online)| daemon::TailscaleUserGroup {
                    peers: vec![daemon::TailscalePeer {
                        host_name: "peer".into(),
                        tailscale_i_ps: vec![ip.into()],
                        online,
                        ..Default::default()
                    }],
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }],
    };
    let observe = |context: &super::super::tailnet_rules::TailnetRouteContext, peer, expected| {
        assert!(rt.apply_ts_status_frame(
            &frame(peer),
            &context.tag_to_id(),
            context.generation,
            context.token
        ));
        assert_eq!(rt.tailnet_reconnect_required(context.generation), expected);
    };

    let (initial_context, excludes_peer) = start(generation, None);
    assert!(excludes_peer);
    observe(&initial_context, None, false);
    let context = rt.tailnet_context().unwrap();
    let mut unrelated = frame(Some(("100.64.0.29", true)));
    unrelated.endpoints[0].endpoint_tag = "unbound".into();
    assert!(rt.apply_ts_status_frame(&unrelated, &context.tag_to_id(), generation, context.token));
    assert!(!rt.tailnet_reconnect_required(generation));
    // Even with proxy AAAA disabled, the active TUN includes IPv6. A newly
    // observed online peer in the LAN exclusion needs the same carve-out as IPv4.
    observe(&context, Some(("fd7a:115c:a1e0::29", true)), true);
    observe(&context, Some(("fd7a:115c:a1e0::29", false)), false);
    observe(&context, Some(("100.64.0.29", false)), false);
    observe(&context, Some(("100.64.0.29", true)), true);
    {
        let _relay = rt.tailnet_routes.lock().unwrap();
        let _baseline = rt.runtime_config_baseline.write().unwrap();
        assert!(rt.tailnet_reconnect_required(generation));
    }
    let mut traffic_only = frame(Some(("100.64.0.29", true)));
    traffic_only.endpoints[0].user_groups[0].peers[0].tx_bytes = 123;
    let events = crate::runtime::tailscale_status::decode_tailscale_status(
        &traffic_only,
        &context.tag_to_id(),
    );
    assert!(rt.apply_ts_status_frame(
        &traffic_only,
        &context.tag_to_id(),
        context.generation,
        context.token,
    ));

    let mut renamed = raw.clone();
    renamed["servers"][0]["name"] = json!("renamed");
    rt.commit_coex_current_config(renamed);
    assert!(!rt.tailnet_reconnect_required(generation));
    {
        let _publication = rt.gate.lock_generation_publication();
        let mut state = rt.tailnet_routes.lock().unwrap();
        assert!(rt.refresh_tailnet_reconnect(&mut state, &context, &events));
        assert!(rt.tailnet_reconnect_required(generation));
        assert!(!rt.refresh_tailnet_reconnect(&mut state, &context, &events));
    }
    observe(&context, Some(("100.64.0.29", false)), false);
    observe(&context, Some(("100.64.0.29", true)), true);
    {
        let _publication = rt.gate.lock_generation_publication();
        let no_bindings = BTreeMap::new();
        assert_eq!(
            rt.suspend_tailnet_context(&no_bindings),
            Some((context.token, true)),
        );
        assert!(!rt.tailnet_reconnect_required(generation));
        assert_eq!(
            rt.suspend_tailnet_context(&no_bindings),
            Some((context.token, false)),
        );
        rt.resume_tailnet_context(generation, context.token);
    }
    observe(&context, Some(("100.64.0.29", true)), true);

    // Acknowledge only the admitted live peer. Duplicate and offline frames
    // neither submit new native work nor undo the already installed route.
    let mut live = frame(Some(("100.64.0.29", true)));
    live.endpoints[0].user_groups[0].peers[0].stable_id = "peer-stable".into();
    let admit = |update: &daemon::TailscaleStatusUpdate| {
        assert!(rt.apply_ts_status_frame(update, &context.tag_to_id(), generation, context.token));
    };
    let rule_tag = polaris_config_engine::builder::endpoint_routes::tailnet_rule_file_base("ts");
    let rule_source = rt.tailnet_rules_dir().join(format!("{rule_tag}.json"));
    let source_witness = || {
        let digest = polaris_updater::sha256_hex(&std::fs::read(&rule_source).unwrap());
        assert_eq!(
            rt.mobile_tailnet_rule_sets_for_test(generation),
            Some(BTreeMap::from([(rule_tag.clone(), digest.clone())]))
        );
        digest
    };
    admit(&live);
    let first_source = source_witness();
    assert!(!rt.tailnet_reconnect_required(generation));
    assert!(rt.settle_mobile_tailnet_for_test(generation, Some(false)));
    assert!(rt.tailnet_reconnect_required(generation));
    admit(&frame(None));
    assert!(!rt.tailnet_reconnect_required(generation));
    assert!(!rt.settle_mobile_tailnet_for_test(generation, Some(true)));
    admit(&live);
    assert!(rt.settle_mobile_tailnet_for_test(generation, Some(true)));
    assert!(!rt.tailnet_reconnect_required(generation));

    let mut offline = live.clone();
    offline.endpoints[0].user_groups[0].peers[0].online = false;
    admit(&offline);
    admit(&daemon::TailscaleStatusUpdate::default());
    let mut starting = live.clone();
    starting.endpoints[0].backend_state = "Starting".into();
    starting.endpoints[0].user_groups.clear();
    admit(&starting);
    admit(&live);
    assert!(!rt.tailnet_reconnect_required(generation));
    assert!(!rt.settle_mobile_tailnet_for_test(generation, Some(true)));

    // A complete empty roster can restore the baseline on the same binding.
    // The mounted rule source still witnesses the graph after the last peer.
    admit(&frame(None));
    assert_ne!(source_witness(), first_source);
    assert!(rt.settle_mobile_tailnet_for_test(generation, Some(true)));
    assert!(!rt.tailnet_reconnect_required(generation));
    assert!(!rt.settle_mobile_tailnet_for_test(generation, Some(true)));
    admit(&live);
    assert!(rt.settle_mobile_tailnet_for_test(generation, Some(true)));

    // Both exact owners claim the same IP. Keep the baseline exclusion until
    // the complete roster proves a single owner, independent of row order.
    let mut ambiguous = live.clone();
    let peers = &mut ambiguous.endpoints[0].user_groups[0].peers;
    let mut replacement = peers[0].clone();
    replacement.stable_id = "peer-replacement".into();
    peers.push(replacement.clone());
    if reverse_peers {
        peers.reverse();
    }
    admit(&ambiguous);
    assert!(rt.tailnet_reconnect_required(generation));
    assert!(rt.settle_mobile_tailnet_for_test(generation, Some(true)));
    admit(&ambiguous);
    assert!(!rt.settle_mobile_tailnet_for_test(generation, Some(true)));
    assert!(rt.tailnet_reconnect_required(generation));

    let mut succession = ambiguous;
    let original = succession.endpoints[0].user_groups[0]
        .peers
        .iter_mut()
        .find(|peer| peer.stable_id == "peer-stable")
        .unwrap();
    original.online = false;
    original.expired = true;
    admit(&succession);
    assert!(rt.settle_mobile_tailnet_for_test(generation, Some(true)));
    assert!(!rt.tailnet_reconnect_required(generation));
    admit(&succession);
    assert!(!rt.settle_mobile_tailnet_for_test(generation, Some(true)));

    let mut replacement_offline = live.clone();
    replacement.online = false;
    replacement_offline.endpoints[0].user_groups[0].peers[0] = replacement;
    admit(&replacement_offline);
    assert!(!rt.settle_mobile_tailnet_for_test(generation, Some(true)));

    // A current full roster that removes the claimed IP withdraws its route,
    // even if the same peer still advertises another IP. A failed OS restore
    // needs user recovery even when no online peer raises the old notice.
    replacement_offline.endpoints[0].user_groups[0].peers[0].tailscale_i_ps =
        vec!["100.64.0.30".into()];
    admit(&replacement_offline);
    assert_ne!(source_witness(), first_source);
    assert!(rt.settle_mobile_tailnet_for_test(generation, None));
    assert!(rt.tailnet_reconnect_required(generation));
    assert!(!rt.settle_mobile_tailnet_for_test(generation, Some(true)));

    // Self rotation drops the old history and changes the binding token, but
    // the new self-only source on the same endpoint witnesses the withdrawal.
    admit(&live);
    assert!(rt.settle_mobile_tailnet_for_test(generation, Some(true)));
    let mut rotated = frame(None);
    rotated.endpoints[0].self_.as_mut().unwrap().stable_id = "new-self".into();
    admit(&rotated);
    let rotated_context = rt.tailnet_context().unwrap();
    assert_ne!(rotated_context.token, context.token);
    assert_ne!(source_witness(), first_source);
    assert!(rt.settle_mobile_tailnet_for_test(generation, Some(true)));
    assert!(!rt.tailnet_reconnect_required(generation));
    assert!(!rt.settle_mobile_tailnet_for_test(generation, Some(true)));

    let mut rotated_live = live;
    rotated_live.endpoints[0].self_ = rotated.endpoints[0].self_.clone();
    assert!(rt.apply_ts_status_frame(
        &rotated_live,
        &rotated_context.tag_to_id(),
        generation,
        rotated_context.token
    ));

    if platform == Platform::Ios {
        use super::super::startup::{rule_content_ack_response, RuleContentAck};

        let digest = source_witness();
        assert!(rt.settle_mobile_tailnet_for_test(generation, Some(true)));
        let accepted = paired_capabilities().active.unwrap();
        rt.runtime_config_baseline
            .write()
            .unwrap()
            .as_mut()
            .unwrap()
            .observed_active = Some(accepted.clone());
        let mut observed = accepted.clone();
        observed.applied_revision += 1;
        let status = daemon::RuleSetStatusResponse {
            instance_started_at_unix_nano: 42,
            rule_sets: vec![daemon::RuleSetLoadStatus {
                tag: rule_tag.clone(),
                active_digest: digest,
                revision: observed.applied_revision,
                watcher_state: "managed-source".into(),
                ..Default::default()
            }],
        };
        let mut logout = frame(None);
        logout.endpoints[0].backend_state = "NeedsLogin".into();
        logout.endpoints[0].self_ = None;
        assert!(rt.apply_ts_status_frame(
            &logout,
            &rotated_context.tag_to_id(),
            generation,
            rotated_context.token
        ));
        let expected = rt.mobile_tailnet_rule_sets_for_test(generation).unwrap();
        let ack = rule_content_ack_response(&expected, &status, 42, true);
        assert!(
            RuleContentAck::matches_route_graph(ack, &accepted, &observed),
            "logout withdrawal needs the prior source proof at the advanced revision"
        );
        assert!(rt.settle_mobile_tailnet_for_test(generation, Some(true)));
        assert!(rt
            .tailnet_routes
            .lock()
            .unwrap()
            .ios_handoff_hosts(&raw, &rt.mesh)
            .is_none());
        let after_logout = rt.tailnet_context().unwrap();
        assert_ne!(after_logout.token, rotated_context.token);
        assert!(rt.apply_ts_status_frame(
            &rotated_live,
            &after_logout.tag_to_id(),
            generation,
            after_logout.token
        ));
    }

    let next = rt.bump_generation();
    assert!(!rt.tailnet_reconnect_required(generation));
    assert!(!rt.apply_ts_status_frame(
        &frame(Some(("100.64.0.29", true))),
        &context.tag_to_id(),
        generation,
        context.token
    ));
    let (current, excludes_peer) = start(next, None);
    assert!(
        !excludes_peer,
        "the ordinary startup projection reuses the confirmed host"
    );
    observe(&current, Some(("100.64.0.29", true)), false);
    assert!(!rt.settle_mobile_tailnet_for_test(next, Some(true)));

    let (protected_lan, excludes_peer) = start(rt.bump_generation(), Some("100.64.0.0/24"));
    assert!(
        excludes_peer,
        "the physical LAN guard preserves this exclusion"
    );
    observe(&protected_lan, Some(("100.64.0.29", true)), false);
}

#[tokio::test]
async fn confirmed_ts_binding_commit_replaces_token_in_same_main_generation() {
    let (rt, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let original = ts_pending_fixture(&rt, "https://one.example");
    rt.capture_runtime_config_baseline(
        original.generation,
        original.deps.clone(),
        original.generated.clone(),
        original.typed.clone(),
        original.pairing.clone(),
    );
    {
        let _publication = rt.gate.lock_generation_publication();
        rt.activate_tailnet_context(original.generation, original.tailnet_bindings.clone());
    }
    let old = rt.tailnet_context().unwrap();
    let mut pending = ts_pending_fixture(&rt, "https://two.example");
    pending.tailnet_suspended_token = rt
        .suspend_tailnet_context(&pending.tailnet_bindings)
        .map(|(token, _)| token);
    let mut active = pending.plan.expected.clone().unwrap();
    active.applied_revision += 1;
    active.effective_digest = pending.plan.candidate_digest.clone();
    let receipt = daemon::RuntimeConfigOperation {
        contract_version: 1,
        transaction_id: pending.plan.transaction_id.clone(),
        candidate_digest: pending.plan.candidate_digest.clone(),
        impact_digest: pending.plan.impact_digest.clone(),
        before: pending.plan.expected.clone(),
        active: Some(active),
        control_revision: 8,
        durable: true,
        state: daemon::RuntimeOperationState::Committed as i32,
        ..Default::default()
    };
    assert_eq!(
        rt.settle_runtime_operation(&pending, receipt).await.status,
        "hotApplied"
    );
    let current = rt.tailnet_context().unwrap();
    assert_eq!(current.generation, old.generation);
    assert_ne!(current.token, old.token);
    assert!(!current.suspended);
    let empty = daemon::TailscaleStatusUpdate { endpoints: vec![] };
    assert!(!rt.apply_ts_status_frame(&empty, &old.tag_to_id(), old.generation, old.token));
    assert!(rt.apply_ts_status_frame(
        &empty,
        &current.tag_to_id(),
        current.generation,
        current.token
    ));
}

#[test]
fn tailnet_activation_can_read_the_published_baseline() {
    let (rt, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let original = ts_pending_fixture(&rt, "https://one.example");
    rt.capture_runtime_config_baseline(
        original.generation,
        original.deps.clone(),
        original.generated.clone(),
        original.typed.clone(),
        original.pairing.clone(),
    );
    {
        let _publication = rt.gate.lock_generation_publication();
        rt.activate_tailnet_context(original.generation, original.tailnet_bindings);
    }
    let old = rt.tailnet_context().unwrap();
    let pending = ts_pending_fixture(&rt, "https://two.example");
    let rule_directory = pending.deps.tailnet_rules_dir.clone();
    let generation = pending.generation;

    // Pause the real publisher after it enters its baseline write section.
    let tailnet = rt.tailnet_routes.lock().unwrap();
    let binding = rt.runtime_binding_state.lock().unwrap();
    let publisher = Arc::clone(&rt);
    let publish = std::thread::spawn(move || {
        publisher.publish_prepared_runtime_candidate(
            &pending,
            Some("new-binding"),
            None,
            8,
            None,
            None,
        )
    });
    let wait = |ready: &mut dyn FnMut() -> bool, message: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !ready() {
            assert!(std::time::Instant::now() < deadline, "{message}");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    wait(
        &mut || {
            matches!(
                rt.runtime_config_baseline.try_read(),
                Err(std::sync::TryLockError::WouldBlock)
            )
        },
        "publication did not enter the baseline write section",
    );
    drop(binding);
    // Android's preparation reads these paths under the tailnet lock. Probe
    // with try_read so regressing to a self-deadlock still fails in bounded time.
    wait(
        &mut || {
            rt.runtime_config_baseline.try_read().is_ok_and(|baseline| {
                baseline.as_ref().is_some_and(|live| {
                    live.generation == generation
                        && live.deps.tailnet_rules_dir == rule_directory
                        && live.committed_transaction.as_deref() == Some("new-binding")
                })
            })
        },
        "tailnet activation still owns the baseline writer while it needs to read",
    );
    drop(tailnet);
    publish.join().unwrap().unwrap();
    let current = rt.tailnet_context().unwrap();
    assert_eq!(current.generation, old.generation);
    assert_ne!(current.token, old.token);
}

#[tokio::test]
async fn confirmed_non_ts_graph_change_preserves_ts_token_and_known_hosts() {
    let (rt, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let pending = ts_pending_fixture(&rt, "https://one.example");
    rt.capture_runtime_config_baseline(
        pending.generation,
        pending.deps.clone(),
        pending.generated.clone(),
        pending.typed.clone(),
        pending.pairing.clone(),
    );
    {
        let _publication = rt.gate.lock_generation_publication();
        rt.activate_tailnet_context(pending.generation, pending.tailnet_bindings.clone());
    }
    let context = rt.tailnet_context().unwrap();
    let update = daemon::TailscaleStatusUpdate {
        endpoints: vec![daemon::TailscaleEndpointStatus {
            endpoint_tag: context.tag_to_id().keys().next().unwrap().clone(),
            self_: Some(daemon::TailscalePeer {
                tailscale_i_ps: vec!["32.0.0.28".into()],
                ..Default::default()
            }),
            ..Default::default()
        }],
    };
    assert!(rt.apply_ts_status_frame(
        &update,
        &context.tag_to_id(),
        context.generation,
        context.token
    ));
    let hosts = rt.observed_tailnet_snapshot();
    let mut active = pending.plan.expected.clone().unwrap();
    active.applied_revision += 1;
    active.effective_digest = pending.plan.candidate_digest.clone();
    let receipt = daemon::RuntimeConfigOperation {
        contract_version: 1,
        transaction_id: pending.plan.transaction_id.clone(),
        candidate_digest: pending.plan.candidate_digest.clone(),
        impact_digest: pending.plan.impact_digest.clone(),
        before: pending.plan.expected.clone(),
        active: Some(active),
        control_revision: 8,
        durable: true,
        state: daemon::RuntimeOperationState::Committed as i32,
        ..Default::default()
    };
    assert_eq!(
        rt.settle_runtime_operation(&pending, receipt).await.status,
        "hotApplied"
    );
    assert_eq!(rt.tailnet_context().unwrap().token, context.token);
    assert_eq!(rt.observed_tailnet_snapshot(), hosts);
}

fn ts_identity_raw_for_projection() -> Value {
    let mut raw = runnable_config_fixture();
    raw["servers"] = json!([{"id":"ts","name":"ts","protocol":"tailscale","tailscaleSettings":{"controlUrl":"https://one.example"}}]);
    raw["proxyModeType"] = json!("manual");
    raw["meshRouteState"] = json!({"schemaVersion":1,"localId":"local","revision":"1",
        "identities":[{"serverId":"ts","identityEpoch":"epoch-one","controlAuthority":"https://one.example","selfStableId":"self-one","bindingState":"bound","evidenceSource":"status"}],
        "observations":[],"reservations":[],"intent":{"revision":"1","desiredRun":"stopped"},"identityEffects":[]});
    raw
}

// Exercise the production accepted-H projection and actual generated Plan payload
// with the previous/CAS projection left on its accepted dependency snapshot.
#[tokio::test]
async fn runtime_plan_identity_changes_filter_candidate_without_replacing_previous_or_importing_fresh(
) {
    let (rt, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let raw = ts_identity_raw_for_projection();
    let typed: UserConfig = serde_json::from_value(raw.clone()).unwrap();
    let deps = rt.generate_deps(9090, 0, 0, None, &[], &raw);
    let generated =
        polaris_config_engine::builder::generate_sing_box_config(&typed, &BTreeMap::new(), &deps)
            .unwrap();
    {
        let _publication = rt.gate.lock_generation_publication();
        rt.activate_tailnet_context(rt.gate.generation(), rt.tailnet_bindings(&raw, &generated));
    }
    let context = rt.tailnet_context().unwrap();
    let update = |address: &str| daemon::TailscaleStatusUpdate {
        endpoints: vec![daemon::TailscaleEndpointStatus {
            endpoint_tag: context.tag_to_id().keys().next().unwrap().clone(),
            self_: Some(daemon::TailscalePeer {
                tailscale_i_ps: vec![address.into()],
                ..Default::default()
            }),
            ..Default::default()
        }],
    };
    assert!(rt.apply_ts_status_frame(
        &update("32.0.0.28"),
        &context.tag_to_id(),
        context.generation,
        context.token
    ));
    let accepted = rt.generate_deps(9090, 0, 0, None, &[], &raw);
    assert_eq!(accepted.observed_tailnet_addresses["ts"], vec!["32.0.0.28"]);
    assert!(rt.apply_ts_status_frame(
        &update("32.0.0.29"),
        &context.tag_to_id(),
        context.generation,
        context.token
    ));
    let fresh = rt.fresh_tailnet_snapshot(context.generation);
    let previous = polaris_config_engine::builder::generate_sing_box_config(
        &typed,
        &BTreeMap::new(),
        &accepted,
    )
    .unwrap();
    let previous_json = serde_json::to_value(&previous).unwrap();
    assert!(previous_json.to_string().contains("32.0.0.28/32"));
    assert!(!previous_json.to_string().contains("32.0.0.29/32"));
    for change in [
        "authority",
        "epoch",
        "stable",
        "retired",
        "same-binding",
        "selector",
        "non-ts",
    ] {
        let mut target = raw.clone();
        match change {
            "authority" => {
                target["servers"][0]["tailscaleSettings"]["controlUrl"] =
                    json!("https://two.example");
                target["meshRouteState"]["identities"][0]["controlAuthority"] =
                    json!("https://two.example");
            }
            "epoch" => {
                target["meshRouteState"]["identities"][0]["identityEpoch"] = json!("epoch-two")
            }
            "stable" => {
                target["meshRouteState"]["identities"][0]["selfStableId"] = json!("self-two")
            }
            "retired" => {
                target["meshRouteState"]["identities"][0]["bindingState"] = json!("retired")
            }
            "selector" => target["selectedServerId"] = json!("ts"),
            "non-ts" => target["logLevel"] = json!("debug"),
            _ => {}
        }
        let mut candidate_deps = accepted.clone();
        candidate_deps.observed_tailnet_addresses = rt.accepted_tailnet_for_config(
            &raw,
            &target,
            &accepted.observed_tailnet_addresses,
            None,
        );
        let compatible = matches!(change, "same-binding" | "selector" | "non-ts");
        assert_eq!(
            candidate_deps.observed_tailnet_addresses.contains_key("ts"),
            compatible,
            "{change}"
        );
        let target: UserConfig = serde_json::from_value(target).unwrap();
        let candidate = polaris_config_engine::builder::generate_sing_box_config(
            &target,
            &BTreeMap::new(),
            &candidate_deps,
        )
        .unwrap();
        let request = daemon::PlanRuntimeConfigRequest {
            contract_version: 1,
            config_content: serde_json::to_string(&candidate).unwrap(),
            ..Default::default()
        };
        assert_eq!(
            request.config_content.contains("32.0.0.28/32"),
            compatible,
            "{change}"
        );
        assert!(!request.config_content.contains("32.0.0.29/32"));
        assert_eq!(
            serde_json::to_value(
                polaris_config_engine::builder::generate_sing_box_config(
                    &typed,
                    &BTreeMap::new(),
                    &accepted
                )
                .unwrap()
            )
            .unwrap(),
            previous_json
        );
        assert_eq!(rt.tailnet_context().unwrap().token, context.token);
        assert_eq!(rt.fresh_tailnet_snapshot(context.generation), fresh);
    }
    assert_eq!(accepted.observed_tailnet_addresses["ts"], vec!["32.0.0.28"]);
}

fn tun_route_exclusion(config: &SingBoxConfig) -> Option<Vec<String>> {
    config
        .inbounds
        .iter()
        .find(|inbound| inbound.type_field == "tun")
        .and_then(|tun| tun.route_exclude_address.clone())
}

#[tokio::test]
async fn windows_tailnet_roster_replans_only_the_running_members_routes() {
    use polaris_config_engine::user_config::cidr::cidr_contains;
    let (rt, _dir) = crate::runtime::proxy::tests::test_runtime_on(Platform::Win);
    let mut raw = ts_identity_raw_for_projection();
    raw.as_object_mut().unwrap().remove("meshRouteState");
    raw["proxyModeType"] = json!("tun");
    raw["bypassLan"] = json!(true);
    raw["clashApiSecret"] = json!("native-retirement-test");
    rt.config.save_full(&raw).unwrap();
    let raw = rt.config.current().unwrap();
    *rt.current_config.write().unwrap() = Some(raw.clone());
    *rt.startup_snapshot.write().unwrap() = Some(raw.clone());
    *rt.switch_snapshot.write().unwrap() = Some(Default::default());
    let mut running = ts_pending_raw_fixture(&rt, raw.clone());
    running.deps.platform = "win32".into();
    rt.write_tailnet_rule_files_for_generation(&running.typed, &raw, running.generation)
        .await
        .unwrap();
    running.generated = polaris_config_engine::builder::generate_sing_box_config(
        &running.typed,
        &BTreeMap::new(),
        &running.deps,
    )
    .unwrap();
    rt.activate_tailnet_context(
        running.generation,
        rt.tailnet_bindings(&raw, &running.generated),
    );
    let (rpc, server) = native_retirement_rpc_peer(
        &rt,
        &running,
        daemon::RuntimeConfigOperation {
            active: running.plan.expected.clone(),
            control_revision: running.plan.expected_control_revision,
            ..Default::default()
        },
    )
    .await;
    *rpc.selected_group_member.lock().unwrap() = Some("direct".into());
    *rpc.rejected_apply_transactions.lock().unwrap() = Some(Vec::new());
    let excluded = |cfg: &SingBoxConfig, host: &str| {
        tun_route_exclusion(cfg)
            .unwrap()
            .iter()
            .any(|cidr| cidr_contains(cidr, host))
    };
    let v4 = "100.88.2.4";
    let v6 = "fd7a:115c:a1e0::4";
    assert!(excluded(&running.generated, v4) && excluded(&running.generated, v6));
    let mut pending_edit = raw.clone();
    pending_edit["mixedPort"] = json!(40981);
    rt.config.save_full(&pending_edit).unwrap();
    let saved = rt.config.current().unwrap();
    for present in [true, false] {
        let before = rt.tailnet_file_write_epoch.load(Ordering::SeqCst);
        let ctx = rt.tailnet_context().unwrap();
        let tags = ctx.tag_to_id();
        let update = daemon::TailscaleStatusUpdate {
            endpoints: vec![daemon::TailscaleEndpointStatus {
                endpoint_tag: tags.keys().next().unwrap().clone(),
                backend_state: "Running".into(),
                self_: Some(daemon::TailscalePeer {
                    stable_id: "self-one".into(),
                    tailscale_i_ps: vec!["100.88.2.1".into()],
                    ..Default::default()
                }),
                user_groups: vec![daemon::TailscaleUserGroup {
                    peers: present
                        .then(|| daemon::TailscalePeer {
                            stable_id: "peer".into(),
                            tailscale_i_ps: vec![v4.into(), v6.into()],
                            ..Default::default()
                        })
                        .into_iter()
                        .collect(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
        };
        assert!(rt.apply_ts_status_frame(&update, &tags, ctx.generation, ctx.token));
        assert_ne!(rt.tailnet_file_write_epoch.load(Ordering::SeqCst), before);
        if present {
            // A file reload can beat either Plan or Apply. Neither stale
            // response may consume the roster change before the next tick.
            *rpc.failed_plan_reply.lock().unwrap() = Some(daemon::RuntimeConfigPlan {
                contract_version: 1,
                errors: vec![daemon::RuntimePlanError {
                    code: "STALE_REVISION".into(),
                    effective_path: "route.rule_set".into(),
                    ..Default::default()
                }],
                ..Default::default()
            });
            let mut seen = before;
            for _ in 0..2 {
                assert!(
                    !rt.reconcile_windows_tailnet(running.generation, &mut seen)
                        .await
                );
                assert_eq!(seen, before);
            }
            assert_eq!(
                rpc.rejected_apply_transactions
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .len(),
                1
            );
        }
        let (_, prepared) = rt
            .prepare_runtime_candidate(
                raw.clone(),
                Some(&saved),
                None,
                false,
                false,
                true,
                RuleSourceRecovery::WindowsTailnet,
            )
            .await
            .unwrap_or_else(|err| panic!("{} {:?}", err.status, err.reasons));
        assert_eq!(excluded(&prepared.generated, v4), !present);
        assert_eq!(excluded(&prepared.generated, v6), !present);
        assert!(excluded(&prepared.generated, "100.88.2.5"));
        assert!(excluded(&prepared.generated, "fd7a:115c:a1e0::5"));
        assert_eq!(prepared.generation, running.generation);
        assert_eq!(prepared.candidate["mixedPort"], raw["mixedPort"]);
        assert_eq!(rt.config.current().unwrap(), saved);
        let mut baseline = rt.runtime_config_baseline.write().unwrap();
        let accepted = baseline.as_mut().unwrap();
        accepted.generated = prepared.generated;
        accepted.deps = prepared.deps;
    }
    server.abort();
}

/// Running TUN baseline whose accepted tailnet host suppresses the user's
/// `32.0.0.0/24` exclusion; D deletes that Tailscale node so the exclusion returns.
async fn tailnet_tun_exclusion_fixture() -> (
    Arc<ProxyRuntime>,
    crate::test_support::TestDir,
    NativeRetirementRpcFixture,
    tokio::task::JoinHandle<Result<(), polaris_singbox_grpc::tonic::transport::Error>>,
    Value,
) {
    // Windows needs no host DNS observation before a TUN Plan.
    let (rt, dir) = crate::runtime::proxy::tests::test_runtime_on(Platform::Win);
    let mut running = ts_identity_raw_for_projection();
    running.as_object_mut().unwrap().remove("meshRouteState");
    running["clashApiSecret"] = json!("native-retirement-test");
    running["proxyModeType"] = json!("tun");
    running["tunConfig"]["inboundExcludeCidrs"] = json!(["32.0.0.0/24"]);
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    *rt.current_config.write().unwrap() = Some(running.clone());
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    *rt.switch_snapshot.write().unwrap() = Some(Default::default());
    let mut pending = ts_pending_raw_fixture(&rt, running.clone());
    // Linux emits no route exclusions; darwin carries the user's inbound CIDRs.
    pending.deps.platform = "darwin".into();
    pending.deps.observed_tailnet_addresses =
        BTreeMap::from([("ts".into(), vec!["32.0.0.28".into()])]);
    pending.generated = polaris_config_engine::builder::generate_sing_box_config(
        &pending.typed,
        &BTreeMap::new(),
        &pending.deps,
    )
    .unwrap();
    assert!(!tun_route_exclusion(&pending.generated)
        .unwrap_or_default()
        .contains(&"32.0.0.0/24".to_owned()));
    let (rpc, server) = native_retirement_rpc_peer(
        &rt,
        &pending,
        daemon::RuntimeConfigOperation {
            active: pending.plan.expected.clone(),
            control_revision: pending.plan.expected_control_revision,
            ..Default::default()
        },
    )
    .await;
    *rpc.selected_group_member.lock().unwrap() = Some("direct".into());
    *rpc.rejected_apply_transactions.lock().unwrap() = Some(Vec::new());
    let mut candidate = running;
    candidate["servers"] = json!([]);
    rt.config.save_full(&candidate).unwrap();
    let candidate = rt.config.current().unwrap();
    (rt, dir, rpc, server, candidate)
}

#[tokio::test]
async fn filtered_tailnet_tun_exclusion_is_planned_by_core() {
    let (rt, _dir, _rpc, server, candidate) = tailnet_tun_exclusion_fixture().await;
    let prepared = match rt
        .prepare_runtime_candidate(
            candidate,
            None,
            None,
            true,
            false,
            true,
            RuleSourceRecovery::Disabled,
        )
        .await
    {
        Ok((_, prepared)) => prepared,
        Err(result) => panic!(
            "a tailnet TUN exclusion change must reach the Core Plan: {} {:?}",
            result.status, result.reasons
        ),
    };
    assert!(prepared.deps.observed_tailnet_addresses.is_empty());
    assert!(tun_route_exclusion(&prepared.generated)
        .unwrap()
        .contains(&"32.0.0.0/24".to_owned()));
    server.abort();
}

/// 接管来的核改设置、切模式也交给内核的热应用计划，与 App 自己起的核同一条路。
#[tokio::test]
async fn adopted_core_takes_a_mode_switch_as_a_hot_plan() {
    let (rt, _dir, _rpc, server, _) = tailnet_tun_exclusion_fixture().await;
    let running = rt.current_config_snapshot().unwrap();
    let control = rt
        .runtime_config_baseline
        .read()
        .unwrap()
        .as_ref()
        .and_then(|baseline| baseline.control.clone())
        .unwrap();
    let active = control.get_runtime_capabilities().await.unwrap().active;
    {
        let mut baseline = rt.runtime_config_baseline.write().unwrap();
        let baseline = baseline.as_mut().unwrap();
        let management = baseline.management.clone().unwrap();
        let services = baseline.generated.services.as_mut().unwrap();
        let api = services
            .iter_mut()
            .find(|service| service.type_field == "api")
            .unwrap();
        api.listen_port = management.port;
        api.secret = Some(management.secret);
        baseline.observed_active = active;
    }
    rt.selector_reconcile.mark_calibrated(rt.core_generation());
    rt.config.save_full(&running).unwrap();
    let saved = std::fs::read(rt.config.path()).unwrap();
    rt.update_quick_connect(&saved, &rt.pending_changes())
        .unwrap();
    *rt.startup_snapshot.write().unwrap() = None;
    *rt.current_config.write().unwrap() = None;
    *rt.runtime_config_baseline.write().unwrap() = None;
    rt.status.write().unwrap().running = false;

    let generation = rt.core_generation();
    assert!(
        rt.adopt_running_core(generation, async { true }, || rt.claim_generation(
            Some(generation),
            polaris_core_supervisor::LifecycleKind::Start
        ))
        .await
    );
    let mut global = running;
    assert_ne!(global["proxyMode"], "global");
    global["proxyMode"] = json!("global");
    rt.config.save_full(&global).unwrap();
    if let Err(result) = rt
        .prepare_runtime_candidate(
            rt.config.current().unwrap(),
            None,
            None,
            true,
            false,
            true,
            RuleSourceRecovery::Disabled,
        )
        .await
    {
        panic!("{} {:?}", result.status, result.reasons);
    }
    server.abort();
}

#[tokio::test]
async fn core_rejected_tailnet_tun_exclusion_rebuilds_automatically() {
    let (rt, _dir, rpc, server, candidate) = tailnet_tun_exclusion_fixture().await;
    // A mobile Core without a registered native TUN owner refuses the replacement.
    *rpc.failed_plan_reply.lock().unwrap() = Some(daemon::RuntimeConfigPlan {
        contract_version: 1,
        errors: vec![daemon::RuntimePlanError {
            code: "RESTART_REQUIRED".into(),
            effective_path: "inbounds".into(),
            ..Default::default()
        }],
        impacts: vec![daemon::RuntimeImpact {
            update_class: daemon::RuntimeUpdateClass::RestartRequired as i32,
            effective_path: "inbounds".into(),
            reconnect_required: true,
            ..Default::default()
        }],
        ..Default::default()
    });
    let Err(choice) = rt
        .prepare_runtime_candidate(
            candidate.clone(),
            None,
            None,
            true,
            false,
            true,
            RuleSourceRecovery::Disabled,
        )
        .await
    else {
        panic!("a Core restart impact must not be applied hot");
    };
    assert_eq!(choice.status, "restartRequired");
    assert_eq!(
        serde_json::to_value(&choice.reasons).unwrap(),
        json!([{"code":"structuralChange","path":"inbounds"}])
    );
    let result = rt.apply_required_restart(*choice).await;
    assert_eq!(result.status, "applied");
    assert!(result.auto_rebuilt);
    let Some((_, snapshot, super::super::ForceRestartSource::Confirmed { .. })) =
        rt.pending_force_restart.read().unwrap().clone()
    else {
        panic!("Core refusal must use the confirmed restart path");
    };
    assert_eq!(snapshot, candidate);
    server.abort();
}

#[test]
fn tailnet_restart_choice_rejects_stopped_busy_and_stale_owners() {
    for state in ["stopped", "busy", "stale-generation", "stale-intent"] {
        let (rt, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
        let raw = ts_identity_raw_for_projection();
        let generation = rt.bump_generation();
        let intent = rt.register_selector_intent();
        *rt.current_config.write().unwrap() = Some(raw.clone());
        *rt.status.write().unwrap() = super::super::ProxyStatus {
            running: state != "stopped",
            main_generation: generation,
            ..Default::default()
        };
        if state == "busy" {
            rt.gate.begin();
        }
        let result = rt.restart_choice(
            &raw,
            "structuralChange",
            vec!["inbounds.tun.route_exclude_address".into()],
            if state == "stale-generation" {
                generation - 1
            } else {
                generation
            },
            if state == "stale-intent" {
                intent - 1
            } else {
                intent
            },
        );
        assert_eq!(result.status, "conflict", "{state}");
        assert!(result.restart_confirmation.is_none(), "{state}");
        assert_eq!(rt.current_config_snapshot(), Some(raw));
        if state == "busy" {
            rt.gate.end(polaris_core_supervisor::LifecycleKind::Start);
        }
    }
}

pub(super) fn committed_ts_receipt(pending: &PendingOperation) -> daemon::RuntimeConfigOperation {
    let mut active = pending.plan.expected.clone().unwrap();
    active.applied_revision += 1;
    active.effective_digest = pending.plan.candidate_digest.clone();
    daemon::RuntimeConfigOperation {
        contract_version: 1,
        transaction_id: pending.plan.transaction_id.clone(),
        candidate_digest: pending.plan.candidate_digest.clone(),
        impact_digest: pending.plan.impact_digest.clone(),
        before: pending.plan.expected.clone(),
        active: Some(active),
        control_revision: 8,
        durable: true,
        state: daemon::RuntimeOperationState::Committed as i32,
        ..Default::default()
    }
}

#[tokio::test]
async fn regeneration_ack_rejects_receipts_outside_the_original_plan() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
    let mut original = committed_ts_receipt(&pending);
    original.durable = false;
    original.state = daemon::RuntimeOperationState::CommittedDurabilityPending as i32;
    original.persistence_mode = "app_authoritative_regeneration".into();
    original.owner_reload_acknowledged = true;
    assert!(pending.matches_receipt(&original));
    assert!(pending.committed_identity(&original).is_some());
    for axis in ["contract", "impact", "control", "active"] {
        let mut operation = original.clone();
        match axis {
            "contract" => operation.contract_version = 0,
            "impact" => operation.impact_digest.push('x'),
            "control" => operation.control_revision = 0,
            "active" => operation.active.as_mut().unwrap().applied_revision = 0,
            _ => unreachable!(),
        }
        let result = runtime
            .acknowledge_regeneration_owner(&pending, operation)
            .await;
        assert_eq!(result.unwrap_err().status, "unconfirmed", "{axis}");
    }
}

// Begin with actual legacy bytes and an admitted C1, deliberately without any
// STATUS. Only production confirmed settlement may install C2 and rewrite files.
#[tokio::test]
async fn weak_legacy_held_context_filters_preview_candidate_and_confirmed_source_together() {
    use polaris_config_engine::builder::endpoint_routes::tailnet_rule_file_base;
    for change in [
        "authority",
        "epoch",
        "stable",
        "same-binding",
        "selector",
        "non-ts",
    ] {
        let (rt, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
        let raw = ts_identity_raw_for_projection();
        let typed: UserConfig = serde_json::from_value(raw.clone()).unwrap();
        let path = rt
            .tailnet_rules_dir()
            .join(format!("{}.json", tailnet_rule_file_base("ts")));
        std::fs::create_dir_all(rt.tailnet_rules_dir()).unwrap();
        std::fs::write(
            &path,
            crate::runtime::proxy::tailnet_rules::tailnet_rule_file_json(&["32.0.0.99/32".into()]),
        )
        .unwrap();
        rt.write_tailnet_rule_files_for_generation(&typed, &raw, rt.gate.generation())
            .await
            .unwrap();
        let original = ts_pending_raw_fixture(&rt, raw.clone());
        rt.capture_runtime_config_baseline(
            original.generation,
            original.deps.clone(),
            original.generated.clone(),
            original.typed.clone(),
            original.pairing.clone(),
        );
        {
            let _publication = rt.gate.lock_generation_publication();
            rt.activate_tailnet_context(original.generation, original.tailnet_bindings.clone());
        }
        let context = rt.tailnet_context().unwrap();
        let before = std::fs::read(&path).unwrap();
        let epoch = rt.tailnet_file_write_epoch.load(Ordering::SeqCst);
        assert_eq!(rt.observed_tailnet_snapshot()["ts"], vec!["32.0.0.99"]);
        assert!(rt.fresh_tailnet_snapshot(context.generation).is_empty());
        assert!(rt.mesh.tailscale_status_snapshot(true).statuses.is_empty());
        let mut target = raw.clone();
        match change {
            "authority" => {
                target["servers"][0]["tailscaleSettings"]["controlUrl"] =
                    json!("https://two.example");
                target["meshRouteState"]["identities"][0]["controlAuthority"] =
                    json!("https://two.example");
            }
            "epoch" => {
                target["meshRouteState"]["identities"][0]["identityEpoch"] = json!("epoch-two")
            }
            "stable" => {
                target["meshRouteState"]["identities"][0]["selfStableId"] = json!("self-two")
            }
            "selector" => target["selectedServerId"] = json!("ts"),
            "non-ts" => target["logLevel"] = json!("debug"),
            _ => {}
        }
        let compatible = matches!(change, "same-binding" | "selector" | "non-ts");
        assert_eq!(
            rt.observed_tailnet_for_config(&target).contains_key("ts"),
            compatible,
            "preview {change}"
        );
        let projected = rt.accepted_tailnet_for_config(
            &raw,
            &target,
            &original.deps.observed_tailnet_addresses,
            None,
        );
        assert_eq!(
            projected.contains_key("ts"),
            compatible,
            "candidate {change}"
        );
        let mut pending = ts_pending_raw_fixture(&rt, target.clone());
        assert_eq!(pending.deps.observed_tailnet_addresses, projected);
        assert!(rt.tailnet_bindings_within_limit(&pending.tailnet_bindings));
        {
            let _publication = rt.gate.lock_generation_publication();
            pending.tailnet_suspended_token = rt
                .suspend_tailnet_context(&pending.tailnet_bindings)
                .map(|(token, _)| token);
        }
        assert_eq!(pending.tailnet_suspended_token.is_none(), compatible);
        // A suspended C1 remains negative knowledge until actual confirmation.
        assert_eq!(
            rt.observed_tailnet_for_config(&target).contains_key("ts"),
            compatible
        );
        assert_eq!(
            rt.settle_runtime_operation(&pending, committed_ts_receipt(&pending))
                .await
                .status,
            "hotApplied"
        );
        let next = rt.tailnet_context().unwrap();
        assert_eq!(next.generation, context.generation);
        assert_eq!(next.token == context.token, compatible);
        assert_eq!(
            rt.observed_tailnet_for_config(&target).contains_key("ts"),
            compatible
        );
        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            content.contains("32.0.0.99/32"),
            compatible,
            "confirmed file {change}"
        );
        if compatible {
            assert_eq!(content.as_bytes(), before);
            assert_eq!(rt.tailnet_file_write_epoch.load(Ordering::SeqCst), epoch);
        } else {
            assert!(rt.observed_tailnet_snapshot().is_empty());
        }
        assert!(rt.fresh_tailnet_snapshot(next.generation).is_empty());
        assert!(rt.mesh.tailscale_status_snapshot(true).statuses.is_empty());
        let baseline = rt.runtime_config_baseline.read().unwrap();
        assert_eq!(
            baseline.as_ref().unwrap().deps.observed_tailnet_addresses,
            projected
        );
    }
}

#[tokio::test]
async fn weak_legacy_context_filter_applies_before_capacity_and_real_confirmed_activation() {
    use polaris_config_engine::builder::endpoint_routes::tailnet_rule_file_base;
    let (rt, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let raw = ts_identity_raw_for_projection();
    let typed: UserConfig = serde_json::from_value(raw.clone()).unwrap();
    let path = rt
        .tailnet_rules_dir()
        .join(format!("{}.json", tailnet_rule_file_base("ts")));
    std::fs::create_dir_all(rt.tailnet_rules_dir()).unwrap();
    let legacy: Vec<String> = (0..35000)
        .map(|n| format!("10.{}.{}.{}/32", (n >> 16) & 255, (n >> 8) & 255, n & 255))
        .collect();
    let content = crate::runtime::proxy::tailnet_rules::tailnet_rule_file_json(&legacy);
    assert!(content.len() < crate::runtime::proxy::tailnet_rules::MAX_TAILNET_RULE_BYTES);
    std::fs::write(&path, content).unwrap();
    rt.write_tailnet_rule_files_for_generation(&typed, &raw, rt.gate.generation())
        .await
        .unwrap();
    let original = ts_pending_raw_fixture(&rt, raw.clone());
    rt.capture_runtime_config_baseline(
        original.generation,
        original.deps.clone(),
        original.generated.clone(),
        original.typed.clone(),
        original.pairing.clone(),
    );
    {
        let _publication = rt.gate.lock_generation_publication();
        rt.activate_tailnet_context(original.generation, original.tailnet_bindings.clone());
    }
    let mut target = raw.clone();
    target["servers"][0]["tailscaleSettings"]["routes"] = json!((0..10000)
        .map(|n| format!("192.{}.{}.{}/32", (n >> 16) & 255, (n >> 8) & 255, n & 255))
        .collect::<Vec<_>>());
    let same_context = ts_pending_raw_fixture(&rt, target.clone());
    assert!(!rt.tailnet_bindings_within_limit(&same_context.tailnet_bindings));
    target["meshRouteState"]["identities"][0]["identityEpoch"] = json!("epoch-two");
    assert!(rt.observed_tailnet_for_config(&target).is_empty());
    let mut next = ts_pending_raw_fixture(&rt, target);
    assert!(next.deps.observed_tailnet_addresses.is_empty());
    assert!(rt.tailnet_bindings_within_limit(&next.tailnet_bindings));
    {
        let _publication = rt.gate.lock_generation_publication();
        next.tailnet_suspended_token = rt
            .suspend_tailnet_context(&next.tailnet_bindings)
            .map(|(token, _)| token);
    }
    assert_eq!(
        rt.settle_runtime_operation(&next, committed_ts_receipt(&next))
            .await
            .status,
        "hotApplied"
    );
    let content = std::fs::read_to_string(path).unwrap();
    assert!(!content.contains("10.0.0.0/32"));
    assert!(content.contains("192.0.0.0/32"));
    assert!(content.len() <= crate::runtime::proxy::tailnet_rules::MAX_TAILNET_RULE_BYTES);
    assert!(rt.observed_tailnet_snapshot().is_empty());
    assert!(rt.fresh_tailnet_snapshot(next.generation).is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn committed_receipt_with_blocked_physical_proof_keeps_kernel_fact_without_publication() {
    for expired in [true, false] {
        for durable in [true, false] {
            let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
            let accepted = ts_pending_fixture(&runtime, "https://accepted.example");
            *runtime.current_config.write().unwrap() = Some(accepted.candidate.clone());
            *runtime.switch_snapshot.write().unwrap() = Some(ProxyRuntime::build_switch_snapshot(
                &accepted.typed,
                &accepted.generated,
                &accepted.deps,
            ));
            runtime.capture_runtime_config_baseline(
                accepted.generation,
                accepted.deps.clone(),
                accepted.generated.clone(),
                accepted.typed.clone(),
                accepted.pairing.clone(),
            );
            let accepted_bindings = runtime.runtime_binding_state.lock().unwrap().plan.clone();
            let mut pending = ts_pending_fixture(&runtime, "https://candidate.example");
            pending.host_plan = Some(host_effects::HostEffectPlan {
                effect_digest: "candidate-effect".into(),
                physical_facts_digest: "physical".into(),
                host_epoch: 2,
                effects: vec![host_effects::HostEffectPreview {
                    kind: host_effects::HostEffectKind::Dns,
                    scope_digest: "scope".into(),
                    before_digest: "before".into(),
                    target_digest: "after".into(),
                }],
                strategy: host_effects::HostEffectStrategy::AfterCoreCommit,
                recipe: json!({}),
            });
            let epoch = runtime.network_epoch().expect("desktop watcher epoch");
            let (owner, proof) =
                crate::runtime::route_binding::blocked_physical_binding_proof_for_test(
                    pending.generation,
                    epoch,
                    expired,
                );
            pending.protected_physical_root = Some(owner);
            pending.protected_binding_plan = Some(proof);
            runtime.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
            let mut committed = committed_ts_receipt(&pending);
            committed.durable = durable;
            committed.persistence_mode = "exact_configuration_file".into();
            committed.state = if durable {
                daemon::RuntimeOperationState::Committed as i32
            } else {
                daemon::RuntimeOperationState::CommittedDurabilityPending as i32
            };
            // Exercise production verification + original settlement. The
            // fixture is expired/revoked and has no native seal, so no OS/RPC
            // or host-effect worker can be reached by this committed receipt.
            let result = runtime
                .settle_runtime_operation_with_physical_verification(&pending, committed.clone())
                .await;
            assert_eq!(result.status, "unconfirmed");
            assert_eq!(result.core_state, Some("committed"));
            assert_eq!(result.configuration_durable, Some(durable));
            assert!(
                runtime.switch_snapshot.read().unwrap().is_none(),
                "a committed but unpublished graph cannot retain the old cheap-selector classification"
            );
            assert_eq!(
                result.persistence_mode.as_deref(),
                Some("exact_configuration_file")
            );
            assert!(result
                .reasons
                .iter()
                .any(|reason| reason.code == "PHYSICAL_ROUTE_FACTS_CHANGED"));
            assert_eq!(
                *runtime.current_config.read().unwrap(),
                Some(accepted.candidate.clone())
            );
            assert_eq!(
                runtime.runtime_binding_state.lock().unwrap().plan,
                accepted_bindings
            );
            let state = runtime.runtime_config_apply.lock().unwrap();
            let kernel = state
                .kernel
                .as_ref()
                .expect("real matching committed fact retained");
            assert_eq!(kernel.operation.transaction_id, pending.plan.transaction_id);
            assert_eq!(kernel.operation.active, committed.active);
            assert_eq!(kernel.operation.state, committed.state);
            assert_eq!(kernel.operation.durable, durable);
            let fact = state
                .core_receipt_for(&pending.plan.transaction_id, pending.generation)
                .expect("K stays queryable independently of R");
            assert_eq!(fact.core_state, Some("committed"));
            assert_eq!(fact.configuration_durable, Some(durable));
            assert_eq!(
                fact.persistence_mode.as_deref(),
                Some("exact_configuration_file")
            );
            let retained = state.pending.as_ref().expect("unpublished owner retained");
            assert_eq!(retained.plan.transaction_id, pending.plan.transaction_id);
            assert!(!retained.published);
            assert!(
                !state.host.has_in_flight(),
                "physical rejection cannot reserve host execution"
            );
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn blocked_noop_publication_preserves_original_kernel_persistence_owner() {
    for expired in [true, false] {
        let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
        let mut original = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
        original.published = true;
        original.plan.transaction_id = "original-kernel-transaction".into();
        *runtime.current_config.write().unwrap() = Some(original.candidate.clone());
        runtime.capture_runtime_config_baseline(
            original.generation,
            original.deps.clone(),
            original.generated.clone(),
            original.typed.clone(),
            original.pairing.clone(),
        );
        let mut operation = committed_ts_receipt(&original);
        operation.durable = false;
        operation.state = daemon::RuntimeOperationState::CommittedDurabilityPending as i32;
        operation.persistence_mode = "exact_configuration_file".into();
        let active = operation.active.clone().unwrap();
        let control_revision = operation.control_revision;
        let mut retry = original.clone();
        retry.published = false;
        retry.plan.no_op = true;
        retry.plan.transaction_id = "unused-noop-plan".into();
        retry.plan.expected = Some(active.clone());
        retry.plan.candidate_digest = active.effective_digest.clone();
        retry.plan.expected_control_revision = control_revision;
        retry.plan.expires_at_unix_milli = i64::MAX;
        retry.host_plan = Some(host_effects::HostEffectPlan {
            effect_digest: "effect".into(),
            physical_facts_digest: "physical".into(),
            host_epoch: 2,
            effects: vec![host_effects::HostEffectPreview {
                kind: host_effects::HostEffectKind::Dns,
                scope_digest: "scope".into(),
                before_digest: "before".into(),
                target_digest: "after".into(),
            }],
            strategy: host_effects::HostEffectStrategy::HostOnly,
            recipe: json!({}),
        });
        let (owner, proof) = crate::runtime::route_binding::blocked_physical_binding_proof_for_test(
            retry.generation,
            runtime.network_epoch().expect("desktop watcher epoch"),
            expired,
        );
        retry.protected_physical_root = Some(owner);
        retry.protected_binding_plan = Some(proof);
        {
            let mut state = runtime.runtime_config_apply.lock().unwrap();
            state.pending = Some(original.clone());
            state.kernel = Some(RuntimeKernelReceipt {
                generation: original.generation,
                intent: original.intent,
                operation: operation.clone(),
                publication: RuntimeReceiptPublication::Current,
            });
            assert!(
                state.host_only_preserves_pending_core(&retry),
                "same-candidate NoOp admission precondition"
            );
        }
        // Invoke the actual publication reservation, not a parallel test state
        // machine. Its memory proof gate must reject before host reservation.
        assert!(runtime
            .publish_prepared_runtime_candidate(
                &retry,
                None,
                Some(active),
                control_revision,
                None,
                None
            )
            .is_err());
        assert_eq!(
            *runtime.current_config.read().unwrap(),
            Some(original.candidate.clone())
        );
        let state = runtime.runtime_config_apply.lock().unwrap();
        let retained = state
            .pending
            .as_ref()
            .expect("original persistence owner retained");
        assert_eq!(retained.plan.transaction_id, original.plan.transaction_id);
        assert!(retained.published);
        let kernel = state
            .kernel
            .as_ref()
            .expect("original Core receipt retained");
        assert_eq!(
            kernel.operation.transaction_id,
            original.plan.transaction_id
        );
        assert_eq!(kernel.operation.active, operation.active);
        assert_eq!(
            kernel.operation.control_revision,
            operation.control_revision
        );
        assert_eq!(kernel.operation.state, operation.state);
        assert!(!kernel.operation.durable);
        let fact = state
            .core_receipt_for(&original.plan.transaction_id, original.generation)
            .unwrap();
        assert_eq!(fact.core_state, Some("committed"));
        assert_eq!(fact.configuration_durable, Some(false));
        assert_eq!(
            fact.persistence_mode.as_deref(),
            Some("exact_configuration_file")
        );
        assert!(state
            .core_receipt_for(&retry.plan.transaction_id, retry.generation)
            .is_none());
        assert!(
            !state.host.has_in_flight(),
            "blocked NoOp cannot reserve host execution"
        );
    }
}

// R13: exercise the real K/D settlement and original native retirement observer.
// These are synthetic authenticated RPC receipts, not native Close evidence.
fn listener_retirement_receipt(
    pending: &PendingOperation,
    retirement: &str,
) -> daemon::RuntimeConfigOperation {
    let mut operation = committed_ts_receipt(pending);
    operation.persistence_mode = "exact_configuration_file".into();
    operation.retirement_state = retirement.into();
    if retirement == "UNKNOWN" {
        operation.errors.push(daemon::RuntimePlanError {
            code: "LISTENER_RETIREMENT_FAILED".into(),
            effective_path: "inbounds".into(),
            ..Default::default()
        });
    }
    operation
}

fn native_retirement_status(
    operation: daemon::RuntimeConfigOperation,
) -> daemon::RuntimeConfigStatus {
    daemon::RuntimeConfigStatus {
        contract_version: 1,
        active: operation.active.clone(),
        lookup_state: daemon::RuntimeLookupState::Found as i32,
        control_revision: operation.control_revision,
        operation: Some(operation),
        ..Default::default()
    }
}

fn assert_original_native_debt(result: &RuntimeApplyResult, pending: &PendingOperation) {
    assert!(!result.ok);
    assert!(result.pending_apply);
    let wire = serde_json::to_value(result).unwrap();
    assert_eq!(
        wire["nativeRetirements"],
        json!([{
            "transactionId": pending.plan.transaction_id,
            "runtimeGeneration": pending.generation,
            "selectionIntentGeneration": pending.intent,
            "retirementState": "UNKNOWN",
            "reason": {"code": "LISTENER_RETIREMENT_FAILED", "path": "inbounds"}
        }])
    );
}

#[test]
fn cached_kernel_receipt_retains_native_unknown_without_undoing_durable_commit() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
    let state = RuntimeConfigApplyState {
        kernel: Some(RuntimeKernelReceipt {
            generation: pending.generation,
            intent: pending.intent,
            publication: RuntimeReceiptPublication::Current,
            operation: listener_retirement_receipt(&pending, "UNKNOWN"),
        }),
        ..Default::default()
    };
    let result = state
        .core_receipt_for(&pending.plan.transaction_id, pending.generation)
        .unwrap();
    assert_original_native_debt(&result, &pending);
    assert_eq!(result.status, "nativeCleanupUnknown");
    assert_eq!(result.core_state, Some("committed"));
    assert_eq!(result.configuration_durable, Some(true));
    assert_eq!(
        result.transaction_id.as_deref(),
        Some(pending.plan.transaction_id.as_str())
    );
    assert_eq!(result.selection_intent_generation, Some(pending.intent));
    assert_eq!(result.retirement_state.as_deref(), Some("UNKNOWN"));
    assert_eq!(
        result.persistence_mode.as_deref(),
        Some("exact_configuration_file")
    );
}

#[tokio::test]
async fn unallocated_network_canary_port_skips_the_probe_without_restart() {
    let (runtime, _dir, _) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut running = runnable_config_fixture();
    running["clashApiSecret"] = json!("native-retirement-test");
    running["proxyMode"] = json!("global");
    running["proxyModeType"] = json!("manual");
    runtime.config.save_full(&running).unwrap();
    let running = runtime.config.current().unwrap();
    let pending = ts_pending_raw_fixture(&runtime, running.clone());
    let (rpc, server) = native_retirement_rpc_peer(
        &runtime,
        &pending,
        daemon::RuntimeConfigOperation {
            active: pending.plan.expected.clone(),
            control_revision: pending.plan.expected_control_revision,
            ..Default::default()
        },
    )
    .await;
    // This paired policy reserves no UDP port, the same state as a failed allocation.
    assert_eq!(pending.pairing.client_impact_policy_version, 0);
    assert_eq!(pending.deps.network_canary_port, None);
    *rpc.selected_group_member.lock().unwrap() = Some("direct".into());
    *rpc.rejected_apply_transactions.lock().unwrap() = Some(Vec::new());
    *runtime.current_config.write().unwrap() = Some(running.clone());
    *runtime.startup_snapshot.write().unwrap() = Some(running.clone());
    *runtime.switch_snapshot.write().unwrap() = Some(Default::default());

    let profile = |enabled, criteria| {
        json!({
            "id": "office", "name": "Office", "enabled": enabled, "match": criteria
        })
    };
    for (previously_disabled, enabled, criteria) in [
        (false, false, json!({"ssids":["Office"]})),
        (false, true, json!({"ssids":[]})),
        (false, true, json!({"searchDomains":["office.example"]})),
        (false, true, json!({"ssids":["Office"]})),
        (true, true, json!({"ssids":["Office"]})),
    ] {
        let mut previous = running.clone();
        if previously_disabled {
            previous["networkProfiles"] = json!([profile(false, json!({"ssids":["Office"]}))]);
        }
        *runtime.current_config.write().unwrap() = Some(previous);
        let mut candidate = running.clone();
        candidate["networkProfiles"] = json!([profile(enabled, criteria)]);
        match runtime
            .prepare_runtime_candidate(
                candidate,
                None,
                None,
                false,
                true,
                true,
                RuleSourceRecovery::Disabled,
            )
            .await
        {
            Ok((_, prepared)) => assert!(prepared.network_canary.is_none()),
            Err(result) => panic!(
                "a missing probe port must not block planning: {}",
                result.status
            ),
        }
    }
    server.abort();
}

#[tokio::test]
async fn ios_preflights_only_route_targets_that_can_reach_the_core() {
    let (runtime, _dir) = crate::runtime::proxy::tests::test_runtime_on(Platform::Ios);
    crate::runtime::geo_seed::seed_builtin_rule_sets_into(
        runtime.config.dir(),
        "test startup",
        &Default::default(),
    );
    let mut running = runnable_config_fixture();
    running["clashApiSecret"] = json!("native-retirement-test");
    running["proxyMode"] = json!("smart");
    runtime.config.save_full(&running).unwrap();
    let running = runtime.config.current().unwrap();
    let mut pending = ts_pending_raw_fixture(&runtime, running.clone());
    pending.deps.platform = "ios".into();
    pending.generated = polaris_config_engine::builder::generate_sing_box_config(
        &pending.typed,
        &BTreeMap::new(),
        &pending.deps,
    )
    .unwrap();
    let (rpc, server) = native_retirement_rpc_peer(
        &runtime,
        &pending,
        daemon::RuntimeConfigOperation {
            active: pending.plan.expected.clone(),
            control_revision: pending.plan.expected_control_revision,
            ..Default::default()
        },
    )
    .await;
    *rpc.selected_group_member.lock().unwrap() = Some("direct".into());
    *rpc.rejected_apply_transactions.lock().unwrap() = Some(Vec::new());
    *runtime.current_config.write().unwrap() = Some(running.clone());
    *runtime.startup_snapshot.write().unwrap() = Some(running.clone());
    *runtime.switch_snapshot.write().unwrap() = Some(Default::default());

    for (combine, rejected) in [("and", false), ("or", true)] {
        let mut candidate = running.clone();
        candidate["trafficRules"] = json!([{
            "id":"process", "enabled":true, "type":"processName", "values":["example"],
            "action":"proxy", "targetServerId":"missing", "combineMode":combine,
            "conditions":[{"type":"processName","values":["example"]},
                          {"type":"domain","values":["example.org"]}]
        }]);
        let result = runtime
            .prepare_runtime_candidate(
                candidate,
                None,
                None,
                false,
                true,
                true,
                RuleSourceRecovery::Disabled,
            )
            .await;
        match result {
            Ok(_) if !rejected => (),
            Err(result) if rejected => assert_eq!(result.reasons[0].code, "INVALID_ROUTE_TARGET"),
            Err(result) => panic!(
                "inert iOS rule failed preflight: {} {:?}",
                result.status, result.reasons
            ),
            Ok(_) => panic!("the remaining OR arm still needs its explicit target"),
        }
    }
    server.abort();
}

#[tokio::test]
async fn unrelated_hot_publication_preserves_the_running_network_canary() {
    use polaris_config_engine::singbox::RouteRule;

    let (runtime, _dir, _) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut raw = runnable_config_fixture();
    raw["clashApiSecret"] = json!("native-retirement-test");
    raw["networkProfiles"] = json!([
        {
            "id": "office-a", "name": "Office A", "enabled": true,
            "match": {"ssids": ["Office A"]}
        },
        {
            "id": "office-b", "name": "Office B", "enabled": true,
            "match": {"ssids": ["Office B"]}
        }
    ]);
    runtime.config.save_full(&raw).unwrap();
    let mut pending = ts_pending_raw_fixture(&runtime, raw.clone());
    let dns = tokio::net::UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
    pending.deps.network_canary_port = Some(dns.local_addr().unwrap().port());
    let dns_task = tokio::spawn(async move {
        let mut query = [0; 512];
        loop {
            let (len, source) = dns.recv_from(&mut query).await.unwrap();
            let (rcode, answers) = match query.get(12..15).filter(|_| len > 15) {
                Some(b"\x02p0") => (0, 1),
                Some(b"\x02p1") => (3, 0),
                _ => panic!("unexpected canary query"),
            };
            let mut reply = [0; 12];
            reply[..2].copy_from_slice(&query[..2]);
            reply[2] = 0x80;
            reply[3] = rcode;
            reply[7] = answers;
            dns.send_to(&reply, source).await.unwrap();
        }
    });
    let wait_for_matches = |(hit, hit_ssid): (&'static str, &'static str), miss: &'static str| {
        let runtime = Arc::clone(&runtime);
        async move {
            tokio::time::timeout(Duration::from_secs(2), async {
                while runtime.network_canary.matched(hit, &[hit_ssid.into()]) != Some(true)
                    || runtime.network_canary.matched(miss, &["Office B".into()]) != Some(false)
                {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
        }
    };
    let generate = |pending: &PendingOperation| {
        generate_running_candidate(
            &pending.typed,
            &pending.deps,
            &BTreeMap::new(),
            &pending.generated,
            None,
        )
        .unwrap()
    };
    let outcome = generate(&pending);
    pending.generated = outcome.config;
    pending.network_canary = outcome.network_canary;
    let (rpc, rpc_task) = native_retirement_rpc_peer(
        &runtime,
        &pending,
        daemon::RuntimeConfigOperation {
            active: pending.plan.expected.clone(),
            control_revision: pending.plan.expected_control_revision,
            ..Default::default()
        },
    )
    .await;
    runtime
        .runtime_config_baseline
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .observed_active = pending.plan.expected.clone();
    *runtime.current_config.write().unwrap() = Some(raw);

    runtime.arm_network_canary(pending.generation, pending.network_canary.clone());
    wait_for_matches(("office-a", "Office A"), "office-b").await;
    pending
        .generated
        .route
        .as_mut()
        .unwrap()
        .rules
        .push(RouteRule {
            domain: Some(vec!["unrelated.example".into()]),
            action: Some("reject".into()),
            ..Default::default()
        });
    pending.generated.dns.as_mut().unwrap().strategy = Some("prefer_ipv6".into());
    pending.plan.candidate_digest =
        polaris_updater::sha256_hex(&serde_json::to_vec(&pending.generated).unwrap());
    let receipt = listener_retirement_receipt(&pending, "DRAINED");
    let active = receipt.active.clone();
    let result = runtime.settle_runtime_operation(&pending, receipt).await;
    assert_eq!(result.status, "hotApplied");
    assert_eq!(
        runtime
            .network_canary
            .matched("office-a", &["Office A".into()]),
        Some(true)
    );
    assert_eq!(
        runtime
            .network_canary
            .matched("office-b", &["Office B".into()]),
        Some(false)
    );

    // Reusing the same scene ID, query name and port with a new SSID clears
    // the previous observation.
    pending.candidate["networkProfiles"][0]["match"]["ssids"] = json!(["New Office A"]);
    pending.typed = UserConfig::deserialize(&pending.candidate).unwrap();
    let changed = generate(&pending);
    pending.generated = changed.config;
    pending.network_canary = changed.network_canary;
    pending.plan.transaction_id = "update-network-profile".into();
    pending.plan.expected = active;
    pending.plan.expected_control_revision = 8;
    pending.plan.candidate_digest =
        polaris_updater::sha256_hex(&serde_json::to_vec(&pending.generated).unwrap());
    let mut receipt = listener_retirement_receipt(&pending, "DRAINED");
    receipt.control_revision = 9;
    let active = receipt.active.clone();
    let result = runtime.settle_runtime_operation(&pending, receipt).await;
    assert_eq!(result.status, "hotApplied");
    assert_eq!(
        runtime
            .network_canary
            .matched("office-a", &["New Office A".into()]),
        None
    );
    wait_for_matches(("office-a", "New Office A"), "office-b").await;

    // A/B -> B/C leaves the emitted graph byte-identical but changes which
    // locally saved IDs are observed by p0 and p1.
    let running = pending.candidate.clone();
    pending.candidate["networkProfiles"][0]["id"] = json!("office-b");
    pending.candidate["networkProfiles"][1]["id"] = json!("office-c");
    pending.typed = UserConfig::deserialize(&pending.candidate).unwrap();
    let renamed = generate(&pending);
    assert_eq!(
        serde_json::to_vec(&pending.generated).unwrap(),
        serde_json::to_vec(&renamed.config).unwrap()
    );
    pending.generated = renamed.config;
    pending.network_canary = renamed.network_canary;
    runtime.config.save_full(&pending.candidate).unwrap();
    pending.desired = runtime.config.current().unwrap();
    pending.plan.no_op = true;
    pending.plan.expected = active.clone();
    pending.plan.expected_control_revision = 9;
    pending.plan.expires_at_unix_milli = i64::MAX;
    pending.host_plan = Some(
        runtime
            .prepare_runtime_host_effects(
                &pending.candidate,
                &running,
                pending.generation,
                pending.intent,
                false,
            )
            .unwrap_or_else(|result| {
                panic!("could not prepare the NoOp host plan: {}", result.status)
            }),
    );
    {
        let mut caps = rpc.capabilities.lock().unwrap();
        caps.active = active;
        caps.control_revision = 9;
    }
    let client = runtime
        .runtime_management_client(pending.generation)
        .await
        .unwrap();
    let result = runtime
        .execute_runtime_host_only(&client, pending, None)
        .await;
    assert_eq!(result.status, "hotApplied");
    assert_eq!(result.core_state, Some("unchanged"));
    assert_eq!(
        runtime
            .network_canary
            .matched("office-a", &["Office A".into()]),
        None
    );
    assert_eq!(
        runtime
            .network_canary
            .matched("office-b", &["Office B".into()]),
        None
    );
    wait_for_matches(("office-b", "New Office A"), "office-c").await;
    assert_eq!(rpc.mutations.load(Ordering::SeqCst), 0);
    runtime.disarm_network_canary();
    dns_task.abort();
    rpc_task.abort();
}

#[tokio::test]
async fn real_settlement_preserves_native_unknown_with_empty_scope_and_no_host_work() {
    let (runtime, _dir, calls) = crate::runtime::proxy::tests::test_runtime_recording();
    runtime
        .config
        .save_full(&runnable_config_fixture())
        .unwrap();
    let pending = ts_pending_raw_fixture(&runtime, runtime.config.current().unwrap());
    runtime.capture_runtime_config_baseline(
        pending.generation,
        pending.deps.clone(),
        pending.generated.clone(),
        pending.typed.clone(),
        pending.pairing.clone(),
    );
    *runtime.current_config.write().unwrap() = Some(pending.desired.clone());
    assert!(pending.deletion_scope.is_empty());
    assert!(pending.host_plan.is_none());
    *runtime.startup_snapshot.write().unwrap() = Some(pending.desired.clone());
    runtime.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
    let result = runtime
        .settle_runtime_operation(&pending, listener_retirement_receipt(&pending, "UNKNOWN"))
        .await;
    let result = runtime.remember_runtime_result(result);
    assert_original_native_debt(&result, &pending);
    assert!(
        !runtime.restart_deferred.load(Ordering::SeqCst),
        "native cleanup alone is not an unapplied desired-state change"
    );
    assert_eq!(result.status, "nativeCleanupUnknown");
    assert_eq!(result.core_state, Some("committed"));
    assert_eq!(result.configuration_durable, Some(true));
    assert_eq!(
        runtime.current_config_snapshot(),
        Some(pending.candidate.clone())
    );
    assert!(result.host_effects.is_empty());
    let state = runtime.runtime_config_apply.lock().unwrap();
    assert!(
        state.pending.is_none(),
        "native cleanup does not invent a D persistence debt"
    );
    assert!(!state.host.has_in_flight());
    assert_eq!(state.native_retirements.len(), 1);
    assert_original_native_debt(
        &state
            .core_receipt_for(&pending.plan.transaction_id, pending.generation)
            .unwrap(),
        &pending,
    );
    drop(state);
    let summary = runtime.pending_changes();
    assert!(summary.added.is_empty() && summary.modified.is_empty() && summary.removed.is_empty());
    assert!(summary.pending_apply);
    assert_eq!(
        serde_json::to_value(summary).unwrap()["nativeRetirements"],
        serde_json::to_value(result).unwrap()["nativeRetirements"]
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn accepted_carrier_pending_remains_success_and_durability_keeps_its_own_truth() {
    for retirement in ["PENDING", "DRAINING"] {
        for durable in [true, false] {
            let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
            let mut pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
            pending.published = true;
            let mut operation = listener_retirement_receipt(&pending, retirement);
            operation.durable = durable;
            if !durable {
                operation.state = daemon::RuntimeOperationState::CommittedDurabilityPending as i32;
            }
            let result = runtime.settle_runtime_operation(&pending, operation).await;
            assert_eq!(
                result.status,
                if durable {
                    "hotApplied"
                } else {
                    "hotDurabilityPending"
                }
            );
            assert!(result.ok);
            assert_eq!(result.core_state, Some("committed"));
            assert_eq!(result.configuration_durable, Some(durable));
            assert_eq!(result.retirement_state.as_deref(), Some(retirement));
            assert!(serde_json::to_value(result)
                .unwrap()
                .get("nativeRetirements")
                .is_none_or(|v| v.as_array().unwrap().is_empty()));
            let state = runtime.runtime_config_apply.lock().unwrap();
            assert_eq!(state.pending.is_some(), !durable);
            assert_eq!(
                state.native_retirements.len(),
                1,
                "empty deletion scope still retains the original observer"
            );
        }
    }
}

#[test]
fn original_retirement_refresh_rejects_each_mismatched_receipt_axis() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
    let original_operation = listener_retirement_receipt(&pending, "PENDING");
    for change in 0..20 {
        let mut state = RuntimeConfigApplyState::default();
        assert!(state.observe_native_retirement(&pending, &original_operation));
        let original = state.native_retirements[&pending.plan.transaction_id].clone();
        let mut status = native_retirement_status(listener_retirement_receipt(&pending, "UNKNOWN"));
        match change {
            0 => status.contract_version = 2,
            1 => status.lookup_state = daemon::RuntimeLookupState::UnknownOrExpired as i32,
            2 => status.operation = None,
            3 => status.active.as_mut().unwrap().incarnation = "replacement".into(),
            _ => {
                let operation = status.operation.as_mut().unwrap();
                match change {
                    4 => operation.contract_version = 2,
                    5 => operation.transaction_id = "host-B-or-new-D".into(),
                    6 => operation.candidate_digest = "other-candidate".into(),
                    7 => operation.impact_digest = "other-impact".into(),
                    8 => operation.before.as_mut().unwrap().incarnation = "other-before".into(),
                    9 => operation.before.as_mut().unwrap().applied_revision += 1,
                    10 => {
                        operation.before.as_mut().unwrap().effective_digest = "other-before".into()
                    }
                    11 => operation.before = None,
                    12 => operation.active.as_mut().unwrap().incarnation = "other-active".into(),
                    13 => operation.active.as_mut().unwrap().applied_revision += 1,
                    14 => {
                        operation.active.as_mut().unwrap().effective_digest = "other-active".into()
                    }
                    15 => operation.active = None,
                    16 => operation.control_revision += 1,
                    17 => operation.state = daemon::RuntimeOperationState::RejectedUnapplied as i32,
                    18 => operation.durable = false,
                    _ => operation.retirement_state = "FUTURE_STATE".into(),
                }
            }
        }
        assert!(
            state
                .refresh_native_retirement(&original, &status)
                .is_none(),
            "axis {change}"
        );
        assert_eq!(
            state.native_retirements[&pending.plan.transaction_id]
                .receipt
                .operation
                .retirement_state,
            "PENDING",
            "axis {change}"
        );
    }
    for change in 0..3 {
        let mut state = RuntimeConfigApplyState::default();
        state.observe_native_retirement(&pending, &original_operation);
        let mut borrowed = state.native_retirements[&pending.plan.transaction_id].clone();
        match change {
            0 => borrowed.receipt.generation += 1,
            1 => borrowed.receipt.intent += 1,
            _ => borrowed.pairing.implementation_manifest_digest = "b".repeat(64),
        }
        assert!(state
            .refresh_native_retirement(
                &borrowed,
                &native_retirement_status(listener_retirement_receipt(&pending, "UNKNOWN"))
            )
            .is_none());
    }
}

#[test]
fn original_refresh_keeps_first_unknown_and_does_not_borrow_successor_kernel_owner() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
    let mut state = RuntimeConfigApplyState::default();
    state.observe_native_retirement(&pending, &listener_retirement_receipt(&pending, "PENDING"));
    let original = state.native_retirements[&pending.plan.transaction_id].clone();
    let mut successor = listener_retirement_receipt(&pending, "DRAINED");
    successor.transaction_id = "later-core-owner".into();
    successor.active.as_mut().unwrap().applied_revision += 1;
    state.kernel = Some(RuntimeKernelReceipt {
        generation: pending.generation,
        intent: pending.intent + 1,
        publication: RuntimeReceiptPublication::Current,
        operation: successor.clone(),
    });
    let mut status = native_retirement_status(listener_retirement_receipt(&pending, "UNKNOWN"));
    status.active = successor.active.clone();
    let result = state.refresh_native_retirement(&original, &status).unwrap();
    assert_original_native_debt(&result, &pending);
    assert_eq!(state.kernel.as_ref().unwrap().operation, successor);
    let first = state.native_retirements[&pending.plan.transaction_id]
        .receipt
        .operation
        .clone();
    for retirement in ["DRAINED", "PENDING", "UNKNOWN"] {
        let mut status =
            native_retirement_status(listener_retirement_receipt(&pending, retirement));
        status.operation.as_mut().unwrap().errors.clear();
        assert_original_native_debt(
            &state.refresh_native_retirement(&original, &status).unwrap(),
            &pending,
        );
        assert_eq!(
            state.native_retirements[&pending.plan.transaction_id]
                .receipt
                .operation,
            first
        );
    }
}

#[tokio::test]
async fn stale_verified_commit_still_observes_native_failure_without_publishing_over_new_intent() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
    let newer = json!({"newerRunningOwner": true});
    *runtime.current_config.write().unwrap() = Some(newer.clone());
    runtime.selector_reconcile.register_intent();
    let result = runtime
        .settle_runtime_operation(&pending, listener_retirement_receipt(&pending, "UNKNOWN"))
        .await;
    assert_eq!(runtime.current_config_snapshot(), Some(newer));
    let remembered = runtime.remember_runtime_result(result);
    assert_original_native_debt(&remembered, &pending);
    assert_eq!(remembered.status, "conflict");
    assert_eq!(
        runtime
            .runtime_config_apply
            .lock()
            .unwrap()
            .native_retirements[&pending.plan.transaction_id]
            .receipt
            .intent,
        pending.intent
    );
}

#[tokio::test]
async fn native_unknown_survives_same_generation_baseline_recapture_until_teardown() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
    pending.published = true;
    *runtime.startup_snapshot.write().unwrap() = Some(pending.desired.clone());
    runtime
        .settle_runtime_operation(&pending, listener_retirement_receipt(&pending, "UNKNOWN"))
        .await;
    runtime.capture_runtime_config_baseline(
        pending.generation,
        pending.deps.clone(),
        pending.generated.clone(),
        pending.typed.clone(),
        pending.pairing.clone(),
    );
    assert!(runtime.native_retirement_pending());
    assert_eq!(
        runtime
            .runtime_config_apply
            .lock()
            .unwrap()
            .native_retirements
            .len(),
        1
    );
    // Lifecycle claims/bump happen before native stop; a still-running old
    // process has not released its FD merely because the gate value changed.
    runtime.gate.bump_generation();
    assert!(runtime.core_running());
    assert!(runtime.native_retirement_pending());
    assert!(runtime.pending_changes().pending_apply);
    // This lifecycle fixture has no RPC peer; fail closed before connecting to
    // the generated management port and still expose the retained native debt.
    runtime
        .runtime_config_baseline
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .management = None;
    let result = runtime
        .runtime_apply_status(pending.plan.transaction_id.clone())
        .await;
    assert_original_native_debt(&result, &pending);
    let newer_generation = runtime.gate.generation();
    runtime.capture_runtime_config_baseline(
        newer_generation,
        pending.deps.clone(),
        pending.generated.clone(),
        pending.typed.clone(),
        pending.pairing.clone(),
    );
    assert!(
        runtime.native_retirement_pending(),
        "recapture cannot certify old native teardown"
    );
    assert_eq!(
        runtime.native_retirement_debts()[0].runtime_generation,
        pending.generation
    );
    // This is the production baseline teardown invoked after actual process stop;
    // the synthetic fixture makes no claim about an OS/native stop having run.
    runtime.clear_runtime_config_baseline();
    assert!(!runtime.native_retirement_pending());
    assert!(runtime
        .runtime_config_apply
        .lock()
        .unwrap()
        .native_retirements
        .is_empty());
    runtime.gate.bump_generation();
    runtime
        .settle_runtime_operation(&pending, listener_retirement_receipt(&pending, "UNKNOWN"))
        .await;
    assert!(
        runtime
            .runtime_config_apply
            .lock()
            .unwrap()
            .native_retirements
            .is_empty(),
        "old-generation callbacks cannot resurrect retired debt"
    );
}

type ProbeGraphCalls = Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>;
type ProbeSelectCallback = Arc<std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>>;
type RuntimeRpcReplyHold = Arc<
    std::sync::Mutex<
        Option<(
            tokio::sync::oneshot::Sender<()>,
            tokio::sync::oneshot::Receiver<()>,
        )>,
    >,
>;

#[derive(Clone)]
struct NativeRetirementRpcFixture {
    capabilities: Arc<std::sync::Mutex<daemon::RuntimeCapabilities>>,
    status: Arc<std::sync::Mutex<daemon::RuntimeConfigStatus>>,
    requests: Arc<std::sync::Mutex<Vec<daemon::RuntimeConfigStatusRequest>>>,
    status_hold: RuntimeRpcReplyHold,
    probe_selection: Arc<std::sync::atomic::AtomicBool>,
    probe_select_first_unavailable: Arc<std::sync::atomic::AtomicBool>,
    probe_select_calls: ProbeGraphCalls,
    on_probe_select: ProbeSelectCallback,
    probe_select_hold: RuntimeRpcReplyHold,
    selected_group_member: Arc<std::sync::Mutex<Option<String>>>,
    capability_reads: Arc<std::sync::atomic::AtomicUsize>,
    mutations: Arc<std::sync::atomic::AtomicUsize>,
    acknowledgement_response: Arc<std::sync::Mutex<Option<daemon::RuntimeConfigOperation>>>,
    acknowledgements: Arc<std::sync::Mutex<Vec<daemon::RuntimePersistenceAcknowledgementRequest>>>,
    apply_response: Arc<std::sync::Mutex<Option<daemon::RuntimeConfigOperation>>>,
    rejected_apply_transactions: Arc<std::sync::Mutex<Option<Vec<String>>>>,
    exhausted_apply_hold: RuntimeRpcReplyHold,
    // RPC errors answered, in order, before the normal Plan reply.
    failed_plans: Arc<std::sync::Mutex<Vec<polaris_singbox_grpc::tonic::Code>>>,
    failed_plan_reply: Arc<std::sync::Mutex<Option<daemon::RuntimeConfigPlan>>>,
    graph_on_failed_plan: Arc<std::sync::Mutex<Option<(daemon::RuntimeIdentity, u64)>>>,
    scoped_exit_requests: Arc<std::sync::Mutex<Vec<daemon::SetTailscaleScopedExitRequest>>>,
    scoped_exit_error: Arc<std::sync::Mutex<Option<polaris_singbox_grpc::tonic::Code>>>,
    scoped_exit_hold: RuntimeRpcReplyHold,
}

#[derive(Clone)]
struct ProbeSelectorPeer {
    runtime: daemon::runtime_config_service_server::RuntimeConfigServiceServer<
        NativeRetirementRpcFixture,
    >,
    fixture: NativeRetirementRpcFixture,
}

struct ProbeGroupReadback(String);

impl polaris_singbox_grpc::tonic::server::ServerStreamingService<()> for ProbeGroupReadback {
    type Response = daemon::Groups;
    type ResponseStream = futures::stream::Iter<
        std::array::IntoIter<Result<Self::Response, polaris_singbox_grpc::tonic::Status>, 1>,
    >;
    type Future = std::future::Ready<
        Result<
            polaris_singbox_grpc::tonic::Response<Self::ResponseStream>,
            polaris_singbox_grpc::tonic::Status,
        >,
    >;

    fn call(&mut self, _: polaris_singbox_grpc::tonic::Request<()>) -> Self::Future {
        let groups = daemon::Groups {
            group: vec![group("proxy-selector", &self.0, &[&self.0])],
        };
        std::future::ready(Ok(polaris_singbox_grpc::tonic::Response::new(
            futures::stream::iter([Ok(groups)]),
        )))
    }
}

impl
    polaris_singbox_grpc::tonic::codegen::Service<
        polaris_singbox_grpc::tonic::codegen::http::Request<
            polaris_singbox_grpc::tonic::body::Body,
        >,
    > for ProbeSelectorPeer
{
    type Response = polaris_singbox_grpc::tonic::codegen::http::Response<
        polaris_singbox_grpc::tonic::body::Body,
    >;
    type Error = std::convert::Infallible;
    type Future = polaris_singbox_grpc::tonic::codegen::BoxFuture<Self::Response, Self::Error>;

    fn poll_ready(
        &mut self,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn call(
        &mut self,
        request: polaris_singbox_grpc::tonic::codegen::http::Request<
            polaris_singbox_grpc::tonic::body::Body,
        >,
    ) -> Self::Future {
        use polaris_singbox_grpc::tonic::{self, Status};
        if request
            .uri()
            .path()
            .starts_with("/daemon.RuntimeConfigService/")
        {
            return self.runtime.call(request);
        }
        assert_eq!(
            request.headers().get("authorization").unwrap(),
            "Bearer native-retirement-test"
        );
        let path = request.uri().path();
        let graph = request
            .headers()
            .get("x-polaris-probe-graph")
            .map(|value| value.to_str().unwrap().to_owned());
        self.fixture
            .probe_select_calls
            .lock()
            .unwrap()
            .push((path.into(), graph));
        let selected = self.fixture.selected_group_member.lock().unwrap().clone();
        if let Some(selected) = selected {
            if path == "/daemon.StartedService/SubscribeGroups" {
                return Box::pin(async move {
                    let mut grpc = tonic::server::Grpc::new(tonic_prost::ProstCodec::default());
                    Ok(grpc
                        .server_streaming(ProbeGroupReadback(selected), request)
                        .await)
                });
            }
            if path == "/daemon.StartedService/SelectOutbound" {
                return Box::pin(async {
                    let mut response = Status::new(tonic::Code::Ok, "").into_http();
                    *response.body_mut() =
                        tonic::body::Body::new(reqwest::Body::from(vec![0u8; 5]));
                    Ok(response)
                });
            }
        }
        let (status, hold) = if path == "/daemon.StartedService/SelectOutbound" {
            let callback = self.fixture.on_probe_select.lock().unwrap().take();
            if let Some(callback) = callback {
                callback();
            }
            let status = if self
                .fixture
                .probe_select_first_unavailable
                .swap(false, Ordering::SeqCst)
            {
                Status::unavailable("selector result unknown")
            } else {
                Status::failed_precondition("active graph changed before write")
            };
            (
                status,
                self.fixture.probe_select_hold.lock().unwrap().take(),
            )
        } else {
            (Status::unimplemented("no readback"), None)
        };
        Box::pin(async move {
            if let Some((entered, release)) = hold {
                entered.send(()).unwrap();
                release.await.unwrap();
            }
            Ok(status.into_http())
        })
    }
}

impl NativeRetirementRpcFixture {
    fn forbidden(&self) -> polaris_singbox_grpc::tonic::Status {
        self.mutations.fetch_add(1, Ordering::SeqCst);
        polaris_singbox_grpc::tonic::Status::failed_precondition(
            "native retirement observation cannot mutate Core or acknowledge persistence",
        )
    }
}

#[polaris_singbox_grpc::tonic::async_trait]
impl daemon::runtime_config_service_server::RuntimeConfigService for NativeRetirementRpcFixture {
    async fn set_tailscale_scoped_exit(
        &self,
        request: polaris_singbox_grpc::tonic::Request<daemon::SetTailscaleScopedExitRequest>,
    ) -> Result<polaris_singbox_grpc::tonic::Response<()>, polaris_singbox_grpc::tonic::Status>
    {
        assert_eq!(
            request.metadata().get("authorization").unwrap(),
            "Bearer native-retirement-test"
        );
        self.scoped_exit_requests
            .lock()
            .unwrap()
            .push(request.into_inner());
        let hold = self.scoped_exit_hold.lock().unwrap().take();
        if let Some((entered, release)) = hold {
            entered.send(()).unwrap();
            release.await.unwrap();
        }
        if let Some(code) = *self.scoped_exit_error.lock().unwrap() {
            return Err(polaris_singbox_grpc::tonic::Status::new(
                code,
                "scoped route operation failed",
            ));
        }
        Ok(polaris_singbox_grpc::tonic::Response::new(()))
    }

    async fn lookup_public_dns(
        &self,
        _: polaris_singbox_grpc::tonic::Request<daemon::LookupPublicDnsRequest>,
    ) -> Result<
        polaris_singbox_grpc::tonic::Response<daemon::LookupPublicDnsResponse>,
        polaris_singbox_grpc::tonic::Status,
    > {
        Err(polaris_singbox_grpc::tonic::Status::unimplemented(
            "public DNS lookup",
        ))
    }

    async fn authorize_pool_probe(
        &self,
        _: polaris_singbox_grpc::tonic::Request<daemon::AuthorizePoolProbeRequest>,
    ) -> Result<
        polaris_singbox_grpc::tonic::Response<daemon::AuthorizePoolProbeResponse>,
        polaris_singbox_grpc::tonic::Status,
    > {
        Err(polaris_singbox_grpc::tonic::Status::unimplemented(
            "pool probe ticket",
        ))
    }

    async fn probe_exit_ip(
        &self,
        _: polaris_singbox_grpc::tonic::Request<daemon::ProbeExitIpRequest>,
    ) -> Result<
        polaris_singbox_grpc::tonic::Response<daemon::ProbeExitIpResponse>,
        polaris_singbox_grpc::tonic::Status,
    > {
        Err(polaris_singbox_grpc::tonic::Status::unimplemented(
            "exit IP probe",
        ))
    }

    async fn get_runtime_capabilities(
        &self,
        _: polaris_singbox_grpc::tonic::Request<()>,
    ) -> Result<
        polaris_singbox_grpc::tonic::Response<daemon::RuntimeCapabilities>,
        polaris_singbox_grpc::tonic::Status,
    > {
        self.capability_reads.fetch_add(1, Ordering::SeqCst);
        Ok(polaris_singbox_grpc::tonic::Response::new(
            self.capabilities.lock().unwrap().clone(),
        ))
    }
    async fn plan_runtime_config(
        &self,
        request: polaris_singbox_grpc::tonic::Request<daemon::PlanRuntimeConfigRequest>,
    ) -> Result<
        polaris_singbox_grpc::tonic::Response<daemon::RuntimeConfigPlan>,
        polaris_singbox_grpc::tonic::Status,
    > {
        let failed_reply = self.failed_plan_reply.lock().unwrap().take();
        let failure = failed_reply
            .is_none()
            .then(|| {
                let mut failures = self.failed_plans.lock().unwrap();
                (!failures.is_empty()).then(|| failures.remove(0))
            })
            .flatten();
        if failed_reply.is_some() || failure.is_some() {
            if let Some((active, control_revision)) =
                self.graph_on_failed_plan.lock().unwrap().take()
            {
                let mut caps = self.capabilities.lock().unwrap();
                caps.active = Some(active);
                caps.control_revision = control_revision;
            }
        }
        if let Some(mut reply) = failed_reply {
            reply.expected = request.get_ref().expected.clone();
            reply.expected_control_revision = request.get_ref().expected_control_revision;
            return Ok(polaris_singbox_grpc::tonic::Response::new(reply));
        }
        if let Some(code) = failure {
            return Err(polaris_singbox_grpc::tonic::Status::new(
                code,
                "stale or stopped runtime",
            ));
        }
        if let Some(transactions) = self.rejected_apply_transactions.lock().unwrap().as_ref() {
            let next = transactions.len() + 1;
            let request = request.into_inner();
            let caps = self.capabilities.lock().unwrap();
            if request.expected != caps.active
                || request.expected_control_revision != caps.control_revision
            {
                return Err(polaris_singbox_grpc::tonic::Status::failed_precondition(
                    "stale or stopped runtime",
                ));
            }
            return Ok(polaris_singbox_grpc::tonic::Response::new(
                daemon::RuntimeConfigPlan {
                    contract_version: request.contract_version,
                    transaction_id: format!("transaction-{next}"),
                    plan_id: format!("plan-{next}"),
                    expected: request.expected,
                    expected_control_revision: request.expected_control_revision,
                    candidate_digest: polaris_updater::sha256_hex(
                        request.config_content.as_bytes(),
                    ),
                    impact_digest: "impact".into(),
                    applicable: true,
                    expires_at_unix_milli: i64::MAX,
                    ..Default::default()
                },
            ));
        }
        Err(self.forbidden())
    }
    async fn apply_runtime_config(
        &self,
        request: polaris_singbox_grpc::tonic::Request<daemon::ApplyRuntimeConfigRequest>,
    ) -> Result<
        polaris_singbox_grpc::tonic::Response<daemon::RuntimeConfigOperation>,
        polaris_singbox_grpc::tonic::Status,
    > {
        let rejection_count = self
            .rejected_apply_transactions
            .lock()
            .unwrap()
            .as_mut()
            .map(|transactions| {
                transactions.push(request.get_ref().transaction_id.clone());
                transactions.len()
            });
        if let Some(count) = rejection_count {
            if count == usize::from(RUNTIME_APPLY_REPLANS) + 1 {
                let hold = self.exhausted_apply_hold.lock().unwrap().take();
                if let Some((entered, release)) = hold {
                    entered.send(()).unwrap();
                    release.await.unwrap();
                }
            }
            let request = request.into_inner();
            return Ok(polaris_singbox_grpc::tonic::Response::new(
                daemon::RuntimeConfigOperation {
                    contract_version: request.contract_version,
                    transaction_id: request.transaction_id,
                    candidate_digest: request.candidate_digest,
                    impact_digest: request.accepted_impact_digest,
                    before: request.expected.clone(),
                    active: request.expected,
                    control_revision: request.expected_control_revision,
                    state: daemon::RuntimeOperationState::RejectedUnapplied as i32,
                    errors: vec![daemon::RuntimePlanError {
                        code: PLAN_PRECONDITION_CHANGED.into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ));
        }
        match self.apply_response.lock().unwrap().clone() {
            Some(response) => Ok(polaris_singbox_grpc::tonic::Response::new(response)),
            None => Err(self.forbidden()),
        }
    }
    async fn get_runtime_config_status(
        &self,
        request: polaris_singbox_grpc::tonic::Request<daemon::RuntimeConfigStatusRequest>,
    ) -> Result<
        polaris_singbox_grpc::tonic::Response<daemon::RuntimeConfigStatus>,
        polaris_singbox_grpc::tonic::Status,
    > {
        self.requests.lock().unwrap().push(request.into_inner());
        let mut reply =
            polaris_singbox_grpc::tonic::Response::new(self.status.lock().unwrap().clone());
        let hold = self.status_hold.lock().unwrap().take();
        if let Some((entered, release)) = hold {
            entered.send(()).unwrap();
            release.await.unwrap();
        }
        if self.probe_selection.load(Ordering::SeqCst) {
            reply
                .metadata_mut()
                .insert("x-polaris-probe-select-condition", "1".parse().unwrap());
        }
        Ok(reply)
    }
    async fn retry_runtime_persistence(
        &self,
        _: polaris_singbox_grpc::tonic::Request<daemon::RuntimePersistenceRetryRequest>,
    ) -> Result<
        polaris_singbox_grpc::tonic::Response<daemon::RuntimeConfigOperation>,
        polaris_singbox_grpc::tonic::Status,
    > {
        Err(self.forbidden())
    }
    async fn acknowledge_runtime_persistence(
        &self,
        request: polaris_singbox_grpc::tonic::Request<
            daemon::RuntimePersistenceAcknowledgementRequest,
        >,
    ) -> Result<
        polaris_singbox_grpc::tonic::Response<daemon::RuntimeConfigOperation>,
        polaris_singbox_grpc::tonic::Status,
    > {
        self.acknowledgements
            .lock()
            .unwrap()
            .push(request.into_inner());
        // An explicit static response is test data. Production retains all
        // durable-owner admission, identity construction and response checks.
        match self.acknowledgement_response.lock().unwrap().clone() {
            Some(response) => Ok(polaris_singbox_grpc::tonic::Response::new(response)),
            None => Err(self.forbidden()),
        }
    }
}

// Reuse the existing API-handoff tests' tonic peer pattern. Only an authenticated
// captured transport and synthetic status are supplied; no native runtime starts.
async fn native_retirement_rpc_peer(
    runtime: &Arc<ProxyRuntime>,
    pending: &PendingOperation,
    operation: daemon::RuntimeConfigOperation,
) -> (
    NativeRetirementRpcFixture,
    tokio::task::JoinHandle<Result<(), polaris_singbox_grpc::tonic::transport::Error>>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut capabilities = paired_capabilities();
    capabilities.active = operation.active.clone();
    capabilities.control_revision = operation.control_revision;
    assert!(runtime_pairing_matches(&pending.pairing, &capabilities));
    let fixture = NativeRetirementRpcFixture {
        capabilities: Arc::new(std::sync::Mutex::new(capabilities)),
        status: Arc::new(std::sync::Mutex::new(native_retirement_status(operation))),
        requests: Arc::default(),
        status_hold: Arc::default(),
        probe_selection: Arc::default(),
        probe_select_first_unavailable: Arc::default(),
        probe_select_calls: Arc::default(),
        on_probe_select: Arc::default(),
        probe_select_hold: Arc::default(),
        selected_group_member: Arc::default(),
        capability_reads: Arc::default(),
        mutations: Arc::default(),
        acknowledgement_response: Arc::default(),
        acknowledgements: Arc::default(),
        apply_response: Arc::default(),
        rejected_apply_transactions: Arc::default(),
        exhausted_apply_hold: Arc::default(),
        failed_plans: Arc::default(),
        failed_plan_reply: Arc::default(),
        graph_on_failed_plan: Arc::default(),
        scoped_exit_requests: Arc::default(),
        scoped_exit_error: Arc::default(),
        scoped_exit_hold: Arc::default(),
    };
    let incoming = futures::stream::unfold(listener, |listener| async move {
        let next = listener.accept().await.map(|(stream, _)| stream);
        Some((next, listener))
    });
    let service = ProbeSelectorPeer {
        runtime: daemon::runtime_config_service_server::RuntimeConfigServiceServer::new(
            fixture.clone(),
        ),
        fixture: fixture.clone(),
    };
    let server = tokio::spawn(async move {
        polaris_singbox_grpc::tonic::transport::Server::builder()
            .serve_with_incoming(service, incoming)
            .await
    });
    runtime.capture_runtime_config_baseline(
        pending.generation,
        pending.deps.clone(),
        pending.generated.clone(),
        pending.typed.clone(),
        pending.pairing.clone(),
    );
    runtime
        .runtime_config_baseline
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .management = Some(ApiEndpoint {
        host: "127.0.0.1".into(),
        port,
        secret: "native-retirement-test".into(),
    });
    let control = SingBoxApiClient::connect_captured(
        Endpoint::new("127.0.0.1", port),
        "native-retirement-test",
    )
    .await
    .unwrap();
    let observed = control.get_runtime_capabilities().await.unwrap();
    assert!(runtime_pairing_matches(&pending.pairing, &observed));
    assert!(control.captured_transport_live());
    runtime.bind_runtime_api_control(pending.generation, Arc::new(control));
    (fixture, server)
}

#[tokio::test]
async fn ios_capability_check_keeps_attested_route_after_subscription_reconcile() {
    use crate::runtime::node_fingerprints::measurement_table_json;
    use crate::runtime::proxy::prerequisite::{
        ios_measurement_http_proxy, read_ios_measurement_exit, ActionBinding,
        MainPrerequisiteError, NormalMainAction, ObservedIosTargets,
    };

    let (runtime, _dir, _) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut raw = runnable_config_fixture();
    raw["servers"] = json!([
        {"id":"active", "name":"Original", "protocol":"socks", "address":"active.invalid", "port":1080},
        {"id":"other", "name":"Other", "protocol":"socks", "address":"other.invalid", "port":1080},
    ]);
    raw["selectedServerId"] = json!("active");
    runtime.config.save_full(&raw).unwrap();
    let saved = runtime.config.current_snapshot().unwrap();
    let connections = measurement_table_json(&saved);
    let boot_digest = ObservedIosTargets::binding_digest(&connections).unwrap();
    let targets = BTreeMap::from([
        ("active".into(), "Original".into()),
        ("other".into(), "Other".into()),
    ]);
    let capture = |saved: &Value, previous: Option<&ObservedIosTargets>| {
        let current = measurement_table_json(saved);
        let exact = ObservedIosTargets::binding_digest(&current).unwrap() == boot_digest;
        ObservedIosTargets::for_saved(targets.clone(), exact, current, previous)
    };
    let pending = ts_pending_raw_fixture(&runtime, saved.as_ref().clone());
    // The fixture starts as an owned desktop Core. A reopened iOS host has
    // detached custody even while the original provider still answers RPCs.
    runtime.status.write().unwrap().running = false;
    let receipt = committed_ts_receipt(&pending);
    let active = receipt.active.clone().unwrap();
    let revision = receipt.control_revision;
    let (peer, server) = native_retirement_rpc_peer(&runtime, &pending, receipt).await;
    *peer.selected_group_member.lock().unwrap() = Some("Original".into());
    let client = runtime
        .runtime_management_client(pending.generation)
        .await
        .unwrap();
    let before_targets = ObservedIosTargets::for_saved(targets.clone(), true, connections, None);
    let before = read_ios_measurement_exit(
        &client,
        &active,
        revision,
        &before_targets.live,
        Some(false),
    )
    .await
    .unwrap();
    assert_eq!(before.as_deref(), Some("active"));
    let probe_port = 9228;
    assert_eq!(
        ios_measurement_http_proxy(before.as_deref(), probe_port)
            .unwrap()
            .port,
        probe_port
    );

    // Reconcile persists a different desired document without applying the graph.
    let (_, edit) = runtime
        .config
        .prepare_config_edit(|candidate| {
            candidate["servers"][1]["port"] = json!(1081);
            crate::runtime::config::Decision::Write(())
        })
        .unwrap();
    assert!(matches!(
        runtime
            .apply_hot_subscription_edit(&edit.unwrap(), false)
            .await
            .unwrap(),
        HotConfigEditOutcome::Saved {
            saved_offline: true,
            runtime_apply: None,
            ..
        }
    ));
    let latest = runtime.config.current_snapshot().unwrap();
    assert!(!Arc::ptr_eq(&saved, &latest));
    let after_targets = capture(&latest, Some(&before_targets));
    assert!(!after_targets.saved.contains_key("other"));
    let after =
        read_ios_measurement_exit(&client, &active, revision, &after_targets.live, Some(false))
            .await
            .unwrap();
    assert_eq!(
        ios_measurement_http_proxy(after.as_deref(), probe_port).map(|proxy| proxy.port),
        Ok(probe_port),
        "a saved-only reconcile cannot revoke a verified path",
    );
    let speed = |saved: &Value, targets: &ObservedIosTargets| {
        let mut binding = ActionBinding::new(
            NormalMainAction::ManualSpeedTest,
            "measure".into(),
            saved,
            vec![],
            None,
        )
        .unwrap()
        .current_ios_exit();
        binding.bind_ios_measurement_target(
            targets.saved_exit(after.as_deref()),
            &targets.saved,
            false,
        )
    };
    assert_eq!(speed(&latest, &after_targets), Ok(()));

    // After a host relaunch the provider is the only link to the original node.
    let mut refreshed = saved.as_ref().clone();
    refreshed["servers"][0]["updatedAt"] = json!("2026-12-21T09:52:00Z");
    let reopened = capture(&refreshed, None);
    assert_eq!(*reopened.saved, targets);
    assert_eq!(speed(&refreshed, &reopened), Ok(()));

    // A fresh host without a matching boot document can read the same live
    // path, but cannot attribute it to a saved node for speed testing.
    let unbound = capture(&latest, None);
    assert_eq!(unbound.live, after_targets.live);
    assert_eq!(
        speed(&latest, &unbound),
        Err(MainPrerequisiteError::TargetMissing)
    );

    // A refresh can keep an ID while changing its connection, or pick a new
    // desired selection. Neither makes those saved nodes the running exit.
    let mut updated = latest.as_ref().clone();
    updated["servers"][0]["address"] = json!("replacement.invalid");
    updated["selectedServerId"] = json!("other");
    runtime.config.save_full(&updated).unwrap();
    let changed = runtime.config.current_snapshot().unwrap();
    let changed_targets = capture(&changed, Some(&after_targets));
    assert_eq!(changed_targets.live, after_targets.live);
    assert_eq!(
        speed(&changed, &changed_targets),
        Err(MainPrerequisiteError::TargetMissing)
    );
    assert_eq!(runtime.gate.generation(), pending.generation);
    assert_eq!(peer.mutations.load(Ordering::SeqCst), 0);

    // Every pool round selects probe slots, and Core counts those selections in
    // the control revision. They change neither the graph nor the exit.
    peer.capabilities.lock().unwrap().control_revision = revision + 8;
    assert_eq!(
        read_ios_measurement_exit(&client, &active, revision, &after_targets.live, Some(false))
            .await,
        Ok(Some("active".into())),
        "probe-slot writes cannot revoke the adopted session",
    );
    peer.capabilities.lock().unwrap().control_revision = revision;

    // The adopted session has no App publication; its attested identity bounds a pool round.
    let pool = crate::runtime::proxy::ObservedPool {
        client: (*client).clone(),
        active: daemon::RuntimeIdentity {
            incarnation: "a".repeat(64),
            ..active.clone()
        },
        id_to_tag: after_targets.live.clone(),
    };
    peer.probe_selection.store(true, Ordering::SeqCst);
    {
        let mut status = peer.status.lock().unwrap();
        status.lookup_state = daemon::RuntimeLookupState::ActiveOnly as i32;
        status.active = Some(pool.active.clone());
    }
    let scope = crate::commands::speedtest::capture_observed_pool_graph(&pool)
        .await
        .unwrap();
    assert!(scope.can_select && scope.is_current().await);
    peer.status.lock().unwrap().control_revision = revision + 8;
    assert!(scope.is_current().await);
    peer.status
        .lock()
        .unwrap()
        .active
        .as_mut()
        .unwrap()
        .applied_revision += 1;
    assert!(
        !scope.is_current().await,
        "another graph ends the round instead of relabeling its samples",
    );
    assert!(
        crate::commands::speedtest::capture_observed_pool_graph(&pool)
            .await
            .is_none()
    );

    // A wrong group selection does not grant an HTTP path without attribution.
    *peer.selected_group_member.lock().unwrap() = Some("unattested".into());
    let unknown = read_ios_measurement_exit(
        &client,
        &active,
        revision,
        &changed_targets.live,
        Some(false),
    )
    .await
    .unwrap();
    assert_eq!(
        ios_measurement_http_proxy(unknown.as_deref(), probe_port),
        Err(MainPrerequisiteError::ReadyUnknown)
    );
    assert_eq!(
        read_ios_measurement_exit(
            &client,
            &active,
            revision + 1,
            &changed_targets.live,
            Some(false)
        )
        .await,
        Err(MainPrerequisiteError::ApiViewStale)
    );
    server.abort();
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn macos_scoped_exit_receipt_keeps_core_success_and_retries_noop() {
    use polaris_singbox_grpc::tonic::Code;

    let (runtime, _dir, _) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut direct = runnable_config_fixture();
    direct["proxyModeType"] = json!("tun");
    direct["dnsConfig"]["takeoverSystemDns"] = json!(false);
    runtime.config.save_full(&direct).unwrap();
    let mut pending = ts_pending_raw_fixture(&runtime, runtime.config.current().unwrap());
    let generation = pending.generation;
    let (peer, server) =
        native_retirement_rpc_peer(&runtime, &pending, committed_ts_receipt(&pending)).await;
    let port = runtime
        .runtime_config_baseline
        .read()
        .unwrap()
        .as_ref()
        .unwrap()
        .management
        .as_ref()
        .unwrap()
        .port;
    {
        let mut status = runtime.status.write().unwrap();
        status.clash_api_port = port;
        status.pid = 42;
        status.mixed_port = pending
            .generated
            .inbounds
            .iter()
            .find(|inbound| inbound.tag == MIXED_INBOUND_TAG)
            .and_then(|inbound| inbound.listen_port)
            .unwrap_or(0);
    }
    let scoped_snapshot = super::super::hot_switch::SwitchSnapshot {
        id_to_tag: BTreeMap::from([("ts".into(), "emitted-ts".into())]),
        ..Default::default()
    };
    *runtime.switch_snapshot.write().unwrap() = Some(scoped_snapshot.clone());
    let mut active = pending.candidate.clone();
    active["selectedServerId"] = json!("ts");
    active["servers"] = json!([{
        "id": "ts", "name": "ts", "protocol": "tailscale",
        "tailscaleSettings": {"reverseMesh": true, "exitNode": "100.64.0.77"}
    }]);
    // The active TUN is dual stack even when proxy domains only return IPv4.
    active["enableIPv6"] = json!(false);
    *runtime.current_config.write().unwrap() = Some(active.clone());
    runtime.core_via_helper.store(true, Ordering::SeqCst);
    *peer.scoped_exit_error.lock().unwrap() = Some(Code::FailedPrecondition);
    assert!(!runtime.reconcile_emitted_exit_route(generation).await);
    assert_eq!(runtime.mesh.legacy_exit_route_lookups(), 0);
    assert!(runtime.host_effect_pending());
    assert!(!runtime.reconcile_emitted_exit_route(generation + 1).await);
    assert!(runtime.scoped_exit_pending(generation));

    let mut graph = RuntimeApplyResult::status("hotApplied");
    graph.runtime_generation = Some(generation);
    graph.core_state = Some("committed");
    graph.configuration_durable = Some(true);
    let receipt = runtime.remember_runtime_result(graph);
    assert_eq!(receipt.status, "unconfirmed");
    assert_eq!(receipt.core_state, Some("committed"));
    assert_eq!(receipt.configuration_durable, Some(true));
    assert_eq!(receipt.reasons[0].code, "TAILSCALE_SCOPED_EXIT_UNCONFIRMED");
    assert_eq!(
        ProxyRuntime::runtime_result_outcome(&receipt),
        SwitchOutcome::Pending
    );

    // Once Core might own a route, even a later Unsupported reply cannot
    // authorize a second writer on the same generation.
    *peer.scoped_exit_error.lock().unwrap() = Some(Code::Unimplemented);
    assert!(!runtime.reconcile_emitted_exit_route(generation).await);
    assert_eq!(runtime.mesh.legacy_exit_route_lookups(), 0);

    *runtime.current_config.write().unwrap() = Some(pending.candidate.clone());
    *peer.scoped_exit_error.lock().unwrap() = None;
    pending.plan.no_op = true;
    pending.plan.expires_at_unix_milli = i64::MAX;
    {
        let caps = peer.capabilities.lock().unwrap();
        pending.plan.expected = caps.active.clone();
        pending.plan.expected_control_revision = caps.control_revision;
    }
    pending.host_plan = Some(
        runtime
            .prepare_runtime_host_effects(
                &pending.desired,
                &pending.candidate,
                generation,
                pending.intent,
                false,
            )
            .unwrap_or_else(|result| panic!("NoOp host plan: {}", result.status)),
    );
    let client = runtime.runtime_management_client(generation).await.unwrap();
    let result = runtime
        .execute_runtime_host_only(&client, pending, None)
        .await;
    assert_eq!(result.status, "hotApplied");
    assert_eq!(result.core_state, Some("unchanged"));
    assert!(!runtime.host_effect_pending());
    assert_eq!(peer.mutations.load(Ordering::SeqCst), 0);
    assert_eq!(runtime.mesh.legacy_exit_route_lookups(), 0);
    assert_eq!(
        *peer.scoped_exit_requests.lock().unwrap(),
        [
            daemon::SetTailscaleScopedExitRequest {
                endpoint_tag: "emitted-ts".into(),
                ipv6: true,
            },
            daemon::SetTailscaleScopedExitRequest {
                endpoint_tag: "emitted-ts".into(),
                ipv6: true,
            },
            daemon::SetTailscaleScopedExitRequest::default(),
        ]
    );

    // No native route remains after the empty-tag receipt. Begin another
    // birth on the existing fixture's authenticated channel.
    let next = runtime.gate.bump_generation();
    assert!(runtime.confirm_macos_scoped_exit_stopped(next).await);
    let pending = ts_pending_raw_fixture(&runtime, runtime.config.current().unwrap());
    let (old_core, old_core_server) =
        native_retirement_rpc_peer(&runtime, &pending, committed_ts_receipt(&pending)).await;
    {
        let mut status = runtime.status.write().unwrap();
        status.pid = 43;
        status.clash_api_port = runtime
            .runtime_config_baseline
            .read()
            .unwrap()
            .as_ref()
            .unwrap()
            .management
            .as_ref()
            .unwrap()
            .port;
    }
    *runtime.switch_snapshot.write().unwrap() = Some(scoped_snapshot);
    *runtime.current_config.write().unwrap() = Some(active);
    *old_core.scoped_exit_error.lock().unwrap() = Some(Code::Unavailable);
    assert!(!runtime.reconcile_emitted_exit_route(next).await);
    assert_eq!(runtime.mesh.legacy_exit_route_lookups(), 0);
    *old_core.scoped_exit_error.lock().unwrap() = Some(Code::Unimplemented);
    assert!(!runtime.reconcile_emitted_exit_route(next).await);
    assert_eq!(runtime.mesh.legacy_exit_route_lookups(), 1);
    assert!(!runtime.reconcile_emitted_exit_route(next).await);
    assert_eq!(runtime.mesh.legacy_exit_route_lookups(), 2);
    assert_eq!(old_core.scoped_exit_requests.lock().unwrap().len(), 2);

    // The test Helper performs no native writes. Its original cleanup owns
    // teardown, and stop sends no RPC through the obsolete Core channel.
    let stopped = runtime.gate.bump_generation();
    assert!(runtime.confirm_macos_scoped_exit_stopped(stopped).await);
    assert_eq!(old_core.scoped_exit_requests.lock().unwrap().len(), 2);
    old_core_server.abort();
    let _ = old_core_server.await;
    server.abort();
    let _ = server.await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn linux_scoped_exit_route_follows_the_current_managed_core_and_emitted_selection() {
    use crate::runtime::proxy::pending_changes::PendingConfigChange;
    use polaris_config_engine::user_config::proxy_mode::{ProxyMode, ProxyModeType};
    use polaris_config_engine::user_config::server_config::{
        Protocol, ServerConfig, TailscaleSettings,
    };

    let (runtime, _dir, _) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut direct = runnable_config_fixture();
    direct["proxyModeType"] = json!("tun");
    direct["dnsConfig"]["takeoverSystemDns"] = json!(false);
    runtime.config.save_full(&direct).unwrap();
    *runtime.startup_snapshot.write().unwrap() = Some(direct);
    let mut pending = ts_pending_raw_fixture(&runtime, runtime.config.current().unwrap());
    let generation = pending.generation;
    let (peer, server) =
        native_retirement_rpc_peer(&runtime, &pending, committed_ts_receipt(&pending)).await;
    let port = runtime
        .runtime_config_baseline
        .read()
        .unwrap()
        .as_ref()
        .unwrap()
        .management
        .as_ref()
        .unwrap()
        .port;
    {
        let mut status = runtime.status.write().unwrap();
        status.running = true;
        status.clash_api_port = port;
        status.mixed_port = pending
            .generated
            .inbounds
            .iter()
            .find(|inbound| inbound.tag == MIXED_INBOUND_TAG)
            .and_then(|inbound| inbound.listen_port)
            .unwrap_or(0);
    }
    let scoped_snapshot = super::super::hot_switch::SwitchSnapshot {
        id_to_tag: BTreeMap::from([("ts".into(), "emitted-ts".into())]),
        ..Default::default()
    };
    *runtime.switch_snapshot.write().unwrap() = Some(scoped_snapshot.clone());
    let mut config = UserConfig {
        proxy_mode: ProxyMode::Smart,
        proxy_mode_type: ProxyModeType::SystemProxy,
        selected_server_id: Some("ts".into()),
        enable_ipv6: Some(false),
        servers: vec![ServerConfig {
            id: "ts".into(),
            protocol: Protocol::Tailscale,
            tailscale_settings: Some(Box::new(TailscaleSettings {
                reverse_mesh: Some(true),
                exit_node: Some("100.64.0.77".into()),
                ..Default::default()
            })),
            ..Default::default()
        }],
        ..pending.typed.clone()
    };
    *runtime.current_config.write().unwrap() = Some(serde_json::to_value(&config).unwrap());
    assert!(runtime.reconcile_emitted_exit_route(generation).await);
    assert!(peer.scoped_exit_requests.lock().unwrap().is_empty());
    assert!(!runtime.host_effect_pending());

    config.proxy_mode_type = ProxyModeType::Tun;
    *runtime.current_config.write().unwrap() = Some(serde_json::to_value(&config).unwrap());
    assert!(!runtime.reconcile_emitted_exit_route(generation).await);
    runtime.core_via_helper.store(true, Ordering::SeqCst);
    runtime.reconcile_emitted_exit_route(generation + 1).await;
    assert!(peer.scoped_exit_requests.lock().unwrap().is_empty());

    runtime.status.write().unwrap().clash_api_port = 0;
    assert!(!runtime.reconcile_emitted_exit_route(generation).await);
    assert!(runtime.host_effect_pending());
    assert!(runtime.scoped_exit.lock().await.is_none());
    assert!(runtime
        .pending_changes()
        .config_changes
        .contains(&PendingConfigChange::ScopedExitRoute));
    runtime.status.write().unwrap().clash_api_port = port;

    *peer.scoped_exit_error.lock().unwrap() =
        Some(polaris_singbox_grpc::tonic::Code::FailedPrecondition);
    assert!(!runtime.reconcile_emitted_exit_route(generation).await);
    assert!(runtime.host_effect_pending());
    assert!(runtime.scoped_exit.lock().await.is_some());

    *runtime.current_config.write().unwrap() = Some(pending.candidate.clone());
    pending.plan.no_op = true;
    pending.plan.expires_at_unix_milli = i64::MAX;
    {
        let caps = peer.capabilities.lock().unwrap();
        pending.plan.expected = caps.active.clone();
        pending.plan.expected_control_revision = caps.control_revision;
    }
    pending.host_plan = Some(
        runtime
            .prepare_runtime_host_effects(
                &pending.desired,
                &runtime.current_config_snapshot().unwrap(),
                generation,
                pending.intent,
                false,
            )
            .unwrap_or_else(|result| {
                panic!(
                    "could not prepare the NoOp host plan: {} {:?}",
                    result.status, result.reasons
                )
            }),
    );
    let client = runtime.runtime_management_client(generation).await.unwrap();
    let result = runtime
        .execute_runtime_host_only(&client, pending.clone(), None)
        .await;
    assert_eq!(result.status, "unconfirmed");
    assert_eq!(result.core_state, Some("unchanged"));
    assert_eq!(result.configuration_durable, Some(true));
    assert!(result.pending_apply);
    assert_eq!(result.reasons[0].code, "TAILSCALE_SCOPED_EXIT_UNCONFIRMED");
    assert_eq!(
        ProxyRuntime::runtime_result_outcome(&result),
        SwitchOutcome::Pending
    );
    assert!(runtime.scoped_exit.lock().await.is_some());

    *peer.scoped_exit_error.lock().unwrap() = None;
    let result = runtime
        .execute_runtime_host_only(&client, pending, None)
        .await;
    assert_eq!(result.status, "hotApplied");
    assert_eq!(result.core_state, Some("unchanged"));
    assert!(!runtime.host_effect_pending());
    assert_eq!(peer.mutations.load(Ordering::SeqCst), 0);
    assert!(!runtime
        .pending_changes()
        .config_changes
        .contains(&PendingConfigChange::ScopedExitRoute));
    assert!(runtime.scoped_exit.lock().await.is_some());
    runtime.status.write().unwrap().clash_api_port = 0;
    assert!(runtime.reconcile_emitted_exit_route(generation).await);
    assert!(!runtime.host_effect_pending());
    assert_eq!(
        *peer.scoped_exit_requests.lock().unwrap(),
        [
            daemon::SetTailscaleScopedExitRequest {
                endpoint_tag: "emitted-ts".into(),
                ipv6: true
            },
            daemon::SetTailscaleScopedExitRequest::default(),
            daemon::SetTailscaleScopedExitRequest::default(),
        ]
    );
    // An accepted request can lose the App generation before its reply.
    runtime.status.write().unwrap().clash_api_port = port;
    *runtime.current_config.write().unwrap() = Some(serde_json::to_value(&config).unwrap());
    *runtime.switch_snapshot.write().unwrap() = Some(scoped_snapshot);
    let (entered, request_entered) = tokio::sync::oneshot::channel();
    let (release, request_release) = tokio::sync::oneshot::channel();
    *peer.scoped_exit_hold.lock().unwrap() = Some((entered, request_release));
    let inflight = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move { runtime.reconcile_emitted_exit_route(generation).await })
    };
    tokio::time::timeout(polaris_singbox_grpc::UNARY_DEADLINE, request_entered)
        .await
        .expect("managed RPC was not sent to the captured Core")
        .unwrap();
    let successor = runtime.gate.bump_generation();
    release.send(()).unwrap();
    assert!(!inflight.await.unwrap());
    assert!(!runtime.scoped_exit_pending(successor));
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn pool_graph_capture_pins_the_paired_startup_and_observes_only_active_status() {
    use crate::commands::speedtest::{capture_pool_graph, read_pool_graph};

    let (runtime, _dir, _) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
    let incarnation = "a".repeat(64);
    pending.pairing.incarnation = Some(incarnation.clone());
    pending.plan.expected.as_mut().unwrap().incarnation = incarnation.clone();
    let mut operation = listener_retirement_receipt(&pending, "PENDING");
    let active = operation.active.as_mut().unwrap();
    active.incarnation = incarnation.clone();
    active.applied_revision = 1;
    let active = active.clone();
    let (rpc, server) = native_retirement_rpc_peer(&runtime, &pending, operation).await;
    let port = runtime
        .runtime_config_baseline
        .read()
        .unwrap()
        .as_ref()
        .unwrap()
        .management
        .as_ref()
        .unwrap()
        .port;
    runtime.status.write().unwrap().clash_api_port = port;
    let generation = pending.generation;
    let graph = format!("{incarnation}/1");
    let next = format!("{incarnation}/2");
    assert!(runtime.published_pool_graph(generation).is_none());
    runtime
        .runtime_config_baseline
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .observed_active = Some(active.clone());
    assert_eq!(
        runtime.published_pool_graph(generation).as_deref(),
        Some(graph.as_str())
    );
    *rpc.status.lock().unwrap() = daemon::RuntimeConfigStatus {
        contract_version: 1,
        active: Some(active.clone()),
        lookup_state: daemon::RuntimeLookupState::ActiveOnly as i32,
        ..Default::default()
    };
    let scope = capture_pool_graph(&runtime, generation, &graph)
        .await
        .unwrap();
    assert_eq!(scope.graph.as_ref(), graph);
    assert!(
        !scope.can_select,
        "status from an older Core has no selector capability"
    );
    let requested = rpc.requests.lock().unwrap().clone();
    assert_eq!(
        requested,
        [daemon::RuntimeConfigStatusRequest {
            contract_version: 1,
            ..Default::default()
        }]
    );
    assert_eq!(
        rpc.capability_reads.load(Ordering::SeqCst),
        1,
        "only peer setup reads inventory"
    );
    let legacy = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", port), "legacy")
        .await
        .unwrap();
    assert!(read_pool_graph(&legacy).await.is_none());
    assert_eq!(rpc.requests.lock().unwrap().len(), 1);
    rpc.probe_selection.store(true, Ordering::SeqCst);
    assert!(
        capture_pool_graph(&runtime, generation, &graph)
            .await
            .unwrap()
            .can_select
    );

    let set_active = |identity| rpc.status.lock().unwrap().active = Some(identity);
    let publish = |identity| {
        runtime
            .runtime_config_baseline
            .write()
            .unwrap()
            .as_mut()
            .unwrap()
            .observed_active = Some(identity);
    };
    set_active(daemon::RuntimeIdentity {
        incarnation: "b".repeat(64),
        ..active.clone()
    });
    assert!(capture_pool_graph(&runtime, generation, &graph)
        .await
        .is_none());
    publish(active.clone());
    let native = daemon::RuntimeIdentity {
        applied_revision: 2,
        ..active.clone()
    };
    set_active(native.clone());
    assert_eq!(
        capture_pool_graph(&runtime, generation, &graph)
            .await
            .unwrap()
            .graph
            .as_ref(),
        next
    );
    assert_eq!(
        runtime.published_pool_graph(generation).as_deref(),
        Some(graph.as_str())
    );
    assert_eq!(
        runtime.current_pool_graph(generation).as_deref(),
        Some(next.as_str())
    );
    assert!(runtime.pool_graph_is_current(generation, &next));
    assert!(!runtime.pool_graph_is_current(generation, &graph));

    set_active(active);
    assert!(capture_pool_graph(&runtime, generation, &graph)
        .await
        .is_none());
    let replacement = daemon::RuntimeIdentity {
        applied_revision: 3,
        effective_digest: "b".repeat(64),
        ..native.clone()
    };
    set_active(replacement.clone());
    assert!(capture_pool_graph(&runtime, generation, &graph)
        .await
        .is_none());
    runtime.runtime_config_apply.lock().unwrap().pending = Some(pending);
    assert!(runtime.published_pool_graph(generation).is_none());
    set_active(native);
    assert!(capture_pool_graph(&runtime, generation, &graph)
        .await
        .is_none());
    runtime
        .runtime_config_apply
        .lock()
        .unwrap()
        .pending
        .as_mut()
        .unwrap()
        .published = true;
    publish(replacement.clone());
    set_active(replacement);
    assert!(capture_pool_graph(&runtime, generation, &graph)
        .await
        .is_none());
    let replacement = format!("{incarnation}/3");
    assert!(capture_pool_graph(&runtime, generation, &replacement)
        .await
        .is_some());
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn pool_graph_guarded_selection_never_restores_against_a_new_graph() {
    use crate::runtime::auto_switch::RuntimeCandidate;
    use crate::runtime::config::Decision;
    use crate::runtime::management_api::GrpcManagementApi;
    use crate::runtime::proxy::auto_switch::AutoHotSwitchOutcome;

    let select = "/daemon.StartedService/SelectOutbound";
    let groups = "/daemon.StartedService/SubscribeGroups";
    for (can_select, unavailable, newer_intent, held_stop, attested) in [
        (false, false, false, false, false),
        (true, false, false, false, false),
        (true, false, true, false, false),
        (true, true, false, false, false),
        (true, true, false, true, false),
        (true, false, false, false, true),
    ] {
        let (runtime, _dir, _) = crate::runtime::proxy::tests::test_runtime_recording();
        let mut raw = runnable_config_fixture();
        raw["servers"] = json!([{
            "id": "candidate", "name": "measured", "protocol": "shadowsocks",
            "address": "127.0.0.1", "port": 9,
            "shadowsocksSettings": { "method": "aes-128-gcm", "password": "fixture" }
        }]);
        raw["proxyMode"] = json!("global");
        raw["proxyModeType"] = json!("manual");
        raw["interruptConnectionsOnSwitch"] = json!(false);
        runtime.config.save_full(&raw).unwrap();
        let mut pending = ts_pending_raw_fixture(&runtime, raw.clone());
        let incarnation = "a".repeat(64);
        pending.pairing.incarnation = Some(incarnation.clone());
        pending.plan.expected.as_mut().unwrap().incarnation = incarnation.clone();
        let mut operation = listener_retirement_receipt(&pending, "PENDING");
        let active = operation.active.as_mut().unwrap();
        active.incarnation = incarnation.clone();
        active.applied_revision = 1;
        let active = active.clone();
        let (rpc, server) = native_retirement_rpc_peer(&runtime, &pending, operation).await;
        let snapshot =
            ProxyRuntime::build_switch_snapshot(&pending.typed, &pending.generated, &pending.deps);
        let candidate = RuntimeCandidate {
            id: "candidate".into(),
            name: "measured".into(),
            tag: snapshot.id_to_tag["candidate"].clone(),
        };
        *runtime.switch_snapshot.write().unwrap() = Some(snapshot);
        *runtime.current_config.write().unwrap() = Some(raw);
        let generation = pending.generation;
        {
            let mut baseline = runtime.runtime_config_baseline.write().unwrap();
            let baseline = baseline.as_mut().unwrap();
            runtime.status.write().unwrap().clash_api_port =
                baseline.management.as_ref().unwrap().port;
            baseline.observed_active = Some(active.clone());
        }
        *rpc.status.lock().unwrap() = daemon::RuntimeConfigStatus {
            contract_version: 1,
            active: Some(active),
            lookup_state: daemon::RuntimeLookupState::ActiveOnly as i32,
            ..Default::default()
        };
        rpc.probe_selection.store(can_select, Ordering::SeqCst);
        rpc.probe_select_first_unavailable
            .store(unavailable, Ordering::SeqCst);
        if attested {
            *rpc.selected_group_member.lock().unwrap() = Some(candidate.tag.clone());
        }
        if newer_intent {
            let runtime = Arc::clone(&runtime);
            *rpc.on_probe_select.lock().unwrap() = Some(Box::new(move || {
                runtime
                    .config
                    .update(|raw| {
                        runtime.register_selector_intent();
                        raw["selectedServerId"] = json!("candidate");
                        Decision::Write(())
                    })
                    .unwrap();
            }));
        }
        let fingerprint = &runtime.speed_measurement_fingerprints()["candidate"];
        let graph = format!("{incarnation}/1");
        let wait_for_stop = async {
            if held_stop {
                let (enter, entered) = tokio::sync::oneshot::channel();
                let (release, waiting) = tokio::sync::oneshot::channel();
                *rpc.probe_select_hold.lock().unwrap() = Some((enter, waiting));
                tokio::time::timeout(Duration::from_secs(2), entered)
                    .await
                    .unwrap()
                    .unwrap();
                // Ordinary Start reads saved config before claiming its lifecycle.
                assert_eq!(
                    runtime.config.current().unwrap()["selectedServerId"],
                    DIRECT_SERVER_ID
                );
                assert!(runtime
                    .claim_generation(Some(generation), crate::runtime::proxy::LifecycleKind::Stop)
                    .is_some());
                release.send(()).unwrap();
            }
        };
        let legacy_api = GrpcManagementApi::not_ready();
        let ((), outcome) = tokio::join!(
            wait_for_stop,
            runtime.auto_hot_switch_transaction_for_graph(
                generation,
                DIRECT_SERVER_ID,
                &candidate,
                fingerprint,
                None,
                &legacy_api,
                Some(&graph),
                None,
            ),
        );
        assert_eq!(
            outcome,
            if attested {
                AutoHotSwitchOutcome::Applied
            } else if unavailable && !held_stop {
                AutoHotSwitchOutcome::Failed
            } else {
                AutoHotSwitchOutcome::Superseded
            }
        );
        assert_eq!(
            runtime.selector_reconcile.is_required(),
            unavailable && !held_stop
        );
        assert_eq!(
            runtime.config.current().unwrap()["selectedServerId"],
            if newer_intent || attested {
                "candidate"
            } else {
                DIRECT_SERVER_ID
            }
        );
        assert_eq!(
            runtime.current_config.read().unwrap().as_ref().unwrap()["selectedServerId"],
            if attested {
                "candidate"
            } else {
                DIRECT_SERVER_ID
            }
        );
        let guarded_put = (select.to_string(), Some(graph));
        let expected = if attested {
            vec![guarded_put, (groups.to_string(), None)]
        } else if unavailable && !held_stop {
            vec![guarded_put.clone(), guarded_put, (groups.to_string(), None)]
        } else if can_select {
            vec![guarded_put]
        } else {
            vec![]
        };
        assert_eq!(*rpc.probe_select_calls.lock().unwrap(), expected);
        assert_eq!(rpc.requests.lock().unwrap().len(), 1);
        server.abort();
        let _ = server.await;
    }
}

#[tokio::test]
async fn actual_status_refreshes_original_pending_without_deletion_scope_and_keeps_unknown_sticky()
{
    for terminal in ["UNKNOWN", "DRAINED"] {
        let (runtime, _dir, calls) = crate::runtime::proxy::tests::test_runtime_recording();
        let mut pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
        pending.published = true;
        assert!(pending.deletion_scope.is_empty() && pending.host_plan.is_none());
        let operation = listener_retirement_receipt(&pending, "PENDING");
        let (rpc, server) = native_retirement_rpc_peer(&runtime, &pending, operation.clone()).await;
        runtime.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
        assert_eq!(
            runtime
                .settle_runtime_operation(&pending, operation)
                .await
                .status,
            "hotApplied"
        );
        assert!(runtime
            .runtime_config_apply
            .lock()
            .unwrap()
            .pending
            .is_none());
        *rpc.status.lock().unwrap() =
            native_retirement_status(listener_retirement_receipt(&pending, terminal));
        // A fresh original-owner read is still required after the selector intent
        // and desired state move on. Neither becomes ownership of this old Close.
        runtime.selector_reconcile.register_intent();
        let result = runtime
            .runtime_apply_status(pending.plan.transaction_id.clone())
            .await;
        assert_eq!(
            result.transaction_id.as_deref(),
            Some(pending.plan.transaction_id.as_str())
        );
        assert_eq!(result.runtime_generation, Some(pending.generation));
        assert_eq!(result.selection_intent_generation, Some(pending.intent));
        assert_eq!(result.core_state, Some("committed"));
        assert_eq!(result.configuration_durable, Some(true));
        assert_eq!(result.retirement_state.as_deref(), Some(terminal));
        if terminal == "UNKNOWN" {
            assert_eq!(result.status, "nativeCleanupUnknown");
            assert_original_native_debt(&result, &pending);
            *rpc.status.lock().unwrap() =
                native_retirement_status(listener_retirement_receipt(&pending, "DRAINED"));
            for _ in 0..2 {
                assert_original_native_debt(
                    &runtime
                        .runtime_apply_status(pending.plan.transaction_id.clone())
                        .await,
                    &pending,
                );
            }
        } else {
            assert_eq!(result.status, "hotApplied");
            assert!(result.ok);
            assert!(!runtime.native_retirement_pending());
        }
        {
            let requests = rpc.requests.lock().unwrap();
            assert!(
                !requests.is_empty(),
                "cached PENDING must actually refresh over the production status RPC"
            );
            for request in requests.iter() {
                assert_eq!(request.contract_version, 1);
                assert_eq!(request.transaction_id, pending.plan.transaction_id);
                assert_eq!(
                    request.runtime_incarnation,
                    pending.plan.expected.as_ref().unwrap().incarnation
                );
            }
        }
        assert_eq!(
            rpc.mutations.load(Ordering::SeqCst),
            0,
            "status never plans/applies/retries/ACKs"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        server.abort();
        let _ = server.await;
    }
}

#[tokio::test]
async fn actual_status_rejects_replacement_pairing_but_gate_bump_keeps_original_live_owner_observable(
) {
    for wrong_generation in [false, true] {
        let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
        let mut pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
        pending.published = true;
        let operation = listener_retirement_receipt(&pending, "PENDING");
        let (rpc, server) = native_retirement_rpc_peer(&runtime, &pending, operation.clone()).await;
        runtime.settle_runtime_operation(&pending, operation).await;
        *rpc.status.lock().unwrap() =
            native_retirement_status(listener_retirement_receipt(&pending, "UNKNOWN"));
        if wrong_generation {
            runtime.gate.bump_generation();
        } else {
            rpc.capabilities
                .lock()
                .unwrap()
                .implementation_manifest_digest = "b".repeat(64);
        }
        let result = runtime
            .runtime_apply_status(pending.plan.transaction_id.clone())
            .await;
        assert!(!result.ok);
        if wrong_generation {
            assert_original_native_debt(&result, &pending);
            assert!(
                !rpc.requests.lock().unwrap().is_empty(),
                "a gate claim is not native process termination; authenticate and observe the original live owner"
            );
            assert_eq!(
                runtime
                    .runtime_config_apply
                    .lock()
                    .unwrap()
                    .native_retirements[&pending.plan.transaction_id]
                    .receipt
                    .operation
                    .retirement_state,
                "UNKNOWN"
            );
        } else {
            assert!(
                rpc.requests.lock().unwrap().is_empty(),
                "a replacement pairing cannot authenticate the original process"
            );
            assert_eq!(
                runtime
                    .runtime_config_apply
                    .lock()
                    .unwrap()
                    .native_retirements[&pending.plan.transaction_id]
                    .receipt
                    .operation
                    .retirement_state,
                "PENDING"
            );
        }
        assert_eq!(rpc.mutations.load(Ordering::SeqCst), 0);
        server.abort();
        let _ = server.await;
    }
}

#[tokio::test]
async fn accepted_host_only_and_late_host_callbacks_cannot_discharge_native_unknown() {
    use host_effects::{
        HostEffectExecution, HostEffectKind, HostEffectOutcome, HostEffectPlan, HostEffectPreview,
        HostEffectReceipt, HostEffectResult, HostEffectStrategy,
    };
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
    pending.published = true;
    runtime.capture_runtime_config_baseline(
        pending.generation,
        pending.deps.clone(),
        pending.generated.clone(),
        pending.typed.clone(),
        pending.pairing.clone(),
    );
    let operation = listener_retirement_receipt(&pending, "UNKNOWN");
    runtime
        .settle_runtime_operation(&pending, operation.clone())
        .await;
    let execution = HostEffectExecution {
        execution_id: "accepted-host-only-B".into(),
        transaction_id: None,
        generation: pending.generation,
        intent: pending.intent,
        desired: pending.desired.clone(),
        core_active: operation.active.clone(),
        core_control_revision: operation.control_revision,
        plan: HostEffectPlan {
            effect_digest: "host-effect".into(),
            physical_facts_digest: "host-physical".into(),
            host_epoch: 4,
            strategy: HostEffectStrategy::HostOnly,
            recipe: json!({}),
            effects: [HostEffectKind::Dns, HostEffectKind::SystemProxy]
                .into_iter()
                .map(|kind| HostEffectPreview {
                    kind,
                    scope_digest: "host-scope".into(),
                    before_digest: "host-before".into(),
                    target_digest: "host-target".into(),
                })
                .collect(),
        },
    };
    let receipt = HostEffectReceipt {
        effect_digest: execution.plan.effect_digest.clone(),
        physical_facts_digest: execution.plan.physical_facts_digest.clone(),
        host_epoch: execution.plan.host_epoch,
        effects: execution
            .plan
            .effects
            .iter()
            .cloned()
            .map(|preview| HostEffectResult {
                preview,
                outcome: HostEffectOutcome::Applied,
                receipt_id: Some("owned-host-receipt".into()),
                cleanup_pending: false,
                retryable: false,
                reason_code: None,
            })
            .collect(),
    };
    assert!(runtime.begin_runtime_host_execution(execution.clone(), &pending.desired));
    runtime.record_runtime_host_effect_result(&execution, receipt.clone());
    assert!(
        !runtime.host_effect_pending(),
        "host receipt is an actually accepted independent positive control"
    );
    let mut result = RuntimeApplyResult::status("hostEffectsFailed");
    result.core_state = Some("unchanged");
    result.configuration_durable = Some(true);
    result.runtime_generation = Some(pending.generation);
    result.selection_intent_generation = Some(pending.intent);
    result.host_execution_id = Some(execution.execution_id.clone());
    let result = runtime.remember_runtime_result(result);
    assert_original_native_debt(&result, &pending);
    assert_eq!(result.configuration_durable, Some(true));
    assert_eq!(result.host_effects.len(), 2);
    let mut next = pending.clone();
    next.plan.transaction_id = "later-noop-plan".into();
    next.plan.no_op = true;
    next.plan.expected = operation.active.clone();
    next.plan.candidate_digest = operation.active.as_ref().unwrap().effective_digest.clone();
    next.plan.expected_control_revision = operation.control_revision;
    let mut noop = operation.clone();
    noop.transaction_id = next.plan.transaction_id.clone();
    noop.before = next.plan.expected.clone();
    noop.active = next.plan.expected.clone();
    noop.retirement_state = "DRAINED".into();
    noop.errors.clear();
    let noop_result = runtime.settle_runtime_operation(&next, noop).await;
    assert_original_native_debt(&noop_result, &pending);
    assert_eq!(noop_result.status, "nativeCleanupUnknown");
    assert_eq!(
        runtime
            .runtime_config_apply
            .lock()
            .unwrap()
            .kernel
            .as_ref()
            .unwrap()
            .operation
            .transaction_id,
        "later-noop-plan"
    );
    assert_eq!(noop_result.core_state, Some("committed"));
    assert_eq!(noop_result.configuration_durable, Some(true));
    runtime.selector_reconcile.register_intent();
    let mut late = execution.clone();
    late.execution_id = "late-unregistered-host".into();
    runtime.record_runtime_host_effect_result(&late, receipt);
    let mut later = RuntimeApplyResult::status("hotApplied");
    later.core_state = Some("unchanged");
    later.configuration_durable = Some(true);
    later.runtime_generation = Some(pending.generation);
    later.selection_intent_generation = Some(runtime.selector_reconcile.intent_generation());
    let later = runtime.remember_runtime_result(later);
    assert_original_native_debt(&later, &pending);
    assert_eq!(
        later.selection_intent_generation,
        Some(runtime.selector_reconcile.intent_generation()),
        "native debt retains its own original intent without relabeling the current result"
    );
}

#[test]
fn native_failure_requires_exact_unknown_listener_code_and_inbounds_path() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
    for change in 0..4 {
        let mut operation = listener_retirement_receipt(&pending, "UNKNOWN");
        match change {
            0 => operation.retirement_state = "PENDING".into(),
            1 => operation.errors.clear(),
            2 => operation.errors[0].code = "OTHER_RETIREMENT_FAILURE".into(),
            _ => operation.errors[0].effective_path = "outbounds".into(),
        }
        let receipt = RuntimeKernelReceipt {
            generation: pending.generation,
            intent: pending.intent,
            publication: RuntimeReceiptPublication::Current,
            operation,
        };
        let result = receipt.result();
        assert_eq!(result.status, "hotApplied", "proof axis {change}");
        assert!(result.ok);
        assert!(result.native_retirements.is_empty());
    }
}

#[tokio::test]
async fn superseded_regeneration_owner_still_retains_original_native_failure() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    runtime
        .config
        .save_full(&runnable_config_fixture())
        .unwrap();
    let saved = runtime.config.current().unwrap();
    let mut obsolete = saved.clone();
    obsolete["logLevel"] = json!("debug");
    let mut pending = ts_pending_raw_fixture(&runtime, obsolete);
    pending.published = true;
    let mut operation = listener_retirement_receipt(&pending, "UNKNOWN");
    operation.durable = false;
    operation.state = daemon::RuntimeOperationState::CommittedDurabilityPending as i32;
    operation.persistence_mode = "app_authoritative_regeneration".into();
    operation.owner_reload_acknowledged = true;
    assert!(runtime.regeneration_owner_superseded(&pending, &operation));
    let result = runtime.settle_runtime_operation(&pending, operation).await;
    let result = runtime.remember_runtime_result(result);
    assert_eq!(result.status, "conflict");
    assert!(result
        .reasons
        .iter()
        .any(|reason| reason.code == "OWNER_STATE_SUPERSEDED"));
    assert_original_native_debt(&result, &pending);
    let state = runtime.runtime_config_apply.lock().unwrap();
    assert!(
        state.kernel.as_ref().unwrap().publication
            == RuntimeReceiptPublication::RegenerationSuperseded
    );
    assert!(state.pending.is_none());
    assert_eq!(
        state.native_retirements[&pending.plan.transaction_id]
            .receipt
            .intent,
        pending.intent
    );
}

#[test]
fn native_observation_capacity_preserves_unsettled_owners_and_only_reclaims_drained_slots() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
    let mut state = RuntimeConfigApplyState::default();
    for index in 0..NATIVE_RETIREMENT_OBSERVATION_LIMIT {
        let mut owner = pending.clone();
        owner.plan.transaction_id = format!("native-owner-{index}");
        let operation =
            listener_retirement_receipt(&owner, if index == 0 { "UNKNOWN" } else { "PENDING" });
        assert!(state.observe_native_retirement(&owner, &operation));
    }
    assert!(!state.native_retirement_capacity_available());
    assert_eq!(
        state.native_retirements.len(),
        NATIVE_RETIREMENT_OBSERVATION_LIMIT
    );
    assert_eq!(state.native_retirement_debts().len(), 1);
    let first = state.native_retirements["native-owner-0"]
        .receipt
        .operation
        .clone();
    let drained = state.native_retirements["native-owner-1"].clone();
    let mut operation = drained.receipt.operation.clone();
    operation.retirement_state = "DRAINED".into();
    assert!(state
        .refresh_native_retirement(&drained, &native_retirement_status(operation))
        .is_some());
    assert!(state.native_retirement_capacity_available());
    let mut next = pending.clone();
    next.plan.transaction_id = "next-native-owner".into();
    assert!(state.observe_native_retirement(&next, &listener_retirement_receipt(&next, "PENDING")));
    assert_eq!(
        state.native_retirements.len(),
        NATIVE_RETIREMENT_OBSERVATION_LIMIT
    );
    assert!(!state.native_retirements.contains_key("native-owner-1"));
    assert_eq!(
        state.native_retirements["native-owner-0"].receipt.operation,
        first
    );
}

#[tokio::test]
async fn late_same_owner_drained_settlement_cannot_launder_cached_first_unknown() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
    pending.published = true;
    let first = listener_retirement_receipt(&pending, "UNKNOWN");
    assert_original_native_debt(
        &runtime
            .settle_runtime_operation(&pending, first.clone())
            .await,
        &pending,
    );
    let late = listener_retirement_receipt(&pending, "DRAINED");
    let result = runtime.settle_runtime_operation(&pending, late).await;
    assert_original_native_debt(&result, &pending);
    assert_eq!(result.core_state, Some("committed"));
    assert_eq!(result.configuration_durable, Some(true));
    let state = runtime.runtime_config_apply.lock().unwrap();
    assert_eq!(
        state.native_retirements[&pending.plan.transaction_id]
            .receipt
            .operation,
        first
    );
    let cached = state
        .core_receipt_for(&pending.plan.transaction_id, pending.generation)
        .unwrap();
    assert_original_native_debt(&cached, &pending);
    assert_eq!(cached.status, "nativeCleanupUnknown");
    assert_eq!(cached.core_state, Some("committed"));
    assert_eq!(cached.configuration_durable, Some(true));
}

#[tokio::test]
async fn verified_later_durability_updates_d_without_discharging_first_native_unknown() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut pending = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
    pending.published = true;
    let mut first = listener_retirement_receipt(&pending, "UNKNOWN");
    first.durable = false;
    first.state = daemon::RuntimeOperationState::CommittedDurabilityPending as i32;
    let result = runtime
        .settle_runtime_operation(&pending, first.clone())
        .await;
    assert_original_native_debt(&result, &pending);
    assert_eq!(result.configuration_durable, Some(false));
    assert!(runtime
        .runtime_config_apply
        .lock()
        .unwrap()
        .pending
        .is_some());
    let result = runtime
        .settle_runtime_operation(&pending, listener_retirement_receipt(&pending, "DRAINED"))
        .await;
    assert_original_native_debt(&result, &pending);
    assert_eq!(result.configuration_durable, Some(true));
    let state = runtime.runtime_config_apply.lock().unwrap();
    assert!(state.pending.is_none());
    let original = &state.native_retirements[&pending.plan.transaction_id].receipt;
    assert_eq!(original.intent, pending.intent);
    assert_eq!(original.generation, pending.generation);
    assert!(original.operation.durable);
    assert_eq!(
        original.operation.state,
        daemon::RuntimeOperationState::Committed as i32
    );
    assert_eq!(original.operation.retirement_state, "UNKNOWN");
    assert_eq!(original.operation.errors, first.errors);
    let cached = state
        .core_receipt_for(&pending.plan.transaction_id, pending.generation)
        .unwrap();
    assert_original_native_debt(&cached, &pending);
    assert_eq!(cached.configuration_durable, Some(true));
}

#[tokio::test]
async fn successor_saved_desired_and_committed_kernel_keep_the_original_native_owner() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut original = ts_pending_raw_fixture(&runtime, runnable_config_fixture());
    original.published = true;
    let first = listener_retirement_receipt(&original, "UNKNOWN");
    runtime
        .settle_runtime_operation(&original, first.clone())
        .await;
    let mut desired = original.desired.clone();
    desired["logLevel"] = json!("debug");
    runtime.config.save_full(&desired).unwrap();
    runtime.selector_reconcile.register_intent();
    let mut successor = ts_pending_raw_fixture(&runtime, runtime.config.current().unwrap());
    successor.published = true;
    successor.plan.transaction_id = "successor-durable-core-owner".into();
    successor.plan.expected = first.active.clone();
    successor.plan.expected_control_revision = first.control_revision;
    let result = runtime
        .settle_runtime_operation(
            &successor,
            listener_retirement_receipt(&successor, "DRAINED"),
        )
        .await;
    let result = runtime.remember_runtime_result(result);
    assert_original_native_debt(&result, &original);
    assert_eq!(result.core_state, Some("committed"));
    assert_eq!(result.configuration_durable, Some(true));
    assert_eq!(runtime.config.current().unwrap(), successor.desired);
    let state = runtime.runtime_config_apply.lock().unwrap();
    assert_eq!(
        state.kernel.as_ref().unwrap().operation.transaction_id,
        successor.plan.transaction_id
    );
    let cached = state
        .core_receipt_for(&successor.plan.transaction_id, successor.generation)
        .unwrap();
    assert_original_native_debt(&cached, &original);
    assert_eq!(
        cached.transaction_id.as_deref(),
        Some(successor.plan.transaction_id.as_str())
    );
    assert_eq!(cached.selection_intent_generation, Some(successor.intent));
    assert_ne!(cached.selection_intent_generation, Some(original.intent));
    assert_eq!(
        state.native_retirements[&original.plan.transaction_id]
            .receipt
            .operation,
        first
    );
}

#[tokio::test]
async fn native_unknown_status_with_independent_d_pending_never_acknowledges_persistence() {
    let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    runtime
        .config
        .save_full(&runnable_config_fixture())
        .unwrap();
    let mut pending = ts_pending_raw_fixture(&runtime, runtime.config.current().unwrap());
    pending.saved_revision = Some(runtime.config.saved_revision());
    pending.published = true;
    let mut operation = listener_retirement_receipt(&pending, "UNKNOWN");
    operation.durable = false;
    operation.state = daemon::RuntimeOperationState::CommittedDurabilityPending as i32;
    operation.persistence_mode = "app_authoritative_regeneration".into();
    operation.owner_reload_acknowledged = true;
    let (rpc, server) = native_retirement_rpc_peer(&runtime, &pending, operation.clone()).await;
    runtime.settle_runtime_operation(&pending, operation).await;
    assert!(runtime
        .runtime_config_apply
        .lock()
        .unwrap()
        .pending
        .is_some());
    assert!(runtime.lock_config_write().await.is_none());
    assert_eq!(
        pending.saved_revision,
        Some(runtime.config.saved_revision())
    );
    let result = runtime
        .runtime_native_retirement_status(pending.plan.transaction_id.clone())
        .await;
    assert_original_native_debt(&result, &pending);
    assert_eq!(result.configuration_durable, Some(false));
    assert_eq!(result.selection_intent_generation, Some(pending.intent));
    assert!(runtime
        .runtime_config_apply
        .lock()
        .unwrap()
        .pending
        .is_some());
    assert!(
        rpc.requests.lock().unwrap().is_empty(),
        "first UNKNOWN requires no further Close/status attempt"
    );
    assert!(rpc.acknowledgements.lock().unwrap().is_empty());
    assert_eq!(
        rpc.mutations.load(Ordering::SeqCst),
        0,
        "checking native cleanup cannot retry or ACK the separate D debt"
    );
    assert!(matches!(
        ProxyRuntime::runtime_result_outcome(&result),
        SwitchOutcome::Pending
    ));
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn generic_original_d_status_acknowledges_only_its_full_saved_owner_and_keeps_native_unknown()
{
    for superseding_desired in [false, true] {
        let (runtime, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
        runtime
            .config
            .save_full(&runnable_config_fixture())
            .unwrap();
        let saved = runtime.config.current().unwrap();
        let mut pending = ts_pending_raw_fixture(&runtime, saved.clone());
        pending.published = true;
        let mut not_ready = listener_retirement_receipt(&pending, "UNKNOWN");
        not_ready.durable = false;
        not_ready.state = daemon::RuntimeOperationState::CommittedDurabilityPending as i32;
        not_ready.persistence_mode = "app_authoritative_regeneration".into();
        not_ready.owner_reload_acknowledged = false;
        let (rpc, server) = native_retirement_rpc_peer(&runtime, &pending, not_ready.clone()).await;
        runtime.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
        // Reach the actual generic status -> original owner acknowledgement
        // helper -> settlement before provider readiness, rather than seeding
        // the native account through a separate test state machine.
        let initial = runtime
            .runtime_apply_status(pending.plan.transaction_id.clone())
            .await;
        assert_original_native_debt(&initial, &pending);
        assert_eq!(initial.configuration_durable, Some(false));
        assert!(runtime
            .runtime_config_apply
            .lock()
            .unwrap()
            .pending
            .is_some());
        assert!(rpc.acknowledgements.lock().unwrap().is_empty());
        assert!(!rpc.requests.lock().unwrap().is_empty());
        let owner_runtime = Arc::clone(&runtime);
        let owner_desired = saved.clone();
        let (digest, revision) = tokio::task::spawn_blocking(move || {
            owner_runtime
                .config
                .with_durable_runtime_owner(&owner_desired, |digest, revision| (digest, revision))
        })
        .await
        .unwrap()
        .unwrap();
        let mut ready = not_ready.clone();
        ready.owner_reload_acknowledged = true;
        *rpc.status.lock().unwrap() = native_retirement_status(ready.clone());
        let mut acknowledged = ready.clone();
        acknowledged.durable = true;
        acknowledged.state = daemon::RuntimeOperationState::Committed as i32;
        acknowledged.desired_state_digest = digest.clone();
        acknowledged.desired_state_revision = revision.clone();
        *rpc.acknowledgement_response.lock().unwrap() = Some(acknowledged);
        if superseding_desired {
            let mut newer = saved.clone();
            newer["logLevel"] = json!("debug");
            runtime.config.save_full(&newer).unwrap();
            assert_ne!(runtime.config.current().unwrap(), saved);
        }
        let completed = runtime
            .runtime_apply_status(pending.plan.transaction_id.clone())
            .await;
        assert_original_native_debt(&completed, &pending);
        assert_eq!(
            completed.transaction_id.as_deref(),
            Some(pending.plan.transaction_id.as_str())
        );
        assert_eq!(completed.runtime_generation, Some(pending.generation));
        assert_eq!(completed.selection_intent_generation, Some(pending.intent));
        assert_eq!(completed.core_state, Some("committed"));
        {
            let acknowledgements = rpc.acknowledgements.lock().unwrap();
            if superseding_desired {
                assert!(
                    acknowledgements.is_empty(),
                    "original A cannot acknowledge durability using newer saved B evidence"
                );
                assert_eq!(completed.configuration_durable, Some(false));
                assert_eq!(completed.status, "conflict");
                assert!(completed
                    .reasons
                    .iter()
                    .any(|reason| reason.code == "OWNER_STATE_SUPERSEDED"));
            } else {
                assert_eq!(
                    acknowledgements.len(),
                    1,
                    "generic original D status must retain its automatic original-owner ACK"
                );
                let request = &acknowledgements[0];
                assert_eq!(request.contract_version, 1);
                assert_eq!(request.transaction_id, pending.plan.transaction_id);
                assert_eq!(request.active, ready.active);
                assert_eq!(request.control_revision, ready.control_revision);
                assert_eq!(request.persistence_mode, "app_authoritative_regeneration");
                assert_eq!(request.desired_state_digest, digest);
                assert_eq!(request.desired_state_revision, revision);
                assert_eq!(completed.configuration_durable, Some(true));
                assert_eq!(completed.status, "nativeCleanupUnknown");
                assert!(runtime
                    .runtime_config_apply
                    .lock()
                    .unwrap()
                    .pending
                    .is_none());
                let state = runtime.runtime_config_apply.lock().unwrap();
                let original = &state.native_retirements[&pending.plan.transaction_id].receipt;
                assert!(original.operation.durable);
                assert_eq!(original.operation.retirement_state, "UNKNOWN");
                assert_eq!(original.operation.errors, not_ready.errors);
            }
        }
        assert_eq!(
            rpc.mutations.load(Ordering::SeqCst),
            0,
            "status recovery must never Plan/Apply/retry or send an unconfigured ACK"
        );
        for request in rpc.requests.lock().unwrap().iter() {
            assert_eq!(request.transaction_id, pending.plan.transaction_id);
            assert_eq!(
                request.runtime_incarnation,
                pending.plan.expected.as_ref().unwrap().incarnation
            );
        }
        server.abort();
        let _ = server.await;
    }
}

#[tokio::test]
async fn native_unknown_does_not_authorize_publication_without_its_exact_baseline() {
    for mismatch in ["missing", "generation", "pairing"] {
        let (runtime, _dir, calls) = crate::runtime::proxy::tests::test_runtime_recording();
        runtime
            .config
            .save_full(&runnable_config_fixture())
            .unwrap();
        let running = runtime.config.current().unwrap();
        let original = ts_pending_raw_fixture(&runtime, running.clone());
        runtime.capture_runtime_config_baseline(
            original.generation,
            original.deps.clone(),
            original.generated.clone(),
            original.typed.clone(),
            original.pairing.clone(),
        );
        *runtime.current_config.write().unwrap() = Some(running.clone());
        *runtime.startup_snapshot.write().unwrap() = Some(running.clone());
        let mut desired = running.clone();
        desired["logLevel"] = json!("debug");
        runtime.config.save_full(&desired).unwrap();
        let pending = ts_pending_raw_fixture(&runtime, runtime.config.current().unwrap());
        assert_ne!(pending.desired, running);
        assert!(pending.deletion_scope.is_empty());
        assert!(pending.host_plan.is_none());
        assert!(!pending.published);
        {
            let mut baseline = runtime.runtime_config_baseline.write().unwrap();
            let actual = baseline.as_ref().unwrap();
            assert_eq!(actual.generation, pending.generation);
            assert_eq!(actual.pairing, pending.pairing);
            match mismatch {
                "missing" => *baseline = None,
                "generation" => baseline.as_mut().unwrap().generation += 1,
                "pairing" => {
                    baseline
                        .as_mut()
                        .unwrap()
                        .pairing
                        .implementation_manifest_digest = "b".repeat(64)
                }
                _ => unreachable!(),
            }
        }
        runtime.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
        let result = runtime
            .settle_runtime_operation(&pending, listener_retirement_receipt(&pending, "UNKNOWN"))
            .await;
        let result = runtime.remember_runtime_result(result);
        assert_original_native_debt(&result, &pending);
        assert_eq!(result.status, "unconfirmed", "{mismatch}");
        assert_eq!(result.core_state, Some("committed"));
        assert_eq!(result.configuration_durable, Some(true));
        assert!(result
            .reasons
            .iter()
            .any(|reason| reason.code == "RUNTIME_PUBLICATION_UNCONFIRMED"));
        assert!(runtime.restart_deferred.load(Ordering::SeqCst));
        assert_eq!(runtime.current_config_snapshot(), Some(running.clone()));
        assert_eq!(*runtime.startup_snapshot.read().unwrap(), Some(running));
        assert_eq!(runtime.config.current().unwrap(), pending.desired);
        assert!(result.host_effects.is_empty());
        let state = runtime.runtime_config_apply.lock().unwrap();
        assert!(state.pending.is_some());
        assert!(!state.host.has_in_flight());
        assert_eq!(state.native_retirements.len(), 1);
        assert_original_native_debt(
            &state
                .core_receipt_for(&pending.plan.transaction_id, pending.generation)
                .unwrap(),
            &pending,
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}

fn egress_config(selected: &str) -> UserConfig {
    serde_json::from_value(json!({
        "proxyMode": "smart",
        "selectedServerId": selected,
        "servers": [
            {"id": "s1", "name": "proxy", "protocol": "http", "address": "proxy.example", "port": 443},
            {"id": "ts", "name": "mesh", "protocol": "tailscale", "address": "", "port": 0},
        ],
    }))
    .unwrap()
}

type EgressFactsEdit = fn(&mut SubscriptionEgressFacts<'_>);

fn egress_facts<'a>(
    startup: &'a UserConfig,
    current: &'a UserConfig,
) -> SubscriptionEgressFacts<'a> {
    SubscriptionEgressFacts {
        running: true,
        generation: 3,
        pid: 42,
        start_time: Some(7),
        port: 18_080,
        login_fallback_engaged: false,
        reconcile_required: false,
        selector_calibrated: true,
        graph_published: true,
        dual_mode_graph: false,
        observed_active: paired_capabilities().active,
        selector_epoch: Some(5),
        startup: Some(startup),
        current: Some(current),
    }
}

/// T2：任一出口无法证明经代理的运行态事实都让见证为 `None`（W1、W3、W4、W7）。
#[test]
fn subscription_egress_requires_every_running_fact_to_prove_a_proxy() {
    let node = egress_config("s1");
    assert!(subscription_egress_from(egress_facts(&node, &node)).is_some());

    let unproven: [(&str, EgressFactsEdit); 8] = [
        ("core stopped", |f| f.running = false),
        ("no subscription port", |f| f.port = 0),
        ("login fallback engaged (W3)", |f| {
            f.login_fallback_engaged = true
        }),
        ("selector out of sync with intent", |f| {
            f.reconcile_required = true
        }),
        ("selector not read back this generation (F5-1)", |f| {
            f.selector_calibrated = false
        }),
        ("runtime graph unpublished (W7)", |f| {
            f.graph_published = false
        }),
        ("egress write in flight", |f| f.selector_epoch = None),
        ("no running config", |f| f.current = None),
    ];
    for (why, unprove) in unproven {
        let mut facts = egress_facts(&node, &node);
        unprove(&mut facts);
        assert!(subscription_egress_from(facts).is_none(), "{why}");
    }

    // W4: the generated route ended at `direct` regardless of the later selection.
    let mut direct_mode = node.clone();
    direct_mode.proxy_mode = ProxyMode::Direct;
    let block = egress_config("__block__");
    let mut no_servers = egress_config("__direct__");
    no_servers.servers.clear();
    for (why, startup) in [
        ("direct mode", &direct_mode),
        ("block exemption", &block),
        ("empty selector", &no_servers),
    ] {
        assert!(
            subscription_egress_from(egress_facts(startup, &node)).is_none(),
            "{why}"
        );
    }
    // A2: started on the direct sentinel, then hot switched onto a node.
    let started_direct = egress_config("__direct__");
    assert!(subscription_egress_from(egress_facts(&started_direct, &node)).is_some());

    // W1: the running selection is direct, or a mesh exit without internet.
    let mesh = egress_config("ts");
    assert!(
        polaris_config_engine::builder::route::mesh_selected_exit_falls_back_to_direct(&mesh),
        "前提：ts 是不出网的组网节点"
    );
    for current in [&started_direct, &mesh] {
        assert!(subscription_egress_from(egress_facts(&node, current)).is_none());
    }

    // Android dual mode: started on the mesh exit, clash mode later moved to a normal node.
    let dual = |startup, current| {
        let mut facts = egress_facts(startup, current);
        facts.dual_mode_graph = true;
        subscription_egress_from(facts)
    };
    assert!(dual(&mesh, &node).is_some());
    assert!(dual(&mesh, &mesh).is_none());
    // Single-mode graph started on mesh fallback keeps a literal `direct` subscription route,
    // even after reconcile moves the current selection to a normal node.
    assert!(subscription_egress_from(egress_facts(&mesh, &node)).is_none());
}

/// T3：token 复核。代次、栅栏 epoch、已发布图任一变化都判不通过。
#[test]
fn subscription_egress_token_detects_restart_write_and_graph_change() {
    let node = egress_config("s1");
    let token = subscription_egress_from(egress_facts(&node, &node)).unwrap();
    assert_eq!(
        subscription_egress_from(egress_facts(&node, &node)).as_ref(),
        Some(&token)
    );
    let changes: [(&str, EgressFactsEdit); 3] = [
        ("selector epoch", |f| f.selector_epoch = Some(6)),
        ("observed graph", |f| f.observed_active = None),
        ("core generation", |f| f.generation = 4),
    ];
    for (why, change) in changes {
        let mut facts = egress_facts(&node, &node);
        change(&mut facts);
        let latest = subscription_egress_from(facts);
        assert!(latest.is_some(), "{why}: still proxied");
        assert_ne!(latest.as_ref(), Some(&token), "{why}");
    }
}

fn ts_scope_config(nodes: &[(&str, &str)]) -> SingBoxConfig {
    let mut config = ts_pending_fixture_config();
    config.endpoints = Some(
        nodes
            .iter()
            .map(|(tag, id)| polaris_config_engine::singbox::Endpoint {
                type_field: "tailscale".into(),
                tag: (*tag).into(),
                state_directory: Some(format!("/config/tailscale/{id}")),
                ..Default::default()
            })
            .collect(),
    );
    config
}

fn ts_pending_fixture_config() -> SingBoxConfig {
    let (rt, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    ts_pending_fixture(&rt, "https://one.example").generated
}

#[test]
fn tailscale_scope_diff_names_added_and_removed_nodes() {
    let accepted = ts_scope_config(&[("one", "a"), ("two", "b")]);
    let candidate = ts_scope_config(&[("one", "a"), ("three", "c")]);
    let added: Vec<_> = new_tailscale_state_scopes(&accepted, &candidate)
        .filter_map(tailscale_node_id)
        .collect();
    assert_eq!(added, ["c"]);
    assert_eq!(removed_tailscale_state_scopes(&accepted, &candidate), ["b"]);
    // An in-place change shows up on both sides; admission keeps the restart.
    let renamed = ts_scope_config(&[("uno", "a"), ("two", "b")]);
    assert_eq!(removed_tailscale_state_scopes(&accepted, &renamed), ["a"]);
    assert_eq!(new_tailscale_state_scopes(&accepted, &renamed).count(), 1);
    assert!(removed_tailscale_state_scopes(&accepted, &accepted).is_empty());
}

#[test]
fn ios_managed_tailscale_add_requires_logical_scope_and_no_ssh() {
    use std::path::Path;
    let root = if cfg!(windows) {
        Path::new(r"C:\config")
    } else {
        Path::new("/config")
    };
    let logical = root.join("tailscale").join("test");
    let mut endpoint = polaris_config_engine::singbox::Endpoint {
        state_directory: Some(logical.to_string_lossy().into_owned()),
        taildrop_directory: Some(logical.join("received").to_string_lossy().into_owned()),
        ..Default::default()
    };
    assert!(ios_tailscale_endpoint_manageable(root, &endpoint));
    endpoint.ssh_server = Some(true);
    assert!(!ios_tailscale_endpoint_manageable(root, &endpoint));
    endpoint.ssh_server = None;
    endpoint.taildrop_directory = Some(root.join("received").to_string_lossy().into_owned());
    assert!(!ios_tailscale_endpoint_manageable(root, &endpoint));
    let outside = root.join("tailscale-g4-v1").join("test");
    endpoint.state_directory = Some(outside.to_string_lossy().into_owned());
    endpoint.taildrop_directory = Some(outside.join("received").to_string_lossy().into_owned());
    assert!(!ios_tailscale_endpoint_manageable(root, &endpoint));
}

#[test]
fn deferred_result_names_each_waited_node_with_a_stable_code() {
    let ids = ["a".to_owned(), "b".to_owned()];
    let result = tailscale_deferred(BusyReason::RetirementPending, &ids);
    assert_eq!(result.status, "deferred");
    assert!(!result.restart_required);
    assert_eq!(
        result
            .reasons
            .iter()
            .map(|reason| (reason.code, reason.path.as_str()))
            .collect::<Vec<_>>(),
        [
            ("tailscaleRetirementPending", "endpoints.tailscale.a"),
            ("tailscaleRetirementPending", "endpoints.tailscale.b"),
        ]
    );
    for (reason, code) in [
        (BusyReason::StateBusy, "tailscaleStateBusy"),
        (BusyReason::LoginInFlight, "tailscaleLoginInFlight"),
        (BusyReason::ApplyInFlight, "tailscaleApplyInFlight"),
    ] {
        assert_eq!(reason.code(), code);
    }
    assert_eq!(
        tailscale_claim_unknown().reasons[0].code,
        "tailscaleClaimUnknown"
    );
}

#[cfg(not(target_os = "android"))]
#[tokio::test]
async fn tailscale_login_waits_for_the_saved_profile_and_its_durable_core_claim() {
    use crate::runtime::proxy::lifecycle::LifecycleAttribution;
    use crate::runtime::proxy::ProxyLifecycleEvent;
    let (rt, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut pending = ts_pending_fixture(&rt, "https://one.example");
    rt.config.save_full(&pending.candidate).unwrap();
    let saved = rt.config.current().unwrap();
    let owner = StagedSaveOwner::capture(&rt, rt.config.saved_revision());
    pending.saved_revision = Some(owner.revision);
    let mut initial = RuntimeApplyResult::status("unconfirmed");
    initial.transaction_id = Some(pending.plan.transaction_id.clone());
    let token = rt.mesh.mint_tailscale_main_birth();
    let gate = rt.mesh.tailscale_state_gate().await;
    {
        let mut main = rt
            .mesh
            .reserve_tailscale_main_states(&json!({}), &gate, token.clone())
            .await
            .unwrap();
        main.arm_external_start();
    }
    let endpoint = serde_json::to_value(&pending.generated.endpoints.as_ref().unwrap()[0]).unwrap();
    let mut claim = rt
        .mesh
        .reserve_tailscale_runtime(
            &gate,
            &token,
            TxnKey {
                transaction_id: pending.plan.transaction_id.clone(),
                generation: owner.generation,
            },
            &[endpoint],
            &[],
        )
        .unwrap();
    rt.mesh.arm_tailscale_runtime(&mut claim).unwrap();
    drop(gate);

    *rt.current_config.write().unwrap() = Some(saved.clone());
    rt.runtime_config_apply.lock().unwrap().pending = Some(pending.clone());
    let mut wait =
        Box::pin(rt.await_tailscale_profile_apply(&saved["servers"][0], owner, &initial, None));
    let assert_waiting = |result: std::task::Poll<Option<u64>>| {
        assert!(result.is_pending());
        std::task::Poll::Ready(())
    };
    std::future::poll_fn(|cx| assert_waiting(std::future::Future::poll(wait.as_mut(), cx))).await;
    assert!(rt.mesh.settle_tailscale_runtime(&claim, Settle::Committed));
    rt.push_pending_changes();
    std::future::poll_fn(|cx| assert_waiting(std::future::Future::poll(wait.as_mut(), cx))).await;

    rt.runtime_config_apply.lock().unwrap().pending = None;
    rt.push_pending_changes();
    assert_eq!(wait.await, Some(owner.generation));

    let mut deferred = tailscale_deferred(BusyReason::StateBusy, &["ts".into()]);
    deferred.tailscale_replay = Some(7);
    rt.runtime_config_apply.lock().unwrap().pending = Some(pending);
    let mut wait =
        Box::pin(rt.await_tailscale_profile_apply(&saved["servers"][0], owner, &deferred, None));
    std::future::poll_fn(|cx| assert_waiting(std::future::Future::poll(wait.as_mut(), cx))).await;
    let successor = rt.gate.bump_generation();
    rt.status.write().unwrap().main_generation = successor;
    rt.runtime_config_apply.lock().unwrap().pending = None;
    let mut rebuilt = RuntimeApplyResult::status("applied");
    rebuilt.apply_id = Some(42);
    rt.runtime_apply_events.send_modify(|observed| {
        observed.tailscale_rebuild = Some(TailscaleRebuildReceipt {
            owner,
            origin: TailscaleRebuildOrigin::Replay(7),
            apply_id: 42,
        });
    });
    rt.push_lifecycle(
        &ProxyLifecycleEvent::ready()
            .attributed(LifecycleAttribution::restart(Some(42)), successor),
    );
    assert_eq!(wait.await, Some(successor));
    assert_eq!(
        rt.await_tailscale_profile_apply(&saved["servers"][0], owner, &initial, None)
            .await,
        None,
        "the same saved revision never lends an unrelated restart its authority"
    );
    rt.runtime_apply_events.send_modify(|observed| {
        observed.tailscale_rebuild = Some(TailscaleRebuildReceipt {
            owner,
            origin: TailscaleRebuildOrigin::Transaction {
                id: initial.transaction_id.clone().unwrap(),
                replay: deferred.tailscale_replay,
            },
            apply_id: 42,
        });
    });
    assert_eq!(
        rt.await_tailscale_profile_apply(&saved["servers"][0], owner, &initial, None)
            .await,
        Some(successor)
    );
    for receipt in [&deferred, &rebuilt] {
        assert_eq!(
            rt.await_tailscale_profile_apply(&saved["servers"][0], owner, receipt, None)
                .await,
            Some(successor)
        );
    }

    let stopped = rt.gate.bump_generation();
    rt.push_lifecycle(
        &ProxyLifecycleEvent::stopped().attributed(LifecycleAttribution::STOP, stopped),
    );
    let restarted = rt.gate.bump_generation();
    rt.status.write().unwrap().main_generation = restarted;
    rt.push_lifecycle(
        &ProxyLifecycleEvent::ready().attributed(LifecycleAttribution::restart(None), restarted),
    );
    // A later Ready can replace explicit Stop in the watch before the waiter is polled.
    for receipt in [&initial, &deferred, &rebuilt] {
        assert_eq!(
            rt.await_tailscale_profile_apply(&saved["servers"][0], owner, receipt, None)
                .await,
            None
        );
    }

    rt.config.set_value("logLevel", json!("debug")).unwrap();
    assert_eq!(
        rt.await_tailscale_profile_apply(&saved["servers"][0], owner, &rebuilt, None)
            .await,
        None
    );
}

/// 宿主转发翻转让已保存 MAC 过滤的 TUN 在降级与完整之间切换：Core 原地替换 tun-in，
/// 所以网络变化只热应用，不排重启。
#[cfg(target_os = "linux")]
#[tokio::test]
async fn forwarding_change_hot_applies_tun_without_restart() {
    let (rt, _dir, _calls) = crate::runtime::proxy::tests::test_runtime_recording();
    let mut saved = runnable_config_fixture();
    saved["proxyModeType"] = json!("tun");
    saved["tunConfig"] = serde_json::to_value(
        polaris_config_engine::user_config::tun_config::TunModeConfig::default(),
    )
    .unwrap();
    saved["tunConfig"]["macFilterMode"] = json!("exclude");
    saved["tunConfig"]["macFilterList"] = json!(["00:11:22:33:44:55"]);
    rt.config.save_full(&saved).unwrap();
    let saved = rt.config.current().unwrap();
    *rt.current_config.write().unwrap() = Some(saved.clone());
    rt.status.write().unwrap().running = true;
    let typed: UserConfig = serde_json::from_value(saved.clone()).unwrap();
    let deps = rt.generate_deps(19090, 0, 0, None, &[], &saved);
    let mut generated =
        polaris_config_engine::builder::generate_sing_box_config(&typed, &BTreeMap::new(), &deps)
            .unwrap();
    // 在跑的 TUN 取本机转发事实所选形态的反面，转发变化由此成立。
    super::super::lan_gateway::check(&mut generated, "linux").unwrap();
    for tun in generated
        .inbounds
        .iter_mut()
        .filter(|row| row.type_field == "tun")
    {
        tun.include_interface = match tun.include_interface {
            Some(_) => None,
            None => Some(vec!["lo".into()]),
        };
    }
    assert!(super::super::lan_gateway::forwarding_changed(
        &typed, &generated, "linux"
    ));
    let generation = rt.core_generation();
    rt.capture_runtime_config_baseline(
        generation,
        deps,
        generated,
        typed,
        observe_runtime_pairing(&paired_capabilities()).unwrap(),
    );
    assert!(rt.debounced.is_current_ticket(0));
    // 热应用排在切换串行锁后面；先占住锁，看它是否被排上。
    let serial = rt.switch_serial.lock().await;
    let holders = Arc::strong_count(&rt);
    rt.handle_network_change(Default::default(), generation)
        .await;
    assert!(rt.debounced.is_current_ticket(0), "转发变化不排重启");
    assert_eq!(
        Arc::strong_count(&rt),
        holders + 1,
        "转发变化排上一次热应用"
    );
    drop(serial);
}
