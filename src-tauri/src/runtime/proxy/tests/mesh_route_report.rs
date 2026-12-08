use super::*;
use crate::runtime::tailscale_status::{TailscaleStatusDetails, TailscaleStatusEvent};
use polaris_config_engine::builder::endpoint_routes::{
    ForceRouteLeg, MeshRouteCandidate, MeshRouteEmissionCandidate, MeshRouteLoadEvidence,
    MeshRouteScope, MeshRouteSource, MeshRouteUnknownReason, SourcedCidr,
};
use polaris_config_engine::user_config::app_config::UserConfig;

fn ts_config(ids: &[&str], resolve_by_name: bool) -> (serde_json::Value, UserConfig) {
    let servers: Vec<_> = ids
        .iter()
        .map(|id| {
            serde_json::json!({
                "id": id,
                "name": id,
                "protocol": "tailscale",
                "tailscaleSettings": { "resolveByName": resolve_by_name }
            })
        })
        .collect();
    let raw = serde_json::json!({
        "servers": servers,
        "selectedServerId": "__direct__",
        "proxyMode": "smart",
        "proxyModeType": "tun"
    });
    let config = serde_json::from_value(raw.clone()).unwrap();
    (raw, config)
}

fn status_frame(id: &str, address: &str) -> TailscaleStatusEvent {
    TailscaleStatusEvent {
        server_id: id.into(),
        backend_state: "Running".into(),
        logged_in: true,
        auth_url: None,
        tailscale_ips: vec![address.into()],
        expired: false,
        peers: Vec::new(),
        details: TailscaleStatusDetails::default(),
        can_share_files: false,
        waiting_file_count: 0,
        receiving_file_count: 0,
        unread_file_count: 0,
    }
}

#[tokio::test]
async fn final_gate_inline_absorption_keeps_unemitted_request() {
    let (rt, dir) = test_runtime();
    let (mut raw, _) = ts_config(&["ts-a", "ts-b"], false);
    // Absorption requires two real, identical declarations, not unknown cold hosts.
    for server in raw["servers"].as_array_mut().unwrap() {
        server["tailscaleSettings"]["routes"] = serde_json::json!(["10.44.0.0/24"]);
    }
    let config: UserConfig = serde_json::from_value(raw.clone()).unwrap();
    let mut deps = rt.generate_deps(9090, 0, 0, None, &[], &raw);
    // Metadata-only fixture: no selected Core or Helper DNS ownership.
    deps.linux_resolved_external = false;
    let core_path = dir.join("core.json");
    let mut peeled = BTreeMap::new();
    let gate = rt
        .generate_and_gate_with_runtime_bindings(
            &config,
            &deps,
            &core_path,
            None,
            &mut peeled,
            &mut BTreeSet::new(),
            &BTreeMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(gate.mesh_route_candidates.len(), 2);
    assert_eq!(
        gate.mesh_route_candidates[1].candidate.leg,
        ForceRouteLeg::Inline
    );
    assert!(gate.mesh_route_candidates[1].emitted_inline.is_empty());
    let candidates_during_write = gate.mesh_route_candidates.clone();
    let core_before = std::fs::read_to_string(&core_path).unwrap();
    let evidence = rt.prepare_mesh_route_run(
        gate.mesh_route_candidates,
        gate.mesh_route_total_candidate_count,
        gate.mesh_route_diagnostics_limited,
        gate.mesh_route_dns_owner_server_id.clone(),
        &gate.invalid_nodes,
        &config,
        &raw,
        &gate.config,
        Some(&core_path),
        &gate.config_json,
        rt.gate.generation(),
    );
    assert_eq!(evidence.load_evidence, MeshRouteLoadEvidence::Unknown);
    assert!(evidence.candidates[1].candidate.generated);
    rt.publish_mesh_route_run(evidence, 9, false);
    *rt.status.write().unwrap() = ProxyStatus {
        running: true,
        start_time: Some(9),
        ..Default::default()
    };
    let report = rt.mesh_route_report(None).report;
    assert_eq!(report.snapshot.scope, MeshRouteScope::Applied);
    assert_eq!(
        report.results[1].coverage,
        polaris_config_engine::builder::endpoint_routes::MeshRouteCoverage::None
    );
    assert_eq!(report.results[1].effective, Some(Vec::new()));
    assert!(!report.results[1].requested.is_empty());
    assert_eq!(
        report.results[1]
            .requested
            .iter()
            .map(|entry| entry.cidr.as_str())
            .collect::<Vec<_>>(),
        vec!["10.44.0.0/24"]
    );
    assert_eq!(report.results[1].blocked_by[0].server_id, "ts-a");
    assert_eq!(std::fs::read_to_string(&core_path).unwrap(), core_before);

    // 取材时写者已进入奇数代；即使 ready 前写完，也不能补授加载 ACK。
    rt.tailnet_file_write_epoch.fetch_add(1, Ordering::SeqCst);
    let prepared_during_write = rt.prepare_mesh_route_run(
        candidates_during_write,
        2,
        false,
        None,
        &[],
        &config,
        &raw,
        &gate.config,
        Some(&core_path),
        &gate.config_json,
        rt.gate.generation(),
    );
    assert_eq!(
        prepared_during_write.load_evidence,
        MeshRouteLoadEvidence::FileWrittenUnacknowledged
    );
    rt.tailnet_file_write_epoch.fetch_add(1, Ordering::SeqCst);
    rt.publish_mesh_route_run(prepared_during_write, 9, false);
    let unacknowledged = rt.mesh_route_report(None).report;
    assert_eq!(
        unacknowledged.snapshot.scope,
        MeshRouteScope::PersistedUnknown
    );
    assert_eq!(unacknowledged.results[1].effective, None);
}

#[tokio::test]
async fn final_gate_external_reads_retained_file_not_new_observation_projection() {
    let (rt, dir) = test_runtime();
    let (raw, config) = ts_config(&["ts-a"], true);
    super::tailnet_rules::prepare_tailnet_fixture(&rt, &config).await;
    super::tailnet_rules::sync_fixture(&rt, &[status_frame("ts-a", "32.0.0.28")]);
    let rule_path = rt.tailnet_rules_dir().join(format!(
        "{}.json",
        polaris_config_engine::builder::endpoint_routes::tailnet_rule_file_base("ts-a")
    ));
    let rule_before = std::fs::read_to_string(&rule_path).unwrap();
    assert!(!rule_before.contains("100.64.0.0/10"));
    assert!(rule_before.contains("32.0.0.28/32"));
    let mut deps = rt.generate_deps(9090, 0, 0, None, &[], &raw);
    // Metadata-only fixture: no selected Core or Helper DNS ownership.
    deps.linux_resolved_external = false;
    let core_path = dir.join("core.json");
    let mut peeled = BTreeMap::new();
    let gate = rt
        .generate_and_gate_with_runtime_bindings(
            &config,
            &deps,
            &core_path,
            None,
            &mut peeled,
            &mut BTreeSet::new(),
            &BTreeMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        gate.mesh_route_candidates[0].candidate.leg,
        ForceRouteLeg::ExternalRuleSet
    );
    let candidates_for_failure = gate.mesh_route_candidates.clone();
    let evidence = rt.prepare_mesh_route_run(
        gate.mesh_route_candidates,
        gate.mesh_route_total_candidate_count,
        gate.mesh_route_diagnostics_limited,
        gate.mesh_route_dns_owner_server_id.clone(),
        &gate.invalid_nodes,
        &config,
        &raw,
        &gate.config,
        Some(&core_path),
        &gate.config_json,
        rt.gate.generation(),
    );
    assert_eq!(evidence.load_evidence, MeshRouteLoadEvidence::Unknown);
    rt.publish_mesh_route_run(evidence, 11, false);
    *rt.status.write().unwrap() = ProxyStatus {
        running: true,
        start_time: Some(11),
        ..Default::default()
    };
    let report = rt.mesh_route_report(None).report;
    assert_eq!(report.snapshot.scope, MeshRouteScope::Applied);
    assert_eq!(report.snapshot.dns_owner_server_id.as_deref(), Some("ts-a"));
    assert!(!report.results[0]
        .requested
        .iter()
        .any(|entry| entry.cidr == "100.64.0.0/10"));
    assert!(report.results[0].requested.iter().any(|entry| {
        entry.cidr == "32.0.0.28/32" && entry.source == MeshRouteSource::Observed
    }));
    assert_eq!(std::fs::read_to_string(&rule_path).unwrap(), rule_before);

    // Mobile submits the gate bytes to the native owner before a restart
    // mirror exists. A same-run rule witness, not that mirror, settles startup.
    std::fs::remove_file(&core_path).unwrap();
    let submitted = rt.prepare_mesh_route_run(
        candidates_for_failure.clone(),
        1,
        false,
        gate.mesh_route_dns_owner_server_id.clone(),
        &[],
        &config,
        &raw,
        &gate.config,
        None,
        &gate.config_json,
        rt.gate.generation(),
    );
    assert!(submitted.eligible_for_ack);
    assert_eq!(submitted.file_baselines.len(), 1);
    use crate::runtime::proxy::mesh_route_report::submitted_mesh_rule_ack;
    use polaris_singbox_grpc::daemon::{RuleSetLoadStatus, RuleSetStatusResponse};
    let tag = polaris_config_engine::builder::endpoint_routes::tailnet_rule_file_base("ts-a");
    let digest = polaris_updater::sha256_hex(rule_before.as_bytes());
    let expected = BTreeMap::from([(tag.clone(), digest.clone())]);
    let mut status = RuleSetStatusResponse {
        instance_started_at_unix_nano: 17,
        rule_sets: vec![RuleSetLoadStatus {
            tag,
            active_digest: digest,
            revision: 1,
            watcher_state: "inline".into(),
            ..Default::default()
        }],
    };
    let inline = submitted_mesh_rule_ack(&expected, &status, 1);
    assert!(!inline);
    rt.publish_mesh_route_run(submitted.clone(), 11, inline);
    let unconfirmed = rt.mesh_route_report(Some(&raw));
    assert_eq!(
        unconfirmed.report.snapshot.scope,
        MeshRouteScope::PersistedUnknown
    );
    assert!(unconfirmed.matching_saved_config_version.is_none());
    {
        let slot = rt.mesh_route_run.read().unwrap();
        let pending = slot.as_ref().unwrap();
        assert!(pending.needs_submitted_rule_ack(pending.write_epoch));
    }
    status.rule_sets[0].watcher_state = "managed-source".into();
    assert!(!submitted_mesh_rule_ack(&expected, &status, 2));
    rt.publish_mesh_route_run(
        submitted,
        11,
        submitted_mesh_rule_ack(&expected, &status, 1),
    );
    let cold = rt.mesh_route_report(Some(&raw));
    assert_eq!(
        cold.report.snapshot.load_evidence,
        MeshRouteLoadEvidence::StartupReady
    );
    assert_eq!(cold.report.snapshot.scope, MeshRouteScope::Applied);
    assert_eq!(
        cold.matching_saved_config_version,
        cold.report.snapshot.config_version
    );
    {
        let slot = rt.mesh_route_run.read().unwrap();
        let acknowledged = slot.as_ref().unwrap();
        assert!(!acknowledged.needs_submitted_rule_ack(acknowledged.write_epoch));
    }
    assert!(!core_path.exists());

    // A learned peer changes the real source bytes without starting a new VPN.
    // Persisted bytes alone revoke the old claim until the full source is loaded.
    let updated = super::super::tailnet_rules::tailnet_rule_file_json(&[
        "32.0.0.28/32".into(),
        "32.0.0.29/32".into(),
    ]);
    let previous_revision = rt.mesh_route_source_revision(&rt.status());
    rt.write_tailnet_file_with_epoch(&rule_path, &updated, false)
        .unwrap();
    let changed_revision = rt.mesh_route_source_revision(&rt.status());
    assert_ne!(changed_revision, previous_revision);
    let changing = rt.mesh_route_report(Some(&raw));
    assert_eq!(
        changing.report.snapshot.scope,
        MeshRouteScope::PersistedUnknown
    );
    assert!(changing.matching_saved_config_version.is_none());
    let mut refresh = rt.mesh_route_run.read().unwrap().clone().unwrap();
    let files = crate::runtime::proxy::mesh_route_report::refreshed_mesh_rule_files(&refresh)
        .expect("real changed source");
    assert_eq!(files.len(), 1);
    let (retained_path, content) = files.first_key_value().unwrap();
    // The emitted path uses '/' even where the native fixture uses '\'.
    assert_eq!(
        std::fs::canonicalize(retained_path).unwrap(),
        std::fs::canonicalize(&rule_path).unwrap()
    );
    assert_eq!(content, &updated);
    let changed_digest = polaris_updater::sha256_hex(updated.as_bytes());
    let expected = BTreeMap::from([(status.rule_sets[0].tag.clone(), changed_digest.clone())]);
    assert!(!submitted_mesh_rule_ack(&expected, &status, 2));
    status.rule_sets[0].revision = 2;
    status.rule_sets[0].active_digest = changed_digest;
    assert!(submitted_mesh_rule_ack(&expected, &status, 2));
    let mut whole_group = expected;
    whole_group.insert(
        "another-source".into(),
        polaris_updater::sha256_hex(b"other bytes"),
    );
    assert!(!submitted_mesh_rule_ack(&whole_group, &status, 2));
    refresh.file_baselines = files;
    refresh.write_epoch = rt.tailnet_file_write_epoch.load(Ordering::SeqCst);
    refresh.eligible_for_ack = true;
    rt.publish_mesh_route_runtime_receipt(refresh);
    assert_eq!(
        rt.mesh_route_source_revision(&rt.status()),
        changed_revision
    );
    let recovered = rt.mesh_route_report(Some(&raw));
    assert_eq!(
        recovered.report.snapshot.load_evidence,
        MeshRouteLoadEvidence::RuntimeCommitted
    );
    assert_eq!(recovered.report.snapshot.scope, MeshRouteScope::Applied);
    assert!(recovered.matching_saved_config_version.is_some());
    assert!(recovered.report.results[0]
        .requested
        .iter()
        .any(|entry| entry.cidr == "32.0.0.29/32"));
    let token = rt.tailnet_context().map(|context| context.token);
    let generation = rt.gate.generation();
    assert!(rt.invalidate_tailnet_route_ack(generation, token));
    assert!(!rt.invalidate_tailnet_route_ack(generation, token));
    assert_eq!(rt.mesh_route_source_revision(&rt.status()), None);
    assert_eq!(
        changed_revision,
        Some(rt.tailnet_file_write_epoch.load(Ordering::SeqCst))
    );
    {
        let slot = rt.mesh_route_run.read().unwrap();
        let revoked = slot.as_ref().unwrap();
        assert!(!revoked.needs_submitted_rule_ack(revoked.write_epoch));
    }
    assert_eq!(
        rt.mesh_route_report(Some(&raw)).report.snapshot.scope,
        MeshRouteScope::PersistedUnknown
    );
    // Keep the existing tests of separately missing or unparseable disk rules.
    std::fs::write(&core_path, &gate.config_json).unwrap();

    std::fs::remove_file(&rule_path).unwrap();
    let failed = rt.mesh_route_report(None).report;
    assert_eq!(failed.snapshot.scope, MeshRouteScope::PersistedUnknown);
    assert_eq!(
        failed.snapshot.load_evidence,
        MeshRouteLoadEvidence::Unknown
    );
    assert_eq!(failed.results[0].effective, None);

    let missing_before_spawn = rt.prepare_mesh_route_run(
        candidates_for_failure.clone(),
        1,
        false,
        gate.mesh_route_dns_owner_server_id.clone(),
        &[],
        &config,
        &raw,
        &gate.config,
        Some(&core_path),
        &gate.config_json,
        rt.gate.generation(),
    );
    assert_eq!(
        missing_before_spawn.load_evidence,
        MeshRouteLoadEvidence::Unknown
    );
    assert!(!missing_before_spawn.eligible_for_ack);
    assert!(missing_before_spawn.candidates[0]
        .candidate
        .unknown_reasons
        .contains(&MeshRouteUnknownReason::FileReadFailed));
    assert_eq!(
        missing_before_spawn.candidates[0].candidate.match_cidrs,
        None
    );

    let oversized = format!(
        "{{\"version\":1,\"rules\":[{{\"ip_cidr\":[\"{}\"]}}]}}",
        "a".repeat(1024 * 1024)
    );
    std::fs::write(&rule_path, oversized).unwrap();
    let limited_before_spawn = rt.prepare_mesh_route_run(
        candidates_for_failure,
        1,
        false,
        gate.mesh_route_dns_owner_server_id.clone(),
        &[],
        &config,
        &raw,
        &gate.config,
        Some(&core_path),
        &gate.config_json,
        rt.gate.generation(),
    );
    assert_eq!(
        limited_before_spawn.load_evidence,
        MeshRouteLoadEvidence::Unknown
    );
    assert!(!limited_before_spawn.eligible_for_ack);
    assert!(limited_before_spawn.candidates[0]
        .candidate
        .unknown_reasons
        .contains(&MeshRouteUnknownReason::ResourceLimitExceeded));
}

#[tokio::test]
async fn dns_owner_exists_without_any_force_route_claimant() {
    let (rt, dir) = test_runtime();
    let (mut raw, _) = ts_config(&["ts-dns-only"], true);
    raw["servers"][0]["tailscaleSettings"]["alwaysRouteSubnets"] = serde_json::Value::Bool(false);
    let config: UserConfig = serde_json::from_value(raw.clone()).unwrap();
    let mut deps = rt.generate_deps(9090, 0, 0, None, &[], &raw);
    // Metadata-only fixture: no selected Core or Helper DNS ownership.
    deps.linux_resolved_external = false;
    let core_path = dir.join("core.json");
    let mut peeled = BTreeMap::new();
    let gate = rt
        .generate_and_gate_with_runtime_bindings(
            &config,
            &deps,
            &core_path,
            None,
            &mut peeled,
            &mut BTreeSet::new(),
            &BTreeMap::new(),
        )
        .await
        .unwrap();
    assert!(gate.mesh_route_candidates.is_empty());
    assert_eq!(gate.mesh_route_total_candidate_count, 0);
    assert_eq!(
        gate.mesh_route_dns_owner_server_id.as_deref(),
        Some("ts-dns-only")
    );
    let evidence = rt.prepare_mesh_route_run(
        gate.mesh_route_candidates,
        gate.mesh_route_total_candidate_count,
        gate.mesh_route_diagnostics_limited,
        gate.mesh_route_dns_owner_server_id,
        &gate.invalid_nodes,
        &config,
        &raw,
        &gate.config,
        Some(&core_path),
        &gate.config_json,
        rt.gate.generation(),
    );
    rt.publish_mesh_route_run(evidence, 13, false);
    *rt.status.write().unwrap() = ProxyStatus {
        running: true,
        start_time: Some(13),
        ..Default::default()
    };
    let report = rt.mesh_route_report(None).report;
    assert_eq!(report.snapshot.scope, MeshRouteScope::Applied);
    assert_eq!(
        report.snapshot.dns_owner_server_id.as_deref(),
        Some("ts-dns-only")
    );
    assert!(report.results.is_empty());
}

async fn dns_only_metadata_gate(
    rt: &ProxyRuntime,
    path: &std::path::Path,
) -> Result<GateOutcome, String> {
    let (mut raw, _) = ts_config(&["ts-dns-only"], true);
    raw["servers"][0]["tailscaleSettings"]["alwaysRouteSubnets"] = serde_json::Value::Bool(false);
    let config: UserConfig = serde_json::from_value(raw.clone()).unwrap();
    let mut deps = rt.generate_deps(9090, 0, 0, None, &[], &raw);
    // Metadata-only fixture: no selected Core or Helper DNS ownership.
    deps.linux_resolved_external = false;
    rt.generate_and_gate_with_runtime_bindings(
        &config,
        &deps,
        path,
        None,
        &mut BTreeMap::new(),
        &mut BTreeSet::new(),
        &BTreeMap::new(),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metadata_admission_is_instance_local_and_unknown_never_writes() {
    use polaris_core_supervisor::ValidationLifecycleError;

    for error in [
        ValidationLifecycleError::CleanupUnconfirmed(
            "a previous validation birth retains cleanup debt".into(),
        ),
        ValidationLifecycleError::Closing,
    ] {
        let (accepted_rt, accepted_dir) = test_runtime();
        let (rejected_rt, rejected_dir) = test_runtime();
        *rejected_rt.metadata_validation_admission.lock().unwrap() = Some(Err(error.clone()));
        let accepted_path = accepted_dir.join("accepted.json");
        let rejected_path = rejected_dir.join("rejected.json");
        let barrier = Arc::new(tokio::sync::Barrier::new(3));
        let accepted = tokio::spawn({
            let rt = Arc::clone(&accepted_rt);
            let path = accepted_path.clone();
            let barrier = Arc::clone(&barrier);
            async move {
                barrier.wait().await;
                dns_only_metadata_gate(&rt, &path).await
            }
        });
        let rejected = tokio::spawn({
            let rt = Arc::clone(&rejected_rt);
            let path = rejected_path.clone();
            let barrier = Arc::clone(&barrier);
            async move {
                barrier.wait().await;
                dns_only_metadata_gate(&rt, &path).await
            }
        });
        barrier.wait().await;
        let (accepted, rejected) = tokio::join!(accepted, rejected);
        let gate = accepted.unwrap().unwrap();
        assert_eq!(gate.checks_run, 0, "metadata must not claim a native check");
        assert!(gate.mesh_route_candidates.is_empty());
        assert_eq!(gate.mesh_route_total_candidate_count, 0);
        assert_eq!(
            gate.mesh_route_dns_owner_server_id.as_deref(),
            Some("ts-dns-only")
        );
        assert_eq!(
            std::fs::read_to_string(accepted_path).unwrap(),
            gate.config_json
        );
        let actual_error = match rejected.unwrap() {
            Err(error) => error,
            Ok(_) => panic!("unconfirmed/closing admission must abort metadata generation"),
        };
        assert_eq!(actual_error, error.to_string());
        assert!(
            !rejected_path.exists(),
            "rejection must precede config write"
        );
        assert!(rejected_rt.mesh_route_run.read().unwrap().is_none());
        assert!(!rejected_rt.status().running);
    }
}

#[test]
fn native_binary_never_selects_metadata_admission_fixture() {
    use polaris_core_supervisor::ValidationLifecycleError;

    let (rt, dir) = test_runtime();
    let binary = dir.join("not-a-native-backend");
    assert!(!binary.exists()); // Only a path is passed; this control never spawns it.
    for outcome in [
        Ok(()),
        Err(ValidationLifecycleError::Closing),
        Err(ValidationLifecycleError::CleanupUnconfirmed(
            "fixture debt".into(),
        )),
    ] {
        *rt.metadata_validation_admission.lock().unwrap() = Some(outcome.clone());
        assert_eq!(
            rt.metadata_validation_admission_fixture(None).unwrap(),
            Some(outcome)
        );
        assert_eq!(
            rt.metadata_validation_admission_fixture(Some(&binary))
                .unwrap(),
            None
        );
    }
    *rt.metadata_validation_admission.lock().unwrap() = None;
    assert_eq!(
        rt.metadata_validation_admission_fixture(None).unwrap(),
        None
    );
}

fn candidate(path: &std::path::Path) -> MeshRouteEmissionCandidate {
    MeshRouteEmissionCandidate {
        candidate: MeshRouteCandidate {
            server_id: "ts-a".into(),
            tag: "endpoint-ts-a".into(),
            leg: ForceRouteLeg::ExternalRuleSet,
            generated: true,
            generation_reason: None,
            engaged_reason: "alwaysRouteSubnets".into(),
            configured_cidrs: vec!["10.1.0.0/16".into()],
            observed_hosts: Vec::new(),
            referenced_file: None,
            match_cidrs: Some(vec![SourcedCidr {
                cidr: "10.1.0.0/16".into(),
                source: MeshRouteSource::Declared,
            }]),
            unknown_reasons: Vec::new(),
        },
        external_path: Some(path.to_string_lossy().into_owned()),
        emitted_inline: Vec::new(),
    }
}

fn ready_evidence(
    rt: &ProxyRuntime,
    core_path: &std::path::Path,
    rule_path: &std::path::Path,
    rule_content: &str,
) -> MeshRouteRunEvidence {
    MeshRouteRunEvidence {
        config_binding: crate::commands::config::MeshRouteConfigBinding::new(
            &serde_json::json!({"servers": []}),
        ),
        candidates: vec![candidate(rule_path)],
        total_candidate_count: 1,
        diagnostics_limited: false,
        file_baselines: BTreeMap::from([(
            rule_path.to_string_lossy().into_owned(),
            rule_content.into(),
        )]),
        core_config_path: Some(core_path.to_string_lossy().into_owned()),
        core_config_sha256: Some(polaris_updater::verify::sha256_hex(b"{}")),
        write_epoch: rt.tailnet_file_write_epoch.load(Ordering::SeqCst),
        config_generation: None,
        tailnet_token: rt.tailnet_context().map(|context| context.token),
        run_generation: rt.gate.generation(),
        ready_at_ms: None,
        load_evidence: MeshRouteLoadEvidence::Unknown,
        eligible_for_ack: true,
        dns_owner_server_id: None,
        preceding_exceptions: Vec::new(),
    }
}

#[test]
fn startup_ack_is_revoked_even_when_file_content_is_restored() {
    let (rt, dir) = test_runtime();
    let core_path = dir.join("config.json");
    let rule_path = dir.join("tailnet.json");
    let original = super::super::tailnet_rules::tailnet_rule_file_json(&["10.1.0.0/16".into()]);
    std::fs::write(&core_path, "{}").unwrap();
    std::fs::write(&rule_path, &original).unwrap();
    let evidence = ready_evidence(&rt, &core_path, &rule_path, &original);
    rt.publish_mesh_route_run(evidence, 7, false);
    *rt.status.write().unwrap() = ProxyStatus {
        running: true,
        start_time: Some(7),
        ..Default::default()
    };
    let applied = rt.mesh_route_report(None).report;
    assert_eq!(applied.snapshot.scope, MeshRouteScope::Applied);
    assert_eq!(
        applied.results[0].effective,
        Some(vec!["10.1.0.0/16".into()])
    );

    let changed = super::super::tailnet_rules::tailnet_rule_file_json(&["10.2.0.0/16".into()]);
    rt.write_tailnet_file_with_epoch(&rule_path, &changed, false)
        .unwrap();
    rt.write_tailnet_file_with_epoch(&rule_path, &original, false)
        .unwrap();
    let restored = rt.mesh_route_report(None).report;
    assert_eq!(restored.snapshot.scope, MeshRouteScope::PersistedUnknown);
    assert_eq!(
        restored.snapshot.load_evidence,
        MeshRouteLoadEvidence::FileWrittenUnacknowledged
    );
    assert_eq!(restored.results[0].effective, None);
    assert!(restored.results[0].blocked_by.is_empty());

    rt.set_error("synthetic core failure", "TEST");
    let failed = rt.mesh_route_report(None).report;
    assert_eq!(
        failed.snapshot.load_evidence,
        MeshRouteLoadEvidence::Unknown
    );
    assert!(failed.results.is_empty());
    assert!(failed.unknown_reasons.is_empty());
}

#[test]
fn externally_changed_file_cannot_regain_startup_ack_after_restore() {
    let (rt, dir) = test_runtime();
    let core_path = dir.join("config.json");
    let rule_path = dir.join("tailnet.json");
    let original = super::super::tailnet_rules::tailnet_rule_file_json(&["10.1.0.0/16".into()]);
    std::fs::write(&core_path, "{}").unwrap();
    std::fs::write(&rule_path, &original).unwrap();
    rt.publish_mesh_route_run(
        ready_evidence(&rt, &core_path, &rule_path, &original),
        7,
        false,
    );
    *rt.status.write().unwrap() = ProxyStatus {
        running: true,
        start_time: Some(7),
        ..Default::default()
    };
    assert_eq!(
        rt.mesh_route_report(None).report.snapshot.scope,
        MeshRouteScope::Applied
    );

    let changed = super::super::tailnet_rules::tailnet_rule_file_json(&["10.2.0.0/16".into()]);
    std::fs::write(&rule_path, changed).unwrap();
    let changed_report = rt.mesh_route_report(None).report;
    assert_eq!(
        changed_report.snapshot.scope,
        MeshRouteScope::PersistedUnknown
    );
    assert_eq!(
        changed_report.snapshot.load_evidence,
        MeshRouteLoadEvidence::FileWrittenUnacknowledged
    );
    assert_eq!(changed_report.results[0].effective, None);
    assert_eq!(rt.tailnet_file_write_epoch.load(Ordering::SeqCst), 0);

    std::fs::write(&rule_path, original).unwrap();
    let restored = rt.mesh_route_report(None).report;
    assert_eq!(restored.snapshot.scope, MeshRouteScope::PersistedUnknown);
    assert_eq!(
        restored.snapshot.load_evidence,
        MeshRouteLoadEvidence::FileWrittenUnacknowledged
    );
    assert_eq!(restored.results[0].effective, None);
}

#[test]
fn unreadable_core_artifact_cannot_regain_startup_ack_after_restore() {
    let (rt, dir) = test_runtime();
    let core_path = dir.join("config.json");
    let rule_path = dir.join("tailnet.json");
    let original = super::super::tailnet_rules::tailnet_rule_file_json(&["10.1.0.0/16".into()]);
    std::fs::write(&core_path, "{}").unwrap();
    std::fs::write(&rule_path, &original).unwrap();
    rt.publish_mesh_route_run(
        ready_evidence(&rt, &core_path, &rule_path, &original),
        7,
        false,
    );
    *rt.status.write().unwrap() = ProxyStatus {
        running: true,
        start_time: Some(7),
        ..Default::default()
    };
    assert_eq!(
        rt.mesh_route_report(None).report.snapshot.scope,
        MeshRouteScope::Applied
    );

    std::fs::remove_file(&core_path).unwrap();
    let missing = rt.mesh_route_report(None).report;
    assert_eq!(missing.snapshot.scope, MeshRouteScope::PersistedUnknown);
    assert_eq!(
        missing.snapshot.load_evidence,
        MeshRouteLoadEvidence::Unknown
    );

    std::fs::write(&core_path, "{}").unwrap();
    let restored = rt.mesh_route_report(None).report;
    assert_eq!(restored.snapshot.scope, MeshRouteScope::PersistedUnknown);
    assert_eq!(
        restored.snapshot.load_evidence,
        MeshRouteLoadEvidence::Unknown
    );
    assert_eq!(restored.results[0].effective, None);
}

#[test]
fn earlier_report_cannot_use_an_ack_revoked_by_another_reader() {
    let (rt, dir) = test_runtime();
    let core_path = dir.join("config.json");
    let rule_path = dir.join("tailnet.json");
    let original = super::super::tailnet_rules::tailnet_rule_file_json(&["10.1.0.0/16".into()]);
    std::fs::write(&core_path, "{}").unwrap();
    std::fs::write(&rule_path, &original).unwrap();
    rt.publish_mesh_route_run(
        ready_evidence(&rt, &core_path, &rule_path, &original),
        7,
        false,
    );
    *rt.status.write().unwrap() = ProxyStatus {
        running: true,
        start_time: Some(7),
        ..Default::default()
    };

    // Pause the first report just before its final ACK check. A second report
    // observes the external change and revokes the stored claim.
    let old_evidence = rt.mesh_route_run.read().unwrap().as_ref().unwrap().clone();
    let mut old_snapshot = rt.mesh_route_report(None).report.snapshot;
    assert_eq!(old_snapshot.scope, MeshRouteScope::Applied);
    let initial_snapshot = old_snapshot.clone();
    let changed = super::super::tailnet_rules::tailnet_rule_file_json(&["10.2.0.0/16".into()]);
    std::fs::write(&rule_path, changed).unwrap();
    assert_eq!(
        rt.mesh_route_report(None).report.snapshot.scope,
        MeshRouteScope::PersistedUnknown
    );
    rt.reconcile_mesh_route_report_ack(&old_evidence, &mut old_snapshot);
    assert_eq!(old_snapshot.scope, MeshRouteScope::PersistedUnknown);
    assert_eq!(
        old_snapshot.load_evidence,
        MeshRouteLoadEvidence::FileWrittenUnacknowledged
    );

    // An old reader cannot revoke or regain a replacement startup's claim.
    let mut new_run = ready_evidence(&rt, &core_path, &rule_path, &original);
    new_run.run_generation += 1;
    new_run.ready_at_ms = Some(8);
    new_run.load_evidence = MeshRouteLoadEvidence::StartupReady;
    *rt.mesh_route_run.write().unwrap() = Some(new_run);
    let mut replaced_snapshot = initial_snapshot;
    rt.reconcile_mesh_route_report_ack(&old_evidence, &mut replaced_snapshot);
    assert!(replaced_snapshot.snapshot_stale);
    assert_eq!(replaced_snapshot.scope, MeshRouteScope::PersistedUnknown);
    assert_eq!(
        replaced_snapshot.load_evidence,
        MeshRouteLoadEvidence::Unknown
    );
    assert_eq!(
        rt.mesh_route_run
            .read()
            .unwrap()
            .as_ref()
            .unwrap()
            .load_evidence,
        MeshRouteLoadEvidence::StartupReady
    );
}

#[test]
fn absent_prepare_core_baseline_is_unknown_not_a_claim_of_file_write() {
    let (rt, dir) = test_runtime();
    let core_path = dir.join("config.json");
    let rule_path = dir.join("tailnet.json");
    let original = super::super::tailnet_rules::tailnet_rule_file_json(&["10.1.0.0/16".into()]);
    std::fs::write(&core_path, "{}").unwrap();
    std::fs::write(&rule_path, &original).unwrap();
    let mut evidence = ready_evidence(&rt, &core_path, &rule_path, &original);
    evidence.core_config_sha256 = None;
    evidence.eligible_for_ack = false;
    rt.publish_mesh_route_run(evidence, 7, false);
    *rt.status.write().unwrap() = ProxyStatus {
        running: true,
        start_time: Some(7),
        ..Default::default()
    };
    let report = rt.mesh_route_report(None).report;
    assert_eq!(report.snapshot.scope, MeshRouteScope::PersistedUnknown);
    assert_eq!(
        report.snapshot.load_evidence,
        MeshRouteLoadEvidence::Unknown
    );
    assert_eq!(report.results[0].effective, None);
}

#[test]
fn prepare_unacknowledged_and_old_generation_cannot_become_ready() {
    let (rt, dir) = test_runtime();
    let core_path = dir.join("config.json");
    let rule_path = dir.join("tailnet.json");
    let original = super::super::tailnet_rules::tailnet_rule_file_json(&["10.1.0.0/16".into()]);
    std::fs::write(&core_path, "{}").unwrap();
    std::fs::write(&rule_path, &original).unwrap();

    let mut during_prepare = ready_evidence(&rt, &core_path, &rule_path, &original);
    during_prepare.load_evidence = MeshRouteLoadEvidence::FileWrittenUnacknowledged;
    rt.publish_mesh_route_run(during_prepare, 7, false);
    assert_eq!(
        rt.mesh_route_run
            .read()
            .unwrap()
            .as_ref()
            .unwrap()
            .load_evidence,
        MeshRouteLoadEvidence::FileWrittenUnacknowledged,
    );

    *rt.mesh_route_run.write().unwrap() = None;
    let superseded = ready_evidence(&rt, &core_path, &rule_path, &original);
    rt.gate.bump_generation();
    rt.publish_mesh_route_run(superseded, 8, false);
    assert!(rt.mesh_route_run.read().unwrap().is_none());
}

#[test]
fn hot_receipt_proves_runtime_without_claiming_old_disk_artifact() {
    let (rt, dir) = test_runtime();
    let core_path = dir.join("config.json");
    let rule_path = dir.join("tailnet.json");
    let original = super::super::tailnet_rules::tailnet_rule_file_json(&["10.1.0.0/16".into()]);
    std::fs::write(&core_path, "{}").unwrap();
    std::fs::write(&rule_path, &original).unwrap();
    *rt.status.write().unwrap() = ProxyStatus {
        running: true,
        start_time: Some(7),
        ..Default::default()
    };
    let (mut running, _) = ts_config(&["ts-a", "ts-b"], false);
    running["selectedServerId"] = serde_json::json!("ts-a");
    let mut next = running.clone();
    next["selectedServerId"] = serde_json::json!("ts-b");
    let mut evidence = ready_evidence(&rt, &core_path, &rule_path, &original);
    evidence.config_binding = crate::commands::config::MeshRouteConfigBinding::new(&running);
    let version = crate::commands::config::config_version;
    rt.publish_mesh_route_run(evidence.clone(), 7, false);
    let startup = rt.mesh_route_report(Some(&running));
    assert_eq!(startup.report.snapshot.scope, MeshRouteScope::Applied);
    assert_eq!(
        startup.matching_saved_config_version,
        Some(version(&running))
    );
    assert!(rt
        .mesh_route_report(Some(&next))
        .matching_saved_config_version
        .is_none());
    std::fs::write(&core_path, "old startup artifact").unwrap();
    evidence.config_binding = crate::commands::config::MeshRouteConfigBinding::new(&next);
    evidence.core_config_path = None;
    rt.publish_mesh_route_runtime_receipt(evidence);
    let mut saved = next.clone();
    saved["recentServerIds"] = serde_json::json!(["ts-b"]);
    saved["language"] = serde_json::json!("en-US");
    let applied = rt.mesh_route_report(Some(&saved));
    assert_ne!(version(&saved), version(&next));
    assert_eq!(applied.report.snapshot.config_version, Some(version(&next)));
    assert_eq!(applied.matching_saved_config_version, Some(version(&saved)));
    for (key, value) in [
        ("selectedServerId", serde_json::json!("ts-a")),
        ("trafficRules", serde_json::json!([{"id": "changed"}])),
        (
            "meshRouteState",
            serde_json::json!({"identities": [{"identityEpoch": "different"}]}),
        ),
        (
            "meshRoutePolicy",
            serde_json::json!({"candidateOrder": ["ts-b", "ts-a"]}),
        ),
    ] {
        let mut edited = saved.clone();
        edited[key] = value;
        assert!(
            rt.mesh_route_report(Some(&edited))
                .matching_saved_config_version
                .is_none(),
            "{key}"
        );
    }
    let mut edited = saved.clone();
    edited["servers"][0]["tailscaleSettings"]["controlUrl"] =
        serde_json::json!("https://different.example");
    assert!(rt
        .mesh_route_report(Some(&edited))
        .matching_saved_config_version
        .is_none());
    assert_eq!(applied.report.snapshot.scope, MeshRouteScope::Applied);
    assert_eq!(
        applied.report.snapshot.load_evidence,
        MeshRouteLoadEvidence::RuntimeCommitted
    );
    assert_eq!(
        std::fs::read_to_string(&core_path).unwrap(),
        "old startup artifact"
    );
    let changed = super::super::tailnet_rules::tailnet_rule_file_json(&["10.2.0.0/16".into()]);
    std::fs::write(&rule_path, changed).unwrap();
    let unknown = rt.mesh_route_report(Some(&saved));
    assert!(unknown.matching_saved_config_version.is_none());
    assert_eq!(
        unknown.report.snapshot.scope,
        MeshRouteScope::PersistedUnknown
    );
    assert_ne!(
        unknown.report.snapshot.load_evidence,
        MeshRouteLoadEvidence::RuntimeCommitted
    );
}

// V02/V14: read real external bytes and reuse the existing equal/containment
// resolver. A cold broad A still shadows warm B: file writing cannot reorder R.
#[test]
fn external_file_order_equal_and_both_containment_directions_remain_honest() {
    use polaris_config_engine::builder::endpoint_routes::MeshRouteRelation;
    for (earlier, later, relation) in [
        ("10.1.0.0/24", "10.1.0.0/24", MeshRouteRelation::Equal),
        (
            "10.1.0.0/16",
            "10.1.2.0/24",
            MeshRouteRelation::RequestedWithinEarlier,
        ),
        (
            "10.1.2.0/24",
            "10.1.0.0/16",
            MeshRouteRelation::EarlierWithinRequested,
        ),
        (
            "fd7a:115c:a1e0::/48",
            "fd7a:115c:a1e0:1::/64",
            MeshRouteRelation::RequestedWithinEarlier,
        ),
        (
            "100.64.0.0/10",
            "100.100.0.8/32",
            MeshRouteRelation::RequestedWithinEarlier,
        ),
        (
            "100.100.100.100/32",
            "100.100.100.100/32",
            MeshRouteRelation::Equal,
        ),
    ] {
        let (rt, dir) = test_runtime();
        let core = dir.join("config.json");
        let a = dir.join("a.json");
        let b = dir.join("b.json");
        std::fs::write(&core, "{}").unwrap();
        let first = super::super::tailnet_rules::tailnet_rule_file_json(&[earlier.into()]);
        let second = super::super::tailnet_rules::tailnet_rule_file_json(&[later.into()]);
        std::fs::write(&a, &first).unwrap();
        std::fs::write(&b, &second).unwrap();
        let mut evidence = ready_evidence(&rt, &core, &a, &first);
        let mut candidate = candidate(&b);
        candidate.candidate.server_id = "ts-b".into();
        candidate.candidate.tag = "endpoint-ts-b".into();
        candidate.candidate.configured_cidrs.clear();
        evidence.candidates.push(candidate);
        evidence.total_candidate_count = 2;
        evidence
            .file_baselines
            .insert(b.to_string_lossy().into_owned(), second);
        rt.publish_mesh_route_run(evidence, 7, false);
        *rt.status.write().unwrap() = ProxyStatus {
            running: true,
            start_time: Some(7),
            ..Default::default()
        };
        let report = rt.mesh_route_report(None).report;
        for version in [None, Some(String::new())] {
            let mut unbound = report.snapshot.clone();
            unbound.config_version = version;
            assert_eq!(
                polaris_config_engine::builder::endpoint_routes::resolve_mesh_route_snapshot(
                    unbound
                )
                .snapshot
                .scope,
                MeshRouteScope::PersistedUnknown
            );
        }
        assert_eq!(report.snapshot.scope, MeshRouteScope::Applied);
        assert!(
            report.results[1]
                .blocked_by
                .iter()
                .any(|block| block.relation == relation),
            "{earlier} before {later}"
        );
        assert!(report.results[1]
            .requested
            .iter()
            .all(|cidr| cidr.source != MeshRouteSource::Observed));
    }
}

#[tokio::test]
async fn weak_legacy_remains_retained_and_new_context_cannot_reuse_reload_ack() {
    let (rt, dir) = test_runtime();
    let (raw, typed) = ts_config(&["ts-a"], false);
    let path = rt.tailnet_rules_dir().join(format!(
        "{}.json",
        polaris_config_engine::builder::endpoint_routes::tailnet_rule_file_base("ts-a")
    ));
    std::fs::create_dir_all(rt.tailnet_rules_dir()).unwrap();
    std::fs::write(
        &path,
        super::super::tailnet_rules::tailnet_rule_file_json(&["32.0.0.99/32".into()]),
    )
    .unwrap();
    super::tailnet_rules::prepare_tailnet_fixture(&rt, &typed).await;
    let core = dir.join("config.json");
    std::fs::write(&core, "{}").unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    let evidence = ready_evidence(&rt, &core, &path, &content);
    rt.publish_mesh_route_run(evidence, 7, false);
    *rt.status.write().unwrap() = ProxyStatus {
        running: true,
        start_time: Some(7),
        ..Default::default()
    };
    let report = rt.mesh_route_report(None).report;
    assert!(report.results[0]
        .requested
        .iter()
        .any(|cidr| cidr.cidr == "32.0.0.99/32" && cidr.source == MeshRouteSource::Retained));
    let mut different = raw;
    different["servers"][0]["tailscaleSettings"]["controlUrl"] =
        serde_json::json!("https://replacement.example");
    let config = serde_json::from_value(different.clone()).unwrap();
    let deps = rt.generate_deps(9090, 0, 0, None, &[], &different);
    let generated =
        polaris_config_engine::builder::generate_sing_box_config(&config, &BTreeMap::new(), &deps)
            .unwrap();
    {
        let _publication = rt.gate.lock_generation_publication();
        rt.activate_tailnet_context(
            rt.gate.generation(),
            rt.tailnet_bindings(&different, &generated),
        );
    }
    let report = rt.mesh_route_report(None).report;
    assert_eq!(report.snapshot.scope, MeshRouteScope::PersistedUnknown);
    assert_ne!(
        report.snapshot.load_evidence,
        MeshRouteLoadEvidence::StartupReady
    );
}

#[tokio::test]
async fn rejected_functional_overflow_is_unknown_and_cannot_regain_old_ack() {
    use super::super::tailnet_rules::MAX_TAILNET_RULE_BYTES;
    use polaris_config_engine::builder::endpoint_routes::tailnet_rule_file_base;
    use polaris_singbox_grpc::daemon as dm;
    let (rt, dir) = test_runtime();
    let (_raw, config) = ts_config(&["ts-a"], false);
    super::tailnet_rules::prepare_tailnet_fixture(&rt, &config).await;
    let context = rt.tailnet_context().unwrap();
    let path = rt
        .tailnet_rules_dir()
        .join(format!("{}.json", tailnet_rule_file_base("ts-a")));
    let original = std::fs::read_to_string(&path).unwrap();
    let core = dir.join("config.json");
    std::fs::write(&core, "{}").unwrap();
    rt.publish_mesh_route_run(ready_evidence(&rt, &core, &path, &original), 7, false);
    *rt.status.write().unwrap() = ProxyStatus {
        running: true,
        start_time: Some(7),
        ..Default::default()
    };
    assert_eq!(
        rt.mesh_route_report(None).report.snapshot.scope,
        MeshRouteScope::Applied
    );
    let update = |ips: Vec<String>| dm::TailscaleStatusUpdate {
        endpoints: vec![dm::TailscaleEndpointStatus {
            endpoint_tag: context.tag_to_id().keys().next().unwrap().clone(),
            self_: Some(dm::TailscalePeer {
                tailscale_i_ps: ips,
                ..Default::default()
            }),
            ..Default::default()
        }],
    };
    assert!(!rt.apply_ts_status_frame(
        &update(vec!["invalid".repeat(MAX_TAILNET_RULE_BYTES / 7 + 1)]),
        &context.tag_to_id(),
        context.generation,
        context.token
    ));
    let limited = rt.mesh_route_report(None).report;
    assert_eq!(
        limited.snapshot.load_evidence,
        MeshRouteLoadEvidence::Unknown
    );
    assert_eq!(limited.snapshot.scope, MeshRouteScope::PersistedUnknown);
    assert!(limited.snapshot.candidates[0]
        .unknown_reasons
        .contains(&MeshRouteUnknownReason::ResourceLimitExceeded));
    assert!(rt.fresh_tailnet_snapshot(context.generation).is_empty());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    assert!(rt.apply_ts_status_frame(
        &update(vec!["32.0.0.28".into()]),
        &context.tag_to_id(),
        context.generation,
        context.token
    ));
    assert!(!rt.tailnet_routes_limited());
    let recovered = rt.mesh_route_report(None).report;
    assert_eq!(recovered.snapshot.scope, MeshRouteScope::PersistedUnknown);
    assert_ne!(
        recovered.snapshot.load_evidence,
        MeshRouteLoadEvidence::StartupReady
    );
}

#[tokio::test]
async fn overflow_same_bytes_recovery_revokes_ack_without_poll_and_preserves_new_run() {
    use super::super::tailnet_rules::MAX_TAILNET_RULE_BYTES;
    use polaris_config_engine::builder::endpoint_routes::tailnet_rule_file_base;
    use polaris_singbox_grpc::daemon as dm;
    for poll_between in [false, true] {
        for canonical_overflow in [false, true] {
            let (rt, dir) = test_runtime();
            let (_raw, config) = ts_config(&["ts-a"], false);
            super::tailnet_rules::prepare_tailnet_fixture(&rt, &config).await;
            let context = rt.tailnet_context().unwrap();
            let tags = context.tag_to_id();
            let tag = tags.keys().next().unwrap().clone();
            let update = |ips: Vec<String>| dm::TailscaleStatusUpdate {
                endpoints: vec![dm::TailscaleEndpointStatus {
                    endpoint_tag: tag.clone(),
                    backend_state: "Running".into(),
                    self_: Some(dm::TailscalePeer {
                        tailscale_i_ps: ips,
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
            };
            let qualified = update(vec!["32.0.0.28".into()]);
            assert!(rt.apply_ts_status_frame(&qualified, &tags, context.generation, context.token));
            let path = rt
                .tailnet_rules_dir()
                .join(format!("{}.json", tailnet_rule_file_base("ts-a")));
            let original = std::fs::read_to_string(&path).unwrap();
            let epoch = rt.tailnet_file_write_epoch.load(Ordering::SeqCst);
            let core = dir.join("config.json");
            std::fs::write(&core, "{}").unwrap();
            rt.publish_mesh_route_run(ready_evidence(&rt, &core, &path, &original), 7, false);
            *rt.status.write().unwrap() = ProxyStatus {
                running: true,
                start_time: Some(7),
                ..Default::default()
            };
            assert_eq!(
                rt.mesh_route_report(None).report.snapshot.scope,
                MeshRouteScope::Applied
            );
            let oversized = if canonical_overflow {
                (0..60000)
                    .map(|n| format!("10.{}.{}.{}", (n >> 16) & 255, (n >> 8) & 255, n & 255))
                    .collect()
            } else {
                vec!["invalid".repeat(MAX_TAILNET_RULE_BYTES / 7 + 1)]
            };
            assert!(!rt.apply_ts_status_frame(
                &update(oversized),
                &tags,
                context.generation,
                context.token
            ));
            // Inspect stored evidence directly, never call the report getter in
            // the no-poll leg until after same-byte recovery.
            {
                let slot = rt.mesh_route_run.read().unwrap();
                let stored = slot.as_ref().unwrap();
                assert_eq!(stored.load_evidence, MeshRouteLoadEvidence::Unknown);
                assert!(!stored.eligible_for_ack);
            }
            if poll_between {
                assert_eq!(
                    rt.mesh_route_report(None).report.snapshot.load_evidence,
                    MeshRouteLoadEvidence::Unknown
                );
            }
            assert!(rt.apply_ts_status_frame(&qualified, &tags, context.generation, context.token));
            assert!(!rt.tailnet_routes_limited());
            assert_eq!(rt.tailnet_context().unwrap().token, context.token);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
            assert_eq!(rt.tailnet_file_write_epoch.load(Ordering::SeqCst), epoch);
            let recovered = rt.mesh_route_report(None).report;
            assert_eq!(recovered.snapshot.scope, MeshRouteScope::PersistedUnknown);
            assert_eq!(
                recovered.snapshot.load_evidence,
                MeshRouteLoadEvidence::Unknown
            );
            // A newly supplied verified receipt may grant ACK; writer recovery
            // alone was insufficient. This is the production publication seam.
            let mut receipt = ready_evidence(&rt, &core, &path, &original);
            receipt.core_config_path = None;
            rt.publish_mesh_route_runtime_receipt(receipt);
            assert_eq!(
                rt.mesh_route_report(None).report.snapshot.load_evidence,
                MeshRouteLoadEvidence::RuntimeCommitted
            );
            assert_eq!(
                rt.mesh_route_report(None).report.snapshot.scope,
                MeshRouteScope::Applied
            );
            // New main generation has a new true context/Ready receipt. Neither
            // the old frame nor the exact old-run invalidator may revoke it.
            rt.bump_generation();
            super::tailnet_rules::prepare_tailnet_fixture(&rt, &config).await;
            let newer = rt.tailnet_context().unwrap();
            let current = std::fs::read_to_string(&path).unwrap();
            rt.publish_mesh_route_run(ready_evidence(&rt, &core, &path, &current), 8, false);
            *rt.status.write().unwrap() = ProxyStatus {
                running: true,
                main_generation: newer.generation,
                start_time: Some(8),
                ..Default::default()
            };
            assert_eq!(
                rt.mesh_route_report(None).report.snapshot.scope,
                MeshRouteScope::Applied
            );
            assert!(!rt.apply_ts_status_frame(
                &update(vec!["invalid".repeat(MAX_TAILNET_RULE_BYTES / 7 + 1)]),
                &tags,
                context.generation,
                context.token
            ));
            {
                let _publication = rt.gate.lock_generation_publication();
                rt.invalidate_tailnet_route_ack(context.generation, Some(context.token));
            }
            assert_eq!(
                rt.mesh_route_report(None).report.snapshot.scope,
                MeshRouteScope::Applied
            );
            let slot = rt.mesh_route_run.read().unwrap();
            assert_eq!(slot.as_ref().unwrap().run_generation, newer.generation);
            assert!(slot.as_ref().unwrap().eligible_for_ack);
        }
    }
}

#[tokio::test]
async fn preparation_and_defensive_activation_overflow_revoke_stored_ack_immediately() {
    use polaris_config_engine::builder::endpoint_routes::tailnet_rule_file_base;
    for activation in [false, true] {
        let (rt, dir) = test_runtime();
        let (raw, config) = ts_config(&["ts-a"], false);
        super::tailnet_rules::prepare_tailnet_fixture(&rt, &config).await;
        let context = rt.tailnet_context().unwrap();
        let path = rt
            .tailnet_rules_dir()
            .join(format!("{}.json", tailnet_rule_file_base("ts-a")));
        let original = std::fs::read_to_string(&path).unwrap();
        let epoch = rt.tailnet_file_write_epoch.load(Ordering::SeqCst);
        let core = dir.join("config.json");
        std::fs::write(&core, "{}").unwrap();
        rt.publish_mesh_route_run(ready_evidence(&rt, &core, &path, &original), 7, false);
        *rt.status.write().unwrap() = ProxyStatus {
            running: true,
            start_time: Some(7),
            ..Default::default()
        };
        assert_eq!(
            rt.mesh_route_report(None).report.snapshot.scope,
            MeshRouteScope::Applied
        );
        let mut oversized = raw.clone();
        oversized["servers"][0]["tailscaleSettings"]["routes"] = serde_json::json!((0..60000)
            .map(|n| format!("172.{}.{}.{}/32", (n >> 16) & 255, (n >> 8) & 255, n & 255))
            .collect::<Vec<_>>());
        let typed: UserConfig = serde_json::from_value(oversized.clone()).unwrap();
        if activation {
            let deps = rt.generate_deps(9090, 0, 0, None, &[], &oversized);
            let generated = polaris_config_engine::builder::generate_sing_box_config(
                &typed,
                &BTreeMap::new(),
                &deps,
            )
            .unwrap();
            let _publication = rt.gate.lock_generation_publication();
            rt.activate_tailnet_context(
                context.generation,
                rt.tailnet_bindings(&oversized, &generated),
            );
            assert!(rt.tailnet_context().is_none());
        } else {
            assert!(rt
                .write_tailnet_rule_files_for_generation(&typed, &oversized, context.generation)
                .await
                .is_err());
        }
        {
            let slot = rt.mesh_route_run.read().unwrap();
            let stored = slot.as_ref().unwrap();
            assert_eq!(stored.load_evidence, MeshRouteLoadEvidence::Unknown);
            assert!(!stored.eligible_for_ack);
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert_eq!(rt.tailnet_file_write_epoch.load(Ordering::SeqCst), epoch);
        let mut receipt = ready_evidence(&rt, &core, &path, &original);
        receipt.core_config_path = None;
        rt.publish_mesh_route_runtime_receipt(receipt);
        {
            let slot = rt.mesh_route_run.read().unwrap();
            let stored = slot.as_ref().unwrap();
            assert_eq!(stored.load_evidence, MeshRouteLoadEvidence::Unknown);
            assert!(!stored.eligible_for_ack);
        }
        // Recover the same bytes without any report poll in between. Ordinary
        // preparation retains its token; revoked activation needs a new writer.
        super::tailnet_rules::prepare_tailnet_fixture(&rt, &config).await;
        if !activation {
            assert_eq!(rt.tailnet_context().unwrap().token, context.token);
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert_eq!(rt.tailnet_file_write_epoch.load(Ordering::SeqCst), epoch);
        let recovered = rt.mesh_route_report(None).report;
        assert_ne!(
            recovered.snapshot.load_evidence,
            MeshRouteLoadEvidence::StartupReady
        );
        assert_ne!(
            recovered.snapshot.load_evidence,
            MeshRouteLoadEvidence::RuntimeCommitted
        );
        if !activation {
            assert_eq!(
                recovered.snapshot.load_evidence,
                MeshRouteLoadEvidence::Unknown
            );
        }
        assert_eq!(recovered.snapshot.scope, MeshRouteScope::PersistedUnknown);
    }
}
