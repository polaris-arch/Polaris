//! Restore into a disposable profile through the file gateway and transactional save path.
//! Reopen the profile from disk to check the saved categories.

use super::*;
use crate::runtime::config::ConfigManager;
use crate::test_support::TestDir;

fn seeded_config(manager: &ConfigManager, tag: &str) -> Value {
    let mut config = manager.load_full().unwrap();
    let manual_id = format!("{tag}-manual");
    let mesh_id = format!("{tag}-mesh");
    let subscription_id = format!("{tag}-subscription");
    let subscribed_node_id = format!("{tag}-sub-node");
    let traffic_id = format!("{tag}-traffic");
    let dns_rule_id = format!("{tag}-dns-rule");
    let dns_server_id = format!("{tag}-dns-server");
    let app_id = format!("{tag}-app");
    config["servers"] = json!([
        {
            "id": manual_id, "name": manual_id, "protocol": "vless",
            "address": "node.example.invalid", "port": 443,
            "uuid": "00000000-0000-0000-0000-000000000001"
        },
        {"id": mesh_id, "name": mesh_id, "protocol": "tailscale"},
        {
            "id": subscribed_node_id, "name": subscribed_node_id, "protocol": "vless",
            "address": "sub.example.invalid", "port": 443,
            "uuid": "00000000-0000-0000-0000-000000000002",
            "subscriptionId": subscription_id
        }
    ]);
    config["selectedServerId"] = json!(manual_id);
    config["subscriptions"] = json!([{
        "id": subscription_id, "name": subscription_id,
        "url": "https://example.invalid/subscription"
    }]);
    let traffic = json!({
        "id": traffic_id, "type": "domain", "values": ["route.example.invalid"],
        "action": "direct", "enabled": true,
        "effects": {"route": {"enabled": true, "action": "direct"}}
    });
    config["trafficRules"] = json!([traffic]);
    config["policyRules"] = config["trafficRules"].clone();
    config["customRules"] = config["trafficRules"].clone();
    config["routeRuleOrder"] = json!([traffic_id]);
    config["dnsRules"] = json!([{
        "id": dns_rule_id, "type": "domain", "values": ["dns.example.invalid"],
        "action": "direct", "enabled": true,
        "effects": {"dns": {"enabled": true, "resolver": "direct", "answerMode": "real",
            "action": {"type": "server", "serverId": dns_server_id}}}
    }]);
    config["dnsRuleOrder"] = json!([dns_rule_id]);
    config["customRuleSets"] = json!([{"id": format!("{tag}-rule-set")}]);
    config["ruleResources"] = json!([{
        "id": format!("{tag}-rule-resource"), "name": "Fixture", "category": "custom",
        "sourceUrl": "https://example.com/source.srs", "fileName": "source.srs",
        "format": "binary", "size": 64, "downloadedAt": "2026-12-18T00:00:00Z"
    }]);
    let mut dns_server = config["dnsServers"][0].clone();
    dns_server["id"] = json!(dns_server_id);
    dns_server["name"] = json!(format!("{tag} DNS"));
    config["dnsServers"]
        .as_array_mut()
        .unwrap()
        .push(dns_server);
    config["dnsDefaults"]["directServerId"] = json!(dns_server_id);
    config["appRules"] = json!([{
        "id": app_id, "appId": "synthetic.browser", "action": "direct", "enabled": true
    }]);
    config["appRulesSeeded"] = json!(true);
    config["customAppPresets"] =
        json!([{"id": format!("{tag}-preset"), "name":"Fixture", "emoji":"F"}]);
    config["logLevel"] = json!(if tag == "source" { "debug" } else { "warn" });
    // Synthetic markers only; never read or write the user's actual credentials or config.
    config["clashApiSecret"] = json!(format!("{tag}-local-secret"));
    config["privacyPasswordHash"] = json!(format!("{tag}-local-hash"));
    config["recentServerIds"] = json!([manual_id]);
    manager.save_full(&config).unwrap();
    manager.load_full().unwrap()
}

fn node_ids(config: &Value) -> Vec<&str> {
    config["servers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["id"].as_str().unwrap())
        .collect()
}

fn has_dns_server(config: &Value, id: &str) -> bool {
    config["dnsServers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|server| server["id"] == id)
}

#[test]
fn mesh_routing_restore_is_blocked_without_trusted_scope_and_old_backup_skips_it() {
    let dir = TestDir::new("polaris-backup-mesh-routing-blocked");
    let manager = ConfigManager::new(dir.clone());
    let current = seeded_config(&manager, "target");
    let before = std::fs::read(dir.path().join("config.json")).unwrap();
    let portable = json!({
        "meshRouting": {
            "schemaVersion":1, "candidateOrder":["foreign-ts"],
            "assignments":[], "overrides":[],
            "migration":{"unknownPublicPool":"reject","builtinExceptionsVersion":1}
        },
        "meshRouteState":{"foreign":"ledger"},
        "logLevel":"debug"
    });
    let error = crate::commands::config::backup_import_save_core(
        &manager,
        &portable,
        &[BackupCategory::MeshRouting, BackupCategory::GeneralSettings],
        None,
    )
    .err()
    .expect("meshRouting must be blocked before any category is saved");
    assert!(error
        .to_string()
        .contains("trusted owner-scope transaction"));
    assert_eq!(
        std::fs::read(dir.path().join("config.json")).unwrap(),
        before
    );
    assert_eq!(
        manager.load_full().unwrap()["logLevel"],
        current["logLevel"]
    );

    let foreign_legacy = json!({
        "meshRoutePolicy": {
            "schemaVersion": 999,
            "assignments": [{"cidr":"203.0.113.0/24", "target": {
                "kind":"owner", "serverId":"foreign-ts", "identityEpoch":"foreign-epoch"
            }}]
        },
        "logLevel":"debug"
    });
    assert!(crate::commands::config::backup_import_save_core(
        &manager,
        &foreign_legacy,
        &[BackupCategory::MeshRouting, BackupCategory::GeneralSettings],
        None,
    )
    .is_err());
    assert_eq!(
        std::fs::read(dir.path().join("config.json")).unwrap(),
        before
    );

    let old_backup = json!({"logLevel":"debug"});
    let saved = crate::commands::config::backup_import_save_core(
        &manager,
        &old_backup,
        &[BackupCategory::MeshRouting, BackupCategory::GeneralSettings],
        None,
    )
    .unwrap();
    assert!(saved.skipped.contains(&BackupCategory::MeshRouting));
    assert_eq!(saved.config["logLevel"], "debug");
    assert!(saved.config.get("meshRoutePolicy").is_none());
    assert!(saved.config.get("meshRouteState").is_none());
}

#[test]
fn unselected_mesh_routing_restore_keeps_latest_disk_policy_and_ledger() {
    let dir = TestDir::new("polaris-backup-mesh-routing-local-truth");
    let wire: Value = serde_json::from_str(&crate::test_support::repo_file(
        "ui/src/contracts/mesh-route-state.fixture.json",
    ))
    .unwrap();
    let mut local = polaris_store::store::default_config();
    local["meshRoutePolicy"] = wire["meshRoutePolicy"].clone();
    local["meshRouteState"] = wire["meshRouteState"].clone();
    local["meshRouteState"]["revision"] = json!("4");
    local["servers"] = json!([{
        "id":"ts-a", "name":"Local TS", "protocol":"tailscale",
        "tailscaleSettings":{"controlUrl":"https://control.example.test/path"}
    }]);
    std::fs::write(
        dir.path().join("config.json"),
        serde_json::to_vec(&local).unwrap(),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("mesh-route-state.required"),
        json!({
            "phase":"enabled", "localId":local["meshRouteState"]["localId"],
            "legacyConfigDigest":"0".repeat(64)
        })
        .to_string(),
    )
    .unwrap();
    let manager = ConfigManager::new(dir.clone());
    let stale_cache = manager.load_full().unwrap();
    assert_eq!(stale_cache["meshRouteState"]["revision"], "4");
    let mut latest = stale_cache.clone();
    latest["meshRouteState"]["revision"] = json!("5");
    latest["meshRoutePolicy"]["candidateOrder"] = json!(["ts-a", "ts-b", "ts-c"]);
    std::fs::write(
        dir.path().join("config.json"),
        serde_json::to_vec(&latest).unwrap(),
    )
    .unwrap();

    let foreign = json!({
        "logLevel":"debug",
        "meshRouting":{"schemaVersion":1,"candidateOrder":["foreign-ts"]},
        "meshRoutePolicy":{"schemaVersion":999},
        "meshRouteState":{"foreign":"ledger"}
    });
    let saved = crate::commands::config::backup_import_save_core(
        &manager,
        &foreign,
        &[BackupCategory::GeneralSettings],
        None,
    )
    .unwrap();
    assert_eq!(saved.config["logLevel"], "debug");
    assert_eq!(saved.config["meshRoutePolicy"], latest["meshRoutePolicy"]);
    assert_eq!(saved.config["meshRouteState"], latest["meshRouteState"]);
    assert!(saved.config.get("meshRouting").is_none());
    let reopened = ConfigManager::new(dir.clone()).load_full().unwrap();
    assert_eq!(reopened["meshRoutePolicy"], latest["meshRoutePolicy"]);
    assert_eq!(reopened["meshRouteState"], latest["meshRouteState"]);
}

#[test]
fn app_classification_only_backup_persists_without_live_publication() {
    let target_dir = TestDir::new("polaris-backup-app-categories-target");
    let manager = ConfigManager::new(target_dir.clone());
    let mut target = seeded_config(&manager, "target");
    target["servers"].as_array_mut().unwrap().rotate_right(1);
    manager.save_full(&target).unwrap();
    let target = manager.load_full().unwrap();
    assert_eq!(
        node_ids(&target),
        ["target-sub-node", "target-manual", "target-mesh"]
    );
    let selected = [BackupCategory::AppRules];
    let categories = json!({
        "order": ["tools", "ai", "game", "social", "video"],
        "names": {},
        "assignments": {"github": "ai"}
    });
    let source = json!({"appCategories": categories});
    let exported = pick_checked_categories(&source, &selected).unwrap();
    let parsed = parse_backup_value(json!({
        "version": BACKUP_FILE_VERSION,
        "platform": "win32",
        "config": exported
    }))
    .unwrap();
    assert_eq!(detect_categories(&parsed.config), selected);

    let saved =
        crate::commands::config::backup_import_save_core(&manager, &parsed.config, &selected, None)
            .unwrap();
    assert!(saved.skipped.is_empty());
    assert!(is_classification_only_restore(
        &parsed.config,
        &selected,
        &saved.previous,
        &saved.config
    ));
    assert_eq!(saved.config["appRules"], target["appRules"]);
    assert_eq!(saved.config["customAppPresets"], target["customAppPresets"]);
    let reopened = ConfigManager::new(target_dir.to_path_buf())
        .load_full()
        .unwrap();
    assert_eq!(reopened["appCategories"], categories);
    assert_eq!(reopened["servers"], target["servers"]);
    assert_eq!(reopened["selectedServerId"], target["selectedServerId"]);

    let mut mixed = parsed.config.clone();
    mixed["appRules"] = target["appRules"].clone();
    assert!(!is_classification_only_restore(
        &mixed,
        &selected,
        &saved.previous,
        &saved.config
    ));
    assert!(!is_classification_only_restore(
        &parsed.config,
        &[BackupCategory::AppRules, BackupCategory::GeneralSettings],
        &saved.previous,
        &saved.config
    ));
    let mut changed = saved.config.clone();
    changed["logLevel"] = json!("debug");
    assert!(!is_classification_only_restore(
        &parsed.config,
        &selected,
        &saved.previous,
        &changed
    ));
}

#[test]
fn all_legacy_categories_survive_export_preview_apply_and_reopen() {
    let source_dir = TestDir::new("polaris-backup-all-source");
    let target_dir = TestDir::new("polaris-backup-all-target");
    let source = seeded_config(&ConfigManager::new(source_dir.clone()), "source");
    let target_manager = ConfigManager::new(target_dir.clone());
    let target = seeded_config(&target_manager, "target");
    let legacy_categories: Vec<BackupCategory> = BACKUP_CATEGORIES
        .into_iter()
        .filter(|category| *category != BackupCategory::MeshRouting)
        .collect();
    let backup_config = pick_categories(&source, &legacy_categories);
    for excluded in [
        "clashApiSecret",
        "privacyPassword",
        "privacyPasswordHash",
        "recentServerIds",
    ] {
        assert!(
            backup_config.get(excluded).is_none(),
            "{excluded} must not travel"
        );
    }

    let backup_path = source_dir.path().join("synthetic.polaris-backup");
    let gateway = RecordingGateway::new(source_dir.path().join("unused-gateway"));
    let body = json!({
        "version": BACKUP_FILE_VERSION, "platform": "linux", "config": backup_config
    })
    .to_string();
    assert_eq!(
        finish_export(&gateway, Some(desktop_target(&backup_path)), &body)["success"],
        true
    );
    let ImportSource::Loaded {
        parsed: preview,
        file_path,
        preview_digest,
    } = read_import_source(&gateway, Some(desktop_target(&backup_path)))
    else {
        panic!("exported document must be readable for preview");
    };
    assert_eq!(detect_categories(&preview.config), legacy_categories);
    for category in &legacy_categories {
        assert!(
            count_category(&preview.config, *category) > 0,
            "{category:?}"
        );
    }
    let parsed = read_apply_source(&gateway, &file_path, &preview_digest).unwrap();
    let saved = crate::commands::config::backup_import_save_core(
        &target_manager,
        &parsed.config,
        &legacy_categories,
        None,
    )
    .unwrap();
    assert!(saved.skipped.is_empty());
    let reopened = ConfigManager::new(target_dir.clone()).load_full().unwrap();
    assert_eq!(
        node_ids(&reopened),
        ["source-manual", "source-mesh", "source-sub-node"]
    );
    assert_eq!(reopened["subscriptions"][0]["id"], "source-subscription");
    assert_eq!(reopened["trafficRules"][0]["id"], "source-traffic");
    assert_eq!(reopened["dnsRules"][0]["id"], "source-dns-rule");
    assert_eq!(reopened["customRuleSets"][0]["id"], "source-rule-set");
    assert_eq!(reopened["ruleResources"][0]["id"], "source-rule-resource");
    assert!(has_dns_server(&reopened, "source-dns-server"));
    assert_eq!(reopened["appRules"][0]["id"], "source-app");
    assert_eq!(reopened["logLevel"], "debug");
    assert_eq!(
        reopened["selectedServerId"],
        Value::Null,
        "stale local exit is cleared"
    );
    for excluded in ["clashApiSecret", "privacyPasswordHash", "recentServerIds"] {
        assert_eq!(
            reopened[excluded], target[excluded],
            "local {excluded} must survive"
        );
    }
}

#[test]
fn apply_rejects_backup_content_changed_since_preview() {
    let dir = TestDir::new("polaris-backup-changed-since-preview");
    let manager = ConfigManager::new(dir.clone());
    seeded_config(&manager, "target");
    let disk_before = std::fs::read(manager.path()).unwrap();
    let backup_path = dir.path().join("synthetic.polaris-backup");
    let gateway = RecordingGateway::new(dir.path().join("unused-gateway"));
    let previewed = r#"{"version":"1.2","config":{"logLevel":"debug"}}"#;
    std::fs::write(&backup_path, previewed).unwrap();
    let ImportSource::Loaded {
        file_path,
        preview_digest,
        ..
    } = read_import_source(&gateway, Some(desktop_target(&backup_path)))
    else {
        panic!("backup must be readable for preview");
    };

    // Same length and still valid: only the content binding can tell them apart.
    std::fs::write(
        &backup_path,
        r#"{"version":"1.2","config":{"logLevel":"error"}}"#,
    )
    .unwrap();
    assert_eq!(
        read_apply_source(&gateway, &file_path, &preview_digest).unwrap_err(),
        "changedSincePreview"
    );
    assert_eq!(std::fs::read(manager.path()).unwrap(), disk_before);

    std::fs::write(&backup_path, previewed).unwrap();
    let parsed = read_apply_source(&gateway, &file_path, &preview_digest).unwrap();
    assert_eq!(parsed.config["logLevel"], "debug");
}

#[test]
fn selective_restore_replaces_chosen_classes_and_preserves_unchosen_classes() {
    let source_dir = TestDir::new("polaris-backup-selected-source");
    let target_dir = TestDir::new("polaris-backup-selected-target");
    let source = seeded_config(&ConfigManager::new(source_dir.clone()), "source");
    let target_manager = ConfigManager::new(target_dir.clone());
    seeded_config(&target_manager, "target");

    let first = [
        BackupCategory::ManualNodes,
        BackupCategory::DnsRules,
        BackupCategory::AppRules,
    ];
    let first_backup = pick_categories(&source, &first);
    let saved = crate::commands::config::backup_import_save_core(
        &target_manager,
        &parse_backup_content(&json!({"version":"1.2", "config":first_backup}).to_string())
            .unwrap()
            .config,
        &first,
        None,
    )
    .unwrap();
    assert!(saved.skipped.is_empty());
    let after_first = ConfigManager::new(target_dir.clone()).load_full().unwrap();
    assert_eq!(
        node_ids(&after_first),
        ["source-manual", "target-mesh", "target-sub-node"]
    );
    assert_eq!(after_first["subscriptions"][0]["id"], "target-subscription");
    assert_eq!(after_first["trafficRules"][0]["id"], "target-traffic");
    assert_eq!(after_first["dnsRules"][0]["id"], "source-dns-rule");
    assert!(
        has_dns_server(&after_first, "source-dns-server"),
        "DNS rule dependency follows"
    );
    assert_eq!(after_first["appRules"][0]["id"], "source-app");
    assert_eq!(after_first["logLevel"], "warn");

    let second = [
        BackupCategory::MeshNodes,
        BackupCategory::Subscriptions,
        BackupCategory::CustomRules,
        BackupCategory::GeneralSettings,
    ];
    let second_backup = pick_categories(&source, &second);
    crate::commands::config::backup_import_save_core(
        &target_manager,
        &second_backup,
        &second,
        None,
    )
    .unwrap();
    let after_second = ConfigManager::new(target_dir.clone()).load_full().unwrap();
    assert_eq!(
        node_ids(&after_second),
        ["source-manual", "source-mesh", "source-sub-node"]
    );
    assert_eq!(
        after_second["subscriptions"][0]["id"],
        "source-subscription"
    );
    assert_eq!(after_second["trafficRules"][0]["id"], "source-traffic");
    assert_eq!(after_second["dnsRules"][0]["id"], "source-dns-rule");
    assert_eq!(after_second["logLevel"], "debug");
}

#[test]
fn legacy_envelopes_and_bare_config_restore_through_persistent_store() {
    let source_dir = TestDir::new("polaris-backup-legacy-source");
    let source = seeded_config(&ConfigManager::new(source_dir.clone()), "source");
    let selected = [BackupCategory::ManualNodes, BackupCategory::GeneralSettings];
    let backup = pick_categories(&source, &selected);
    let formats = [
        json!({"version":"1.0", "config":backup}).to_string(),
        json!({"version":"1.1", "config":backup}).to_string(),
        backup.to_string(),
    ];
    for (index, raw) in formats.iter().enumerate() {
        let target_dir = TestDir::new(&format!("polaris-backup-legacy-{index}"));
        let manager = ConfigManager::new(target_dir.clone());
        seeded_config(&manager, "target");
        let parsed = parse_backup_content(raw).unwrap();
        assert_eq!(parsed.platform, None);
        crate::commands::config::backup_import_save_core(&manager, &parsed.config, &selected, None)
            .unwrap();
        let reopened = ConfigManager::new(target_dir.clone()).load_full().unwrap();
        assert_eq!(
            node_ids(&reopened),
            ["source-manual", "target-mesh", "target-sub-node"]
        );
        assert_eq!(reopened["logLevel"], "debug");
    }
}

#[test]
fn legacy_shared_policy_preview_can_restore_only_dns_without_replacing_local_traffic() {
    let legacy = json!({
        "servers": [], "configSchemaVersion": 2,
        "policyRules": [{
            "id": "legacy-both", "type": "domain", "values": ["legacy.example.invalid"],
            "action": "direct", "enabled": true,
            "effects": {
                "route": {"enabled": true, "action": "direct"},
                "dns": {"enabled": true, "resolver": "direct", "answerMode": "real"}
            }
        }]
    });
    for (index, raw) in [
        json!({"version":"1.0", "config":legacy}).to_string(),
        json!({"version":"1.1", "config":legacy}).to_string(),
        legacy.to_string(),
    ]
    .iter()
    .enumerate()
    {
        let dir = TestDir::new(&format!("polaris-backup-legacy-shared-policy-{index}"));
        let manager = ConfigManager::new(dir.clone());
        let before = seeded_config(&manager, "target");
        let parsed = parse_backup_content(raw).unwrap();
        let available = detect_categories(&parsed.config);
        assert!(available.contains(&BackupCategory::DnsRules));
        let saved = crate::commands::config::backup_import_save_core(
            &manager,
            &parsed.config,
            &[BackupCategory::DnsRules],
            None,
        )
        .unwrap();
        assert!(saved.skipped.is_empty());
        let reopened = ConfigManager::new(dir.clone()).load_full().unwrap();
        assert_eq!(reopened["trafficRules"], before["trafficRules"]);
        assert_eq!(reopened["dnsRules"][0]["id"], "legacy-both");
        assert!(has_dns_server(&reopened, "target-dns-server"));
    }
}

#[test]
fn malformed_or_semantically_invalid_import_leaves_memory_disk_and_reopen_unchanged() {
    let dir = TestDir::new("polaris-backup-invalid-target");
    let manager = ConfigManager::new(dir.clone());
    let before = seeded_config(&manager, "target");
    let disk_before = std::fs::read(manager.path()).unwrap();
    for raw in ["not json", "{\"hello\":\"world\"}"] {
        assert!(parse_backup_content(raw).is_err());
        assert_eq!(manager.current().unwrap(), before);
        assert_eq!(std::fs::read(manager.path()).unwrap(), disk_before);
    }

    for (category, table) in [
        (BackupCategory::AppRules, "customAppPresets"),
        (BackupCategory::CustomRules, "ruleResources"),
        (BackupCategory::CustomRules, "networkProfiles"),
    ] {
        let invalid = json!({ (table): [{"id":"bad-row", "name":42}] });
        assert!(crate::commands::config::backup_import_save_core(
            &manager,
            &invalid,
            &[category],
            None,
        )
        .is_err());
        assert_eq!(manager.current().unwrap(), before);
        assert_eq!(std::fs::read(manager.path()).unwrap(), disk_before);
    }

    // A valid envelope can still carry an invalid setting; atomic save must reject the entire
    // selected class rather than half-persisting it or changing the in-memory current config.
    let parsed = parse_backup_content(
        &json!({"version":"1.2", "config":{"logLevel":"not-a-level"}}).to_string(),
    )
    .unwrap();
    assert!(crate::commands::config::backup_import_save_core(
        &manager,
        &parsed.config,
        &[BackupCategory::GeneralSettings],
        None,
    )
    .is_err());
    assert_eq!(manager.current().unwrap(), before);
    assert_eq!(std::fs::read(manager.path()).unwrap(), disk_before);
    assert_eq!(ConfigManager::new(dir.clone()).load_full().unwrap(), before);
}

#[test]
fn rule_restore_retains_its_baseline_and_cannot_claim_a_later_save() {
    let dir = TestDir::new("polaris-backup-rule-apply-owner");
    let manager = ConfigManager::new(dir.to_path_buf());
    let mut previous = seeded_config(&manager, "target");
    previous["mixedPort"] = 31893.into();
    manager.save_full(&previous).unwrap();
    let previous = manager.load_full().unwrap();
    let mut rule = previous["trafficRules"][0].clone();
    rule["values"] = json!(["new.example.invalid"]);
    let saved = crate::commands::config::backup_import_save_core(
        &manager,
        &json!({"trafficRules": [rule], "logLevel": "info"}),
        &[BackupCategory::CustomRules, BackupCategory::GeneralSettings],
        None,
    )
    .unwrap();
    assert!(saved.restored_traffic_rules);
    assert_eq!(saved.previous, previous);
    let (candidate, revision) = manager
        .load_full_if_saved_revision(saved.revision, std::convert::identity)
        .unwrap()
        .unwrap();
    assert_eq!(
        candidate["trafficRules"][0]["values"],
        json!(["new.example.invalid"])
    );
    assert_eq!(candidate["logLevel"], "info");
    assert_eq!(candidate["mixedPort"], previous["mixedPort"]);

    manager.save_full(&candidate).unwrap();
    assert_eq!(manager.current().unwrap(), candidate);
    assert!(manager
        .load_full_if_saved_revision(revision, |_| panic!(
            "superseded restore claimed the selector"
        ))
        .unwrap()
        .is_none());

    let unchanged_rules = crate::commands::config::backup_import_save_core(
        &manager,
        &json!({
            "trafficRules": candidate["trafficRules"],
            "routeRuleOrder": candidate["routeRuleOrder"],
            "logLevel": "debug",
        }),
        &[BackupCategory::CustomRules, BackupCategory::GeneralSettings],
        None,
    )
    .unwrap();
    assert!(!unchanged_rules.restored_traffic_rules);
    assert_eq!(unchanged_rules.previous, candidate);
    assert_eq!(unchanged_rules.config["logLevel"], "debug");
}

#[test]
fn independent_foreign_rule_dependencies_do_not_disable_or_clear_local_rules() {
    let dir = TestDir::new("polaris-backup-empty-foreign-rules");
    let manager = ConfigManager::new(dir.clone());
    let mut current = seeded_config(&manager, "target");
    current["trafficRules"][0]["type"] = json!("processName");
    current["trafficRules"][0]["values"] = json!(["synthetic.exe"]);
    current["policyRules"] = current["trafficRules"].clone();
    current["customRules"] = current["trafficRules"].clone();
    manager.save_full(&current).unwrap();
    let current = manager.load_full().unwrap();
    let backup = json!({
        "trafficRules": [], "customRuleSets": [], "ruleResources": [],
        "networkProfiles": [{"id":"foreign-profile", "name":"Foreign", "enabled":true,
            "probe":"auto", "match":{"ssids":["Fixture Network"]}}]
    });
    let saved = crate::commands::config::backup_import_save_core(
        &manager,
        &backup,
        &[BackupCategory::CustomRules],
        None,
    )
    .unwrap();
    assert!(saved.skipped.is_empty());
    assert!(!saved.restored_traffic_rules);
    let reopened = ConfigManager::new(dir.clone()).load_full().unwrap();
    for key in [
        "trafficRules",
        "routeRuleOrder",
        "dnsRules",
        "dnsRuleOrder",
        "dnsServers",
    ] {
        assert_eq!(reopened[key], current[key]);
    }
    assert_eq!(reopened["customRuleSets"], current["customRuleSets"]);
    assert_eq!(reopened["ruleResources"], current["ruleResources"]);
    assert!(reopened["networkProfiles"]
        .as_array()
        .unwrap()
        .iter()
        .any(|profile| profile["id"] == "foreign-profile"));
}

#[test]
fn foreign_process_condition_is_absent_after_import_readback_and_reopen() {
    let dir = TestDir::new("polaris-backup-foreign-process-readback");
    let manager = ConfigManager::new(dir.clone());
    let current = seeded_config(&manager, "target");
    let traffic = json!([
        {"id":"domain-rule", "type":"domain", "values":["kept.example.invalid"],
            "action":"block", "enabled":true},
        {"id":"foreign-process", "type":"processName", "values":["Fixture"],
            "action":"block", "enabled":true, "combineMode":"or", "conditions":[
                {"type":"processName", "values":["Fixture"]},
                {"type":"processPath", "values":["/fixture/bin/example"]},
                {"type":"domain", "values":["foreign.example.invalid"]}
            ]}
    ]);
    let order = json!(["domain-rule", "foreign-process"]);
    let parsed = parse_backup_value(json!({
        "version":"1.2", "platform": if cfg!(target_os="windows") { "linux" } else { "win32" }, "config":{
            "trafficRules":traffic, "policyRules":traffic, "customRules":traffic,
            "routeRuleOrder":order
        }
    }))
    .unwrap();
    let saved = crate::commands::config::backup_import_save_core(
        &manager,
        &parsed.config,
        &[BackupCategory::CustomRules],
        None,
    )
    .unwrap();
    assert!(saved.restored_traffic_rules);
    assert_eq!(parsed.rule_changes.adjusted, 1);

    let current_config = manager.current().unwrap();
    // The same revision-scoped read used to publish the config-change event.
    let (published, _) = manager
        .load_full_if_saved_revision(saved.revision, std::convert::identity)
        .unwrap()
        .unwrap();
    let reopened = ConfigManager::new(dir.clone()).load_full().unwrap();
    for snapshot in [&saved.config, &current_config, &published, &reopened] {
        assert_eq!(snapshot["routeRuleOrder"], order);
        assert_eq!(snapshot["dnsRules"], current["dnsRules"]);
        for key in ["trafficRules", "policyRules", "customRules"] {
            let mut expected = traffic.clone();
            expected[1] = json!({"id":"foreign-process", "type":"domain", "values":["foreign.example.invalid"],
                "action":"block", "enabled":true});
            assert_eq!(snapshot[key], expected);
        }
    }
}

#[test]
fn original_domain_rule_shape_survives_restore_save_and_reopen() {
    let dir = TestDir::new("polaris-backup-original-domain-rule");
    let manager = ConfigManager::new(dir.clone());
    seeded_config(&manager, "target");
    let backup = json!({"customRules":[{
        "id":"old-domain", "domains":["*.legacy.example.invalid"],
        "action":"proxy", "enabled":true, "bypassFakeIP":true,
        "remarks":"preserve legacy intent"
    }]});
    let selected = [BackupCategory::CustomRules, BackupCategory::DnsRules];
    let available = detect_categories(&backup);
    assert!(selected.iter().all(|cat| available.contains(cat)));
    crate::commands::config::backup_import_save_core(&manager, &backup, &selected, None).unwrap();
    let restored = ConfigManager::new(dir.clone()).load_full().unwrap();
    let traffic = &restored["trafficRules"][0];
    assert_eq!(traffic["id"], "old-domain");
    assert_eq!(traffic["type"], "domainSuffix");
    assert_eq!(traffic["values"], json!(["legacy.example.invalid"]));
    assert_eq!(traffic["enabled"], true);
    assert_eq!(traffic["effects"]["route"]["action"], "proxy");
    assert_eq!(traffic["remarks"], "preserve legacy intent");
    assert_eq!(restored["dnsRules"][0]["id"], "old-domain");
    assert_eq!(
        restored["dnsRules"][0]["effects"]["dns"]["action"]["serverId"],
        "builtin-remote"
    );
    assert_eq!(restored["routeRuleOrder"], json!(["old-domain"]));
    assert_eq!(restored["dnsRuleOrder"], json!(["old-domain"]));
}
