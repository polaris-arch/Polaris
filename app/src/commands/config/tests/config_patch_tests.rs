use super::super::*;
use crate::test_support::TestDir;
use std::sync::Arc;

fn temp_dir(tag: &str) -> TestDir {
    TestDir::new(&format!("polaris-config-patch-{tag}-"))
}

fn patch(value: Value) -> serde_json::Map<String, Value> {
    value.as_object().cloned().expect("test patch is an object")
}

#[test]
fn patch_preserves_every_unmentioned_latest_field() {
    let dir = temp_dir("preserve");
    let manager = ConfigManager::new(dir.clone());
    manager
        .update(|config| {
            config["proxyModeType"] = json!("systemProxy");
            config["mixedPort"] = json!(7811);
            config["subscriptionUserAgent"] = json!("scheduler-new");
            Decision::Write(())
        })
        .unwrap();

    let (_, saved, changed) =
        config_patch_core(&manager, patch(json!({ "proxyModeType": "tun" }))).unwrap();
    assert!(changed);
    assert_eq!(saved["proxyModeType"], json!("tun"));
    assert_eq!(saved["mixedPort"], json!(7811));
    assert_eq!(saved["subscriptionUserAgent"], json!("scheduler-new"));
}

#[test]
fn concurrent_patches_on_distinct_fields_do_not_overwrite_each_other() {
    let dir = temp_dir("concurrent");
    let manager = Arc::new(ConfigManager::new(dir.clone()));
    manager.load_full().unwrap();
    let a = {
        let manager = Arc::clone(&manager);
        std::thread::spawn(move || {
            config_patch_core(&manager, patch(json!({ "mixedPort": 7812 }))).unwrap();
        })
    };
    let b = {
        let manager = Arc::clone(&manager);
        std::thread::spawn(move || {
            config_patch_core(&manager, patch(json!({ "logLevel": "debug" }))).unwrap();
        })
    };
    a.join().unwrap();
    b.join().unwrap();
    let saved = manager.current().unwrap();
    assert_eq!(saved["mixedPort"], json!(7812));
    assert_eq!(saved["logLevel"], json!("debug"));
}

fn valid_node(id: &str) -> Value {
    json!({
        "id": id,
        "name": id,
        "protocol": "vless",
        "address": "node.example",
        "port": 443,
        "uuid": "00000000-0000-0000-0000-000000000001"
    })
}

#[test]
fn backup_import_returns_latest_locked_exit_not_its_stale_merge_base() {
    use polaris_store::backup::BackupCategory;

    let dir = temp_dir("backup-old-exit");
    let manager = ConfigManager::new(dir.clone());
    let base = manager.load_full().unwrap();

    // 导入预览后、真提交前，另一 writer 把出口切到 node-a。旧出口必须取这一刻，
    // 不能继续用打开导入时的 base。
    let mut latest = base.clone();
    latest["servers"] = json!([valid_node("node-a")]);
    latest["selectedServerId"] = json!("node-a");
    manager.save_full(&latest).unwrap();

    let backup = json!({"servers": [valid_node("node-b")]});
    let saved = backup_import_save_core(&manager, &backup, &[BackupCategory::ManualNodes], None)
        .expect("导入事务应成功");
    assert_eq!(saved.old_selected.as_deref(), Some("node-a"));
    assert_eq!(saved.config["selectedServerId"], Value::Null);
    assert_eq!(saved.config["servers"], json!([valid_node("node-b")]));
}

#[test]
fn backup_import_of_manual_nodes_keeps_concurrent_unselected_node_classes() {
    use polaris_store::backup::BackupCategory;

    let dir = temp_dir("backup-preserves-other-node-classes");
    let manager = ConfigManager::new(dir.clone());
    let mut base = manager.load_full().unwrap();
    let mut subscription_node = valid_node("sub-original");
    subscription_node["subscriptionId"] = json!("sub-1");
    base["servers"] = json!([
        valid_node("manual-original"),
        {"id":"mesh-original","name":"mesh-original","protocol":"tailscale"},
        subscription_node
    ]);
    base["subscriptions"] =
        json!([{"id":"sub-1","name":"subscription","url":"https://example.invalid/sub"}]);
    manager.save_full(&base).unwrap();
    let base = manager.load_full().unwrap();

    let backup = json!({"servers": [valid_node("manual-imported")]});
    // 文件读取/网卡枚举期间后台改了未选择的 mesh 与订阅节点。
    let mut latest = base.clone();
    latest["servers"][1]["name"] = json!("mesh-newer");
    latest["servers"][2]["name"] = json!("sub-newer");
    manager.save_full(&latest).unwrap();

    backup_import_save_core(&manager, &backup, &[BackupCategory::ManualNodes], None).unwrap();
    let reopened = ConfigManager::new(dir.clone()).load_full().unwrap();
    assert_eq!(reopened["servers"][0]["id"], json!("manual-imported"));
    assert_eq!(reopened["servers"][1]["name"], json!("mesh-newer"));
    assert_eq!(reopened["servers"][2]["name"], json!("sub-newer"));
}

#[test]
fn backup_import_of_unchanged_class_still_overrides_concurrent_same_class_edit() {
    use polaris_store::backup::BackupCategory;

    let dir = temp_dir("backup-explicit-unchanged-class");
    let manager = ConfigManager::new(dir.clone());
    let mut base = manager.load_full().unwrap();
    base["servers"] = json!([valid_node("manual-original")]);
    manager.save_full(&base).unwrap();
    let base = manager.load_full().unwrap();

    // 用户明确勾选了手动节点；备份恰与打开预览时的手动类相同。
    let backup = json!({"servers": [valid_node("manual-original")]});
    let mut latest = base.clone();
    latest["servers"] = json!([valid_node("manual-concurrent")]);
    manager.save_full(&latest).unwrap();

    backup_import_save_core(&manager, &backup, &[BackupCategory::ManualNodes], None).unwrap();
    let reopened = ConfigManager::new(dir.clone()).load_full().unwrap();
    assert_eq!(reopened["servers"][0]["id"], json!("manual-original"));
}

#[test]
fn takeover_consumes_latest_fake_ip_flag_without_overwriting_dns_edits() {
    let dir = temp_dir("takeover-latest-dns");
    let manager = ConfigManager::new(dir.clone());
    manager
        .update(|config| {
            config["dnsConfig"]["enableFakeIp"] = json!(false);
            config["dnsConfig"]["fakeIpTunAutoEnable"] = json!(true);
            config["dnsConfig"]["concurrent"] = json!("latest-dns-edit");
            config["subscriptionUserAgent"] = json!("latest-scheduler-edit");
            Decision::Write(())
        })
        .unwrap();
    let previous = manager.current().unwrap();
    let (corrected, edit) = prepare_takeover_edit(&manager, ProxyModeType::Tun).unwrap();
    assert!(corrected);
    assert_eq!(manager.current().unwrap(), previous);
    assert_eq!(edit.candidate["dnsConfig"]["enableFakeIp"], json!(true));
    assert_eq!(
        edit.candidate["dnsConfig"]["concurrent"],
        json!("latest-dns-edit")
    );
    assert_eq!(
        edit.candidate["subscriptionUserAgent"],
        json!("latest-scheduler-edit")
    );
    assert!(manager
        .commit_prepared_config_edit(&edit, || true, |_| {})
        .unwrap()
        .is_some());
    let (corrected_again, edit) = prepare_takeover_edit(&manager, ProxyModeType::Tun).unwrap();
    assert!(!corrected_again);
    assert_eq!(edit.previous, edit.candidate);
}

#[test]
fn takeover_commit_compares_the_prompt_revision_before_editing() {
    let dir = temp_dir("takeover-confirm-revision");
    let manager = ConfigManager::new(dir.clone());
    let mut original = manager.load_full().unwrap();
    original["proxyModeType"] = json!("systemProxy");
    original["dnsConfig"]["enableFakeIp"] = json!(false);
    original["dnsConfig"]["fakeIpTunAutoEnable"] = json!(true);
    original["logLevel"] = json!("debug");
    manager.save_full(&original).unwrap();
    let original = manager.current().unwrap();
    let preview_revision = manager.saved_revision();
    let mut newer = original.clone();
    newer["logLevel"] = json!("warn");
    manager.save_full(&newer).unwrap();
    manager.save_full(&original).unwrap();

    let corrected = std::cell::Cell::new(false);
    // Exercise the same saved-revision transaction as confirmed takeover,
    // without constructing an AppRuntime or invoking the host effects.
    let commit_at_revision = |expected_revision| {
        config_edit_with_revision(
            &manager,
            |_| manager.saved_revision() == expected_revision,
            |next| {
                corrected.set(write_takeover_config(next, ProxyModeType::Tun));
                true
            },
        )
    };
    assert!(commit_at_revision(preview_revision).unwrap().is_none());
    assert!(!corrected.get());
    assert_eq!(manager.current().unwrap(), original);

    let confirmed_revision = manager.saved_revision();
    let (_, saved, changed, revision) = commit_at_revision(confirmed_revision).unwrap().unwrap();
    assert!(changed && corrected.get());
    assert!(revision > confirmed_revision);
    assert_eq!(revision, manager.saved_revision());
    assert_eq!(saved["proxyModeType"], "tun");
    assert_eq!(saved["dnsConfig"]["enableFakeIp"], true);
    assert_eq!(saved["logLevel"], "debug");
}

#[cfg(desktop)]
#[tokio::test]
async fn mesh_login_fallback_rejects_stale_writes_and_preserves_other_saved_settings() {
    let dir = temp_dir("mesh-login-fallback");
    let runtime = AppRuntime::new(dir.to_path_buf()).unwrap();
    let config = runtime.config();
    let mut previous = config.load_full().unwrap();
    previous["tunConfig"]["mtu"] = 1400.into();
    config.save_full(&previous).unwrap();

    let revision = config.saved_revision();
    let version = config_version(&config.current().unwrap());
    let generation = runtime.proxy().core_generation();
    assert!(matches!(
        set_runtime_mesh_login_fallback(
            &runtime,
            false,
            revision,
            &version,
            generation.wrapping_add(1)
        )
        .await
        .unwrap(),
        MeshLoginFallbackWrite::Conflict
    ));
    assert!(config
        .current()
        .unwrap()
        .get(MESH_LOGIN_FALLBACK_KEY)
        .is_none());

    let mut newer = config.current().unwrap();
    newer["uiTheme"] = "dark".into();
    config.save_full(&newer).unwrap();
    assert!(matches!(
        set_runtime_mesh_login_fallback(&runtime, false, revision, &version, generation)
            .await
            .unwrap(),
        MeshLoginFallbackWrite::Conflict
    ));

    let revision = config.saved_revision();
    let version = config_version(&config.current().unwrap());
    config.set_staged_pending(true);
    assert!(matches!(
        set_runtime_mesh_login_fallback(&runtime, false, revision, &version, generation)
            .await
            .unwrap(),
        MeshLoginFallbackWrite::Blocked
    ));
    config.set_staged_pending(false);
    assert!(matches!(
        set_runtime_mesh_login_fallback(&runtime, false, revision, &version, generation)
            .await
            .unwrap(),
        MeshLoginFallbackWrite::Saved { changed: true }
    ));
    let reloaded = ConfigManager::new(dir.to_path_buf()).load_full().unwrap();
    assert_eq!(reloaded[MESH_LOGIN_FALLBACK_KEY], false);
    assert_eq!(reloaded["tunConfig"]["mtu"], 1400);
    assert_eq!(reloaded["uiTheme"], "dark");
}

#[test]
fn partial_backup_shared_dependency_conflict_leaves_every_category_and_disk_unchanged() {
    let dir = temp_dir("backup-dependency-conflict");
    let manager = ConfigManager::new(dir.clone());
    manager.update(|config| {
        config["customRuleSets"] = json!([{"id":"shared", "name":"local", "rules":["local.example"]}]);
        config["trafficRules"] = json!([{"id":"route-kept", "type":"ruleSet", "values":["shared"], "action":"direct", "enabled":true}]);
        config["routeRuleOrder"] = json!(["route-kept"]);
        Decision::Write(())
    }).unwrap();
    // Establish the real reload-normalized baseline before the rejected import.
    // Store load synchronizes legacy rule mirrors; that migration is fixture setup.
    let before = manager.load_full().unwrap();
    assert_eq!(before["customRules"], before["trafficRules"]);
    assert_eq!(before["policyRules"], before["trafficRules"]);
    let disk_before = std::fs::read(manager.path()).unwrap();
    let backup = json!({
        "customRuleSets":[{"id":"shared", "name":"foreign", "rules":["foreign.example"]}],
        "dnsRules":[{"id":"dns-imported", "type":"domain", "values":["new.example"], "enabled":true,
            "effects":{"dns":{"enabled":true,"resolver":"direct","answerMode":"real"}}}],
        "dnsRuleOrder":["dns-imported"], "logLevel":"debug"
    });
    let error = match backup_import_save_core(
        &manager,
        &backup,
        &[BackupCategory::DnsRules, BackupCategory::GeneralSettings],
        None,
    ) {
        Err(error) => error,
        Ok(_) => panic!("partial shared-resource replacement must reject the whole transaction"),
    };
    assert!(
        matches!(error, polaris_store::StoreError::Validation(ref code) if code == SHARED_DEPENDENCY_CONFLICT)
    );
    assert_eq!(manager.current().unwrap(), before);
    assert_eq!(std::fs::read(manager.path()).unwrap(), disk_before);
}
