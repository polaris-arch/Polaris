//! 集成测试：ConfigStore 经 StdFs（真实 std::fs）端到端，tempfile 隔离不触碰宿主 FS。
//!
//! 重点：维度7 #7（坏 JSON 容错 + 绝不覆盖磁盘）+ 维度7 #54（迁移幂等）在真实 FS 上复验。

#![forbid(unsafe_code)]

use polaris_store::{ConfigStore, LoadResult, StdFs, StoreError};
use std::path::PathBuf;
use tempfile::TempDir;

fn mesh_config(policy: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "proxyMode":"smart", "proxyModeType":"systemProxy", "logLevel":"info", "mixedPort":7890,
        "servers":[{"id":"ts1","name":"TS","protocol":"tailscale",
            "tailscaleSettings":{}, "meshInboundPolicy":policy}],
        "tunConfig":{"mtu":1350,"autoRoute":true,"strictRoute":true}
    })
}

#[test]
fn mesh_inbound_save_rejects_raw_bad_policy_before_sanitize() {
    let valid = serde_json::json!({"mode":"allowlist","rules":[
        {"sourceCidrs":["10.0.0.2/32"],"network":"tcp","ports":["443"],"target":"local"}]});
    let persisted = ConfigStore::canonicalize_for_save(&mesh_config(valid.clone())).unwrap();
    assert_eq!(persisted["servers"][0]["meshInboundPolicy"], valid);
    for bad in [
        serde_json::Value::Null,
        serde_json::json!({"mode":"allowlist","rules":[
            {"sourceCidrs":[],"network":"tcp","ports":["443"],"target":"local"}]}),
        serde_json::json!({"mode":"allowlist","rules":[
            {"sourceCidrs":["10.0.0.2/32"],"network":"both","ports":["60-50"],"target":"local"}]}),
        serde_json::json!({"mode":"block","unexpected":true}),
    ] {
        assert!(
            ConfigStore::canonicalize_for_save(&mesh_config(bad.clone())).is_err(),
            "显式坏值写盘必须报错，不能被清洗成旧的无约束值：{bad}"
        );
    }
}

#[test]
fn mesh_inbound_bad_disk_value_fails_closed_without_overwriting_file() {
    let dir = TempDir::new().unwrap();
    let path = cfg_path(&dir);
    let bad = mesh_config(serde_json::json!({"mode":"allowlist","rules":[
        {"sourceCidrs":[],"network":"tcp","ports":["443"],"target":"local"}]}));
    let original = serde_json::to_string(&bad).unwrap();
    std::fs::write(&path, &original).unwrap();
    let loaded = ConfigStore::load(&StdFs, &path);
    assert!(loaded.loaded_from_disk, "坏策略不能使整份用户配置回落默认");
    assert_eq!(
        loaded.config["servers"][0]["meshInboundPolicy"],
        serde_json::json!({"mode":"block"})
    );
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        original,
        "load 不改原件"
    );
}

#[test]
fn mesh_inbound_valid_policy_save_load_edit_and_remove_round_trip() {
    let dir = TempDir::new().unwrap();
    let path = cfg_path(&dir);
    let allow = serde_json::json!({"mode":"allowlist","rules":[
        {"sourceCidrs":["10.0.0.2/32"],"network":"both","ports":["50-60"],"target":"local"}
    ]});
    ConfigStore::save(&StdFs, &path, &mesh_config(allow.clone()), "111111111111").unwrap();
    let mut loaded = ConfigStore::load(&StdFs, &path).config;
    assert_eq!(loaded["servers"][0]["meshInboundPolicy"], allow);
    loaded["servers"][0]["meshInboundPolicy"] = serde_json::json!({"mode":"block"});
    ConfigStore::save(&StdFs, &path, &loaded, "222222222222").unwrap();
    let mut blocked = ConfigStore::load(&StdFs, &path).config;
    assert_eq!(
        blocked["servers"][0]["meshInboundPolicy"],
        serde_json::json!({"mode":"block"})
    );
    blocked["servers"][0]
        .as_object_mut()
        .unwrap()
        .remove("meshInboundPolicy");
    ConfigStore::save(&StdFs, &path, &blocked, "333333333333").unwrap();
    let legacy = ConfigStore::load(&StdFs, &path).config;
    assert!(legacy["servers"][0].get("meshInboundPolicy").is_none());
}

fn cfg_path(dir: &TempDir) -> PathBuf {
    dir.path().join("config.json")
}

#[test]
fn missing_file_loads_default_and_marks_was_missing() {
    let dir = TempDir::new().unwrap();
    let path = cfg_path(&dir);
    let res: LoadResult = ConfigStore::load(&StdFs, &path);
    assert!(res.was_missing);
    assert!(!res.loaded_from_disk);
    assert!(res.error.is_none());
    assert_eq!(res.config["selectedServerId"], "__direct__");
    assert_eq!(res.config["servers"], serde_json::json!([]));
    assert_eq!(res.config["proxyMode"], serde_json::json!("smart"));
    assert_eq!(res.config["keepTrayMenuWarm"], serde_json::json!(true));
    assert_eq!(
        res.config["keepTrayMenuWarmDefaultMigrated"],
        serde_json::json!(true)
    );
}

#[test]
fn save_then_load_round_trips() {
    let dir = TempDir::new().unwrap();
    let path = cfg_path(&dir);
    let cfg = serde_json::json!({
        "proxyMode": "smart",
        "proxyModeType": "tun",
        "logLevel": "info",
        "mixedPort": 7890,
        "servers": [{"id":"s1","name":"HK","protocol":"trojan","address":"1.2.3.4","port":443,"password":"pw"}],
        "tunConfig": {"mtu":1350,"autoRoute":true,"strictRoute":true}
    });
    ConfigStore::save(&StdFs, &path, &cfg, "aabbccddeeff").unwrap();
    assert!(path.exists());
    let res = ConfigStore::load(&StdFs, &path);
    assert!(res.loaded_from_disk);
    assert_eq!(res.config["servers"].as_array().unwrap().len(), 1);
    assert_eq!(res.config["proxyModeType"], serde_json::json!("tun"));
}

#[test]
fn corrupt_json_returns_default_without_overwriting_disk() {
    // 维度7 #7 核心：坏 JSON → 内存默认，磁盘原文件原样保留。
    let dir = TempDir::new().unwrap();
    let path = cfg_path(&dir);
    let corrupt = "{ not valid json at all";
    std::fs::write(&path, corrupt).unwrap();

    let res = ConfigStore::load(&StdFs, &path);
    assert!(!res.loaded_from_disk);
    assert!(!res.was_missing);
    assert!(matches!(res.error, Some(StoreError::Parse(_))));

    // 磁盘真实文件原样保留（绝不被默认配置覆盖）
    let on_disk = std::fs::read_to_string(&path).unwrap();
    assert_eq!(on_disk, corrupt);
}

#[test]
fn bad_field_sanitized_good_field_kept_on_disk_preserved() {
    // 维度7 #7：非结构性坏字段（language 非 string）跳过，好字段（customRules）保留；
    // load 不落盘 → 磁盘原文件原样保留（迁移落盘由调用方决定）。
    let dir = TempDir::new().unwrap();
    let path = cfg_path(&dir);
    let original = r#"{
        "proxyMode": "smart",
        "proxyModeType": "systemProxy",
        "logLevel": "info",
        "mixedPort": 7890,
        "servers": [],
        "language": 42,
        "customRules": [{"id":"r1","type":"domain","values":["a.com"],"action":"proxy","enabled":true}],
        "tunConfig": {"mtu":1350,"autoRoute":true,"strictRoute":true}
    }"#;
    std::fs::write(&path, original).unwrap();

    let res = ConfigStore::load(&StdFs, &path);
    assert!(res.loaded_from_disk);
    // 非结构性坏字段剔除；合法空集合不变。
    assert_eq!(res.config["servers"], serde_json::json!([]));
    assert_ne!(res.config["language"], serde_json::json!(42));
    // 好字段保留
    assert_eq!(res.config["customRules"].as_array().unwrap().len(), 1);

    // 磁盘原文件保留（load 纯逻辑不落盘）
    let on_disk = std::fs::read_to_string(&path).unwrap();
    assert_eq!(on_disk, original);
}

#[test]
fn migration_chain_runs_and_is_idempotent_on_real_fs() {
    // 维度7 #54：旧格式 → 迁移 → 新格式；落盘后二次 load 幂等。
    let dir = TempDir::new().unwrap();
    let path = cfg_path(&dir);
    let old = r#"{
        "proxyMode": "smart",
        "proxyModeType": "TUN",
        "logLevel": "info",
        "tunConfig": {"mtu":1350,"stack":"system","autoRoute":true,"strictRoute":true},
        "keepTrayMenuWarm": false,
        "subscriptionUpdateViaProxy": true
    }"#;
    std::fs::write(&path, old).unwrap();

    let res1 = ConfigStore::load(&StdFs, &path);
    assert!(res1.loaded_from_disk);
    assert!(res1.migration_delta.changed, "首次加载有迁移变更");
    // 遗留 `stack` 被删、且不再写 `tunStackMigrated`（TUN stack 已随上游弃用移除）。
    assert!(res1.config["tunConfig"].get("stack").is_none());
    assert!(res1.config.get("tunStackMigrated").is_none());
    assert_eq!(res1.config["keepTrayMenuWarm"], serde_json::json!(true));
    assert_eq!(
        res1.config["keepTrayMenuWarmDefaultMigrated"],
        serde_json::json!(true)
    );
    assert_eq!(
        res1.config["subscriptionProxyPolicy"],
        serde_json::json!("proxy")
    );

    // 模拟运行时层把迁移后配置落盘
    ConfigStore::save(&StdFs, &path, &res1.config, "112233445566").unwrap();

    // 二次 load：已迁移，幂等（无变更）
    let res2 = ConfigStore::load(&StdFs, &path);
    assert!(res2.loaded_from_disk);
    assert!(!res2.migration_delta.changed, "已迁移配置二次加载无变更");
    assert_eq!(res2.config, res1.config, "二次加载内容稳定");

    // 迁移后用户独立关闭预热：再次保存/加载必须保留 false，不得被启动迁移反复顶回。
    let mut user_disabled = res2.config;
    user_disabled["keepTrayMenuWarm"] = serde_json::json!(false);
    ConfigStore::save(&StdFs, &path, &user_disabled, "223344556677").unwrap();
    let res3 = ConfigStore::load(&StdFs, &path);
    assert!(!res3.migration_delta.changed);
    assert_eq!(res3.config["keepTrayMenuWarm"], serde_json::json!(false));
}

#[test]
fn atomic_write_leaves_no_partial_on_success() {
    // 原子写成功后：最终文件完整，无 tmp 残留。
    let dir = TempDir::new().unwrap();
    let path = cfg_path(&dir);
    let cfg = serde_json::json!({
        "proxyMode": "direct",
        "proxyModeType": "manual",
        "logLevel": "info",
        "mixedPort": 7890,
        "tunConfig": {"mtu":1350,"autoRoute":true,"strictRoute":true}
    });
    ConfigStore::save(&StdFs, &path, &cfg, "deadbeefdead").unwrap();
    // 最终文件存在且完整
    assert!(path.exists());
    let content = std::fs::read_to_string(&path).unwrap();
    assert!(content.contains("\"proxyModeType\": \"manual\""));
    // 无 tmp 残留（rename 已替换）
    let tmp = path.with_file_name("config.json.deadbeefdead.tmp");
    assert!(!tmp.exists(), "tmp 文件不应残留");
}

#[test]
fn save_validates_before_writing() {
    // save 前复跑 validate：proxyMode 非法 → Err，不创建文件。
    let dir = TempDir::new().unwrap();
    let path = cfg_path(&dir);
    let bad = serde_json::json!({
        "proxyMode": "not-a-mode",
        "proxyModeType": "tun",
        "logLevel": "info",
        "tunConfig": {"mtu":1350,"autoRoute":true,"strictRoute":true}
    });
    let res = ConfigStore::save(&StdFs, &path, &bad, "deadbeefdead");
    assert!(matches!(res, Err(StoreError::Validation(_))));
    assert!(!path.exists());
}

#[test]
fn malformed_collection_load_fails_closed_without_rewriting_disk() {
    for key in ["servers", "subscriptions"] {
        let dir = TempDir::new().unwrap();
        let path = cfg_path(&dir);
        let mut input = polaris_store::default_config();
        let valid = input.to_string();
        std::fs::write(&path, &valid).unwrap();
        let positive = ConfigStore::load(&StdFs, &path);
        assert!(
            positive.loaded_from_disk,
            "valid baseline: {:?}",
            positive.error
        );
        assert!(positive.error.is_none());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), valid);
        input[key] = serde_json::json!("recoverable-malformed-collection");
        let original = input.to_string();
        std::fs::write(&path, &original).unwrap();
        let result = ConfigStore::load(&StdFs, &path);
        assert!(!result.loaded_from_disk);
        match result.error {
            Some(StoreError::Validation(reason)) => {
                assert_eq!(reason, format!("{key} must be an array"))
            }
            other => panic!("expected collection-shape rejection for {key}, got {other:?}"),
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }
}
