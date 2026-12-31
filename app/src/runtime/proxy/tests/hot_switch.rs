#[path = "../../../native_verification/hot_switch.rs"]
mod hot_switch_fixture;
use super::super::auto_switch::FailoverNetwork;
use super::*;
use crate::runtime::config::Decision as ConfigDecision;
use hot_switch_fixture::{counting_listener, drive_traffic_through_proxy};
use polaris_config_engine::builder::mesh_mode::DASHBOARD_SELECTOR;
use polaris_config_engine::user_config::dns_constants::BLOCK_SERVER_ID;
use polaris_switch_engine::SwitchDecision;

mod auto_select;

#[test]
fn saved_dashboard_preference_only_changes_the_desktop_runtime() {
    for (platform, needs_apply) in [
        (Platform::Linux, true),
        (Platform::Mac, true),
        (Platform::Win, true),
        (Platform::Android, false),
        (Platform::Ios, false),
    ] {
        for enabled in [true, false] {
            let (rt, _dir) = test_runtime_on(platform);
            let mut running = polaris_store::default_config();
            running["singboxDashboard"] = (!enabled).into();
            rt.config.save_full(&running).unwrap();
            let running = rt.config.current().unwrap();
            mark_running_with_snapshot(&rt, &running);
            *rt.startup_snapshot.write().unwrap() = Some(running.clone());

            let mut saved = running;
            saved["singboxDashboard"] = enabled.into();
            let preview = rt.classify_staged(&saved);
            assert!(!preview.restart_required, "{platform:?}/{enabled}");
            assert_eq!(preview.pending_apply, needs_apply, "{platform:?}/{enabled}");
            let mut mixed = saved.clone();
            mixed["logLevel"] = "warn".into();
            assert_eq!(rt.classify_staged(&mixed).restart_required, needs_apply);

            rt.config.save_full(&saved).unwrap();
            assert_eq!(rt.config.current().unwrap()["singboxDashboard"], enabled);
            let pending = rt.pending_changes();
            assert_eq!(pending.pending_apply, needs_apply, "{platform:?}/{enabled}");
        }
    }
}

fn explicit_selection_fixture() -> (Arc<ProxyRuntime>, TestDir, Arc<TestPutSink>, Value) {
    let (rt, dir) = test_runtime();
    let running = two_node_config(7891, "node-a");
    rt.config.save_full(&running).expect("seed D");
    mark_running_with_snapshot(&rt, &running);
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    let sink = Arc::new(TestPutSink::default());
    *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
    (rt, dir, sink, running)
}

#[test]
fn pending_changes_ignores_materialized_bypass_default_in_switch_classification() {
    for platform in [Platform::Linux, Platform::Android] {
        let (rt, _dir) = test_runtime_on(platform);
        rt.config
            .save_full(&polaris_store::default_config())
            .unwrap();
        let running = rt.config.current().unwrap();
        mark_running_with_snapshot(&rt, &running);
        *rt.startup_snapshot.write().unwrap() = Some(running.clone());

        let mut saved = running;
        polaris_config_engine::user_config::system_proxy_bypass::ensure_bypass_lan_list(&mut saved);
        assert!(matches!(
            rt.classify_switch(&saved, true),
            ClassifiedSwitch::Decided {
                decision: SwitchDecision::NoOp,
                ..
            }
        ));
        rt.config.save_full(&saved).unwrap();
        assert!(!rt.pending_changes().pending_apply);

        saved["bypassLANList"] = serde_json::json!([]);
        rt.config.save_full(&saved).unwrap();
        assert!(rt.pending_changes().pending_apply);
    }
}

#[test]
fn pending_changes_distinguishes_no_selection_from_real_selected_ids() {
    let (rt, _dir, _sink, mut running) = explicit_selection_fixture();
    running.as_object_mut().unwrap().remove("selectedServerId");
    mark_running_with_snapshot(&rt, &running);
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());

    let mut saved = running;
    saved["selectedServerId"] = Value::Null;
    assert!(!rt.pending_changes_against(Some(&saved)).pending_apply);
    for selected in [
        polaris_config_engine::user_config::dns_constants::DIRECT_SERVER_ID,
        BLOCK_SERVER_ID,
        "node-b",
    ] {
        saved["selectedServerId"] = selected.into();
        assert!(rt.pending_changes_against(Some(&saved)).pending_apply);
    }
}

fn host_dns_fixture(
    platform: Platform,
    enabled: bool,
) -> (Arc<ProxyRuntime>, TestDir, Arc<TestPutSink>, Value) {
    let (rt, dir) = test_runtime_on(platform);
    let mut running = tun_config();
    running["dnsConfig"]["takeoverSystemDns"] = enabled.into();
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_snapshot(&rt, &running);
    cover_running_binding_roots(&rt, &running);
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    let sink = Arc::new(TestPutSink::default());
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "Node A")]);
    sink.follow_puts.store(true, Ordering::SeqCst);
    *rt.management_api_stub.lock().unwrap() = Some(sink.clone());
    (rt, dir, sink, running)
}

#[tokio::test]
async fn saved_host_dns_changes_stay_pending_without_accepting_raw_r() {
    for platform in [Platform::Mac, Platform::Linux] {
        for enabled in [false, true] {
            let (rt, _dir, sink, running) = host_dns_fixture(platform, enabled);
            let mut disk = running.clone();
            disk["dnsConfig"]["takeoverSystemDns"] = (!enabled).into();
            let preview = rt.classify_staged(&disk);
            assert!(preview.pending_apply && preview.restart_required);
            rt.config.save_full(&disk).unwrap();
            let disk = rt.config.current().unwrap();
            assert_eq!(
                rt.switch_mode_with(disk.clone(), true).await,
                SwitchOutcome::Deferred
            );
            assert_eq!(rt.config.current().unwrap(), disk);
            assert_eq!(rt.current_config_snapshot(), Some(running.clone()));
            let debt = rt.pending_changes();
            assert!(debt.pending_apply && debt.restart_deferred);
            assert!(sink.calls().is_empty());
            assert!(rt.pending_force_restart.read().unwrap().is_none());

            // Reverting D to the accepted host intent clears the debt, not a sticky bit.
            rt.config.save_full(&running).unwrap();
            rt.switch_mode_with(rt.config.current().unwrap(), true)
                .await;
            assert!(!rt.pending_changes().pending_apply);
            assert_eq!(rt.current_config_snapshot(), Some(running));
        }
    }
}

#[tokio::test]
async fn selected_only_switch_keeps_saved_host_dns_debt_out_of_r() {
    for platform in [Platform::Mac, Platform::Linux] {
        let (rt, _dir, sink, running) = host_dns_fixture(platform, true);
        let previous: UserConfig = serde_json::from_value(running.clone()).unwrap();
        let mut selected = previous.clone();
        selected.selected_server_id = Some("node-b".into());
        // Startup plans all hot-switchable roots before TUN owns the routes.
        // This fixture only seeded active A; include B's captured planning fact.
        let target_roots =
            crate::runtime::route_binding::automatic_runtime_binding_root_ids(&selected);
        assert!(target_roots.contains("node-b"));
        {
            let mut binding = rt.runtime_binding_state.lock().unwrap();
            assert!(binding.plan.covered_roots.contains("node-a"));
            binding.plan.covered_roots.extend(target_roots);
            assert!(
                crate::runtime::route_binding::runtime_binding_targets_reusable(
                    &previous,
                    &selected,
                    &binding.plan,
                )
            );
        }
        let mut disk = running.clone();
        disk["dnsConfig"]["takeoverSystemDns"] = false.into();
        disk["selectedServerId"] = "node-b".into();
        rt.config.save_full(&disk).unwrap();
        let intent = rt.register_selector_intent();
        assert_eq!(
            rt.switch_selected_server_if_current("node-b", intent)
                .await
                .unwrap(),
            Some(SwitchOutcome::HotSwitched)
        );
        assert!(!sink.calls().is_empty());
        let accepted = rt.current_config_snapshot().unwrap();
        assert_eq!(accepted["selectedServerId"], "node-b");
        assert_eq!(accepted["dnsConfig"]["takeoverSystemDns"], true);
        assert_eq!(
            rt.config.current().unwrap()["dnsConfig"]["takeoverSystemDns"],
            false
        );
        assert!(rt.pending_changes().pending_apply);
        assert!(rt.pending_force_restart.read().unwrap().is_none());
    }
}

#[tokio::test]
async fn unsupported_host_dns_switch_is_a_real_noop_without_restart_debt() {
    let (rt, _dir, sink, running) = host_dns_fixture(Platform::Win, true);
    let mut disk = running.clone();
    disk["dnsConfig"]["takeoverSystemDns"] = false.into();
    assert!(!rt.classify_staged(&disk).pending_apply);
    rt.config.save_full(&disk).unwrap();
    let disk = rt.config.current().unwrap();
    assert_eq!(
        rt.switch_mode_with(disk.clone(), true).await,
        SwitchOutcome::NoOp
    );
    assert_eq!(rt.current_config_snapshot(), Some(disk));
    assert!(!rt.pending_changes().pending_apply);
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert!(sink.calls().is_empty());
}

#[tokio::test]
async fn exited_provider_keeps_selection_and_mode_saves_off_the_runtime() {
    let (rt, _dir, sink, running) = explicit_selection_fixture();
    let mut selector_only = running.clone();
    selector_only["selectedServerId"] = serde_json::json!("node-b");
    // A modified target is not a clean selector member: it would need an additive apply.
    let mut disk = selector_only.clone();
    disk["servers"][1]["port"] = serde_json::json!(18003);
    rt.config.save_full(&disk).unwrap();
    rt.test_provider_exited.store(true, Ordering::SeqCst);
    let intent = rt.register_selector_intent();

    assert_eq!(
        rt.switch_selected_server_if_current("node-b", intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::NotRunning)
    );
    assert_eq!(
        rt.switch_mode_with(selector_only, false).await,
        SwitchOutcome::NotRunning
    );
    assert!(sink.calls().is_empty());
    assert_eq!(rt.current_config_snapshot(), Some(running));
}

#[tokio::test]
async fn block_saved_over_direct_running_mode_is_deferred_without_false_blocking() {
    let (rt, _dir, sink, mut running) = explicit_selection_fixture();
    running["proxyMode"] = serde_json::json!("direct");
    mark_running_with_snapshot(&rt, &running);
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    let mut disk = running.clone();
    disk["proxyMode"] = serde_json::json!("smart");
    disk["selectedServerId"] = serde_json::json!(BLOCK_SERVER_ID);
    rt.config.save_full(&disk).unwrap();
    let intent = rt.register_selector_intent();

    assert_eq!(
        rt.switch_selected_server_if_current(BLOCK_SERVER_ID, intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::Deferred)
    );
    assert!(sink.calls().is_empty());
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert_eq!(
        rt.current_config_snapshot().unwrap()["selectedServerId"],
        "node-a"
    );
    assert_eq!(rt.current_config_snapshot().unwrap()["proxyMode"], "direct");
    assert!(rt.pending_changes().restart_deferred);
}

#[tokio::test]
async fn entering_and_leaving_block_restart_only_the_running_projection() {
    for (old, new) in [("node-a", BLOCK_SERVER_ID), (BLOCK_SERVER_ID, "node-a")] {
        let (rt, _dir, sink, _) = explicit_selection_fixture();
        let mut running = two_node_config(7891, old);
        running["proxyMode"] = serde_json::json!("smart");
        rt.config.save_full(&running).unwrap();
        let running = rt.config.current().unwrap();
        mark_running_with_snapshot(&rt, &running);
        *rt.startup_snapshot.write().unwrap() = Some(running.clone());
        let mut disk = running.clone();
        disk["selectedServerId"] = serde_json::json!(new);
        disk["logLevel"] = serde_json::json!("debug");
        rt.config.save_full(&disk).unwrap();
        let intent = rt.register_selector_intent();

        assert_eq!(
            rt.switch_selected_server_if_current(new, intent)
                .await
                .unwrap(),
            Some(SwitchOutcome::Pending),
            "{old} -> {new} must regenerate reject routes"
        );
        assert!(sink.calls().is_empty(), "block has no selector member");
        assert!(rt.pending_force_restart.read().unwrap().is_none());
        let projected = rt.current_config_snapshot().unwrap();
        assert_eq!(projected["selectedServerId"], old);
        assert_eq!(
            projected["logLevel"], running["logLevel"],
            "D debt leaked into R'"
        );
        assert_eq!(rt.config.current().unwrap()["logLevel"], "debug");
        assert_eq!(
            rt.current_config_snapshot().unwrap()["selectedServerId"],
            old
        );
        rt.gate.bump_generation(); // Fake core must not execute the scheduled restart.
    }
}

#[tokio::test]
async fn quic_route_changes_cannot_be_attested_by_a_selector_put() {
    for (old, new) in [
        ("node-a", DIRECT_SERVER_ID),
        (DIRECT_SERVER_ID, "node-a"),
        ("ts-mesh", DIRECT_SERVER_ID),
        (DIRECT_SERVER_ID, "ts-mesh"),
    ] {
        let (rt, _dir, sink, mut running) = explicit_selection_fixture();
        let dual = old == "ts-mesh" || new == "ts-mesh";
        if dual {
            running = config_with_nodes(old, &[mesh_only_ts_node("ts-mesh", "TS Mesh")]);
            running["singboxDashboard"] = true.into();
        }
        running["proxyMode"] = "smart".into();
        running["selectedServerId"] = old.into();
        running["blockQuic"] = true.into();
        rt.config.save_full(&running).unwrap();
        let running = rt.config.current().unwrap();
        mark_running_with_named_snapshot(&rt, &running);
        cover_running_binding_roots(&rt, &running);
        if dual {
            let mut snapshot = rt.switch_snapshot.write().unwrap();
            let snapshot = snapshot.as_mut().unwrap();
            snapshot.mesh_mode_ready = true;
            snapshot.dashboard_mode_selector = true;
        }
        *rt.startup_snapshot.write().unwrap() = Some(running.clone());
        let mut desired = running.clone();
        desired["selectedServerId"] = new.into();
        rt.config.save_full(&desired).unwrap();
        let intent = rt.register_selector_intent();

        let api = AttestingManagementApi::new("direct");
        assert_eq!(
            rt.reconcile_persisted_selector_with_api(rt.core_generation(), intent, &api)
                .await,
            SelectorReconcileOutcome::NotEligible
        );
        assert!(api.puts.lock().unwrap().is_empty());
        assert_eq!(
            rt.switch_selected_server_if_current(new, intent)
                .await
                .unwrap(),
            Some(SwitchOutcome::Pending)
        );
        assert!(sink.calls().is_empty());
        assert_eq!(rt.current_config_snapshot().unwrap(), running);
        rt.gate.bump_generation();
    }
}

#[tokio::test]
async fn already_blocked_requires_ready_startup_proof_before_applied_receipt() {
    for has_startup_proof in [true, false] {
        let (rt, _dir, sink, _) = explicit_selection_fixture();
        let mut running = two_node_config(7891, BLOCK_SERVER_ID);
        running["proxyMode"] = serde_json::json!("smart");
        rt.config.save_full(&running).unwrap();
        let running = rt.config.current().unwrap();
        mark_running_with_snapshot(&rt, &running);
        *rt.startup_snapshot.write().unwrap() = has_startup_proof.then_some(running.clone());
        let mut disk = running.clone();
        disk["logLevel"] = serde_json::json!("debug");
        rt.config.save_full(&disk).unwrap();
        let intent = rt.register_selector_intent();

        let outcome = rt
            .switch_selected_server_if_current(BLOCK_SERVER_ID, intent)
            .await
            .unwrap();
        assert!(sink.calls().is_empty(), "block must never be PUT");
        if has_startup_proof {
            assert!(matches!(
                outcome,
                Some(SwitchOutcome::Unchanged | SwitchOutcome::NoOp)
            ));
            assert!(rt.pending_force_restart.read().unwrap().is_none());
            assert_eq!(
                rt.current_config_snapshot().unwrap()["logLevel"],
                running["logLevel"]
            );
            assert_eq!(rt.config.current().unwrap()["logLevel"], "debug");
        } else {
            assert_eq!(outcome, Some(SwitchOutcome::Deferred));
            assert!(rt.pending_force_restart.read().unwrap().is_none());
            let projected = rt.current_config_snapshot().unwrap();
            assert_eq!(projected["selectedServerId"], BLOCK_SERVER_ID);
            assert_eq!(projected["logLevel"], running["logLevel"]);
            rt.gate.bump_generation(); // Fake core must not execute the scheduled restart.
        }
    }
}

#[tokio::test]
async fn clean_mesh_selection_that_changes_routes_restarts_only_the_running_projection() {
    let mut ts_routes = mesh_only_ts_node("ts-routes", "TS Routes");
    ts_routes["tailscaleSettings"]["exitNode"] = serde_json::json!("peer-exit");
    ts_routes["tailscaleSettings"]["alwaysRouteSubnets"] = serde_json::json!(false);
    for (label, node) in [
        (
            "TS without public exit flips final-route fallback",
            mesh_only_ts_node("ts-mesh", "TS Mesh"),
        ),
        (
            "TS selected-only tailnet CIDRs change route rules",
            ts_routes,
        ),
        (
            "WG selected-only subnets change route rules",
            valid_force_route_wg_node("wg-force", "WG Force"),
        ),
    ] {
        let target = node["id"].as_str().expect("target id").to_string();
        let (rt, _dir) = test_runtime();
        let running = config_with_nodes("node-a", &[node]);
        rt.config.save_full(&running).expect("seed running D");
        let running = rt
            .config
            .current()
            .expect("running snapshot uses persisted config");
        mark_running_with_named_snapshot(&rt, &running);
        cover_running_binding_roots(&rt, &running);
        *rt.startup_snapshot.write().unwrap() = Some(running.clone());

        let mut disk = running.clone();
        disk["selectedServerId"] = serde_json::json!(target);
        disk["logLevel"] = serde_json::json!("debug");
        disk["dnsConfig"]["enableFakeIp"] = serde_json::json!(false);
        disk["trafficRules"] = serde_json::json!([{
            "id": "saved-only-rule", "remarks": "saved-only-rule", "type": "ruleSet",
            "values": ["res:synthetic"], "action": "proxy", "enabled": true
        }]);
        rt.config
            .save_full(&disk)
            .expect("save selected id with unrelated D debt");
        let persisted = rt.config.current().expect("read saved selection");
        {
            let snap = rt.switch_snapshot.read().unwrap();
            let snapshot = snap.as_ref().expect("running selector snapshot");
            assert!(
                snapshot.id_to_tag.contains_key(&target),
                "{label}: target must survive persistence"
            );
            assert!(
                snapshot.fingerprints.contains_key(&target),
                "{label}: target has a running fingerprint"
            );
            assert_eq!(
                node_fingerprints::modified_table_json(&persisted).get(&target),
                snapshot.fingerprints.get(&target),
                "{label}: target must remain a clean running member"
            );
        }
        assert!(
            !rt.config.staged_node_mask().pending,
            "{label}: no unsaved draft"
        );
        let intent = rt.register_selector_intent();
        assert_eq!(
            rt.switch_selected_server_if_current(&target, intent)
                .await
                .unwrap(),
            Some(SwitchOutcome::Pending),
            "{label}: clean runtime member needs a selected-only restart"
        );
        assert!(rt.pending_force_restart.read().unwrap().is_none());
        let pending = rt.current_config_snapshot().unwrap();
        assert_eq!(
            pending["selectedServerId"], running["selectedServerId"],
            "{label}"
        );
        assert_eq!(
            pending["logLevel"], running["logLevel"],
            "{label}: D log debt leaked into R"
        );
        assert_eq!(
            pending["dnsConfig"], running["dnsConfig"],
            "{label}: D DNS debt leaked into R"
        );
        assert_eq!(
            pending["trafficRules"], running["trafficRules"],
            "{label}: D rule debt leaked into R"
        );
        assert_eq!(
            rt.config.current().unwrap()["logLevel"],
            "debug",
            "{label}: disk D must remain saved"
        );
        assert_eq!(
            rt.current_config_snapshot().unwrap()["selectedServerId"],
            "node-a",
            "{label}: no applied receipt before restart succeeds"
        );
        assert!(
            rt.pending_changes().restart_deferred,
            "{label}: restart debt remains visible"
        );
        rt.gate.bump_generation(); // Fake runtime must never execute the scheduled restart.
    }
}

#[tokio::test]
async fn leaving_an_openvpn_mesh_exit_restarts_the_running_projection() {
    let (rt, _dir) = test_runtime();
    let running = config_with_nodes(
        "ovpn-mesh",
        &[valid_mesh_only_openvpn_node("ovpn-mesh", "OVPN Mesh")],
    );
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_named_snapshot(&rt, &running);
    cover_running_binding_roots(&rt, &running);
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    let sink = Arc::new(TestPutSink::default());
    *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
    let mut disk = running.clone();
    disk["selectedServerId"] = serde_json::json!("node-a");
    rt.config.save_full(&disk).unwrap();
    let intent = rt.register_selector_intent();

    assert_eq!(
        rt.switch_selected_server_if_current("node-a", intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::Pending),
        "leaving a mesh-only exit removes the direct fallback route"
    );
    assert!(
        sink.calls().is_empty(),
        "a route-changing selection must not PUT"
    );
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    let projected = rt.current_config_snapshot().unwrap();
    assert_eq!(projected["selectedServerId"], "ovpn-mesh");
    assert_eq!(
        rt.current_config_snapshot().unwrap()["selectedServerId"],
        "ovpn-mesh"
    );
    rt.gate.bump_generation();
}

#[tokio::test]
async fn successful_new_selection_cancels_an_older_selected_restart_timer() {
    let (rt, _dir) = test_runtime();
    let running = config_with_nodes(
        "node-a",
        &[
            mesh_only_ts_node("ts-mesh", "TS Mesh"),
            ss_node("node-c", "Node C", 18003),
        ],
    );
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_named_snapshot(&rt, &running);
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    let sink = Arc::new(TestPutSink::default());
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "Node C")]);
    *rt.management_api_stub.lock().unwrap() = Some(sink);
    let generation = rt.gate.generation();

    let mut disk = running.clone();
    disk["selectedServerId"] = serde_json::json!("ts-mesh");
    disk["logLevel"] = serde_json::json!("debug");
    rt.config.save_full(&disk).unwrap();
    let first = rt.register_selector_intent();
    assert_eq!(
        rt.switch_selected_server_if_current("ts-mesh", first)
            .await
            .unwrap(),
        Some(SwitchOutcome::Pending)
    );
    assert!(rt.pending_force_restart.read().unwrap().is_none());

    disk["selectedServerId"] = serde_json::json!("node-c");
    rt.config.save_full(&disk).unwrap();
    let second = rt.register_selector_intent();
    let outcome = rt
        .switch_selected_server_if_current("node-c", second)
        .await
        .unwrap();
    assert!(
        matches!(outcome, Some(SwitchOutcome::HotSwitched)),
        "new selection returned {outcome:?}"
    );
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    tokio::time::sleep(
        polaris_switch_engine::debounced_restart::RESTART_DEBOUNCE + Duration::from_millis(80),
    )
    .await;
    assert_eq!(
        rt.gate.generation(),
        generation,
        "old timer must not stop or restart the running core"
    );
    assert_eq!(
        rt.current_config_snapshot().unwrap()["logLevel"],
        running["logLevel"]
    );
    assert!(
        rt.pending_changes().restart_deferred,
        "saved log debt must remain unapplied"
    );
}

#[tokio::test]
async fn registered_warp_full_tunnel_keeps_the_normal_hot_switch_path() {
    let mut warp = valid_force_route_wg_node("warp-test", "WARP Test");
    warp["address"] = serde_json::json!("engage.cloudflareclient.com");
    warp["port"] = serde_json::json!(2408);
    warp["wireguardSettings"]["allowedIPs"] = serde_json::json!(["0.0.0.0/0", "::/0"]);
    warp["wireguardSettings"]["alwaysRouteSubnets"] = serde_json::json!(true);
    warp["wireguardSettings"]["warpDevice"] =
        serde_json::json!({ "deviceId": "synthetic-device", "token": "synthetic-token" });
    let (rt, _dir) = test_runtime();
    let running = config_with_nodes("node-a", &[warp]);
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_named_snapshot(&rt, &running);
    cover_running_binding_roots(&rt, &running);
    let sink = Arc::new(TestPutSink::default());
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "WARP Test")]);
    *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
    let mut disk = running;
    disk["selectedServerId"] = serde_json::json!("warp-test");
    rt.config.save_full(&disk).unwrap();
    let intent = rt.register_selector_intent();

    assert_eq!(
        rt.switch_selected_server_if_current("warp-test", intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::HotSwitched),
        "a full-tunnel WARP WireGuard member is not the selected-only route exception"
    );
    assert_eq!(
        sink.calls(),
        vec![(PROXY_SELECTOR_TAG.into(), "WARP Test".into())]
    );
    assert!(rt.pending_force_restart.read().unwrap().is_none());
}

/// A tailnet without an exit device changes the generated public route and DNS
/// detour in both directions. An exit-capable TS with resolveByName disabled and
/// WARP remain selector-only in this matrix; selected-dependent MagicDNS changes
/// are a separate structural boundary.
/// Exercise the production selected-only command path, including strict group
/// readback, so a missing tag or an unavailable gRPC stub cannot fake the result.
#[tokio::test]
async fn ts_and_warp_selection_matrix_preserves_route_rebuild_boundary() {
    let mesh_only = mesh_only_ts_node("ts-mesh", "TS Mesh");
    let mut exit_ts = mesh_only_ts_node("ts-exit", "TS Exit");
    exit_ts["tailscaleSettings"]["exitNode"] = serde_json::json!("peer-exit");
    let mut warp = valid_force_route_wg_node("warp-test", "WARP Test");
    warp["address"] = serde_json::json!("engage.cloudflareclient.com");
    warp["port"] = serde_json::json!(2408);
    warp["wireguardSettings"]["allowedIPs"] = serde_json::json!(["0.0.0.0/0", "::/0"]);
    warp["wireguardSettings"]["alwaysRouteSubnets"] = serde_json::json!(true);
    warp["wireguardSettings"]["warpDevice"] =
        serde_json::json!({ "deviceId": "synthetic-device", "token": "synthetic-token" });

    for (label, node, requires_restart) in [
        ("TS without exit", mesh_only, true),
        ("TS with exit", exit_ts, false),
        ("WARP full tunnel", warp, false),
    ] {
        let id = node["id"].as_str().unwrap().to_string();
        let tag = node["name"].as_str().unwrap().to_string();
        for (old, new, target_tag) in [
            ("node-a", id.as_str(), tag.as_str()),
            (id.as_str(), "node-a", "Node A"),
        ] {
            let (rt, _dir) = test_runtime();
            let running = config_with_nodes(old, std::slice::from_ref(&node));
            rt.config.save_full(&running).unwrap();
            let running = rt.config.current().unwrap();
            mark_running_with_named_snapshot(&rt, &running);
            cover_running_binding_roots(&rt, &running);
            *rt.startup_snapshot.write().unwrap() = Some(running.clone());
            let pending_publication = rt.slint_pending_publication();
            let sink = Arc::new(TestPutSink::default());
            *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, target_tag)]);
            *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));

            let mut saved = running;
            saved["selectedServerId"] = serde_json::json!(new);
            rt.config.save_full(&saved).unwrap();
            let intent = rt.register_selector_intent();
            let outcome = rt
                .switch_selected_server_if_current(new, intent)
                .await
                .unwrap();
            if requires_restart {
                assert_eq!(
                    outcome,
                    Some(SwitchOutcome::Pending),
                    "{label}: {old}->{new}"
                );
                assert!(
                    sink.calls().is_empty(),
                    "{label}: route changes cannot be selector PUT"
                );
                assert!(rt.pending_force_restart.read().unwrap().is_none());
                assert!(
                    rt.slint_pending_publication() > pending_publication,
                    "{label}: uncommitted route changes must publish pending state"
                );
                rt.gate.bump_generation(); // Fake core must not execute the scheduled restart.
            } else {
                assert_eq!(
                    outcome,
                    Some(SwitchOutcome::HotSwitched),
                    "{label}: {old}->{new}"
                );
                assert_eq!(
                    sink.calls(),
                    vec![(PROXY_SELECTOR_TAG.into(), target_tag.into())]
                );
                assert!(rt.pending_force_restart.read().unwrap().is_none());
            }
        }
    }
}

#[tokio::test]
async fn android_dual_mode_ts_switches_both_directions_without_core_generation_change() {
    let mut warp = valid_force_route_wg_node("warp-test", "WARP Test");
    warp["address"] = serde_json::json!("engage.cloudflareclient.com");
    warp["port"] = serde_json::json!(2408);
    warp["wireguardSettings"]["allowedIPs"] = serde_json::json!(["0.0.0.0/0", "::/0"]);
    warp["wireguardSettings"]["alwaysRouteSubnets"] = serde_json::json!(true);
    warp["wireguardSettings"]["warpDevice"] =
        serde_json::json!({ "deviceId": "synthetic", "token": "synthetic" });
    let ts = mesh_only_ts_node("ts-mesh", "TS Mesh");
    for (old, new, old_tag, new_tag, old_mode, new_mode) in [
        (
            "node-a",
            "ts-mesh",
            "Node A",
            "TS Mesh",
            "normal",
            "mesh-direct",
        ),
        (
            "ts-mesh",
            "node-a",
            "TS Mesh",
            "Node A",
            "mesh-direct",
            "normal",
        ),
        (
            "ts-mesh",
            DIRECT_SERVER_ID,
            "TS Mesh",
            "direct",
            "mesh-direct",
            "normal",
        ),
        (
            DIRECT_SERVER_ID,
            "ts-mesh",
            "direct",
            "TS Mesh",
            "normal",
            "mesh-direct",
        ),
        (
            "warp-test",
            "ts-mesh",
            "WARP Test",
            "TS Mesh",
            "normal",
            "mesh-direct",
        ),
        (
            "ts-mesh",
            "warp-test",
            "TS Mesh",
            "WARP Test",
            "mesh-direct",
            "normal",
        ),
    ] {
        let (rt, _dir) = test_runtime();
        let mut running = config_with_nodes(old, &[ts.clone(), warp.clone()]);
        running["proxyMode"] = serde_json::json!("smart");
        // With UDP/443 blocking on, a switch to direct also needs a route apply.
        // This case exercises the selector-only path and its readback.
        if old == DIRECT_SERVER_ID || new == DIRECT_SERVER_ID {
            running["blockQuic"] = false.into();
        }
        running["singboxDashboard"] = serde_json::json!(true);
        running["subscriptionProxyPolicy"] = serde_json::json!("follow");
        rt.config.save_full(&running).unwrap();
        let running = rt.config.current().unwrap();
        mark_running_with_named_snapshot(&rt, &running);
        cover_running_binding_roots(&rt, &running);
        let snapshot = rt.switch_snapshot.write().unwrap().as_mut().map(|s| {
            s.mesh_mode_ready = true;
            s.dashboard_mode_selector = true;
        });
        assert!(snapshot.is_some());
        *rt.startup_snapshot.write().unwrap() = Some(running.clone());
        let sink = Arc::new(TestPutSink::default());
        *sink.mode.lock().unwrap() = Some(old_mode.into());
        *sink.groups.lock().unwrap() = Some(vec![
            group(PROXY_SELECTOR_TAG, old_tag),
            group(
                DASHBOARD_SELECTOR,
                if old_mode == "mesh-direct" {
                    "direct"
                } else {
                    PROXY_SELECTOR_TAG
                },
            ),
        ]);
        sink.follow_puts.store(true, Ordering::SeqCst);
        *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
        let generation = rt.gate.generation();
        let mut saved = running;
        saved["selectedServerId"] = serde_json::json!(new);
        rt.config.save_full(&saved).unwrap();
        let intent = rt.register_selector_intent();
        assert_eq!(
            rt.switch_selected_server_if_current(new, intent)
                .await
                .unwrap(),
            Some(SwitchOutcome::HotSwitched),
            "{old}->{new}"
        );
        assert_eq!(
            rt.gate.generation(),
            generation,
            "{old}->{new} restarted the core"
        );
        assert!(rt.pending_force_restart.read().unwrap().is_none());
        assert_eq!(sink.mode.lock().unwrap().as_deref(), Some(new_mode));
        let ops = sink.operations.lock().unwrap().clone();
        let expected = if new_mode == "mesh-direct" {
            vec![
                format!("mode:{new_mode}"),
                format!("selector:{PROXY_SELECTOR_TAG}:{new_tag}"),
                format!("selector:{DASHBOARD_SELECTOR}:direct"),
            ]
        } else {
            vec![
                format!("selector:{PROXY_SELECTOR_TAG}:{new_tag}"),
                format!("selector:{DASHBOARD_SELECTOR}:{PROXY_SELECTOR_TAG}"),
                format!("mode:{new_mode}"),
            ]
        };
        assert_eq!(ops, expected, "{old}->{new} operation order");
    }
}

#[tokio::test]
async fn android_dual_mode_reuses_one_core_across_ordinary_warp_ts_and_another_ordinary() {
    let mut warp = valid_force_route_wg_node("warp-test", "WARP Test");
    warp["address"] = serde_json::json!("engage.cloudflareclient.com");
    warp["port"] = serde_json::json!(2408);
    warp["wireguardSettings"]["allowedIPs"] = serde_json::json!(["0.0.0.0/0", "::/0"]);
    warp["wireguardSettings"]["alwaysRouteSubnets"] = serde_json::json!(true);
    let (rt, _dir) = test_runtime();
    let mut running = config_with_nodes("node-a", &[mesh_only_ts_node("ts-mesh", "TS Mesh"), warp]);
    running["proxyMode"] = serde_json::json!("smart");
    running["singboxDashboard"] = serde_json::json!(true);
    running["subscriptionProxyPolicy"] = serde_json::json!("follow");
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_named_snapshot(&rt, &running);
    cover_running_binding_roots(&rt, &running);
    if let Some(snapshot) = rt.switch_snapshot.write().unwrap().as_mut() {
        snapshot.mesh_mode_ready = true;
        snapshot.dashboard_mode_selector = true;
    }
    *rt.startup_snapshot.write().unwrap() = Some(running);
    let sink = Arc::new(TestPutSink::default());
    *sink.mode.lock().unwrap() = Some("normal".into());
    *sink.groups.lock().unwrap() = Some(vec![
        group(PROXY_SELECTOR_TAG, "Node A"),
        group(DASHBOARD_SELECTOR, PROXY_SELECTOR_TAG),
    ]);
    sink.follow_puts.store(true, Ordering::SeqCst);
    *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
    let generation = rt.gate.generation();
    for (id, expected_mode) in [
        ("warp-test", "normal"),
        ("ts-mesh", "mesh-direct"),
        ("node-b", "normal"),
    ] {
        let mut disk = rt.config.current().unwrap();
        disk["selectedServerId"] = serde_json::json!(id);
        rt.config.save_full(&disk).unwrap();
        let intent = rt.register_selector_intent();
        assert_eq!(
            rt.switch_selected_server_if_current(id, intent)
                .await
                .unwrap(),
            Some(SwitchOutcome::HotSwitched),
            "selection of {id}"
        );
        assert_eq!(rt.gate.generation(), generation, "{id} restarted the core");
        assert!(rt.pending_force_restart.read().unwrap().is_none());
        assert_eq!(sink.mode.lock().unwrap().as_deref(), Some(expected_mode));
    }
}

#[tokio::test]
async fn superseding_a_mode_rpc_reconciles_before_a_later_ordinary_hot_switch() {
    let (rt, _dir) = test_runtime();
    let mut running = config_with_nodes("node-a", &[mesh_only_ts_node("ts-mesh", "TS Mesh")]);
    running["proxyMode"] = serde_json::json!("smart");
    running["singboxDashboard"] = serde_json::json!(true);
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_named_snapshot(&rt, &running);
    cover_running_binding_roots(&rt, &running);
    if let Some(snapshot) = rt.switch_snapshot.write().unwrap().as_mut() {
        snapshot.mesh_mode_ready = true;
        snapshot.dashboard_mode_selector = true;
    }
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    let sink = Arc::new(TestPutSink::default());
    *sink.mode.lock().unwrap() = Some("normal".into());
    *sink.groups.lock().unwrap() = Some(vec![
        group(PROXY_SELECTOR_TAG, "Node A"),
        group(DASHBOARD_SELECTOR, PROXY_SELECTOR_TAG),
    ]);
    sink.follow_puts.store(true, Ordering::SeqCst);
    *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
    let generation = rt.gate.generation();
    let mut selected_ts = running.clone();
    selected_ts["selectedServerId"] = serde_json::json!("ts-mesh");
    rt.config.save_full(&selected_ts).unwrap();
    let first_intent = rt.register_selector_intent();
    let next_intent = Arc::new(Mutex::new(None));
    let captured = Arc::clone(&next_intent);
    let next_runtime = Arc::clone(&rt);
    *sink.on_mode.lock().unwrap() = Some(Box::new(move || {
        let mut selected_b = next_runtime.config.current().unwrap();
        selected_b["selectedServerId"] = serde_json::json!("node-b");
        next_runtime.config.save_full(&selected_b).unwrap();
        *captured.lock().unwrap() = Some(next_runtime.register_selector_intent());
    }));
    assert_eq!(
        rt.switch_selected_server_if_current("ts-mesh", first_intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::Pending)
    );
    assert_eq!(
        rt.current_config_snapshot().unwrap()["selectedServerId"],
        "node-a"
    );
    assert_eq!(
        sink.mode.lock().unwrap().as_deref(),
        Some("normal"),
        "stale mode was rolled back"
    );
    assert!(rt.selector_reconcile.is_required());
    let second_intent = next_intent.lock().unwrap().unwrap();
    assert_eq!(
        rt.switch_selected_server_if_current("node-b", second_intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::HotSwitched)
    );
    assert_eq!(rt.gate.generation(), generation);
    assert_eq!(sink.mode.lock().unwrap().as_deref(), Some("normal"));
    assert_eq!(
        rt.current_config_snapshot().unwrap()["selectedServerId"],
        "node-b"
    );
    assert!(!rt.selector_reconcile.is_required());
}

#[tokio::test]
async fn residual_mode_or_selector_drift_cannot_claim_an_ordinary_hot_switch() {
    for (mode, dashboard, proxy) in [
        ("mesh-direct", "direct", "Node A"),
        ("normal", "direct", "Node A"),
        ("normal", PROXY_SELECTOR_TAG, "TS Mesh"),
    ] {
        let (rt, _dir) = test_runtime();
        let mut running = config_with_nodes("node-a", &[mesh_only_ts_node("ts-mesh", "TS Mesh")]);
        running["proxyMode"] = serde_json::json!("smart");
        running["singboxDashboard"] = serde_json::json!(true);
        rt.config.save_full(&running).unwrap();
        let running = rt.config.current().unwrap();
        mark_running_with_named_snapshot(&rt, &running);
        cover_running_binding_roots(&rt, &running);
        if let Some(snapshot) = rt.switch_snapshot.write().unwrap().as_mut() {
            snapshot.mesh_mode_ready = true;
            snapshot.dashboard_mode_selector = true;
        }
        *rt.startup_snapshot.write().unwrap() = Some(running.clone());
        let sink = Arc::new(TestPutSink::default());
        *sink.mode.lock().unwrap() = Some(mode.into());
        *sink.groups.lock().unwrap() = Some(vec![
            group(PROXY_SELECTOR_TAG, proxy),
            group(DASHBOARD_SELECTOR, dashboard),
        ]);
        *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
        let mut selected_b = running;
        selected_b["selectedServerId"] = serde_json::json!("node-b");
        rt.config.save_full(&selected_b).unwrap();
        let intent = rt.register_selector_intent();
        assert_eq!(
            rt.switch_selected_server_if_current("node-b", intent)
                .await
                .unwrap(),
            Some(SwitchOutcome::Deferred),
            "mode={mode} dashboard={dashboard} proxy={proxy}"
        );
        assert!(sink.calls().is_empty());
        assert!(rt.selector_reconcile.is_required());
        assert!(rt.pending_force_restart.read().unwrap().is_none());
        rt.gate.bump_generation();
    }
}

#[tokio::test]
async fn saved_full_config_with_mesh_control_drift_waits_for_explicit_apply() {
    for (mode, dashboard, proxy) in [
        ("mesh-direct", PROXY_SELECTOR_TAG, "Node A"),
        ("normal", PROXY_SELECTOR_TAG, "TS Mesh"),
        ("normal", "direct", "Node A"),
    ] {
        let (rt, _dir) = test_runtime();
        let mut running = config_with_nodes("node-a", &[mesh_only_ts_node("ts-mesh", "TS Mesh")]);
        running["proxyMode"] = serde_json::json!("smart");
        running["singboxDashboard"] = serde_json::json!(true);
        rt.config.save_full(&running).unwrap();
        let running = rt.config.current().unwrap();
        mark_running_with_named_snapshot(&rt, &running);
        cover_running_binding_roots(&rt, &running);
        if let Some(snapshot) = rt.switch_snapshot.write().unwrap().as_mut() {
            snapshot.mesh_mode_ready = true;
            snapshot.dashboard_mode_selector = true;
        }
        *rt.startup_snapshot.write().unwrap() = Some(running.clone());
        let sink = Arc::new(TestPutSink::default());
        *sink.mode.lock().unwrap() = Some(mode.into());
        *sink.groups.lock().unwrap() = Some(vec![
            group(PROXY_SELECTOR_TAG, proxy),
            group(DASHBOARD_SELECTOR, dashboard),
        ]);
        *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
        let generation = rt.gate.generation();

        let mut saved = running.clone();
        saved["selectedServerId"] = serde_json::json!("ts-mesh");
        saved["dnsConfig"]["enableFakeIp"] = serde_json::json!(false);
        saved["tunConfig"]["mtu"] = serde_json::json!(1300);
        saved["trafficRules"] = serde_json::json!([{
            "id": "saved-rule", "type": "domain", "values": ["saved.example.test"],
            "action": "direct", "enabled": true
        }]);
        rt.config.save_full(&saved).unwrap();
        let saved = rt.config.current().unwrap();
        assert_eq!(
            rt.switch_mode_with(saved.clone(), true).await,
            SwitchOutcome::Deferred,
            "mode={mode} dashboard={dashboard} proxy={proxy}"
        );
        assert_eq!(rt.gate.generation(), generation);
        assert!(!rt.gate.pending().restart_pending);
        assert!(rt.pending_force_restart.read().unwrap().is_none());
        assert!(sink.calls().is_empty());
        assert!(sink.operations.lock().unwrap().is_empty());
        assert!(rt.selector_reconcile.is_required());
        assert!(rt.restart_deferred.load(Ordering::SeqCst));
        assert!(rt.pending_changes().restart_deferred);
        assert_eq!(rt.current_config_snapshot().unwrap(), running);
        assert_eq!(rt.startup_snapshot.read().unwrap().as_ref(), Some(&running));
        assert_ne!(saved["dnsConfig"], running["dnsConfig"]);
        assert_ne!(saved["tunConfig"], running["tunConfig"]);
        assert_ne!(saved["trafficRules"], running["trafficRules"]);

        assert_eq!(rt.apply_confirmed_for_test().await.0, "applied");
        let (id, pending, source) = rt.pending_force_restart.read().unwrap().clone().unwrap();
        assert!(matches!(source, ForceRestartSource::Confirmed { .. }));
        assert_eq!(
            pending, saved,
            "Apply must carry the exact saved DNS/TUN/rules"
        );
        let (tx, rx) = tokio::sync::oneshot::channel();
        rt.debounced
            .schedule_with_ticket(true, move |outcome, ticket| {
                let _ = tx.send((outcome, ticket));
            });
        let (outcome, ticket) = rx.await.unwrap();
        assert!(matches!(
            outcome,
            polaris_switch_engine::DebouncedOutcome::Proceed(Some(force_id)) if force_id == id
        ));
        let (landed, _, _lease) = rt
            .claim_debounced_restart(Some(id), generation, ticket)
            .unwrap()
            .expect("explicit Apply must claim the saved full snapshot");
        assert_eq!(landed, saved);
        install_startup_snapshot(&rt, &landed);
        *rt.current_config.write().unwrap() = Some(landed);
        rt.restart_deferred.store(false, Ordering::SeqCst);
        rt.selector_reconcile.clear_required();
        rt.finish_lifecycle(LifecycleKind::Restart);
        assert!(!rt.pending_changes().restart_deferred);
    }
}

#[tokio::test]
async fn core_generation_change_during_mode_rpc_stops_old_selector_writes() {
    let (rt, _dir) = test_runtime();
    let mut running = config_with_nodes("node-a", &[mesh_only_ts_node("ts-mesh", "TS Mesh")]);
    running["proxyMode"] = serde_json::json!("smart");
    running["singboxDashboard"] = serde_json::json!(true);
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_named_snapshot(&rt, &running);
    cover_running_binding_roots(&rt, &running);
    if let Some(snapshot) = rt.switch_snapshot.write().unwrap().as_mut() {
        snapshot.mesh_mode_ready = true;
        snapshot.dashboard_mode_selector = true;
    }
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    let sink = Arc::new(TestPutSink::default());
    *sink.mode.lock().unwrap() = Some("normal".into());
    *sink.groups.lock().unwrap() = Some(vec![
        group(PROXY_SELECTOR_TAG, "Node A"),
        group(DASHBOARD_SELECTOR, PROXY_SELECTOR_TAG),
    ]);
    let changed = Arc::clone(&rt);
    *sink.on_mode.lock().unwrap() = Some(Box::new(move || {
        changed.gate.bump_generation();
    }));
    *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
    let mut selected_ts = running;
    selected_ts["selectedServerId"] = serde_json::json!("ts-mesh");
    rt.config.save_full(&selected_ts).unwrap();
    let intent = rt.register_selector_intent();
    assert_eq!(
        rt.switch_selected_server_if_current("ts-mesh", intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::Pending)
    );
    assert!(
        sink.calls().is_empty(),
        "old transaction must not PUT into a replacement core"
    );
    assert_eq!(
        rt.current_config_snapshot().unwrap()["selectedServerId"],
        "node-a"
    );
}

#[tokio::test]
async fn mode_get_to_set_and_set_to_readback_obey_generation_and_intent() {
    for supersede_intent in [false, true] {
        let (rt, _dir) = test_runtime();
        mark_running(&rt);
        let sink = Arc::new(TestPutSink::default());
        *sink.mode.lock().unwrap() = Some("normal".into());
        *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
        let generation = rt.gate.generation();
        let intent = rt.register_selector_intent();
        let owner = Arc::clone(&rt);
        *sink.on_mode_status.lock().unwrap() = Some(Box::new(move || {
            if supersede_intent {
                owner.register_selector_intent();
            } else {
                owner.gate.bump_generation();
            }
        }));
        assert!(
            !rt.set_clash_mode_strict(generation, Some(intent), "mesh-direct")
                .await
        );
        assert!(sink.operations.lock().unwrap().is_empty());
        assert_eq!(sink.mode.lock().unwrap().as_deref(), Some("normal"));
    }

    let (rt, _dir) = test_runtime();
    mark_running(&rt);
    let sink = Arc::new(TestPutSink::default());
    *sink.mode.lock().unwrap() = Some("normal".into());
    *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
    let generation = rt.gate.generation();
    let intent = rt.register_selector_intent();
    let owner = Arc::clone(&rt);
    *sink.on_mode.lock().unwrap() = Some(Box::new(move || {
        owner.gate.bump_generation();
    }));
    assert!(
        !rt.set_clash_mode_strict(generation, Some(intent), "mesh-direct")
            .await
    );
    assert_eq!(
        sink.operations.lock().unwrap().as_slice(),
        ["mode:mesh-direct"]
    );
}

#[tokio::test]
async fn supersession_between_selector_puts_never_sends_the_next_target() {
    for generation_change in [false, true] {
        let (rt, _dir) = test_runtime();
        let mut running = config_with_nodes("node-a", &[mesh_only_ts_node("ts-mesh", "TS Mesh")]);
        running["proxyMode"] = serde_json::json!("smart");
        running["singboxDashboard"] = serde_json::json!(true);
        rt.config.save_full(&running).unwrap();
        let running = rt.config.current().unwrap();
        mark_running_with_named_snapshot(&rt, &running);
        cover_running_binding_roots(&rt, &running);
        if let Some(snapshot) = rt.switch_snapshot.write().unwrap().as_mut() {
            snapshot.mesh_mode_ready = true;
            snapshot.dashboard_mode_selector = true;
        }
        *rt.startup_snapshot.write().unwrap() = Some(running.clone());
        let old_sink = Arc::new(TestPutSink::default());
        *old_sink.mode.lock().unwrap() = Some("normal".into());
        *old_sink.groups.lock().unwrap() = Some(vec![
            group(PROXY_SELECTOR_TAG, "Node A"),
            group(DASHBOARD_SELECTOR, PROXY_SELECTOR_TAG),
        ]);
        old_sink.follow_puts.store(true, Ordering::SeqCst);
        *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&old_sink));
        let replacement = Arc::new(TestPutSink::default());
        let replacement_probe = Arc::clone(&replacement);
        let owner = Arc::clone(&rt);
        *old_sink.on_put.lock().unwrap() = Some(Box::new(move || {
            if generation_change {
                owner.gate.bump_generation();
                *owner.management_api_stub.lock().unwrap() = Some(replacement);
            } else {
                owner.register_selector_intent();
            }
        }));
        let mut selected = running;
        selected["selectedServerId"] = serde_json::json!("ts-mesh");
        rt.config.save_full(&selected).unwrap();
        let intent = rt.register_selector_intent();
        assert_eq!(
            rt.switch_selected_server_if_current("ts-mesh", intent)
                .await
                .unwrap(),
            Some(SwitchOutcome::Pending)
        );
        let calls = old_sink.calls();
        assert_eq!(calls[0], (PROXY_SELECTOR_TAG.into(), "TS Mesh".into()));
        assert!(
            !calls
                .iter()
                .any(|(selector, member)| { selector == DASHBOARD_SELECTOR && member == "direct" }),
            "a superseded transaction must not issue its second target PUT"
        );
        assert!(
            replacement_probe.calls().is_empty(),
            "replacement core was mutated"
        );
        assert_eq!(
            rt.current_config_snapshot().unwrap()["selectedServerId"],
            "node-a"
        );
    }
}

#[tokio::test]
async fn replacement_during_mode_rollback_cannot_receive_selector_rollback() {
    let (rt, _dir) = test_runtime();
    mark_running(&rt);
    let old_sink = Arc::new(TestPutSink::default());
    *old_sink.mode.lock().unwrap() = Some("normal".into());
    *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&old_sink));
    let replacement = Arc::new(TestPutSink::default());
    let replacement_probe = Arc::clone(&replacement);
    let owner = Arc::clone(&rt);
    let readback_sink = Arc::clone(&old_sink);
    *old_sink.on_mode.lock().unwrap() = Some(Box::new(move || {
        // The rollback Set succeeded, but its Get readback races a same-port replacement.
        *readback_sink.on_mode_status.lock().unwrap() = Some(Box::new(move || {
            owner.gate.bump_generation();
            *owner.management_api_stub.lock().unwrap() = Some(replacement);
        }));
    }));
    let plan = polaris_config_engine::builder::hotswitch::HotSwitchPlan {
        puts: vec![polaris_config_engine::builder::hotswitch::HotSwitchPut {
            selector_tag: PROXY_SELECTOR_TAG.into(),
            member_tag: "Node B".into(),
            old_member_tag: Some("Node A".into()),
        }],
        ..Default::default()
    };
    let generation = rt.gate.generation();
    rt.rollback_mode_transition(&plan, "mesh-direct", generation)
        .await;
    assert_eq!(
        old_sink.operations.lock().unwrap().as_slice(),
        ["mode:mesh-direct"]
    );
    assert!(old_sink.calls().is_empty());
    assert!(replacement_probe.calls().is_empty());
}

#[tokio::test]
async fn failed_mode_or_selector_readback_rolls_back_without_false_hot_switch_receipt() {
    let ts = mesh_only_ts_node("ts-mesh", "TS Mesh");
    for (old, new, old_tag, old_mode, failure) in [
        ("node-a", "ts-mesh", "Node A", "normal", "mode"),
        ("ts-mesh", "node-a", "TS Mesh", "mesh-direct", "mode"),
        (
            "ts-mesh",
            DIRECT_SERVER_ID,
            "TS Mesh",
            "mesh-direct",
            "mode",
        ),
        (
            "ts-mesh",
            DIRECT_SERVER_ID,
            "TS Mesh",
            "mesh-direct",
            "selector",
        ),
        (
            "ts-mesh",
            DIRECT_SERVER_ID,
            "TS Mesh",
            "mesh-direct",
            "readback",
        ),
    ] {
        let (rt, _dir) = test_runtime();
        let mut running = config_with_nodes(old, std::slice::from_ref(&ts));
        running["proxyMode"] = serde_json::json!("smart");
        // With UDP/443 blocking on, a switch to direct also needs a route apply.
        // This case exercises the selector-only path and its readback.
        if old == DIRECT_SERVER_ID || new == DIRECT_SERVER_ID {
            running["blockQuic"] = false.into();
        }
        running["singboxDashboard"] = serde_json::json!(true);
        rt.config.save_full(&running).unwrap();
        let running = rt.config.current().unwrap();
        mark_running_with_named_snapshot(&rt, &running);
        if let Some(snapshot) = rt.switch_snapshot.write().unwrap().as_mut() {
            snapshot.mesh_mode_ready = true;
            snapshot.dashboard_mode_selector = true;
        }
        *rt.startup_snapshot.write().unwrap() = Some(running.clone());
        let sink = Arc::new(TestPutSink::default());
        *sink.mode.lock().unwrap() = Some(old_mode.into());
        sink.mode_noop.store(failure == "mode", Ordering::SeqCst);
        sink.follow_puts
            .store(failure != "selector", Ordering::SeqCst);
        *sink.groups.lock().unwrap() = Some(vec![
            group(PROXY_SELECTOR_TAG, old_tag),
            group(
                DASHBOARD_SELECTOR,
                if old_mode == "normal" {
                    PROXY_SELECTOR_TAG
                } else {
                    "direct"
                },
            ),
        ]);
        if failure == "readback" {
            let after_mode = Arc::clone(&sink);
            *sink.on_mode.lock().unwrap() = Some(Box::new(move || {
                let stale = Arc::clone(&after_mode);
                *after_mode.on_groups.lock().unwrap() = Some(Box::new(move || {
                    stale.groups.lock().unwrap().as_mut().unwrap()[1].selected = "stale".into();
                }));
            }));
        }
        *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
        let generation = rt.gate.generation();
        let mut disk = running;
        disk["selectedServerId"] = serde_json::json!(new);
        rt.config.save_full(&disk).unwrap();
        let intent = rt.register_selector_intent();
        assert_eq!(
            rt.switch_selected_server_if_current(new, intent)
                .await
                .unwrap(),
            Some(SwitchOutcome::Deferred),
            "{old}->{new}"
        );
        assert_eq!(
            rt.gate.generation(),
            generation,
            "restart is scheduled, not falsely completed"
        );
        assert!(rt.pending_force_restart.read().unwrap().is_none());
        assert_eq!(sink.mode.lock().unwrap().as_deref(), Some(old_mode));
        if failure == "selector" {
            assert!(!sink
                .operations
                .lock()
                .unwrap()
                .iter()
                .any(|op| op == "mode:normal"));
        }
        if failure == "readback" {
            assert!(sink.operations.lock().unwrap().ends_with(&[
                "mode:mesh-direct".into(),
                format!("selector:{DASHBOARD_SELECTOR}:direct"),
                format!("selector:{PROXY_SELECTOR_TAG}:{old_tag}"),
            ]));
        }
        let groups = sink.groups.lock().unwrap();
        assert!(
            groups
                .as_ref()
                .unwrap()
                .iter()
                .any(|g| g.tag == PROXY_SELECTOR_TAG && g.selected == old_tag),
            "{old}->{new} must leave or restore the old selector"
        );
        drop(groups);
        rt.gate.bump_generation(); // do not allow a fake core's restart timer to run
    }
}

#[tokio::test]
async fn structural_selection_rejects_an_intent_superseded_before_entry() {
    let (rt, _dir) = test_runtime();
    let running = config_with_nodes("node-a", &[mesh_only_ts_node("ts-mesh", "TS Mesh")]);
    rt.config.save_full(&running).unwrap();
    mark_running_with_named_snapshot(&rt, &running);
    let old_intent = rt.register_selector_intent();
    rt.register_selector_intent();
    assert_eq!(
        rt.switch_selected_server_if_current("ts-mesh", old_intent)
            .await
            .unwrap(),
        None,
        "a newer selection owns the running core before the old intent can queue Restart"
    );
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert_eq!(
        rt.current_config_snapshot().unwrap()["selectedServerId"],
        "node-a"
    );
}

#[test]
fn pending_debt_uses_the_applied_projection_after_a_selected_restart() {
    let (rt, _dir) = test_runtime();
    let mut applied = two_node_config(7890, "node-b");
    applied["proxyMode"] = serde_json::json!("smart");
    applied["trafficRules"] = serde_json::json!([
        {
            "id": "r-target", "type": "domain", "values": ["example.test"],
            "action": "proxy", "targetServerId": "node-a", "enabled": true
        },
        {
            "id": "r-target-2", "type": "domain", "values": ["second.example.test"],
            "action": "proxy", "targetServerId": "node-b", "enabled": true
        }
    ]);
    applied["customRules"] = serde_json::json!([{
        "id": "r-external", "type": "domain", "values": ["old.example.test"],
        "action": "proxy", "enabled": true
    }]);
    rt.config.save_full(&applied).unwrap();
    let applied = rt.config.current().unwrap();
    mark_running_with_named_snapshot(&rt, &applied);
    *rt.startup_snapshot.write().unwrap() = Some(applied.clone());
    rt.restart_deferred.store(false, Ordering::SeqCst);

    for (label, update) in [
        (
            "DNS and log",
            serde_json::json!({"dns": false, "log": "debug"}),
        ),
        (
            "external rule value",
            serde_json::json!({"external": "new.example.test"}),
        ),
        (
            "rule selector target",
            serde_json::json!({"target": "node-b"}),
        ),
        (
            "two rule targets swapped with the same target id set",
            serde_json::json!({"swap": true}),
        ),
    ] {
        let mut disk = applied.clone();
        if let Some(fake_ip) = update.get("dns") {
            disk["dnsConfig"]["enableFakeIp"] = fake_ip.clone();
        }
        if let Some(log) = update.get("log") {
            disk["logLevel"] = log.clone();
        }
        if let Some(value) = update.get("external") {
            disk["customRules"][0]["values"] = serde_json::json!([value]);
        }
        if let Some(target) = update.get("target") {
            disk["trafficRules"][0]["targetServerId"] = target.clone();
        }
        if update.get("swap") == Some(&serde_json::json!(true)) {
            disk["trafficRules"][0]["targetServerId"] = serde_json::json!("node-b");
            disk["trafficRules"][1]["targetServerId"] = serde_json::json!("node-a");
        }
        rt.config.save_full(&disk).unwrap();
        assert!(
            rt.pending_changes().restart_deferred,
            "{label} D must remain pending after R' starts"
        );
        rt.config.save_full(&applied).unwrap();
        assert!(
            !rt.pending_changes().restart_deferred,
            "{label} debt clears when D is reverted to applied R"
        );
    }

    let mut display_only = applied;
    display_only["appUpdateChannel"] = serde_json::json!("beta");
    rt.config.save_full(&display_only).unwrap();
    assert!(
        !rt.pending_changes().restart_deferred,
        "UI-only metadata must not invent runtime debt"
    );
}

#[tokio::test]
async fn registered_openconnect_and_masque_full_tunnel_keep_selector_hot_switch() {
    for (label, node) in [
        (
            "OpenConnect",
            serde_json::json!({
                "id":"oc-full", "name":"OC Full", "protocol":"openconnect",
                "address":"127.0.0.1", "port":443, "meshRoutes":["10.51.0.0/24"],
                "openconnectSettings": {
                    "server":"127.0.0.1:443", "username":"synthetic-user",
                    "password":"synthetic-password", "flavor":"anyconnect", "system":false
                }
            }),
        ),
        (
            "MASQUE",
            serde_json::json!({
                "id":"masque-full", "name":"MASQUE Full", "protocol":"masque-client",
                "address":"127.0.0.1", "port":443, "meshRoutes":["10.52.0.0/24"],
                "masqueClientSettings":{"path":"/masque", "version":3}
            }),
        ),
    ] {
        let target = node["id"].as_str().unwrap().to_string();
        let member = node["name"].as_str().unwrap().to_string();
        let (rt, _dir) = test_runtime();
        let running = config_with_nodes("node-a", &[node]);
        rt.config.save_full(&running).unwrap();
        let running = rt.config.current().unwrap();
        mark_running_with_named_snapshot(&rt, &running);
        cover_running_binding_roots(&rt, &running);
        *rt.startup_snapshot.write().unwrap() = Some(running.clone());
        let sink = Arc::new(TestPutSink::default());
        *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, &member)]);
        *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
        let mut disk = running.clone();
        disk["selectedServerId"] = serde_json::json!(target);
        disk["logLevel"] = serde_json::json!("debug");
        rt.config.save_full(&disk).unwrap();
        let intent = rt.register_selector_intent();

        assert_eq!(
            rt.switch_selected_server_if_current(&target, intent)
                .await
                .unwrap(),
            Some(SwitchOutcome::HotSwitched),
            "{label}: full-tunnel endpoint should retain the selector path"
        );
        assert_eq!(sink.calls(), vec![(PROXY_SELECTOR_TAG.into(), member)]);
        assert!(rt.pending_force_restart.read().unwrap().is_none());
        assert_eq!(
            rt.current_config_snapshot().unwrap()["logLevel"],
            running["logLevel"]
        );
        assert_eq!(rt.config.current().unwrap()["logLevel"], "debug");
    }
}

#[tokio::test]
async fn explicit_selection_requires_runtime_readback_and_keeps_staged_d_out_of_r() {
    let (rt, _dir, sink, running) = explicit_selection_fixture();
    rt.switch_snapshot
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .named_rule_by_raw
        .insert(
            "rule_set=local-rs-a".into(),
            RuleIdentity {
                id: "r1".into(),
                name: "运行规则".into(),
            },
        );
    let mut disk = running.clone();
    disk["selectedServerId"] = serde_json::json!("node-b");
    disk["logLevel"] = serde_json::json!("debug"); // 模拟另一个已保存未 Apply 的生成字段。
    disk["trafficRules"] = serde_json::json!([{
        "id": "r1", "remarks": "未应用名称", "type": "ruleSet",
        "values": ["res:a"], "action": "proxy", "enabled": true
    }]);
    rt.config.save_full(&disk).unwrap();
    assert_eq!(
        rt.running_rule_names()["rule_set=local-rs-a"].name,
        "运行规则"
    );
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "Node B")]);
    let intent = rt.register_selector_intent();

    assert_eq!(
        rt.switch_selected_server_if_current("node-b", intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::HotSwitched)
    );
    assert_eq!(
        sink.calls(),
        vec![(PROXY_SELECTOR_TAG.into(), "Node B".into())]
    );
    let runtime = rt.current_config.read().unwrap().clone().unwrap();
    assert_eq!(runtime["selectedServerId"], "node-b");
    assert_eq!(runtime["logLevel"], running["logLevel"], "不能夹带完整 D");
    assert_eq!(rt.config.current().unwrap()["logLevel"], "debug");
    assert_eq!(
        rt.running_rule_names()["rule_set=local-rs-a"].name,
        "运行规则",
        "热切与磁盘 D 保存均不可改写运行规则名称快照"
    );
    assert!(
        rt.pending_force_restart.read().unwrap().is_none(),
        "有效热切不得重启"
    );
    assert!(
        rt.pending_changes().restart_deferred,
        "选择债已清，但 D 的日志/规则改动仍未 Apply，不能把整条欠账提示清掉"
    );
    rt.config.save_full(&runtime).unwrap();
    assert!(
        !rt.pending_changes().restart_deferred,
        "磁盘回退到已热切的 R 后欠账自然清除"
    );
}

#[tokio::test]
async fn manual_hot_switch_closes_captured_connections_only_after_readback() {
    for case in [
        "off",
        "readback-fail",
        "response-lost",
        "confirmed",
        "legacy",
        "snapshot-fail",
    ] {
        let (rt, _dir) = test_runtime();
        let mut running = two_node_config(7891, "node-a");
        running["interruptConnectionsOnSwitch"] = serde_json::json!(case != "off");
        rt.config.save_full(&running).expect("seed D");
        rt.gate.begin();
        let generation = rt.claim_generation(None, LifecycleKind::Start).unwrap();
        mark_running_with_snapshot(&rt, &running);
        *rt.startup_snapshot.write().unwrap() = Some(running.clone());
        rt.finish_lifecycle(LifecycleKind::Start);
        let sink = Arc::new(TestPutSink::default());
        sink.selection_response_lost
            .store(case == "response-lost", Ordering::SeqCst);
        sink.legacy_selector_snapshot
            .store(case == "legacy", Ordering::SeqCst);
        *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
        let connection = |id: &str, chains: &[&str]| polaris_switch_engine::ConnectionSnapshot {
            id: id.into(),
            chains: chains.iter().map(|tag| (*tag).into()).collect(),
            closed_at: 0,
        };
        *sink.connections.lock().unwrap() = vec![
            connection("retired", &["Node A", PROXY_SELECTOR_TAG]),
            connection("old", &["Node A", PROXY_SELECTOR_TAG]),
            connection("other", &["Node C", PROXY_SELECTOR_TAG]),
        ];
        let at_put = Arc::clone(&sink);
        *sink.on_put.lock().unwrap() = Some(Box::new(move || {
            if case == "snapshot-fail" {
                *at_put.connection_snapshot_error.lock().unwrap() =
                    Some(polaris_switch_engine::ManagementError::SnapshotTimeout);
            }
            *at_put.connections.lock().unwrap() = vec![
                connection("old", &["Node B", PROXY_SELECTOR_TAG]),
                connection("after-put", &["Node A", PROXY_SELECTOR_TAG]),
                connection("new", &["Node B", PROXY_SELECTOR_TAG]),
            ];
        }));
        let readback = if case == "readback-fail" {
            "Node A"
        } else {
            "Node B"
        };
        *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, readback)]);
        let mut disk = running.clone();
        disk["selectedServerId"] = serde_json::json!("node-b");
        if case == "response-lost" {
            disk["logLevel"] = serde_json::json!("debug");
        }
        rt.config.save_full(&disk).unwrap();
        let intent = rt.register_selector_intent();

        let outcome = rt
            .switch_selected_server_if_current("node-b", intent)
            .await
            .unwrap();

        let expected = match case {
            "confirmed" => vec!["old", "after-put"],
            "legacy" => vec!["retired", "old", "after-put"],
            "snapshot-fail" => vec!["retired", "old"],
            _ => Vec::new(),
        };
        assert_eq!(*sink.closed_ids.lock().unwrap(), expected, "{case}");
        let expected = match case {
            "response-lost" => SwitchOutcome::SelectionUnconfirmed {
                saved_revision: rt.config.saved_revision(),
            },
            "readback-fail" => SwitchOutcome::Deferred,
            _ => SwitchOutcome::HotSwitched,
        };
        assert_eq!(outcome, Some(expected), "{case}");
        if case == "response-lost" {
            assert_eq!(
                *sink.calls.lock().unwrap(),
                [(PROXY_SELECTOR_TAG.into(), "Node B".into())]
            );
            assert_eq!(rt.current_config_snapshot(), Some(running));
            assert_eq!(rt.config.current().unwrap(), disk);
            assert!(rt.pending_changes().pending_apply);
            assert!(rt.pending_force_restart.read().unwrap().is_none());
            assert_eq!(
                rt.settle_selected_switch_receipt(outcome, generation, intent),
                outcome,
            );
            rt.gate.begin();
            assert_eq!(
                rt.settle_selected_switch_receipt(outcome, generation, intent),
                None,
            );
            rt.finish_lifecycle(LifecycleKind::Start);
            rt.config.save_full(&disk).unwrap();
            assert_eq!(
                rt.settle_selected_switch_receipt(outcome, generation, intent),
                None,
            );
        }
        if case == "off" {
            assert_eq!(sink.connection_snapshot_calls.load(Ordering::SeqCst), 0);
        }
    }
}

#[tokio::test]
async fn explicit_direct_sentinel_is_a_clean_runtime_member_without_quic_blocking() {
    let (rt, _dir, sink, mut running) = explicit_selection_fixture();
    running["blockQuic"] = false.into();
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_snapshot(&rt, &running);
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    let mut disk = running;
    disk["selectedServerId"] = serde_json::json!(DIRECT_SERVER_ID);
    rt.config.save_full(&disk).unwrap();
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, DIRECT_TAG)]);
    let intent = rt.register_selector_intent();
    assert_eq!(
        rt.switch_selected_server_if_current(DIRECT_SERVER_ID, intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::HotSwitched),
        "直连哨兵无需节点指纹，也必须经 proxy-selector 严格读回"
    );
    assert_eq!(
        sink.calls(),
        vec![(PROXY_SELECTOR_TAG.into(), DIRECT_TAG.into())]
    );
    assert_eq!(
        rt.current_config_snapshot().unwrap()["selectedServerId"],
        DIRECT_SERVER_ID
    );
}

#[tokio::test]
async fn explicit_selection_wrong_or_missing_group_falls_back_to_r_only_restart() {
    for groups in [
        Some(vec![group(PROXY_SELECTOR_TAG, "Node A")]),
        Some(vec![]),
        None,
    ] {
        let (rt, _dir, sink, running) = explicit_selection_fixture();
        let mut disk = running.clone();
        disk["selectedServerId"] = serde_json::json!("node-b");
        disk["logLevel"] = serde_json::json!("debug");
        rt.config.save_full(&disk).unwrap();
        *sink.groups.lock().unwrap() = groups;
        let intent = rt.register_selector_intent();

        assert_eq!(
            rt.switch_selected_server_if_current("node-b", intent)
                .await
                .unwrap(),
            Some(SwitchOutcome::Deferred),
            "错值、缺 selector、读回不可用都不能报已应用"
        );
        assert_eq!(
            rt.current_config.read().unwrap().as_ref().unwrap()["selectedServerId"],
            "node-a"
        );
        assert!(rt.pending_force_restart.read().unwrap().is_none());
        let force = rt.current_config_snapshot().unwrap();
        assert_eq!(force["selectedServerId"], "node-a");
        assert_eq!(
            force["logLevel"], running["logLevel"],
            "fallback 不可夹带 D"
        );
        assert!(
            rt.pending_changes().restart_deferred,
            "等待重启时选择债可见"
        );
        rt.gate.bump_generation(); // 让定时器让位，假核不可真正重启。
    }
}

#[tokio::test]
async fn explicit_selection_superseded_during_put_never_acks_or_restarts() {
    for stop in [false, true] {
        let (rt, _dir, sink, running) = explicit_selection_fixture();
        let mut disk = running.clone();
        disk["selectedServerId"] = serde_json::json!("node-b");
        rt.config.save_full(&disk).unwrap();
        *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "Node B")]);
        let owner = Arc::clone(&rt);
        *sink.on_put.lock().unwrap() = Some(Box::new(move || {
            if stop {
                owner.gate.bump_generation();
                owner.status.write().unwrap().running = false;
            } else {
                owner.register_selector_intent();
            }
        }));
        let intent = rt.register_selector_intent();

        assert_eq!(
            rt.switch_selected_server_if_current("node-b", intent)
                .await
                .unwrap(),
            Some(SwitchOutcome::Pending)
        );
        assert_eq!(
            rt.current_config.read().unwrap().as_ref().unwrap()["selectedServerId"],
            "node-a"
        );
        assert!(
            rt.pending_force_restart.read().unwrap().is_none(),
            "旧腿不得拉起新核"
        );
    }
}

#[tokio::test]
async fn full_restart_claim_during_selected_put_queues_current_selection_for_drain() {
    let (rt, _dir, sink, running) = explicit_selection_fixture();
    let mut disk = running.clone();
    disk["selectedServerId"] = serde_json::json!("node-b");
    rt.config.save_full(&disk).unwrap();
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "Node B")]);
    let owner = Arc::clone(&rt);
    *sink.on_put.lock().unwrap() = Some(Box::new(move || {
        let generation = owner.gate.generation();
        assert!(owner.gate.try_begin_restart(generation, None).is_some());
    }));
    let intent = rt.register_selector_intent();

    assert_eq!(
        rt.switch_selected_server_if_current("node-b", intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::Pending)
    );
    assert_eq!(
        rt.current_config.read().unwrap().as_ref().unwrap()["selectedServerId"],
        "node-a",
        "old R must not be committed after Full restart claims the gate"
    );
    assert!(matches!(
        rt.pending_switch.read().unwrap().as_ref(),
        Some((_, PendingSwitch::Selected { server_id, intent_generation }))
            if server_id == "node-b" && *intent_generation == intent
    ));

    rt.finish_lifecycle(LifecycleKind::Restart);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if rt.current_config.read().unwrap().as_ref().unwrap()["selectedServerId"] == "node-b" {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("restart drain must replay the latest selected intent");
    assert_eq!(sink.calls().len(), 2);
}

#[tokio::test]
async fn full_restart_claim_during_unchanged_readback_queues_only_current_selection() {
    for newer_intent in [false, true] {
        let (rt, _dir, sink, running) = explicit_selection_fixture();
        rt.config.save_full(&running).unwrap();
        *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "Node B")]);
        let intent = rt.register_selector_intent();
        let starting_generation = rt.core_generation();
        let owner = Arc::clone(&rt);
        *sink.on_groups.lock().unwrap() = Some(Box::new(move || {
            if newer_intent {
                owner.register_selector_intent();
            } else {
                let generation = owner.gate.generation();
                assert!(owner.gate.try_begin_restart(generation, None).is_some());
            }
        }));

        assert_eq!(
            rt.switch_selected_server_if_current("node-a", intent)
                .await
                .unwrap(),
            Some(SwitchOutcome::Pending)
        );
        assert_eq!(
            rt.current_config_snapshot().unwrap()["selectedServerId"],
            "node-a"
        );
        let queued = rt.pending_switch.read().unwrap().clone();
        if newer_intent {
            assert!(queued.is_none(), "superseded intent must never be replayed");
            assert_eq!(
                rt.settle_selected_switch_receipt(
                    Some(SwitchOutcome::Pending),
                    starting_generation,
                    intent,
                ),
                None,
                "newer intent must silence the obsolete receipt"
            );
        } else {
            assert!(matches!(
                queued.as_ref(),
                Some((_, PendingSwitch::Selected { server_id, intent_generation }))
                    if server_id == "node-a" && *intent_generation == intent
            ));
            assert_eq!(
                rt.settle_selected_switch_receipt(
                    Some(SwitchOutcome::Pending),
                    starting_generation,
                    intent,
                ),
                Some(SwitchOutcome::Pending),
                "queued same-intent selection must remain visible as pending"
            );
            *rt.pending_switch.write().unwrap() = None;
            assert_eq!(
                rt.settle_selected_switch_receipt(
                    Some(SwitchOutcome::Pending),
                    starting_generation,
                    intent,
                ),
                None,
                "generation change without an owned replay may not claim pending"
            );
        }
    }
}

#[test]
fn explicit_selection_writer_keeps_its_owner_during_lifecycle_lock_contention() {
    let (rt, _dir, _sink, _running) = explicit_selection_fixture();
    let selection_generation = rt.automatic_selection_generation();
    let generation = selection_generation.unwrap();
    let (held, ready) = std::sync::mpsc::sync_channel(0);
    let (release, done) = std::sync::mpsc::channel();
    let mut owner = std::thread::scope(|scope| {
        let gate = &rt.gate;
        scope.spawn(move || {
            gate.with_current_generation(generation, |_| {
                held.send(()).unwrap();
                done.recv_timeout(std::time::Duration::from_secs(2))
                    .expect("the saved writer must finish while the lifecycle lock is held");
            })
            .unwrap();
        });
        ready.recv().unwrap();
        let (owner, saved) = rt
            .config
            .update(|disk| {
                disk["selectedServerId"] = "node-b".into();
                let intent = rt.register_selector_intent();
                ConfigDecision::Write(rt.own_automatic_selection(
                    "node-b",
                    intent,
                    selection_generation,
                    ExitSelectionSource::Renderer,
                ))
            })
            .unwrap();
        release.send(()).unwrap();
        assert_eq!(saved.unwrap()["selectedServerId"], "node-b");
        owner.expect("lock contention must not turn the in-flight switch into pending work")
    });
    owner.mark_committed();
    assert!(!rt.pending_changes().pending_apply);
    let saved_revision = rt.config.saved_revision();
    assert_ne!(rt.bump_generation(), generation);
    assert!(rt
        .executing_automatic_selection("node-b", saved_revision)
        .is_none());
    assert!(rt.pending_changes().pending_apply);
    drop(owner);
}

#[test]
fn explicit_selection_receipt_rejects_old_pending_and_old_success() {
    let (rt, _dir, _sink, _running) = explicit_selection_fixture();
    let generation = rt.core_generation();
    let old_intent = rt.register_selector_intent();
    rt.register_selector_intent();
    for old in [SwitchOutcome::Pending, SwitchOutcome::HotSwitched] {
        assert_eq!(
            rt.settle_selected_switch_receipt(Some(old), generation, old_intent),
            None,
            "新选择已接管时旧请求既不可报 applied，也不可伪报 pending"
        );
    }

    let current_intent = rt.register_selector_intent();
    rt.gate.claim_generation(None, LifecycleKind::Stop);
    assert_eq!(
        rt.settle_selected_switch_receipt(Some(SwitchOutcome::Pending), generation, current_intent),
        Some(SwitchOutcome::NotRunning),
        "Stop 已接管时旧排队回执应说明下次启动才生效"
    );
}

#[tokio::test]
async fn failed_selection_stays_deferred_until_explicit_stop_takes_over() {
    let (rt, _dir, sink, running) = explicit_selection_fixture();
    let mut disk = running.clone();
    disk["selectedServerId"] = serde_json::json!("node-b");
    rt.config.save_full(&disk).unwrap();
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "Node A")]);
    let intent = rt.register_selector_intent();
    let generation = rt.gate.generation();
    let outcome = rt
        .switch_selected_server_if_current("node-b", intent)
        .await
        .unwrap();
    assert_eq!(outcome, Some(SwitchOutcome::Deferred));
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert_eq!(rt.current_config_snapshot().unwrap(), running);
    assert_eq!(rt.gate.generation(), generation);
    rt.gate.claim_generation(None, LifecycleKind::Stop);
    assert_eq!(
        rt.settle_selected_switch_receipt(outcome, generation, intent),
        Some(SwitchOutcome::NotRunning)
    );
}

#[tokio::test]
async fn automatic_selection_hides_only_its_in_flight_selection_and_reveals_deferred() {
    let (rt, _dir, sink, _) = explicit_selection_fixture();
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "Node A")]);
    let generation = rt.automatic_selection_generation();
    let mut owner = rt
        .config
        .update(|disk| {
            disk["selectedServerId"] = "node-b".into();
            let intent = rt.register_selector_intent();
            ConfigDecision::Write((
                intent,
                rt.own_automatic_selection(
                    "node-b",
                    intent,
                    generation,
                    ExitSelectionSource::Renderer,
                )
                .unwrap(),
            ))
        })
        .unwrap()
        .0;
    owner.1.mark_committed();
    assert!(!rt.pending_changes().pending_apply);
    assert!(
        rt.pending_changes_against(Some(&rt.config.current().unwrap()))
            .pending_apply,
        "admission must still see the real saved debt"
    );
    assert_eq!(
        rt.switch_selected_server_if_current("node-b", owner.0)
            .await
            .unwrap(),
        Some(SwitchOutcome::Deferred)
    );
    drop(owner);
    assert!(rt.pending_changes().pending_apply);
}

#[test]
fn automatic_selection_never_borrows_another_revision_or_hides_prior_debt() {
    let (rt, _dir, _, running) = explicit_selection_fixture();
    let mut prior = rt.config.current().unwrap();
    prior["logLevel"] = "debug".into();
    rt.config.save_full(&prior).unwrap();
    let generation = rt.automatic_selection_generation();
    let source = ExitSelectionSource::NativeMenu {
        action_key: crate::i18n::key::TRAY_NODES,
    };
    let mut owner = rt
        .config
        .update(|disk| {
            disk["selectedServerId"] = "node-b".into();
            let intent = rt.register_selector_intent();
            ConfigDecision::Write(
                rt.own_automatic_selection("node-b", intent, generation, source)
                    .unwrap(),
            )
        })
        .unwrap()
        .0;
    owner.mark_committed();
    let saved = rt.config.current().unwrap();
    assert_eq!(
        rt.executing_automatic_selection("node-b", rt.config.saved_revision()),
        Some(source)
    );
    assert!(
        rt.pending_changes().pending_apply,
        "prior log change must remain"
    );
    rt.config.save_full(&running).unwrap();
    rt.config.save_full(&saved).unwrap();
    assert!(rt
        .executing_automatic_selection("node-b", rt.config.saved_revision())
        .is_none());
    assert!(
        rt.pending_changes().pending_apply,
        "equal bytes are a new revision"
    );
}

#[tokio::test]
async fn explicit_selection_dirty_target_is_deferred_without_put_and_pending_bar_tracks_it() {
    let (rt, _dir, sink, running) = explicit_selection_fixture();
    let mut disk = running.clone();
    disk["selectedServerId"] = serde_json::json!("node-b");
    disk["servers"][1]["port"] = serde_json::json!(29002);
    rt.config.save_full(&disk).unwrap();
    let intent = rt.register_selector_intent();
    assert_eq!(
        rt.switch_selected_server_if_current("node-b", intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::Deferred)
    );
    assert!(sink.calls().is_empty());
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    let pending = rt.pending_changes();
    assert!(pending.restart_deferred);
    assert_eq!(
        serde_json::to_value(pending).unwrap()["configChanges"],
        serde_json::json!([{
            "kind": "exit",
            "before": { "kind": "node", "name": "Node A" },
            "after": { "kind": "node", "name": "Node B" }
        }])
    );
    assert_eq!(
        rt.current_config_snapshot().unwrap()["selectedServerId"],
        "node-a",
        "未应用 D 选中 node-b 时，检测读取的 R 仍必须是 node-a"
    );
    disk["servers"][1]["name"] = "Node A".into();
    rt.config.save_full(&disk).unwrap();
    assert_eq!(
        serde_json::to_value(rt.pending_changes()).unwrap()["configChanges"],
        serde_json::json!([{
            "kind": "setting", "field": "selectedServerId", "before": null, "after": null
        }])
    );

    // 用户切回当前运行出口后，选择债由 D/R 真值比较自然清掉；不误清别的 Save 债。
    rt.config.save_full(&running).unwrap();
    assert!(!rt.pending_changes().restart_deferred);
    assert!(rt.pending_changes().config_changes.is_empty());
}

#[test]
fn selected_outbound_admission_copies_only_the_new_target() {
    use super::super::hot_switch::append_selected_outbound;

    let mut running = two_node_config(7891, "node-a");
    running["servers"]
        .as_array_mut()
        .unwrap()
        .push(mesh_only_ts_node("ts-a", "Existing Tailnet"));
    let mut saved = running.clone();
    saved["mixedPort"] = 17891.into();
    saved["servers"][1]["port"] = 29002.into();
    let mut clone = running["servers"][0].clone();
    clone["id"] = "cloned-exit".into();
    clone["name"] = "Node A copy".into();
    let mesh = mesh_only_ts_node("ts-b", "New Tailnet");
    saved["servers"]
        .as_array_mut()
        .unwrap()
        .extend([clone.clone(), mesh.clone()]);

    let mut expected = running.clone();
    expected["servers"].as_array_mut().unwrap().push(clone);
    assert!(
        append_selected_outbound(&mut running, &saved, "cloned-exit", Platform::Linux).is_some()
    );
    assert!(append_selected_outbound(&mut running, &saved, "node-b", Platform::Linux).is_none());
    assert!(append_selected_outbound(&mut running, &saved, "ts-b", Platform::Ios).is_none());
    assert_eq!(running, expected);

    let mut duplicate = saved.clone();
    duplicate["servers"]
        .as_array_mut()
        .unwrap()
        .push(mesh.clone());
    assert!(
        append_selected_outbound(&mut running, &duplicate, "ts-b", Platform::Android).is_none()
    );
    let mut changed_identity = saved.clone();
    changed_identity["meshRouteState"] = serde_json::json!({
        "schemaVersion":1, "localId":"local", "revision":"1",
        "identities":[{
            "serverId":"ts-b", "identityEpoch":"epoch-b", "controlAuthority":"https://controlplane.tailscale.com",
            "selfStableId":"self-b", "bindingState":"bound", "evidenceSource":"status"
        }],
        "observations":[], "reservations":[], "intent":{"revision":"1","desiredRun":"stopped"}, "identityEffects":[]
    });
    assert!(
        append_selected_outbound(&mut running, &changed_identity, "ts-b", Platform::Android)
            .is_none()
    );
    assert_eq!(running, expected);

    let mut managed_running = running.clone();
    managed_running["meshRouteState"] = changed_identity["meshRouteState"].clone();
    let mut managed_expected = managed_running.clone();
    managed_expected["servers"]
        .as_array_mut()
        .unwrap()
        .push(mesh.clone());
    assert!(append_selected_outbound(
        &mut managed_running,
        &changed_identity,
        "ts-b",
        Platform::Android
    )
    .is_some());
    assert_eq!(managed_running, managed_expected);

    expected["servers"].as_array_mut().unwrap().push(mesh);
    assert!(append_selected_outbound(&mut running, &saved, "ts-b", Platform::Android).is_some());
    assert!(append_selected_outbound(&mut running, &saved, "ts-b", Platform::Android).is_none());
    assert_eq!(running, expected);
}

#[tokio::test]
async fn explicit_selection_busy_replays_latest_id_but_stop_discards_it() {
    let (rt, _dir, _sink, running) = explicit_selection_fixture();
    let mut disk = running.clone();
    disk["selectedServerId"] = serde_json::json!("node-b");
    rt.config.save_full(&disk).unwrap();
    rt.gate.begin();
    let intent = rt.register_selector_intent();
    assert_eq!(
        rt.switch_selected_server_if_current("node-b", intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::Pending)
    );
    assert!(matches!(
        rt.pending_switch.read().unwrap().as_ref(),
        Some((_, PendingSwitch::Selected { server_id, .. })) if server_id == "node-b"
    ));
    rt.finish_lifecycle(LifecycleKind::Stop);
    assert!(rt.pending_switch.read().unwrap().is_none());
    assert!(rt.pending_force_restart.read().unwrap().is_none());
}

#[tokio::test]
async fn explicit_selection_busy_replays_only_latest_selection_after_start_settles() {
    let (rt, _dir, sink, running) = explicit_selection_fixture();
    rt.gate.begin();
    let mut first_disk = running.clone();
    first_disk["selectedServerId"] = serde_json::json!(DIRECT_SERVER_ID);
    rt.config.save_full(&first_disk).unwrap();
    let first_intent = rt.register_selector_intent();
    assert_eq!(
        rt.switch_selected_server_if_current(DIRECT_SERVER_ID, first_intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::Pending)
    );
    let mut disk = running.clone();
    disk["selectedServerId"] = serde_json::json!("node-b");
    rt.config.save_full(&disk).unwrap();
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "Node B")]);
    let latest_intent = rt.register_selector_intent();
    assert_eq!(
        rt.switch_selected_server_if_current("node-b", latest_intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::Pending)
    );
    rt.finish_lifecycle(LifecycleKind::Start);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while sink.calls().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("settle 后须执行最终选择");
    assert_eq!(
        sink.calls(),
        vec![(PROXY_SELECTOR_TAG.into(), "Node B".into())]
    );
    assert_eq!(
        rt.current_config.read().unwrap().as_ref().unwrap()["selectedServerId"],
        "node-b"
    );
}

#[tokio::test]
async fn explicit_selection_preserves_existing_apply_snapshot_fields() {
    let (rt, _dir, sink, running) = explicit_selection_fixture();
    let mut disk = running.clone();
    disk["selectedServerId"] = serde_json::json!("node-b");
    disk["logLevel"] = serde_json::json!("debug");
    rt.config.save_full(&disk).unwrap();
    let apply_id = rt.force_restart_seq.fetch_add(1, Ordering::SeqCst);
    *rt.pending_force_restart.write().unwrap() =
        Some((apply_id, disk.clone(), ForceRestartSource::Full));
    rt.gate.set_force_restart(apply_id);
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "Node B")]);

    let intent = rt.register_selector_intent();
    assert_eq!(
        rt.switch_selected_server_if_current("node-b", intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::HotSwitched)
    );
    let (retained_id, pending, source) = rt.pending_force_restart.read().unwrap().clone().unwrap();
    assert_eq!(source, ForceRestartSource::Full);
    assert_eq!(retained_id, apply_id);
    assert_eq!(pending["selectedServerId"], "node-b");
    assert_eq!(
        pending["logLevel"], "debug",
        "显式 Apply 的其它授权字段必须保留"
    );
    assert_eq!(
        rt.current_config.read().unwrap().as_ref().unwrap()["logLevel"],
        running["logLevel"]
    );
}

#[tokio::test]
async fn selected_rule_confirmation_failure_restarts_only_the_running_projection() {
    let (rt, _dir, running, edited, api) = rule_debt_fixture(false);
    let sink = rt.management_api_stub.lock().unwrap().clone().unwrap();
    let previous_intent = rt.register_selector_intent();
    assert!(
        rt.sync_custom_rule_files(
            &serde_json::from_value::<UserConfig>(edited).unwrap(),
            rt.core_generation(),
            previous_intent
        )
        .await
    );
    // A preceding transaction published new rules but never committed R. The
    // selected-only successor cannot confirm repair, and must restart only R's
    // selected-node projection, preserving unrelated saved D edits.
    api.fail_reads.store(true, Ordering::SeqCst);
    let mut disk = running.clone();
    disk["selectedServerId"] = serde_json::json!("node-b");
    disk["logLevel"] = serde_json::json!("debug");
    rt.config.save_full(&disk).unwrap();
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "Node B")]);

    let intent = rt.register_selector_intent();
    assert_eq!(
        rt.switch_selected_server_if_current("node-b", intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::Deferred),
        "unconfirmed rule publication debt must request a projection-scoped restart"
    );
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    let projected = rt.current_config_snapshot().unwrap();
    assert_eq!(projected["selectedServerId"], "node-a");
    assert_eq!(projected["logLevel"], running["logLevel"]);
    assert_eq!(rt.config.current().unwrap()["logLevel"], "debug");
    rt.gate.bump_generation(); // Fake runtime must not execute the scheduled restart.
}

// ══════════════════════════════════════════════════════════════════════════════
// P1 契约收口：pending_changes() = {added, modified, removed}
//
// 这批测试的分母（R5）：`pending_changes()` 此前 **零覆盖**。先钉住四态基线，再谈「改对了」——
// 否则改完无法区分「修好了」与「换了个错法」。
// ══════════════════════════════════════════════════════════════════════════════

/// 装一副「起核快照」：`startup_snapshot`（id 集基准）+ `switch_snapshot`（指纹基准）。
/// 二者在生产的起核就绪腿相隔 8 行同置，是同刻同源的孪生对 —— 测试里也必须同置，
/// 只装一半会造出生产中不可达的形态。
fn install_startup_snapshot(rt: &ProxyRuntime, cfg: &Value) {
    let uc: UserConfig = serde_json::from_value(cfg.clone()).expect("测试配置应可解析");
    *rt.startup_snapshot.write().unwrap() = Some(cfg.clone());
    *rt.switch_snapshot.write().unwrap() = Some(SwitchSnapshot {
        mesh_mode_ready: false,
        dashboard_mode_selector: false,
        fingerprints: node_fingerprints::modified_table(&uc.servers),
        dirty_fingerprints: node_fingerprints::dirty_table(&uc.servers),
        measurement_fingerprints: node_fingerprints::measurement_table_config(&uc),
        ..Default::default()
    });
}

/// **契约形状**（T1-8）：键集恰为 `{added, modified, removed, restartDeferred}` —— 不多不少。
///
/// 旧契约 `{added, updated, deleted}` 里 `updated` = `old ∩ new`（全部存活 id，与改没改过无关），
/// 前端从不消费；留着它只会让后来者按旧名字读出旧含义。
///
/// `restartDeferred`（P4）是**第四个键而非第四个数组**：它回答的是「有没有非节点结构性变更
/// 被『保存不重启』降级」，这类改动一个节点都不动，塞进任何一个 id 数组都是撒谎。
/// 键名走 camelCase（`#[serde(rename_all)]`）与前端契约同形。
///
/// **变异对照**：给 `PendingChangesSummary` 加回 `updated` 字段 → 键集断言转红；
/// 去掉 `#[serde(rename_all = "camelCase")]` → 键名变 `restart_deferred` → 同样转红。
#[test]
fn pending_changes_contract_has_exactly_five_typed_fields() {
    let (rt, _dir) = test_runtime();
    let v = serde_json::to_value(rt.pending_changes()).expect("契约体应可序列化");
    let mut keys: Vec<&str> = v
        .as_object()
        .expect("对象形")
        .keys()
        .map(|k| &**k)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "added",
            "modified",
            "pendingApply",
            "removed",
            "restartDeferred"
        ]
    );
    assert_eq!(
        v,
        serde_json::json!({"added":[],"modified":[],"removed":[],"restartDeferred":false,"pendingApply":false})
    );
}

#[tokio::test]
async fn keep_connection_releases_only_the_matching_restart_choice() {
    let (rt, _dir, sink, running) = explicit_selection_fixture();
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_snapshot(&rt, &running);
    let mut desired = running.clone();
    desired["mixedPort"] = 22468.into();
    rt.config.save_full(&desired).unwrap();
    let desired = rt.config.current().unwrap();
    let undo = rt.pending_changes().saved_settings_revert_token.unwrap();
    let previous = rt.restart_choice_for_test().restart_confirmation.unwrap();
    let current = rt.restart_choice_for_test().restart_confirmation.unwrap();

    assert_eq!(
        rt.cancel_runtime_restart_choice(&previous).status,
        "conflict"
    );
    assert_eq!(
        rt.apply_pending_transaction(Some(previous)).await.status,
        "conflict",
    );
    assert_eq!(
        rt.cancel_runtime_restart_choice(&current).status,
        "cancelled"
    );
    assert_eq!(
        rt.apply_pending_transaction(Some(current)).await.status,
        "conflict",
    );
    assert_eq!(rt.config.current().unwrap(), desired);
    assert_eq!(rt.current_config_snapshot(), Some(running.clone()));
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert_eq!(
        rt.pending_changes().saved_settings_revert_token,
        Some(undo.clone())
    );
    assert!(rt.revert_saved_proxy_settings(&undo, |_| {}).await);
    assert_eq!(rt.config.current().unwrap(), running);
    assert!(sink.calls().is_empty());
}

#[tokio::test]
async fn revert_saved_proxy_settings_requires_the_current_receipt_and_preserves_other_edits() {
    let (rt, _dir, sink, mut running) = explicit_selection_fixture();
    running["controlPort"] = 9090.into();
    running["configSchemaVersion"] = 4.into();
    running["dnsConfig"]["enableFakeIp"] = false.into();
    running["dnsDefaults"]["unmatchedAction"] =
        serde_json::json!({"type": "server", "serverId": "builtin-domestic"});
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_snapshot(&rt, &running);
    let mut saved = running.clone();
    saved["selectedServerId"] = "node-b".into();
    saved["mixedPort"] = 9090.into();
    saved["dnsConfig"]["enableFakeIp"] = true.into();
    saved["dnsDefaults"]["unmatchedAction"] = serde_json::json!({"type": "fakeIp"});
    saved["dnsDefaults"]["realQueryFallbackAction"] =
        serde_json::json!({"type": "server", "serverId": "builtin-domestic"});
    rt.config.save_full(&saved).unwrap();
    assert_eq!(rt.config.current().unwrap()["controlPort"], 9091);
    let original = rt.pending_changes().saved_settings_revert_token.unwrap();
    saved["servers"][1]["name"] = "New name".into();
    rt.config.save_full(&saved).unwrap();

    assert!(!rt.revert_saved_proxy_settings(&original, |_| {}).await);
    let old_generation = rt.pending_changes().saved_settings_revert_token.unwrap();
    rt.gate.bump_generation();
    assert!(
        !rt.revert_saved_proxy_settings(&old_generation, |_| {})
            .await
    );
    let token = rt.pending_changes().saved_settings_revert_token.unwrap();

    let before_external_edit = std::fs::read(rt.config.path()).unwrap();
    let cached = rt.config.current().unwrap();
    let mut externally_edited = cached.clone();
    externally_edited["mixedPort"] = 8888.into();
    let external_bytes = serde_json::to_vec(&externally_edited).unwrap();
    std::fs::write(rt.config.path(), &external_bytes).unwrap();
    assert!(rt.pending_changes().saved_settings_revert_token.is_none());
    assert!(!rt.revert_saved_proxy_settings(&token, |_| {}).await);
    assert_eq!(std::fs::read(rt.config.path()).unwrap(), external_bytes);
    assert_eq!(rt.config.current().unwrap(), cached);
    std::fs::write(rt.config.path(), before_external_edit).unwrap();

    assert!(rt.revert_saved_proxy_settings(&token, |_| {}).await);
    assert!(!rt.revert_saved_proxy_settings(&token, |_| {}).await);
    let desired = rt.config.current().unwrap();
    assert_eq!(desired["selectedServerId"], "node-a");
    assert_eq!(desired["mixedPort"], running["mixedPort"]);
    assert_eq!(desired["controlPort"], 9090);
    assert_eq!(desired["dnsConfig"]["enableFakeIp"], false);
    assert_eq!(
        desired["dnsDefaults"]["unmatchedAction"],
        running["dnsDefaults"]["unmatchedAction"]
    );
    assert_eq!(
        desired["dnsDefaults"]["realQueryFallbackAction"],
        running["dnsDefaults"]["realQueryFallbackAction"]
    );
    assert_eq!(desired["servers"][1]["name"], "New name");
    assert_eq!(rt.current_config_snapshot(), Some(running.clone()));
    assert!(sink.calls().is_empty());
    assert!(rt.pending_changes().saved_settings_revert_token.is_none());

    saved["controlPort"] = 19090.into();
    rt.config.save_full(&saved).unwrap();
    let saved = rt.config.current().unwrap();
    let mut running_with_removed_resolver = running.clone();
    running_with_removed_resolver["dnsDefaults"]["unmatchedAction"] =
        serde_json::json!({"type": "server", "serverId": "removed-resolver"});
    mark_running_with_snapshot(&rt, &running_with_removed_resolver);
    assert!(!rt.revert_saved_proxy_settings(&token, |_| {}).await);
    assert_eq!(rt.config.current().unwrap(), saved);
    assert!(rt.pending_changes().saved_settings_revert_token.is_none());
}

#[tokio::test]
async fn revert_saved_tailscale_runtime_fields_only_for_the_current_owned_revision() {
    let (rt, _dir, sink, mut running) = explicit_selection_fixture();
    running["servers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": "mesh-node", "name": "Mesh", "protocol": "tailscale", "address": "", "port": 0,
            "tailscaleSettings": {
                "hostname": "mesh",
                "retainedAuthKey": {
                    "authKey": "old-test-key",
                    "controlAuthority": "https://controlplane.tailscale.com"
                }
            }
        }));
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_snapshot(&rt, &running);
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());

    let mut saved = running.clone();
    saved["servers"][2]["onDemand"] = true.into();
    saved["servers"][2]["meshInboundPolicy"] = serde_json::json!({"mode":"block"});
    saved["servers"][2]["name"] = "Renamed mesh".into();
    rt.config.save_full(&saved).unwrap();
    let saved = rt.config.current().unwrap();

    let pending = rt.pending_changes();
    assert_eq!(pending.modified, ["mesh-node"]);
    assert!(
        pending.saved_settings_revert_token.is_none(),
        "no emitted endpoint"
    );
    {
        let mut snapshot = rt.switch_snapshot.write().unwrap();
        let snapshot = snapshot.as_mut().unwrap();
        snapshot.id_to_tag.insert("mesh-node".into(), "Mesh".into());
        snapshot.endpoint_tags.insert("Mesh".into());
    }
    let mut different_login = saved.clone();
    different_login["servers"][2]["tailscaleSettings"]["controlUrl"] =
        "https://new-control.example".into();
    rt.config.save_full(&different_login).unwrap();
    assert!(rt.pending_changes().saved_settings_revert_token.is_none());
    rt.config.save_full(&saved).unwrap();

    let stale = rt.pending_changes().saved_settings_revert_token.unwrap();
    let mut interim = saved.clone();
    interim["servers"][2]["onDemand"] = false.into();
    rt.config.save_full(&interim).unwrap();
    rt.config.save_full(&saved).unwrap();
    assert_eq!(rt.config.current().unwrap(), saved);
    assert!(!rt.revert_saved_proxy_settings(&stale, |_| {}).await);

    let current = rt.pending_changes().saved_settings_revert_token.unwrap();
    assert!(rt.revert_saved_proxy_settings(&current, |_| {}).await);
    let mut expected = saved;
    let node = expected["servers"][2].as_object_mut().unwrap();
    node.remove("onDemand");
    node.remove("meshInboundPolicy");
    assert_eq!(rt.config.current().unwrap(), expected);
    assert!(rt.pending_changes().saved_settings_revert_token.is_none());

    expected["servers"][2]["onDemand"] = true.into();
    expected["servers"][2]["meshInboundPolicy"] = serde_json::json!({"mode":"block"});
    expected["servers"][2]["tailscaleSettings"]["authKey"] = "new-test-key".into();
    rt.config.save_full(&expected).unwrap();
    let mut expected = rt.config.current().unwrap();
    assert_eq!(
        expected["servers"][2]["tailscaleSettings"]["retainedAuthKey"]["authKey"],
        "new-test-key"
    );
    let current = rt.pending_changes().saved_settings_revert_token.unwrap();
    assert!(rt.revert_saved_proxy_settings(&current, |_| {}).await);
    expected["servers"][2]
        .as_object_mut()
        .unwrap()
        .remove("onDemand");
    assert_eq!(rt.config.current().unwrap(), expected);
    assert_eq!(rt.current_config_snapshot(), Some(running));
    assert!(rt.pending_changes().saved_settings_revert_token.is_none());
    assert!(sink.calls().is_empty());
}

#[tokio::test]
async fn revert_saved_tailscale_default_has_no_debt_and_an_addition_has_no_undo() {
    let (rt, _dir, _, mut running) = explicit_selection_fixture();
    running["servers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": "mesh-node", "name": "Mesh", "protocol": "tailscale", "address": "", "port": 0,
            "tailscaleSettings": {"hostname": "mesh"}
        }));
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_snapshot(&rt, &running);
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());
    {
        let mut snapshot = rt.switch_snapshot.write().unwrap();
        let snapshot = snapshot.as_mut().unwrap();
        snapshot.id_to_tag.insert("mesh-node".into(), "Mesh".into());
        snapshot.endpoint_tags.insert("Mesh".into());
    }

    let mut saved = running;
    saved["servers"][2]["onDemand"] = false.into();
    rt.config.save_full(&saved).unwrap();
    let pending = rt.pending_changes();
    assert!(!pending.pending_apply);
    assert!(pending.saved_settings_revert_token.is_none());

    saved["servers"][2]["onDemand"] = true.into();
    rt.config.save_full(&saved).unwrap();
    let pending = rt.pending_changes();
    assert_eq!(pending.modified, ["mesh-node"]);
    assert!(
        rt.revert_saved_proxy_settings(&pending.saved_settings_revert_token.unwrap(), |_| {})
            .await
    );
    assert!(!rt.pending_changes().pending_apply);

    let mut saved = rt.config.current().unwrap();
    let mut added = saved["servers"][2].clone();
    added["id"] = "new-mesh".into();
    added["name"] = "New Mesh".into();
    saved["servers"].as_array_mut().unwrap().push(added);
    rt.config.save_full(&saved).unwrap();
    let pending = rt.pending_changes();
    assert_eq!(pending.added, ["new-mesh"]);
    assert!(pending.pending_apply);
    assert!(pending.saved_settings_revert_token.is_none());
}

#[tokio::test]
async fn revert_saved_proxy_settings_restores_pending_settings_against_latest_runtime() {
    let (rt, _dir, sink, mut running) = explicit_selection_fixture();
    running["configSchemaVersion"] = 4.into();
    running["logLevel"] = "info".into();
    running["dnsDefaults"]["connectionResolution"] = "preserveDomain".into();
    running["clashApiSecret"] = "running-test-secret".into();
    rt.config.save_full(&running).unwrap();
    let mut running = rt.config.current().unwrap();
    mark_running_with_snapshot(&rt, &running);
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());

    let mut saved = running.clone();
    saved.as_object_mut().unwrap().extend(
        serde_json::json!({
            "logLevel": "debug",
            "disableLogFile": true,
            "fakeIpFilter": false,
            "fakeIpFilterList": ["local.test"],
            "blockBrowserDoh": true,
            "browserDohList": ["dns.test"],
            "blockQuic": true,
            "webrtcLeakProtection": "block",
            "bypassLAN": false,
            "bypassLANList": ["192.168.0.0/16", "private.test"],
            "enableIPv6": true,
            "networkInterfaces": {"direct": "en-test"},
            "tlsFragment": true,
            "utlsPolicy": "default",
            "clashApiSecret": "new-saved-test-secret",
            "language": "ru"
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    saved["dnsDefaults"]["connectionResolution"] = "dnsRules".into();
    saved["selectedServerId"] = "node-b".into();
    saved["servers"][1]["name"] = "New name".into();
    rt.config.save_full(&saved).unwrap();
    let saved = rt.config.current().unwrap();
    assert_eq!(saved["dnsDefaults"]["connectionResolution"], "dnsRules");
    let stale = rt.pending_changes().saved_settings_revert_token.unwrap();

    // A hot apply can publish a newer applied value without replacing startup R.
    running["logLevel"] = "warn".into();
    running["selectedServerId"] = "node-b".into();
    *rt.current_config.write().unwrap() = Some(running.clone());
    assert!(
        !rt.revert_saved_proxy_settings(&stale, |_| panic!("stale receipt projected"))
            .await
    );
    assert_eq!(rt.config.current().unwrap(), saved);

    let token = rt.pending_changes().saved_settings_revert_token.unwrap();
    let mut projected = None;
    assert!(
        rt.revert_saved_proxy_settings(&token, |level| projected = Some(level.to_owned()))
            .await
    );
    assert_eq!(projected.as_deref(), Some("warn"));
    let mut expected = running.clone();
    for key in ["clashApiSecret", "language", "servers"] {
        expected[key] = saved[key].clone();
    }
    assert_eq!(rt.config.current().unwrap(), expected);
    assert_eq!(rt.current_config_snapshot(), Some(running));
    assert!(sink.calls().is_empty());
    assert!(rt.pending_changes().saved_settings_revert_token.is_none());
}

#[tokio::test]
async fn revert_saved_proxy_settings_restores_policy_dependencies_and_preserves_live_updates() {
    let (rt, _dir, sink, mut running) = explicit_selection_fixture();
    running["proxyMode"] = "smart".into();
    running["selectedServerId"] = "node-b".into();
    running["configSchemaVersion"] = 4.into();
    running["trafficRules"] = serde_json::json!([
        {"id":"route-a", "type":"ruleSet", "values":["res:removed"], "enabled":true,
         "action":"direct", "networkProfileId":"office"},
        {"id":"route-b", "type":"domain", "values":["example.test"], "enabled":true, "action":"proxy"}
    ]);
    for key in ["policyRules", "customRules"] {
        running[key] = running["trafficRules"].clone();
    }
    running["routeRuleOrder"] = serde_json::json!(["route-b", "route-a"]);
    running["regionRouting"] = serde_json::json!({"region":"CN", "enabled":true, "reverse":false});
    running["networkProfiles"] = serde_json::json!([
        {"id":"office", "name":"Office", "match":{"ssids":["Office"]}}
    ]);
    running["customAppPresets"] = serde_json::json!([
        {"id":"custom-app", "name":"App", "emoji":"A", "processNames":["app.exe"]}
    ]);
    running["appRules"] = serde_json::json!([
        {"appId":"custom-app", "action":"proxy", "enabled":true, "targetServerId":"node-b"}
    ]);
    let group = serde_json::json!({"type":"group", "groupId":"office-group"});
    running["dnsServers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"id":"office-dns", "name":"Office DNS", "type":"local"}));
    running["dnsServerGroups"] = serde_json::json!([
        {"id":"office-group", "members":["office-dns"], "fallbackServerId":"builtin-domestic"}
    ]);
    running["dnsRules"] = serde_json::json!([
        {"id":"dns-a", "type":"domain", "values":["example.test"], "enabled":true,
         "action":"direct", "effects":{"dns":{"enabled":true, "action":group}},
         "networkProfileId":"office"}
    ]);
    running["dnsRuleOrder"] = serde_json::json!(["dns-a"]);
    running["dnsDefaults"]["unmatchedAction"] = group;
    running["ruleResources"] = serde_json::json!([
        {"id":"removed", "name":"Removed", "category":"custom", "sourceUrl":"https://example.test/removed",
         "fileName":"removed.srs", "format":"binary", "size":3, "downloadedAt":"before"},
        {"id":"refreshed", "name":"Refreshed", "category":"custom", "sourceUrl":"https://example.test/refreshed",
         "fileName":"refreshed.srs", "format":"binary", "size":3, "downloadedAt":"before"}
    ]);
    let rule_dir = rt.config.dir().join("rule-resource");
    std::fs::create_dir_all(&rule_dir).unwrap();
    std::fs::write(rule_dir.join("removed.srs"), b"SRS").unwrap();
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_snapshot(&rt, &running);

    let mut saved = running.clone();
    for key in [
        "trafficRules",
        "customRules",
        "policyRules",
        "routeRuleOrder",
        "dnsRules",
        "dnsRuleOrder",
        "networkProfiles",
        "customAppPresets",
        "appRules",
        "dnsServerGroups",
    ] {
        saved[key] = serde_json::json!([]);
    }
    saved["dnsServers"].as_array_mut().unwrap().pop();
    saved["dnsDefaults"]["unmatchedAction"] = serde_json::json!({"type":"fakeIp"});
    saved["appRoutingEnabled"] = false.into();
    saved["regionRouting"]["reverse"] = true.into();
    saved["ruleResources"].as_array_mut().unwrap().remove(0);
    rt.config
        .save_full_deferred_cleanup(&running, &saved)
        .unwrap();
    assert!(rt.pending_changes().pending_apply);
    let stale = rt.pending_changes().saved_settings_revert_token.unwrap();

    // A refresh can publish the replacement file and registration while R
    // still describes the previous download. Deleting again leaves the same D.
    let refreshed_bytes = b"SRSrefreshed";
    let mut refreshed_resource = running["ruleResources"][0].clone();
    refreshed_resource["downloadedAt"] = "after".into();
    refreshed_resource["size"] = refreshed_bytes.len().into();
    let before_refresh = rt.config.current().unwrap();
    rt.config
        .update(|cfg| {
            cfg["ruleResources"]
                .as_array_mut()
                .unwrap()
                .push(running["ruleResources"][0].clone());
            crate::runtime::config::Decision::Write(())
        })
        .unwrap();
    rt.config
        .update(|cfg| {
            std::fs::write(rule_dir.join("removed.srs"), refreshed_bytes).unwrap();
            cfg["ruleResources"][1] = refreshed_resource.clone();
            crate::runtime::config::Decision::Write(())
        })
        .unwrap();
    rt.config
        .update_deferred_cleanup(|cfg| {
            cfg["ruleResources"].as_array_mut().unwrap().pop();
            crate::runtime::config::Decision::Write(())
        })
        .unwrap();
    assert_eq!(rt.config.current().unwrap(), before_refresh);
    assert!(!rt.revert_saved_proxy_settings(&stale, |_| {}).await);
    let stale = rt.pending_changes().saved_settings_revert_token.unwrap();

    saved["ruleResources"][0]["downloadedAt"] = "after".into();
    saved["ruleResources"][0]["size"] = 50.into();
    saved["subscriptions"] = serde_json::json!([
        {"id":"sub", "name":"Background refresh", "url":"https://example.test/sub", "lastUpdated":"after"}
    ]);
    saved["language"] = "ru".into();
    rt.config.save_full(&saved).unwrap();
    let saved = rt.config.current().unwrap();
    assert!(!rt.revert_saved_proxy_settings(&stale, |_| {}).await);
    let token = rt.pending_changes().saved_settings_revert_token.unwrap();
    std::fs::remove_file(rule_dir.join("removed.srs")).unwrap();
    assert!(!rt.revert_saved_proxy_settings(&token, |_| {}).await);
    assert!(rt.pending_changes().saved_settings_revert_token.is_none());
    assert_eq!(rt.config.current().unwrap(), saved);
    std::fs::write(rule_dir.join("removed.srs"), refreshed_bytes).unwrap();
    assert!(rt.revert_saved_proxy_settings(&token, |_| {}).await);
    let mut expected = running.clone();
    for key in ["subscriptions", "language"] {
        expected[key] = saved[key].clone();
    }
    expected["ruleResources"] = serde_json::json!([saved["ruleResources"][0], refreshed_resource]);
    assert_eq!(rt.config.current().unwrap(), expected);
    assert_eq!(rt.current_config_snapshot(), Some(running));
    assert!(sink.calls().is_empty());
    assert!(rt.pending_changes().saved_settings_revert_token.is_none());
    let cleanup = rt
        .config
        .process_deferred_deletions(|_, _| panic!("restored resource or icon"))
        .unwrap();
    assert_eq!(cleanup.cancelled, 2);
    assert_eq!(
        std::fs::read(rule_dir.join("removed.srs")).unwrap(),
        refreshed_bytes
    );
}

#[tokio::test]
async fn revert_saved_proxy_settings_keeps_rule_remarks_edited_after_pending_port() {
    let (rt, _dir, sink, mut running) = explicit_selection_fixture();
    let rule = serde_json::json!({
        "id":"same-id", "type":"domain", "values":["example.test"],
        "enabled":true, "action":"direct", "remarks":"Before"
    });
    running["configSchemaVersion"] = 4.into();
    for key in ["trafficRules", "policyRules", "customRules", "dnsRules"] {
        running[key] = serde_json::json!([rule]);
    }
    running["dnsRules"][0]["effects"] = serde_json::json!({
        "dns":{"enabled":true, "action":{"type":"server", "serverId":"builtin-domestic"}}
    });
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_snapshot(&rt, &running);

    let mut saved = running.clone();
    saved["mixedPort"] = 8888.into();
    rt.config.save_full(&saved).unwrap();
    let before_remarks = rt.pending_changes().saved_settings_revert_token.unwrap();
    for key in ["trafficRules", "policyRules", "customRules"] {
        saved[key][0]["remarks"] = key.into();
    }
    saved["dnsRules"][0]
        .as_object_mut()
        .unwrap()
        .remove("remarks");
    rt.config.save_full(&saved).unwrap();
    assert!(
        !rt.revert_saved_proxy_settings(&before_remarks, |_| {})
            .await
    );
    let token = rt.pending_changes().saved_settings_revert_token.unwrap();
    let mut expected = rt.config.current().unwrap();
    expected["mixedPort"] = running["mixedPort"].clone();

    assert!(rt.revert_saved_proxy_settings(&token, |_| {}).await);
    assert_eq!(rt.config.current().unwrap(), expected);
    let pending = rt.pending_changes();
    assert!(!pending.pending_apply);
    assert!(pending.saved_settings_revert_token.is_none());
    assert_eq!(rt.current_config_snapshot(), Some(running));
    assert!(sink.calls().is_empty());
}

#[tokio::test]
async fn revert_saved_proxy_settings_keeps_unavailable_unreferenced_resources_deleted() {
    let (rt, _dir, _sink, mut running) = explicit_selection_fixture();
    running["proxyMode"] = "smart".into();
    running["configSchemaVersion"] = 4.into();
    running["trafficRules"] = serde_json::json!([
        {"id":"ai", "type":"geosite", "values":["category-ai"], "enabled":true, "action":"direct"}
    ]);
    running["ruleResources"] = serde_json::json!([
        {"id":"orphan", "name":"Orphan", "category":"custom", "sourceUrl":"https://example.test/orphan",
         "fileName":"orphan.srs", "format":"binary", "size":3, "downloadedAt":"before"},
        {"id":"geosite-category-ai", "name":"AI", "category":"geosite", "sourceUrl":"https://example.test/ai",
         "fileName":"geosite-category-ai.srs", "format":"binary", "size":3, "downloadedAt":"before"}
    ]);
    let rule_dir = rt.config.dir().join("rule-resource");
    std::fs::create_dir_all(&rule_dir).unwrap();
    let file = rule_dir.join("orphan.srs");
    std::fs::write(&file, b"SRS").unwrap();
    let seeded = rt.config.dir().join("rules/geosite-category-ai-!cn.srs");
    std::fs::create_dir_all(seeded.parent().unwrap()).unwrap();
    std::fs::write(&seeded, b"SRS").unwrap();
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_snapshot(&rt, &running);

    let mut saved = running.clone();
    saved["ruleResources"] = serde_json::json!([]);
    saved["mixedPort"] = 8888.into();
    rt.config
        .save_full_deferred_cleanup(&running, &saved)
        .unwrap();
    let with_resource = rt.pending_changes().saved_settings_revert_token.unwrap();

    // Losing the file changes the approved candidate, but still permits port revert.
    std::fs::remove_file(&file).unwrap();
    assert!(!rt.revert_saved_proxy_settings(&with_resource, |_| {}).await);
    // A damaged seed makes the downloaded registration a required fallback.
    std::fs::write(&seeded, b"BAD").unwrap();
    assert!(rt.pending_changes().saved_settings_revert_token.is_none());
    std::fs::write(&seeded, b"SRS").unwrap();
    let without_resource = rt.pending_changes().saved_settings_revert_token.unwrap();
    assert!(
        rt.revert_saved_proxy_settings(&without_resource, |_| {})
            .await
    );
    let mut expected = running.clone();
    expected["ruleResources"] = serde_json::json!([]);
    assert_eq!(rt.config.current().unwrap(), expected);

    // A legacy journal identifies the file to clean up without proving its registration.
    rt.config.save_full(&saved).unwrap();
    std::fs::write(&file, b"SRS").unwrap();
    let journal_path = rt.config.join("pending-config-deletions.json");
    let mut journal: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
    journal
        .as_object_mut()
        .unwrap()
        .remove("removedRuleResources");
    std::fs::write(journal_path, serde_json::to_vec(&journal).unwrap()).unwrap();

    // An explicit resource ID still requires its downloaded row with a valid seed.
    let mut running_with_explicit_reference = running.clone();
    running_with_explicit_reference["trafficRules"][0]["type"] = "ruleSet".into();
    running_with_explicit_reference["trafficRules"][0]["values"] =
        serde_json::json!(["res:geosite-category-ai"]);
    mark_running_with_snapshot(&rt, &running_with_explicit_reference);
    assert!(rt.pending_changes().saved_settings_revert_token.is_none());
    mark_running_with_snapshot(&rt, &running);

    let without_resource = rt.pending_changes().saved_settings_revert_token.unwrap();
    assert!(
        rt.revert_saved_proxy_settings(&without_resource, |_| {})
            .await
    );
    assert_eq!(rt.config.current().unwrap(), expected);
    assert!(file.is_file());
    assert!(rt.pending_changes().saved_settings_revert_token.is_none());
}

#[tokio::test]
async fn revert_saved_proxy_settings_rejects_missing_route_targets() {
    let (rt, _dir, _sink, mut running) = explicit_selection_fixture();
    running["trafficRules"] = serde_json::json!([
        {"id":"route", "type":"domain", "values":["example.test"], "enabled":true,
         "action":"proxy", "targetServerId":"node-b"}
    ]);
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_snapshot(&rt, &running);
    let mut saved = running.clone();
    saved["trafficRules"] = serde_json::json!([]);
    saved["mixedPort"] = 8888.into();
    rt.config.save_full(&saved).unwrap();
    let token = rt.pending_changes().saved_settings_revert_token.unwrap();
    saved["servers"].as_array_mut().unwrap().pop();
    rt.config.save_full(&saved).unwrap();
    let saved = rt.config.current().unwrap();
    assert!(rt.pending_changes().saved_settings_revert_token.is_none());
    assert!(!rt.revert_saved_proxy_settings(&token, |_| {}).await);
    assert_eq!(rt.config.current().unwrap(), saved);
}

/// **基线四态**（T1-19）：无快照 / 有快照无变化 / 空 servers / 读不到当前配置。
/// 全部走「空差集」，且**绝不 panic**。
///
/// **变异对照**：把「无 `startup_snapshot` → 空差集」腿删掉（改成拿当前配置当基准）→
/// 核未运行时 `added` 会变成全部节点 → 转红。
#[test]
fn pending_changes_baseline_states_are_all_empty() {
    let (rt, _dir) = test_runtime();
    let empty = PendingChangesSummary {
        added: vec![],
        modified: vec![],
        removed: vec![],
        restart_deferred: false,
        pending_apply: false,
        saved_settings_revert_token: None,
        saved_settings_revert_busy: false,
        config_changes: vec![],
        native_retirements: vec![],
    };

    // ① 核未运行 / 无起核快照。
    assert_eq!(rt.pending_changes(), empty, "无快照 = 没有分母，不谈待应用");

    // ② 有快照、配置一字未改。
    let cfg = two_node_config(7891, "node-a");
    rt.config.save_full(&cfg).expect("落盘");
    install_startup_snapshot(&rt, &cfg);
    assert_eq!(rt.pending_changes(), empty, "配置未变 → 三个集合全空");

    // ③ 空 servers 两侧。
    let mut bare = cfg.clone();
    bare["servers"] = serde_json::json!([]);
    rt.config.save_full(&bare).expect("落盘");
    install_startup_snapshot(&rt, &bare);
    assert_eq!(rt.pending_changes(), empty, "两侧都没节点 → 全空");
}

/// **`removed` 语义**（T1-9）：`old_ids − new_ids`，不是交集、不是并集、不是反过来。
///
/// **变异对照**：把 `removed` 写成 `new_ids − old_ids` → 它会与 `added` 相等 → 转红。
#[test]
fn pending_changes_removed_is_old_minus_new() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7891, "node-a");
    rt.config.save_full(&cfg).expect("落盘");
    install_startup_snapshot(&rt, &cfg);

    // 删 node-b、加 node-c（selected 仍是 node-a，避免牵动别的腿）。
    let mut next = cfg.clone();
    let servers = next["servers"].as_array_mut().unwrap();
    servers.retain(|s| s["id"] != "node-b");
    servers.push(ss_node("node-c", "Node C", 18003));
    rt.config.save_full(&next).expect("落盘");

    let p = rt.pending_changes();
    assert_eq!(p.added, vec!["node-c".to_string()], "added = new − old");
    assert_eq!(p.removed, vec!["node-b".to_string()], "removed = old − new");
    assert!(
        p.modified.is_empty(),
        "只增删、没改存活节点 → modified 空（modified ⊂ old ∩ new）"
    );
}

/// **`modified` 判据 = 全维**（U-3 已拍板）：改一个 5 维覆盖不到的字段（`name`），
/// 该节点**必须**出现在 `modified` 里。
///
/// 因果：`modified` 回答「运行核里跑的还是不是用户当前配置」。改 `name` 会改生成产物
/// （outbound tag 随之变）⇒ 核里跑的确实已不是当前配置 ⇒ 必须报。用 5 维判据会漏报，
/// 表现为「核因为它重启了，而 pending-bar 从没提过这件事」。
///
/// **变异对照**：把 `node_fingerprints::modified_fingerprint` 换成 5 维公式 → 本条转红。
#[test]
fn pending_changes_modified_uses_full_projection_not_five_dims() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7891, "node-a");
    rt.config.save_full(&cfg).expect("落盘");
    install_startup_snapshot(&rt, &cfg);

    // 只改显示名：5 维指纹一动不动，全维投影变。
    let mut next = cfg.clone();
    next["servers"].as_array_mut().unwrap()[1]["name"] = serde_json::json!("改过名字");
    rt.config.save_full(&next).expect("落盘");

    let p = rt.pending_changes();
    assert_eq!(
        p.modified,
        vec!["node-b".to_string()],
        "改 name 必须进 modified —— 判据是全维，不是 5 维"
    );
    assert!(p.added.is_empty() && p.removed.is_empty(), "没增没删");
}

/// **核心不变式：测速 dirty ⊆ pending modified**（接线级，非仅公式级）。
///
/// 「测速说这个节点『已编辑未生效，去应用』，而 pending-bar 上根本没有它」—— 用户实报症状。
/// 本条钉死它在**结构上**不可能再发生：凡测速判 dirty 的节点，必在 `modified` 里。
///
/// 与 `node_fingerprints` 里那条纯公式测的分工：那条证「全维 ⊇ 5 维」，本条证**两条数据通路
/// 真的各自接到了正确的那张表** —— 把 `speed_probe_targets` 接成全维表、或把 `modified` 接成
/// 5 维表，公式测都还是绿的，只有本条会说话。
///
/// **变异对照**：
/// - `speed_probe_targets` 里 `snap.dirty_fingerprints` 改回 `snap.fingerprints`
///   → dirty 侧恒不等 → `node-a`（一字未改）也进 dirty 而不在 modified → 转红。
/// - `pending_changes` 的 `modified` 换成 5 维表 → 改 `port` 的仍在，但下面「改 name 只进 modified」
///   那条断言转红。
#[test]
fn speedtest_dirty_is_always_a_subset_of_pending_modified() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7891, "node-a");
    rt.config.save_full(&cfg).expect("落盘");
    install_startup_snapshot(&rt, &cfg);
    *rt.status.write().unwrap() = ProxyStatus {
        running: true,
        ..Default::default()
    };
    // 池端口非空才吐 SpeedProbeTargets（生产同款前提）。
    if let Ok(mut g) = rt.switch_snapshot.write() {
        if let Some(s) = g.as_mut() {
            s.probe_pool_ports = vec![41001];
        }
    }

    // node-a：一字未改。node-b：只改 name（非 5 维）。node-c 不存在，改 node-b 的 port 另测。
    let mut next = cfg.clone();
    next["servers"].as_array_mut().unwrap()[1]["name"] = serde_json::json!("改过名字");
    rt.config.save_full(&next).expect("落盘");

    let modified: std::collections::BTreeSet<String> =
        rt.pending_changes().modified.into_iter().collect();
    // 复刻测速侧的 dirty 判据（`partition_dirty` 的公式：快照有该 id 且与当前指纹不等）。
    let targets = rt.speed_probe_targets().expect("核在跑 + 池非空");
    let current_dirty = node_fingerprints::dirty_table(
        &serde_json::from_value::<UserConfig>(next.clone())
            .expect("可解析")
            .servers,
    );
    let dirty: std::collections::BTreeSet<String> = current_dirty
        .iter()
        .filter(|(id, fp)| {
            targets
                .fingerprints
                .get(*id)
                .is_some_and(|snap| snap != *fp)
        })
        .map(|(id, _)| id.clone())
        .collect();

    assert!(
        dirty.is_subset(&modified),
        "违反 dirty ⊆ modified：dirty={dirty:?} modified={modified:?} —— \
             测速会把用户指引到一个 pending-bar 上不存在的节点"
    );
    assert!(
        dirty.is_empty(),
        "只改 name → 连接参数没变 → 池里那个出口仍能代表它 → 不该判 dirty（判了就是白白拒测）"
    );
    assert!(
        modified.contains("node-b"),
        "只改 name → 核里跑的已不是当前配置 → 必须进 modified"
    );

    // 再改 5 维字段（port）：两个集合都应含它，包含关系仍成立。
    let mut moved = next.clone();
    moved["servers"].as_array_mut().unwrap()[1]["port"] = serde_json::json!(18999);
    rt.config.save_full(&moved).expect("落盘");
    let modified2: std::collections::BTreeSet<String> =
        rt.pending_changes().modified.into_iter().collect();
    let current_dirty2 = node_fingerprints::dirty_table(
        &serde_json::from_value::<UserConfig>(moved)
            .expect("可解析")
            .servers,
    );
    let dirty2: std::collections::BTreeSet<String> = current_dirty2
        .iter()
        .filter(|(id, fp)| {
            targets
                .fingerprints
                .get(*id)
                .is_some_and(|snap| snap != *fp)
        })
        .map(|(id, _)| id.clone())
        .collect();
    assert_eq!(
        dirty2,
        std::collections::BTreeSet::from(["node-b".to_string()])
    );
    assert!(
        dirty2.is_subset(&modified2),
        "改 5 维字段后包含关系仍须成立"
    );
}

/// 有 `startup_snapshot` 但无 `switch_snapshot`（孪生对理论上不会只剩一半）→
/// `added`/`removed` 照给，`modified` 降级为空：拿不到起核那刻的指纹表就没有比对基准，
/// **宁可漏报也不猜**。
///
/// **变异对照**：把缺表时的降级改成「当作全部改过」→ modified 含 node-a/node-b → 转红。
#[test]
fn pending_changes_without_fingerprint_baseline_degrades_to_empty_modified() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7891, "node-a");
    rt.config.save_full(&cfg).expect("落盘");
    *rt.startup_snapshot.write().unwrap() = Some(cfg.clone());
    *rt.switch_snapshot.write().unwrap() = None;

    let mut next = cfg.clone();
    next["servers"].as_array_mut().unwrap()[1]["name"] = serde_json::json!("改过名字");
    next["servers"]
        .as_array_mut()
        .unwrap()
        .push(ss_node("node-c", "Node C", 18003));
    rt.config.save_full(&next).expect("落盘");

    let p = rt.pending_changes();
    assert_eq!(p.added, vec!["node-c".to_string()], "id 集差不依赖指纹表");
    assert!(p.modified.is_empty(), "没有指纹基准 → 不猜，报空");
}

/// 三个集合恒排序：`HashSet` 迭代序每进程不同（`RandomState`），不排序会让明细列表无故重排、
/// 也让单测只能退化成集合比较。
///
/// **变异对照**：删掉 `added.sort()` → 转红。用 6 个乱序 id：未排序时恰好撞上升序的概率 1/720，
/// 即「几乎必红」；3 个 id 是 1/6，会让这条门形同虚设。
#[test]
fn pending_changes_sets_are_sorted() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7891, "node-a");
    rt.config.save_full(&cfg).expect("落盘");
    install_startup_snapshot(&rt, &cfg);

    let mut next = cfg.clone();
    let servers = next["servers"].as_array_mut().unwrap();
    for (i, id) in ["z-n", "a-n", "m-n", "c-n", "t-n", "f-n"]
        .iter()
        .enumerate()
    {
        servers.push(ss_node(id, id, 18100 + i as u16));
    }
    rt.config.save_full(&next).expect("落盘");

    assert_eq!(
        rt.pending_changes().added,
        vec![
            "a-n".to_string(),
            "c-n".to_string(),
            "f-n".to_string(),
            "m-n".to_string(),
            "t-n".to_string(),
            "z-n".to_string(),
        ],
        "added 必须升序"
    );
}

/// 给运行时装一个假的热切换基准（不起真核，测决策分流用）。
fn mark_running_with_snapshot(rt: &ProxyRuntime, cfg: &Value) {
    mark_running(rt);
    let uc: UserConfig = serde_json::from_value(cfg.clone()).unwrap();
    let mut id_to_tag = BTreeMap::new();
    id_to_tag.insert("node-a".to_string(), "Node A".to_string());
    id_to_tag.insert("node-b".to_string(), "Node B".to_string());
    // 两张表都装：生产的 build_switch_snapshot 同刻同源置两张，假快照漏一张会让被测腿看到
    // 「有全维表但 dirty 表空」这个生产里不可达的形态。
    *rt.switch_snapshot.write().unwrap() = Some(SwitchSnapshot {
        mesh_mode_ready: false,
        dashboard_mode_selector: false,
        id_to_tag,
        rule_target: BTreeMap::new(),
        named_rule_by_raw: BTreeMap::new(),
        endpoint_tags: BTreeSet::new(),
        static_detours: BTreeMap::new(),
        fingerprints: node_fingerprints::modified_table(&uc.servers),
        dirty_fingerprints: node_fingerprints::dirty_table(&uc.servers),
        measurement_fingerprints: node_fingerprints::measurement_table_config(&uc),
        probe_pool_ports: vec![],
        probe_proxy_port: None,
        loopback_auth: None,
    });
    *rt.current_config.write().unwrap() = Some(cfg.clone());
}

/// 自动故障切换事务的管理面替身：PUT 会原子更新 selector，groups_snapshot 读回同一真值。
/// `reject_member` 用来证明失败腿只恢复原 selector，不会调度整核重启。
#[derive(Default)]
struct AttestingManagementApi {
    selected: Mutex<String>,
    reject_member: Option<String>,
    reject_all: bool,
    puts: Mutex<Vec<(String, String)>>,
    on_first_select: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    connections: Vec<polaris_switch_engine::ConnectionSnapshot>,
    closed: Mutex<Vec<String>>,
    readback_fails: bool,
}

impl AttestingManagementApi {
    fn new(selected: &str) -> Self {
        Self {
            selected: Mutex::new(selected.to_string()),
            reject_member: None,
            reject_all: false,
            puts: Mutex::new(Vec::new()),
            on_first_select: Mutex::new(None),
            ..Default::default()
        }
    }

    fn rejecting(selected: &str, member: &str) -> Self {
        Self {
            selected: Mutex::new(selected.to_string()),
            reject_member: Some(member.to_string()),
            reject_all: false,
            puts: Mutex::new(Vec::new()),
            on_first_select: Mutex::new(None),
            ..Default::default()
        }
    }

    fn rejecting_all(selected: &str) -> Self {
        Self {
            selected: Mutex::new(selected.to_string()),
            reject_member: None,
            reject_all: true,
            puts: Mutex::new(Vec::new()),
            on_first_select: Mutex::new(None),
            ..Default::default()
        }
    }

    fn with_on_first_select(self, hook: impl FnOnce() + Send + 'static) -> Self {
        *self.on_first_select.lock().unwrap() = Some(Box::new(hook));
        self
    }
}

#[async_trait::async_trait]
impl ManagementApi for AttestingManagementApi {
    async fn select_outbound(
        &self,
        selector_tag: &str,
        member_tag: &str,
    ) -> Result<(), ManagementError> {
        self.puts
            .lock()
            .unwrap()
            .push((selector_tag.to_string(), member_tag.to_string()));
        if let Some(hook) = self.on_first_select.lock().unwrap().take() {
            hook();
        }
        if self.reject_all || self.reject_member.as_deref() == Some(member_tag) {
            return Err(ManagementError::Call(
                "injected selector failure".to_string(),
            ));
        }
        *self.selected.lock().unwrap() = member_tag.to_string();
        Ok(())
    }

    async fn close_connection(&self, id: &str) -> Result<(), ManagementError> {
        self.closed.lock().unwrap().push(id.to_string());
        Ok(())
    }

    async fn first_connection_snapshot(
        &self,
    ) -> Result<Vec<polaris_switch_engine::ConnectionSnapshot>, ManagementError> {
        Ok(self.connections.clone())
    }
}

#[async_trait::async_trait]
impl RuntimeSelectionApi for AttestingManagementApi {
    async fn groups_snapshot(&self) -> Result<Vec<GroupSelection>, ManagementError> {
        if self.readback_fails {
            return Err(ManagementError::SnapshotTimeout);
        }
        Ok(vec![GroupSelection {
            tag: "proxy-selector".to_string(),
            selected: self.selected.lock().unwrap().clone(),
        }])
    }
}

/// D 中已有一个未 Apply 的结构变更时，自动 failover 只准提交 selectedServerId：磁盘债务继续留在 D，
/// 运行核 R 只换 selector。若错误复用普通 `switch_mode` 的失败重启兜底，R 的 mixedPort 会被一并前推。
#[tokio::test]
async fn auto_failover_hot_switch_preserves_saved_but_unapplied_config() {
    let (rt, _dir) = test_runtime();
    let runtime = two_node_config(7890, "node-a");
    let mut disk = runtime.clone();
    disk["mixedPort"] = serde_json::json!(7999); // 已保存、未 Apply 的结构性债务
    rt.config.save_full(&disk).expect("seed D");
    mark_running_with_snapshot(&rt, &runtime);
    let candidate = RuntimeCandidate {
        id: "node-b".to_string(),
        name: "Node B".to_string(),
        tag: "Node B".to_string(),
    };
    let fingerprint = crate::runtime::node_fingerprints::measurement_table_json(&disk)
        .remove("node-b")
        .expect("candidate fingerprint");
    let api = AttestingManagementApi::new("Node A");

    let outcome = rt
        .auto_hot_switch_transaction_with_api(
            rt.core_generation(),
            "node-a",
            &candidate,
            &fingerprint,
            None,
            &api,
        )
        .await;

    assert_eq!(outcome, AutoHotSwitchOutcome::Applied);
    let after_disk = rt.config.current().expect("read D after failover");
    assert_eq!(after_disk["selectedServerId"], "node-b");
    assert_eq!(after_disk["mixedPort"], 7999, "磁盘债务必须原样保留");
    let after_runtime = rt.current_config.read().unwrap().clone().unwrap();
    assert_eq!(after_runtime["selectedServerId"], "node-b");
    assert_eq!(
        after_runtime["mixedPort"], 7890,
        "自动切换不得把 D 的其它待 Apply 字段夹带进 R"
    );
    assert_eq!(rt.status().pid, 424242, "零重启事务不得改变运行核身份");
    assert_eq!(
        *api.puts.lock().unwrap(),
        vec![("proxy-selector".to_string(), "Node B".to_string())]
    );
}

#[tokio::test]
async fn auto_failover_rejects_network_changes_waiting_for_selector_serial() {
    for lose_route in [true, false] {
        let (rt, _dir) = test_runtime();
        let config = two_node_config(7890, "node-a");
        rt.config.save_full(&config).expect("seed D");
        mark_running_with_snapshot(&rt, &config);
        if !lose_route && rt.network_epoch().is_none() {
            continue;
        }
        let candidate = RuntimeCandidate {
            id: "node-b".into(),
            name: "Node B".into(),
            tag: "Node B".into(),
        };
        let fingerprint = node_fingerprints::measurement_table_json(&config)
            .remove("node-b")
            .unwrap();
        let api = AttestingManagementApi::new("Node A");
        let generation = rt.core_generation();
        let serial = rt.switch_serial.lock().await;
        let mut pending = std::pin::pin!(rt.auto_hot_switch_transaction_for_graph(
            generation,
            "node-a",
            &candidate,
            &fingerprint,
            None,
            &api,
            None,
            Some(FailoverNetwork::capture(&rt)),
        ));
        assert!(futures::poll!(pending.as_mut()).is_pending());
        if lose_route {
            rt.update_network_availability(generation, false);
        } else {
            rt.network_epoch.fetch_add(1, Ordering::SeqCst);
        }
        drop(serial);
        assert_eq!(pending.await, AutoHotSwitchOutcome::Superseded);
        assert!(api.puts.lock().unwrap().is_empty());
        assert_eq!(rt.config.current().unwrap()["selectedServerId"], "node-a");
        assert_eq!(
            rt.current_config_snapshot().unwrap()["selectedServerId"],
            "node-a"
        );
    }
}

#[tokio::test]
async fn auto_failover_compat_leg_closes_captured_connections_only_after_readback() {
    for case in ["off", "readback-fail", "network-changed", "confirmed"] {
        let (rt, _dir) = test_runtime();
        let mut config = two_node_config(7890, "node-a");
        config["interruptConnectionsOnSwitch"] = serde_json::json!(case != "off");
        rt.config.save_full(&config).expect("seed D");
        mark_running_with_snapshot(&rt, &config);
        let candidate = RuntimeCandidate {
            id: "node-b".to_string(),
            name: "Node B".to_string(),
            tag: "Node B".to_string(),
        };
        let fingerprint = crate::runtime::node_fingerprints::measurement_table_json(&config)
            .remove("node-b")
            .expect("candidate fingerprint");
        let connection = |id: &str, chains: &[&str]| polaris_switch_engine::ConnectionSnapshot {
            id: id.into(),
            chains: chains.iter().map(|tag| (*tag).into()).collect(),
            closed_at: 0,
        };
        let api = AttestingManagementApi {
            connections: vec![
                connection("old", &["Node A", PROXY_SELECTOR_TAG]),
                connection("other", &["Node C", PROXY_SELECTOR_TAG]),
            ],
            readback_fails: case == "readback-fail",
            ..AttestingManagementApi::new("Node A")
        };
        let generation = rt.core_generation();
        if case == "network-changed" {
            let rt = Arc::clone(&rt);
            *api.on_first_select.lock().unwrap() = Some(Box::new(move || {
                rt.update_network_availability(generation, false);
            }));
        }

        let outcome = rt
            .auto_hot_switch_transaction_for_graph(
                generation,
                "node-a",
                &candidate,
                &fingerprint,
                None,
                &api,
                None,
                Some(FailoverNetwork::capture(&rt)),
            )
            .await;

        let expected: Vec<String> = if case == "confirmed" {
            vec!["old".into()]
        } else {
            Vec::new()
        };
        assert_eq!(*api.closed.lock().unwrap(), expected, "{case}");
        assert_eq!(
            outcome == AutoHotSwitchOutcome::Applied,
            matches!(case, "off" | "confirmed"),
            "{case}: {outcome:?}"
        );
        if case == "network-changed" {
            assert_eq!(outcome, AutoHotSwitchOutcome::Superseded);
            assert_eq!(*api.selected.lock().unwrap(), "Node A");
            assert_eq!(rt.config.current().unwrap()["selectedServerId"], "node-a");
            assert_eq!(
                rt.current_config_snapshot().unwrap()["selectedServerId"],
                "node-a"
            );
        }
    }
}

#[test]
fn dual_mode_heartbeat_guard_tracks_committed_exit_within_one_generation() {
    use super::super::auto_switch::heartbeat_mode_blocked;
    assert!(heartbeat_mode_blocked(
        false,
        Some("ts-mesh"),
        Some("ts-mesh"),
        false
    ));
    assert!(!heartbeat_mode_blocked(
        true,
        Some("ts-mesh"),
        Some("node-a"),
        false
    ));
    assert!(heartbeat_mode_blocked(
        false,
        Some("ts-mesh"),
        Some("node-a"),
        true
    ));
    assert!(heartbeat_mode_blocked(false, Some("ts-mesh"), None, false));
}

#[tokio::test]
async fn auto_failover_cannot_commit_a_split_ts_to_ordinary_selector_only() {
    let (rt, _dir) = test_runtime();
    let mut running = config_with_nodes("ts-mesh", &[mesh_only_ts_node("ts-mesh", "TS Mesh")]);
    running["proxyMode"] = serde_json::json!("smart");
    running["singboxDashboard"] = serde_json::json!(true);
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_named_snapshot(&rt, &running);
    if let Some(snapshot) = rt.switch_snapshot.write().unwrap().as_mut() {
        snapshot.mesh_mode_ready = true;
        snapshot.dashboard_mode_selector = true;
    }
    let candidate = RuntimeCandidate {
        id: "node-a".into(),
        name: "Node A".into(),
        tag: "Node A".into(),
    };
    assert!(matches!(
        rt.candidate_switch_plan(&running, &candidate),
        CandidateSwitchPlan::NeedsRestart
    ));
    let fingerprint = crate::runtime::node_fingerprints::measurement_table_json(&running)
        .remove("node-a")
        .unwrap();
    let api = AttestingManagementApi::new("TS Mesh");
    let outcome = rt
        .auto_hot_switch_transaction_with_api(
            rt.core_generation(),
            "ts-mesh",
            &candidate,
            &fingerprint,
            None,
            &api,
        )
        .await;
    assert_eq!(outcome, AutoHotSwitchOutcome::NotEligible);
    assert!(api.puts.lock().unwrap().is_empty());
    assert_eq!(rt.config.current().unwrap()["selectedServerId"], "ts-mesh");
    assert_eq!(
        rt.current_config_snapshot().unwrap()["selectedServerId"],
        "ts-mesh"
    );
}

/// 管理面拒绝目标成员时，事务必须恢复 D/R 的旧选择并返回失败；结果类型没有 Restarting，后台治理
/// 因而不可能借失败兜底把整份磁盘配置重启入核。
#[tokio::test]
async fn auto_failover_selector_failure_rolls_back_without_restart() {
    let (rt, _dir) = test_runtime();
    let config = two_node_config(7890, "node-a");
    rt.config.save_full(&config).expect("seed D");
    mark_running_with_snapshot(&rt, &config);
    let candidate = RuntimeCandidate {
        id: "node-b".to_string(),
        name: "Node B".to_string(),
        tag: "Node B".to_string(),
    };
    let fingerprint = crate::runtime::node_fingerprints::measurement_table_json(&config)
        .remove("node-b")
        .expect("candidate fingerprint");
    let api = AttestingManagementApi::rejecting("Node A", "Node B");

    let outcome = rt
        .auto_hot_switch_transaction_with_api(
            rt.core_generation(),
            "node-a",
            &candidate,
            &fingerprint,
            None,
            &api,
        )
        .await;

    assert_eq!(outcome, AutoHotSwitchOutcome::Failed);
    assert_eq!(
        rt.config.current().unwrap()["selectedServerId"],
        "node-a",
        "失败后 D 必须回到旧选择"
    );
    assert_eq!(
        rt.current_config.read().unwrap().as_ref().unwrap()["selectedServerId"],
        "node-a",
        "失败后 R 必须仍指向旧选择"
    );
    assert_eq!(rt.status().pid, 424242, "失败不得触发整核重启");
    assert_eq!(
        *api.puts.lock().unwrap(),
        vec![
            ("proxy-selector".to_string(), "Node B".to_string()),
            ("proxy-selector".to_string(), "Node A".to_string()),
        ],
        "目标失败后只允许恢复旧 selector"
    );
}

/// 用户在 auto target PUT 期间再次选择**同一个候选**时，id 比较仍相等，只有独立 intent 代次
/// 能证明所有权已经交接。旧事务不得 restore，更不得把 D 回滚成旧节点。
#[tokio::test]
async fn auto_failover_does_not_rollback_new_same_target_user_intent() {
    let (rt, _dir) = test_runtime();
    let config = two_node_config(7890, "node-a");
    rt.config.save_full(&config).expect("seed D");
    mark_running_with_snapshot(&rt, &config);
    let candidate = RuntimeCandidate {
        id: "node-b".to_string(),
        name: "Node B".to_string(),
        tag: "Node B".to_string(),
    };
    let fingerprint = crate::runtime::node_fingerprints::measurement_table_json(&config)
        .remove("node-b")
        .expect("candidate fingerprint");
    let rt_for_user = Arc::clone(&rt);
    let api =
        AttestingManagementApi::rejecting("Node A", "Node B").with_on_first_select(move || {
            rt_for_user
                .config
                .update(|latest| {
                    // 与 server_switch_core 相同：所有权 bump 与 D 写处于同一个配置写事务。
                    rt_for_user.register_selector_intent();
                    latest["selectedServerId"] = serde_json::json!("node-b");
                    latest["recentServerIds"] = serde_json::json!(["node-b"]);
                    Decision::Write(())
                })
                .expect("inject same-target user selection");
        });

    let outcome = rt
        .auto_hot_switch_transaction_with_api(
            rt.core_generation(),
            "node-a",
            &candidate,
            &fingerprint,
            None,
            &api,
        )
        .await;

    assert_eq!(outcome, AutoHotSwitchOutcome::Superseded);
    let disk = rt.config.current().unwrap();
    assert_eq!(disk["selectedServerId"], "node-b");
    assert_eq!(disk["recentServerIds"], serde_json::json!(["node-b"]));
    assert_eq!(
        *api.puts.lock().unwrap(),
        vec![("proxy-selector".to_string(), "Node B".to_string())],
        "新意图接管后旧事务不得再 PUT restore"
    );
}

/// 更隐蔽的 ABA：auto 已把 selector 拨到 B，用户随后明确选择旧 R 的 A。配置差分看起来
/// Unchanged，但运行 selector 已不是 A；所有权交接脏位必须迫使新广播重申 A。
#[tokio::test]
async fn superseded_auto_put_forces_reassert_even_when_new_config_equals_old_runtime() {
    let (rt, _dir) = test_runtime();
    let config = two_node_config(7890, "node-a");
    rt.config.save_full(&config).expect("seed D");
    mark_running_with_snapshot(&rt, &config);
    let candidate = RuntimeCandidate {
        id: "node-b".to_string(),
        name: "Node B".to_string(),
        tag: "Node B".to_string(),
    };
    let fingerprint = crate::runtime::node_fingerprints::measurement_table_json(&config)
        .remove("node-b")
        .expect("candidate fingerprint");
    let rt_for_user = Arc::clone(&rt);
    let api = AttestingManagementApi::new("Node A").with_on_first_select(move || {
        rt_for_user
            .config
            .update(|latest| {
                rt_for_user.register_selector_intent();
                latest["selectedServerId"] = serde_json::json!("node-a");
                Decision::Write(())
            })
            .expect("inject user ABA selection");
    });
    assert_eq!(
        rt.auto_hot_switch_transaction_with_api(
            rt.core_generation(),
            "node-a",
            &candidate,
            &fingerprint,
            None,
            &api,
        )
        .await,
        AutoHotSwitchOutcome::Superseded
    );
    assert_eq!(
        *api.selected.lock().unwrap(),
        "Node B",
        "前提：旧 PUT 已落核"
    );
    assert!(rt.selector_reconcile.is_required());

    let sink = Arc::new(TestPutSink::default());
    *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
    let latest = rt.config.current().unwrap();
    let broadcast_intent = rt.register_selector_intent();
    assert!(matches!(
        rt.switch_persisted_config_if_current(latest, false, broadcast_intent, |_| {})
            .await,
        Some(SwitchOutcome::Unchanged | SwitchOutcome::NoOp)
    ));
    assert_eq!(
        sink.calls(),
        vec![("proxy-selector".to_string(), "Node A".to_string())],
        "Unchanged 腿仍须修复被旧 owner 改脏的 selector"
    );
    assert!(!rt.selector_reconcile.is_required());
}

/// target 与 restore 都失败时不得静默留下 D/R 分叉：先落用户可见 EXIT_MISMATCH，再由同一
/// generation+intent 所有权下的受限 selector 对账收敛，且只推进 R.selectedServerId。
#[tokio::test]
async fn auto_failover_double_failure_enters_recoverable_selector_reconciliation() {
    let (rt, _dir) = test_runtime();
    let config = two_node_config(7890, "node-a");
    rt.config.save_full(&config).expect("seed D");
    mark_running_with_snapshot(&rt, &config);
    let errors: ErrorEvents = Arc::new(Mutex::new(Vec::new()));
    let config_changed = Arc::new(AtomicUsize::new(0));
    rt.set_error_emitter(Box::new(RecordingErrorEmitter {
        events: Arc::clone(&errors),
        config_changed: Arc::clone(&config_changed),
        ..Default::default()
    }));
    let candidate = RuntimeCandidate {
        id: "node-b".to_string(),
        name: "Node B".to_string(),
        tag: "Node B".to_string(),
    };
    let fingerprint = crate::runtime::node_fingerprints::measurement_table_json(&config)
        .remove("node-b")
        .expect("candidate fingerprint");

    let failed_api = AttestingManagementApi::rejecting_all("Node A");
    let outcome = rt
        .auto_hot_switch_transaction_with_api(
            rt.core_generation(),
            "node-a",
            &candidate,
            &fingerprint,
            None,
            &failed_api,
        )
        .await;
    let AutoHotSwitchOutcome::ReconcilePending { intent_generation } = outcome else {
        panic!("双不自证必须进入恢复态，实得 {outcome:?}");
    };
    assert_eq!(rt.config.current().unwrap()["selectedServerId"], "node-b");
    assert_eq!(
        rt.current_config.read().unwrap().as_ref().unwrap()["selectedServerId"],
        "node-a",
        "对账成功前不得伪造 R"
    );
    assert_eq!(rt.status().error_code.as_deref(), Some(code::EXIT_MISMATCH));
    assert!(
        errors
            .lock()
            .unwrap()
            .iter()
            .any(|(_, error_code)| error_code == code::EXIT_MISMATCH),
        "双失败必须通知 UI"
    );

    let recovered_api = AttestingManagementApi::new("Node A");
    assert_eq!(
        rt.reconcile_persisted_selector_with_api(
            rt.core_generation(),
            intent_generation,
            &recovered_api,
        )
        .await,
        SelectorReconcileOutcome::Applied
    );
    assert_eq!(
        rt.current_config.read().unwrap().as_ref().unwrap()["selectedServerId"],
        "node-b"
    );
    assert_eq!(config_changed.load(Ordering::SeqCst), 1);
    assert!(rt.status().error_code.is_none(), "恢复后清理本事务告警");
}

/// 候选探测完成后、selector PUT 在飞期间，订阅刷新仍可能替换目标节点。事务末尾必须重算指纹并
/// 恢复旧出口；只在测速前检查一次会把运行核旧参数成员误当成磁盘新节点提交成功。
#[tokio::test]
async fn auto_failover_rolls_back_when_candidate_changes_during_selector_put() {
    let (rt, _dir) = test_runtime();
    let config = two_node_config(7890, "node-a");
    rt.config.save_full(&config).expect("seed D");
    mark_running_with_snapshot(&rt, &config);
    let candidate = RuntimeCandidate {
        id: "node-b".to_string(),
        name: "Node B".to_string(),
        tag: "Node B".to_string(),
    };
    let fingerprint = crate::runtime::node_fingerprints::measurement_table_json(&config)
        .remove("node-b")
        .expect("candidate fingerprint");
    let config_manager = Arc::clone(&rt.config);
    let api = AttestingManagementApi::new("Node A").with_on_first_select(move || {
        config_manager
            .update(|latest| {
                let server = latest
                    .get_mut("servers")
                    .and_then(Value::as_array_mut)
                    .and_then(|servers| servers.iter_mut().find(|server| server["id"] == "node-b"))
                    .expect("node-b exists");
                server["port"] = serde_json::json!(19003);
                Decision::Write(())
            })
            .expect("inject subscription replacement");
    });

    let outcome = rt
        .auto_hot_switch_transaction_with_api(
            rt.core_generation(),
            "node-a",
            &candidate,
            &fingerprint,
            None,
            &api,
        )
        .await;

    assert_eq!(outcome, AutoHotSwitchOutcome::Failed);
    let after_disk = rt.config.current().unwrap();
    assert_eq!(after_disk["selectedServerId"], "node-a");
    assert_eq!(
        after_disk["servers"][1]["port"], 19003,
        "并发订阅变更必须保留在 D"
    );
    let after_runtime = rt.current_config.read().unwrap().clone().unwrap();
    assert_eq!(after_runtime["selectedServerId"], "node-a");
    assert_eq!(
        after_runtime["servers"][1]["port"], 18002,
        "R 必须继续运行起核时的旧节点参数，等待显式 Apply"
    );
    assert_eq!(
        *api.puts.lock().unwrap(),
        vec![
            ("proxy-selector".to_string(), "Node B".to_string()),
            ("proxy-selector".to_string(), "Node A".to_string()),
        ]
    );
}

// ══════════════════════════════════════════════════════════════════════════════
// 探测前剔除「需重启才能切过去」的候选（`do_switch_io` 在 `probe_runtime_candidates` 之前）
//
// 只走内网的节点不承载公网（not_exit）。会改变路由投影的公网节点不可热切（needs_restart）。
// 两种情况都不参与候选测速，运行基准过期则整轮作废。
// ══════════════════════════════════════════════════════════════════════════════

use crate::runtime::auto_switch::RuntimeCandidatePlan;

/// 只走内网的 WireGuard 组网节点：显式 `allowInternet=false` ⇒ 不承载全隧道。
/// 地址用 127.0.0.1 顺带保证它不被判成 WARP（WARP 恒是云出口，会反过来承载全隧道）。
fn mesh_only_wg_node(id: &str, name: &str) -> Value {
    serde_json::json!({
        "id": id,
        "name": name,
        "protocol": "wireguard",
        "address": "127.0.0.1",
        "port": 51820,
        "wireguardSettings": {
            "privateKey": "cG9sYXJpcy10ZXN0LXByaXZhdGUta2V5LTAwMDA9",
            "peerPublicKey": "cG9sYXJpcy10ZXN0LXBlZXItcHVibGljLWtleTA9",
            "allowedIPs": ["10.10.0.0/24"],
            "allowInternet": false,
        },
    })
}

/// **承载公网**的 force-route engaged WireGuard 节点：`allowInternet=true`（= 全隧道，它就是用户
/// 的上网路径）+ `alwaysRouteSubnets=false` + 有段可发 ⇒ 切到/离开它都要增删段规则 ⇒ 不可热切。
///
/// 它正是 H1 撤回的那条错误停摆判据（`sel_only_forces_subnets`，三项里没有 `allow_internet`）会
/// 命中的形态。心跳**必须**照常探它；切不过去这件事由本剔除腿记进 `needs_restart` 。
fn force_route_wg_node(id: &str, name: &str) -> Value {
    serde_json::json!({
        "id": id,
        "name": name,
        "protocol": "wireguard",
        "address": "127.0.0.1",
        "port": 51820,
        "wireguardSettings": {
            "privateKey": "cG9sYXJpcy10ZXN0LXByaXZhdGUta2V5LTAwMDA9",
            "peerPublicKey": "cG9sYXJpcy10ZXN0LXBlZXItcHVibGljLWtleTA9",
            "allowedIPs": ["10.30.0.0/24"],
            "allowInternet": true,
            "alwaysRouteSubnets": false,
        },
    })
}

/// The older predicate fixture above intentionally did not need valid WireGuard key material.
/// Selector integration persists the node first, so it needs a syntactically valid 32-byte pair.
fn valid_force_route_wg_node(id: &str, name: &str) -> Value {
    let mut node = force_route_wg_node(id, name);
    node["wireguardSettings"]["localAddress"] = serde_json::json!(["10.40.0.2/32"]);
    node["wireguardSettings"]["privateKey"] =
        serde_json::json!("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=");
    node["wireguardSettings"]["peerPublicKey"] =
        serde_json::json!("AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI=");
    node
}

fn valid_mesh_only_openvpn_node(id: &str, name: &str) -> Value {
    let mut node = mesh_only_openvpn_node(id, name);
    node["openvpnClientSettings"]["server"] = serde_json::json!("127.0.0.1");
    node["openvpnClientSettings"]["server_port"] = serde_json::json!(1194);
    node["openvpnClientSettings"]["username"] = serde_json::json!("synthetic-user");
    node["openvpnClientSettings"]["password"] = serde_json::json!("synthetic-password");
    node["openvpnClientSettings"]["tls"] = serde_json::json!({});
    node
}

/// 只走内网的 Tailscale 组网节点：**无 exit node** ⇒ `meshAllowsInternet` 假
/// （TS 的出网开关就是 exit node 本身，没有独立的 allowInternet 语义）。
fn mesh_only_ts_node(id: &str, name: &str) -> Value {
    serde_json::json!({
        "id": id,
        "name": name,
        "protocol": "tailscale",
        "tailscaleSettings": { "hostname": "polaris-test" },
    })
}

/// 只走内网的 OpenVPN 组网节点：`meshRoutes` 非空（= 取得组网资格）且显式关 `redirect_gateway`。
/// 两者缺一都不成立 —— 缺段则 `is_mesh_node` 假、缺开关则默认承载全隧道。
fn mesh_only_openvpn_node(id: &str, name: &str) -> Value {
    serde_json::json!({
        "id": id,
        "name": name,
        "protocol": "openvpn-client",
        "address": "127.0.0.1",
        "port": 1194,
        "meshRoutes": ["10.20.0.0/16"],
        "openvpnClientSettings": { "redirect_gateway": false },
    })
}

/// [`two_node_config`] + 追加节点 + 指定选中节点。
fn config_with_nodes(selected: &str, extra: &[Value]) -> Value {
    let mut cfg = two_node_config(7890, "node-a");
    cfg["servers"]
        .as_array_mut()
        .expect("servers 必须是数组")
        .extend(extra.iter().cloned());
    cfg["selectedServerId"] = Value::String(selected.to_string());
    cfg
}

/// The fake running core must carry the same pre-start physical-root coverage as a real core.
/// Leaving it empty would intentionally trigger the separate fail-closed binding fallback.
fn cover_running_binding_roots(rt: &ProxyRuntime, running: &Value) {
    let parsed: UserConfig = serde_json::from_value(running.clone()).expect("valid running config");
    rt.runtime_binding_state.lock().unwrap().plan.covered_roots =
        crate::runtime::route_binding::automatic_runtime_binding_root_ids(&parsed);
}

/// 同 [`mark_running_with_snapshot`]，但 id→tag 表**从配置里的节点名派生**。
///
/// 不能沿用写死 node-a/node-b 的那份：本节的组网节点不在那两个 id 里 ⇒ 它们的 tag 解析不到 ⇒
/// `plan_hot_switch` 会因「解析不到目标 tag」而退回重启 —— 于是真值表整片变绿，却**不是**因为
/// 被测的 route 投影 guard 生效。那种绿没有信息量。
fn mark_running_with_named_snapshot(rt: &ProxyRuntime, cfg: &Value) {
    mark_running(rt);
    let uc: UserConfig = serde_json::from_value(cfg.clone()).expect("测试配置应可解析");
    let id_to_tag: BTreeMap<String, String> = uc
        .servers
        .iter()
        .map(|s| (s.id.clone(), s.name.clone()))
        .collect();
    *rt.switch_snapshot.write().unwrap() = Some(SwitchSnapshot {
        mesh_mode_ready: false,
        dashboard_mode_selector: false,
        id_to_tag,
        fingerprints: node_fingerprints::modified_table(&uc.servers),
        dirty_fingerprints: node_fingerprints::dirty_table(&uc.servers),
        ..Default::default()
    });
    *rt.current_config.write().unwrap() = Some(cfg.clone());
}

/// 把一组 id 造成候选计划（tag = 名字，与上面的快照同源）。
fn plan_of(cfg: &Value, ids: &[&str]) -> RuntimeCandidatePlan {
    let servers = cfg["servers"].as_array().expect("servers 必须是数组");
    let candidates = ids
        .iter()
        .map(|id| {
            let server = servers
                .iter()
                .find(|s| s["id"] == Value::String((*id).to_string()))
                .unwrap_or_else(|| panic!("候选 {id} 必须在配置里"));
            RuntimeCandidate {
                id: (*id).to_string(),
                name: server["name"].as_str().expect("name").to_string(),
                tag: server["name"].as_str().expect("name").to_string(),
            }
        })
        .collect();
    RuntimeCandidatePlan {
        candidates,
        ..Default::default()
    }
}

fn candidate_ids(plan: &RuntimeCandidatePlan) -> Vec<String> {
    plan.candidates.iter().map(|c| c.id.clone()).collect()
}

/// 真值表①（正向对照）：当前出口与候选都是普通代理节点 → 保留，`needs_restart` 不动。
///
/// 没有这一条，下面三条「剔除」全部可以被一个恒真的剔除谓词满足 —— 那正是本门要排除的失效模式。
#[test]
fn plain_candidate_survives_the_pre_probe_eligibility_filter() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7890, "node-a");
    mark_running_with_named_snapshot(&rt, &cfg);

    let mut plan = plan_of(&cfg, &["node-b"]);
    assert!(rt.retain_hot_switchable_candidates(rt.core_generation(), &cfg, &mut plan));

    assert_eq!(candidate_ids(&plan), vec!["node-b".to_string()]);
    assert_eq!(plan.not_exit, 0);
    assert_eq!(plan.needs_restart, 0);
}

/// 真值表②：当前出口是普通节点，候选里混着三种形态的「只走内网」组网节点 → 三个全部剔除、
/// 普通候选留下，且它们进的是 `not_exit` 桶而**不是** `needs_restart`。
///
/// 桶归属就是判据：切到这类节点等于把公网流量整体兜底直连，那不是「自动切换帮不上忙」，是
/// 「这个节点本来就不该是出口」。记进 `needs_restart` 会让每一轮都朝用户弹一条他无从下手的告警。
///
/// 三种形态各自的「关外网」表达不同（TS 无 exit node / WG 关 allowInternet /
/// OpenVPN 关 redirect_gateway + meshRoutes 非空），但落到 `mesh_node_carries_full_tunnel`
/// 是同一条判据 —— 少测哪一种，那一种在协议白名单收窄时就会静默漏回来。
#[test]
fn mesh_only_candidates_land_in_the_not_exit_bucket() {
    let (rt, _dir) = test_runtime();
    let cfg = config_with_nodes(
        "node-a",
        &[
            mesh_only_ts_node("ts-mesh", "TS Mesh"),
            mesh_only_wg_node("wg-mesh", "WG Mesh"),
            mesh_only_openvpn_node("ovpn-mesh", "OVPN Mesh"),
        ],
    );
    mark_running_with_named_snapshot(&rt, &cfg);

    let mut plan = plan_of(&cfg, &["node-b", "ts-mesh", "wg-mesh", "ovpn-mesh"]);
    assert!(rt.retain_hot_switchable_candidates(rt.core_generation(), &cfg, &mut plan));

    assert_eq!(
        candidate_ids(&plan),
        vec!["node-b".to_string()],
        "只走内网的组网节点不是出口候选，探测它们是纯浪费"
    );
    assert_eq!(plan.not_exit, 3);
    assert_eq!(
        plan.needs_restart, 0,
        "只走内网的节点不属于需重启的公网候选"
    );
}

/// **承载公网的 force-route engaged 候选进 `needs_restart`，不进 `not_exit`**。
///
/// 这是 H1 的正面：这类节点 `allowInternet=true`，是用户真正的上网路径，心跳必须照常探它；
/// 它切不过去纯粹是「热切可行性」问题（段规则要增删），而那**恰恰**是该告诉用户的那件事。
/// 把它归进 `not_exit`（静默）或让停摆守卫把它的心跳整条静音，都会造出静默盲区。
#[test]
fn force_route_candidate_lands_in_the_needs_restart_bucket() {
    let (rt, _dir) = test_runtime();
    let cfg = config_with_nodes("node-a", &[force_route_wg_node("wg-force", "WG Force")]);
    mark_running_with_named_snapshot(&rt, &cfg);

    let mut plan = plan_of(&cfg, &["node-b", "wg-force"]);
    assert!(rt.retain_hot_switchable_candidates(rt.core_generation(), &cfg, &mut plan));

    assert_eq!(candidate_ids(&plan), vec!["node-b".to_string()]);
    assert_eq!(plan.not_exit, 0, "它承载公网，不是「不该作出口」那一类");
    assert_eq!(plan.needs_restart, 1);
}

/// **运行核基准已过期时整轮作废**，钉的是 per-candidate 那条作废腿。
///
/// 为什么单独一条：下面那条停核窗口门在**两条**作废腿（per-candidate `Void` + 末尾世代/运行态
/// 复查）之下都成立，单删任一条它照绿 —— 那正是「两扇门之间的缝」。这里用一个核**仍在跑**的作废
/// 形态把 per-candidate 腿单独钉出来：候选 id 恰是运行核当前出口 ⇒ `switched` 与运行核配置逐字节
/// 全等 ⇒ `classify_switch` 返 `Unchanged`（生产上只可能是运行核在读到基准之后被换掉了）。
///
/// **变异锁**：把 `CandidateSwitchPlan::Void => return false` 改成 `=> needs_restart += 1` ⇒ 转红
/// （末尾那道复查在这里帮不上忙 —— 核确实还在跑）。
#[test]
fn stale_runtime_baseline_voids_the_round_while_the_core_is_still_running() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7890, "node-a");
    mark_running_with_named_snapshot(&rt, &cfg);

    let mut plan = plan_of(&cfg, &["node-a"]);
    assert!(rt.core_running(), "正向对照：核确实还在跑");
    assert!(
        !rt.retain_hot_switchable_candidates(rt.core_generation(), &cfg, &mut plan),
        "运行核基准已过期 ⇒ 整轮作废，不是「这个候选要重启」"
    );
    assert_eq!(plan.needs_restart, 0);
}

/// **缺热切基准快照时整轮作废**，钉的是循环外那道快照闸。
///
/// 为什么必须单独一道：`classify_switch` 对「无热切换基准快照」返 `Fallback`，而剔除腿把
/// `Fallback` 映射成 `NeedsRestart`（那条映射本身是对的 —— 走到那里的 `Fallback` 只该剩
/// 「目标包含本核未规划的自动物理出口」）。快照缺失是**运行时**属性、对每个候选都一样，
/// 若不在循环外挡下，每个候选各返一次 `Fallback` ⇒ 候选清零 + `needs_restart > 0`
/// ⇒ 向用户误报一次「需手动切换」，而真相是本轮压根无从判断。
///
/// **变异锁**：删掉 `retain_hot_switchable_candidates` 里那道 `switch_snapshot.is_none()`
/// 早退 ⇒ 第二条断言转红（返 true 且 `needs_restart == 1`）。
#[test]
fn missing_switch_snapshot_voids_the_round_instead_of_counting_needs_restart() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7890, "node-a");
    mark_running_with_named_snapshot(&rt, &cfg);
    let generation = rt.core_generation();

    // 正向对照：快照在时这个候选留得下 —— 否则下面的「作废」可能只是它本来就被剔。
    let mut before = plan_of(&cfg, &["node-b"]);
    assert!(rt.retain_hot_switchable_candidates(generation, &cfg, &mut before));
    assert_eq!(candidate_ids(&before), vec!["node-b".to_string()]);

    // 只抽掉快照，核仍在跑、`current_config` 仍在。
    *rt.switch_snapshot.write().unwrap() = None;
    assert!(rt.core_running(), "正向对照：核确实还在跑");

    let mut plan = plan_of(&cfg, &["node-b"]);
    assert!(
        !rt.retain_hot_switchable_candidates(generation, &cfg, &mut plan),
        "缺基准快照 ⇒ 整轮作废，不是「这个候选要重启」"
    );
    assert_eq!(
        plan.needs_restart, 0,
        "作废的一轮不许给任何桶记账 —— 记了就会误报「需手动切换」"
    );
}

/// **停核窗口不得被记成「候选全都需要重启」**（M2）。
///
/// 停核时序：`stop_inner` 先把 `ProxyStatus::default()` 写下去（`running=false`），稍后才清
/// `switch_snapshot`，而 `current_config` **刻意保留**。心跳若正好走在这条缝里，每个候选的
/// `classify_switch` 都返 `NotRunning` —— 那是**运行时**的属性、对每个候选都一样，压成
/// 「切不过去」就变成「全部需要重启」⇒ 往刚被清零的状态里写一条非致命错误 ⇒ 渲染端判成终态故障，
/// 而用户刚点的是停止。
///
/// **变异锁**：把剔除腿的**两条**作废腿（per-candidate `Void` + 末尾世代/运行态复查）**同时**
/// 去掉 ⇒ 三条断言全红。只删其中一条本门照绿（两条腿在停核窗口下互为冗余）——
/// per-candidate 那条由上面的 `stale_runtime_baseline_voids_the_round_while_the_core_is_still_running`
/// 单独钉住；末尾那条**没有行为门**：要构造「循环最后一个候选判完之后才停核」需要在剔除腿内部
/// 插手，本机造不出来。射程如实记在这里，别把它当成已被覆盖。
#[test]
fn stop_window_voids_the_round_instead_of_counting_candidates_as_needs_restart() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7890, "node-a");
    mark_running_with_named_snapshot(&rt, &cfg);
    let generation = rt.core_generation();

    // 正向对照：核在跑时这个候选是留得下的（否则下面的「作废」可能只是它本来就被剔）。
    let mut before = plan_of(&cfg, &["node-b"]);
    assert!(rt.retain_hot_switchable_candidates(generation, &cfg, &mut before));
    assert_eq!(candidate_ids(&before), vec!["node-b".to_string()]);

    // 停核窗口：状态已清零，`current_config` 仍在。
    *rt.status.write().unwrap() = ProxyStatus::default();

    let mut plan = plan_of(&cfg, &["node-b"]);
    assert!(
        !rt.retain_hot_switchable_candidates(generation, &cfg, &mut plan),
        "停核窗口必须整轮作废"
    );
    assert_eq!(plan.needs_restart, 0, "作废的一轮不计入任何排除原因");
}

/// 真值表③ + ④：当前出口**本身**是只走内网的组网节点时，翻转方向相反但同样不可热切 ⇒
/// 全部候选被剔除、计划变空（`do_switch_io` 据此早退，见下面的接线门），且 `needs_restart` = 2。
#[test]
fn mesh_only_current_exit_drops_every_plain_candidate() {
    let (rt, _dir) = test_runtime();
    let cfg = config_with_nodes("wg-mesh", &[mesh_only_wg_node("wg-mesh", "WG Mesh")]);
    mark_running_with_named_snapshot(&rt, &cfg);

    let mut plan = plan_of(&cfg, &["node-a", "node-b"]);
    assert!(rt.retain_hot_switchable_candidates(rt.core_generation(), &cfg, &mut plan));

    assert!(
        plan.candidates.is_empty(),
        "离开只走内网的组网节点同样要重下发 route 规则"
    );
    assert_eq!(plan.needs_restart, 2);
}

/// 同源门：剔除腿与**提交事务**对同一个候选必须给出同一裁定。
///
/// 这是「共用一份判据」而不是「两处各写一遍」的可观测后果。分歧的形态不是报错而是空转：
/// 剔除腿放行 → 整轮真实协议链探测跑完 → 提交时才 `NotEligible` → 不计熔断 → 下一轮重来。
#[tokio::test]
async fn dropped_candidate_is_exactly_what_the_commit_transaction_refuses() {
    let (rt, _dir) = test_runtime();
    // 用 force-route engaged 节点（而不是只走内网那种）：只有它会真的走到
    // `candidate_switch_plan` —— 只走内网的候选在那之前就被 `not_exit` 静默排掉，
    // 拿它做同源门等于两边压根没比同一条判据。
    let cfg = config_with_nodes("node-a", &[force_route_wg_node("wg-force", "WG Force")]);
    rt.config.save_full(&cfg).expect("seed D");
    mark_running_with_named_snapshot(&rt, &cfg);

    let mut plan = plan_of(&cfg, &["wg-force"]);
    assert!(rt.retain_hot_switchable_candidates(rt.core_generation(), &cfg, &mut plan));
    assert!(plan.candidates.is_empty(), "剔除腿必须拒");
    assert_eq!(plan.needs_restart, 1);

    let candidate = RuntimeCandidate {
        id: "wg-force".to_string(),
        name: "WG Force".to_string(),
        tag: "WG Force".to_string(),
    };
    let fingerprint = crate::runtime::node_fingerprints::measurement_table_json(&cfg)
        .remove("wg-force")
        .expect("candidate fingerprint");
    let api = AttestingManagementApi::new("Node A");
    let outcome = rt
        .auto_hot_switch_transaction_with_api(
            rt.core_generation(),
            "node-a",
            &candidate,
            &fingerprint,
            None,
            &api,
        )
        .await;

    assert_eq!(
        outcome,
        AutoHotSwitchOutcome::NotEligible,
        "提交腿必须拒同一个候选"
    );
    assert!(
        api.puts.lock().unwrap().is_empty(),
        "不可热切的候选不得产生任何 selector PUT"
    );
    assert_eq!(
        rt.config.current().unwrap()["selectedServerId"],
        "node-a",
        "被拒的候选不得改动 D"
    );
}

/// 腿 0（顺序门）：lifecycle 在飞 → Pending 暂存，**即使核看起来没在跑**。
/// 与 apply_pending 的 H-1 同型：先判「核未运行」会让 restart 空窗内的切节点被永久丢弃。
#[tokio::test]
async fn switch_mode_pending_when_lifecycle_busy_even_though_core_appears_stopped() {
    let (rt, _dir) = test_runtime();
    rt.gate.begin();
    assert!(!rt.core_running(), "前提：此刻看起来「未运行」");

    let out = rt.switch_mode(two_node_config(7891, "node-b")).await;
    assert_eq!(
        out,
        SwitchOutcome::Pending,
        "depth>0 必须先判 → Pending；先判「未运行」会静默丢弃本次切换"
    );
    assert!(
        rt.gate.pending().switch_id.is_some(),
        "Pending 必须在 gate 上登记 switch_id，否则 end() 排空时无从重放"
    );
    assert!(
        rt.pending_switch.read().unwrap().is_some(),
        "必须暂存配置载荷"
    );
}

/// 腿 0.5：核未运行 → 仅更新 current_config（下次 start 生效），不重启不热切。
#[tokio::test]
async fn switch_mode_not_running_only_updates_config() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7891, "node-b");
    assert_eq!(rt.switch_mode(cfg.clone()).await, SwitchOutcome::NotRunning);
    assert_eq!(rt.current_config.read().unwrap().clone(), Some(cfg));
}

/// 腿 1（上游 bug#5）：逐字节全等 → Unchanged，绝不重启。
/// 键序不敏感：ConfigManager 落盘/回读会改键序，裸 == 会把「没变」误判成结构变更 → 无谓断流。
#[tokio::test]
async fn switch_mode_unchanged_is_key_order_insensitive() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7891, "node-a");
    mark_running_with_snapshot(&rt, &cfg);

    // 同一份配置，逐键**反序**重建（模拟落盘→回读改了键序）。
    // 注：serde_json 未开 preserve_order 时 Map 是 BTreeMap（键恒排序），此时本断言退化为
    // 「同内容 → Unchanged」——仍是要守的不变式，只是失去了「乱序」这一维。
    let mut reordered = serde_json::Map::new();
    let mut keys: Vec<String> = cfg.as_object().unwrap().keys().cloned().collect();
    keys.reverse();
    for k in keys {
        reordered.insert(k.clone(), cfg[&k].clone());
    }
    let reordered = Value::Object(reordered);
    assert_eq!(
        rt.switch_mode(reordered).await,
        SwitchOutcome::Unchanged,
        "键序不同但内容相同 → Unchanged（stable_stringify 归一），不得触发重启"
    );
    assert!(
        !rt.gate.pending().restart_pending,
        "Unchanged 腿绝不能排程重启"
    );
}

/// 磁盘 writer 的落盘顺序不等于它们 spawn 出来的 switch task 执行顺序。旧候选若最后执行，
/// 会造成“配置文件/界面是新版，运行核却退回旧版”的双真值。
#[tokio::test]
async fn persisted_switch_discards_an_out_of_order_stale_broadcast() {
    let (rt, _dir) = test_runtime();
    let running = two_node_config(7891, "node-a");
    mark_running_with_snapshot(&rt, &running);

    let stale = two_node_config(7891, "node-b");
    let mut latest = running.clone();
    latest["language"] = serde_json::json!("zh-CN");
    latest["privacyPasswordHash"] = serde_json::json!("salt$hash");
    latest["builtinGeoMeta"] = serde_json::json!({
        "geoip-cn": {"updatedAt": "2026-11-24T12:00:00Z"},
    });
    let mut broadcast_view = latest.clone();
    crate::commands::config::strip_privacy_secrets(&mut broadcast_view);
    latest["builtinGeoMeta"]["geoip-cn"]["updatedAt"] = serde_json::json!("2026-11-24T12:00:01Z");
    rt.config.save_full(&latest).expect("落盘最新配置");
    let stale_intent = rt.register_selector_intent();

    assert_eq!(
        rt.switch_persisted_config_if_current(stale, false, stale_intent, |_| {})
            .await,
        None,
        "过期广播不得触碰运行核"
    );
    assert_eq!(
        rt.current_config.read().unwrap().as_ref(),
        Some(&running),
        "作废腿不得把 current_config 退回旧快照"
    );

    let current_intent = rt.register_selector_intent();
    assert_eq!(
        rt.switch_persisted_config_if_current(broadcast_view, false, current_intent, |_| {},)
            .await,
        Some(SwitchOutcome::NoOp),
        "当前广播在隐私投影和补更标记刷新后必须被接受"
    );
    assert_eq!(
        rt.current_config_snapshot().unwrap()["builtinGeoMeta"],
        latest["builtinGeoMeta"],
        "运行态快照必须携带磁盘上已落位的标记"
    );

    // 内容完全相同也要按 intent 代次作废：用户可再次选择同一目标，值相等不等于所有权相同。
    let superseded_intent = rt.register_selector_intent();
    let _newer_same_value_intent = rt.register_selector_intent();
    assert_eq!(
        rt.switch_persisted_config_if_current(latest, false, superseded_intent, |_| {},)
            .await,
        None,
        "同值旧意图也必须作废"
    );
}

#[tokio::test]
async fn persisted_switch_discards_a_broadcast_superseded_by_a_builtin_geo_reset() {
    let (rt, _dir) = test_runtime();
    let mut candidate = two_node_config(7891, "node-a");
    candidate["builtinGeoMeta"] = serde_json::json!({
        "geoip-cn": {"updatedAt": "2026-11-24T12:00:00Z"},
        "geosite-cn": {"updatedAt": "2026-11-24T12:00:00Z"},
    });
    rt.config.save_full(&candidate).unwrap();
    let intent = rt.register_selector_intent();

    // 恢复出厂已经写盘，其广播尚未登记新意图。
    let mut latest = candidate.clone();
    latest["builtinGeoMeta"]
        .as_object_mut()
        .unwrap()
        .remove("geoip-cn");
    rt.config.save_full(&latest).unwrap();
    assert_eq!(
        rt.switch_persisted_config_if_current(candidate, false, intent, |_| {})
            .await,
        None
    );
}

/// Selector HOT failure preserves desired state and the old runtime selection.
/// An unavailable management API never grants permission to restart.
#[tokio::test]
async fn switch_mode_node_switch_stays_deferred_when_grpc_unavailable() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7891, "node-a");
    mark_running_with_snapshot(&rt, &cfg);
    let next = two_node_config(7891, "node-b");
    rt.config.save_full(&next).unwrap();

    // mark_running 给的是假 apiPort（19090，无核监听）→ 连不上 → ClientNotReady。
    let out = rt.switch_mode(next).await;
    assert_eq!(
        out,
        SwitchOutcome::Deferred,
        "热切换不可用（gRPC 连不上）必须保留待应用，不能隐式重启"
    );
    assert!(
        rt.current_config
            .read()
            .unwrap()
            .as_ref()
            .and_then(|c| c.get("selectedServerId").and_then(Value::as_str))
            == Some("node-a"),
        "重启等待期间 R 必须仍是旧核的选择，不能先把 D 冒充已运行出口"
    );
    assert_eq!(rt.config.current().unwrap()["selectedServerId"], "node-b");
    assert!(rt.pending_force_restart.read().unwrap().is_none());
}

/// A structural edit without a runtime transaction baseline stays unconfirmed.
#[tokio::test]
async fn switch_mode_norm_field_change_without_baseline_stays_pending() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7891, "node-a");
    mark_running_with_snapshot(&rt, &cfg);
    let next = two_node_config(7899, "node-a");
    rt.config.save_full(&next).unwrap();

    // 只改端口（norm 内字段）→ plan_hot_switch 的 norm 前提失败 → kind=None → Restart。
    let out = rt.switch_mode(next).await;
    assert_eq!(
        out,
        SwitchOutcome::Pending,
        "graph change without a runtime baseline remains unconfirmed/pending"
    );
    assert_eq!(rt.current_config_snapshot().unwrap()["mixedPort"], 7891);
    assert_eq!(rt.config.current().unwrap()["mixedPort"], 7899);
    assert!(rt.pending_force_restart.read().unwrap().is_none());
}

// ── P4「保存不重启」（spec §2.5 Q4）：defer_restart 的射程与记账 ──────────────────────
//
// 这一组与 switch-engine 的 `defer_restart_*` 五条互补：那边钉纯决策，这边钉**接线与副作用**
//（真没排重启 / 记了账 / 账在核起来时结清 / 预告与实际同源）。

/// 结构性变更 + `defer_restart=true` → 落 Defer 腿：**不排重启**，但记下欠账。
///
/// 变异对照：把 `switch_mode_with` 里传给 `DecisionInput` 的 `defer_restart` 硬编码成 `false`
/// → 本条第一个断言转红（缺少运行事务基准时返回 Pending）。
#[tokio::test]
async fn defer_restart_flag_defers_structural_change_and_records_debt() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7891, "node-a");
    mark_running_with_snapshot(&rt, &cfg);
    // 起核快照 = 待应用差集的分母，生产里由 start_inner 与 switch_snapshot 同刻装上。
    *rt.startup_snapshot.write().unwrap() = Some(cfg.clone());

    // 同一份输入在 defer_restart=false 且缺少运行事务基准时返回 Pending。
    let out = rt
        .switch_mode_with(two_node_config(7899, "node-a"), true)
        .await;
    assert_eq!(
        out,
        SwitchOutcome::Deferred,
        "「保存」腿的结构性变更必须落 Defer"
    );
    assert!(
        !rt.gate.pending().restart_pending,
        "「保存不重启」若还排了重启，这个按钮就没有存在的意义"
    );
    assert!(
        rt.pending_changes().restart_deferred,
        "非节点结构性变更在三个数组里看不见 → 必须靠这一位让条不撒谎"
    );
}

/// 欠账只在**核真按磁盘配置起来**那一刻结清；其后的 NoOp / 热切腿都不清。
///
/// 变异对照：把清账点从 `startup_snapshot` 同刻挪进 NoOp 腿 → 第二个断言转红
///（用户切个语言就把「还差一次重启」的提示抹掉了，欠账仍在、提示没了）。
#[tokio::test]
async fn deferred_debt_survives_noop_and_clears_only_on_core_start() {
    let (rt, _dir) = test_runtime();
    let mut cfg = two_node_config(7891, "node-a");
    cfg.as_object_mut()
        .unwrap()
        .insert("language".into(), serde_json::json!("zh-CN"));
    mark_running_with_snapshot(&rt, &cfg);
    *rt.startup_snapshot.write().unwrap() = Some(cfg.clone());

    let mut saved = cfg.clone();
    saved
        .as_object_mut()
        .unwrap()
        .insert("mixedPort".into(), serde_json::json!(7899));
    assert_eq!(
        rt.switch_mode_with(saved.clone(), true).await,
        SwitchOutcome::Deferred
    );
    assert!(rt.restart_deferred.load(Ordering::SeqCst));

    // 之后基于仍在运行的旧配置切语言（NoOp 腿）：保存腿没有偷偷推进 current_config；NoOp 也没有
    // 把欠下的 mixedPort 送进核，故不得清账。
    let mut next = cfg.clone();
    next.as_object_mut()
        .unwrap()
        .insert("language".into(), serde_json::json!("en-US"));
    assert_eq!(rt.switch_mode(next).await, SwitchOutcome::NoOp);
    assert!(
        rt.restart_deferred.load(Ordering::SeqCst),
        "NoOp 腿不把配置送进核 → 欠账必须留着"
    );

    // 正向对照：有分母时读出口确实报 true —— 否则下面那条「不报」是恒真断言，没有信息量。
    assert!(rt.pending_changes().restart_deferred);

    // 无起核快照（= 核没在跑）时读出口恒报 false：即便记账位还没被复位，
    // 「待应用」也谈不上 —— 这条不变式写死在 `pending_changes` 的 empty() 腿上。
    *rt.startup_snapshot.write().unwrap() = None;
    assert!(
        !rt.pending_changes().restart_deferred,
        "没有运行核这个分母时不得报欠账"
    );
}

/// 暂存重放必须**带着 `defer_restart` 一起**存取。
///
/// 它是「本次落盘由谁触发」的意图，不是配置内容的一部分：丢了它，显式「应用」之前那次落盘若落在
/// 核重启窗口内，会在几秒后自己再排一次重启，与「应用」的重启重复，且现象是延迟的、极难归因。
///
/// 变异对照：把 `pending_switch` 的第三元写死 `false`（或存取时丢弃它）→ 本条转红。
#[tokio::test]
async fn pending_switch_carries_the_defer_restart_intent_across_replay() {
    let (rt, _dir) = test_runtime();
    rt.gate.begin(); // lifecycle 在飞 → 走腿 0 暂存
    let cfg = two_node_config(7891, "node-b");
    assert_eq!(
        rt.switch_mode_with(cfg.clone(), true).await,
        SwitchOutcome::Pending
    );
    let id = rt
        .pending_switch
        .read()
        .unwrap()
        .as_ref()
        .map(|(id, _)| *id)
        .expect("在飞时必须暂存");
    let pending = rt
        .take_pending_switch(Some(id))
        .expect("按 id 认领应取得载荷");
    let PendingSwitch::Config {
        config,
        defer_restart,
        intent_generation,
    } = &pending
    else {
        panic!("普通配置广播必须重放 Config 意图");
    };
    assert_eq!(config, &cfg);
    assert!(*defer_restart);
    assert!(rt.selector_intent_is_current(*intent_generation));

    // A selection can become current after the drain has taken the payload.
    let latest = rt.register_selector_intent();
    pending.replay(&rt).await;
    assert!(rt.selector_intent_is_current(latest));
    assert!(rt.pending_switch.read().unwrap().is_none());
}

/// **差集 PUSH 的两侧接线守卫**：差集 = f(分子 `config.current()`，分母 `startup_snapshot` 等)，
/// **两侧都得推**（因果在 [`ProxyRuntime::push_pending_changes`] 头注）。
///
/// 只推分子那一侧是本缺陷的根因（陈先生 2026-07-30 真机「点击未真实生效，依然还是显示立即应用」）：
/// 点「立即应用」→ 后端自驱去抖重启 → 核真按新配置起来了、差集其实已清，但
/// ① 分母侧没人 PUSH；② 前端那条 pull 兜底挂在 `event:proxyStarted`，而该事件**只由命令层**
/// （`commands/proxy.rs` 的 proxy_start/stop/restart）发，内部驱动的重启一个都不发
/// ⇒ store 里的差集停在 `switch_mode` 推的最后一帧（`restartDeferred:true`），条永远停在「立即应用」。
///
/// 单测够不着这三个方法体（要真起核 / 会碰系统 DNS 与路由，本机禁跑触网测试），故用源码型守卫。
/// 变异对照：删掉任一处 `push_pending_changes()` 调用 → 对应断言转红；锚点失配即 panic
/// （`method_body` 自带），不会退化成恒真。
#[test]
fn pending_changes_push_is_wired_on_both_sides_of_the_diff() {
    let src = module_code("runtime/proxy");
    // 分子侧（配置变了）。
    let switched = method_body(&src, "    pub(super) async fn switch_mode_locked(");
    assert!(
        switched.contains("self.push_pending_changes();"),
        "分子侧（落盘/切节点）必须推 —— 否则改完配置条根本不出现"
    );
    // 分母侧（运行核换了）：start 成功终态 / stop 拆除终态。
    let started = method_body(&src, "    async fn start_guarded_with_attribution(");
    assert!(
        started.contains("self.push_pending_changes_under_publication(publication);"),
        "起核就绪腿必须推 —— 否则「立即应用」引发的重启落地后没人告诉 UI 差集已清，条停在「立即应用」"
    );
    let stopped = method_body(&src, "    async fn stop_inner_attributed(");
    assert!(
        stopped.contains("self.push_pending_changes();"),
        "停核腿必须推 —— 重启内嵌的这次停核不经命令层，只靠前端 proxyStopped 的 pull 是漏的一半"
    );
}

/// 快捷入口能否不开 App 直接连：`quick-connect.json` 的摘要对不对得上 `config.json`。
fn quick_connect_reusable(rt: &ProxyRuntime) -> bool {
    let saved = std::fs::read(rt.config.path()).unwrap();
    rt.update_quick_connect(&saved, &rt.pending_changes())
        .unwrap();
    quick_connect_state(rt)
        .get("configDigest")
        .is_some_and(|digest| *digest == polaris_updater::sha256_hex(&saved))
}

fn quick_connect_state(rt: &ProxyRuntime) -> Value {
    let path = rt
        .config
        .join(super::super::quick_connect::QUICK_CONNECT_FILE);
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// 这些名字在 Swift 里对不上不会报错，只会让 iOS 的小组件永远要求打开 App。
#[test]
fn ios_quick_start_reads_what_quick_connect_writes() {
    let swift = include_str!("../../../../../crates/ios-services/ios/Sources/VpnEvidence.swift");
    for name in [
        super::super::quick_connect::QUICK_CONNECT_FILE,
        "config.json",
    ] {
        assert!(swift.contains(&format!("read(\"{name}\")")), "{name}");
    }
    assert!(swift.contains("applied?[\"configDigest\"]"));
    assert!(swift.contains(&format!(
        "appendingPathComponent(\"{}\")",
        super::super::quick_connect::APPLIED_CONFIG_FILE
    )));
}

/// 一份订阅刷新 `used` 次之后的样子：只有时间和用量在变。
fn quick_connect_subscription(used: u64) -> Value {
    serde_json::json!([{
        "id": "sub", "name": "Sub", "url": "https://example.com/sub",
        "lastUpdated": format!("2026-12-17T00:00:{used:02}Z"),
        "userInfo": {"download": used, "total": 100}
    }])
}

fn quick_connect_confirmed(rt: &ProxyRuntime) -> Value {
    let mut config = two_node_config(7891, "node-a");
    config["proxyMode"] = "smart".into();
    config["subscriptions"] = quick_connect_subscription(0);
    config["servers"][0]["subscriptionId"] = "sub".into();
    rt.config.save_full(&config).unwrap();
    let applied = rt.config.load_full().unwrap();
    mark_running_with_snapshot(rt, &applied);
    *rt.startup_snapshot.write().unwrap() = Some(applied.clone());
    rt.selector_reconcile.mark_calibrated(rt.gate.generation());
    applied
}

fn quick_connect_stop(rt: &ProxyRuntime) {
    *rt.startup_snapshot.write().unwrap() = None;
    *rt.switch_snapshot.write().unwrap() = None;
    rt.status.write().unwrap().running = false;
}

#[test]
fn mobile_quick_controls_follow_saves_and_ready_without_a_desktop_emitter() {
    for platform in [Platform::Android, Platform::Ios] {
        let (rt, _dir) = test_runtime_on(platform);
        assert!(rt.error_emitter.get().is_none());
        rt.config
            .save_full(&two_node_config(7891, "node-a"))
            .unwrap();
        rt.push_pending_changes();
        assert_eq!(quick_connect_state(&rt)["node"], "Node A");
        rt.config
            .save_full(&two_node_config(7891, "node-b"))
            .unwrap();
        let publication = rt.gate.lock_generation_publication();
        rt.push_pending_changes_under_publication(&publication);
        let controls = quick_connect_state(&rt);
        assert_eq!(controls["node"], "Node B");
        assert!(controls.get("configDigest").is_none());
    }
}

#[test]
fn quick_connect_reuses_only_a_config_the_core_confirmed() {
    let (rt, _dir) = test_runtime();
    rt.config
        .save_full(&two_node_config(7891, "node-a"))
        .unwrap();
    assert!(!quick_connect_reusable(&rt), "没有起过核就没有可沿用的");
    assert_eq!(
        quick_connect_state(&rt)["node"],
        "Node A",
        "没连过也要显示选中的节点"
    );

    let applied = quick_connect_confirmed(&rt);
    assert!(quick_connect_reusable(&rt));
    let state = quick_connect_state(&rt);
    assert_eq!(
        (&state["node"], &state["proxyMode"], state.get("running")),
        (&"Node A".into(), &"smart".into(), None)
    );

    let mut edited = applied.clone();
    edited["selectedServerId"] = "node-b".into();
    edited["proxyMode"] = "global".into();
    rt.config.save_full(&edited).unwrap();
    assert!(!quick_connect_reusable(&rt), "改动还没应用");
    let state = quick_connect_state(&rt);
    assert_eq!(
        (&state["node"], &state["proxyMode"], &state["running"]),
        (
            &"Node B".into(),
            &"global".into(),
            &serde_json::json!({"node": "Node A", "proxyMode": "smart"})
        )
    );
    edited["selectedServerId"] = "__direct__".into();
    rt.config.save_full(&edited).unwrap();
    assert!(!quick_connect_reusable(&rt));
    let state = quick_connect_state(&rt);
    assert_eq!(
        (state.get("node"), &state["exit"]),
        (None, &"direct".into())
    );
    edited["servers"] = serde_json::json!([]);
    rt.config.save_full(&edited).unwrap();
    assert!(!quick_connect_reusable(&rt));
    assert_eq!(
        quick_connect_state(&rt).get("exit"),
        None,
        "没有节点就什么都不显示"
    );
    rt.config.save_full(&applied).unwrap();
    assert!(quick_connect_reusable(&rt));

    // 新的一轮起核：selector 读回之前，核里可能是缓存的旧选择，上一轮的配置也不能再拿来比。
    rt.status.write().unwrap().main_generation = rt.gate.bump_generation();
    assert!(!quick_connect_reusable(&rt));
    quick_connect_stop(&rt);
    assert!(!quick_connect_reusable(&rt));
}

/// 停核先认领新世代、最后才清快照，中间任何一次推送都不能让这次连接变得不可沿用。
#[test]
fn quick_connect_survives_a_push_in_the_middle_of_a_stop() {
    let (rt, _dir) = test_runtime();
    quick_connect_confirmed(&rt);
    assert!(quick_connect_reusable(&rt));
    rt.gate.bump_generation();
    assert!(quick_connect_reusable(&rt));
    quick_connect_stop(&rt);
    assert!(quick_connect_reusable(&rt));
}

/// 连过 A 又激活了 B，App 没等到确认就没了，再改回 A：扩展手里已是 B 的内核配置，不能说 A 可沿用。
#[test]
fn quick_connect_is_not_reusable_once_the_extension_dropped_the_record() {
    for stopped in [false, true] {
        let (rt, _dir) = test_runtime();
        quick_connect_confirmed(&rt);
        assert!(quick_connect_reusable(&rt));
        rt.gate.bump_generation();
        if stopped {
            quick_connect_stop(&rt);
        }
        std::fs::remove_file(
            rt.config
                .join(super::super::quick_connect::APPLIED_CONFIG_FILE),
        )
        .unwrap();
        assert!(!quick_connect_reusable(&rt));
    }
}

#[test]
fn quick_connect_after_stop_ignores_edits_that_keep_the_connection() {
    let (rt, _dir) = test_runtime();
    let applied = quick_connect_confirmed(&rt);
    assert!(quick_connect_reusable(&rt));
    quick_connect_stop(&rt);
    let save = |pointer: &str, value: Value| {
        let mut config = applied.clone();
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        config.pointer_mut(parent).unwrap()[key] = value;
        rt.config.save_full(&config).unwrap();
        quick_connect_reusable(&rt)
    };
    for (pointer, value) in [
        ("/uiTheme", "dark".into()),
        ("/language", "ru".into()),
        ("/subscriptions", quick_connect_subscription(1)),
        ("/servers/0/updatedAt", "2026-12-17T00:00:00Z".into()),
    ] {
        assert_ne!(
            applied.pointer(pointer),
            Some(&value),
            "{pointer} 得真的改了"
        );
        assert!(save(pointer, value), "{pointer} 不影响连接，仍应直接连");
    }
    let rule = serde_json::json!([{
        "id": "rule", "type": "domain", "values": ["a.example"], "action": "direct",
        "enabled": true, "effects": {"route": {"enabled": true, "action": "direct"}}
    }]);
    for (pointer, value) in [
        ("/selectedServerId", "node-b".into()),
        ("/servers/0/port", 18009.into()),
        ("/proxyMode", "global".into()),
        ("/trafficRules", rule),
        ("/dnsConfig/enableFakeIp", false.into()),
    ] {
        assert_ne!(
            applied.pointer(pointer),
            Some(&value),
            "{pointer} 得真的改了"
        );
        assert!(!save(pointer, value), "{pointer} 影响连接，要打开 App");
        assert!(save("/uiTheme", "light".into()), "改回来就又能直接连");
    }
    std::fs::write(
        rt.config
            .join(super::super::quick_connect::APPLIED_CONFIG_FILE),
        "{",
    )
    .unwrap();
    assert!(!save("/uiTheme", "dark".into()), "比不了就打开 App");
}

/// 预告（`classify_staged`）与实际（`switch_mode`）**同源**：同一份候选配置，两者结论必须一致。
///
/// 变异对照：让 `classify_staged` 自己再判一次（哪怕只重写「逐字节全等」那一条）→ 本条转红。
/// 这道门守的是「预告说不重启、实际断了流」——真机上最难归因的一类。
#[tokio::test]
async fn classify_staged_agrees_with_the_leg_switch_mode_actually_takes() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7891, "node-a");
    mark_running_with_snapshot(&rt, &cfg);

    // ① 逐字节全等 → noOp、不需重启。
    let same = rt.classify_staged(&cfg);
    assert_eq!(same.decision, "noOp");
    assert!(!same.restart_required);

    // ② 本性可热切（换选中节点），但“保存”不得改运行核，因此仍要标为待应用。
    let hot = rt.classify_staged(&two_node_config(7891, "node-b"));
    assert_eq!(hot.decision, "hotSwitch");
    assert!(
        hot.pending_apply && !hot.restart_required,
        "daily HOT debt is distinct from a structural restart boundary"
    );

    // The frontend fills effective TUN defaults before returning the document.
    // A log-only edit still needs Core planning, with no local restart reason.
    // TUN settings only count while TUN takes over, so this step runs on a TUN baseline.
    let mut tun_cfg = cfg.clone();
    tun_cfg["proxyModeType"] = serde_json::json!("tun");
    mark_running_with_snapshot(&rt, &tun_cfg);
    rt.runtime_binding_state.lock().unwrap().plan.covered_roots =
        crate::runtime::route_binding::automatic_runtime_binding_root_ids(
            &serde_json::from_value(tun_cfg.clone()).unwrap(),
        );
    let mut log_edit = tun_cfg.clone();
    crate::commands::config::apply_frontend_view(&mut log_edit);
    assert_ne!(log_edit.get("tunConfig"), tun_cfg.get("tunConfig"));
    log_edit["logLevel"] = serde_json::json!("debug");
    let preview = rt.classify_staged(&log_edit);
    assert_eq!(preview.decision, "defer");
    assert!(preview.pending_apply && !preview.restart_required);
    log_edit["tunConfig"]["mtu"] = serde_json::json!(1400);
    assert!(rt.classify_staged(&log_edit).restart_required);
    rt.runtime_binding_state.lock().unwrap().plan = Default::default();
    mark_running_with_snapshot(&rt, &cfg);

    // ③ norm 内字段（端口）变 → restart、需重启。随后真跑一次 switch_mode 验证结论一致。
    let structural = two_node_config(7899, "node-a");
    let predicted = rt.classify_staged(&structural);
    assert_eq!(predicted.decision, "restart");
    assert!(predicted.restart_required);
    assert_eq!(
        rt.switch_mode(structural).await,
        SwitchOutcome::Pending,
        "预告说明结构边界，但没有用户确认仍不得重启"
    );

    // ④ 核未运行 → 落盘不触发任何核动作 ⇒ 不存在「需重启才生效」。
    *rt.status.write().unwrap() = ProxyStatus::default();
    let stopped = rt.classify_staged(&two_node_config(7999, "node-a"));
    assert_eq!(stopped.decision, "noOp");
    assert!(!stopped.restart_required);
}

/// `classify_staged` 恒以 `defer_restart=false` 判：它回答「这批改动**本性上**要不要重启」，
/// 而不是「我打算不打算现在重启」。
///
/// 变异对照：把 `classify_switch(candidate, false)` 改成 `true` → 本条转红（预告变成 `defer`，
/// 用户看到的是「不用重启」，而它其实还没进核）。
#[tokio::test]
async fn classify_staged_never_predicts_its_own_deferral() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7891, "node-a");
    mark_running_with_snapshot(&rt, &cfg);
    let c = rt.classify_staged(&two_node_config(7899, "node-a"));
    assert_eq!(
        c.decision, "restart",
        "本性上需重启的改动不得被预告成 defer"
    );
}

/// 腿 3-NoOp：只改 norm **排除**的纯偏好字段（language）+ 节点未变 → 零热切零重启。
/// 这是 norm 排除清单真正的价值：切个语言不该断流。
#[tokio::test]
async fn switch_mode_norm_excluded_field_change_is_noop() {
    let (rt, _dir) = test_runtime();
    let mut cfg = two_node_config(7891, "node-a");
    cfg.as_object_mut()
        .unwrap()
        .insert("language".into(), serde_json::json!("zh-CN"));
    mark_running_with_snapshot(&rt, &cfg);

    let mut next = cfg.clone();
    next.as_object_mut()
        .unwrap()
        .insert("language".into(), serde_json::json!("en-US"));

    assert_eq!(
        rt.switch_mode(next).await,
        SwitchOutcome::NoOp,
        "language 在 norm 排除清单内 + 节点未变 → NoOp，不得重启"
    );
    assert!(!rt.gate.pending().restart_pending, "NoOp 腿绝不能排程重启");
}

#[tokio::test]
async fn ios_ignores_unavailable_process_rules_without_losing_the_saved_policy() {
    let (rt, _dir) = test_runtime_on(Platform::Ios);
    let direct = polaris_config_engine::user_config::dns_constants::DIRECT_SERVER_ID;
    let mut running = two_node_config(7891, direct);
    running["proxyMode"] = "smart".into();
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    mark_running_with_snapshot(&rt, &running);
    *rt.startup_snapshot.write().unwrap() = Some(running.clone());

    let mut saved = running.clone();
    saved["trafficRules"] = serde_json::json!([{
        "id":"process", "enabled":true, "type":"processName", "values":["example"],
        "action":"proxy", "targetServerId":"node-b"
    }]);
    saved["routeRuleOrder"] = serde_json::json!(["process"]);
    rt.config.save_full(&saved).unwrap();
    let saved = rt.config.current().unwrap();
    assert!(!rt.pending_changes().pending_apply);
    assert_eq!(rt.classify_staged(&saved).decision, "noOp");
    assert_eq!(rt.switch_mode(saved.clone()).await, SwitchOutcome::NoOp);
    assert_eq!(
        rt.config.current().unwrap()["trafficRules"],
        saved["trafficRules"]
    );
    assert_eq!(
        rt.current_config_snapshot().unwrap()["trafficRules"],
        saved["trafficRules"]
    );

    let mut candidate = saved;
    candidate["trafficRules"][0]["targetServerId"] = "invalid-vision".into();
    candidate["trafficRules"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id":"domain", "enabled":true, "type":"domain", "values":["example.org"],
            "action":"proxy", "targetServerId":"node-b"
        }));
    candidate["servers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id":"invalid-vision", "name":"Invalid Vision", "protocol":"vless",
            "flow":"xtls-rprx-vision", "network":"ws"
        }));
    let mut deps = rt.generate_deps(9090, 0, 0, None, &[], &candidate);
    deps.platform = "ios".into();
    let typed: UserConfig = serde_json::from_value(candidate).unwrap();
    let generated =
        polaris_config_engine::builder::generate_sing_box_config(&typed, &BTreeMap::new(), &deps)
            .unwrap();
    let snapshot = ProxyRuntime::build_switch_snapshot(&typed, &generated, &deps);
    assert_eq!(snapshot.rule_target["custom:domain"].member_tag, "Node B");
    assert!(!snapshot.rule_target.contains_key("custom:process"));
}

/// A new unreferenced node requires graph attestation; missing baseline stays pending.
#[tokio::test]
async fn switch_mode_added_unreferenced_node_without_baseline_stays_pending() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7891, "node-a");
    mark_running_with_snapshot(&rt, &cfg);

    // 纯新增一个没人引用的节点，选中节点不变。
    let mut next = cfg.clone();
    next["servers"]
        .as_array_mut()
        .unwrap()
        .push(ss_node("node-c", "Node C", 18003));

    assert_eq!(
        rt.switch_mode(next).await,
        SwitchOutcome::Pending,
        "graph mutation without a runtime baseline cannot be attested"
    );
    assert!(
        !rt.gate.pending().restart_pending,
        "unconfirmed graph change cannot schedule restart"
    );
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert_eq!(rt.current_config_snapshot().unwrap(), cfg);
}

/// An unconfirmed graph transaction updates the native pending reader and wakes Apply waiters.
/// Added nodes remain relative to startup; existing unchanged nodes are not modified.
#[tokio::test]
async fn switch_mode_push_pending_changes_added_only() {
    let (rt, _dir) = test_runtime();
    // 起核差集基准（分母）：仅 node-a/node-b。落盘 + 装热切换快照 + startup_snapshot（pending_changes 的分母）。
    let cfg = two_node_config(7891, "node-a");
    rt.config.save_full(&cfg).expect("落盘基准配置");
    *rt.startup_snapshot.write().unwrap() = Some(cfg.clone());
    mark_running_with_snapshot(&rt, &cfg);

    // 纯新增未引用节点 node-c（差集分子）；落盘使 pending_changes 读的 config.current() 反映之。
    let mut next = cfg.clone();
    next["servers"]
        .as_array_mut()
        .unwrap()
        .push(ss_node("node-c", "Node C", 18003));
    rt.config.save_full(&next).expect("落盘新增节点");

    let publication = rt.slint_pending_publication();
    let apply_events = rt.runtime_apply_events.subscribe();
    assert_eq!(
        rt.switch_mode(next).await,
        SwitchOutcome::Pending,
        "missing runtime baseline must publish pending changes without claiming application"
    );

    assert!(!rt.gate.pending().restart_pending);
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert_eq!(rt.current_config_snapshot().unwrap(), cfg);
    assert_eq!(
        rt.slint_pending_publication(),
        publication + 1,
        "unconfirmed transaction advances the native publication once"
    );
    assert!(apply_events.has_changed().unwrap());
    let pending = rt.slint_pending_changes();
    assert_eq!(
        pending.added,
        vec!["node-c".to_string()],
        "added = 相对起核快照的新增未引用节点"
    );
    assert!(
        pending.modified.is_empty(),
        "node-a/node-b 一字未改 → 不该进 modified（进了说明判据把「存活」当成了「改过」）"
    );
    assert!(pending.removed.is_empty(), "本次没删节点");
}

/// The legacy auto-apply preference cannot authorize an implicit restart.
#[tokio::test]
async fn switch_mode_restart_on_node_change_does_not_authorize_restart() {
    let (rt, _dir) = test_runtime();
    let mut cfg = two_node_config(7891, "node-a");
    cfg.as_object_mut()
        .unwrap()
        .insert("restartOnNodeChange".into(), serde_json::json!(true));
    mark_running_with_snapshot(&rt, &cfg);

    let mut next = cfg.clone();
    next["servers"]
        .as_array_mut()
        .unwrap()
        .push(ss_node("node-c", "Node C", 18003));

    assert_eq!(
        rt.switch_mode(next).await,
        SwitchOutcome::Pending,
        "legacy auto-apply preference cannot authorize implicit restart"
    );
    assert!(rt.pending_force_restart.read().unwrap().is_none());
}

/// 无热切换基准快照（核在跑但快照缺失）→ 保守走重启，绝不静默吞。
#[tokio::test]
async fn switch_mode_without_snapshot_stays_unconfirmed_pending() {
    let (rt, _dir) = test_runtime();
    let cfg = two_node_config(7891, "node-a");
    mark_running(&rt);
    *rt.current_config.write().unwrap() = Some(cfg);
    // 不装 switch_snapshot。
    assert_eq!(
        rt.switch_mode(two_node_config(7891, "node-b")).await,
        SwitchOutcome::Pending,
        "missing baseline is unconfirmed/pending, never restart permission"
    );
    assert!(rt.pending_force_restart.read().unwrap().is_none());
}

/// Legacy Full queues refresh on NoOp; explicitly confirmed queues retain their exact snapshot.
/// Both retain the original queue identity.
#[tokio::test]
async fn non_restart_leg_refreshes_legacy_queue_but_preserves_confirmed_snapshot_and_id() {
    for confirmed in [false, true] {
        let (rt, _dir) = test_runtime();
        let mut cfg = two_node_config(7891, "node-a");
        cfg["language"] = serde_json::json!("zh-CN");
        mark_running_with_snapshot(&rt, &cfg);
        let source = if confirmed {
            ForceRestartSource::Confirmed {
                intent_generation: rt.selector_reconcile.intent_generation(),
                saved_revision: rt.config.saved_revision(),
            }
        } else {
            ForceRestartSource::Full
        };
        *rt.pending_force_restart.write().unwrap() = Some((42, cfg.clone(), source));
        let mut next = cfg.clone();
        next["language"] = serde_json::json!("en-US");
        assert_eq!(rt.switch_mode(next.clone()).await, SwitchOutcome::NoOp);
        let pending = rt.pending_force_restart.read().unwrap().clone().unwrap();
        assert_eq!(pending.0, 42);
        assert_eq!(pending.2, source);
        assert_eq!(
            pending.1,
            if confirmed { cfg } else { next },
            "a user-confirmed snapshot must never absorb a later edit"
        );
    }
}

/// An unconfirmed graph transaction cannot replace or discard an existing restart snapshot.
#[tokio::test]
async fn unconfirmed_graph_change_preserves_existing_force_snapshot() {
    for old_source in [
        ForceRestartSource::Confirmed {
            intent_generation: 0,
            saved_revision: 0,
        },
        ForceRestartSource::Full,
        ForceRestartSource::Selected {
            intent_generation: 7,
        },
    ] {
        let (rt, _dir) = test_runtime();
        let cfg = two_node_config(7891, "node-a");
        mark_running_with_snapshot(&rt, &cfg);
        *rt.pending_force_restart.write().unwrap() = Some((42, cfg, old_source));
        rt.gate.set_force_restart(42);
        let next = two_node_config(7899, "node-a");
        rt.config.save_full(&next).unwrap();

        assert_eq!(rt.switch_mode(next).await, SwitchOutcome::Pending);
        assert_eq!(
            rt.pending_force_restart
                .read()
                .unwrap()
                .as_ref()
                .map(|entry| entry.0),
            Some(42)
        );
        assert_eq!(rt.gate.pending().force_restart_id, Some(42));
        assert_eq!(rt.config.current().unwrap()["mixedPort"], 7899);
        rt.gate.bump_generation(); // Synthetic running core must not execute the scheduled timer.
    }
}

// ── apply_pending 真实状态（此前硬编码 "applied" → UI 误报成功）──

#[tokio::test]
async fn apply_pending_skipped_when_core_not_running() {
    // 核未运行 → skipped（下次 start 从磁盘纳入），绝不谎报 applied。
    let (rt, _dir) = test_runtime();
    assert_eq!(rt.apply_pending().await, "skipped");
}

#[cfg(windows)]
fn assert_unbound_windows_tailscale_delete_is_pending(
    rt: &ProxyRuntime,
    server_id: &str,
    state: &std::path::Path,
) {
    assert!(
        !state
            .parent()
            .unwrap()
            .join(".polaris-directory-domain")
            .exists(),
        "this fixture must remain outside the Windows directory retirement domain"
    );
    assert_eq!(std::fs::read(state.join("sentinel")).unwrap(), b"keep");
    let journal: Value = serde_json::from_slice(
        &std::fs::read(rt.config.dir().join("pending-config-deletions.json")).unwrap(),
    )
    .unwrap();
    let entries: Vec<crate::runtime::config::DeferredConfigDeletion> =
        serde_json::from_value(journal["entries"].clone()).unwrap();
    assert!(
        matches!(
            entries.as_slice(),
            [crate::runtime::config::DeferredConfigDeletion::TailscaleState { server_id: pending }]
                if pending == server_id
        ),
        "an unbound Windows deletion must remain pending without inventing an intent"
    );
}

#[tokio::test]
async fn apply_pending_while_stopped_consumes_deferred_delete_side_effects() {
    let (rt, dir) = test_runtime();
    let mut current = rt.config.load_full().unwrap();
    current["servers"] = serde_json::json!([
        { "id": "ts-delete", "protocol": "tailscale" },
        {
            "id": "warp-delete",
            "protocol": "wireguard",
            "wireguardSettings": {
                "warpDevice": { "deviceId": "dev-delete", "token": "tok-delete" }
            }
        }
    ]);
    current["ruleResources"] = serde_json::json!([
        { "id": "resource-delete", "fileName": "resource-delete.srs" }
    ]);
    current["customAppPresets"] = serde_json::json!([{ "id": "app-delete", "name": "App" }]);
    rt.config.save_full(&current).unwrap();

    let resource = dir.join("rule-resource/resource-delete.srs");
    std::fs::create_dir_all(resource.parent().unwrap()).unwrap();
    std::fs::write(&resource, b"SRS").unwrap();
    let ts_state = rt.mesh.tailscale_state_dir("ts-delete").unwrap();
    std::fs::create_dir_all(&ts_state).unwrap();
    std::fs::write(ts_state.join("sentinel"), b"keep").unwrap();
    let icon_dir = crate::icon_cache::icons_dir(&dir);
    crate::icon_cache::write_icon(&icon_dir, "app-delete", "png", b"PNG").unwrap();

    let mut incoming = current.clone();
    incoming["servers"] = serde_json::json!([]);
    incoming["ruleResources"] = serde_json::json!([]);
    incoming["customAppPresets"] = serde_json::json!([]);
    rt.config
        .save_full_deferred_cleanup(&current, &incoming)
        .unwrap();
    assert!(resource.exists() && ts_state.exists() && icon_dir.join("app-delete.png").exists());

    assert_eq!(rt.apply_pending().await, "skipped");
    assert!(!resource.exists(), "Apply 才删除规则资源文件");
    #[cfg(not(windows))]
    assert!(!ts_state.exists(), "Apply 才清 Tailscale state");
    #[cfg(windows)]
    {
        // A manually created directory has no Windows retirement-domain proof.
        // Ordinary cleanup may proceed, but retries must retain this TS state.
        assert_unbound_windows_tailscale_delete_is_pending(&rt, "ts-delete", &ts_state);
        assert_eq!(rt.apply_pending().await, "skipped");
        assert_unbound_windows_tailscale_delete_is_pending(&rt, "ts-delete", &ts_state);
    }
    assert!(
        !icon_dir.join("app-delete.png").exists(),
        "Apply 才驱逐应用图标"
    );
    let warp_queue: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(rt.mesh.warp_queue_path()).expect("WARP 注销须可靠入队"),
    )
    .unwrap();
    assert_eq!(warp_queue[0]["deviceId"], serde_json::json!("dev-delete"));
    assert_eq!(warp_queue[0]["token"], serde_json::json!("tok-delete"));
}

#[tokio::test]
async fn apply_pending_without_runtime_baseline_is_unconfirmed_and_never_restarts() {
    let (rt, _dir) = test_runtime();
    mark_running(&rt);
    assert_eq!(rt.apply_pending().await, "unconfirmed");
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert!(rt.gate.pending().force_restart_id.is_none());
}

#[tokio::test]
async fn diff_is_empty_after_the_restart_that_apply_pending_scheduled_lands() {
    let (rt, _dir) = test_runtime();
    let base = two_node_config(7891, "node-a");
    rt.config.save_full(&base).expect("落盘");
    install_startup_snapshot(&rt, &base);
    *rt.current_config.write().unwrap() = Some(base.clone());
    mark_running(&rt);

    // 条上「配置变更待应用」的两条来源各摆一个：①「保存不重启」的欠账 ② 一个尚未进核的新节点。
    rt.restart_deferred.store(true, Ordering::SeqCst);
    let mut next = base.clone();
    next["mixedPort"] = serde_json::json!(7892);
    next["servers"]
        .as_array_mut()
        .unwrap()
        .push(ss_node("node-c", "Node C", 18003));
    rt.config.save_full(&next).expect("落盘");

    let before = rt.pending_changes();
    assert_eq!(
        before.added,
        vec!["node-c".to_string()],
        "正向对照：apply 之前差集必须真的非空"
    );
    assert!(before.restart_deferred, "正向对照：欠账必须真的在");

    // User explicitly confirms the exact saved candidate.
    assert_eq!(rt.apply_confirmed_for_test().await.0, "applied");
    let id = rt
        .gate
        .pending()
        .force_restart_id
        .expect("applied 必须在 gate 里记下 force id");
    assert!(matches!(
        rt.pending_force_restart.read().unwrap().as_ref().unwrap().2,
        ForceRestartSource::Confirmed { .. }
    ));

    // 走真实去抖判定与严格认领；只替代会启动真实进程的 stop/start 半边。
    let scheduled_generation = rt.gate.generation();
    let (tx, rx) = tokio::sync::oneshot::channel();
    rt.debounced
        .schedule_with_ticket(true, move |outcome, ticket| {
            let _ = tx.send((outcome, ticket));
        });
    let (outcome, ticket) = rx.await.unwrap();
    assert!(matches!(
        outcome,
        polaris_switch_engine::DebouncedOutcome::Proceed(Some(force_id)) if force_id == id
    ));
    let (landed, _claimed_generation, _legacy_lease) = rt
        .claim_debounced_restart(Some(id), scheduled_generation, ticket)
        .unwrap()
        .expect("去抖回调必须按同一 id/世代认领 Apply 配置");
    install_startup_snapshot(&rt, &landed);
    *rt.current_config.write().unwrap() = Some(landed);
    rt.restart_deferred.store(false, Ordering::SeqCst);
    rt.finish_lifecycle(LifecycleKind::Restart);

    assert_eq!(
        rt.pending_changes(),
        PendingChangesSummary {
            added: vec![],
            modified: vec![],
            removed: vec![],
            restart_deferred: false,
            pending_apply: false,
            saved_settings_revert_token: None,
            saved_settings_revert_busy: false,
            config_changes: vec![],
            native_retirements: vec![],
        },
        "重启落地后差集必须为空 —— 非空 = 条上继续挂「立即应用」，用户再点也清不掉"
    );
}

#[tokio::test]
async fn timer_cannot_restart_a_confirmed_config_after_an_equal_later_save() {
    let (rt, _dir) = test_runtime();
    let running = two_node_config(7891, "node-a");
    mark_running_with_snapshot(&rt, &running);
    let mut desired = running.clone();
    desired["mixedPort"] = serde_json::json!(7892);
    rt.config.save_full(&desired).unwrap();
    let desired = rt.config.current().unwrap();
    let generation = rt.gate.generation();
    let intent = rt.selector_reconcile.intent_generation();

    let (status, id) = rt.apply_confirmed_for_test().await;
    assert_eq!(status, "applied");
    let id = id.unwrap();
    rt.config.save_full(&running).unwrap();
    rt.config.save_full(&desired).unwrap();
    assert_eq!(rt.config.current().unwrap(), desired);
    assert_eq!(rt.selector_reconcile.intent_generation(), intent);

    let (tx, rx) = tokio::sync::oneshot::channel();
    rt.debounced
        .schedule_with_ticket(true, move |outcome, ticket| {
            let _ = tx.send((outcome, ticket));
        });
    let (_, ticket) = rx.await.unwrap();
    assert!(rt
        .claim_debounced_restart(Some(id), generation, ticket)
        .unwrap()
        .is_none());
    assert_eq!(rt.gate.generation(), generation);
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert!(rt.gate.pending().force_restart_id.is_none());
    assert_eq!(rt.current_config_snapshot().as_ref(), Some(&running));
}

/// H-1 顺序门（上游 ProxyManager.ts:1731 注释）：**depth>0 必须先于句柄判空**。
/// 顺序颠倒 → restart 的 stop→start 空窗内（句柄暂空、depth>0）本次强制重启被静默丢弃，
/// 用户重试遇 304 → 不再触发 force-restart → 死循环。
#[tokio::test]
async fn apply_pending_busy_is_conflict_without_queuing_restart() {
    let (rt, _dir) = test_runtime();
    rt.gate.begin();
    assert!(!rt.core_running());
    assert_eq!(rt.apply_pending().await, "conflict");
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert!(rt.gate.pending().force_restart_id.is_none());
    assert!(!rt.gate.pending().restart_pending);
}

#[tokio::test]
async fn timer_with_old_force_id_cannot_consume_a_new_apply_snapshot() {
    let (rt, _dir) = test_runtime();
    rt.config
        .save_full(&two_node_config(7890, "node-a"))
        .unwrap();
    let generation = rt.gate.generation();
    let original = serde_json::json!({"selectedServerId": "node-a"});
    *rt.pending_force_restart.write().unwrap() = Some((
        7,
        original,
        ForceRestartSource::Confirmed {
            intent_generation: rt.selector_reconcile.intent_generation(),
            saved_revision: rt.config.saved_revision(),
        },
    ));
    rt.gate.set_force_restart(7);
    let (tx, rx) = tokio::sync::oneshot::channel();
    rt.debounced
        .schedule_with_ticket(true, move |outcome, ticket| {
            let _ = tx.send((outcome, ticket));
        });
    let (outcome, ticket) = rx.await.unwrap();
    assert!(matches!(
        outcome,
        polaris_switch_engine::DebouncedOutcome::Proceed(Some(7))
    ));

    let next = serde_json::json!({"selectedServerId": "node-b", "logLevel": "debug"});
    {
        let mut pending = rt.pending_force_restart.write().unwrap();
        *pending = Some((
            8,
            next.clone(),
            ForceRestartSource::Confirmed {
                intent_generation: rt.selector_reconcile.intent_generation(),
                saved_revision: rt.config.saved_revision(),
            },
        ));
        rt.gate.set_force_restart(8);
    }
    assert!(rt
        .claim_debounced_restart(Some(7), generation, ticket)
        .unwrap()
        .is_none());
    assert_eq!(
        rt.gate.generation(),
        generation,
        "obsolete timer did not stop the core"
    );
    assert_eq!(
        rt.pending_force_restart.read().unwrap().as_ref().unwrap().1,
        next
    );
    assert_eq!(rt.gate.pending().force_restart_id, Some(8));
}

/// **本任务的核心 gate**：切节点 → 核进程 PID 不变（= 热切换真的生效，不是重启）。
///
/// 全程走**生产入口** `ProxyRuntime::switch_mode`（不是直接调 `decide`/`SwitchExecutor`）——
/// §K7.1：门必须开在唯一的生产路径上，两扇门之间的缝正是 bug 的藏身处。
///
/// 安全硬约束：`proxyModeType: manual` + 仅 127.0.0.1 混合入站 + 节点地址指向本地死端口
///   → 不接管系统网络、无 TUN、无系统代理、零外部流量。**绝不可改成 tun/systemProxy**。
#[tokio::test(flavor = "multi_thread")]
#[ignore = "真机验证：需 POLARIS_SINGBOX_PATH 指向真实 sing-box；非 CI 门"]
async fn real_core_hot_switch_keeps_pid() {
    let _real_core_guard = lock_real_core_tests().await;
    let (rt, dir, _core, _cleanup) = real_core_runtime();
    crate::logging::init(&dir);
    let mixed = free_port();
    // 两个节点各指到我们自己的本地监听器（127.0.0.1，随机空闲口）→ ③b 直接观测核拨了谁。
    let (pa, hits_a) = counting_listener().await;
    let (pb, hits_b) = counting_listener().await;
    println!("[①] 节点监听器：Node A=127.0.0.1:{pa}, Node B=127.0.0.1:{pb}");

    // ── ① 起核（两节点，选中 Node A）────────────────────────────────────────
    // 生产时序：save_full 落盘 → broadcast_config_changed → switch_mode。测试逐条照做，
    // 否则去抖重启回落读磁盘时会拿到默认配置（restart 腿的载荷来自 config.current()）。
    // Opt in with an inert static bundle resolved by the production path.
    let dashboard = rt.config.dir().join("singbox-dashboard");
    std::fs::create_dir_all(&dashboard).unwrap();
    std::fs::write(
        dashboard.join("index.html"),
        "<!doctype html><title>controlled fixture</title>",
    )
    .unwrap();
    assert_eq!(
        super::super::core_binary::resolve_dashboard_serve_dir(rt.config.dir()),
        Some(dashboard.to_string_lossy().into_owned())
    );
    let mut cfg_a = two_node_config_ports(mixed, "node-a", pa, pb);
    cfg_a["singboxDashboard"] = true.into();
    rt.config.save_full(&cfg_a).expect("落盘应成功");
    let started = rt.start(cfg_a.clone()).await;
    // These are the actual bytes written by the production generator for this
    // isolated synthetic fixture, not a second serialization/reconstructed graph.
    // Existing controlled-test logs carry the lossless string; the runner stores
    // its original UTF-8 bytes and checks SHA before the normal start assertion.
    if let Ok(raw) = std::fs::read(rt.runtime_config_path()) {
        let record = serde_json::json!({
            "schema":"polaris-controlled-production-graph-v1",
            "processId":std::process::id(), "stage":"initial-start", "startSucceeded":started.is_ok(),
            "source":"actual-runtime-config-path", "dashboardEnabled":true,
            "dashboardPath":dashboard.to_string_lossy(), "bytes":raw.len(),
            "sha256":polaris_updater::sha256_hex(&raw),
            "configJson":String::from_utf8(raw).expect("generator emits UTF-8 JSON"),
            "publicationEligible":false,
        });
        println!("\nPOLARIS_DASHBOARD_OPT_IN_GRAPH {record}");
    }
    let st = started.expect("起核应成功");
    let pid1 = st.pid;
    println!(
        "[①] start → pid={pid1} mixedPort={} apiPort={}",
        st.mixed_port, st.clash_api_port
    );
    assert!(ps_alive(pid1), "[①] ps 必须能看到 pid={pid1}");
    assert!(
        rt.switch_snapshot.read().unwrap().is_some(),
        "[①] 起核就绪后必须留下热切换基准快照（否则一切变更退化为重启）"
    );
    let snap_tags = rt
        .switch_snapshot
        .read()
        .unwrap()
        .clone()
        .unwrap()
        .id_to_tag;
    println!("[①] 热切换基准 id→tag = {snap_tags:?}");

    // ── ② 切节点 → 热切换，PID 不变（**核心判据**）───────────────────────────
    let mut cfg_b = two_node_config_ports(mixed, "node-b", pa, pb);
    cfg_b["singboxDashboard"] = true.into();
    rt.config.save_full(&cfg_b).expect("落盘应成功");
    let out = rt.switch_mode(cfg_b.clone()).await;
    println!("[②] switch_mode（node-a → node-b）→ {out:?}");
    assert_eq!(
        out,
        SwitchOutcome::HotSwitched,
        "[②] 切节点必须走热切腿（实得 {out:?}）—— 这正是本任务要接的线"
    );
    let pid_after = rt.status().pid;
    assert_eq!(
        pid_after, pid1,
        "[②] 热切换后 PID 必须不变（{pid1} → {pid_after}）—— 变了就说明还是在重启整个核"
    );
    assert!(
        ps_alive(pid1),
        "[②] 原进程 pid={pid1} 必须仍在跑（ps 实证）"
    );
    println!("[②] ps -p {pid1} 仍存活 + PID 未变 → 热切换真的生效 ✓");

    // ── ③ SelectOutbound 真的经 gRPC 下发且被核接受 ──────────────────────────
    // 负向对照：核必须拒绝不存在的成员 tag。它会拒 ⇒ ② 里那次成功的 PUT 确实选中了真实成员，
    // 而不是「核照单全收、根本没校验」。没有这条，「PUT 返回 Ok」只能证明 RPC 通了。
    let client = SingBoxApiClient::connect(
        Endpoint::new("127.0.0.1", st.clash_api_port),
        FIXTURE_MANAGEMENT_SECRET,
    )
    .await
    .expect("[③] 管理 API gRPC 连接应成功");
    let bogus = client
        .select_outbound("proxy-selector", "no-such-member-xyz")
        .await;
    println!("[③] 负向对照 SelectOutbound(proxy-selector, no-such-member-xyz) → {bogus:?}");
    assert!(
        bogus.is_err(),
        "[③] 核必须拒绝不存在的成员 tag —— 它若照单全收，② 的 PUT 成功就不能证明真的切了"
    );
    let good = client.select_outbound("proxy-selector", "Node B").await;
    println!("[③] 正向 SelectOutbound(proxy-selector, Node B) → {good:?}");
    assert!(good.is_ok(), "[③] 真实成员 tag 的 PUT 必须成功");

    // ── ③b 决定性实证：热切换后**真实流量**改走 Node B（不是只让 RPC 返了个 Ok）──────
    // 前面几条只证明「PUT 被核接受」。要证明**路由真的变了**，就得看核实际拨了谁：
    // 两个节点各指向我们自己的本地监听器，谁被连上一目了然。
    // 不读日志——日志经全局 OnceLock logger 中转，多测试同进程时会绑到别人的目录（实测踩到）。
    client
        .select_outbound("proxy-selector", "Node B")
        .await
        .expect("[③b] 复位到 Node B（③ 的负向对照后需还原）");
    hits_a.store(0, Ordering::SeqCst);
    hits_b.store(0, Ordering::SeqCst);
    drive_traffic_through_proxy(mixed).await;
    let (a, b) = (hits_a.load(Ordering::SeqCst), hits_b.load(Ordering::SeqCst));
    println!("[③b] 热切换后打流量：Node A 监听器被连 {a} 次，Node B 监听器被连 {b} 次");
    assert!(
        b > 0,
        "[③b] 热切换后流量必须由 Node B 承载（B 被连 {b} 次）—— \
             PUT 返回了 Ok 但路由没切 = 假阳性，正是「兜底把失败伪装成成功」的形态"
    );
    assert_eq!(
        a, 0,
        "[③b] 切换后绝不该再有新连接落到 Node A（实得 {a} 次）"
    );
    println!("[③b] 核未重启（pid={pid1}）且流量已改走 Node B → 热切换真的改变了实际路由 ✓");

    // 显式节点命令的新路径：D 保存后只投影 selectedServerId 到 R，必须经真实
    // GroupsSnapshot 读回才回 HotSwitched，且新连接确实回到 A，PID 仍不变。
    rt.config.save_full(&cfg_a).expect("显式选 A 落盘");
    let intent = rt.register_selector_intent();
    let explicit = rt
        .switch_selected_server_if_current("node-a", intent)
        .await
        .expect("显式选择执行")
        .expect("本次选择未被接管");
    assert_eq!(
        explicit,
        SwitchOutcome::HotSwitched,
        "真核严格读回必须确认 A"
    );
    assert_eq!(rt.status().pid, pid1, "显式热切不应重启核");
    hits_a.store(0, Ordering::SeqCst);
    hits_b.store(0, Ordering::SeqCst);
    drive_traffic_through_proxy(mixed).await;
    assert!(
        hits_a.load(Ordering::SeqCst) > 0,
        "显式热切后真实流量须回到 A"
    );
    assert_eq!(hits_b.load(Ordering::SeqCst), 0, "旧出口 B 不得承接新连接");

    #[cfg(desktop)]
    {
        let generation = rt.core_generation();
        let dashboard_http = crate::runtime::http::HttpRuntime::new().unwrap();
        for enabled in [false, true] {
            let serving = hot_switch_fixture::apply_dashboard_toggle(
                &rt,
                dashboard_http.client(),
                st.clash_api_port,
                FIXTURE_MANAGEMENT_SECRET,
                enabled,
            )
            .await;
            assert_eq!(serving, enabled);
            assert_eq!(rt.status().pid, pid1);
            assert_eq!(rt.status().clash_api_port, st.clash_api_port);
            assert_eq!(rt.core_generation(), generation);
            hits_a.store(0, Ordering::SeqCst);
            drive_traffic_through_proxy(mixed).await;
            assert!(hits_a.load(Ordering::SeqCst) > 0);
            assert_eq!(hits_b.load(Ordering::SeqCst), 0);
        }
    }

    // Structural edit is deferred first. Only explicit confirmation may change PID.
    let mixed2 = free_port();
    let mut cfg_port = two_node_config_ports(mixed2, "node-b", pa, pb);
    cfg_port["singboxDashboard"] = false.into();
    rt.config.save_full(&cfg_port).expect("落盘应成功");
    let out = rt.switch_mode(cfg_port).await;
    println!("[④] switch_mode（改 mixedPort {mixed} → {mixed2}）→ {out:?}");
    assert_eq!(
        out,
        SwitchOutcome::Deferred,
        "[④] structural edit must wait for explicit restart permission"
    );
    assert_eq!(
        rt.current_config_snapshot().unwrap()["mixedPort"],
        mixed,
        "去抖等待期间运行态 R 仍须指向旧核端口"
    );
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert!(!rt.gate.pending().restart_pending);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        rt.status().pid,
        pid1,
        "no implicit restart during the decision window"
    );
    assert!(ps_alive(pid1));
    let (confirmed, id) = rt.apply_confirmed_for_test().await;
    assert_eq!(confirmed, "applied");
    let (queued_id, queued, source) = rt.pending_force_restart.read().unwrap().clone().unwrap();
    assert_eq!(Some(queued_id), id);
    assert_eq!(queued["mixedPort"], mixed2);
    assert!(matches!(source, ForceRestartSource::Confirmed { .. }));
    let pid2 = wait_pid_change(&rt, pid1, 20)
        .await
        .expect("[④] explicitly confirmed restart must produce a new PID within 20s");
    println!("[④] 重启完成：pid {pid1} → {pid2}");
    assert!(ps_alive(pid2), "[④] 新核必须在跑");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!ps_alive(pid1), "[④] 旧核 pid={pid1} 必须已退出（无孤儿）");
    assert_eq!(
        rt.status().mixed_port,
        mixed2,
        "[④] 重启后必须真的起在新端口上（否则重启是空转）"
    );
    assert_eq!(
        rt.current_config_snapshot().unwrap()["mixedPort"],
        mixed2,
        "timer must use the exact confirmed snapshot and commit R only after core readiness"
    );
    #[cfg(desktop)]
    assert!(!rt.verified_dashboard_endpoint().unwrap().enabled());
    println!("[④] 旧核已退、新核监听 {mixed2} → 重启路径完好 ✓");

    rt.stop().await.expect("停核应成功");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the paired real Core, uses only loopback management traffic"]
async fn real_core_staged_save_hot_applies_safe_graph_in_the_same_generation() {
    let _real_core_guard = lock_real_core_tests().await;
    let (rt, _dir, _core, _cleanup) = real_core_runtime();
    let mut config = two_node_config_ports(free_port(), "node-a", free_port(), free_port());
    config["singboxDashboard"] = false.into();
    rt.config.save_full(&config).unwrap();
    let before = rt.config.current().unwrap();
    let publication = rt.slint_pending_publication();
    let started = rt.start(before.clone()).await.expect("start paired Core");
    assert!(
        rt.slint_pending_publication() > publication && !rt.slint_pending_changes().pending_apply,
        "ready must publish an empty pending snapshot to the native reader"
    );
    let generation = rt.core_generation();
    let startup_intent = rt.selector_reconcile.intent_generation();
    let mut candidate = before.clone();
    candidate["logLevel"] = "debug".into();
    rt.config.save_full(&candidate).unwrap();
    let candidate = rt.config.current().unwrap();
    let owner = crate::runtime::proxy::runtime_config::StagedSaveOwner::capture(
        &rt,
        rt.config.saved_revision(),
    );
    assert_eq!(owner.intent, startup_intent);
    let receipt = rt
        .apply_staged_save_if_current(before, candidate.clone(), owner, true, |_| {})
        .await
        .expect("receipted mutation from the exact Save");
    assert_eq!(receipt.status, "hotApplied");
    assert_eq!(receipt.core_state, Some("committed"));
    assert_eq!(receipt.configuration_durable, Some(true));
    assert_eq!(receipt.runtime_generation, Some(generation));
    assert_eq!(rt.status().pid, started.pid);
    assert_eq!(rt.core_generation(), generation);
    assert_eq!(rt.current_config_snapshot(), Some(candidate.clone()));

    // The diagnostic must reflect this hot commit, not the startup file.
    let mut report = polaris_stats_engine::DiagnosticReportSource::default();
    report.runtime.proxy_running = true;
    rt.diagnostic_runtime(&mut report).await.unwrap();
    assert!(!report.app.core_version.is_empty());
    assert_eq!(report.runtime.generation, Some(generation));
    assert!(report.runtime.applied_revision.is_some_and(|n| n > 1));
    assert_eq!(report.runtime.last_apply.as_deref(), Some("hotApplied"));
    assert_eq!(report.singbox_config["log"]["level"], "debug");

    use crate::runtime::config::Decision;
    use crate::runtime::proxy::runtime_config::HotConfigEditOutcome;

    // Core plans a listener port change as a disruptive impact, not a
    // restart: it still needs the main window's confirmation and writes nothing.
    let (_, edit) = rt
        .config
        .prepare_config_edit(|next| {
            next["mixedPort"] = serde_json::json!(free_port());
            Decision::Write(())
        })
        .unwrap();
    let edit = edit.unwrap();
    assert!(matches!(
        rt.apply_hot_config_edit(&edit).await.unwrap(),
        HotConfigEditOutcome::NeedsManual(reasons)
            if !reasons.is_empty(),
    ));
    assert_eq!(rt.config.saved_revision(), edit.revision);
    assert_eq!(rt.config.current().unwrap(), candidate);
    assert!(!rt.pending_changes().pending_apply);

    // An unrelated unsaved renderer draft is no authority over this exact D.
    rt.config.set_staged_pending(true);
    let (_, edit) = rt
        .config
        .prepare_config_edit(|next| {
            next["logLevel"] = "warn".into();
            Decision::Write(())
        })
        .unwrap();
    let edit = edit.unwrap();
    let HotConfigEditOutcome::Saved {
        runtime_apply: Some(receipt),
        ..
    } = rt.apply_hot_config_edit(&edit).await.unwrap()
    else {
        panic!("isolated hot edit must save and return its Core receipt");
    };
    assert_eq!(receipt.status, "hotApplied");
    assert_eq!(receipt.core_state, Some("committed"));
    assert_eq!(receipt.configuration_durable, Some(true));
    assert_eq!(receipt.runtime_generation, Some(generation));
    assert_eq!(rt.status().pid, started.pid);
    assert_eq!(rt.config.current().unwrap(), edit.candidate);
    assert_eq!(rt.current_config_snapshot(), Some(edit.candidate));
    assert!(!rt.pending_changes().pending_apply);

    let (_, edit) = rt
        .config
        .prepare_config_edit(|next| {
            next["uiTheme"] = "dark".into();
            Decision::Write(())
        })
        .unwrap();
    let edit = edit.unwrap();
    assert_ne!(edit.candidate, edit.previous);
    let HotConfigEditOutcome::Saved {
        runtime_apply: Some(no_op),
        ..
    } = rt.apply_hot_config_edit(&edit).await.unwrap()
    else {
        panic!("NoOp Plan must prove the graph is already current");
    };
    assert_eq!(no_op.status, "hotApplied");
    assert_eq!(no_op.core_state, Some("unchanged"));
    assert_eq!(no_op.configuration_durable, Some(true));
    assert_eq!(no_op.runtime_generation, Some(generation));
    let groups = rt
        .management_api()
        .await
        .groups_snapshot()
        .await
        .expect("read paired Core selector");
    assert!(groups
        .iter()
        .any(|group| group.tag == PROXY_SELECTOR_TAG && group.selected == "Node A"));
    assert!(!rt.selector_reconcile.is_required());
    assert!(!rt.pending_changes().pending_apply);
    let publication = rt.slint_pending_publication();
    rt.stop().await.expect("stop paired Core");
    assert!(
        rt.slint_pending_publication() > publication && !rt.slint_pending_changes().pending_apply,
        "stop must publish an empty pending snapshot to the native reader"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the paired real Core, uses only loopback traffic"]
async fn real_core_registered_resource_replacement_requires_its_hot_receipt() {
    let _real_core_guard = lock_real_core_tests().await;
    let (rt, _dir, core, _cleanup) = real_core_runtime();
    let res_dir = rt.config.dir().join("rule-resource");
    std::fs::create_dir_all(&res_dir).unwrap();
    let old = br#"{"version":3,"rules":[{"ip_cidr":["192.0.2.1/32"]},{"domain":["fixture.rules.invalid"]}]}"#;
    let new = br#"{"version":3,"rules":[{"ip_cidr":["192.0.2.2/32"]},{"domain":["other.fixture.rules.invalid"]}]}"#;
    std::fs::write(res_dir.join("previous.json"), old).unwrap();
    let builtin = rt.config.dir().join("rules/geosite-cn.srs");
    let factory = crate::runtime::geo_seed::bundled_rule_set_bytes("geosite-cn.srs").unwrap();
    let updated_source = res_dir.join("updated-geosite.json");
    std::fs::write(
        &updated_source,
        br#"{"version":3,"rules":[{"domain":["geosite-fixture.invalid"]}]}"#,
    )
    .unwrap();
    std::fs::create_dir_all(builtin.parent().unwrap()).unwrap();
    let compile = std::process::Command::new(core)
        .args(["rule-set", "compile", "--output"])
        .arg(&builtin)
        .arg(&updated_source)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    assert_ne!(std::fs::read(&builtin).unwrap(), factory);
    let mixed = free_port();
    let (port_a, _, serve_a) = controlled_socks_http_listener("old-source".into()).await;
    let (port_b, _, serve_b) = controlled_socks_http_listener("new-source".into()).await;
    let mut servers = tokio::task::JoinSet::new();
    servers.spawn(serve_a);
    servers.spawn(serve_b);
    let mut initial = two_node_config_ports(mixed, "node-b", port_a, port_b);
    initial["servers"] = serde_json::json!([
        { "id": "node-a", "name": "Node A", "protocol": "socks", "address": "127.0.0.1", "port": port_a },
        { "id": "node-b", "name": "Node B", "protocol": "socks", "address": "127.0.0.1", "port": port_b },
    ]);
    initial["singboxDashboard"] = false.into();
    initial["proxyMode"] = "smart".into();
    initial["ruleResources"] = serde_json::json!([{
        "id": "fixture", "name": "Fixture", "category": "custom",
        "sourceUrl": "https://example.invalid/fixture.json", "fileName": "previous.json",
        "format": "source", "size": old.len(), "downloadedAt": "previous",
    }]);
    initial["trafficRules"] = serde_json::json!([
        {
            "id": "fixture-rule", "type": "ruleSet", "values": ["res:fixture"],
            "action": "proxy", "enabled": true, "targetServerId": "node-a",
        },
        {
            "id": "fixture-fallback", "type": "ipCidr", "values": ["192.0.2.1/32"],
            "action": "proxy", "enabled": true, "targetServerId": "node-b",
        },
        {
            "id": "builtin-fixture", "type": "geosite", "values": ["cn"],
            "action": "proxy", "enabled": true, "targetServerId": "node-a",
        },
        {
            "id": "builtin-fallback", "type": "domain", "values": ["geosite-fixture.invalid", "baidu.com"],
            "action": "proxy", "enabled": true, "targetServerId": "node-b",
        },
    ]);
    initial["policyRules"] = initial["trafficRules"].clone();
    initial["customRules"] = initial["trafficRules"].clone();
    initial["dnsRules"] = serde_json::json!([
        {
            "id": "fixture-dns-rule", "type": "ruleSet", "values": ["res:fixture"],
            "action": "direct", "enabled": true, "effects": {"dns": {"action": {"type": "predefined",
                "answer": ["fixture.rules.invalid. 0 IN A 192.0.2.21"]}}},
        },
        {
            "id": "fixture-dns-fallback", "type": "domain", "values": ["fixture.rules.invalid"],
            "action": "direct", "enabled": true, "effects": {"dns": {"action": {"type": "predefined",
                "answer": ["fixture.rules.invalid. 0 IN A 192.0.2.22"]}}},
        },
    ]);
    initial["dnsRuleOrder"] = serde_json::json!(["fixture-dns-rule", "fixture-dns-fallback"]);
    initial["builtinGeoMeta"] = serde_json::json!({
        "geosite-cn": {"updatedAt": "fixture-geosite"},
        "geoip-cn": {"updatedAt": "fixture-geoip"}
    });
    rt.config.save_full(&initial).unwrap();
    let before = rt.config.current().unwrap();
    let started = rt.start(before.clone()).await.expect("start paired Core");
    let generation = rt.core_generation();
    let status = || async {
        rt.management_api()
            .await
            .rule_set_status(vec!["local-rs-fixture".into()])
            .await
            .expect("read exact Core rule set")
            .rule_sets[0]
            .clone()
    };
    let dns_answer = || async {
        rt.runtime_management_client(generation)
            .await
            .expect("connect to the paired Core")
            .lookup_public_dns("fixture.rules.invalid", Duration::from_secs(2))
            .await
            .expect("query the paired Core DNS rules")
            .addresses
    };
    assert!(controlled_http_request(mixed, "before")
        .await
        .ends_with("old-source"));
    assert_eq!(dns_answer().await, ["192.0.2.21"]);

    let builtin_status = || async {
        rt.management_api()
            .await
            .rule_set_status(vec!["geosite-cn".into()])
            .await
            .expect("read paired Core built-in status")
            .rule_sets[0]
            .clone()
    };
    let original_builtin = builtin_status().await;
    assert!(!original_builtin.active_digest.is_empty());
    let expect_geosite = |updated: bool| async move {
        let (fixture, factory) = if updated {
            ("old-source", "new-source")
        } else {
            ("new-source", "old-source")
        };
        assert!(
            controlled_http_request_to(mixed, "geosite-fixture.invalid", "match")
                .await
                .ends_with(fixture)
        );
        assert!(controlled_http_request_to(mixed, "baidu.com", "factory")
            .await
            .ends_with(factory));
    };
    expect_geosite(true).await;
    let mut held = controlled_connect(mixed, "geosite-fixture.invalid").await;
    let owner = controlled_stream_echo(&mut held, "established").await;
    assert!(owner.starts_with("old-source/"));
    let runtime = &rt;
    let wait_for_builtin_notice = move |needs_repair: bool| async move {
        tokio::time::timeout(Duration::from_secs(8), async {
            let expected = if needs_repair {
                &["geosite-cn"][..]
            } else {
                &[]
            };
            while runtime.status().builtin_rule_tags != expected {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .expect("built-in repair notice did not follow accepted state");
    };
    let accepted_rules_use_geosite_cn = || {
        let baseline = rt.runtime_config_baseline.read().unwrap();
        let rules = &baseline
            .as_ref()
            .unwrap()
            .generated
            .route
            .as_ref()
            .unwrap()
            .rules;
        serde_json::to_string(rules)
            .unwrap()
            .contains("\"geosite-cn\"")
    };
    let wait_for_rule_projection = move |phase: &'static str,
                                         host: &'static str,
                                         geosite: &'static str,
                                         fixture: &'static str,
                                         uses_geosite_cn: bool| async move {
        // Core can serve the new routes before App publishes the receipt.
        tokio::time::timeout(Duration::from_secs(8), async {
            while !controlled_http_request_to(mixed, host, phase)
                .await
                .ends_with(geosite)
                || !controlled_http_request(mixed, phase)
                    .await
                    .ends_with(fixture)
                || accepted_rules_use_geosite_cn() != uses_geosite_cn
            {
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!("{phase}: Core routes and the App snapshot did not follow the rule files")
        });
    };
    assert!(accepted_rules_use_geosite_cn());

    // Core rejects a built-in and a registered source in one Plan: both stop
    // matching together, region routing included, and return with their files.
    let updated_geosite = std::fs::read(&builtin).unwrap();
    let previous = res_dir.join("previous.json");
    let serial = rt.lock_config_patch().await;
    std::fs::write(&builtin, &updated_geosite[..13]).unwrap();
    std::fs::write(&previous, br#"{"version":3,"rules":[{"domain":true}]}"#).unwrap();
    drop(serial);
    wait_for_builtin_notice(true).await;
    wait_for_rule_projection(
        "two-sources-rejected",
        "geosite-fixture.invalid",
        "new-source",
        "new-source",
        false,
    )
    .await;
    assert_eq!(dns_answer().await, ["192.0.2.22"]);
    assert_eq!(
        controlled_stream_echo(&mut held, "two-sources-rejected").await,
        owner
    );
    std::fs::write(&builtin, &updated_geosite).unwrap();
    std::fs::write(&previous, old).unwrap();
    wait_for_builtin_notice(false).await;
    wait_for_rule_projection(
        "two-sources-restored",
        "geosite-fixture.invalid",
        "old-source",
        "old-source",
        true,
    )
    .await;
    assert_eq!(dns_answer().await, ["192.0.2.21"]);
    assert_eq!(
        builtin_status().await.active_digest,
        original_builtin.active_digest
    );
    assert_eq!(rt.status().pid, started.pid);
    assert_eq!(rt.core_generation(), generation);

    let mut repaired_config = before.clone();
    repaired_config["builtinGeoMeta"]
        .as_object_mut()
        .unwrap()
        .remove("geosite-cn");
    for (phase, replacement) in [("missing", None), ("invalid-source", Some(&factory[..13]))] {
        let before_reset = builtin_status().await.active_digest;
        match replacement {
            Some(bytes) => std::fs::write(&builtin, bytes).unwrap(),
            None => std::fs::remove_file(&builtin).unwrap(),
        }
        // A lost built-in stops matching in place: the geosite rule and the
        // region rules pause, and the fallback rule takes its traffic.
        wait_for_builtin_notice(true).await;
        for host in ["geosite-fixture.invalid", "baidu.com"] {
            wait_for_rule_projection(phase, host, "new-source", "old-source", false).await;
        }
        assert_eq!(controlled_stream_echo(&mut held, phase).await, owner);
        assert!(rt
            .management_api()
            .await
            .rule_set_status(vec!["geosite-cn".into()])
            .await
            .is_err());
        assert_eq!(dns_answer().await, ["192.0.2.21"]);
        let repaired = crate::commands::rules::reset_builtin_rule_resources(
            &rt.config,
            &rt,
            "all",
            Some(&["geosite-cn".into()]),
        )
        .await
        .expect("factory reset confirms same-generation active bytes");
        assert_eq!(repaired["runtimeApply"]["status"], "hotApplied");
        assert_eq!(repaired["runtimeApply"]["configurationDurable"], true);
        assert_eq!(repaired["runtimeApply"]["runtimeGeneration"], generation);
        assert_eq!(repaired["repairedTags"], serde_json::json!(["geosite-cn"]));
        assert_eq!(std::fs::read(&builtin).unwrap(), factory);
        let after_reset = builtin_status().await.active_digest;
        if replacement.is_none() {
            assert_ne!(
                after_reset, before_reset,
                "reset must publish the factory graph"
            );
        } else {
            assert_eq!(
                after_reset, before_reset,
                "same factory graph must remain active"
            );
        }
        expect_geosite(false).await;
        assert!(accepted_rules_use_geosite_cn());
        assert_eq!(
            controlled_stream_echo(&mut held, &format!("{phase}-repaired")).await,
            owner
        );
        assert_eq!(rt.config.current().unwrap(), repaired_config);
        assert_eq!(
            rt.current_config_snapshot().as_ref(),
            Some(&repaired_config)
        );
        assert!(rt.status().builtin_rule_tags.is_empty());
        assert_eq!(rt.status().pid, started.pid);
        assert_eq!(rt.core_generation(), generation);
    }
    drop(held);
    let factory_digest = builtin_status().await.active_digest;

    std::fs::remove_file(&builtin).unwrap();
    wait_for_builtin_notice(true).await;
    let serial = rt.lock_config_patch().await;
    std::fs::write(&builtin, &factory).unwrap();
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert_eq!(rt.status().builtin_rule_tags, ["geosite-cn"]);
    drop(serial);
    wait_for_builtin_notice(false).await;
    assert_eq!(rt.config.current().unwrap(), repaired_config);
    assert_eq!(builtin_status().await.active_digest, factory_digest);

    std::fs::remove_file(&builtin).unwrap();
    wait_for_builtin_notice(true).await;
    let (_, remove_cn_reference) = rt
        .config
        .prepare_config_edit(|candidate| {
            candidate["regionRouting"] = serde_json::json!({
                "region": "cn", "enabled": false, "reverse": false
            });
            for key in ["trafficRules", "policyRules", "customRules"] {
                candidate[key].as_array_mut().unwrap().retain(|rule| {
                    rule["id"] != "builtin-fixture" && rule["id"] != "builtin-fallback"
                });
            }
            let required = |config: &Value| {
                crate::runtime::geo_seed::required_builtin_rule_tags(
                    &serde_json::from_value(config.clone()).unwrap(),
                )
            };
            assert!(required(candidate).contains("geosite-cn"));
            candidate["regionRouting"]["region"] = "ir".into();
            assert!(!required(candidate).contains("geosite-cn"));
            assert!(required(candidate).contains("geosite-category-ir"));
            ConfigDecision::Write(())
        })
        .unwrap();
    assert_eq!(rt.status().builtin_rule_tags, ["geosite-cn"]);
    assert!(matches!(
        rt.apply_hot_config_edit(&remove_cn_reference.unwrap()).await.unwrap(),
        HotConfigEditOutcome::Saved { runtime_apply: Some(receipt), .. }
            if receipt.configuration_durable == Some(true)
    ));
    wait_for_builtin_notice(false).await;
    assert!(!builtin.exists());
    assert_eq!(rt.status().pid, started.pid);
    assert_eq!(rt.core_generation(), generation);
    let before = rt.config.current().unwrap();

    let mut unrelated = rt.config.current().unwrap();
    unrelated["mixedPort"] = serde_json::json!(free_port());
    rt.config.save_full(&unrelated).unwrap();
    let unrelated = rt.config.current().unwrap();
    let path = res_dir.join("previous.json");
    let invalid_rule = br#"{"version":3,"rules":[{"domain":true}]}"#;
    assert!(
        polaris_config_engine::user_config::rule::validate_resource_bytes(
            polaris_config_engine::user_config::rule::RuleResourceFormat::Source,
            invalid_rule,
        )
        .is_ok()
    );
    for (notice, bytes, expected) in [
        ("missing", None, "new-source"),
        ("same-path-restored", Some(old.as_slice()), "old-source"),
        ("corrupt", Some(b"{corrupt".as_slice()), "new-source"),
        ("contents-restored", Some(old.as_slice()), "old-source"),
        (
            "core-rejected-rule",
            Some(invalid_rule.as_slice()),
            "new-source",
        ),
        (
            "core-rejected-rule-restored",
            Some(old.as_slice()),
            "old-source",
        ),
        ("missing-again", None, "new-source"),
        ("restored-again", Some(old.as_slice()), "old-source"),
    ] {
        match bytes {
            Some(bytes) => std::fs::write(&path, bytes).unwrap(),
            None => std::fs::remove_file(&path).unwrap(),
        }
        tokio::time::timeout(Duration::from_secs(10), async {
            while !controlled_http_request(mixed, notice)
                .await
                .ends_with(expected)
            {
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("resource observation {notice} did not publish"));
        assert_eq!(
            dns_answer().await,
            [if expected == "old-source" {
                "192.0.2.21"
            } else {
                "192.0.2.22"
            }],
            "{notice}"
        );
        assert_eq!(rt.status().pid, started.pid, "{notice}");
        assert_eq!(rt.core_generation(), generation, "{notice}");
        assert_eq!(rt.config.current().unwrap(), unrelated, "{notice}");
        assert_eq!(
            rt.current_config_snapshot().as_ref(),
            Some(&before),
            "{notice}"
        );
    }
    use crate::commands::rules::delete_registered_resource;
    let rejected = delete_registered_resource(&rt.config, &rt, "fixture", true).await;
    assert!(
        !rejected.success && rejected.error.unwrap().contains("待应用"),
        "referenced deletion must not admit unrelated D"
    );
    assert_eq!(rt.config.current().unwrap(), unrelated);
    assert!(path.is_file());
    assert!(controlled_http_request(mixed, "blocked-removal")
        .await
        .ends_with("old-source"));
    rt.config.save_full(&before).unwrap();

    let confirm = delete_registered_resource(&rt.config, &rt, "fixture", false).await;
    assert_eq!(confirm.data.unwrap()["needConfirm"], true);
    let removed = delete_registered_resource(&rt.config, &rt, "fixture", true).await;
    assert_eq!(
        removed
            .data
            .unwrap_or_else(|| panic!("{:?}", removed.error))["ok"],
        true
    );
    let after_delete = rt.config.current().unwrap();
    assert_eq!(after_delete["trafficRules"], before["trafficRules"]);
    assert!(after_delete["ruleResources"].as_array().unwrap().is_empty());
    assert!(controlled_http_request(mixed, "deleted-registration")
        .await
        .ends_with("new-source"));
    assert_eq!(rt.status().pid, started.pid);
    assert_eq!(rt.core_generation(), generation);

    // Re-register the recovered immutable path through the same exact hot edit
    // used by the download batch after fetching and saving bytes.
    std::fs::write(&path, old).unwrap();
    let (_, restore) = rt
        .config
        .prepare_config_edit(|candidate| {
            candidate["ruleResources"] = before["ruleResources"].clone();
            ConfigDecision::Write(())
        })
        .unwrap();
    use runtime_config::HotConfigEditOutcome;
    assert!(matches!(
        rt.apply_hot_config_edit(&restore.unwrap()).await.unwrap(),
        HotConfigEditOutcome::Saved { runtime_apply: Some(receipt), .. }
            if receipt.configuration_durable == Some(true)
    ));
    assert!(controlled_http_request(mixed, "restored-registration")
        .await
        .ends_with("old-source"));
    let observed_before = status().await;

    std::fs::write(res_dir.join("invalid-next.json"), invalid_rule).unwrap();
    let (_, invalid_replacement) = rt
        .config
        .prepare_config_edit(|candidate| {
            candidate["ruleResources"][0]["fileName"] = "invalid-next.json".into();
            ConfigDecision::Write(())
        })
        .unwrap();
    assert!(matches!(
        rt.apply_hot_rule_resource_edit(&invalid_replacement.unwrap(), true)
            .await
            .unwrap(),
        HotConfigEditOutcome::Rejected(_)
    ));
    assert_eq!(rt.config.current().unwrap(), before);
    assert_eq!(status().await, observed_before);
    assert_eq!(dns_answer().await, ["192.0.2.21"]);

    std::fs::write(res_dir.join("next.json"), new).unwrap();
    let saved_revision = rt.config.saved_revision();
    let (_, edit) = rt
        .config
        .prepare_config_edit(|candidate| {
            candidate["ruleResources"][0]["fileName"] = "next.json".into();
            ConfigDecision::Write(())
        })
        .unwrap();
    let edit = edit.unwrap();
    assert_eq!(edit.revision, saved_revision);
    assert_eq!(rt.config.current().unwrap(), before);
    assert_eq!(rt.current_config_snapshot(), Some(before));
    assert!(!rt.pending_changes().pending_apply);
    assert_eq!(status().await, observed_before);
    assert!(controlled_http_request(mixed, "prepared")
        .await
        .ends_with("old-source"));
    let receipt = match rt.apply_hot_rule_resource_edit(&edit, true).await.unwrap() {
        HotConfigEditOutcome::Saved {
            runtime_apply: Some(receipt),
            ..
        } => receipt,
        HotConfigEditOutcome::Saved { .. } => panic!("saved without the Core receipt"),
        HotConfigEditOutcome::NeedsManual(reasons) => {
            panic!("resource unexpectedly needs manual apply: {reasons:?}")
        }
        HotConfigEditOutcome::BlockedByPending => panic!("resource was blocked by pending D"),
        HotConfigEditOutcome::Retryable | HotConfigEditOutcome::HostOwnershipChanged(_) => {
            panic!("resource received a retryable native result")
        }
        HotConfigEditOutcome::Rejected(_) => panic!("Core rejected prospective resource Plan"),
        HotConfigEditOutcome::Conflict => panic!("prospective resource D changed concurrently"),
    };
    assert_eq!(
        receipt.status,
        "hotApplied",
        "{}",
        serde_json::to_value(&receipt).unwrap()
    );
    assert_eq!(receipt.core_state, Some("committed"));
    assert_eq!(receipt.configuration_durable, Some(true));
    assert_eq!(receipt.runtime_generation, Some(generation));
    assert_eq!(rt.status().pid, started.pid);
    assert_eq!(rt.config.current().unwrap(), edit.candidate);
    assert_eq!(rt.current_config_snapshot(), Some(edit.candidate));
    assert!(!rt.pending_changes().pending_apply);
    let observed_after = status().await;
    assert_eq!(observed_after.watcher_state, "managed-source");
    assert!(observed_after.revision > observed_before.revision);
    assert_ne!(observed_after.active_digest, observed_before.active_digest);
    assert_eq!(std::fs::read(res_dir.join("previous.json")).unwrap(), old);
    assert!(controlled_http_request(mixed, "applied")
        .await
        .ends_with("new-source"));
    assert_eq!(dns_answer().await, ["192.0.2.22"]);
    rt.stop().await.expect("stop paired Core");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the paired real Core, uses only loopback traffic"]
async fn real_core_builtin_reset_keeps_listener_confirmation_separate() {
    use crate::commands::rules::reset_builtin_rule_resources;
    use serde_json::json;

    let _real_core_guard = lock_real_core_tests().await;
    let (rt, _dir, _core, _cleanup) = real_core_runtime();
    let builtin = rt.config.dir().join("rules/geosite-cn.srs");
    let factory = crate::runtime::geo_seed::bundled_rule_set_bytes("geosite-cn.srs").unwrap();
    let damaged = &factory[..2];
    std::fs::create_dir_all(builtin.parent().unwrap()).unwrap();
    std::fs::write(&builtin, damaged).unwrap();

    let mixed = free_port();
    let next_mixed = free_port();
    let (port_a, _, serve_a) = controlled_socks_http_listener("matched".into()).await;
    let (port_b, _, serve_b) = controlled_socks_http_listener("fallback".into()).await;
    let mut servers = tokio::task::JoinSet::new();
    servers.spawn(serve_a);
    servers.spawn(serve_b);
    let mut running = two_node_config_ports(mixed, "node-b", port_a, port_b);
    running["servers"] = json!([
        {"id":"node-a", "name":"Node A", "protocol":"socks", "address":"127.0.0.1", "port":port_a},
        {"id":"node-b", "name":"Node B", "protocol":"socks", "address":"127.0.0.1", "port":port_b}
    ]);
    running["proxyMode"] = json!("smart");
    running["singboxDashboard"] = json!(false);
    running["trafficRules"] = json!([
        {"id":"builtin-route", "type":"ruleSet", "values":["res:builtin:geosite-cn"],
         "action":"proxy", "enabled":true, "targetServerId":"node-a"},
        {"id":"fallback-route", "type":"domain", "values":["baidu.com"],
         "action":"proxy", "enabled":true, "targetServerId":"node-b"}
    ]);
    running["customRules"] = running["trafficRules"].clone();
    running["policyRules"] = running["trafficRules"].clone();
    running["dnsRules"] = json!([
        {"id":"builtin-dns", "type":"ruleSet", "values":["res:builtin:geosite-cn"],
         "action":"direct", "enabled":true, "effects":{"dns":{"action":{"type":"predefined",
         "answer":["baidu.com. 0 IN A 192.0.2.21"]}}}},
        {"id":"fallback-dns", "type":"domain", "values":["baidu.com"],
         "action":"direct", "enabled":true, "effects":{"dns":{"action":{"type":"predefined",
         "answer":["baidu.com. 0 IN A 192.0.2.22"]}}}}
    ]);
    running["dnsRuleOrder"] = json!(["builtin-dns", "fallback-dns"]);
    running["builtinGeoMeta"] = json!({
        "geosite-cn": {"updatedAt":"previous"},
        "geoip-cn": {"updatedAt":"unrelated"}
    });
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    let started = rt.start(running.clone()).await.unwrap();
    let generation = rt.core_generation();
    let lookup = || async {
        rt.runtime_management_client(generation)
            .await
            .unwrap()
            .lookup_public_dns("baidu.com", Duration::from_secs(2))
            .await
            .unwrap()
            .addresses
    };
    assert_eq!(rt.status().builtin_rule_tags, ["geosite-cn"]);
    assert_eq!(lookup().await, ["192.0.2.22"]);
    assert!(
        controlled_http_request_to(mixed, "baidu.com", "before-reset")
            .await
            .ends_with("fallback")
    );
    let mut held = controlled_connect(mixed, "baidu.com").await;
    let owner = controlled_stream_echo(&mut held, "established").await;
    assert!(owner.starts_with("fallback/"));

    let mut desired = running.clone();
    desired["mixedPort"] = json!(next_mixed);
    let selected = ["geosite-cn".to_owned()];
    let reset = || reset_builtin_rule_resources(&rt.config, &rt, "all", Some(&selected));
    let mut mixed_edit = desired.clone();
    mixed_edit["dnsRules"][1]["effects"]["dns"]["action"]["answer"] =
        json!(["baidu.com. 0 IN A 192.0.2.23"]);
    rt.config.save_full(&mixed_edit).unwrap();
    let mixed_choice = rt.apply_pending_transaction(None).await;
    assert_eq!(
        mixed_choice.status,
        "impactConfirmationRequired",
        "{}",
        serde_json::to_string(&mixed_choice).unwrap()
    );
    assert!(reset().await.is_err());
    assert_eq!(std::fs::read(&builtin).unwrap(), damaged);
    assert_eq!(
        rt.config.current().unwrap()["builtinGeoMeta"],
        running["builtinGeoMeta"]
    );
    assert_eq!(lookup().await, ["192.0.2.22"]);
    assert_eq!(
        rt.cancel_runtime_impact_choice(&mixed_choice.impact_confirmation.unwrap())
            .status,
        "cancelled"
    );

    rt.config.save_full(&desired).unwrap();
    let choice = rt.apply_pending_transaction(None).await;
    assert_eq!(
        choice.status,
        "impactConfirmationRequired",
        "{}",
        serde_json::to_string(&choice).unwrap()
    );
    let old_token = choice.impact_confirmation.unwrap();
    let repaired = reset().await.expect("repair with an open port preview");
    assert_eq!(repaired["runtimeApply"]["status"], "hotApplied");
    assert_eq!(repaired["runtimeApply"]["coreState"], "committed");
    assert_eq!(repaired["runtimeApply"]["configurationDurable"], true);
    assert_eq!(repaired["runtimeApply"]["runtimeGeneration"], generation);
    assert_eq!(repaired["repairedTags"], json!(selected));
    assert_eq!(std::fs::read(&builtin).unwrap(), factory);
    assert!(rt.status().builtin_rule_tags.is_empty());
    assert_eq!(lookup().await, ["192.0.2.21"]);
    assert!(controlled_http_request_to(mixed, "baidu.com", "repaired")
        .await
        .ends_with("matched"));
    assert_eq!(controlled_stream_echo(&mut held, "repaired").await, owner);
    let saved = rt.config.current().unwrap();
    assert_eq!(saved["mixedPort"], next_mixed);
    assert_eq!(rt.current_config_snapshot().unwrap()["mixedPort"], mixed);
    assert_eq!(
        saved["builtinGeoMeta"],
        json!({"geoip-cn":{"updatedAt":"unrelated"}})
    );
    assert!(rt.pending_changes().pending_apply);
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", next_mixed))
        .await
        .is_err());
    assert_eq!(
        rt.confirm_runtime_impact_choice(old_token).await.status,
        "conflict"
    );

    let choice = rt.apply_pending_transaction(None).await;
    assert_eq!(choice.status, "impactConfirmationRequired");
    let token = choice.impact_confirmation.unwrap();
    let unchanged = reset()
        .await
        .expect("identical factory copy is still repaired");
    assert_eq!(unchanged["runtimeApply"]["status"], "hotApplied");
    assert_eq!(unchanged["runtimeApply"]["coreState"], "unchanged");
    let confirmed = rt.confirm_runtime_impact_choice(token).await;
    assert_eq!(confirmed.status, "hotApplied");
    assert_eq!(confirmed.configuration_durable, Some(true));
    assert_eq!(controlled_stream_echo(&mut held, "confirmed").await, owner);
    assert!(
        controlled_http_request_to(next_mixed, "baidu.com", "confirmed")
            .await
            .ends_with("matched")
    );
    assert_eq!(lookup().await, ["192.0.2.21"]);
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", mixed))
        .await
        .is_err());
    assert_eq!(rt.status().pid, started.pid);
    assert_eq!(rt.core_generation(), generation);
    assert!(!rt.pending_changes().pending_apply);
    rt.stop().await.unwrap();
    assert!(!ps_alive(started.pid));
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", next_mixed))
        .await
        .is_err());
}

/// A built-in that is missing or damaged when the App starts does not block
/// the start: its rule pauses with the repair notice, and the same Core
/// applies it once the file is usable again.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the paired real Core, uses only loopback traffic"]
async fn real_core_starts_without_an_unusable_builtin_and_applies_it_when_repaired() {
    let _real_core_guard = lock_real_core_tests().await;
    for damaged in [false, true] {
        let damage = if damaged { "damaged" } else { "missing" };
        let (rt, _dir, core, _cleanup) = real_core_runtime();
        let builtin = rt.config.dir().join("rules/geosite-cn.srs");
        let source = rt.config.dir().join("geosite-fixture.json");
        std::fs::write(
            &source,
            br#"{"version":3,"rules":[{"domain":["geosite-fixture.invalid"]}]}"#,
        )
        .unwrap();
        std::fs::create_dir_all(builtin.parent().unwrap()).unwrap();
        let compile = std::process::Command::new(core)
            .args(["rule-set", "compile", "--output"])
            .arg(&builtin)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let fixture = std::fs::read(&builtin).unwrap();
        if damaged {
            std::fs::write(&builtin, &fixture[..13]).unwrap();
        } else {
            std::fs::remove_file(&builtin).unwrap();
        }
        let mixed = free_port();
        let (port_a, _, serve_a) = controlled_socks_http_listener("matched".into()).await;
        let (port_b, _, serve_b) = controlled_socks_http_listener("paused".into()).await;
        let mut servers = tokio::task::JoinSet::new();
        servers.spawn(serve_a);
        servers.spawn(serve_b);
        let mut config = two_node_config_ports(mixed, "node-b", port_a, port_b);
        config["servers"] = serde_json::json!([
            { "id": "node-a", "name": "Node A", "protocol": "socks", "address": "127.0.0.1", "port": port_a },
            { "id": "node-b", "name": "Node B", "protocol": "socks", "address": "127.0.0.1", "port": port_b },
        ]);
        config["singboxDashboard"] = false.into();
        config["proxyMode"] = "smart".into();
        config["trafficRules"] = serde_json::json!([
            {
                "id": "builtin-fixture", "type": "geosite", "values": ["cn"],
                "action": "proxy", "enabled": true, "targetServerId": "node-a",
            },
            {
                "id": "builtin-fallback", "type": "domain", "values": ["geosite-fixture.invalid"],
                "action": "proxy", "enabled": true, "targetServerId": "node-b",
            },
        ]);
        config["policyRules"] = config["trafficRules"].clone();
        config["customRules"] = config["trafficRules"].clone();
        config["builtinGeoMeta"] = serde_json::json!({
            "geosite-cn": {"updatedAt": "fixture-geosite"},
            "geoip-cn": {"updatedAt": "fixture-geoip"}
        });
        rt.config.save_full(&config).unwrap();

        let started = rt.start(config).await.expect(damage);
        let generation = rt.core_generation();
        assert_eq!(rt.status().builtin_rule_tags, ["geosite-cn"], "{damage}");
        assert!(
            controlled_http_request_to(mixed, "geosite-fixture.invalid", damage)
                .await
                .ends_with("paused"),
            "{damage}"
        );

        std::fs::write(&builtin, &fixture).unwrap();
        tokio::time::timeout(Duration::from_secs(8), async {
            while !rt.status().builtin_rule_tags.is_empty()
                || !controlled_http_request_to(mixed, "geosite-fixture.invalid", damage)
                    .await
                    .ends_with("matched")
            {
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{damage}: the repaired built-in did not apply"));
        assert_eq!(rt.status().pid, started.pid, "{damage}");
        assert_eq!(rt.core_generation(), generation, "{damage}");
        rt.stop().await.expect("stop paired Core");
    }
}

/// 真核回归：自动故障治理走它自己的零重启事务，真实 gRPC PUT + groups 首帧回读均成功；同时
/// D 中已保存未 Apply 的结构字段不得进入 R。节点只拨本机监听器，不接管宿主网络。
#[tokio::test(flavor = "multi_thread")]
#[ignore = "真机验证：需 POLARIS_SINGBOX_PATH 指向真实 sing-box；非 CI 门"]
async fn real_core_auto_failover_attests_without_applying_saved_debt() {
    let _real_core_guard = lock_real_core_tests().await;
    let (rt, dir, _core, _cleanup) = real_core_runtime();
    crate::logging::init(&dir);
    let mixed = free_port();
    let (pa, _hits_a) = counting_listener().await;
    let (pb, hits_b) = counting_listener().await;
    let runtime = two_node_config_ports(mixed, "node-a", pa, pb);
    rt.config.save_full(&runtime).expect("seed runtime config");
    let started = rt.start(runtime.clone()).await.expect("real core start");
    let pid = started.pid;
    // 生产心跳首拍晚于起核后的 selector reassert/attestation；测试直调事务也保持同一可达时序，
    // 避免人为把启动校正与 failover PUT 叠在一起制造生产中不存在的双写竞态。
    tokio::time::sleep(Duration::from_millis(500)).await;

    let mut disk = runtime.clone();
    disk["mixedPort"] = serde_json::json!(free_port());
    rt.config.save_full(&disk).expect("save unapplied debt");
    let targets = rt
        .speed_probe_targets()
        .expect("running core probe targets");
    let tag = targets
        .id_to_tag
        .get("node-b")
        .cloned()
        .expect("node-b loaded in current selector");
    let candidate = RuntimeCandidate {
        id: "node-b".to_string(),
        name: "Node B".to_string(),
        tag,
    };
    let fingerprint = crate::runtime::node_fingerprints::measurement_table_json(&disk)
        .remove("node-b")
        .expect("candidate fingerprint");

    let outcome = rt
        .auto_hot_switch_transaction(
            rt.core_generation(),
            "node-a",
            &candidate,
            &fingerprint,
            None,
        )
        .await;
    assert_eq!(outcome, AutoHotSwitchOutcome::Applied);
    assert_eq!(rt.status().pid, pid, "自动 failover 必须保持真实核 PID");
    assert!(ps_alive(pid), "真实核仍须存活");
    let after_disk = rt.config.current().unwrap();
    let after_runtime = rt.current_config.read().unwrap().clone().unwrap();
    assert_eq!(after_disk["selectedServerId"], "node-b");
    assert_ne!(after_disk["mixedPort"], runtime["mixedPort"]);
    assert_eq!(after_runtime["selectedServerId"], "node-b");
    assert_eq!(
        after_runtime["mixedPort"], runtime["mixedPort"],
        "未 Apply 的 mixedPort 不得被后台切换夹带入核"
    );

    hits_b.store(0, Ordering::SeqCst);
    drive_traffic_through_proxy(mixed).await;
    assert!(
        hits_b.load(Ordering::SeqCst) > 0,
        "回读自证后的新连接必须真实拨向 Node B"
    );

    rt.stop().await.expect("stop real core");
}

// Same loopback-only SOCKS5/no-auth HTTP response protocol as runtime/http tests.
// The loopback listener consumes both IP and domain destinations locally.
async fn controlled_socks_http_listener(
    body: String,
) -> (
    u16,
    Arc<std::sync::atomic::AtomicUsize>,
    impl std::future::Future<Output = ()> + Send + 'static,
) {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = hits.clone();
    let server = async move {
        let mut connections = tokio::task::JoinSet::new();
        let mut next_id = 0;
        loop {
            let mut socket = tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((socket, _)) => socket,
                    Err(_) => break,
                },
                _ = connections.join_next(), if !connections.is_empty() => continue,
            };
            next_id += 1;
            let id = next_id;
            let body = body.clone();
            let observed = observed.clone();
            connections.spawn(async move {
                let exchange = async {
                    let invalid = || std::io::Error::other("controlled SOCKS fixture mismatch");
                    let mut greeting = [0; 2];
                    socket.read_exact(&mut greeting).await?;
                    if greeting[0] != 5 {
                        return Err(invalid());
                    }
                    let mut methods = vec![0; usize::from(greeting[1])];
                    socket.read_exact(&mut methods).await?;
                    if !methods.contains(&0) {
                        return Err(invalid());
                    }
                    socket.write_all(&[5, 0]).await?;
                    let mut connect = [0; 4];
                    socket.read_exact(&mut connect).await?;
                    if connect[..3] != [5, 1, 0] {
                        return Err(invalid());
                    }
                    let address_len = match connect[3] {
                        1 => 4,
                        3 => usize::from(socket.read_u8().await?),
                        _ => return Err(invalid()),
                    };
                    let mut address = vec![0; address_len];
                    socket.read_exact(&mut address).await?;
                    if socket.read_u16().await? != 80 {
                        return Err(invalid());
                    }
                    socket.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
                    let mut socket = BufReader::new(socket);
                    let mut request = String::new();
                    socket.read_line(&mut request).await?;
                    observed.fetch_add(1, Ordering::SeqCst);
                    if request.starts_with("stream:") {
                        loop {
                            let response = format!("{body}/{id}/{request}");
                            socket.get_mut().write_all(response.as_bytes()).await?;
                            request.clear();
                            if socket.read_line(&mut request).await? == 0 {
                                return Ok(());
                            }
                            if !request.starts_with("stream:") {
                                return Err(invalid());
                            }
                        }
                    }
                    controlled_read_headers(&mut socket).await?;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    socket.get_mut().write_all(response.as_bytes()).await
                };
                let _ = tokio::time::timeout(Duration::from_secs(60), exchange).await;
            });
        }
    };
    (port, hits, server)
}

async fn controlled_http_request(mixed: u16, nonce: &str) -> String {
    controlled_http_request_to(mixed, "192.0.2.1", nonce).await
}

async fn controlled_http_request_to(mixed: u16, host: &str, nonce: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", mixed)).await.unwrap();
        socket.write_all(format!("GET http://{host}/{nonce} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut response = Vec::new();
        socket.take(16385).read_to_end(&mut response).await.unwrap();
        assert!(response.len() <= 16384);
        let response = String::from_utf8(response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
        response
    }).await.expect("one controlled HTTP exchange must complete without replay")
}

async fn controlled_read_headers(
    socket: &mut (impl tokio::io::AsyncBufRead + Unpin),
) -> std::io::Result<()> {
    use tokio::io::AsyncBufReadExt;
    let mut line = String::new();
    let mut remaining = 8192;
    loop {
        line.clear();
        let size = socket.read_line(&mut line).await?;
        if size == 0 || size > remaining {
            return Err(std::io::Error::other("controlled HTTP headers incomplete"));
        }
        if line == "\r\n" {
            return Ok(());
        }
        remaining -= size;
    }
}

async fn controlled_connect(mixed: u16, host: &str) -> tokio::io::BufReader<tokio::net::TcpStream> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", mixed))
            .await
            .unwrap();
        socket
            .write_all(format!("CONNECT {host}:80 HTTP/1.1\r\nHost: {host}:80\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut socket = BufReader::new(socket);
        let mut status = String::new();
        socket.read_line(&mut status).await.unwrap();
        assert!(status.starts_with("HTTP/1.1 200 "), "{status:?}");
        controlled_read_headers(&mut socket).await.unwrap();
        socket
    })
    .await
    .expect("the controlled CONNECT must establish")
}

async fn controlled_stream_echo(
    socket: &mut tokio::io::BufReader<tokio::net::TcpStream>,
    phase: &str,
) -> String {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let marker = format!("stream:{phase}\n");
    tokio::time::timeout(Duration::from_secs(5), async {
        socket.get_mut().write_all(marker.as_bytes()).await.unwrap();
        let mut response = String::new();
        socket.read_line(&mut response).await.unwrap();
        response
            .strip_suffix(&format!("/{marker}"))
            .unwrap_or_else(|| panic!("CONNECT echo at {phase}: {response:?}"))
            .to_owned()
    })
    .await
    .unwrap_or_else(|_| panic!("CONNECT stopped carrying data at {phase}"))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the selected real Core; uses only loopback traffic"]
async fn real_core_selects_saved_clone_without_applying_other_changes() {
    let _real_core_guard = lock_real_core_tests().await;
    let (rt, _dir, _core, _cleanup) = real_core_runtime();
    let mixed = free_port();
    let nonce = uuid::Uuid::new_v4().to_string();
    let reply = format!("clone:{nonce}");
    let (port, hits, serve) = controlled_socks_http_listener(reply.clone()).await;
    let mut servers = tokio::task::JoinSet::new();
    servers.spawn(serve);
    let mut running = two_node_config_ports(mixed, "node-a", port, free_port());
    running["singboxDashboard"] = false.into();
    running["servers"][0] = serde_json::json!({
        "id":"node-a", "name":"Node A", "protocol":"socks",
        "address":"127.0.0.1", "port":port
    });
    rt.config.save_full(&running).unwrap();
    let running = rt.config.current().unwrap();
    let started = rt.start(running.clone()).await.expect("real Core starts");
    let baseline = rt.current_config_snapshot().unwrap();
    assert!(controlled_http_request(mixed, &nonce)
        .await
        .ends_with(&reply));

    let mut saved = running;
    let mut clone = saved["servers"][0].clone();
    clone["id"] = "node-clone".into();
    clone["name"] = "Node A copy".into();
    saved["servers"].as_array_mut().unwrap().push(clone);
    saved["servers"][1]["port"] = free_port().into();
    saved["mixedPort"] = free_port().into();
    saved["proxyMode"] = "direct".into();
    rt.config.save_full(&saved).unwrap();
    let (_, _, intent, _) = crate::commands::server::server_switch_core(
        &rt.config,
        "node-clone",
        |_| Ok(()),
        || rt.register_selector_intent(),
    )
    .unwrap();

    assert_eq!(
        rt.switch_selected_server_if_current("node-clone", intent)
            .await
            .unwrap(),
        Some(SwitchOutcome::HotSwitched)
    );
    rt.native_auto_status().await;
    assert_eq!(rt.native_actual_server_id().as_deref(), Some("node-clone"));
    assert_eq!(rt.status().pid, started.pid);
    assert_eq!(rt.core_generation(), started.main_generation);
    let accepted = rt.current_config_snapshot().unwrap();
    assert_eq!(accepted["selectedServerId"], "node-clone");
    assert_eq!(accepted["mixedPort"], baseline["mixedPort"]);
    assert_eq!(accepted["proxyMode"], baseline["proxyMode"]);
    assert_eq!(accepted["servers"][1], baseline["servers"][1]);
    assert!(rt.pending_changes().pending_apply);
    assert!(controlled_http_request(mixed, &nonce)
        .await
        .ends_with(&reply));
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    rt.stop().await.expect("stop owned Core");
}

/// Real failed HOT remains deferred without restarting. An explicit confirmation
/// cannot authorize a dead incarnation; a separate user Restart then exercises the
/// existing lifecycle/selector recovery. Automatic recovery is isolated with the
/// existing crash marker, so it cannot provide false success.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "真机验证：需 POLARIS_SINGBOX_PATH 指向真实 sing-box；非 CI 门"]
async fn real_core_hot_switch_failure_waits_for_explicit_restart_confirmation() {
    let _real_core_guard = lock_real_core_tests().await;
    let (rt, dir, _core, _cleanup) = real_core_runtime();
    crate::logging::init(&dir);
    let mixed = free_port();

    let nonce = uuid::Uuid::new_v4().to_string();
    let (pa, hits_a, task_a) = controlled_socks_http_listener(format!("A:{nonce}")).await;
    let (pb, hits_b, task_b) = controlled_socks_http_listener(format!("B:{nonce}")).await;
    // JoinSet owns both listener futures and aborts them even if an assertion panics.
    let mut servers = tokio::task::JoinSet::new();
    servers.spawn(task_a);
    servers.spawn(task_b);
    let mut cfg_a = two_node_config_ports(mixed, "node-a", pa, pb);
    cfg_a["servers"] = serde_json::json!([
        {"id":"node-a","name":"Node A","protocol":"socks","address":"127.0.0.1","port":pa},
        {"id":"node-b","name":"Node B","protocol":"socks","address":"127.0.0.1","port":pb}
    ]);
    rt.config.save_full(&cfg_a).expect("落盘应成功");
    let st = rt.start(cfg_a.clone()).await.expect("起核应成功");
    let client1 = polaris_singbox_grpc::SingBoxApiClient::connect(
        polaris_singbox_grpc::Endpoint::new("127.0.0.1", st.clash_api_port),
        FIXTURE_MANAGEMENT_SECRET.to_owned(),
    )
    .await
    .expect("initial authenticated API");
    let incarnation1 = client1
        .get_runtime_capabilities()
        .await
        .expect("initial capabilities")
        .active
        .expect("initial active runtime")
        .incarnation;
    assert!(!incarnation1.is_empty());
    assert!(controlled_http_request(mixed, &nonce)
        .await
        .ends_with(&format!("A:{nonce}")));
    assert_eq!(hits_a.load(Ordering::SeqCst), 1);
    assert_eq!(hits_b.load(Ordering::SeqCst), 0);
    let pid1 = st.pid;
    println!("[⑤] 起核 pid={pid1}");

    // 仅隔离竞争的自动恢复 owner；不调用 stop、不动世代或热切基准快照。
    let generation = rt.gate.generation();
    assert_eq!(rt.crash_lock().restart_count(), 0);
    let auto_restart_aborted_before = rt.crash_lock().auto_restart_aborted();
    assert!(
        !auto_restart_aborted_before,
        "[⑤] 隔离前不得有遗留 abort 标记"
    );
    rt.crash_lock().mark_user_aborted();
    // 失败注入：真实终止原核，管理 API 必须确实不可达。
    send_signal(pid1, Signal::Sigkill);
    tokio::time::sleep(Duration::from_millis(500)).await;
    // 判据用「管理 API 已不可连」而**不用 `ps_alive`**：SIGKILL 后 child 句柄仍被 ProxyRuntime
    // 持有、无人 `wait()` 收割 → 进程处于 **zombie** 态，`ps -p` 照样看得见它（`ps_alive` 分辨
    // 不了 zombie 与存活）。而「管理 API 连不上」正是本测试要注入的失败条件本身。
    let api_dead = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::TcpStream::connect(("127.0.0.1", st.clash_api_port)),
    )
    .await
    .expect("[⑤] 管理 API 拒连检查必须在 5s 内完成")
    .is_err();
    assert!(api_dead, "[⑤] 核已被 SIGKILL → 管理 API 端口应不可连");
    assert!(
        rt.status().running,
        "[⑤] 显式重启确认前提：运行快照仍在，但真实管理 API 已不可达"
    );
    assert_eq!(
        rt.gate.generation(),
        generation,
        "[⑤] 自愈不得抢占显式重启世代"
    );
    assert_eq!(
        rt.crash_lock().restart_count(),
        0,
        "[⑤] 自动恢复必须被本测试隔离"
    );
    assert!(rt.crash_lock().auto_restart_aborted());
    println!("[⑤] 已 SIGKILL 核 pid={pid1}：管理 API 不可连，status 仍自称 running");

    // Failed selector HOT must settle without an automatic restart.
    let mut cfg_b = cfg_a;
    cfg_b["selectedServerId"] = serde_json::json!("node-b");
    rt.config.save_full(&cfg_b).expect("落盘应成功");
    let out = tokio::time::timeout(Duration::from_secs(15), rt.switch_mode(cfg_b.clone()))
        .await
        .expect("[⑤] switch_mode 必须在 15s 内返回 —— 卡死即失败");
    println!("[⑤] 核已死时 switch_mode → {out:?}");
    assert_eq!(
        out,
        SwitchOutcome::Deferred,
        "[⑤] failed HOT must stay pending without implicit restart permission"
    );

    assert_eq!(rt.status().pid, pid1);
    assert_eq!(rt.gate.generation(), generation);
    assert_eq!(
        rt.current_config_snapshot().unwrap()["selectedServerId"],
        "node-a"
    );
    assert_eq!(rt.config.current().unwrap()["selectedServerId"], "node-b");
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert!(!rt.gate.pending().restart_pending);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        rt.status().pid,
        pid1,
        "failed HOT must not schedule a successor"
    );
    assert_eq!(rt.gate.generation(), generation);
    let choice = rt.restart_choice_for_test();
    assert_eq!(choice.status, "restartRequired");
    let old_token = choice
        .restart_confirmation
        .expect("original generation choice token");
    let confirmed = rt.apply_pending_transaction(Some(old_token.clone())).await;
    assert_eq!(
        confirmed.status, "unconfirmed",
        "dead incarnation cannot authenticate confirmation"
    );
    assert!(confirmed.apply_id.is_none());
    assert_eq!(rt.gate.generation(), generation);
    assert_eq!(rt.status().pid, pid1);
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert!(!rt.gate.pending().restart_pending);

    // A user Restart is a separate existing lifecycle action, not a bypass of
    // the failed transaction's authenticated confirmation contract.
    let restarted = tokio::time::timeout(Duration::from_secs(20), rt.restart(cfg_b))
        .await
        .expect("explicit user restart bounded")
        .expect("explicit user restart succeeds");
    let pid2 = restarted.pid;
    assert_ne!(pid2, pid1);
    assert!(ps_alive(pid2));
    assert!(
        !ps_alive(pid1),
        "old owned child must be reaped by explicit restart"
    );
    assert!(rt.gate.generation() > generation);
    let generation2 = rt.gate.generation();
    let client2 = polaris_singbox_grpc::SingBoxApiClient::connect(
        polaris_singbox_grpc::Endpoint::new("127.0.0.1", restarted.clash_api_port),
        FIXTURE_MANAGEMENT_SECRET.to_owned(),
    )
    .await
    .expect("successor authenticated API");
    let incarnation2 = client2
        .get_runtime_capabilities()
        .await
        .expect("successor capabilities")
        .active
        .expect("successor active runtime")
        .incarnation;
    assert!(!incarnation2.is_empty());
    assert_ne!(incarnation2, incarnation1);
    let stale = rt.apply_pending_transaction(Some(old_token)).await;
    assert_eq!(
        stale.status, "conflict",
        "old choice must not operate on a successor"
    );
    assert!(stale.apply_id.is_none());
    assert_eq!(rt.gate.generation(), generation2);
    assert_eq!(rt.status().pid, pid2);
    assert!(rt.pending_force_restart.read().unwrap().is_none());
    assert!(!rt.gate.pending().restart_pending);

    // PID 变化本身不等于 start 已完成；等既有 lifecycle settle 后读真实 selector。
    tokio::time::timeout(Duration::from_secs(20), async {
        while rt.gate.is_busy() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("[⑤] 用户显式 Restart 后的启动必须完成");
    assert!(rt.status().running);
    assert_eq!(rt.status().pid, pid2);
    let groups = rt
        .management_api()
        .await
        .groups_snapshot()
        .await
        .expect("[⑤] 用户显式 Restart 后的新核必须返回真实 selector 快照");
    assert!(
        groups
            .iter()
            .any(|group| group.tag == "proxy-selector" && group.selected == "Node B"),
        "[⑤] 用户显式 Restart 后的新核必须实际选中 Node B，不得吞掉切节点"
    );
    assert_eq!(
        rt.current_config_snapshot().unwrap()["selectedServerId"],
        "node-b"
    );
    let a_before = hits_a.load(Ordering::SeqCst);
    let b_before = hits_b.load(Ordering::SeqCst);
    assert!(controlled_http_request(restarted.mixed_port, &nonce)
        .await
        .ends_with(&format!("B:{nonce}")));
    assert_eq!(
        hits_a.load(Ordering::SeqCst),
        a_before,
        "successor must not send new traffic to A"
    );
    assert_eq!(hits_b.load(Ordering::SeqCst), b_before + 1);
    assert_eq!(
        rt.crash_lock().restart_count(),
        0,
        "explicit user restart, not automatic recovery"
    );
    // restart_inner → start_guarded(..., Some(stop_generation)) 是条件接续，
    // 不走 expected_generation=None 的显式 Start reset。不要把测试注入的
    // abort 状态误当成产品必须清除的状态，更不能为此更改生产生命周期语义。
    {
        let mut crash = rt.crash_lock();
        assert!(
            crash.auto_restart_aborted(),
            "[⑤] 接续的显式重启 必须保留测试的自愈隔离"
        );
        if auto_restart_aborted_before {
            crash.mark_user_aborted();
        } else {
            crash.reset_user_aborted();
        }
        assert_eq!(
            crash.auto_restart_aborted(),
            auto_restart_aborted_before,
            "[⑤] 测试必须恢复自己注入的 abort 标记"
        );
    }

    rt.stop().await.expect("停核应成功");
    servers.shutdown().await;
}

#[test]
fn server_ids_extracts_ids_and_tolerates_garbage() {
    let cfg = serde_json::json!({
        "servers": [{"id": "a"}, {"id": "b"}, {"noid": 1}, "junk"]
    });
    let ids = server_ids(&cfg);
    assert_eq!(ids.len(), 2);
    assert!(ids.contains("a") && ids.contains("b"));
    // 无 servers 键 → 空集，不 panic。
    assert!(server_ids(&serde_json::json!({})).is_empty());
}

/// 两个 vless 节点的配置（`node-a` 选中）。
fn reassert_config(selected: &str) -> Value {
    serde_json::json!({
        "servers": [
            { "id": "node-a", "name": "A", "protocol": "vless",
              "address": "a.example.com", "port": 443, "uuid": "u-a" },
            { "id": "node-b", "name": "B", "protocol": "vless",
              "address": "b.example.com", "port": 443, "uuid": "u-b" }
        ],
        "selectedServerId": selected,
        "proxyMode": "smart"
    })
}

fn ab_tags() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("node-a".to_string(), "A".to_string()),
        ("node-b".to_string(), "B".to_string()),
    ])
}

/// **不变式①**：起核后 `proxy-selector` 必被 PUT 成**选中节点的 tag** —— 这是 H3 的整个存在理由。
///
/// 不 PUT 就等于把出口交给 `cache_file` 里上一轮的残留选择（真机血证：盘上选 Hk01、核实走
/// Tailscale → 家用路由 OpenClash → Jp01，全链路零告警）。
///
/// **变异锁**：把 stage 1 里那次 `hot_switch_selector(PROXY_SELECTOR_TAG, member_tag)` 删掉
/// （只留循环与 break）→ PUT 序列空 → 转红。
#[tokio::test]
async fn reassert_puts_proxy_selector_to_selected_tag() {
    let (rt, _dir, sink, _observer) =
        reassert_runtime(&reassert_config("node-a"), ab_tags(), BTreeMap::new());
    let cfg: UserConfig = serde_json::from_value(reassert_config("node-a")).unwrap();
    let my_gen = rt.gate.generation();
    rt.reassert_selector_selection(&cfg, my_gen).await;
    assert_eq!(
        sink.calls(),
        vec![("proxy-selector".to_string(), "A".to_string())],
        "起核后必须把 proxy-selector 拨回选中节点的 tag（压过 cache_file 旧选择）"
    );
}

/// 直连是内置 selector 成员，不在 server `id_to_tag` 映射中；它必须直接解析成 `direct`。
/// 否则启动后实际已直连，校正腿却会误报 `EXIT_MISMATCH`。
#[tokio::test]
async fn reassert_maps_direct_sentinel_to_builtin_member() {
    let config_value = reassert_config(DIRECT_SERVER_ID);
    let (rt, _dir, sink, _observer) =
        reassert_runtime(&config_value, BTreeMap::new(), BTreeMap::new());
    let config: UserConfig = serde_json::from_value(config_value).unwrap();
    let my_gen = rt.gate.generation();

    let outcome = rt.reassert_selector_selection(&config, my_gen).await;

    assert!(matches!(
        outcome.stage1,
        Stage1Outcome::Applied { ref member_tag } if member_tag == DIRECT_TAG
    ));
    assert_eq!(
        sink.calls(),
        vec![(PROXY_SELECTOR_TAG.to_string(), DIRECT_TAG.to_string())]
    );
}

/// startup reassert 不能绕过配置切换事务：持锁期间即使 task 已获调度也不得产生 proxy-selector PUT。
#[tokio::test]
async fn reassert_waits_for_the_shared_selector_serial_lock() {
    let config_value = reassert_config("node-a");
    let (rt, _dir, sink, _observer) = reassert_runtime(&config_value, ab_tags(), BTreeMap::new());
    let config: UserConfig = serde_json::from_value(config_value).unwrap();
    let my_gen = rt.gate.generation();
    let guard = rt.switch_serial.lock().await;
    let rt_for_task = Arc::clone(&rt);
    let task = tokio::spawn(async move {
        rt_for_task
            .reassert_selector_selection(&config, my_gen)
            .await
    });
    tokio::task::yield_now().await;
    assert!(sink.calls().is_empty(), "共享锁未释放前不得 PUT");
    drop(guard);
    let outcome = task.await.expect("reassert task");
    assert!(matches!(outcome.stage1, Stage1Outcome::Applied { .. }));
    assert_eq!(
        sink.calls(),
        vec![("proxy-selector".to_string(), "A".to_string())]
    );
}

/// **不变式②**：选中的是**未登录**的账号制 TS 全隧道出口 → 本轮 PUT 的必须是 `direct`（不是那个
/// 连不上的 TS tag），且 **PUT 成功之后**才置让位 flag。
///
/// 后半条是「flag 与 selector 不得脱节」的唯一保证：先置 flag 再 PUT，PUT 失败时 UI 会显示「已让位
/// 直连」而 selector 实际仍指着未就绪的 TS 出口 —— 用户看到的和跑着的是两回事。
///
/// **变异锁**：① 把 `member_tag` 恒取 `tag`（删掉 `want_direct` 分支）→ 第一段断言 PUT 到 TS tag 转红；
/// ② 把 `mark_login_fallback_engaged` 挪到 `hot_switch_selector` 之前/之外（无条件置）→ 第二段
/// 「全失败仍不置 flag」转红。
#[tokio::test]
async fn reassert_yields_to_direct_when_ts_exit_never_logged_in() {
    // ── 成功腿：PUT direct + 置 flag + emit ──
    let tags = BTreeMap::from([("ts1".to_string(), "组网出口".to_string())]);
    let (rt, _dir, sink, observer) =
        reassert_runtime(&ts_fallback_config(), tags.clone(), BTreeMap::new());
    let fb = observer.mesh_login_fallback;
    let cfg: UserConfig = serde_json::from_value(ts_fallback_config()).unwrap();
    let my_gen = rt.gate.generation();
    rt.reassert_selector_selection(&cfg, my_gen).await;
    assert_eq!(
        sink.calls(),
        vec![("proxy-selector".to_string(), "direct".to_string())],
        "未登录的 TS 出口：PUT 的必须是 direct，不是连不上的 TS tag"
    );
    assert!(rt.login_fallback_engaged(), "PUT 成功 → 让位 flag 必置");
    assert_eq!(
        fb.lock().unwrap().as_slice(),
        &[(true, Some("组网出口".to_string()))],
        "首次让位 emit 一次"
    );

    // ── 失败腿：PUT 全失败 → 绝不置 flag（flag 与 selector 同进退）──
    let (rt2, dir2, sink2, observer) =
        reassert_runtime(&ts_fallback_config(), tags, BTreeMap::new());
    let fb2 = observer.mesh_login_fallback;
    sink2
        .fail_first
        .store(ProxyRuntime::REASSERT_MAX_ROUNDS as u32, Ordering::SeqCst);
    let my_gen2 = rt2.gate.generation();
    rt2.reassert_selector_selection(&cfg, my_gen2).await;
    assert_eq!(
        sink2.calls().len(),
        ProxyRuntime::REASSERT_MAX_ROUNDS,
        "管理 API 一直不就绪 → 跑满重试轮数"
    );
    assert!(
        !rt2.login_fallback_engaged(),
        "PUT 从未成功 → 绝不置让位 flag（否则 UI 说直连、selector 指着 TS 出口）"
    );
    assert!(fb2.lock().unwrap().is_empty(), "未让位成功 → 零 emit");
    let _ = std::fs::remove_dir_all(&dir2);
}

/// **不变式③**：起核窗口内用户已热切到别的节点 → 重试轮必须跟**最新**的 `selectedServerId`，
/// 绝不能把它 revert 回起核那一刻的旧节点。
///
/// 首轮 PUT 注入失败 → 退避 300ms；退避期间外部把 `current_config` 改成 `node-b`；第二轮必须 PUT `B`。
///
/// **变异锁**：把每轮的 `current_config` 现读提到循环**外**（只读一次）→ 第二次 PUT 仍是 `A` → 转红。
#[tokio::test]
async fn reassert_follows_latest_selection_across_retries() {
    let (rt, _dir, sink, _observer) =
        reassert_runtime(&reassert_config("node-a"), ab_tags(), BTreeMap::new());
    sink.fail_first.store(1, Ordering::SeqCst); // 首轮失败 → 进退避重试腿
    let cfg: UserConfig = serde_json::from_value(reassert_config("node-a")).unwrap();
    let my_gen = rt.gate.generation();
    let rt2 = Arc::clone(&rt);
    // 退避窗口（300ms）内热切到 node-b。
    let switcher = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        *rt2.current_config.write().unwrap() = Some(reassert_config("node-b"));
    });
    rt.reassert_selector_selection(&cfg, my_gen).await;
    switcher.await.unwrap();
    assert_eq!(
        sink.calls(),
        vec![
            ("proxy-selector".to_string(), "A".to_string()),
            ("proxy-selector".to_string(), "B".to_string()),
        ],
        "重试轮必须跟最新选中节点（B），不得把用户刚切的选择 revert 回起核时的 A"
    );
}

/// Follow-default selectors are reasserted to proxy-selector so cached fixed
/// choices cannot survive a new reference. Disabled rules are still untouched.
#[tokio::test]
async fn reassert_rule_selectors_restores_follow_default_without_pinning_leaf() {
    let mut cfg = reassert_config("node-a");
    cfg["customRules"] = serde_json::json!([
        { "id": "r1", "type": "domain", "values": ["x.com"], "action": "proxy",
          "enabled": true, "targetServerId": "node-b" },
        { "id": "r2", "type": "domain", "values": ["y.com"], "action": "proxy",
          "enabled": true },
        { "id": "r3", "type": "domain", "values": ["z.com"], "action": "proxy",
          "enabled": false, "targetServerId": "node-b" }
    ]);
    cfg["appRules"] = serde_json::json!([
        { "appId": "app1", "action": "proxy", "enabled": true, "targetServerId": "node-a" }
    ]);
    let rule_target = BTreeMap::from([
        (
            "custom:r1".to_string(),
            RuleTargetEntry {
                selector_tag: "rule-sel-r1 (1)".into(), // 撞名去重后的真实 tag
                member_tag: "B".into(),
            },
        ),
        (
            "custom:r2".to_string(),
            RuleTargetEntry {
                selector_tag: "rule-sel-r2".into(),
                member_tag: "proxy-selector".into(),
            },
        ),
        (
            "custom:r3".to_string(),
            RuleTargetEntry {
                selector_tag: "rule-sel-r3".into(),
                member_tag: "B".into(),
            },
        ),
        (
            "app:app1".to_string(),
            RuleTargetEntry {
                selector_tag: "rule-sel-app-app1".into(),
                member_tag: "A".into(),
            },
        ),
    ]);
    let (rt, _dir, sink, _observer) = reassert_runtime(&cfg, ab_tags(), rule_target);
    let uc: UserConfig = serde_json::from_value(cfg).unwrap();
    let my_gen = rt.gate.generation();
    rt.reassert_selector_selection(&uc, my_gen).await;
    assert_eq!(
        sink.calls(),
        vec![
            ("proxy-selector".to_string(), "A".to_string()),
            ("rule-sel-r1 (1)".to_string(), "B".to_string()),
            ("rule-sel-r2".to_string(), "proxy-selector".to_string()),
            ("rule-sel-app-app1".to_string(), "A".to_string()),
        ],
        "restore enabled fixed and follow-default selectors using generated tags"
    );
}

/// **不变式⑤（行为门，非结构门）**：续延（失效解锁缓存 + 重探出口 IP）必须**晚于** reassert 的
/// 每一次 PUT。
///
/// 早于则 boot 窗口内起跑的解锁检测轮 / 出口 IP 探测量的还是**旧出口**，其脏结果会被当新鲜数据
/// commit 进缓存（epoch 守卫对这次翻转失明）—— 这正是 上游 F-C 修的东西。判据是 PUT 那一刻抄下来
/// 的续延计数：全为 0 ⟺ 每次 PUT 都发生在续延之前（只看终态验不出顺序）。
///
/// **变异锁**：把 `spawn_reassert_selector_selection` 里的续延从 `ReassertSettledGuard` 改成
/// 「先 `me.after_selector_reasserted(my_gen)` 再 await reassert」→ 观测值变成 `[1]` → 转红。
#[tokio::test]
async fn continuation_runs_strictly_after_reassert_puts() {
    let (rt, _dir, sink, observer) =
        reassert_runtime(&reassert_config("node-a"), ab_tags(), BTreeMap::new());
    let (inval, refresh) = (observer.unlock_invalidations, observer.exit_ip_refreshes);
    *sink.invalidation_probe.lock().unwrap() = Some(Arc::clone(&inval));
    let uc: UserConfig = serde_json::from_value(reassert_config("node-a")).unwrap();
    let my_gen = rt.gate.generation();
    rt.spawn_reassert_selector_selection(uc, my_gen);
    // 后台腿：轮询等它跑完（无 PUT 失败 ⇒ 单轮即结束，这里给足余量）。
    for _ in 0..100 {
        if !inval.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        sink.calls(),
        vec![("proxy-selector".to_string(), "A".to_string())],
        "前提：校正确实 PUT 过"
    );
    assert_eq!(
        sink.observed_invalidations.lock().unwrap().as_slice(),
        &[0],
        "每次 PUT 的那一刻续延都还没跑过（续延必须严格晚于校正）"
    );
    assert_eq!(
        inval.lock().unwrap().as_slice(),
        &[(true, false)],
        "续延跑且只跑一次，参数为 running=true / exit_blocked=false"
    );
    assert_eq!(
        refresh.lock().unwrap().as_slice(),
        &[true],
        "出口 IP 重探同样只在续延里排一次（留在主链上则探到的是校正前的旧出口）"
    );
}

#[tokio::test]
async fn tun_reassert_releases_the_settle_gate_when_correction_finishes() {
    for (platform, mode) in [
        (Platform::Android, "systemProxy"),
        (Platform::Ios, "tun"),
        (Platform::Linux, "tun"),
    ] {
        let (rt, _dir) = test_runtime_on(platform);
        mark_running(&rt);
        let sink = Arc::new(TestPutSink::default());
        *rt.management_api_stub.lock().unwrap() = Some(sink.clone());
        *rt.switch_snapshot.write().unwrap() = Some(SwitchSnapshot {
            id_to_tag: ab_tags(),
            ..Default::default()
        });
        let invalidations = Arc::new(Mutex::new(Vec::new()));
        let refreshes: ExitIpRefreshes = Arc::new(Mutex::new(Vec::new()));
        RecordingErrorEmitter {
            unlock_invalidations: Arc::clone(&invalidations),
            exit_ip_refreshes: Arc::clone(&refreshes),
            ..Default::default()
        }
        .install_with_unlock_observer(&rt);
        let mut cfg = reassert_config("node-a");
        cfg["proxyModeType"] = serde_json::json!(mode);
        let epoch = rt.network_settle.settled_epoch().unwrap();
        {
            let _continuation = invalidations.lock().unwrap();
            rt.spawn_reassert_selector_selection(
                serde_json::from_value(cfg).unwrap(),
                rt.gate.generation(),
            );
            assert_eq!(rt.network_settle.pending(), 1, "{platform:?}");
        }
        tokio::time::timeout(Duration::from_secs(3), rt.wait_for_network_settled())
            .await
            .expect("selector correction releases the settle gate");
        assert_eq!(sink.calls(), [("proxy-selector".into(), "A".into())]);
        assert_eq!(*invalidations.lock().unwrap(), [(true, false)]);
        assert_eq!(*refreshes.lock().unwrap(), [true]);
        assert_eq!(
            rt.network_settle.settled_epoch(),
            Some(epoch + 1),
            "{platform:?}"
        );
    }
}

#[tokio::test]
async fn completed_stop_keeps_its_refresh_when_old_reassert_resumes() {
    let mut cfg = reassert_config("node-a");
    cfg["proxyModeType"] = serde_json::json!("tun");
    let (rt, _dir) = test_runtime();
    mark_running(&rt);
    *rt.management_api_stub.lock().unwrap() = Some(Arc::new(TestPutSink::default()));
    *rt.switch_snapshot.write().unwrap() = Some(SwitchSnapshot {
        id_to_tag: ab_tags(),
        ..Default::default()
    });
    let refreshes: ExitIpRefreshes = Arc::new(Mutex::new(Vec::new()));
    let saved_generation = rt.gate.generation();
    let weak = Arc::downgrade(&rt);
    RecordingErrorEmitter {
        exit_ip_refreshes: Arc::clone(&refreshes),
        unlock_invalidation_hook: Some(Arc::new(move |running| {
            assert!(running);
            let rt = weak.upgrade().unwrap();
            // Model a Stop claiming and publishing while old reassert is at
            // the earlier invalidation callback, before it can schedule IP.
            rt.bump_generation();
            let _generation = rt.gate.lock_generation_publication();
            rt.schedule_exit_ip_refresh(false);
        })),
        ..Default::default()
    }
    .install_with_unlock_observer(&rt);
    rt.spawn_reassert_selector_selection(serde_json::from_value(cfg).unwrap(), saved_generation);
    // The guard is taken before spawn and held through the continuation.
    tokio::time::timeout(Duration::from_secs(3), rt.wait_for_network_settled())
        .await
        .expect("selector continuation finishes without a recursive publication lock");
    assert!(rt.gate.generation() > saved_generation);
    assert_eq!(*refreshes.lock().unwrap(), vec![false]);
}

/// **不变式⑥**：reassert 中途 panic → 续延**仍必须跑**（= 上游 `.finally()` 的语义）。
///
/// 丢了续延的后果是静默的：解锁缓存永不失效，boot 窗口那轮经旧出口探到的脏结果永久留在缓存里，
/// 没有任何日志或 UI 迹象。
///
/// **变异锁**：把 `let _settled = ReassertSettledGuard(...)` 换成「await 之后直接调
/// `me.after_selector_reasserted(my_gen)`」→ panic 展开跳过该行 → 续延零次 → 转红。
#[tokio::test]
async fn continuation_still_runs_when_reassert_panics() {
    let mut cfg = reassert_config("node-a");
    cfg["proxyModeType"] = serde_json::json!("tun");
    let (rt, _dir, sink, observer) = reassert_runtime(&cfg, ab_tags(), BTreeMap::new());
    let (inval, refresh) = (observer.unlock_invalidations, observer.exit_ip_refreshes);
    let epoch = rt.network_settle.settled_epoch().unwrap();
    sink.panic_on_put.store(true, Ordering::SeqCst);
    let uc: UserConfig = serde_json::from_value(cfg).unwrap();
    let my_gen = rt.gate.generation();
    // panic 的 backtrace 噪音对本门无意义，压掉（退场时还原，不影响并发跑的其它测试的默认 hook）。
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    rt.spawn_reassert_selector_selection(uc, my_gen);
    let settled = tokio::time::timeout(Duration::from_secs(3), rt.wait_for_network_settled()).await;
    std::panic::set_hook(prev);
    settled.expect("a panicking TUN reassert must release the settle gate");
    assert_eq!(rt.network_settle.settled_epoch(), Some(epoch + 1));
    assert!(sink.calls().is_empty(), "前提：PUT 在记录前就 panic 了");
    assert_eq!(
        inval.lock().unwrap().as_slice(),
        &[(true, false)],
        "reassert panic 也必须跑续延（Drop 守卫 = 上游的 .finally()）"
    );
    assert_eq!(
        refresh.lock().unwrap().as_slice(),
        &[true],
        "续延的两件事同进退：panic 腿也必须排出口 IP 重探"
    );
}

/// V6：非 TUN 的起核校正不占网络稳定门，订阅补更若抢先拿到 `switch_serial` 会见到未校正并进退避。
/// 补更改为先等本代校正结束（有上限），等待期间不持锁。
#[tokio::test]
async fn subscription_catchup_waits_for_the_generation_reassert() {
    let (rt, _dir, sink, _observer) =
        reassert_runtime(&reassert_config("node-a"), ab_tags(), BTreeMap::new());
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "A")]);
    let my_gen = rt.gate.generation();
    rt.status.write().unwrap().main_generation = my_gen;
    let uc: UserConfig = serde_json::from_value(reassert_config("node-a")).unwrap();
    let held = rt.switch_serial.lock().await;
    rt.spawn_reassert_selector_selection(uc, my_gen);
    tokio::time::timeout(Duration::from_secs(1), rt.wait_for_network_settled())
        .await
        .expect("a non-TUN reassert does not hold the settle gate");
    let limit = Duration::from_secs(20);
    assert!(
        tokio::time::timeout(
            Duration::from_millis(100),
            rt.wait_for_selector_reasserted(limit)
        )
        .await
        .is_err(),
        "the reassert is still in flight"
    );
    drop(held);
    tokio::time::timeout(
        Duration::from_secs(3),
        rt.wait_for_selector_reasserted(limit),
    )
    .await
    .expect("the wait ends with the reassert");
    assert!(rt.selector_reconcile.is_calibrated(my_gen));
}

fn group(tag: &str, selected: &str) -> GroupSelection {
    GroupSelection {
        tag: tag.to_string(),
        selected: selected.to_string(),
    }
}

/// **本缺陷的正身**：PUT 成功、生成产物也自洽，但核**运行期**仍停在 `cache_file` 的旧选择上
/// （真机血证：盘上 Hk01、`proxy-selector.default = "Hk01"`、核实走 `Tailscale`）。
///
/// `attest_selected_exit` 对这一幕恒判 `Match`（它比的是两份同源的意图）；本轴必须判出 drift。
///
/// **变异锁**：把 `attest_runtime_selection` 里 `got != member_tag` 改成 `false`（或整支直接返
/// `Match`）→ 转红。
#[test]
fn runtime_selection_drift_is_caught_where_static_attest_is_blind() {
    let got = attest_runtime_selection(
        &applied("Hk01", &[]),
        Some(&[group(PROXY_SELECTOR_TAG, "Tailscale")]),
    );
    match got {
        SelectorAttestation::GlobalDrift {
            want,
            got,
            rule_drifts,
        } => {
            assert_eq!(
                (want.as_str(), got.as_str(), rule_drifts),
                ("Hk01", "Tailscale", 0)
            );
        }
        other => panic!(
            "运行期分叉必须判 GlobalDrift，实得 {}",
            other.user_message()
        ),
    }
    // 对照：同一份意图下运行期确实是 Hk01 → 零告警（假阳性会让整条通道失信）。
    assert!(matches!(
        attest_runtime_selection(
            &applied("Hk01", &[]),
            Some(&[group(PROXY_SELECTOR_TAG, "Hk01")])
        ),
        SelectorAttestation::Match
    ));
}

/// **「没证据」不得报成「有问题」**：读不到快照（`None`）/ 快照里查无 `proxy-selector` → 判 `Match`。
///
/// 反过来做（读不到就报）会让每次管理 API 抖动都弹一条「流量没走选中节点」，而那一侧本来就已由
/// `PutExhausted` 腿覆盖 —— 同因异名的重复告警是把整条通道推向被无视的最快路径。
///
/// **变异锁**：把 `let Some(groups) = groups else { return Match }` 改成 `unwrap_or_default()`
/// （空切片继续往下走）→ 仍是 Match，本条不红；改成「读不到就 GlobalDrift」→ 两条断言都转红。
#[test]
fn unobservable_runtime_selection_stays_silent() {
    assert!(
        matches!(
            attest_runtime_selection(&applied("Hk01", &[]), None),
            SelectorAttestation::Match
        ),
        "读不到运行期快照 ≠ 出口走错"
    );
    assert!(
        matches!(
            attest_runtime_selection(
                &applied("Hk01", &[]),
                Some(&[group("some-other-group", "whatever")])
            ),
            SelectorAttestation::Match
        ),
        "快照里查无 proxy-selector ≠ 出口走错"
    );
}

/// **两条放弃腿必须变成用户可见信号**（此前只有 `log::warn`）：它们就是「selector 原样停在
/// cache_file 旧选择上」的那个状态。且它们**不依赖读回**（`groups=None` 照报）——管理 API 正是
/// 在这两腿下最可能读不到。
///
/// **变异锁**：把 `UnresolvedTag` / `PutExhausted` 任一支改成返 `Match`（= 退回只写日志）→ 转红。
#[test]
fn reassert_giveup_legs_are_reported_even_without_readback() {
    match attest_runtime_selection(
        &ReassertOutcome {
            stage1: Stage1Outcome::UnresolvedTag {
                selected_id: "node-x".into(),
            },
            rule_intents: Vec::new(),
        },
        None,
    ) {
        SelectorAttestation::NeverReasserted { selected_id } => {
            assert_eq!(selected_id, "node-x")
        }
        other => panic!("解析不出 tag 必须报，实得 {}", other.user_message()),
    }
    match attest_runtime_selection(
        &ReassertOutcome {
            stage1: Stage1Outcome::PutExhausted {
                member_tag: "Hk01".into(),
            },
            rule_intents: Vec::new(),
        },
        None,
    ) {
        SelectorAttestation::ReassertFailed { member_tag } => assert_eq!(member_tag, "Hk01"),
        other => panic!("PUT 跑满仍失败必须报，实得 {}", other.user_message()),
    }
    // 主动退场（核已停 / 世代已变）**不是**缺陷：那个核已经不是用户在看的那个了。
    assert!(matches!(
        attest_runtime_selection(
            &ReassertOutcome {
                stage1: Stage1Outcome::Abandoned,
                rule_intents: Vec::new(),
            },
            None
        ),
        SelectorAttestation::Match
    ));
}

/// 分流规则侧同轴：全局对上了、但 rule-sel 停在别处 → 仍要报（`RuleDrift`）；全局也错时并进
/// `GlobalDrift` 的计数，**不刷两条**（`error_code` 是单槽，后来的会把前一条挤掉）。
///
/// **变异锁**：删 `reassert_rule_selectors` 的返回值收集（intents 恒空）→ 第一段的 count 变 0 →
/// 转红；把 `rule_drifts.len()` 写死 0 → 第二段转红。
#[test]
fn rule_selector_drift_is_on_the_same_axis() {
    match attest_runtime_selection(
        &applied("Hk01", &[("rule-sel-r1", "Jp02"), ("rule-sel-r2", "Hk01")]),
        Some(&[
            group(PROXY_SELECTOR_TAG, "Hk01"),
            group("rule-sel-r1", "Tailscale"),
            group("rule-sel-r2", "Hk01"),
        ]),
    ) {
        SelectorAttestation::RuleDrift {
            count,
            sample_tag,
            want,
            got,
        } => {
            assert_eq!(count, 1, "只有 r1 分叉");
            assert_eq!(
                (sample_tag.as_str(), want.as_str(), got.as_str()),
                ("rule-sel-r1", "Jp02", "Tailscale")
            );
        }
        other => panic!("规则出口分叉必须报，实得 {}", other.user_message()),
    }
    match attest_runtime_selection(
        &applied("Hk01", &[("rule-sel-r1", "Jp02")]),
        Some(&[
            group(PROXY_SELECTOR_TAG, "Tailscale"),
            group("rule-sel-r1", "Tailscale"),
        ]),
    ) {
        SelectorAttestation::GlobalDrift { rule_drifts, .. } => assert_eq!(
            rule_drifts, 1,
            "全局与规则同时分叉 → 并成一条，规则数并进计数"
        ),
        other => panic!("全局分叉优先报，实得 {}", other.user_message()),
    }
}

/// **组合路径**（§K7.1：光测纯函数、光测 emit 都不够）：`Applied` + 桩里摆一份分叉的运行期快照
/// → 真 emit `event:proxyError`（`EXIT_MISMATCH`）+ 落 `status.error_code`，且**不把核标成未运行**。
///
/// **变异锁**：把 `attest_runtime_selector` 的告警腿改成 `log::warn!` → 零事件 → 转红（退回静默）。
#[tokio::test]
async fn attest_runtime_selector_emits_and_keeps_running() {
    let (rt, _dir, sink, events) =
        reassert_runtime_watching_errors(&reassert_config("node-a"), ab_tags(), BTreeMap::new());
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "Tailscale")]);
    let my_gen = rt.gate.generation();

    rt.attest_runtime_selector(
        &applied("A", &[]),
        my_gen,
        rt.selector_reconcile.intent_generation(),
    )
    .await;

    let got = events.lock().unwrap().clone();
    assert_eq!(
        got.len(),
        1,
        "运行期分叉必须发一条 proxyError，实得 {got:?}"
    );
    assert_eq!(got[0].1, code::EXIT_MISMATCH);
    assert!(
        got[0].0.contains("Tailscale"),
        "文案须点名实际出口：{}",
        got[0].0
    );
    assert!(rt.status().running, "核确在跑 → 不得标成未运行");
    assert_eq!(rt.status().error_code.as_deref(), Some(code::EXIT_MISMATCH));
}

/// 一致 → **零告警**；且世代已变时**整段退场**（读到什么都不是「用户在看的那个核」的事实）。
///
/// **变异锁**：删 `attest_runtime_selector` 的世代/存活守卫 → 第二段转红（对着换代后的核报了一条）。
#[tokio::test]
async fn attest_runtime_selector_silent_when_consistent_or_superseded() {
    let (rt, _dir, sink, events) =
        reassert_runtime_watching_errors(&reassert_config("node-a"), ab_tags(), BTreeMap::new());
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "A")]);
    let my_gen = rt.gate.generation();
    rt.attest_runtime_selector(
        &applied("A", &[]),
        my_gen,
        rt.selector_reconcile.intent_generation(),
    )
    .await;
    assert!(
        events.lock().unwrap().is_empty(),
        "运行期一致不得告警，实得 {:?}",
        events.lock().unwrap()
    );

    // 世代已变：即便快照分叉、即便终局是放弃腿，也一律不报。
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "Tailscale")]);
    rt.attest_runtime_selector(
        &applied("A", &[]),
        my_gen.wrapping_add(1),
        rt.selector_reconcile.intent_generation(),
    )
    .await;
    rt.attest_runtime_selector(
        &ReassertOutcome {
            stage1: Stage1Outcome::PutExhausted {
                member_tag: "A".into(),
            },
            rule_intents: Vec::new(),
        },
        my_gen.wrapping_add(1),
        rt.selector_reconcile.intent_generation(),
    )
    .await;
    assert!(
        events.lock().unwrap().is_empty(),
        "世代已变 → 整段退场，实得 {:?}",
        events.lock().unwrap()
    );
}

/// **终局必须真从校正腿带出来**（而不是自证自己另算一份）：管理 API 一直不就绪 → 跑满重试 →
/// `PutExhausted{member_tag}`，且 tag 是最后一轮的**最新**意图。
///
/// 这是「放弃腿此前只写 log」那个洞的正身：终局若还是 `()`，调用方无从分辨成功与放弃。
///
/// **变异锁**：把 stage 1 里 `stage1 = Stage1Outcome::PutExhausted{...}` 那行删掉（回到只在函数
/// 开头设一次初值）→ `member_tag` 变空串 → 转红。
#[tokio::test]
async fn reassert_outcome_reports_put_exhaustion_with_latest_intent() {
    let (rt, _dir, sink, _events) =
        reassert_runtime_watching_errors(&reassert_config("node-a"), ab_tags(), BTreeMap::new());
    sink.fail_first
        .store(ProxyRuntime::REASSERT_MAX_ROUNDS as u32, Ordering::SeqCst);
    let cfg: UserConfig = serde_json::from_value(reassert_config("node-a")).unwrap();
    let my_gen = rt.gate.generation();

    let outcome = rt.reassert_selector_selection(&cfg, my_gen).await;

    match outcome.stage1 {
        Stage1Outcome::PutExhausted { member_tag } => assert_eq!(
            member_tag, "A",
            "跑满退出时终局须带最后一轮的意图 tag（供文案点名）"
        ),
        _ => panic!("PUT 全失败必须留下 PutExhausted 终局"),
    }
    assert_eq!(
        sink.calls().len(),
        ProxyRuntime::REASSERT_MAX_ROUNDS,
        "前提：确实跑满了重试轮"
    );
}

/// 解析不出 tag（选中节点不在运行核 tag 映射里）→ `UnresolvedTag`，**且一次 PUT 都不发**。
///
/// **变异锁**：把该腿的 `stage1 = Stage1Outcome::UnresolvedTag{...}` 删掉 → 终局退化成
/// `PutExhausted{member_tag: ""}` → 转红。
#[tokio::test]
async fn reassert_outcome_reports_unresolved_tag_without_putting() {
    // tag 映射里只有 node-b，选中的却是 node-a。
    let (rt, _dir, sink, _events) = reassert_runtime_watching_errors(
        &reassert_config("node-a"),
        BTreeMap::from([("node-b".to_string(), "B".to_string())]),
        BTreeMap::new(),
    );
    let cfg: UserConfig = serde_json::from_value(reassert_config("node-a")).unwrap();
    let my_gen = rt.gate.generation();

    let outcome = rt.reassert_selector_selection(&cfg, my_gen).await;

    match outcome.stage1 {
        Stage1Outcome::UnresolvedTag { selected_id } => assert_eq!(selected_id, "node-a"),
        _ => panic!("tag 解析不出必须留下 UnresolvedTag 终局（此前只有一行 log::warn）"),
    }
    assert!(
        sink.calls().is_empty(),
        "从未解析出 tag → 一次 PUT 都不该发"
    );
}

/// F5-1：只有 `proxy-selector` 的 PUT 读回与写入一致，本代内核才算已校正；校正失败、读回不符、
/// 读不到或换了新一代内核，都保持未校正，强制经代理的订阅拉取因此拿不到见证。
#[tokio::test]
async fn reassert_calibrates_the_generation_only_after_readback_matches() {
    let cfg: UserConfig = serde_json::from_value(reassert_config("node-a")).unwrap();
    let only_b = BTreeMap::from([("node-b".to_string(), "B".to_string())]);
    for (tags, readback, calibrated) in [
        (ab_tags(), Some("A"), true),
        (ab_tags(), Some("B"), false),
        (ab_tags(), None, false),
        (only_b, Some("A"), false),
    ] {
        let (rt, _dir, sink, _events) =
            reassert_runtime_watching_errors(&reassert_config("node-a"), tags, BTreeMap::new());
        *sink.groups.lock().unwrap() =
            readback.map(|selected| vec![group(PROXY_SELECTOR_TAG, selected)]);
        let my_gen = rt.gate.generation();
        assert!(!rt.selector_reconcile.is_calibrated(my_gen));
        rt.reassert_selector_selection(&cfg, my_gen).await;
        assert_eq!(
            rt.selector_reconcile.is_calibrated(my_gen),
            calibrated,
            "readback {readback:?}"
        );
        if calibrated {
            let next = rt.bump_generation();
            assert!(
                !rt.selector_reconcile.is_calibrated(next),
                "a new core replays its selector cache again"
            );
        }
    }
}

/// V1：起核校正没成功时，同一代内显式切换节点在持锁读回一致后也为本代置位；读回不符不置位，
/// 新一代内核仍从未校正开始。
#[tokio::test]
async fn explicit_selection_calibrates_the_generation_only_after_readback_matches() {
    for (readback, calibrated) in [("Node B", true), ("Node A", false)] {
        let (rt, _dir, sink, running) = explicit_selection_fixture();
        let mut disk = running.clone();
        disk["selectedServerId"] = serde_json::json!("node-b");
        rt.config.save_full(&disk).unwrap();
        *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, readback)]);
        let my_gen = rt.gate.generation();
        assert!(!rt.selector_reconcile.is_calibrated(my_gen));
        let intent = rt.register_selector_intent();

        let outcome = rt
            .switch_selected_server_if_current("node-b", intent)
            .await
            .unwrap();
        assert_eq!(
            outcome == Some(SwitchOutcome::HotSwitched),
            calibrated,
            "readback {readback}"
        );
        assert_eq!(
            rt.selector_reconcile.is_calibrated(my_gen),
            calibrated,
            "readback {readback}"
        );
        if calibrated {
            let next = rt.bump_generation();
            assert!(!rt.selector_reconcile.is_calibrated(next));
        }
    }
}

/// **接线门**：阶段 2 尝试过的 rule-sel 意图必须原样带回终局 —— 否则读回来也没东西可对账。
///
/// **变异锁**：把 `reassert_rule_selectors` 的 `intents.extend(...)` 改回丢弃返回值 → 转红。
#[tokio::test]
async fn reassert_outcome_carries_rule_intents_for_readback() {
    let mut cfg = reassert_config("node-a");
    cfg["customRules"] = serde_json::json!([
        { "id": "r1", "type": "domain", "values": ["x.com"], "action": "proxy",
          "enabled": true, "targetServerId": "node-b" }
    ]);
    let rule_target = BTreeMap::from([(
        "custom:r1".to_string(),
        RuleTargetEntry {
            selector_tag: "rule-sel-r1 (1)".into(),
            member_tag: "B".into(),
        },
    )]);
    let (rt, _dir, _sink, _events) = reassert_runtime_watching_errors(&cfg, ab_tags(), rule_target);
    let uc: UserConfig = serde_json::from_value(cfg).unwrap();
    let my_gen = rt.gate.generation();

    let outcome = rt.reassert_selector_selection(&uc, my_gen).await;

    assert_eq!(
        outcome.rule_intents,
        vec![("rule-sel-r1 (1)".to_string(), "B".to_string())],
        "rule-sel 的意图必须带回（含撞名去重后缀），否则读回对账无从下手"
    );
}

/// **接线门（行为型）**：`spawn_reassert_selector_selection` 必须在校正之后真跑一次自证，
/// 且自证**排在续延之后**（续延不为一次只读观测多等一个 gRPC 往返，最坏 3s 快照超时）。
///
/// 判据：**告警发出的那一刻**续延（解锁失效）已经跑过 —— 只看「两件事都发生了」验不出顺序，
/// 而后台腿里两者可能只隔微秒，轮询采样必然 flaky。故在 `emit_proxy_error` 里给续延拍照
/// （`error_seen_invalidations`），断言拍到的是 1。
///
/// **变异锁**：① 删 `spawn_reassert_selector_selection` 里的 `me.attest_runtime_selector(...)` →
/// 零告警 → 转红；② 把内层作用域去掉（守卫活到 task 末尾，续延晚于自证）→ 拍到 0 → 转红。
#[tokio::test]
async fn spawn_runs_attestation_after_continuation() {
    let (rt, _dir) = test_runtime();
    let events: ErrorEvents = Arc::new(Mutex::new(Vec::new()));
    let inval: UnlockInvalidations = Arc::new(Mutex::new(Vec::new()));
    let seen: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
    RecordingErrorEmitter {
        events: Arc::clone(&events),
        unlock_invalidations: Arc::clone(&inval),
        error_seen_invalidations: Arc::clone(&seen),
        ..Default::default()
    }
    .install_with_unlock_observer(&rt);
    let sink = Arc::new(TestPutSink::default());
    // PUT 成功（默认），但运行期快照分叉 → 自证必报。
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "Tailscale")]);
    *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
    mark_running(&rt);
    let cfg = reassert_config("node-a");
    let uc: UserConfig = serde_json::from_value(cfg.clone()).unwrap();
    *rt.switch_snapshot.write().unwrap() = Some(SwitchSnapshot {
        mesh_mode_ready: false,
        dashboard_mode_selector: false,
        id_to_tag: ab_tags(),
        fingerprints: node_fingerprints::modified_table(&uc.servers),
        dirty_fingerprints: node_fingerprints::dirty_table(&uc.servers),
        ..Default::default()
    });
    *rt.current_config.write().unwrap() = Some(cfg);
    let my_gen = rt.gate.generation();

    rt.spawn_reassert_selector_selection(uc, my_gen);
    for _ in 0..100 {
        if !events.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let got = events.lock().unwrap().clone();
    assert_eq!(got.len(), 1, "spawn 腿必须真跑一次运行期自证，实得 {got:?}");
    assert_eq!(got[0].1, code::EXIT_MISMATCH);
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        &[1],
        "告警那一刻续延必须已经恰好跑过一次（自证不得挡在校正续延前面）"
    );
}

// ══════════════ §15：测速 dirty 波前预筛的指纹开口 ══════════════

/// `speed_probe_targets` 必须带出**起核时刻的节点指纹表**（dirty 波前预筛的唯一诚实判据）。
///
/// 消费侧要判「运行核里的这个节点还是不是用户现在配置的那个」，只能拿指纹比 —— 而
/// `pending_changes()` 的 `updated` 是 **id 交集**（不是指纹比对），拿它当 dirty 会把每个既有节点
/// 全判脏。故必须把指纹本身开口子带出来。
///
/// **变异锁**：删掉 `fingerprints` 的透传（填 `BTreeMap::new()`）→ 第二条断言转红；
/// 把它接成 `id_to_tag` → 值不符转红。
#[test]
fn speed_probe_targets_carry_running_core_fingerprints() {
    let (rt, _dir) = test_runtime();
    *rt.status.write().unwrap() = ProxyStatus {
        running: true,
        ..Default::default()
    };
    *rt.switch_snapshot.write().unwrap() = Some(SwitchSnapshot {
        mesh_mode_ready: false,
        dashboard_mode_selector: false,
        id_to_tag: BTreeMap::from([("id-a".to_string(), "东京 03".to_string())]),
        // 全维表（喂重启判据 + pending modified）与 5 维表（喂测速 dirty）刻意填成不同值：
        // 带错哪一张，下面的断言立刻说话。
        fingerprints: BTreeMap::from([("id-a".to_string(), "全维-a".to_string())]),
        dirty_fingerprints: BTreeMap::from([("id-a".to_string(), "fp-a".to_string())]),
        probe_pool_ports: vec![41001, 41002],
        ..Default::default()
    });

    let t = rt.speed_probe_targets().expect("核在跑 + 池非空 → Some");
    assert_eq!(t.pool_ports, vec![41001, 41002]);
    assert_eq!(
        t.fingerprints.get("id-a").map(String::as_str),
        Some("fp-a"),
        "必须带出 **5 维** dirty 表：带成全维表 → 与测速「新」侧公式不同 → 恒不等 → 全员恒 dirty"
    );
    assert_eq!(t.id_to_tag.get("id-a").map(String::as_str), Some("东京 03"));
    rt.switch_snapshot
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .probe_pool_ports
        .clear();
    assert!(rt.speed_probe_targets().is_none());
    assert_eq!(rt.speed_node_fingerprints(), t.fingerprints);
}

// ══════════════════════════════════════════════════════════════════════════════
// 自动换节点心跳「选中节点须真实存在」守卫（item 10）
// ══════════════════════════════════════════════════════════════════════════════

/// **item 10 · 心跳守卫谓词**（上游 `AutoSwitchService.runHeartbeat`:113-116）真值表。
///
/// **变异锁**：谓词恒 true → 「direct/悬挂 → false」断言转红（direct 网络抖动误切回归）；
/// 恒 false → 「真实节点 → true」断言转红（正常节点心跳被永久跳过）。
#[test]
fn selected_server_present_truth_table() {
    let real = serde_json::json!({
        "selectedServerId": "a",
        "servers": [{ "id": "a" }, { "id": "b" }]
    });
    assert!(
        selected_server_present(&real),
        "选中真实节点 → true（放行心跳）"
    );

    let direct = serde_json::json!({
        "selectedServerId": "__direct__",
        "servers": [{ "id": "a" }]
    });
    assert!(
        !selected_server_present(&direct),
        "direct 哨兵不在 servers → false（跳过心跳，不切走）"
    );

    let dangling = serde_json::json!({
        "selectedServerId": "gone",
        "servers": [{ "id": "a" }]
    });
    assert!(
        !selected_server_present(&dangling),
        "选中被删（id 悬挂）→ false"
    );

    let no_sel = serde_json::json!({ "servers": [{ "id": "a" }] });
    assert!(!selected_server_present(&no_sel), "无选中 → false");

    let no_servers = serde_json::json!({ "selectedServerId": "a" });
    assert!(
        !selected_server_present(&no_servers),
        "servers 缺失 → false"
    );

    let empty_servers = serde_json::json!({ "selectedServerId": "a", "servers": [] });
    assert!(
        !selected_server_present(&empty_servers),
        "servers 空数组 → false"
    );
}

// ── #14 反向不变式：喂进 sing-box 生成的 config 键必须对 norm 可见 ──────────────────
//
// 淬火不变式 #14 原文预言过一次**风险方向反转**，本仓已实证发生：
// - 上游侧 norm 是「全量哈希 + 排除表」⇒ 漏加**排除**项 = 多重启一次（吵，但看得见）；
// - 影响内核运行的字段必须参与配置归一化，否则保存时可能误判为无变化，漏掉待应用提示。
//
// 方向反了，守卫也必须反过来写：不是「排除表别漏」（那条由 config-engine 的
// `exclusion_table_live_entries_are_pinned` 钉着），而是**「生成侧消费的键别漏进 FIELD_NAMES」**。

/// `GenerateConfigDeps` 的装配体 —— 原始 config JSON 进入生成侧的**唯一**通道。
///
/// 用返回类型行当锚点（而非 `fn generate_deps(`）是刻意的：[`method_body`] 从锚点末尾起切，
/// 用函数头会把参数列表 `config: &Value` 一起切进来，下面的「参数用了几次」就恒多数一次。
const DEPS_ASSEMBLY: &str = "    ) -> GenerateConfigDeps {";

/// 装配体里登记的全部裸 JSON 取值点（形参 `config` 的全部去向）。
///
/// 新增一个 `xxx_from_config(config)` 或直接写 `config.get("k")` → 下方闭包计数转红，
/// 逼改动者把新读法登记进本表，随后 [`raw_keys`] 会把它读的键一并纳入可见性判定。
const RAW_CONFIG_READERS: &[&str] = &["log_axes_from_config", "observed_tailnet_for_config"];

/// 形参 `param` 在 `body` 里被当**标识符**用了几次（`self.config` 这类字段访问不计）。
///
/// 按标识符边界判而非裸 `contains`：否则 `config_log` / `log_axes_from_config` 这些**含**
/// `config` 的名字会把计数喂饱，守卫失去分辨力。
fn param_use_count(body: &str, param: &str) -> usize {
    let bytes = body.as_bytes();
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    body.match_indices(param)
        .filter(|(i, _)| {
            let before = if *i == 0 { None } else { Some(bytes[i - 1]) };
            let after = bytes.get(i + param.len()).copied();
            // 左边是标识符字符 ⇒ 是更长名字的一截；左边是 `.` ⇒ 字段访问（`self.config`）。
            !matches!(before, Some(c) if ident(c) || c == b'.')
                && !matches!(after, Some(c) if ident(c))
        })
        .count()
}

/// 函数体里所有 `.get("键")` 的键名。
fn raw_keys(body: &str) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let mut rest = body;
    while let Some(i) = rest.find(".get(\"") {
        let after = &rest[i + ".get(\"".len()..];
        match after.find('"') {
            Some(j) => {
                out.insert(after[..j].to_string());
                rest = &after[j..];
            }
            None => break,
        }
    }
    out
}

/// 🔴 **生成侧读到的每个 config 键都必须在 `UserConfig::FIELD_NAMES` 里**（#14 反向不变式）。
///
/// 不在 ⇒ 该键改了 `config_generation_norm` 也不变 ⇒ 永不进 pending 差集 ⇒ 静默跑陈旧核。
///
/// **变异锁**：把 `log_axes_from_config(config)` 从装配体里删掉 → 第一条断言（用了恰好一次）转红；
/// 往 `log_axes_from_config` 里加一个不在 `FIELD_NAMES` 的键 → 末条断言转红。
#[test]
fn every_generation_input_key_is_visible_to_norm() {
    let src = module_code("runtime/proxy");
    let deps = method_body(&src, DEPS_ASSEMBLY);

    // ① 通道封闭：每个登记 reader 恰好接收一次 config，未知 reader 必须失败。
    assert_eq!(
        param_use_count(&deps, "config"),
        RAW_CONFIG_READERS.len(),
        "`generate_deps` 里对原始 config 的取值点数目变了。取值点须由 RAW_CONFIG_READERS 登记的 reader \
             或由专项守卫精确登记的内联投影覆盖；新增或更改取值点须同步对应守卫，\
             否则它读的键会逃过本守卫 —— 那正是「第四类重启」的生成方式。当前体：\n{deps}"
    );
    for reader in RAW_CONFIG_READERS {
        let name = reader;
        assert!(
            deps.contains(&format!("{name}(config)")),
            "登记在册的读法 `{name}(config)` 在装配体里找不到 —— 表与代码已分叉"
        );
    }

    // ② 登记在册的读法读了哪些键。
    let mut keys = std::collections::BTreeSet::new();
    for reader in RAW_CONFIG_READERS {
        match *reader {
            "log_axes_from_config" => {
                let body = crate::commands::guard_scan::top_level_fn_body(
                    &src,
                    "fn log_axes_from_config(",
                );
                keys.extend(raw_keys(&body));
            }
            "observed_tailnet_for_config" => {
                let tailnet = crate::test_support::crate_code("runtime/proxy/tailnet_rules.rs");
                // This is an impl method: the top-level extractor would include
                // later methods and could let an unrelated lookup satisfy the guard.
                let method =
                    method_body(&tailnet, "    pub(crate) fn observed_tailnet_for_config(");
                let method = &method[method.find('{').unwrap() + 1..];
                let compact: String = method.chars().filter(|c| !c.is_whitespace()).collect();
                assert_eq!(
                    param_use_count(method, "raw"),
                    2,
                    "unregistered raw reader/delegate"
                );
                assert!(compact.contains("from_value::<UserConfig>(raw.clone())"));
                assert!(compact.contains(".observed_for_config(raw,&user)"));
                assert!(
                    raw_keys(method).is_empty(),
                    "new raw key must be registered"
                );
                let planner = method_body(&tailnet, "    fn observed_for_config(");
                let planner = &planner[planner.find('{').unwrap() + 1..];
                let planner_compact: String =
                    planner.chars().filter(|c| !c.is_whitespace()).collect();
                assert_eq!(
                    param_use_count(planner, "raw"),
                    1,
                    "unregistered planner reader"
                );
                assert!(
                    raw_keys(planner).is_empty(),
                    "new raw key must be registered"
                );
                assert!(planner_compact.contains("configured_identity(raw,server)"));
                assert!(UserConfig::FIELD_NAMES.contains(&"servers"));
                keys.insert("servers".to_owned());
                let identity = crate::commands::guard_scan::top_level_fn_body(
                    &tailnet,
                    "fn configured_identity(",
                );
                let identity = &identity[identity.find('{').unwrap() + 1..];
                assert_eq!(
                    param_use_count(identity, "raw"),
                    1,
                    "unregistered identity reader"
                );
                assert_eq!(
                    raw_keys(identity),
                    std::collections::BTreeSet::from(["meshRouteState".to_owned()])
                );
                // meshRouteState is intentionally not a persisted UserConfig
                // field. Only its actual generation identity participates in the
                // shared classifier and pending debt; no ledger-wide exemption.
                let projection = crate::commands::guard_scan::top_level_fn_body(
                    &tailnet,
                    "fn tailnet_generation_identity(",
                );
                let projection_body = &projection[projection.find('{').unwrap() + 1..];
                assert_eq!(
                    param_use_count(projection_body, "raw"),
                    2,
                    "unregistered projection reader/delegate"
                );
                assert!(raw_keys(projection_body).is_empty());
                assert!(projection.contains("configured_identity(raw, server)"));
                assert!(projection.contains("from_value(raw.clone())"));
                let classify = method_body(&src, "    pub(super) fn classify_switch(");
                assert!(classify.contains("tailnet_generation_identity(&old_value)"));
                assert!(classify.contains("tailnet_generation_identity(new_config)"));
                let pending = crate::test_support::crate_code("runtime/proxy/pending_changes.rs");
                let debt = crate::commands::guard_scan::top_level_fn_body(
                    &pending,
                    "fn non_node_runtime_debt(",
                );
                assert!(debt.contains("tailnet_generation_identity(applied)"));
                assert!(debt.contains("tailnet_generation_identity(disk)"));
            }
            unknown => panic!("reader lacks a complete input closure: {unknown}"),
        }
    }

    // ③ 可见性判定。
    let visible: std::collections::BTreeSet<&str> =
        UserConfig::FIELD_NAMES.iter().copied().collect();
    let invisible: Vec<&str> = keys
        .iter()
        .map(String::as_str)
        .filter(|k| !visible.contains(k))
        .collect();
    assert!(
        invisible.is_empty(),
        "这些键喂进了 sing-box 生成，却不在 `UserConfig::FIELD_NAMES` 里：{invisible:?}\n\
             ⇒ 改它们 `config_generation_norm` 恒相等 → 落 NoOp 腿 → **永不进 pending 差集**：\
             核在跑时改了要重启才生效，而 pending-bar 与 U-7 弹窗都不出现，全程零提示。\n\
             修法：把它加进 `UserConfig`（值可以是 `serde_json::Value` —— 本结构只需要「看得见变化」，\
             不需要解释它），或说明它为何根本不该影响生成、从而不必被生成侧读。"
    );
}

fn generation_identity_fixture() -> Value {
    let mut config = polaris_store::store::default_config();
    let identity = serde_json::json!({
        "servers": [{"id":"ts", "name":"ts", "protocol":"tailscale",
            "tailscaleSettings":{"controlUrl":"https://one.example"}}],
        "selectedServerId":"__direct__", "proxyMode":"smart", "proxyModeType":"manual",
        "meshRoutePolicy":{"schemaVersion":1,"candidateOrder":["ts"],"assignments":[],"overrides":[],
            "migration":{"unknownPublicPool":"reject","builtinExceptionsVersion":1}},
        "meshRouteState":{"schemaVersion":1,"localId":"local","revision":"1",
            "identities":[{"serverId":"ts","identityEpoch":"epoch-one","controlAuthority":"https://one.example",
                "selfStableId":"self-one","bindingState":"bound","evidenceSource":"status"}],
            "observations":[],"reservations":[],"intent":{"revision":"1","desiredRun":"stopped"},"identityEffects":[]}
    });
    config
        .as_object_mut()
        .unwrap()
        .extend(identity.as_object().unwrap().clone());
    config
}

#[tokio::test]
async fn generation_identity_is_shared_by_staged_save_pending_and_explicit_apply() {
    use super::super::tailnet_rules::tailnet_generation_identity;
    use polaris_config_engine::user_config::mesh_route_state::{MeshRoutePolicy, MeshRouteState};
    for axis in [
        "epoch",
        "authority",
        "stable",
        "retired",
        "same",
        "unbound",
        "revision",
        "evidence",
        "retired-history",
    ] {
        let (rt, _dir) = test_runtime();
        let base = generation_identity_fixture();
        let mut target = base.clone();
        match axis {
            "epoch" => {
                target["meshRouteState"]["identities"][0]["identityEpoch"] =
                    serde_json::json!("epoch-two")
            }
            "authority" => {
                target["servers"][0]["tailscaleSettings"]["controlUrl"] =
                    serde_json::json!("https://two.example");
                target["meshRouteState"]["identities"][0]["controlAuthority"] =
                    serde_json::json!("https://two.example");
            }
            "stable" => {
                target["meshRouteState"]["identities"][0]["selfStableId"] =
                    serde_json::json!("self-two")
            }
            "retired" => {
                target["meshRouteState"]["identities"][0]["bindingState"] =
                    serde_json::json!("retired")
            }
            "unbound" => {
                target["meshRouteState"]["identities"][0]["bindingState"] =
                    serde_json::json!("unbound")
            }
            "revision" => target["meshRouteState"]["revision"] = serde_json::json!("2"),
            "evidence" => {
                target["meshRouteState"]["identities"][0]["evidenceSource"] =
                    serde_json::json!("retained")
            }
            "retired-history" => {
                let mut retired = base["meshRouteState"]["identities"][0].clone();
                retired["identityEpoch"] = serde_json::json!("old-retired");
                retired["bindingState"] = serde_json::json!("retired");
                target["meshRouteState"]["identities"]
                    .as_array_mut()
                    .unwrap()
                    .push(retired);
            }
            "same" => {}
            _ => unreachable!(),
        }
        let changed = matches!(axis, "epoch" | "authority" | "stable" | "retired");
        assert_eq!(
            tailnet_generation_identity(&base) != tailnet_generation_identity(&target),
            changed,
            "{axis}"
        );

        // Seed D as an existing managed document on disk, not a UserConfig
        // field, untrusted ledger save or private cache bypass. R is the prior
        // accepted test-core snapshot; no process/service exists in this fixture.
        let policy: MeshRoutePolicy =
            serde_json::from_value(target["meshRoutePolicy"].clone()).unwrap();
        let state: MeshRouteState =
            serde_json::from_value(target["meshRouteState"].clone()).unwrap();
        let mut legacy = target.clone();
        legacy.as_object_mut().unwrap().remove("meshRoutePolicy");
        legacy.as_object_mut().unwrap().remove("meshRouteState");
        rt.config.save_full(&legacy).unwrap();
        let mut raw: Value =
            serde_json::from_slice(&std::fs::read(rt.config.path()).unwrap()).unwrap();
        raw["meshRoutePolicy"] = serde_json::to_value(policy).unwrap();
        raw["meshRouteState"] = serde_json::to_value(&state).unwrap();
        std::fs::write(rt.config.path(), serde_json::to_vec(&raw).unwrap()).unwrap();
        std::fs::write(
            rt.config
                .dir()
                .join(polaris_store::mesh_guard::REQUIRED_MARKER_FILE),
            serde_json::to_vec(&serde_json::json!({
                "phase": "enabled",
                "localId": state.local_id,
                "legacyConfigDigest": "0".repeat(64),
            }))
            .unwrap(),
        )
        .unwrap();
        rt.config.load_full().unwrap();
        let disk = rt.config.current().unwrap();
        assert_eq!(
            tailnet_generation_identity(&disk),
            tailnet_generation_identity(&target)
        );
        let mut accepted = disk.clone();
        accepted["servers"][0]["tailscaleSettings"]["controlUrl"] =
            base["servers"][0]["tailscaleSettings"]["controlUrl"].clone();
        accepted["meshRouteState"] = base["meshRouteState"].clone();
        mark_running_with_snapshot(&rt, &accepted);
        *rt.startup_snapshot.write().unwrap() = Some(accepted.clone());
        let sink = Arc::new(TestPutSink::default());
        *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
        let generation = rt.gate.generation();
        let intent = rt.register_selector_intent();
        let predicted = rt.classify_staged(&disk);
        assert_eq!(predicted.pending_apply, changed, "staged {axis}");
        assert!(
            !predicted.restart_required,
            "physical restart is decided by the generated Apply plan"
        );
        assert_eq!(
            rt.pending_changes().pending_apply,
            changed,
            "pending {axis}"
        );
        if changed {
            assert_eq!(predicted.decision, "defer", "{axis}");
            assert!(matches!(
                rt.classify_switch(&disk, false),
                ClassifiedSwitch::Fallback(_)
            ));
            let before = rt.current_config_snapshot();
            assert_eq!(
                rt.switch_persisted_config_if_current(disk.clone(), true, intent, |_| {})
                    .await,
                Some(SwitchOutcome::Deferred)
            );
            assert_eq!(
                rt.current_config_snapshot(),
                before,
                "save must retain R: {axis}"
            );
            assert!(rt.pending_changes().pending_apply);
            // The real Apply entry refuses absent accepted runtime proof before
            // any RPC. It must not manufacture NoOp/commit R or a restart token.
            assert!(rt.runtime_config_baseline.read().unwrap().is_none());
            let result = rt.apply_pending_transaction(None).await;
            assert_eq!(result.status, "unconfirmed", "{axis}");
            assert!(result.restart_confirmation.is_none());
            assert_eq!(rt.current_config_snapshot(), before);
            assert_eq!(
                rt.startup_snapshot.read().unwrap().as_ref(),
                Some(&accepted)
            );
            assert!(rt.pending_changes().pending_apply);
        } else {
            assert_eq!(
                predicted.decision, "noOp",
                "metadata/binding control: {axis}"
            );
            let saved = rt
                .switch_persisted_config_if_current(disk.clone(), true, intent, |_| {})
                .await;
            assert!(
                matches!(saved, Some(SwitchOutcome::NoOp | SwitchOutcome::Unchanged)),
                "{axis}"
            );
            // D and the switch input stay raw; R uses the real privacy-free projection.
            let mut expected_runtime = disk.clone();
            crate::commands::config::strip_privacy_secrets(&mut expected_runtime);
            assert_eq!(rt.current_config_snapshot(), Some(expected_runtime.clone()));
            assert!(
                !rt.pending_changes().pending_apply,
                "metadata must not invent debt: {axis}"
            );
            assert!(rt.runtime_config_baseline.read().unwrap().is_none());
            assert_eq!(
                rt.apply_pending_transaction(None).await.status,
                "unconfirmed"
            );
            assert_eq!(rt.current_config_snapshot(), Some(expected_runtime.clone()));
            assert!(!rt.pending_changes().pending_apply);
        }
        assert!(
            sink.calls().is_empty(),
            "identity/ledger changes are not selector PUTs"
        );
        assert!(rt.pending_force_restart.read().unwrap().is_none());
        assert_eq!(
            rt.gate.generation(),
            generation,
            "no implicit lifecycle claim"
        );
    }
}

/// 🔴 **第四类重启已消灭**（行为门，钉住上一条断言背后的那个事实）。
///
/// 上一条是源码扫描：它保证「表与代码一致」，但**证明不了 norm 真的动了**——
/// 键在 `FIELD_NAMES` 里而投影却把它排掉（比如有人往 `config_generation_norm` 的排除表里
/// 补一行），扫描面照样全绿。本条从行为侧钉死：两键一变，norm 必须判不等。
///
/// **变异锁**：把这两个字段从 `UserConfig` 摘掉（或在 norm 的排除表里加上它们）→ 第一条断言转红。
#[test]
fn log_axes_changes_are_visible_to_norm() {
    // `servers` 无 serde default（缺了整份配置解析不出来）→ 两份都带上空数组，
    // 让唯一的变量真的只有这两个键。
    let base = serde_json::json!({ "servers": [], "logLevel": "info", "disableLogFile": false });
    let flipped = serde_json::json!({ "servers": [], "logLevel": "debug", "disableLogFile": true });
    let norm = |v: &Value| {
        config_generation_norm(
            &serde_json::from_value::<UserConfig>(v.clone()).expect("测试配置必须可解析"),
            None,
        )
    };
    assert_ne!(
        norm(&base),
        norm(&flipped),
        "改日志两轴必须让 norm 判不等 —— 否则它们又回到「改了要重启核而差集看不见」的第四类"
    );
    assert_ne!(
        log_axes_from_config(&base),
        log_axes_from_config(&flipped),
        "两键必须真的改变生成输入，否则上面那条 norm 断言守的是一个不存在的因果"
    );
}

/// 🔴 **取值域不由本仓独占 ⇒ 解析必须宽容**（`Value` 而非强类型的理由，钉成门）。
///
/// `UserConfig` 解析是全有全无的：一旦 `Err`，起核腿整个放弃。若把 `logLevel` 收紧成 `LogLevel`，
/// 一份写着 sing-box 的 `trace`（或任何手改值）的配置会从「日志级别退化成 info」变成「**起不了核**」。
///
/// **变异锁**：把 `log_level` 改成 `Option<LogLevel>` → 第一条转红。
#[test]
fn unknown_log_level_still_parses_and_degrades_to_info() {
    let cfg = serde_json::json!({ "servers": [], "logLevel": "trace", "disableLogFile": 1 });
    let parsed = serde_json::from_value::<UserConfig>(cfg.clone());
    assert!(
        parsed.is_ok(),
        "本仓不认识的 logLevel 取值不得让整份 UserConfig 解析失败（那等于起不了核）：{:?}",
        parsed.err()
    );
    assert_eq!(
        log_axes_from_config(&cfg),
        (polaris_config_engine::user_config::LogLevel::Info, false),
        "值的解释权仍在 log_axes_from_config：非法级别退化 Info、非 true 的 disableLogFile 记 false"
    );
}

#[tokio::test]
async fn deferred_tailscale_state_waits_for_main_and_transient_writers_then_retries() {
    let (rt, dir) = test_runtime();
    let mut current = rt.config.load_full().unwrap();
    current["servers"] = serde_json::json!([{ "id":"ts-deferred", "protocol":"tailscale" }]);
    rt.config.save_full(&current).unwrap();
    let state = rt.mesh.tailscale_state_dir("ts-deferred").unwrap();
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("sentinel"), b"keep").unwrap();
    let mut incoming = current.clone();
    incoming["servers"] = serde_json::json!([]);
    rt.config
        .save_full_deferred_cleanup(&current, &incoming)
        .unwrap();
    let token = rt.mesh.mint_tailscale_main_birth();
    {
        let gate = rt.mesh.tailscale_state_gate().await;
        let mut reservation = rt
            .mesh
            .reserve_tailscale_main_states(
                &serde_json::json!({"endpoints":[{"type":"tailscale", "state_directory":state}]}),
                &gate,
                token.clone(),
            )
            .await
            .unwrap();
        reservation.arm_external_start();
        mark_running(&rt);
        rt.process_deferred_config_deletions_under_gate(&gate);
        assert!(
            state.join("sentinel").exists(),
            "main owner preserves deferred state and journal"
        );
    }
    let gate = rt.mesh.tailscale_state_gate().await;
    assert!(rt
        .mesh
        .release_tailscale_main_states_if_token(&token, &gate)
        .unwrap());
    drop(gate);
    *rt.status.write().unwrap() = ProxyStatus::default();
    rt.mesh
        .login_registry_for_test()
        .register_inflight_for_test("ts-deferred", 4242);
    assert_eq!(rt.apply_pending().await, "skipped");
    assert!(
        state.join("sentinel").exists(),
        "transient PID preserves the deferred entry"
    );
    rt.mesh
        .login_registry_for_test()
        .deregister_inflight_for_test("ts-deferred");
    assert_eq!(rt.apply_pending().await, "skipped");
    #[cfg(not(windows))]
    assert!(
        !state.exists(),
        "same production journal retry deletes state once no writer remains"
    );
    #[cfg(windows)]
    {
        // Releasing writer ownership does not grant directory retirement rights:
        // this raw mkdir fixture still has no identity-bound Windows intent.
        assert_unbound_windows_tailscale_delete_is_pending(&rt, "ts-deferred", &state);
        assert_eq!(rt.apply_pending().await, "skipped");
        assert_unbound_windows_tailscale_delete_is_pending(&rt, "ts-deferred", &state);
    }
    assert!(dir.exists());
}

#[test]
fn measurement_getter_uses_the_running_snapshot_interface_identity() {
    use polaris_config_engine::user_config::app_config::NetworkInterfaceDefaults;
    let (rt, _dir) = test_runtime();
    let running=UserConfig {servers:serde_json::from_value(serde_json::json!([{"id":"a","name":"A","protocol":"socks","address":"a.test","port":1080}])).unwrap(),
        network_interfaces:Some(NetworkInterfaceDefaults{direct:None,proxy:Some("R-A".to_owned())}),..Default::default()};
    mark_running_with_snapshot(&rt, &serde_json::to_value(&running).unwrap());
    let frozen = node_fingerprints::measurement_table_config(&running);
    assert_eq!(rt.speed_measurement_fingerprints(), frozen);
    let mut saved = running.clone();
    saved.network_interfaces.as_mut().unwrap().proxy = Some("D-B".to_owned());
    let newer =
        node_fingerprints::measurement_connections_json(&serde_json::to_value(&saved).unwrap());
    assert_ne!(frozen["a"], newer.main["a"]);
    assert_eq!(
        rt.speed_measurement_fingerprints(),
        frozen,
        "reading D must never restamp the actual running core"
    );
}

#[tokio::test]
async fn auto_failover_rejects_current_node_fingerprint_when_loaded_connection_differs() {
    let (rt, _dir) = test_runtime();
    let runtime = two_node_config(7890, "node-a");
    rt.config.save_full(&runtime).unwrap();
    mark_running_with_snapshot(&rt, &runtime);
    let mut changed = runtime.clone();
    changed["servers"][1]["address"] = serde_json::json!("changed.example");
    rt.config.save_full(&changed).unwrap();
    let candidate = RuntimeCandidate {
        id: "node-b".into(),
        name: "Node B".into(),
        tag: "Node B".into(),
    };
    let expected = crate::runtime::node_fingerprints::measurement_table_json(&changed)
        .remove("node-b")
        .unwrap();
    let api = AttestingManagementApi::new("Node A");
    assert_eq!(
        rt.auto_hot_switch_transaction_with_api(
            rt.core_generation(),
            "node-a",
            &candidate,
            &expected,
            None,
            &api
        )
        .await,
        AutoHotSwitchOutcome::NotEligible
    );
    assert_eq!(*api.selected.lock().unwrap(), "Node A");
    assert_eq!(rt.config.current().unwrap()["selectedServerId"], "node-a");
}

#[tokio::test]
async fn owned_stop_cannot_follow_a_completed_same_generation_selector_hot_switch() {
    let (rt, _dir) = test_runtime();
    let config = two_node_config(7890, "node-a");
    rt.config.save_full(&config).unwrap();
    rt.bump_generation();
    mark_running_with_snapshot(&rt, &config);
    let before = rt.status_with_owned_stop_context().unwrap();
    let context = before.owned_stop_context.unwrap();
    let request = ExpectedCoreStopRequest {
        expected_main_generation: before.main_generation,
        expected_selected_server_id: context.selected_server_id,
        expected_selection_intent_generation: context.selection_intent_generation,
    };
    let generation = rt.core_generation();
    let dns = install_dns_recovery_fixture(&rt);
    let writes = dns.writes.load(Ordering::SeqCst);
    let candidate = RuntimeCandidate {
        id: "node-b".into(),
        name: "Node B".into(),
        tag: "Node B".into(),
    };
    let fingerprint = crate::runtime::node_fingerprints::measurement_table_json(&config)
        .remove("node-b")
        .unwrap();
    let api = AttestingManagementApi::new("Node A");
    assert_eq!(
        rt.auto_hot_switch_transaction_with_api(
            generation,
            "node-a",
            &candidate,
            &fingerprint,
            None,
            &api
        )
        .await,
        AutoHotSwitchOutcome::Applied
    );
    assert_eq!(
        rt.core_generation(),
        generation,
        "real selector-only transaction keeps the main generation"
    );
    assert_eq!(
        rt.current_config.read().unwrap().as_ref().unwrap()["selectedServerId"],
        "node-b"
    );
    assert_eq!(
        rt.stop_expected(request).await.unwrap(),
        ExpectedCoreStopResult::Changed
    );
    assert!(rt.status().running);
    assert_eq!(rt.core_generation(), generation);
    assert_eq!(dns.writes.load(Ordering::SeqCst), writes);
    assert_eq!(std::fs::read(&dns.marker).unwrap(), dns.original_marker);
}

struct FileRuleStatusApi {
    path: std::path::PathBuf,
    reads: std::sync::atomic::AtomicUsize,
    pause_second: bool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    fail_reads: std::sync::atomic::AtomicBool,
    instances: Mutex<Vec<i64>>,
}
impl crate::runtime::proxy::startup::RuleContentApi for FileRuleStatusApi {
    fn status(
        &self,
        tags: Vec<String>,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<
                        polaris_singbox_grpc::daemon::RuleSetStatusResponse,
                        ManagementError,
                    >,
                > + Send
                + '_,
        >,
    > {
        Box::pin(async move {
            let read = self.reads.fetch_add(1, Ordering::SeqCst);
            if self.fail_reads.load(Ordering::SeqCst) {
                return Err(ManagementError::NotReady);
            }
            let bytes = std::fs::read(&self.path).expect("published rule file");
            if self.pause_second && read == 1 {
                self.entered.notify_one();
                self.release.notified().await;
            }
            self.instances.lock().unwrap().push(42);
            Ok(polaris_singbox_grpc::daemon::RuleSetStatusResponse {
                instance_started_at_unix_nano: 42,
                rule_sets: vec![polaris_singbox_grpc::daemon::RuleSetLoadStatus {
                    tag: tags[0].clone(),
                    active_digest: polaris_updater::sha256_hex(&bytes),
                    revision: (read + 1) as u64,
                    watcher_state: "watching".into(),
                    last_error: String::new(),
                    closed: false,
                }],
            })
        })
    }
}
fn rule_debt_fixture(
    pause_second: bool,
) -> (
    Arc<ProxyRuntime>,
    TestDir,
    Value,
    Value,
    Arc<FileRuleStatusApi>,
) {
    let (rt, dir, _sink, mut a) = explicit_selection_fixture();
    a["proxyMode"] = serde_json::json!("smart");
    a["customRules"] = serde_json::json!([{
        "id":"r1", "type":"domain", "values":["old.invalid"], "action":"proxy", "enabled":true
    }]);
    rt.config.save_full(&a).unwrap();
    let a = rt.config.current().unwrap();
    mark_running_with_snapshot(&rt, &a);
    *rt.startup_snapshot.write().unwrap() = Some(a.clone());
    let uc: UserConfig = serde_json::from_value(a.clone()).unwrap();
    let files = build_custom_rule_files(&uc);
    assert_eq!(files.len(), 1);
    let (name, content) = files.iter().next().unwrap();
    std::fs::create_dir_all(rt.custom_rules_dir()).unwrap();
    let path = rt.custom_rules_dir().join(name);
    crate::runtime::proxy::startup::atomic_write_custom_rule(&path, content).unwrap();
    let api = Arc::new(FileRuleStatusApi {
        path,
        reads: std::sync::atomic::AtomicUsize::new(0),
        pause_second,
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
        fail_reads: std::sync::atomic::AtomicBool::new(false),
        instances: Mutex::new(Vec::new()),
    });
    *rt.rule_content_api_stub.lock().unwrap() = Some(api.clone());
    let mut b = a.clone();
    b["customRules"][0]["values"] = serde_json::json!(["new.invalid"]);
    (rt, dir, a, b, api)
}
fn assert_rule_bytes(api: &FileRuleStatusApi, config: &Value) {
    let uc: UserConfig = serde_json::from_value(config.clone()).unwrap();
    let expected = build_custom_rule_files(&uc).into_values().next().unwrap();
    assert_eq!(
        polaris_updater::sha256_hex(&std::fs::read(&api.path).unwrap()),
        polaris_updater::sha256_hex(expected.as_bytes())
    );
    assert!(api
        .instances
        .lock()
        .unwrap()
        .iter()
        .all(|instance| *instance == 42));
}
#[tokio::test]
async fn superseded_rule_publication_then_old_r_unchanged_repairs_same_instance_digest() {
    let (rt, _dir, a, b, api) = rule_debt_fixture(true);
    let old = {
        let rt = rt.clone();
        tokio::spawn(async move { rt.switch_mode_with(b, false).await })
    };
    tokio::time::timeout(Duration::from_secs(2), api.entered.notified())
        .await
        .unwrap();
    assert!(rt.has_uncommitted_rule_content());
    rt.register_selector_intent();
    api.release.notify_one();
    assert_eq!(old.await.unwrap(), SwitchOutcome::Pending);
    assert_eq!(*rt.current_config.read().unwrap(), Some(a.clone()));
    assert_eq!(
        rt.switch_mode_with(a.clone(), false).await,
        SwitchOutcome::Unchanged
    );
    assert_rule_bytes(&api, &a);
    assert!(!rt.has_uncommitted_rule_content());
    assert!(api.reads.load(Ordering::SeqCst) >= 4);
}
#[tokio::test]
async fn acknowledged_rules_before_later_supersession_are_debt_until_r_reconciles() {
    let (rt, _dir, a, mut b, api) = rule_debt_fixture(false);
    b["selectedServerId"] = serde_json::json!("node-b");
    let sink = rt.management_api_stub.lock().unwrap().clone().unwrap();
    sink.follow_puts.store(true, Ordering::SeqCst);
    *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "Node A")]);
    let weak = Arc::downgrade(&rt);
    *sink.on_put.lock().unwrap() = Some(Box::new(move || {
        let rt = weak.upgrade().unwrap();
        assert!(rt.has_uncommitted_rule_content());
        rt.register_selector_intent();
    }));
    assert_eq!(
        rt.switch_mode_with(b.clone(), false).await,
        SwitchOutcome::Pending
    );
    assert_rule_bytes(&api, &b);
    assert!(rt.has_uncommitted_rule_content());
    assert_eq!(*rt.current_config.read().unwrap(), Some(a.clone()));
    assert_eq!(
        rt.switch_mode_with(a.clone(), false).await,
        SwitchOutcome::Unchanged
    );
    assert_rule_bytes(&api, &a);
    assert!(!rt.has_uncommitted_rule_content());
}
#[tokio::test]
async fn cancelled_publication_save_only_repairs_r_without_applying_saved_d() {
    let (rt, _dir, a, mut b, api) = rule_debt_fixture(true);
    let old = {
        let rt = rt.clone();
        let b = b.clone();
        tokio::spawn(async move { rt.switch_mode_with(b, false).await })
    };
    tokio::time::timeout(Duration::from_secs(2), api.entered.notified())
        .await
        .unwrap();
    old.abort();
    assert!(old.await.unwrap_err().is_cancelled());
    assert!(rt.has_uncommitted_rule_content());
    b["logLevel"] = serde_json::json!("debug");
    rt.config.save_full(&b).unwrap();
    assert_eq!(
        rt.switch_mode_with(b.clone(), true).await,
        SwitchOutcome::Deferred
    );
    assert_rule_bytes(&api, &a);
    assert_eq!(*rt.current_config.read().unwrap(), Some(a));
    assert_eq!(rt.config.current().unwrap()["logLevel"], "debug");
    assert!(!rt.has_uncommitted_rule_content());
}
#[tokio::test]
async fn scoped_save_keeps_earlier_external_matcher_pending_after_unrelated_edits() {
    use crate::runtime::proxy::runtime_config::{SavedEditScope, StagedSaveOwner};
    use serde_json::json;

    let (rt, _dir, running, saved_matcher, api) = rule_debt_fixture(false);
    rt.config.save_full(&saved_matcher).unwrap();
    let mut previous = rt.config.current().unwrap();
    assert!(rt.has_saved_external_rule_debt(&previous));
    let mut rules = previous["customRules"].clone();
    rules[0]["remarks"] = json!("edited note");
    for (key, value) in [("customRules", rules), ("uiTheme", json!("dark"))] {
        let mut candidate = previous.clone();
        candidate[key] = value;
        rt.config.save_full(&candidate).unwrap();
        let candidate = rt.config.current().unwrap();
        let owner = StagedSaveOwner::capture(&rt, rt.config.saved_revision());
        assert!(matches!(
            rt.classify_switch(&candidate, false),
            ClassifiedSwitch::Decided {
                decision: SwitchDecision::NoOp,
                ..
            }
        ));
        assert!(rt
            .apply_saved_edit_if_current(
                previous,
                candidate.clone(),
                owner,
                SavedEditScope::Exact,
                |_| {}
            )
            .await
            .is_none());
        assert_eq!(rt.current_config_snapshot().as_ref(), Some(&running));
        assert!(rt.pending_changes().pending_apply);
        assert_rule_bytes(&api, &running);
        previous = candidate;
    }
    assert_eq!(api.reads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
#[ignore = "requires the paired desktop Core"]
async fn dns_backup_restore_keeps_listener_confirmation_and_revert_independent() {
    use crate::commands::config::backup_import_save_core;
    use crate::runtime::config::Decision;
    use crate::runtime::proxy::pending_changes::PendingConfigChange;
    use crate::runtime::proxy::runtime_config::{HotConfigEditOutcome, StagedSaveOwner};
    use polaris_store::backup::BackupCategory;
    use serde_json::json;

    let _serial = lock_real_core_tests().await;
    let (rt, _dir, _core, _cleanup) = real_core_runtime();
    let platform = platform_tag();
    let dns_policy = |suffix| {
        json!({
            "dnsRules": [{
                "id":"restore-dns", "type":"domain", "values":["restore-dns.example.invalid"],
                "action":"direct", "enabled":true,
                "effects":{"dns":{"action":{"type":"predefined", "answer":[
                    format!("restore-dns.example.invalid. 0 IN A 192.0.2.{suffix}")
                ]}}}
            }, {
                "id":"resource-dns", "type":"domain", "values":["resource-dns.example.invalid"],
                "action":"direct", "enabled":true,
                "effects":{"dns":{"action":{"type":"group", "groupId":"hosts-group"}}}
            }, {
                "id":"condition-dns", "type":"domain", "values":["unused.example.invalid"],
                "action":"direct", "enabled":true,
                "effects":{"dns":{"action":{"type":"predefined", "answer":[
                    "restore-dns.example.invalid. 0 IN A 192.0.2.23"
                ]}}}
            }],
            "dnsRuleOrder": ["condition-dns", "restore-dns", "resource-dns"],
        })
    };
    let mixed = free_port();
    let next_mixed = free_port();
    let deleted_exception = "old-exception.example.invalid";
    let added_exception = "new-exception.example.invalid";
    let (outbound_port, _, serve) = controlled_socks_http_listener("original-route".into()).await;
    let (app_port, _, serve_app) = controlled_socks_http_listener("app-route".into()).await;
    let mut servers = tokio::task::JoinSet::new();
    servers.spawn(serve);
    servers.spawn(serve_app);
    // Manual proxy mode cannot see the source process. Use the portable IP
    // match of a custom app and keep the two destinations independently observable.
    let resource_dir = rt.config.dir().join("rule-resource");
    std::fs::create_dir_all(&resource_dir).unwrap();
    let ip_match = br#"{"version":3,"rules":[{"ip_cidr":["192.0.2.2/32"]}]}"#;
    std::fs::write(resource_dir.join("app.json"), ip_match).unwrap();
    let app_policy = |target, name| {
        json!({
            "appRules": [{
                "appId":"restore-app", "action":"proxy", "enabled":true, "targetServerId":target
            }],
            "customAppPresets": [{
                "id":"restore-app", "name":name, "emoji":"A",
                "geoipTags":["restore"]
            }]
        })
    };
    let mut initial = polaris_store::default_config();
    initial["proxyModeType"] = json!("manual");
    initial["proxyMode"] = json!("smart");
    initial["mixedPort"] = json!(mixed);
    initial["controlPort"] = json!(free_port());
    initial["clashApiSecret"] = json!(FIXTURE_MANAGEMENT_SECRET);
    initial["singboxDashboard"] = json!(false);
    initial["servers"] = json!([
        {"id":"loopback", "name":"Loopback", "protocol":"socks", "address":"127.0.0.1", "port":outbound_port},
        {"id":"app-route", "name":"App route", "protocol":"socks", "address":"127.0.0.1", "port":app_port}
    ]);
    initial["selectedServerId"] = json!("loopback");
    initial["appRoutingEnabled"] = json!(true);
    initial["ruleResources"] = json!([{
        "id":"geoip-restore", "name":"App IP", "category":"custom", "format":"source",
        "sourceUrl":"https://example.invalid/app.json", "fileName":"app.json",
        "size":ip_match.len(), "downloadedAt":"fixture"
    }]);
    initial["appRules"] = app_policy("loopback", "App")["appRules"].clone();
    initial["customAppPresets"] = app_policy("loopback", "App")["customAppPresets"].clone();
    initial["trafficRules"] = json!([
        {"id":"route-a", "type":"ipCidr", "values":["192.0.2.1/32"], "action":"proxy", "enabled":true},
        {"id":"route-b", "type":"ipCidr", "values":["192.0.2.1/32"], "action":"block", "enabled":true}
    ]);
    initial["routeRuleOrder"] = json!(["route-a", "route-b"]);
    initial["dnsRules"] = dns_policy(21)["dnsRules"].clone();
    initial["dnsRuleOrder"] = dns_policy(21)["dnsRuleOrder"].clone();
    initial["fakeIpFilter"] = json!(true);
    initial["fakeIpFilterList"] = json!([deleted_exception]);
    let hosts = |id, address| {
        json!({
            "id":id, "name":id, "enabled":true, "type":"hosts",
            "predefined":{"resource-dns.example.invalid":[address]}
        })
    };
    let dns_servers = initial["dnsServers"].as_array_mut().unwrap();
    let cache_answer_changed = Arc::new(AtomicBool::new(false));
    // Dial-side lookups skip FakeIP. Use different local answers for the
    // exception's domestic resolver and the normal remote fallback.
    for (id, last_octet) in [("builtin-domestic", 41), ("builtin-remote", 42)] {
        let dns = tokio::net::UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
        let port = dns.local_addr().unwrap().port();
        let cache_answer_changed = Arc::clone(&cache_answer_changed);
        servers.spawn(async move {
            let mut query = [0; 512];
            loop {
                let (len, peer) = match dns.recv_from(&mut query).await {
                    // Windows can report the deliberately late reply to a closed
                    // client port on the next receive. Keep serving later queries.
                    Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::ConnectionReset => {
                        continue
                    }
                    result => result.unwrap(),
                };
                // These controlled queries contain one uncompressed question. Copy
                // its name and type, omitting any EDNS records from the request.
                let question_end =
                    12 + query[12..len].iter().position(|byte| *byte == 0).unwrap() + 5;
                if query[13..question_end].starts_with(b"timeout-") {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                let mut response = query[..question_end].to_vec();
                let is_a = response[question_end - 4..question_end - 2] == [0, 1];
                response[2..4].copy_from_slice(&[0x81, 0x80]);
                response[6..12].copy_from_slice(&[0, u8::from(is_a), 0, 0, 0, 0]);
                if is_a {
                    let cache_query = query[13..question_end].starts_with(b"cache-");
                    let answer = if cache_query {
                        42 + u8::from(cache_answer_changed.load(Ordering::SeqCst))
                    } else {
                        last_octet
                    };
                    response.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1]);
                    response.extend_from_slice(&u32::from(cache_query).to_be_bytes());
                    response.extend_from_slice(&[0, 4, 192, 0, 2, answer]);
                }
                dns.send_to(&response, peer).await.unwrap();
            }
        });
        let resource = dns_servers.iter_mut().find(|row| row["id"] == id).unwrap();
        *resource = json!({
            "id": id, "name": id, "enabled": true, "type": "udp",
            "endpoint": { "host": "127.0.0.1", "port": port },
            "outbound": { "type": "direct" },
        });
    }
    dns_servers.extend([
        hosts("hosts-a", "192.0.2.31"),
        hosts("hosts-b", "192.0.2.33"),
    ]);
    initial["dnsServerGroups"] = json!([{
        "id":"hosts-group", "name":"Hosts group", "enabled":true,
        "mode":"fallback", "members":["hosts-a"]
    }]);
    // A legacy document can omit the entire DNS options object.
    initial.as_object_mut().unwrap().remove("dnsConfig");
    rt.config.save_full(&initial).unwrap();
    // A verified pin can only refer to an already saved node.
    initial["autoSelectPins"] = json!([{"target":{"scope":"global"},"serverId":"app-route"}]);
    rt.config.save_full(&initial).unwrap();
    // This raw fixture only seeds trafficRules; load its compatibility mirrors
    // before starting so the first DNS edit cannot change the external route files.
    let running = rt.config.load_full().unwrap();
    assert!(running["dnsConfig"].is_object());
    let started = rt.start(running.clone()).await.unwrap();
    let generation = rt.core_generation();
    let runtime = &rt;
    let lookup_result = |name: &'static str| async move {
        runtime
            .runtime_management_client(generation)
            .await
            .unwrap()
            .lookup_public_dns(name, Duration::from_secs(2))
            .await
    };
    let lookup = |name| async move { lookup_result(name).await.unwrap().addresses };
    let dns_answer = || lookup("restore-dns.example.invalid");
    let resource_answer = || lookup("resource-dns.example.invalid");
    assert_eq!(dns_answer().await, ["192.0.2.21"]);
    assert_eq!(resource_answer().await, ["192.0.2.31"]);
    assert_eq!(lookup(deleted_exception).await, ["192.0.2.41"]);
    assert_eq!(lookup(added_exception).await, ["192.0.2.42"]);
    assert_eq!(
        lookup("timeout-before.example.invalid").await,
        ["192.0.2.42"]
    );
    let mut held = controlled_connect(mixed, "192.0.2.1").await;
    let flow_owner = controlled_stream_echo(&mut held, "before-dns-edits").await;

    let mut pending = running.clone();
    pending["mixedPort"] = json!(next_mixed);
    rt.config.save_full(&pending).unwrap();
    let pending = rt.pending_changes();
    assert!(matches!(
        pending.config_changes.as_slice(),
        [PendingConfigChange::Setting { field, .. }] if field == "mixedPort"
    ));
    let old_revert = pending.saved_settings_revert_token.unwrap();
    // General settings restores broadcast the saved config without privacy keys.
    let mut broadcast = rt.config.load_full().unwrap();
    crate::commands::config::strip_privacy_secrets(&mut broadcast);
    let owner = StagedSaveOwner::capture(&rt, rt.config.saved_revision());
    let choice = rt.apply_runtime_candidate(broadcast, owner).await;
    assert_eq!(choice.status, "impactConfirmationRequired");

    let mut changed_servers = running["dnsServers"].clone();
    *changed_servers
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|resource| resource["id"] == "hosts-a")
        .unwrap() = hosts("hosts-a", "192.0.2.32");
    let mut changed_groups = running["dnsServerGroups"].clone();
    changed_groups[0]["members"] = json!(["hosts-b"]);
    let prepare = |key: &str, value: Value, additional: Option<(&str, Value)>| {
        rt.config
            .prepare_config_edit(|candidate| {
                candidate[key] = value;
                if let Some((key, value)) = additional {
                    candidate[key] = value;
                }
                // Full editor saves keep compatibility mirrors in sync.
                if key == "trafficRules" {
                    for mirror in ["policyRules", "customRules"] {
                        candidate[mirror] = candidate[key].clone();
                    }
                }
                Decision::Write(())
            })
            .unwrap()
            .1
            .unwrap()
    };
    let mixed_edit = prepare(
        "dnsServers",
        changed_servers.clone(),
        Some(("logLevel", json!("debug"))),
    );
    assert!(matches!(
        rt.apply_hot_config_edit(&mixed_edit).await.unwrap(),
        HotConfigEditOutcome::BlockedByPending
    ));
    assert_eq!(rt.config.saved_revision(), mixed_edit.revision);

    let mut edited_rules = running["dnsRules"].clone();
    let condition = edited_rules
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|rule| rule["id"] == "condition-dns")
        .unwrap();
    condition["values"] = json!(["restore-dns.example.invalid"]);
    let mixed_edit = prepare(
        "dnsRules",
        edited_rules.clone(),
        Some(("routeRuleOrder", json!(["route-b", "route-a"]))),
    );
    assert!(matches!(
        rt.apply_hot_config_edit(&mixed_edit).await.unwrap(),
        HotConfigEditOutcome::BlockedByPending
    ));
    assert_eq!(rt.config.saved_revision(), mixed_edit.revision);
    assert_eq!(dns_answer().await, ["192.0.2.21"]);

    let added_exceptions = json!([deleted_exception, added_exception]);
    for (key, value) in [
        ("mixedPort", json!(mixed)),
        ("dnsConfig", json!({ "takeoverSystemDns": true })),
        (
            "dnsDefaults",
            json!({
                "unmatchedAction": { "type": "server", "serverId": "builtin-remote" },
                "realQueryFallbackAction": { "type": "server", "serverId": "builtin-remote" }
            }),
        ),
    ] {
        let mixed_edit = prepare(
            "fakeIpFilterList",
            added_exceptions.clone(),
            Some((key, value)),
        );
        assert!(
            matches!(
                rt.apply_hot_config_edit(&mixed_edit).await.unwrap(),
                HotConfigEditOutcome::BlockedByPending
            ),
            "mixed FakeIP exception edit also changed {key}"
        );
        assert_eq!(rt.config.saved_revision(), mixed_edit.revision);
        assert_eq!(rt.current_config_snapshot().as_ref(), Some(&running));
        assert_eq!(lookup(added_exception).await, ["192.0.2.42"]);
    }

    let mut dns_timeout = running["dnsConfig"].clone();
    dns_timeout["dnsTimeoutMs"] = json!(80);
    let mut mixed_dns = dns_timeout.clone();
    mixed_dns["optimisticCache"] = json!(true);
    mixed_dns["takeoverSystemDns"] = json!(false);
    let mixed_edit = prepare("dnsConfig", mixed_dns, None);
    assert!(matches!(
        rt.apply_hot_config_edit(&mixed_edit).await.unwrap(),
        HotConfigEditOutcome::BlockedByPending
    ));
    assert_eq!(rt.config.saved_revision(), mixed_edit.revision);
    assert_eq!(rt.current_config_snapshot().as_ref(), Some(&running));

    let changed_order = json!(["restore-dns", "resource-dns", "condition-dns"]);
    let remaining_exceptions = json!([added_exception]);
    for (key, value, phase, name, expected) in [
        (
            "fakeIpFilterList",
            added_exceptions,
            "add-fakeip-exception",
            added_exception,
            "192.0.2.41",
        ),
        (
            "fakeIpFilterList",
            remaining_exceptions.clone(),
            "delete-fakeip-exception",
            deleted_exception,
            "192.0.2.42",
        ),
        (
            "fakeIpFilter",
            json!(false),
            "disable-fakeip-exceptions",
            added_exception,
            "192.0.2.42",
        ),
        (
            "fakeIpFilter",
            json!(true),
            "enable-fakeip-exceptions",
            added_exception,
            "192.0.2.41",
        ),
        (
            "dnsServers",
            changed_servers,
            "edit-server",
            "resource-dns.example.invalid",
            "192.0.2.32",
        ),
        (
            "dnsServerGroups",
            changed_groups,
            "edit-group",
            "resource-dns.example.invalid",
            "192.0.2.33",
        ),
        (
            "dnsRules",
            edited_rules.clone(),
            "edit-condition",
            "restore-dns.example.invalid",
            "192.0.2.23",
        ),
        (
            "dnsRuleOrder",
            changed_order.clone(),
            "move-to-bottom",
            "restore-dns.example.invalid",
            "192.0.2.21",
        ),
    ] {
        let edit = prepare(key, value, None);
        let receipt = match rt.apply_hot_config_edit(&edit).await.unwrap() {
            HotConfigEditOutcome::Saved {
                runtime_apply: Some(receipt),
                ..
            } => receipt,
            HotConfigEditOutcome::BlockedByPending => {
                panic!("{phase} was blocked by the pending port change")
            }
            _ => panic!("{phase} must hot apply over a pending port change"),
        };
        assert_eq!(receipt.status, "hotApplied", "{:?}", receipt.reasons);
        assert_eq!(receipt.runtime_generation, Some(generation));
        assert_eq!(rt.config.current().unwrap(), edit.candidate);
        let mut live = edit.candidate;
        live["mixedPort"] = json!(mixed);
        assert_eq!(rt.current_config_snapshot(), Some(live));
        assert_eq!(lookup(name).await, [expected]);
        assert_eq!(rt.status().pid, started.pid);
        assert_eq!(rt.core_generation(), generation);
        assert_eq!(controlled_stream_echo(&mut held, phase).await, flow_owner);
        let pending = rt.pending_changes();
        assert!(pending.pending_apply);
        assert!(matches!(
            pending.config_changes.as_slice(),
            [PendingConfigChange::Setting { field, .. }] if field == "mixedPort"
        ));
    }
    let mut dns_options = dns_timeout;
    for (enabled, name, expected) in [
        (true, "cache-on.example.invalid", "192.0.2.42"),
        (false, "cache-off.example.invalid", "192.0.2.43"),
    ] {
        dns_options["optimisticCache"] = json!(enabled);
        let edit = prepare("dnsConfig", dns_options.clone(), None);
        let receipt = match rt.apply_hot_config_edit(&edit).await.unwrap() {
            HotConfigEditOutcome::Saved {
                runtime_apply: Some(receipt),
                ..
            } => receipt,
            HotConfigEditOutcome::BlockedByPending => {
                panic!("optimistic cache={enabled} was blocked by the pending port change")
            }
            _ => panic!("optimistic cache={enabled} must hot apply"),
        };
        assert_eq!(receipt.status, "hotApplied", "{:?}", receipt.reasons);
        assert_eq!(receipt.core_state, Some("committed"));
        assert_eq!(receipt.runtime_generation, Some(generation));
        assert_eq!(rt.config.current().unwrap(), edit.candidate);
        let mut live = edit.candidate;
        live["mixedPort"] = json!(mixed);
        assert_eq!(rt.current_config_snapshot(), Some(live));
        assert_eq!(rt.status().pid, started.pid);
        assert_eq!(rt.core_generation(), generation);

        // The resolver changes its A answer as the one-second cache entry
        // expires. Only the enabled policy may serve the old answer first.
        cache_answer_changed.store(false, Ordering::SeqCst);
        assert_eq!(lookup(name).await, ["192.0.2.42"]);
        cache_answer_changed.store(true, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(lookup(name).await, [expected]);
        assert_eq!(controlled_stream_echo(&mut held, name).await, flow_owner);
        assert!(matches!(
            rt.pending_changes().config_changes.as_slice(),
            [PendingConfigChange::Setting { field, .. }] if field == "mixedPort"
        ));
    }
    assert!(!rt.revert_saved_proxy_settings(&old_revert, |_| {}).await);
    assert_eq!(
        rt.confirm_runtime_impact_choice(choice.impact_confirmation.unwrap())
            .await
            .status,
        "conflict"
    );
    assert_eq!(
        rt.apply_pending_transaction(None).await.status,
        "impactConfirmationRequired"
    );

    let before_revert = rt.current_config_snapshot().unwrap();
    assert_ne!(changed_order, running["dnsRuleOrder"]);
    assert_eq!(before_revert["dnsRuleOrder"], changed_order);
    assert_eq!(dns_answer().await, ["192.0.2.21"]);
    let port_revert = rt.pending_changes().saved_settings_revert_token.unwrap();
    assert!(rt.revert_saved_proxy_settings(&port_revert, |_| {}).await);
    let reverted = rt.config.current().unwrap();
    assert_eq!(reverted["dnsConfig"], dns_options);
    assert_eq!(reverted["dnsRuleOrder"], changed_order);
    assert_eq!(reverted["dnsRules"], edited_rules);
    assert_eq!(reverted["fakeIpFilterList"], remaining_exceptions);
    assert_eq!(reverted, before_revert);
    assert_eq!(rt.current_config_snapshot(), Some(before_revert.clone()));
    assert!(!rt.pending_changes().pending_apply);
    assert_eq!(dns_answer().await, ["192.0.2.21"]);
    assert_eq!(lookup(added_exception).await, ["192.0.2.41"]);
    assert_eq!(lookup(deleted_exception).await, ["192.0.2.42"]);
    assert_eq!(
        controlled_stream_echo(&mut held, "revert-port").await,
        flow_owner
    );
    assert!(matches!(
        lookup_result("timeout-after.example.invalid").await,
        Err(polaris_singbox_grpc::RuntimeConfigError::Call(
            polaris_singbox_grpc::ClientError::Status(status)
        )) if status.message() == "DNS lookup failed"
    ));

    let mut pending = before_revert;
    pending["mixedPort"] = json!(next_mixed);
    rt.config.save_full(&pending).unwrap();
    let mut reset_dns = running["dnsConfig"].clone();
    reset_dns["optimisticCache"] = json!(false);
    let reset = prepare("dnsConfig", reset_dns.clone(), None);
    let HotConfigEditOutcome::Saved {
        runtime_apply: Some(receipt),
        ..
    } = rt.apply_hot_config_edit(&reset).await.unwrap()
    else {
        panic!("clearing DNS timeout must hot apply over a pending port change");
    };
    assert_eq!(receipt.status, "hotApplied", "{:?}", receipt.reasons);
    assert_eq!(rt.config.current().unwrap(), reset.candidate);
    assert_eq!(
        rt.current_config_snapshot().unwrap()["dnsConfig"],
        reset_dns
    );
    assert_eq!(rt.current_config_snapshot().unwrap()["mixedPort"], mixed);
    assert_eq!(rt.status().pid, started.pid);
    assert_eq!(
        lookup("timeout-reset.example.invalid").await,
        ["192.0.2.42"]
    );

    let dns_categories = &[BackupCategory::DnsRules, BackupCategory::DnsResources];
    let save = |backup: &Value, categories: &[BackupCategory]| {
        let mut imported = json!({"version":"1.2", "platform":"android", "config":backup});
        if categories.contains(&BackupCategory::AppRules) {
            imported["config"]["customAppPresets"][0]["packageNames"] =
                json!(["org.example.reader"]);
        }
        let parsed = polaris_store::backup::parse_backup_value(imported).unwrap();
        backup_import_save_core(&rt.config, &parsed.config, categories, None).unwrap()
    };
    let saved = save(&dns_policy(22), dns_categories);
    let scope = saved
        .desktop_rule_restore_scope(dns_categories, platform)
        .unwrap();
    let (desired, revision) = rt
        .config
        .load_full_if_saved_revision(saved.revision, std::convert::identity)
        .unwrap()
        .unwrap();
    let receipt = rt
        .apply_saved_edit_if_current(
            saved.previous,
            desired.clone(),
            StagedSaveOwner::capture(&rt, revision),
            scope,
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(receipt.status, "hotApplied");
    assert_eq!(rt.status().pid, started.pid);
    assert_eq!(rt.core_generation(), generation);
    assert_eq!(rt.config.current().unwrap()["mixedPort"], next_mixed);
    assert_eq!(rt.current_config_snapshot().unwrap()["mixedPort"], mixed);
    assert_eq!(dns_answer().await, ["192.0.2.22"]);
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", mixed))
        .await
        .is_ok());
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", next_mixed))
        .await
        .is_err());

    let pending = rt.pending_changes();
    assert!(pending.pending_apply);
    assert!(
        rt.revert_saved_proxy_settings(&pending.saved_settings_revert_token.unwrap(), |_| {})
            .await
    );
    let mut reverted = desired;
    reverted["mixedPort"] = json!(mixed);
    assert_eq!(rt.config.current().unwrap(), reverted);
    assert_eq!(dns_answer().await, ["192.0.2.22"]);
    assert_eq!(resource_answer().await, ["192.0.2.33"]);
    assert!(!rt.pending_changes().pending_apply);

    let mut combined = dns_policy(24);
    let app_only = app_policy("app-route", "App only");
    let combined_app = app_policy("loopback", "Combined policy");
    combined["appRules"] = combined_app["appRules"].clone();
    combined["customAppPresets"] = combined_app["customAppPresets"].clone();
    let mut traffic =
        polaris_store::backup::pick_categories(&reverted, &[BackupCategory::CustomRules]);
    traffic["trafficRules"][1]["action"] = json!("proxy");
    traffic["trafficRules"][1]["targetServerId"] = json!("app-route");
    traffic["routeRuleOrder"] = json!(["route-b", "route-a"]);
    for (backup, categories, dns, route, traffic_route) in [
        (
            app_only,
            &[BackupCategory::AppRules][..],
            "192.0.2.22",
            "app-route",
            "original-route",
        ),
        (
            combined,
            &[BackupCategory::DnsRules, BackupCategory::AppRules][..],
            "192.0.2.24",
            "original-route",
            "original-route",
        ),
        (
            traffic,
            &[BackupCategory::CustomRules][..],
            "192.0.2.24",
            "original-route",
            "app-route",
        ),
    ] {
        let mut pending = reverted;
        pending["mixedPort"] = json!(next_mixed);
        rt.config.save_full(&pending).unwrap();
        let saved = save(&backup, categories);
        let scope = saved
            .desktop_rule_restore_scope(categories, platform)
            .unwrap();
        assert!(saved
            .desktop_rule_restore_scope(categories, "android")
            .is_none());
        assert!(saved
            .desktop_rule_restore_scope(
                &[BackupCategory::AppRules, BackupCategory::GeneralSettings],
                platform
            )
            .is_none());
        let (desired, revision) = rt
            .config
            .load_full_if_saved_revision(saved.revision, std::convert::identity)
            .unwrap()
            .unwrap();
        let receipt = rt
            .apply_saved_edit_if_current(
                saved.previous,
                desired.clone(),
                StagedSaveOwner::capture(&rt, revision),
                scope,
                |_| {},
            )
            .await
            .expect("restored rules must publish independently of pending listener settings");
        assert_eq!(receipt.status, "hotApplied", "{:?}", receipt.reasons);
        assert_eq!(receipt.core_state, Some("committed"));
        assert_eq!(rt.status().pid, started.pid);
        assert_eq!(rt.core_generation(), generation);
        assert_eq!(rt.config.current().unwrap(), desired);
        reverted = desired;
        reverted["mixedPort"] = json!(mixed);
        assert_eq!(rt.current_config_snapshot().as_ref(), Some(&reverted));
        if categories.contains(&BackupCategory::AppRules) {
            assert_eq!(reverted["appRules"], backup["appRules"]);
            assert_eq!(reverted["customAppPresets"], backup["customAppPresets"]);
        }
        if categories.contains(&BackupCategory::CustomRules) {
            assert_eq!(reverted["routeRuleOrder"], backup["routeRuleOrder"]);
        }
        assert!(controlled_http_request(mixed, "traffic-restored")
            .await
            .ends_with(traffic_route));
        assert_eq!(dns_answer().await, [dns]);
        if cfg!(target_os = "linux") {
            assert!(
                controlled_http_request_to(mixed, "192.0.2.2", "app-restore")
                    .await
                    .ends_with(route)
            );
        }
        assert_eq!(
            controlled_stream_echo(&mut held, "app-restore").await,
            flow_owner
        );
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", next_mixed))
            .await
            .is_err());
        let pending = rt.pending_changes();
        assert!(matches!(
            pending.config_changes.as_slice(),
            [PendingConfigChange::Setting { field, .. }] if field == "mixedPort"
        ));
        assert!(
            rt.revert_saved_proxy_settings(&pending.saved_settings_revert_token.unwrap(), |_| {})
                .await
        );
        assert_eq!(rt.config.current().unwrap(), reverted);
        assert!(!rt.pending_changes().pending_apply);
        assert_eq!(dns_answer().await, [dns]);
        assert!(controlled_http_request(mixed, "traffic-reverted")
            .await
            .ends_with(traffic_route));
        assert_eq!(rt.status().pid, started.pid);
        assert_eq!(rt.core_generation(), generation);
        assert_eq!(
            controlled_stream_echo(&mut held, "after-port-revert").await,
            flow_owner
        );
    }

    // Direct editor saves must also keep the pending listener independent.
    let mut pending = reverted.clone();
    pending["mixedPort"] = json!(next_mixed);
    rt.config.save_full(&pending).unwrap();
    let mut defaults = reverted["dnsDefaults"].clone();
    defaults["realQueryFallbackAction"] = json!({"type":"server", "serverId":"builtin-domestic"});
    let mut rules = reverted["trafficRules"].clone();
    rules[0]["enabled"] = json!(false);
    let mut apps = reverted["appRules"].clone();
    apps[0]["targetServerId"] = json!("app-route");
    assert_eq!(reverted["autoSelectPins"][0]["serverId"], "app-route");
    let mut added = reverted["servers"].clone();
    let mut copy = added[1].clone();
    copy["id"] = json!("copy");
    copy["name"] = json!("Copy");
    added.as_array_mut().unwrap().push(copy);
    let mut batch = added.clone();
    for id in ["batch-1", "batch-2"] {
        let mut node = added[1].clone();
        node["id"] = json!(id);
        node["name"] = json!(id);
        batch.as_array_mut().unwrap().push(node);
    }
    let mut edited = added.clone();
    edited[1]["port"] = json!(outbound_port);
    let mixed_edit = prepare(
        "servers",
        added.clone(),
        Some(("selectedServerId", json!("copy"))),
    );
    assert!(matches!(
        rt.apply_hot_config_edit(&mixed_edit).await.unwrap(),
        HotConfigEditOutcome::BlockedByPending
    ));
    assert_eq!(rt.config.saved_revision(), mixed_edit.revision);
    for (key, value, target, app_target) in [
        (
            "routeRuleOrder",
            json!(["route-a", "route-b"]),
            "original-route",
            "original-route",
        ),
        ("trafficRules", rules, "app-route", "original-route"),
        ("appRules", apps, "app-route", "app-route"),
        (
            "appRoutingEnabled",
            json!(false),
            "app-route",
            "original-route",
        ),
        (
            "regionRouting",
            json!({"enabled":false, "region":"cn", "reverse":false}),
            "app-route",
            "original-route",
        ),
        (
            "networkProfiles",
            json!([{"id":"office","name":"Office","enabled":true,"match":{"ssids":["Office"]}}]),
            "app-route",
            "original-route",
        ),
        ("networkProfiles", json!([]), "app-route", "original-route"),
        ("servers", added.clone(), "app-route", "original-route"),
        ("servers", edited, "original-route", "original-route"),
        ("servers", added.clone(), "app-route", "original-route"),
        ("servers", batch, "app-route", "original-route"),
        ("servers", added, "app-route", "original-route"),
        (
            "servers",
            reverted["servers"].clone(),
            "app-route",
            "original-route",
        ),
        ("logLevel", json!("warn"), "app-route", "original-route"),
        ("dnsDefaults", defaults, "app-route", "original-route"),
    ] {
        let edit = prepare(key, value, None);
        let HotConfigEditOutcome::Saved {
            runtime_apply: Some(receipt),
            ..
        } = rt.apply_hot_config_edit(&edit).await.unwrap()
        else {
            panic!("{key} must hot apply over a pending port change");
        };
        assert_eq!(receipt.status, "hotApplied", "{:?}", receipt.reasons);
        assert_eq!(rt.config.current().unwrap(), edit.candidate);
        reverted = edit.candidate;
        reverted["mixedPort"] = json!(mixed);
        assert_eq!(rt.current_config_snapshot().as_ref(), Some(&reverted));
        assert!(controlled_http_request(mixed, key).await.ends_with(target));
        if cfg!(target_os = "linux") {
            assert!(controlled_http_request_to(mixed, "192.0.2.2", key)
                .await
                .ends_with(app_target));
        }
        assert_eq!(controlled_stream_echo(&mut held, key).await, flow_owner);
    }
    assert_eq!(reverted["autoSelectPins"], json!([]));
    // The fallback handles non-address questions. Dial-side A lookups
    // continue to use the real-address rule ahead of it.
    assert_eq!(
        lookup("fallback-edited.example.invalid").await,
        ["192.0.2.42"]
    );
    let mut defaults = reverted["dnsDefaults"].clone();
    defaults["unmatchedAction"] = json!({"type":"server", "serverId":"builtin-domestic"});
    let mut dns = reverted["dnsConfig"].clone();
    dns["enableFakeIp"] = json!(false);
    dns["fakeIpTunAutoEnable"] = json!(false);
    let edit = prepare("dnsDefaults", defaults, Some(("dnsConfig", dns)));
    let HotConfigEditOutcome::Saved {
        runtime_apply: Some(receipt),
        ..
    } = rt.apply_hot_config_edit(&edit).await.unwrap()
    else {
        panic!("the default DNS action and its FakeIP flags must apply together");
    };
    assert_eq!(receipt.status, "hotApplied", "{:?}", receipt.reasons);
    reverted = edit.candidate;
    reverted["mixedPort"] = json!(mixed);
    assert_eq!(rt.current_config_snapshot().as_ref(), Some(&reverted));
    assert_eq!(
        lookup("default-edited.example.invalid").await,
        ["192.0.2.41"]
    );
    assert_eq!(
        controlled_stream_echo(&mut held, "dns-default").await,
        flow_owner
    );
    // A background subscription refresh can replace the route's SOCKS endpoint.
    let mut refreshed = reverted["servers"].clone();
    refreshed[1]["port"] = json!(outbound_port);
    refreshed[1]["subscriptionId"] = json!("office");
    let edit = prepare(
        "servers",
        refreshed,
        Some(("subscriptions", json!([{"id":"office", "name":"Office"}]))),
    );
    let HotConfigEditOutcome::Saved {
        runtime_apply: Some(receipt),
        ..
    } = rt.apply_hot_subscription_edit(&edit, false).await.unwrap()
    else {
        panic!("subscription refresh must hot apply independently of the listener");
    };
    assert_eq!(receipt.status, "hotApplied", "{:?}", receipt.reasons);
    reverted = edit.candidate;
    reverted["mixedPort"] = json!(mixed);
    assert_eq!(rt.current_config_snapshot().as_ref(), Some(&reverted));
    assert!(controlled_http_request(mixed, "refreshed")
        .await
        .ends_with("original-route"));
    assert_eq!(
        controlled_stream_echo(&mut held, "refreshed").await,
        flow_owner
    );
    let pending = rt.pending_changes();
    assert!(matches!(
        pending.config_changes.as_slice(),
        [PendingConfigChange::Setting { field, .. }] if field == "mixedPort"
    ));
    assert!(
        rt.revert_saved_proxy_settings(&pending.saved_settings_revert_token.unwrap(), |_| {})
            .await
    );
    assert_eq!(rt.config.current().unwrap(), reverted);
    assert!(controlled_http_request(mixed, "after-reorder")
        .await
        .ends_with("original-route"));
    assert_eq!(rt.status().pid, started.pid);
    assert_eq!(rt.core_generation(), generation);

    // A previously saved hot-capable edit must not publish with the DNS restore.
    reverted["logLevel"] = json!("debug");
    reverted["mixedPort"] = json!(next_mixed);
    rt.config.save_full(&reverted).unwrap();
    let edit = prepare("dnsServers", running["dnsServers"].clone(), None);
    assert!(matches!(
        rt.apply_hot_config_edit(&edit).await.unwrap(),
        HotConfigEditOutcome::BlockedByPending
    ));
    assert_eq!(rt.config.saved_revision(), edit.revision);
    assert_eq!(resource_answer().await, ["192.0.2.33"]);
    let saved = save(&dns_policy(21), dns_categories);
    let scope = saved
        .desktop_rule_restore_scope(dns_categories, platform)
        .unwrap();
    let (desired, revision) = rt
        .config
        .load_full_if_saved_revision(saved.revision, std::convert::identity)
        .unwrap()
        .unwrap();
    assert_eq!(desired["logLevel"], "debug");
    assert!(rt
        .apply_saved_edit_if_current(
            saved.previous,
            desired,
            StagedSaveOwner::capture(&rt, revision),
            scope,
            |_| {},
        )
        .await
        .is_none());
    assert_ne!(rt.current_config_snapshot().unwrap()["logLevel"], "debug");
    assert_eq!(dns_answer().await, ["192.0.2.24"]);
    assert!(rt.pending_changes().pending_apply);
    rt.stop().await.unwrap();
}

#[tokio::test]
async fn failed_repair_keeps_debt_and_new_core_invalidates_old_publication() {
    let (rt, _dir, a, b, api) = rule_debt_fixture(false);
    let intent = rt.register_selector_intent();
    assert!(
        rt.sync_custom_rule_files(
            &serde_json::from_value::<UserConfig>(b.clone()).unwrap(),
            rt.core_generation(),
            intent
        )
        .await
    );
    api.fail_reads.store(true, Ordering::SeqCst);
    assert_eq!(
        rt.switch_mode_with(a.clone(), true).await,
        SwitchOutcome::Deferred
    );
    assert!(rt.has_uncommitted_rule_content());
    assert_eq!(*rt.current_config.read().unwrap(), Some(a));
    assert_rule_bytes(&api, &b);
    rt.bump_generation();
    assert!(!rt.has_uncommitted_rule_content());
}
#[tokio::test]
async fn old_rule_readback_cannot_republish_into_replacement_core_generation() {
    let (rt, _dir, a, b, api) = rule_debt_fixture(true);
    let old = {
        let rt = rt.clone();
        tokio::spawn(async move { rt.switch_mode_with(b, false).await })
    };
    tokio::time::timeout(Duration::from_secs(2), api.entered.notified())
        .await
        .unwrap();
    rt.bump_generation();
    let content =
        build_custom_rule_files(&serde_json::from_value::<UserConfig>(a.clone()).unwrap())
            .into_values()
            .next()
            .unwrap();
    crate::runtime::proxy::startup::atomic_write_custom_rule(&api.path, &content).unwrap();
    api.release.notify_one();
    assert_eq!(old.await.unwrap(), SwitchOutcome::Pending);
    assert_rule_bytes(&api, &a);
    assert!(!rt.has_uncommitted_rule_content());
}

#[tokio::test]
async fn attest_discards_intent_or_core_replaced_while_read_is_pending() {
    for replace_core in [false, true] {
        let (rt, _dir, sink, events) = reassert_runtime_watching_errors(
            &reassert_config("node-a"),
            ab_tags(),
            BTreeMap::new(),
        );
        let intent = rt.selector_reconcile.intent_generation();
        let generation = rt.gate.generation();
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        *sink.groups_pause.lock().unwrap() = Some((entered.clone(), release.clone()));
        let observer = rt.clone();
        let task = tokio::spawn(async move {
            observer
                .attest_runtime_selector(&applied("A", &[]), generation, intent)
                .await;
        });
        entered.notified().await;
        if replace_core {
            rt.bump_generation();
        } else {
            let _serial = rt
                .switch_serial
                .try_lock()
                .expect("readback must not hold switch mutex");
            rt.register_selector_intent();
            *rt.current_config.write().unwrap() = Some(reassert_config("node-b"));
        }
        *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "B")]);
        release.notify_one();
        task.await.unwrap();
        assert!(events.lock().unwrap().is_empty());
        assert!(rt.status().error_code.is_none());
    }
}
#[test]
fn block_mode_attestation_checks_rule_selectors_without_global_member() {
    let outcome = ReassertOutcome {
        stage1: Stage1Outcome::NoGlobalSelector,
        rule_intents: vec![("rule-a".into(), "A".into())],
    };
    assert!(matches!(
        attest_runtime_selection(&outcome, Some(&[group("rule-a", "A")])),
        SelectorAttestation::Match
    ));
    assert!(matches!(
        attest_runtime_selection(&outcome, Some(&[group("rule-a", "B")])),
        SelectorAttestation::RuleDrift { .. }
    ));
}

#[tokio::test]
async fn auto_failover_disk_rollback_failure_retains_persisted_target_for_reconciliation() {
    let (rt, _dir) = test_runtime();
    let config = two_node_config(7890, "node-a");
    rt.config.save_full(&config).unwrap();
    mark_running_with_snapshot(&rt, &config);
    let candidate = RuntimeCandidate {
        id: "node-b".into(),
        name: "Node B".into(),
        tag: "Node B".into(),
    };
    let fingerprint = crate::runtime::node_fingerprints::measurement_table_json(&config)
        .remove("node-b")
        .unwrap();
    let config_manager = Arc::clone(&rt.config);
    let api =
        AttestingManagementApi::rejecting("Node A", "Node B").with_on_first_select(move || {
            let persisted: Value =
                serde_json::from_slice(&std::fs::read(config_manager.path()).unwrap()).unwrap();
            assert_eq!(persisted["selectedServerId"], "node-b");
            // Arm only after the target reached disk. Keep that file readable:
            // removing the directory makes rollback read defaults and skip its
            // CAS as superseded, never exercising a rollback write failure.
            config_manager.fail_next_config_persist_for_test();
        });
    let outcome = rt
        .auto_hot_switch_transaction_with_api(
            rt.core_generation(),
            "node-a",
            &candidate,
            &fingerprint,
            None,
            &api,
        )
        .await;
    assert!(
        matches!(outcome, AutoHotSwitchOutcome::ReconcilePending { .. }),
        "rollback persistence failure must remain recoverable: {outcome:?}"
    );
    assert_eq!(
        *api.puts.lock().unwrap(),
        vec![
            ("proxy-selector".to_string(), "Node B".to_string()),
            ("proxy-selector".to_string(), "Node A".to_string()),
        ]
    );
    assert_eq!(*api.selected.lock().unwrap(), "Node A");
    assert_eq!(
        rt.current_config_snapshot().unwrap()["selectedServerId"],
        "node-a"
    );
    assert_eq!(rt.config.current().unwrap()["selectedServerId"], "node-b");
    assert!(rt.selector_reconcile.is_required());
    let status = rt.status();
    assert_eq!(status.error_code.as_deref(), Some(code::EXIT_MISMATCH));
    assert!(
        status
            .error
            .as_deref()
            .is_some_and(|error| error.contains("injected config persistence failure")),
        "must reach the rollback write leg, not fail a disk read: {:?}",
        status.error
    );
    assert_eq!(status.pid, 424242);
    let persisted: Value =
        serde_json::from_slice(&std::fs::read(rt.config.path()).unwrap()).unwrap();
    assert_eq!(persisted["selectedServerId"], "node-b");
    rt.config
        .save_full(&persisted)
        .expect("the injected persistence failure must be consumed exactly once");
}

#[tokio::test]
async fn runtime_apply_leaves_mesh_direct_selector_first_and_rolls_back_failed_legs() {
    for (failure, operations, restored) in [
        (
            "none",
            &["selector:proxy-selector:direct", "mode:normal"][..],
            None,
        ),
        (
            "selector",
            &[
                "selector:proxy-selector:direct",
                "selector:proxy-selector:TS Mesh",
            ][..],
            Some(true),
        ),
        (
            "mode",
            &[
                "selector:proxy-selector:direct",
                "mode:normal",
                "selector:proxy-selector:TS Mesh",
            ][..],
            Some(true),
        ),
        (
            "rollback",
            &[
                "selector:proxy-selector:direct",
                "mode:normal",
                "selector:proxy-selector:TS Mesh",
            ][..],
            Some(false),
        ),
    ] {
        let (rt, _dir) = test_runtime();
        mark_running(&rt);
        let sink = Arc::new(TestPutSink::default());
        *sink.mode.lock().unwrap() = Some("mesh-direct".into());
        sink.mode_noop
            .store(matches!(failure, "mode" | "rollback"), Ordering::SeqCst);
        sink.follow_puts
            .store(failure != "selector", Ordering::SeqCst);
        if failure == "rollback" {
            sink.fail_at.lock().unwrap().insert(2);
        }
        *sink.groups.lock().unwrap() = Some(vec![group(PROXY_SELECTOR_TAG, "TS Mesh")]);
        *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
        let result = rt
            .leave_mesh_direct_before_publish(
                rt.gate.generation(),
                rt.selector_reconcile.intent_generation(),
            )
            .await;
        assert_eq!(result.as_ref().err().copied(), restored, "{failure}");
        assert_eq!(
            sink.operations.lock().unwrap().as_slice(),
            operations,
            "{failure}"
        );
        let mode = sink.mode.lock().unwrap().clone();
        let selected = sink.groups.lock().unwrap().as_ref().unwrap()[0]
            .selected
            .clone();
        match restored {
            None => assert_eq!(
                (mode.as_deref(), selected.as_str()),
                (Some("normal"), "direct")
            ),
            Some(true) => assert_eq!(
                (mode.as_deref(), selected.as_str()),
                (Some("mesh-direct"), "TS Mesh")
            ),
            // The split-only endpoint is not exposed: normal rules never went live.
            Some(false) => assert_eq!(
                (mode.as_deref(), selected.as_str()),
                (Some("mesh-direct"), "direct")
            ),
        }
    }
}
