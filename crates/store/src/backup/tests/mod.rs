use super::*;
use serde_json::json;

use BackupCategory as C;

fn cfg() -> Value {
    json!({
        "selectedServerId": "m1",
        "proxyMode": "rule",
        "servers": [
            { "id": "m1", "name": "手动1", "protocol": "vless" },
            { "id": "m2", "name": "手动2", "protocol": "trojan" },
            { "id": "w1", "name": "WG", "protocol": "wireguard" },
            { "id": "t1", "name": "TS", "protocol": "tailscale" },
            { "id": "s1", "name": "订阅节点", "protocol": "vless", "subscriptionId": "sub1" },
        ],
        "subscriptions": [{ "id": "sub1", "url": "https://a.example/x" }],
        "customRules": [{ "id": "r1", "type": "domain", "values": ["a.com"] }],
        "configSchemaVersion": 4,
        "policyRules": [{
            "id": "r1", "type": "domain", "values": ["a.com"], "action": "direct",
            "enabled": true, "effects": { "route": { "enabled": true, "action": "direct" } }
        }],
        "trafficRules": [{
            "id": "r1", "type": "domain", "values": ["a.com"], "action": "direct",
            "enabled": true, "effects": { "route": { "enabled": true, "action": "direct" } }
        }],
        "dnsRules": [{
            "id": "r1", "type": "domain", "values": ["a.com"], "action": "direct",
            "enabled": true, "effects": { "dns": { "enabled": true, "resolver": "direct",
            "answerMode": "real", "action": { "type": "server", "serverId": "dns-custom" } } }
        }],
        "routeRuleOrder": ["r1"],
        "dnsRuleOrder": ["r1"],
        "dnsServers": [
            { "id": "builtin-domestic", "name": "Domestic", "enabled": true, "type": "https", "endpoint": { "host": "doh.pub", "port": 443, "path": "/dns-query" }, "bootstrapServerId": "builtin-bootstrap", "outbound": { "type": "direct" } },
            { "id": "builtin-remote", "name": "Remote", "enabled": true, "type": "https", "endpoint": { "host": "dns.google", "port": 443, "path": "/dns-query" }, "bootstrapServerId": "builtin-bootstrap", "outbound": { "type": "currentExit" } },
            { "id": "dns-custom", "name": "Custom", "enabled": true, "type": "udp", "endpoint": { "host": "10.0.0.53", "port": 53 }, "outbound": { "type": "direct" } },
            { "id": "builtin-bootstrap", "name": "Bootstrap", "enabled": true, "type": "https", "endpoint": { "host": "223.5.5.5", "port": 443, "path": "/dns-query" }, "outbound": { "type": "direct" } }
        ],
        "dnsServerGroups": [{ "id": "dns-group", "name": "Race", "enabled": true, "mode": "race", "members": ["dns-custom"] }],
        "dnsDefaults": { "directServerId": "builtin-domestic", "proxyServerId": "builtin-remote", "connectionResolution": "preserveDomain", "unmatchedAction": { "type": "fakeIp" } },
        "customRuleSets": [{ "id": "rs1" }],
        "ruleResources": [{ "id": "res1" }],
        "appRules": [{ "id": "a1", "appId": "chrome" }],
        "appRulesSeeded": true,
        "customAppPresets": [{ "id": "p1", "name": "One", "emoji": "1" }],
        "clashApiSecret": "SUPERSECRET",
        "privacyPassword": "hunter2",
        "privacyPasswordHash": "d34db33f$c0ffee",
    })
}

fn managed_cfg() -> Value {
    let mut config = cfg();
    let fixture: Value = serde_json::from_str(&polaris_source_probe::repo_file!(
        "ui/src/contracts/mesh-route-state.fixture.json"
    ))
    .unwrap();
    config["meshRoutePolicy"] = fixture["meshRoutePolicy"].clone();
    config["meshRoutePolicy"]["dnsPolicy"] = json!({
        "schemaVersion": 1,
        "suffixAssignments": [{
            "suffix":"tail.example.invalid",
            "target":{"kind":"owner","serverId":"ts-a","identityEpoch":"epoch-a"}
        }],
        "shortNamePolicy":{"kind":"system"},
        "serviceOwner":{"kind":"reject"}
    });
    config["meshRouteState"] = fixture["meshRouteState"].clone();
    config
}

// ── 分类 ──

#[test]
fn classify_subscription_beats_endpoint() {
    // 订阅节点 > 组网节点：即便是 wireguard，只要有 subscriptionId 就归订阅类。
    let s = json!({ "protocol": "wireguard", "subscriptionId": "sub1" });
    assert_eq!(classify_server(&s), NodeCategory::Subscription);
}

#[test]
fn classify_empty_subscription_id_is_not_subscription() {
    // JS 真值语义：subscriptionId="" 是假值 → 不归订阅类。
    let s = json!({ "protocol": "vless", "subscriptionId": "" });
    assert_eq!(classify_server(&s), NodeCategory::Manual);
    let s2 = json!({ "protocol": "vless", "subscriptionId": null });
    assert_eq!(classify_server(&s2), NodeCategory::Manual);
}

#[test]
fn classify_unknown_protocol_falls_back_to_manual() {
    // isMeshProtocol(未知) = false → 手动类（宁可分错桶也不丢节点）
    assert_eq!(
        classify_server(&json!({ "protocol": "nosuchproto" })),
        NodeCategory::Manual
    );
    assert_eq!(classify_server(&json!({})), NodeCategory::Manual);
    assert_eq!(
        classify_server(&json!({ "protocol": 42 })),
        NodeCategory::Manual
    );
}

#[test]
fn classify_endpoint_protocols_are_mesh() {
    assert_eq!(
        classify_server(&json!({ "protocol": "wireguard" })),
        NodeCategory::Mesh
    );
    assert_eq!(
        classify_server(&json!({ "protocol": "tailscale" })),
        NodeCategory::Mesh
    );
}

/// 凭 `meshRoutes` 组网的 endpoint 腿（openconnect / openvpn-client / masque-client）：声明了非空段
/// 才归「组网」，否则归「手动」—— 与 `is_mesh_node` 同口径（两处共用 `declares_mesh_routes`）。
#[test]
fn classify_mesh_routes_protocols_by_declared_routes() {
    for proto in ["openconnect", "openvpn-client", "masque-client"] {
        assert_eq!(
            classify_server(&json!({ "protocol": proto, "meshRoutes": ["10.77.0.0/24"] })),
            NodeCategory::Mesh,
            "{proto} 声明了段"
        );
        assert_eq!(
            classify_server(&json!({ "protocol": proto, "meshRoutes": ["  "] })),
            NodeCategory::Manual,
            "{proto} 只有空白项不算声明"
        );
        assert_eq!(
            classify_server(&json!({ "protocol": proto })),
            NodeCategory::Manual
        );
    }
}

// ── countCategory ──

#[test]
fn count_category_legacy_classes_and_absent_mesh_routing() {
    let c = cfg();
    assert_eq!(count_category(&c, C::ManualNodes), 2);
    assert_eq!(count_category(&c, C::MeshNodes), 2);
    assert_eq!(
        count_category(&c, C::Subscriptions),
        1,
        "计订阅源数，不计展开节点"
    );
    assert_eq!(
        count_category(&c, C::CustomRules),
        2,
        "rules(1) + ruleSets(1)"
    );
    assert_eq!(count_category(&c, C::AppRules), 1);
    assert_eq!(count_category(&c, C::DnsResources), 5);
    assert_eq!(count_category(&c, C::MeshRouting), 0);
    assert_eq!(count_category(&c, C::GeneralSettings), 1, "恒 1 = 整组");
}

#[test]
fn count_general_settings_zero_when_only_data_fields() {
    let c = json!({ "servers": [], "customRules": [] });
    assert_eq!(count_category(&c, C::GeneralSettings), 0);
}

#[test]
fn count_general_settings_zero_when_only_excluded_fields() {
    // 排除字段不算「通用设置」——否则一份只含 clashApiSecret 的 config 会诓出 generalSettings 类
    let c = json!({ "clashApiSecret": "x", "privacyPassword": "y" });
    assert_eq!(count_category(&c, C::GeneralSettings), 0);
}

#[test]
fn count_on_empty_config_is_zero() {
    let c = json!({});
    for cat in BACKUP_CATEGORIES {
        assert_eq!(count_category(&c, cat), 0, "{cat:?}");
    }
}

#[test]
fn count_tolerates_wrong_types() {
    // servers 非数组 / subscriptions 是字符串 → 不 panic，计 0
    let c = json!({ "servers": "oops", "subscriptions": 3 });
    assert_eq!(count_category(&c, C::ManualNodes), 0);
    assert_eq!(count_category(&c, C::Subscriptions), 0);
}

// ── detectCategories ──

#[test]
fn detect_returns_all_present_in_declared_order() {
    assert_eq!(
        detect_categories(&cfg()),
        vec![
            C::ManualNodes,
            C::MeshNodes,
            C::Subscriptions,
            C::CustomRules,
            C::DnsRules,
            C::DnsResources,
            C::AppRules,
            C::GeneralSettings
        ]
    );
}

#[test]
fn detect_subscriptions_via_orphan_nodes_only() {
    // 订阅源为空但存在展开节点（离线备份）→ 仍算有数据，否则那些节点永远导不回来
    let c = json!({ "servers": [{ "id": "s1", "protocol": "vless", "subscriptionId": "sub1" }] });
    assert_eq!(detect_categories(&c), vec![C::Subscriptions]);
}

#[test]
fn detect_skips_empty_categories() {
    let c = json!({ "servers": [], "subscriptions": [], "customRules": [] });
    assert_eq!(detect_categories(&c), Vec::<C>::new());
}

// ── pickCategories ──

#[test]
fn pick_only_selected_node_class() {
    let out = pick_categories(&cfg(), &[C::ManualNodes]);
    let ids: Vec<&str> = out["servers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["m1", "m2"]);
    assert!(out.get("subscriptions").is_none());
    assert!(out.get("proxyMode").is_none(), "未选通用设置 → 不带");
}

#[test]
fn pick_never_emits_excluded_secrets() {
    // 红线：clashApiSecret / privacyPassword / privacyPasswordHash 绝不入备份文件，哪怕全选
    let out = pick_categories(&cfg(), &BACKUP_CATEGORIES);
    assert!(out.get("clashApiSecret").is_none());
    assert!(out.get("privacyPassword").is_none());
    assert!(out.get("privacyPasswordHash").is_none());
    let s = serde_json::to_string(&out).unwrap();
    assert!(!s.contains("SUPERSECRET"));
    assert!(!s.contains("hunter2"));
    assert!(!s.contains("c0ffee"), "salted hash 绝不入备份");
}

#[test]
fn pick_general_settings_uses_exclusion_rule() {
    // 排除法：未来新增的未知设置键自动进 generalSettings
    let mut c = cfg();
    c["someBrandNewSetting2099"] = json!("v");
    let out = pick_categories(&c, &[C::GeneralSettings]);
    assert_eq!(out["someBrandNewSetting2099"], json!("v"));
    assert_eq!(out["proxyMode"], json!("rule"));
    assert!(out.get("servers").is_none());
    assert!(
        out.get("selectedServerId").is_none(),
        "selectedServerId 跟节点走，非通用设置"
    );
}

/// 托盘 MRU 是**本机使用痕迹**，绝不入备份：跨机搬运时外机的节点 id 在本机多半解析不出节点，
/// 却会白占「节点·最近」3 个槽位之一；且它是「后端权威」字段（前端零写入权，见 `commands/config.rs`
/// 的 `BACKEND_AUTHORITATIVE_KEYS`），不该经备份这条前端全量提交路径被改写。
///
/// 牙：把 `recentServerIds` 从 `EXCLUDED_FROM_BACKUP` 拿掉 → 它落回排除法的 generalSettings
/// （`is_general_key` 转真）→ 第一个断言转红。
#[test]
fn recent_server_ids_never_enters_backup() {
    let mut c = cfg();
    c["recentServerIds"] = json!(["n1", "n2", "n3"]);
    let out = pick_categories(&c, &[C::GeneralSettings]);
    assert!(
        out.get("recentServerIds").is_none(),
        "托盘 MRU 是本机痕迹 + 后端权威字段，绝不入备份"
    );
    // 同一份 config 里的普通通用设置照常入备份（证明上面不是因为整类没导出而空过）。
    assert_eq!(out["proxyMode"], json!("rule"), "普通通用设置照常导出");
    assert!(
        !is_general_key("recentServerIds"),
        "recentServerIds 不属通用设置"
    );
}

#[test]
fn pick_custom_rules_family_together() {
    let expected = cfg();
    let mut config = expected.clone();
    config["ruleResources"][0]["etag"] = json!("\"local\"");
    config["ruleResources"][0]["lastModified"] = json!("Sun, 29 Nov 2026 01:00:00 GMT");
    let out = pick_categories(&config, &[C::CustomRules]);
    assert!(out.get("trafficRules").is_some());
    assert!(out.get("customRules").is_some());
    assert_eq!(out["policyRules"][0]["id"], json!("r1"));
    assert_eq!(out["customRules"], out["policyRules"], "旧镜像与真值同源");
    assert_eq!(out["routeRuleOrder"], json!(["r1"]));
    assert!(out.get("dnsRuleOrder").is_none());
    assert!(out.get("customRuleSets").is_some());
    assert_eq!(out["ruleResources"], expected["ruleResources"]);
    assert!(out.get("dnsServers").is_none());
    assert!(out.get("dnsServerGroups").is_none());
    assert!(out.get("dnsDefaults").is_none());
    assert_eq!(out["configSchemaVersion"], json!(4));
    config["ruleResources"] = json!({"legacy": "untouched"});
    assert_eq!(
        pick_categories(&config, &[C::CustomRules])["ruleResources"],
        config["ruleResources"]
    );
}

#[test]
fn pick_dns_rules_closes_over_all_matching_and_dns_resources() {
    let out = pick_categories(&cfg(), &[C::DnsRules]);
    assert_eq!(out["dnsRules"][0]["id"], json!("r1"));
    assert_eq!(out["dnsRuleOrder"], json!(["r1"]));
    assert!(out.get("trafficRules").is_none());
    assert_eq!(out["customRuleSets"][0]["id"], json!("rs1"));
    assert_eq!(out["ruleResources"][0]["id"], json!("res1"));
    assert!(out.get("dnsServers").is_some());
    assert!(out.get("dnsServerGroups").is_some());
    assert!(out.get("dnsDefaults").is_some());
}

#[test]
fn dns_only_v4_backup_round_trips_without_shared_policy_projection() {
    let current = cfg();
    let backup = pick_categories(&current, &[C::DnsRules]);
    assert!(backup.get("policyRules").is_none());

    let mut target = current.clone();
    target["dnsRules"] = json!([]);
    target["dnsRuleOrder"] = json!([]);
    let out = merge_categories(&target, &backup, &[C::DnsRules]);

    assert_eq!(out.config["dnsRules"], current["dnsRules"]);
    assert_eq!(out.config["dnsRuleOrder"], current["dnsRuleOrder"]);
    assert_eq!(out.config["customRuleSets"], current["customRuleSets"]);
    assert_eq!(out.config["ruleResources"], current["ruleResources"]);
    assert!(out.skipped.is_empty());
}

#[test]
fn pick_dns_resources_without_rules_is_supported() {
    let out = pick_categories(&cfg(), &[C::DnsResources]);
    assert_eq!(out["dnsServers"].as_array().map(Vec::len), Some(4));
    assert_eq!(out["dnsServerGroups"].as_array().map(Vec::len), Some(1));
    assert!(out.get("dnsDefaults").is_some());
    assert!(out.get("policyRules").is_none());
    assert!(out.get("routeRuleOrder").is_none());
}

#[test]
fn dns_backup_round_trips_real_query_fallback_with_both_dns_categories() {
    for category in [C::DnsResources, C::DnsRules] {
        for action in [
            json!({"type":"server","serverId":"dns-custom"}),
            json!({"type":"reject","method":"default"}),
            json!({"type":"reject","method":"drop"}),
        ] {
            let mut source = cfg();
            source["dnsDefaults"]["realQueryFallbackAction"] = action.clone();
            let backup = pick_categories(&source, &[category]);
            assert_eq!(backup["dnsDefaults"]["realQueryFallbackAction"], action);
            let mut target = cfg();
            target["dnsDefaults"]["realQueryFallbackAction"] =
                json!({"type":"server","serverId":"builtin-remote"});
            let restored = merge_categories(&target, &backup, &[category]);
            assert!(restored.conflicts.is_empty());
            assert_eq!(
                restored.config["dnsDefaults"]["realQueryFallbackAction"],
                action
            );
            assert_eq!(restored.config["trafficRules"], target["trafficRules"]);
        }
    }
}

#[test]
fn old_dns_backup_materializes_domestic_real_query_fallback_on_restore() {
    let backup = pick_categories(&cfg(), &[C::DnsResources]);
    assert!(backup["dnsDefaults"]
        .get("realQueryFallbackAction")
        .is_none());
    let current = crate::default_config();
    let restored = merge_categories(&current, &backup, &[C::DnsResources]);
    assert_eq!(
        restored.config["dnsDefaults"]["realQueryFallbackAction"],
        json!({"type":"server","serverId":"builtin-domestic"})
    );
    let saved = crate::ConfigStore::canonicalize_for_save(&restored.config).unwrap();
    assert_eq!(
        saved["dnsDefaults"]["realQueryFallbackAction"],
        restored.config["dnsDefaults"]["realQueryFallbackAction"]
    );
}

#[test]
fn restoring_other_categories_preserves_current_real_query_fallback() {
    let mut current = cfg();
    current["dnsDefaults"]["realQueryFallbackAction"] = json!({"type":"reject","method":"drop"});
    let mut incoming = cfg();
    incoming["dnsDefaults"]["realQueryFallbackAction"] =
        json!({"type":"server","serverId":"builtin-remote"});
    for category in [C::GeneralSettings, C::CustomRules, C::ManualNodes] {
        let restored = merge_categories(&current, &incoming, &[category]);
        assert_eq!(restored.config["dnsDefaults"], current["dnsDefaults"]);
    }
}

#[test]
fn backup_restore_preserves_invalid_explicit_fallback_for_write_validation() {
    let mut backup = pick_categories(&cfg(), &[C::DnsResources]);
    let invalid = json!({"type":"future-action"});
    backup["dnsDefaults"]["realQueryFallbackAction"] = invalid.clone();
    let restored = merge_categories(&crate::default_config(), &backup, &[C::DnsResources]);
    assert_eq!(
        restored.config["dnsDefaults"]["realQueryFallbackAction"],
        invalid
    );
    let error = crate::ConfigStore::canonicalize_for_save(&restored.config).unwrap_err();
    assert!(error.to_string().contains("realQueryFallbackAction"));
}

#[test]
fn general_settings_excludes_policy_and_dns_data() {
    let out = pick_categories(&cfg(), &[C::GeneralSettings]);
    for key in [
        "configSchemaVersion",
        "policyRules",
        "trafficRules",
        "dnsRules",
        "customRules",
        "routeRuleOrder",
        "dnsRuleOrder",
        "dnsServers",
        "dnsServerGroups",
        "dnsDefaults",
        "routeDefaults",
    ] {
        assert!(out.get(key).is_none(), "{key} 不得偷渡进通用设置");
    }
}

#[test]
fn pick_custom_rule_sets_defaults_to_empty_array() {
    // TS: out.customRuleSets = config.customRuleSets ?? [] → 恒发射
    let c = json!({ "customRules": [{ "id": "r1" }] });
    let out = pick_categories(&c, &[C::CustomRules]);
    assert_eq!(out["customRuleSets"], json!([]));
}

#[test]
fn pick_app_rules_family_together() {
    let out = pick_categories(&cfg(), &[C::AppRules]);
    assert!(out.get("appRules").is_some());
    assert_eq!(out["appRulesSeeded"], json!(true));
    assert!(
        out.get("customAppPresets").is_some(),
        "自定义预设随应用分流同进同出"
    );
}

#[test]
fn pick_multi_node_classes_union() {
    let out = pick_categories(&cfg(), &[C::ManualNodes, C::MeshNodes]);
    let ids: Vec<&str> = out["servers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["m1", "m2", "w1", "t1"]);
}

#[test]
fn pick_nothing_selected_is_empty() {
    assert_eq!(pick_categories(&cfg(), &[]), json!({}));
}

// ── mergeCategories：整类替换 ──

#[test]
fn merge_replaces_selected_class_only() {
    let current = cfg();
    let backup = json!({ "servers": [{ "id": "nm1", "protocol": "vmess" }] });
    let out = merge_categories(&current, &backup, &[C::ManualNodes]);
    let ids: Vec<&str> = servers(&out.config)
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec!["nm1", "w1", "t1", "s1"],
        "手动类被替换，组网/订阅节点保留"
    );
    assert!(out.skipped.is_empty());
}

#[test]
fn merge_empty_class_is_skipped_not_wiped() {
    // 红线：选了但备份该类为空 → 保留 current，记 skipped，绝不空覆盖
    let current = cfg();
    let backup = json!({ "servers": [] });
    let out = merge_categories(&current, &backup, &[C::ManualNodes, C::MeshNodes]);
    let ids: Vec<&str> = servers(&out.config)
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["m1", "m2", "w1", "t1", "s1"], "全保留");
    assert_eq!(out.skipped, vec![C::ManualNodes, C::MeshNodes]);
}

#[test]
fn merge_unselected_class_untouched() {
    let current = cfg();
    let backup = json!({
        "servers": [{ "id": "nm1", "protocol": "vmess" }],
        "customRules": [{ "id": "nr1", "type": "domain" }],
    });
    let out = merge_categories(&current, &backup, &[C::ManualNodes]);
    assert_eq!(
        out.config["customRules"][0]["id"],
        json!("r1"),
        "未选规则类 → current 原样"
    );
}

#[test]
fn merge_subscriptions_source_and_nodes_together() {
    let current = cfg();
    let backup = json!({
        "servers": [{ "id": "ns1", "protocol": "vless", "subscriptionId": "nsub" }],
        "subscriptions": [{ "id": "nsub" }],
    });
    let out = merge_categories(&current, &backup, &[C::Subscriptions]);
    assert_eq!(out.config["subscriptions"][0]["id"], json!("nsub"));
    let sub_ids: Vec<&str> = servers(&out.config)
        .iter()
        .filter(|s| classify_server(s) == NodeCategory::Subscription)
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(sub_ids, vec!["ns1"]);
}

#[test]
fn merge_subscriptions_offline_nodes_only_still_applies() {
    // 备份只有展开节点、无订阅源 → 仍算有数据（离线恢复），subscriptions 置 []
    let current = cfg();
    let backup =
        json!({ "servers": [{ "id": "ns1", "protocol": "vless", "subscriptionId": "nsub" }] });
    let out = merge_categories(&current, &backup, &[C::Subscriptions]);
    assert_eq!(out.config["subscriptions"], json!([]));
    assert!(out.skipped.is_empty());
}

#[test]
fn merge_subscriptions_empty_is_skipped() {
    let current = cfg();
    let backup = json!({ "servers": [], "subscriptions": [] });
    let out = merge_categories(&current, &backup, &[C::Subscriptions]);
    assert_eq!(out.skipped, vec![C::Subscriptions]);
    assert_eq!(
        out.config["subscriptions"][0]["id"],
        json!("sub1"),
        "current 订阅源保留"
    );
}

#[test]
fn merge_traffic_rules_preserves_shared_tables_when_dns_is_retained() {
    let current = cfg();
    let backup = json!({ "customRules": [{ "id": "nr1", "type": "domain" }] });
    let out = merge_categories(&current, &backup, &[C::CustomRules]);
    assert_eq!(out.config["customRules"][0]["id"], json!("nr1"));
    assert_eq!(
        out.config["customRuleSets"], current["customRuleSets"],
        "未选 DNS 平面的共享规则集必须保留"
    );
    assert_eq!(
        out.config["ruleResources"], current["ruleResources"],
        "未选 DNS 平面的共享资源必须保留"
    );
    assert_eq!(out.config["policyRules"][0]["id"], json!("nr1"));
    assert_eq!(out.config["customRules"], out.config["policyRules"]);
}

#[test]
fn merge_v2_dns_rules_and_dns_resources_together() {
    let current = cfg();
    let backup = json!({
        "configSchemaVersion": 2,
        "policyRules": [{ "id": "dns-only", "type": "domain", "values": ["x.example"], "action": "direct", "enabled": true,
            "effects": { "dns": { "enabled": true, "resolver": "direct", "answerMode": "real",
            "action": { "type": "server", "serverId": "dns-new" } } } }],
        "routeRuleOrder": [],
        "dnsRuleOrder": ["dns-only"],
        "dnsServers": [{ "id": "dns-new", "name": "New", "enabled": true, "type": "udp", "outbound": { "type": "direct" } }],
        "dnsServerGroups": [],
        "dnsDefaults": { "directServerId": "dns-new", "proxyServerId": "dns-new", "unmatchedAction": { "type": "server", "serverId": "dns-new" } },
        "customRuleSets": [{ "id": "dns-rs" }],
        "ruleResources": [{ "id": "dns-res" }],
    });
    let out = merge_categories(&current, &backup, &[C::DnsRules]);
    assert_eq!(out.config["dnsRules"][0]["id"], json!("dns-only"));
    assert_eq!(out.config["dnsRuleOrder"], json!(["dns-only"]));
    assert_eq!(out.config["trafficRules"][0]["id"], json!("r1"));
    assert_eq!(
        out.config["customRuleSets"],
        json!([{"id":"rs1"}, {"id":"dns-rs"}])
    );
    assert_eq!(
        out.config["ruleResources"],
        json!([{"id":"res1"}, {"id":"dns-res"}])
    );
    assert_eq!(out.config["dnsServers"][0]["id"], json!("dns-new"));
    assert_eq!(
        out.config["dnsDefaults"]["directServerId"],
        json!("dns-new")
    );
    assert!(out.skipped.is_empty());
}

#[test]
fn merge_legacy_rules_migrates_policy_shape_without_overwriting_dns_resources() {
    let current = cfg();
    let backup = json!({
        "customRules": [{
            "id": "legacy", "type": "domain", "values": ["legacy.example"], "action": "direct", "enabled": true,
            "effects": { "dns": { "resolver": "proxy", "answerMode": "real" } }
        }]
    });
    let out = merge_categories(&current, &backup, &[C::DnsRules]);
    assert_eq!(out.config["dnsRules"][0]["id"], json!("legacy"));
    assert_eq!(out.config["dnsRuleOrder"], json!(["legacy"]));
    assert_eq!(
        out.config["dnsRules"][0]["effects"]["dns"]["action"]["serverId"],
        json!("builtin-remote")
    );
    assert_eq!(
        out.config["dnsServers"][2]["id"],
        json!("dns-custom"),
        "旧仅规则备份生成的默认 DNS 资源不能覆盖本机资源"
    );
}

#[test]
fn merge_custom_rules_via_rule_sets_only() {
    // 只有 ruleSets 也算有数据
    let current = cfg();
    let backup = json!({ "customRuleSets": [{ "id": "nrs1" }] });
    let out = merge_categories(&current, &backup, &[C::CustomRules]);
    assert_eq!(out.config["customRules"], current["customRules"]);
    assert_eq!(out.config["routeRuleOrder"], current["routeRuleOrder"]);
    assert_eq!(
        out.config["customRuleSets"],
        json!([{"id":"rs1"}, {"id":"nrs1"}])
    );
    assert!(out.skipped.is_empty());
}

#[test]
fn merge_custom_rules_empty_is_skipped() {
    let current = cfg();
    let backup = json!({ "customRules": [], "customRuleSets": [] });
    let out = merge_categories(&current, &backup, &[C::CustomRules]);
    assert_eq!(out.skipped, vec![C::CustomRules]);
    assert_eq!(
        out.config["customRules"][0]["id"],
        json!("r1"),
        "current 规则保留"
    );
    assert_eq!(
        out.config["customRuleSets"], current["customRuleSets"],
        "空跳过须连同当前规则依赖保留"
    );
    assert_eq!(out.config["ruleResources"], current["ruleResources"]);
}

#[test]
fn independent_profiles_keep_both_rule_planes_and_dns_resources() {
    let mut current = cfg();
    current["networkProfiles"] = json!([{"id":"local-profile"}]);
    let empty_rules_with_other_data = json!({
        "trafficRules": [], "dnsRules": [],
        "customRuleSets": [], "ruleResources": [],
        "networkProfiles": [{"id":"foreign-profile"}],
        "dnsServers": [{"id":"foreign-dns"}],
        "dnsDefaults": {"directServerId":"foreign-dns"}
    });
    let out = merge_categories(
        &current,
        &empty_rules_with_other_data,
        &[C::CustomRules, C::DnsRules],
    );
    assert_eq!(out.skipped, vec![C::DnsRules]);
    for key in ["trafficRules", "dnsRules", "routeRuleOrder", "dnsRuleOrder"] {
        assert_eq!(out.config[key], current[key]);
    }
    assert_eq!(out.config["customRuleSets"], current["customRuleSets"]);
    assert_eq!(out.config["ruleResources"], current["ruleResources"]);
    assert_eq!(
        out.config["networkProfiles"],
        json!([{"id":"local-profile"}, {"id":"foreign-profile"}])
    );
    assert_eq!(out.config["dnsServers"], current["dnsServers"]);
    assert_eq!(out.config["dnsDefaults"], current["dnsDefaults"]);
}

#[test]
fn shared_data_exports_and_restores_under_the_selected_rule_plane() {
    let current = with_scoped_rules();
    let source = json!({
        "servers":[],
        "networkProfiles":[profile("independent-profile", "unused")],
        "ruleResources":[{"id":"independent-resource","name":"Resource","category":"custom",
            "sourceUrl":"https://example.com/resource.srs","fileName":"resource.srs","format":"binary",
            "size":100,"downloadedAt":"2026-12-18T00:00:00Z","etag":"source-validator"}],
    });
    let current_resource = current["ruleResources"][0].clone();
    let mut restored_resource = source["ruleResources"][0].clone();
    restored_resource.as_object_mut().unwrap().remove("etag");
    let mut dns_source = source.clone();
    dns_source["dnsServers"] = json!([{"id":"incoming-dns-server"}]);
    let legacy = parse_backup_content(&source.to_string()).unwrap();
    for (backup, owner) in [
        (pick_categories(&source, &[C::CustomRules]), C::CustomRules),
        (pick_categories(&dns_source, &[C::DnsRules]), C::DnsRules),
        (legacy.config, C::CustomRules),
    ] {
        assert_eq!(
            standalone_tables(&backup)[owner.as_str()],
            ["ruleResources", "networkProfiles"]
        );
        let preview = detect_categories(&backup);
        if owner == C::DnsRules {
            assert_eq!(preview, [C::DnsRules, C::DnsResources]);
        } else {
            assert_eq!(preview, [owner]);
        }
        assert_eq!(count_category(&backup, owner), 2);
        let restored = merge_categories(&current, &backup, &[owner]);
        assert!(restored.skipped.is_empty());
        assert!(restored.conflicts.is_empty());
        assert_eq!(
            restored.config["networkProfiles"].as_array().unwrap().len(),
            4
        );
        assert_eq!(
            restored.config["ruleResources"],
            json!([current_resource, restored_resource])
        );
        for key in [
            "trafficRules",
            "dnsRules",
            "routeRuleOrder",
            "dnsRuleOrder",
            "dnsServers",
        ] {
            assert_eq!(restored.config[key], current[key], "{owner:?} {key}");
        }
        let mut refreshed = backup.clone();
        refreshed["ruleResources"][0]["downloadedAt"] = json!("2026-12-18T02:00:00Z");
        let again = merge_categories(&restored.config, &refreshed, &[owner]);
        assert_eq!(again.config, restored.config);
        assert!(again.conflicts.is_empty());
        refreshed["ruleResources"][0]["sourceUrl"] = json!("https://example.com/changed.srs");
        assert!(!merge_categories(&restored.config, &refreshed, &[owner])
            .conflicts
            .is_empty());
        assert_eq!(
            merge_categories(&current, &backup, &[C::GeneralSettings]).config,
            current
        );
    }
}

#[test]
fn skipped_traffic_rules_still_import_explicit_dns_rule_dependencies() {
    let current = cfg();
    let backup = json!({
        "trafficRules": [], "customRuleSets": [],
        "dnsRules": [{
            "id":"dns-imported", "type":"domain", "values":["dns.example"],
            "action":"direct", "enabled":true,
            "effects":{"dns":{"enabled":true,"resolver":"direct","answerMode":"real"}}
        }],
        "ruleResources": [{"id":"dns-resource"}]
    });
    let out = merge_categories(&current, &backup, &[C::CustomRules, C::DnsRules]);
    assert_eq!(out.skipped, vec![C::CustomRules]);
    assert_eq!(out.config["trafficRules"], current["trafficRules"]);
    assert_eq!(out.config["dnsRules"][0]["id"], json!("dns-imported"));
    assert_eq!(
        out.config["ruleResources"],
        json!([{"id":"res1"}, {"id":"dns-resource"}])
    );
}

#[test]
fn independent_rule_set_remains_selectable_with_legacy_dns_and_resolution_only_rows() {
    let current = cfg();
    let backup = json!({
        "configSchemaVersion":3,
        "trafficRules":[{"id":"mirror","effects":{"route":{"resolutionOnly":true}}}],
        "dnsRules":[{"id":"dns","type":"domain","values":["sample.example"]}],
        "customRuleSets":[{"id":"incoming"}],
        "dnsServers":[{"id":"foreign"}],
    });
    assert_eq!(
        standalone_tables(&backup)["customRules"],
        ["customRuleSets"]
    );
    assert_eq!(count_category(&backup, C::CustomRules), 1);
    let out = merge_categories(&current, &backup, &[C::CustomRules]);
    assert_eq!(out.config["customRuleSets"][1]["id"], "incoming");
    for key in ["trafficRules", "dnsRules", "dnsServers"] {
        assert_eq!(out.config[key], current[key]);
    }
}

#[test]
fn preview_of_legacy_shared_rule_offers_both_rule_planes() {
    let legacy = json!({
        "servers": [], "configSchemaVersion": 2,
        "policyRules": [{
            "id":"legacy-both", "type":"domain", "values":["legacy.example"],
            "action":"direct", "enabled":true,
            "effects": {
                "route":{"enabled":true,"action":"direct"},
                "dns":{"enabled":true,"resolver":"direct","answerMode":"real"}
            }
        }]
    });
    let parsed = parse_backup_content(&legacy.to_string()).unwrap();
    assert_eq!(
        detect_categories(&parsed.config),
        vec![C::CustomRules, C::DnsRules],
        "预览可勾的类别必须与旧共享规则的实际拆分结果一致"
    );
    assert_eq!(count_category(&parsed.config, C::CustomRules), 1);
    assert_eq!(count_category(&parsed.config, C::DnsRules), 1);
    assert!(standalone_tables(&parsed.config).is_empty());
    let current = cfg();
    let dns_only = merge_categories(&current, &parsed.config, &[C::DnsRules]);
    assert_eq!(dns_only.config["trafficRules"], current["trafficRules"]);
    assert_eq!(dns_only.config["dnsRules"][0]["id"], json!("legacy-both"));
}

#[test]
fn preview_of_legacy_dns_only_rule_does_not_offer_empty_traffic_plane() {
    let legacy = json!({
        "servers": [], "configSchemaVersion": 2,
        "policyRules": [{
            "id":"legacy-dns-only", "type":"domain", "values":["legacy.example"],
            "action":"direct", "enabled":true,
            "effects":{"dns":{"enabled":true,"resolver":"direct","answerMode":"real"}}
        }]
    });
    let parsed = parse_backup_content(&legacy.to_string()).unwrap();
    assert_eq!(detect_categories(&parsed.config), vec![C::DnsRules]);
    assert_eq!(count_category(&parsed.config, C::CustomRules), 0);
    assert_eq!(count_category(&parsed.config, C::DnsRules), 1);
    assert_eq!(build_backup_info(&parsed.config).rule_count, 0);
}

#[test]
fn merge_dns_resources_can_be_selected_independently() {
    let current = cfg();
    let backup = json!({
        "dnsServers": [{ "id": "only", "name": "Only", "enabled": true, "type": "udp", "outbound": { "type": "direct" } }],
        "dnsServerGroups": [],
        "dnsDefaults": { "directServerId": "only", "proxyServerId": "only", "unmatchedAction": { "type": "server", "serverId": "only" } }
    });
    let out = merge_categories(&current, &backup, &[C::DnsResources]);
    assert_eq!(out.config["dnsServers"][0]["id"], json!("only"));
    assert_eq!(out.config["policyRules"][0]["id"], json!("r1"));
    assert!(out.skipped.is_empty());
}

#[test]
fn merge_empty_dns_resources_is_skipped_not_wiped() {
    let current = cfg();
    let backup = json!({ "dnsServers": "oops", "dnsServerGroups": "oops" });
    let out = merge_categories(&current, &backup, &[C::DnsResources]);
    assert_eq!(out.skipped, vec![C::DnsResources]);
    assert_eq!(out.config["dnsServers"][2]["id"], json!("dns-custom"));
}

#[test]
fn merge_app_rules_family() {
    let current = cfg();
    let mut backup = json!({ "appRules": [{ "id": "na1" }], "appRulesSeeded": false });
    let out = merge_categories(&current, &backup, &[C::AppRules]);
    assert_eq!(out.config["appRules"][0]["id"], json!("na1"));
    assert_eq!(out.config["appRulesSeeded"], json!(false));
    assert_eq!(out.config["customAppPresets"], current["customAppPresets"]);
    backup["customAppPresets"] = json!([]);
    let exported = pick_categories(&backup, &[C::AppRules]);
    let restored = merge_categories(&current, &exported, &[C::AppRules]);
    assert_eq!(restored.config["customAppPresets"], json!([]));
}

#[test]
fn merge_app_rules_empty_is_skipped() {
    let current = cfg();
    let out = merge_categories(&current, &json!({ "appRules": [] }), &[C::AppRules]);
    assert_eq!(out.skipped, vec![C::AppRules]);
    assert_eq!(out.config["appRules"][0]["id"], json!("a1"));
}

#[test]
fn independent_app_presets_preview_and_restore_without_replacing_rules() {
    let mut current = cfg();
    current["appRules"][0]["appId"] = json!("p1");
    let source = json!({"appRules":[], "customAppPresets":[
        {"id":"p1", "name":"One", "emoji":"1", "packageNames":[]},
        {"id":"p2", "name":"Two", "emoji":"2"}
    ]});
    let backup = pick_categories(&source, &[C::AppRules]);
    assert_eq!(detect_categories(&backup), [C::AppRules]);
    assert_eq!(count_category(&backup, C::AppRules), 2);
    let restored = merge_categories(&current, &backup, &[C::AppRules]);
    assert!(restored.skipped.is_empty());
    assert!(restored.conflicts.is_empty());
    assert_eq!(
        restored.config["customAppPresets"],
        json!([
            current["customAppPresets"][0],
            source["customAppPresets"][1]
        ])
    );
    for key in ["appRules", "appRulesSeeded"] {
        assert_eq!(restored.config[key], current[key]);
    }
    let mut sparse = backup;
    sparse.as_object_mut().unwrap().remove("appRules");
    assert_eq!(
        merge_categories(&current, &sparse, &[C::AppRules]).config,
        restored.config
    );
    sparse["customAppPresets"][0]["name"] = json!("different");
    let conflict = merge_categories(&current, &sparse, &[C::AppRules]);
    assert_eq!(conflict.config, current);
    assert_eq!(conflict.conflicts, ["customAppPresets:p1"]);
}

#[test]
fn app_categories_round_trip_in_app_rules_only() {
    let categories = json!({
        "order": ["tools", "work", "social"],
        "names": {"work": "工作", "retired-legacy-category": ""},
        "assignments": {"github": "work", "foreign-app": "work"}
    });
    let source = json!({
        "appCategories": categories,
        "logLevel": "debug",
        "networkProfiles": [{"id": "foreign-profile"}]
    });
    let local = json!({
        "servers": [
            {"id": "sub-node", "name": "Subscribed", "protocol": "socks",
             "address": "sub.example.invalid", "port": 1080, "subscriptionId": "local-sub"},
            {"id": "local-node", "name": "Manual", "protocol": "socks",
             "address": "node.example.invalid", "port": 1080}
        ],
        "subscriptions": [{"id": "local-sub", "name": "Local", "url": "https://example.invalid/sub"}],
        "selectedServerId": "local-node",
        "appCategories": {"order": ["social", "tools"]},
        "appRules": [{"appId": "github", "action": "direct"}],
        "appRulesSeeded": true,
        "customAppPresets": [{"id": "local-app"}],
        "logLevel": "warn",
        "networkProfiles": [{"id": "local-profile"}]
    });
    let exported = pick_categories(&source, &[C::AppRules]);
    assert_eq!(exported, json!({"appCategories": categories}));
    assert_eq!(detect_categories(&exported), [C::AppRules]);
    assert_eq!(count_category(&exported, C::AppRules), 1);
    let parsed = parse_backup_for_platform(
        json!({"version": BACKUP_FILE_VERSION, "platform": "win32", "config": exported}),
        "ios",
    )
    .unwrap();
    let restored = merge_categories(&local, &parsed.config, &[C::AppRules]);
    assert!(restored.skipped.is_empty());
    let mut expected = local.clone();
    expected["appCategories"] = categories;
    assert_eq!(restored.config, expected);

    let mixed = merge_categories(&local, &source, &[C::AppRules, C::GeneralSettings]);
    assert!(mixed.skipped.is_empty());
    assert_eq!(mixed.config["appCategories"], expected["appCategories"]);
    assert_eq!(mixed.config["logLevel"], source["logLevel"]);
    assert_eq!(mixed.config["networkProfiles"], local["networkProfiles"]);

    for category in [C::GeneralSettings, C::CustomRules, C::DnsRules] {
        assert!(pick_categories(&source, &[category])
            .get("appCategories")
            .is_none());
        assert_eq!(
            merge_categories(&local, &source, &[category]).config["appCategories"],
            local["appCategories"]
        );
    }
}

#[test]
fn app_categories_require_an_explicit_valid_snapshot_to_replace_local_state() {
    let original = json!({"order": ["custom"], "names": {"custom": "Local"}});
    let local = json!({"servers": [], "appCategories": original});
    let legacy = json!({"appRules": [{"appId": "github", "action": "block"}]});
    let restored = merge_categories(&local, &legacy, &[C::AppRules]);
    assert_eq!(restored.config["appCategories"], original);
    assert_eq!(restored.config["appRules"], legacy["appRules"]);

    for malformed in [
        json!(null),
        json!({}),
        json!({"order": [1]}),
        json!({"names": []}),
    ] {
        let backup = json!({"appCategories": malformed});
        assert!(detect_categories(&backup).is_empty());
        let restored = merge_categories(&local, &backup, &[C::AppRules]);
        assert_eq!(restored.config, local);
        assert_eq!(restored.skipped, [C::AppRules]);
    }
    let empty = json!({"appCategories": {"order": [], "names": {}, "assignments": {}}});
    assert_eq!(detect_categories(&empty), [C::AppRules]);
    let restored = merge_categories(&local, &empty, &[C::AppRules]);
    assert!(restored.skipped.is_empty());
    assert_eq!(restored.config["appCategories"], empty["appCategories"]);
}

#[test]
fn app_categories_survive_mobile_rule_projection_without_restoring_unsupported_rules() {
    let source = json!({"version": BACKUP_FILE_VERSION, "platform": "win32", "config": {
        "appCategories": {
            "order": ["tools", "custom"],
            "names": {"custom": "Work"},
            "assignments": {"desktop-app": "custom"}
        },
        "customAppPresets": [
            {"id": "desktop-app", "name": "Desktop", "emoji": "D", "processNames": ["editor.exe"]}
        ],
        "appRules": [{"appId": "desktop-app", "action": "block"}]
    }});
    for platform in ["android", "ios"] {
        let parsed = parse_backup_for_platform(source.clone(), platform).unwrap();
        assert_eq!(parsed.rule_changes.skipped, 1);
        assert_eq!(arr_len(&parsed.config, "customAppPresets"), 0);
        assert_eq!(arr_len(&parsed.config, "appRules"), 0);
        assert_eq!(count_category(&parsed.config, C::AppRules), 1);
        let local = cfg();
        let restored = merge_categories(&local, &parsed.config, &[C::AppRules]);
        assert!(restored.skipped.is_empty());
        assert_eq!(restored.config["appRules"], local["appRules"]);
        assert_eq!(
            restored.config["customAppPresets"],
            local["customAppPresets"]
        );
        assert_eq!(
            restored.config["appCategories"],
            source["config"]["appCategories"]
        );
    }
}

#[test]
fn merge_general_settings_by_exclusion() {
    let current = cfg();
    let backup = json!({ "proxyMode": "global", "brandNew2099": 7 });
    let out = merge_categories(&current, &backup, &[C::GeneralSettings]);
    assert_eq!(out.config["proxyMode"], json!("global"));
    assert_eq!(
        out.config["brandNew2099"],
        json!(7),
        "未知设置键自动进通用类"
    );
    assert!(out.skipped.is_empty());
}

#[test]
fn merge_general_settings_empty_is_skipped() {
    let current = cfg();
    let backup = json!({ "servers": [{ "id": "x", "protocol": "vless" }] }); // 只有数据键
    let out = merge_categories(&current, &backup, &[C::GeneralSettings]);
    assert_eq!(out.skipped, vec![C::GeneralSettings]);
    assert_eq!(
        out.config["proxyMode"],
        json!("rule"),
        "current 通用设置保留"
    );
}

#[test]
fn merge_general_settings_ignores_excluded_keys_in_backup() {
    // 手工塞了 clashApiSecret 的备份文件不应把本机凭据覆盖掉
    let current = cfg();
    let backup = json!({ "clashApiSecret": "EVIL", "proxyMode": "global" });
    let out = merge_categories(&current, &backup, &[C::GeneralSettings]);
    assert_eq!(
        out.config["clashApiSecret"],
        json!("SUPERSECRET"),
        "current 本机凭据不被备份覆盖"
    );
}

// ── mergeCategories：selectedServerId 兜底 ──

#[test]
fn merge_clears_dangling_selected_server_id() {
    // 导入手动节点后 m1 不复存在 → 归零（validate_config 对失效引用是 Err、非归零）
    let current = cfg();
    let backup = json!({ "servers": [{ "id": "nm1", "protocol": "vmess" }] });
    let out = merge_categories(&current, &backup, &[C::ManualNodes]);
    assert_eq!(out.config["selectedServerId"], Value::Null);
}

#[test]
fn merge_keeps_still_valid_selected_server_id() {
    let current = cfg();
    let backup = json!({ "servers": [{ "id": "m1", "protocol": "vmess" }] });
    let out = merge_categories(&current, &backup, &[C::ManualNodes]);
    assert_eq!(out.config["selectedServerId"], json!("m1"));
}

#[test]
fn merge_keeps_direct_sentinel() {
    // __direct__ 哨兵不是节点 id，不该被归零
    let mut current = cfg();
    current["selectedServerId"] = json!("__direct__");
    let backup = json!({ "servers": [{ "id": "nm1", "protocol": "vmess" }] });
    let out = merge_categories(&current, &backup, &[C::ManualNodes]);
    assert_eq!(out.config["selectedServerId"], json!("__direct__"));
}

#[test]
fn merge_keeps_null_selected_server_id() {
    let mut current = cfg();
    current["selectedServerId"] = Value::Null;
    let out = merge_categories(
        &current,
        &json!({ "servers": [{ "id": "n", "protocol": "vless" }] }),
        &[C::ManualNodes],
    );
    assert_eq!(out.config["selectedServerId"], Value::Null);
}

#[test]
fn merge_node_order_is_manual_mesh_subscription() {
    // servers[] 重建顺序固定：手动 → 组网 → 订阅（决定性输出，避免导入后节点乱序）
    let current = cfg();
    let out = merge_categories(&current, &json!({}), &[]);
    let ids: Vec<&str> = servers(&out.config)
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["m1", "m2", "w1", "t1", "s1"]);
}

#[test]
fn merge_nothing_selected_is_identity_on_servers() {
    let current = cfg();
    let out = merge_categories(
        &current,
        &json!({ "servers": [{ "id": "x", "protocol": "vless" }] }),
        &[],
    );
    assert_eq!(servers(&out.config).len(), 5);
    assert!(out.skipped.is_empty());
}

// ── 往返：pick → merge ──

#[test]
fn roundtrip_pick_then_merge_restores_class() {
    let source = cfg();
    let exported = pick_categories(&source, &[C::ManualNodes, C::MeshNodes]);
    let empty = json!({ "servers": [], "selectedServerId": null });
    let out = merge_categories(&empty, &exported, &[C::ManualNodes, C::MeshNodes]);
    let ids: Vec<&str> = servers(&out.config)
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["m1", "m2", "w1", "t1"]);
    assert!(out.skipped.is_empty());
}

// ── parseBackupContent ──

#[test]
fn parse_new_format() {
    let raw =
        r#"{"version":"1.0","appVersion":"0.1.0","platform":"darwin","config":{"servers":[]}}"#;
    let p = parse_backup_content(raw).unwrap();
    assert_eq!(p.platform.as_deref(), Some("darwin"));
    assert_eq!(p.config["servers"], json!([]));
}

#[test]
fn parse_legacy_bare_user_config() {
    let raw = r#"{"servers":[{"id":"m1","protocol":"vless"}],"proxyMode":"rule"}"#;
    let p = parse_backup_content(raw).unwrap();
    assert_eq!(p.platform, None, "旧备份无 platform → 视为同平台");
    assert_eq!(p.config["servers"][0]["id"], json!("m1"));
}

#[test]
fn parse_rejects_bad_json_and_bad_shape() {
    assert_eq!(
        parse_backup_content("not json").unwrap_err(),
        "invalid_json"
    );
    assert_eq!(
        parse_backup_content(r#"{"hello":"world"}"#).unwrap_err(),
        "invalid_format"
    );
}

#[test]
fn parse_new_format_without_platform() {
    let raw = r#"{"version":"1.0","config":{"servers":[]}}"#;
    assert_eq!(parse_backup_content(raw).unwrap().platform, None);
}

// ── 跨平台 sanitize ──

#[test]
fn mobile_import_projects_before_preview_without_widening_rules() {
    let proc = json!({"type":"processName","values":["WeChat.exe"]});
    let mixed = |op: &str| {
        json!({
            "id":op,"action":"block","enabled":false,"type":"processName","values":["WeChat.exe"],
            "combineMode":op,"conditions":[proc, {"type":"domain","values":["example.org"]}]
        })
    };
    let source = json!({"version":"1.2","platform":"win32","config":{
        "trafficRules":[mixed("and"),mixed("or"),
            {"id":"path","enabled":true,"action":"direct","type":"processPath","values":["chrome.exe"]}],
        "routeRuleOrder":["path","or","and"],
        "dnsRules":[{"id":"web","type":"processName","values":["obsolete"],
            "conditions":[{"type":"domain","values":["example.org"]}]}],
        "customAppPresets":[
            {"id":"pc","name":"PC","emoji":"M","processNames":["WeChat.exe"]},
            {"id":"pkg","name":"App","emoji":"A","packageNames":["org.example.app"]},
            {"id":"web","name":"Web","emoji":"W","processNames":["browser"],"geositeTags":["example"]}
        ],
        "appRules":[{"appId":"pc"},{"appId":"pkg"},{"appId":"web"}]
    }});
    for (platform, expected) in [("android", 2), ("ios", 1)] {
        let backup = parse_backup_for_platform(source.clone(), platform)
            .unwrap()
            .config;
        assert_eq!(count_category(&backup, C::CustomRules), 1);
        assert_eq!(count_category(&backup, C::AppRules), expected);
        assert_eq!(backup["dnsRules"][0]["type"], "domain");
        assert_eq!(backup["dnsRules"][0]["values"], json!(["example.org"]));
        let result = merge_categories(&cfg(), &backup, &[C::CustomRules, C::AppRules]).config;
        assert_eq!(result["routeRuleOrder"], json!(["or"]));
        let rule = &result["trafficRules"][0];
        assert_eq!(rule["type"], "domain");
        assert_eq!(rule["values"], json!(["example.org"]));
        assert_eq!(rule["enabled"], false);
        assert_eq!(arr_len(&result, "customAppPresets"), expected);
        assert!(!result["customAppPresets"]
            .to_string()
            .contains("processNames"));
        assert_eq!(
            result["appRules"][0]["appId"],
            if platform == "android" { "pkg" } else { "web" }
        );
        assert_eq!(
            merge_categories(&cfg(), &backup, &[C::CustomRules]).config["appRules"],
            cfg()["appRules"]
        );
    }
}

#[test]
fn imported_conditions_follow_the_target_without_widening_the_match() {
    let mut backup = json!({"version":"1.2","config":{
        "tunConfig":{"mtu":1400, "macFilterMode":"exclude", "macFilterList":["02:00:00:00:00:01"]},
        "trafficRules":[
            {"id":"proc","enabled":true,"action":"direct","type":"processName","values":["Editor"]},
            {"id":"mixed","enabled":true,"action":"block","type":"processName","values":["Editor"],
             "combineMode":"or","conditions":[{"type":"processName","values":["Editor"]},
                 {"type":"domain","values":["example.org"]}]},
            {"id":"device","enabled":true,"action":"block","type":"sourceHostname","values":["lab-host"],
             "combineMode":"and","conditions":[{"type":"sourceHostname","values":["lab-host"]},
                 {"type":"sourceMac","values":["02:00:00:00:00:01"]}]}
        ],
        "routeRuleOrder":["device","mixed","proc"],
        "dnsRules":[{"id":"invalid","type":"processName","values":["Editor"],"action":"direct",
            "enabled":true,"combineMode":"or","conditions":[{"type":"processName","values":["Editor"]},
                {"type":"domain","values":["example.org"]}]}],
        "dnsRuleOrder":["invalid"],
        "customAppPresets":[
            {"id":"pc","name":"Editor","emoji":"E","processNames":["Editor"]},
            {"id":"mixed","name":"Reader","emoji":"R","processNames":["Reader"],
             "geositeTags":["reader"],"packageNames":["net.example.reader"]}
        ],
        "appRules":[{"appId":"telegram","enabled":true,"action":"direct"},
                    {"appId":"pc","enabled":true,"action":"block"},
                    {"appId":"mixed","enabled":true,"action":"proxy"}]
    }});
    let systems = ["win32", "linux", "darwin", "android", "ios"];
    for source in systems {
        backup["platform"] = json!(source);
        for target in systems {
            let parsed = parse_backup_for_platform(backup.clone(), target).unwrap();
            let result = &parsed.config;
            let local_process = source == target && matches!(target, "win32" | "linux" | "darwin");
            let device = matches!(target, "linux" | "darwin");
            assert_eq!(result["tunConfig"]["mtu"], 1400);
            for field in ["macFilterMode", "macFilterList"] {
                assert_eq!(result["tunConfig"].get(field).is_some(), target == "linux");
            }
            let mut expected = vec!["mixed"];
            if device {
                expected.insert(0, "device");
            }
            if local_process {
                expected.push("proc");
            }
            assert_eq!(
                result["routeRuleOrder"],
                json!(expected),
                "{source} → {target}"
            );
            assert_eq!(result["dnsRules"], json!([]));
            assert_eq!(result["dnsRuleOrder"], json!([]));
            let rules = result["trafficRules"].as_array().unwrap();
            let mixed = rules.iter().find(|r| r["id"] == "mixed").unwrap();
            assert_eq!(mixed["enabled"], true);
            if local_process {
                assert_eq!(
                    mixed["conditions"],
                    backup["config"]["trafficRules"][1]["conditions"]
                );
            } else {
                assert_eq!(mixed["type"], "domain");
                assert!(mixed.get("conditions").is_none());
            }
            let reader = result["customAppPresets"]
                .as_array()
                .unwrap()
                .last()
                .unwrap();
            assert_eq!(reader["geositeTags"], json!(["reader"]));
            assert_eq!(reader.get("packageNames").is_some(), target == "android");
            assert_eq!(reader.get("processNames").is_some(), local_process);
            let apps = result["appRules"].as_array().unwrap();
            assert_eq!(apps[0], backup["config"]["appRules"][0]);
            assert_eq!(apps.iter().any(|app| app["appId"] == "pc"), local_process);
        }
    }
}

#[test]
fn android_import_keeps_package_paths_only_for_android_sources() {
    let rule = json!({"id":"app","type":"processPath","values":["org.example.app"],"enabled":true,"action":"block"});
    let source = json!({"version":"1.2","platform":"android","config":{"trafficRules":[rule]}});
    for target in ["win32", "macos", "linux", "ios", "android"] {
        let parsed = parse_backup_for_platform(source.clone(), target).unwrap();
        assert_eq!(
            count_category(&parsed.config, C::CustomRules),
            usize::from(target == "android")
        );
        if target != "android" {
            assert_eq!(parsed.rule_changes.skipped, 1);
            let local = cfg();
            let restored = merge_categories(&local, &parsed.config, &[C::CustomRules]);
            assert_eq!(restored.skipped, [C::CustomRules]);
            assert_eq!(restored.config["customRules"], local["customRules"]);
        }
    }
}

#[test]
fn local_and_legacy_desktop_rules_keep_their_saved_state() {
    let rule = json!({"id":"local","type":"processName","values":["Editor"],"enabled":false,"action":"block"});
    let config = json!({"servers":[],"customRules":[rule]});
    for source in [
        config.clone(),
        json!({"version":"1.1","platform":"darwin","config":config}),
    ] {
        let parsed = parse_backup_for_platform(source, "macos").unwrap();
        assert_eq!(parsed.config["customRules"][0], rule);
        assert_eq!(parsed.rule_changes, BackupRuleChanges::default());
    }
}

#[test]
fn unavailable_interface_bindings_are_sanitized_only_in_selected_categories() {
    let mut c = json!({
        "networkInterfaces": { "direct": "en0", "proxy": "utun9" },
        "subscriptions": [
            { "id": "sub1", "proxyBindInterface": "Wi-Fi" }
        ],
        "servers": [
            { "id": "manual", "protocol": "vless", "bindInterface": "Ethernet" },
            { "id": "mesh", "protocol": "wireguard", "bindInterface": "en0" },
            {
                "id": "sub-node", "protocol": "vless", "subscriptionId": "sub1",
                "bindInterface": "Wi-Fi"
            }
        ]
    });
    let available = BTreeSet::from(["en0".to_string()]);

    let cleared = sanitize_unavailable_interface_bindings(
        &mut c,
        &available,
        &[C::GeneralSettings, C::Subscriptions],
    );

    assert_eq!(cleared, 3);
    assert_eq!(c["networkInterfaces"], json!({ "direct": "en0" }));
    assert!(c["subscriptions"][0].get("proxyBindInterface").is_none());
    assert!(c["servers"][2].get("bindInterface").is_none());
    assert_eq!(c["servers"][0]["bindInterface"], json!("Ethernet"));
    assert_eq!(c["servers"][1]["bindInterface"], json!("en0"));
}

#[test]
fn unavailable_interface_sanitizer_does_nothing_when_enumeration_failed() {
    let mut c = json!({
        "networkInterfaces": { "direct": "en0", "proxy": "Wi-Fi" },
        "servers": [{ "id": "manual", "protocol": "vless", "bindInterface": "Ethernet" }]
    });
    let before = c.clone();

    assert_eq!(
        sanitize_unavailable_interface_bindings(
            &mut c,
            &BTreeSet::new(),
            &[C::GeneralSettings, C::ManualNodes],
        ),
        0
    );
    assert_eq!(c, before);
}

// ── BackupInfo ──

#[test]
fn build_info_counts() {
    let i = build_backup_info(&cfg());
    assert_eq!(i.server_count, 5);
    assert_eq!(i.manual_server_count, 2);
    assert_eq!(i.mesh_server_count, 2);
    assert_eq!(i.subscription_count, 1);
    assert_eq!(i.rule_count, 1);
    assert_eq!(i.rule_set_count, 1);
    assert_eq!(i.app_rule_count, 1);
}

#[test]
fn build_info_serializes_camel_case() {
    let s = serde_json::to_value(build_backup_info(&cfg())).unwrap();
    assert_eq!(s["serverCount"], json!(5));
    assert_eq!(s["manualServerCount"], json!(2));
    assert_eq!(s["meshServerCount"], json!(2));
    assert_eq!(s["subscriptionCount"], json!(1));
    assert_eq!(s["ruleCount"], json!(1));
    assert_eq!(s["ruleSetCount"], json!(1));
    assert_eq!(s["appRuleCount"], json!(1));
}

// ── 契约锁 ──

#[test]
fn backup_categories_order_matches_frontend() {
    // 备份勾选和 `detect_categories` 应使用同一分类顺序。
    let names: Vec<&str> = BACKUP_CATEGORIES.iter().map(|c| c.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "manualNodes",
            "meshNodes",
            "subscriptions",
            "customRules",
            "dnsRules",
            "dnsResources",
            "appRules",
            "meshRouting",
            "generalSettings"
        ]
    );
}

#[test]
fn category_str_roundtrip() {
    for cat in BACKUP_CATEGORIES {
        assert_eq!(BackupCategory::from_wire(cat.as_str()), Some(cat));
    }
    assert_eq!(BackupCategory::from_wire("nope"), None);
    assert_eq!(BackupCategory::from_wire("ManualNodes"), None, "大小写敏感");
}

#[test]
fn category_serializes_to_frontend_string() {
    assert_eq!(
        serde_json::to_value(vec![C::ManualNodes, C::GeneralSettings]).unwrap(),
        json!(["manualNodes", "generalSettings"])
    );
}

#[test]
fn data_fields_and_excluded_are_disjoint() {
    for f in DATA_FIELDS {
        assert!(
            !EXCLUDED_FROM_BACKUP.contains(&f),
            "{f} 同时在两表里，语义冲突"
        );
    }
}

#[test]
fn mesh_routing_export_is_portable_policy_only() {
    let config = managed_cfg();
    let only_policy = pick_categories(&config, &[C::MeshRouting]);
    assert_eq!(detect_categories(&only_policy), vec![C::MeshRouting]);
    assert_eq!(count_category(&only_policy, C::MeshRouting), 1);
    assert_eq!(mesh_routing_owner_dependencies(&only_policy), vec!["ts-a"]);
    assert_eq!(
        only_policy["meshRouting"]["candidateOrder"],
        json!(["ts-a", "ts-b"])
    );
    assert_eq!(
        only_policy["meshRouting"]["assignments"][0]["target"],
        json!({"kind":"owner","serverId":"ts-a"})
    );
    assert!(!only_policy.to_string().contains("identityEpoch"));
    for forbidden in [
        "meshRoutePolicy",
        "meshRouteState",
        "authKey",
        "clashApiSecret",
        "privacyPasswordHash",
        "identityEffects",
    ] {
        assert!(only_policy.get(forbidden).is_none(), "{forbidden} escaped");
    }
    assert!(only_policy.get("servers").is_none());
    let general = pick_categories(&config, &[C::GeneralSettings]);
    assert!(general.get("meshRouting").is_none());
    assert!(general.get("meshRoutePolicy").is_none());
    assert!(general.get("meshRouteState").is_none());
}

#[test]
fn mesh_routing_export_refuses_unknown_policy_fields_instead_of_copying_secrets() {
    let mut config = managed_cfg();
    config["meshRoutePolicy"]["authKey"] = json!("foreign-secret");
    let picked = pick_categories(&config, &[C::MeshRouting]);
    assert!(picked.get("meshRouting").is_none());
    assert!(!picked.to_string().contains("foreign-secret"));
}

#[test]
fn malicious_legacy_mesh_policy_is_visible_as_blocked_preview_dependency() {
    let foreign = json!({
        "meshRoutePolicy": {
            "schemaVersion": 999,
            "assignments": [{"cidr":"203.0.113.0/24", "target": {
                "kind":"owner", "serverId":"foreign-ts", "identityEpoch":"foreign-epoch"
            }}]
        },
        "meshRouteState": {"foreign":"ledger"}
    });
    assert_eq!(detect_categories(&foreign), vec![C::MeshRouting]);
    assert_eq!(
        mesh_routing_owner_dependencies(&foreign),
        vec!["foreign-ts"]
    );
    assert!(pick_categories(&foreign, &[C::MeshRouting])
        .get("meshRouting")
        .is_none());
}

#[test]
fn unselected_mesh_routing_keeps_local_policy_when_other_classes_merge() {
    let current = managed_cfg();
    let mut backup = pick_categories(&current, &[C::MeshRouting, C::GeneralSettings]);
    backup["proxyMode"] = json!("global");
    backup["meshRouting"]["candidateOrder"] = json!(["foreign-ts"]);
    backup["meshRouteState"] = json!({"foreign":"ledger"});
    let merged = merge_categories(&current, &backup, &[C::GeneralSettings]).config;
    assert_eq!(merged["proxyMode"], "global");
    assert_eq!(merged["meshRoutePolicy"], current["meshRoutePolicy"]);
    assert_eq!(merged["meshRouteState"], current["meshRouteState"]);
    assert!(merged.get("meshRouting").is_none());
}

#[test]
fn old_backup_missing_mesh_routing_skips_without_clearing_local_policy() {
    let current = managed_cfg();
    let backup = json!({"proxyMode":"global"});
    let outcome = merge_categories(&current, &backup, &[C::MeshRouting, C::GeneralSettings]);
    assert!(outcome.skipped.contains(&C::MeshRouting));
    assert_eq!(
        outcome.config["meshRoutePolicy"],
        current["meshRoutePolicy"]
    );
    assert_eq!(outcome.config["meshRouteState"], current["meshRouteState"]);
    assert_eq!(outcome.config["proxyMode"], "global");
}

// ── 网络场景随规则类导出 / 导入（N2，spec §7 D12）──────────────────────────────

fn profile(id: &str, name: &str) -> Value {
    json!({"id": id, "name": name, "enabled": true, "probe": "auto",
        "match": {"dnsServerCidrs": ["10.20.0.0/16"]}})
}

fn with_scoped_rules() -> Value {
    let mut c = cfg();
    c["trafficRules"][0]["networkProfileId"] = json!("np-traffic");
    c["dnsRules"][0]["networkProfileId"] = json!("np-dns");
    c["networkProfiles"] = json!([
        profile("np-traffic", "t"),
        profile("np-dns", "d"),
        profile("np-unused", "u"),
    ]);
    c
}

fn exported_ids(out: &Value) -> Option<Vec<String>> {
    out.get("networkProfiles").map(|v| {
        v.as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_string())
            .collect()
    })
}

/// 导出：选了任一规则类就带上**全部**场景（含未被任何规则引用的）；不导规则时不外带（也不漏进通用设置）。
/// 牙：改回按引用闭包 → np-unused 缺席 ⇒ 转红；删掉导出 → 规则类导出不带场景 ⇒ 转红。
#[test]
fn network_profiles_export_all_when_any_rule_category_selected() {
    let c = with_scoped_rules();
    let all = Some(vec![
        "np-traffic".to_string(),
        "np-dns".to_string(),
        "np-unused".to_string(),
    ]);
    for selected in [
        vec![C::CustomRules],
        vec![C::DnsRules],
        vec![C::CustomRules, C::DnsRules],
    ] {
        assert_eq!(
            exported_ids(&pick_categories(&c, &selected)),
            all,
            "{selected:?}"
        );
    }
    assert_eq!(
        exported_ids(&pick_categories(&c, &[C::GeneralSettings, C::ManualNodes])),
        None,
        "networkProfiles 是数据字段：不随通用设置外带"
    );
}

/// 双规则平面完整导入按 id 合并；单平面必须拒绝改变另一个平面的共享依赖。
/// 牙：合并改成整表替换 → np-local 丢失 ⇒ 转红。
#[test]
fn network_profiles_import_merges_by_id() {
    let mut current = cfg();
    current["networkProfiles"] = json!([profile("np-traffic", "old"), profile("np-local", "keep")]);
    let backup = pick_categories(&with_scoped_rules(), &[C::CustomRules, C::DnsRules]);
    let partial = merge_categories(&current, &backup, &[C::CustomRules]);
    assert_eq!(
        partial.config, current,
        "a partial restore must preserve the unselected plane"
    );
    assert!(partial
        .conflicts
        .iter()
        .any(|c| c == "networkProfiles:np-traffic"));
    let complete = merge_categories(&current, &backup, &[C::CustomRules, C::DnsRules]);
    assert!(complete.conflicts.is_empty());
    let merged = complete.config;
    let got: Vec<(String, String)> = merged["networkProfiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["id"].as_str().unwrap().into(),
                p["name"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            ("np-traffic".into(), "t".into()),
            ("np-local".into(), "keep".into()),
            ("np-dns".into(), "d".into()),
            ("np-unused".into(), "u".into()),
        ]
    );
}

/// 缺失场景 fail-closed：备份里的规则引用了一个哪边都没有的场景 ⇒ 导入照常、引用原样保留（**不**删引用
/// 变成无条件规则）、写入层不拒；生成侧对它判「引用失效」整条不生成。
/// 牙：导入时剥掉悬空 `networkProfileId` → 第一条断言转红；写入层对悬空引用报错 → 第二条转红。
#[test]
fn import_rule_with_missing_profile_keeps_reference_and_fails_closed() {
    let mut backup = pick_categories(&cfg(), &[C::CustomRules]);
    backup["trafficRules"][0]["networkProfileId"] = json!("np-gone");
    let merged = merge_categories(&cfg(), &backup, &[C::CustomRules]).config;
    assert_eq!(merged["trafficRules"][0]["networkProfileId"], "np-gone");

    let mut full = crate::store::default_config();
    full["trafficRules"] = merged["trafficRules"].clone();
    let saved =
        crate::ConfigStore::canonicalize_for_save(&full).expect("悬空场景引用不得让导入写入失败");

    use polaris_config_engine::builder::network_env::{
        NetworkEnv, ProbeFacts, RuleEnv, PRUNE_PROFILE_REF_INVALID,
    };
    let facts = ProbeFacts {
        platform: polaris_config_engine::builder::Platform::Linux,
        tun: false,
        dhcp_suppressed: false,
    };
    let scope = |value: Value| {
        let user: polaris_config_engine::user_config::UserConfig =
            serde_json::from_value(value).expect("UserConfig");
        let env = NetworkEnv::new(&user.network_profiles, &facts);
        match env.for_rule(&user.effective_traffic_rules()[0]) {
            RuleEnv::Skip(PRUNE_PROFILE_REF_INVALID) => None,
            RuleEnv::Ssids(ssids) => Some(ssids.to_vec()),
            other => panic!("unexpected scene condition {other:?}"),
        }
    };
    assert_eq!(scope(saved.clone()), None);
    let backup = json!({
        "configSchemaVersion": 4,
        "trafficRules": backup["trafficRules"],
        "networkProfiles": [{
            "id":"np-gone", "name":"Office", "enabled":true,
            "match":{"dnsServerCidrs":["10.20.0.0/16"],"searchDomains":["corp.example"],"ssids":[""]},
            "probe":"dhcp"
        }]
    });
    let backup = parse_backup_content(&json!({"version": 1, "config": backup}).to_string())
        .expect("read scene backup")
        .config;
    assert_eq!(backup["networkProfiles"][0]["match"]["ssids"], json!([]));
    let restored = merge_categories(&saved, &backup, &[C::CustomRules]).config;
    let saved = crate::ConfigStore::canonicalize_for_save(&restored).expect("legacy profile saves");
    let reopened: Value = serde_json::from_str(&saved.to_string()).expect("reopen");
    assert_eq!(reopened["networkProfiles"], backup["networkProfiles"]);
    assert_eq!(reopened["trafficRules"][0]["networkProfileId"], "np-gone");
    assert_eq!(scope(reopened.clone()), None);
    let mut configured = reopened;
    configured["networkProfiles"][0]["match"]["ssids"] = json!([" Office "]);
    let configured = crate::ConfigStore::canonicalize_for_save(&configured).expect("add SSID");
    assert_eq!(scope(configured), Some(vec![" Office ".into()]));
}

#[test]
fn explicit_backup_retains_node_owned_inactive_credential_and_replace_drops_old_node() {
    let current = json!({"servers":[{"id":"old", "name":"Old", "protocol":"tailscale",
        "tailscaleSettings":{"authKey":"removed-node-active-sentinel",
        "retainedAuthKey":{"authKey":"removed-node-retained-sentinel", "controlAuthority":"https://issuer.invalid"}}}]});
    let exported = json!({"servers":[{"id":"new-id", "name":"New", "protocol":"tailscale",
        "tailscaleSettings":{"retainedAuthKey":{"authKey":"legal-backup-sentinel", "controlAuthority":"https://issuer.invalid"},
        "unknown":"keep"}}]});
    let picked = pick_categories(&exported, &[C::MeshNodes]);
    assert_eq!(picked["servers"], exported["servers"]);
    let parsed = parse_backup_content(&picked.to_string()).unwrap();
    let merged = merge_categories(&current, &parsed.config, &[C::MeshNodes]);
    assert_eq!(merged.config["servers"], exported["servers"]);
    assert!(!merged
        .config
        .to_string()
        .contains("removed-node-active-sentinel"));
    assert!(!merged
        .config
        .to_string()
        .contains("removed-node-retained-sentinel"));
    assert!(merged.config.get("retainedAuthKey").is_none());
    assert_eq!(count_category(&parsed.config, C::MeshNodes), 1);
    let summary = serde_json::to_string(&build_backup_info(&parsed.config)).unwrap();
    assert!(!summary.contains("legal-backup-sentinel"));
    assert!(!summary.contains("retainedAuthKey"));
}

/// 周期测速的五个键经备份导出再恢复后逐字段相同：逐订阅的两个随订阅对象整体带出，
/// 顶层的三个属于通用设置。
#[test]
fn periodic_speed_test_settings_survive_export_and_restore() {
    let source = json!({
        "servers": [],
        "subscriptions": [
            { "id": "s1", "name": "one", "url": "https://a.example/x",
              "periodicSpeedTest": true, "speedTestIntervalMinutes": 45 },
            { "id": "s2", "name": "two", "url": "https://b.example/x",
              "periodicSpeedTest": false },
        ],
        "periodicSpeedTestEnabled": false,
        "speedTestConcurrency": 8,
        "speedTestMeteredPolicy": "pause",
    });
    let selected = [C::Subscriptions, C::GeneralSettings];
    let exported = pick_categories(&source, &selected);
    let empty = json!({ "servers": [], "subscriptions": [] });
    let mut restored = merge_categories(&empty, &exported, &selected).config;
    crate::sanitize::sanitize_value_in_place_pub(&mut restored);
    for key in [
        "subscriptions",
        "periodicSpeedTestEnabled",
        "speedTestConcurrency",
        "speedTestMeteredPolicy",
    ] {
        assert_eq!(restored[key], source[key], "{key}");
    }
}

/// 选择意图的归类跟随 `selectedServerId`：不导出、不随通用设置导入。带意图的配置导出全部类别
/// 再恢复到自身，逐字段相同；恢复到别处时意图不被带过去；导入把意图指向的订阅整类替换掉之后，
/// 意图被移除。
#[test]
fn the_selection_intent_follows_the_selected_server_through_backup() {
    let intent = crate::selection_intent_auto("s1");
    let source = json!({
        "servers": [{ "id": "n1", "subscriptionId": "s1" }],
        "subscriptions": [{ "id": "s1", "name": "one", "url": "https://a.example/x" }],
        "selectedServerId": "n1",
        "selectionIntent": intent,
        "logLevel": "info",
    });
    let exported = pick_categories(&source, &BACKUP_CATEGORIES);
    assert!(
        exported.get("selectionIntent").is_none(),
        "意图不进备份文件"
    );
    assert!(exported.get("selectedServerId").is_none());

    let restored = merge_categories(&source, &exported, &BACKUP_CATEGORIES).config;
    assert_eq!(restored, source, "导出再恢复到自身逐字段相同");

    // 恢复到另一份配置：对方的意图（这里是手动）不被备份改写。
    let elsewhere = json!({ "servers": [], "subscriptions": [], "selectedServerId": null });
    let merged = merge_categories(&elsewhere, &exported, &BACKUP_CATEGORIES).config;
    assert!(merged.get("selectionIntent").is_none());

    // 导入别处的订阅类，把本机意图指向的订阅整类替换掉：意图移除，选中节点归零。
    let foreign = json!({
        "servers": [{ "id": "x1", "subscriptionId": "sx" }],
        "subscriptions": [{ "id": "sx", "name": "x", "url": "https://x.example/x" }],
    });
    let replaced = merge_categories(&source, &foreign, &[C::Subscriptions]).config;
    assert_eq!(
        replaced["selectionIntent"], source["selectionIntent"],
        "empty scope remains explicit pending repair"
    );
    assert_eq!(replaced["selectedServerId"], Value::Null);
    // 对照：只导入通用设置，订阅还在，意图保留。
    let general = merge_categories(
        &source,
        &json!({ "logLevel": "debug" }),
        &[C::GeneralSettings],
    );
    assert_eq!(general.config["selectionIntent"], source["selectionIntent"]);
    assert_eq!(general.config["logLevel"], "debug");
}

fn shared_dependency_config(prefix: &str) -> Value {
    let resource_id = format!("{prefix}-resource");
    let set_id = format!("{prefix}-set");
    json!({
        "servers": [], "configSchemaVersion": 4,
        "trafficRules": [{
            "id": format!("{prefix}-traffic"), "type": "ruleSet", "values": [format!("res:{resource_id}")],
            "enabled": true, "action": "direct",
            "conditions": [{"type": "ruleSet", "values": [format!("res:{resource_id}")]}],
            "effects": {"route": {"enabled": true, "action": "direct"}}
        }],
        "dnsRules": [{
            "id": format!("{prefix}-dns"), "type": "ruleSet", "values": [format!("res:{resource_id}")],
            "enabled": true, "action": "direct",
            "conditions": [{"type": "ruleSet", "values": [format!("res:{resource_id}")]}],
            "effects": {"dns": {"enabled": true, "resolver": "direct", "answerMode": "real"}}
        }],
        "customRuleSets": [{"id": set_id, "tag": format!("{prefix}-tag"), "format": "binary", "url": format!("https://{prefix}.example/set.srs")}],
        "ruleResources": [{"id": resource_id, "name": prefix, "format": "binary", "fileName": format!("{prefix}.srs")}],
        "routeRuleOrder": [format!("{prefix}-traffic")], "dnsRuleOrder": [format!("{prefix}-dns")]
    })
}

#[test]
fn partial_rule_restore_preserves_both_planes_shared_resource_dependencies() {
    let current = shared_dependency_config("local");
    let backup = shared_dependency_config("incoming");
    let mut legacy = backup.clone();
    legacy["ruleResources"][0]["etag"] = json!("\"foreign\"");
    legacy["ruleResources"][0]["lastModified"] = json!("Sun, 29 Nov 2026 01:00:00 GMT");
    for (selected, retained, replaced) in [
        (C::DnsRules, "trafficRules", "dnsRules"),
        (C::CustomRules, "dnsRules", "trafficRules"),
    ] {
        let outcome = merge_categories(&current, &legacy, &[selected]);
        assert!(outcome.conflicts.is_empty());
        assert!(outcome.skipped.is_empty());
        assert_eq!(outcome.config[retained], current[retained]);
        assert_eq!(outcome.config[replaced], backup[replaced]);
        for key in ["ruleResources", "customRuleSets"] {
            assert_eq!(
                outcome.config[key],
                json!([current[key][0], backup[key][0]])
            );
        }
        assert_eq!(
            outcome.config[retained][0]["conditions"][0]["values"][0],
            "res:local-resource"
        );
        assert_eq!(
            outcome.config[replaced][0]["conditions"][0]["values"][0],
            "res:incoming-resource"
        );
    }
}

#[test]
fn partial_restore_reuses_identical_shared_ids_without_duplicates() {
    let mut current = shared_dependency_config("shared");
    current["ruleResources"][0]["etag"] = json!("\"local\"");
    current["ruleResources"][0]["lastModified"] = json!("Sat, 28 Nov 2026 01:00:00 GMT");
    let mut backup = current.clone();
    backup["ruleResources"][0]["etag"] = json!("\"foreign\"");
    backup["ruleResources"][0]["lastModified"] = json!("Sun, 29 Nov 2026 01:00:00 GMT");
    backup["dnsRules"][0]["id"] = json!("replacement-dns");
    let portable = pick_categories(&backup, &[C::DnsRules, C::CustomRules]);
    for selected in [C::DnsRules, C::CustomRules] {
        let outcome = merge_categories(&current, &backup, &[selected]);
        assert!(outcome.conflicts.is_empty());
        assert_eq!(outcome.config["ruleResources"], current["ruleResources"]);
        assert_eq!(outcome.config["customRuleSets"], current["customRuleSets"]);
        let again = merge_categories(&outcome.config, &portable, &[selected]);
        assert_eq!(
            again.config, outcome.config,
            "same backup remains idempotent"
        );
        assert!(again.conflicts.is_empty());
    }
}

#[test]
fn partial_restore_dependency_conflict_keeps_the_entire_transaction_unchanged() {
    let mut current = shared_dependency_config("shared");
    current["servers"] = json!([{"id":"local-node", "protocol":"trojan"}]);
    current["proxyMode"] = json!("rule");
    let mut backup = shared_dependency_config("shared");
    backup["servers"] = json!([{"id":"incoming-node", "protocol":"trojan"}]);
    backup["proxyMode"] = json!("global");
    backup["ruleResources"][0]["fileName"] = json!("different.srs");
    backup["customRuleSets"][0]["url"] = json!("https://different.example/set.srs");
    for selected in [C::DnsRules, C::CustomRules] {
        let outcome = merge_categories(
            &current,
            &backup,
            &[selected, C::ManualNodes, C::GeneralSettings],
        );
        assert_eq!(
            outcome.config, current,
            "no partial node, settings, or rule import on conflict"
        );
        assert!(
            outcome.skipped.is_empty(),
            "conflict is not an empty-category skip"
        );
        assert_eq!(
            outcome.conflicts,
            ["customRuleSets:shared-set", "ruleResources:shared-resource"]
        );
    }
}

#[test]
fn full_rule_restore_replaces_shared_tables_and_resolves_same_id_conflicts() {
    let current = shared_dependency_config("shared");
    let mut backup = shared_dependency_config("shared");
    backup["ruleResources"][0]["fileName"] = json!("replacement.srs");
    backup["customRuleSets"][0]["url"] = json!("https://replacement.example/set.srs");
    backup["trafficRules"][0]["id"] = json!("replacement-traffic");
    backup["dnsRules"][0]["id"] = json!("replacement-dns");
    let mut legacy = backup.clone();
    legacy["ruleResources"][0]["etag"] = json!("\"foreign\"");
    legacy["ruleResources"][0]["lastModified"] = json!("Sun, 29 Nov 2026 01:00:00 GMT");
    let outcome = merge_categories(&current, &legacy, &[C::CustomRules, C::DnsRules]);
    assert!(outcome.conflicts.is_empty());
    assert!(outcome.skipped.is_empty());
    for key in [
        "trafficRules",
        "dnsRules",
        "customRuleSets",
        "ruleResources",
    ] {
        assert_eq!(outcome.config[key], backup[key]);
    }
}

#[test]
fn skipped_rule_plane_does_not_allow_shared_dependency_overwrite() {
    let current = shared_dependency_config("shared");
    let mut backup = shared_dependency_config("shared");
    backup["dnsRules"] = json!([]);
    backup["ruleResources"][0]["fileName"] = json!("conflicting.srs");
    let outcome = merge_categories(&current, &backup, &[C::CustomRules, C::DnsRules]);
    assert_eq!(outcome.config, current);
    assert_eq!(outcome.conflicts, ["ruleResources:shared-resource"]);
}

#[test]
fn partial_restore_missing_or_empty_shared_tables_keeps_current_dependencies() {
    let current = shared_dependency_config("local");
    for empty in [false, true] {
        let mut backup = shared_dependency_config("incoming");
        for key in ["customRuleSets", "ruleResources"] {
            if empty {
                backup[key] = json!([]);
            } else {
                backup.as_object_mut().unwrap().remove(key);
            }
        }
        for selected in [C::DnsRules, C::CustomRules] {
            let outcome = merge_categories(&current, &backup, &[selected]);
            assert!(outcome.conflicts.is_empty());
            assert_eq!(outcome.config["ruleResources"], current["ruleResources"]);
            assert_eq!(outcome.config["customRuleSets"], current["customRuleSets"]);
        }
        let full = merge_categories(&current, &backup, &[C::CustomRules, C::DnsRules]);
        assert!(full.conflicts.is_empty());
        for key in ["ruleResources", "customRuleSets"] {
            assert_eq!(
                full.config[key],
                if empty {
                    json!([])
                } else {
                    current[key].clone()
                }
            );
        }
    }
}

#[test]
fn unrelated_category_restore_does_not_process_shared_dependency_conflicts() {
    let current = shared_dependency_config("shared");
    let mut backup = current.clone();
    backup["ruleResources"][0]["fileName"] = json!("different.srs");
    backup["proxyMode"] = json!("global");
    let outcome = merge_categories(&current, &backup, &[C::GeneralSettings]);
    assert!(outcome.conflicts.is_empty());
    assert_eq!(outcome.config["ruleResources"], current["ruleResources"]);
    assert_eq!(outcome.config["proxyMode"], "global");
}

mod audit_regressions;

#[test]
fn dns_backup_without_defaults_preserves_current_fallback() {
    let mut current = crate::default_config();
    current["dnsDefaults"]["realQueryFallbackAction"] = json!({"type":"reject","method":"drop"});
    let mut backup = pick_categories(&cfg(), &[C::DnsResources]);
    backup.as_object_mut().unwrap().remove("dnsDefaults");
    let restored = merge_categories(&current, &backup, &[C::DnsResources]);
    assert_eq!(restored.config["dnsDefaults"], current["dnsDefaults"]);
    assert!(crate::ConfigStore::canonicalize_for_save(&restored.config).is_ok());
}

#[test]
fn sparse_old_dns_backup_restores_protected_builtin_for_compatibility_fallback() {
    let mut backup = pick_categories(&cfg(), &[C::DnsResources]);
    backup["dnsServers"] =
        json!([{"id":"custom","name":"Custom","type":"udp","endpoint":{"host":"192.0.2.53"}}]);
    // This sparse backup has no groups. Keeping cfg()'s dns-custom group would
    // introduce an independent dangling reference and correctly fail graph validation.
    backup["dnsServerGroups"] = json!([]);
    let restored = merge_categories(&crate::default_config(), &backup, &[C::DnsResources]);
    assert_eq!(
        restored.config["dnsDefaults"]["realQueryFallbackAction"],
        json!({"type":"server","serverId":"builtin-domestic"})
    );
    assert!(restored.config["dnsServers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|server| server["id"] == "custom"));
    assert!(crate::ConfigStore::canonicalize_for_save(&restored.config).is_ok());
    for id in ["builtin-domestic", "builtin-remote", "builtin-bootstrap"] {
        assert!(restored.config["dnsServers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|server| server["id"] == id && server["enabled"] == true));
    }
    backup["dnsServerGroups"] = json!([{"id":"dangling","name":"Dangling","enabled":true,
        "mode":"race","members":["missing"]}]);
    let dangling = merge_categories(&crate::default_config(), &backup, &[C::DnsResources]);
    assert!(crate::ConfigStore::canonicalize_for_save(&dangling.config).is_err());
    backup["dnsServerGroups"] = json!([]);
    backup["dnsDefaults"]["realQueryFallbackAction"] =
        json!({"type":"server","serverId":"missing"});
    let explicit = merge_categories(&crate::default_config(), &backup, &[C::DnsResources]);
    assert!(crate::ConfigStore::canonicalize_for_save(&explicit.config).is_err());
}

#[test]
fn verified_auto_pins_do_not_cross_backup_general_settings() {
    let pin = json!([{"target":{"scope":"global"},"serverId":"a"}]);
    let source = json!({"autoSelectEnabled":true,"autoSelectPins":pin,"logLevel":"info"});
    let exported = pick_categories(&source, &[C::GeneralSettings]);
    assert!(exported.get("autoSelectPins").is_none());
    assert_eq!(exported["autoSelectEnabled"], true);
    let merged = merge_categories(
        &json!({"autoSelectPins":[]}),
        &source,
        &[C::GeneralSettings],
    )
    .config;
    assert_eq!(merged["autoSelectPins"], json!([]));
}

#[test]
fn modern_dns_restore_cannot_bypass_protected_resource_save_admission() {
    use polaris_config_engine::user_config::dns_policy::builtin_dns_server_resources;
    let current = crate::default_config();
    let custom = json!({
        "id":"custom", "name":"Custom", "enabled":true, "type":"udp",
        "endpoint":{"host":"9.9.9.9","port":53}, "outbound":{"type":"direct"}
    });
    let mut backup = json!({
        "configSchemaVersion":4,
        "dnsServers":[custom.clone()], "dnsServerGroups":[],
        "dnsDefaults":{
            "directServerId":"custom", "proxyServerId":"custom",
            "unmatchedAction":{"type":"server","serverId":"custom"},
            "realQueryFallbackAction":{"type":"reject"}
        }
    });
    let sparse = merge_categories(&current, &backup, &[C::DnsResources]);
    assert!(sparse.conflicts.is_empty());
    assert_eq!(sparse.config["dnsServers"], backup["dnsServers"]);
    assert!(crate::ConfigStore::canonicalize_for_save(&sparse.config).is_err());
    let mut complete = serde_json::to_value(builtin_dns_server_resources()).unwrap();
    complete.as_array_mut().unwrap().push(custom);
    backup["dnsServers"] = complete;
    let valid = merge_categories(&current, &backup, &[C::DnsResources]);
    assert!(valid.conflicts.is_empty());
    assert!(crate::ConfigStore::canonicalize_for_save(&valid.config).is_ok());
    assert_eq!(valid.config["dnsDefaults"]["directServerId"], "custom");
}

#[test]
fn backup_wrapper_transfer_preserves_large_config_and_platform() {
    let config = json!({"servers": [{"id": "large", "name": "x".repeat(1024 * 1024)}]});
    let raw = json!({"version": "1.2", "config": config, "platform": "linux"}).to_string();
    let parsed = parse_backup_content(&raw).unwrap();
    assert_eq!(parsed.config, config);
    assert_eq!(parsed.platform.as_deref(), Some("linux"));
}

#[test]
fn backup_wrapper_transfer_preserves_truthiness_and_legacy_fallback() {
    // False/null config continues to fall back to a bare legacy object if servers exists.
    for config in [Value::Null, json!(false), json!(0), json!("")] {
        let original = json!({"version": "1.2", "config": config, "servers": []});
        let parsed = parse_backup_content(&original.to_string()).unwrap();
        assert_eq!(parsed.config, original);
        assert_eq!(parsed.platform, None);
    }
}

#[test]
fn quic_dns_backup_preserves_resources_defaults_and_group_references() {
    let mut source = crate::default_config();
    let servers = source["dnsServers"].as_array_mut().unwrap();
    let bootstrap = servers
        .iter_mut()
        .find(|server| server["id"] == "builtin-bootstrap")
        .unwrap();
    bootstrap["type"] = json!("quic");
    bootstrap["endpoint"] = json!({"host":"192.0.2.5"});
    servers.extend([
        json!({"id":"h3","type":"h3","endpoint":{"host":"h3.example","path":"/custom"},
            "bootstrapServerId":"builtin-bootstrap","outbound":{"type":"direct"}}),
        json!({"id":"doq","type":"quic","endpoint":{"host":"192.0.2.1","port":8853},
            "outbound":{"type":"direct"}}),
    ]);
    source["dnsServerGroups"] = json!([{
        "id":"quic-group","name":"QUIC","mode":"race","members":["h3","doq"],
        "fallbackServerId":"builtin-remote"
    }]);
    source["dnsDefaults"]["unmatchedAction"] = json!({"type":"group","groupId":"quic-group"});
    source["dnsRules"] = json!([{
        "id":"quic-rule","type":"domain","values":["test.example"],
        "action":"direct","enabled":true,
        "effects":{"dns":{"enabled":true,"action":{"type":"group","groupId":"quic-group"}}}
    }]);
    source["dnsRuleOrder"] = json!(["quic-rule"]);
    let canonical = crate::ConfigStore::canonicalize_for_save(&source).unwrap();
    assert_eq!(
        canonical["dnsRules"][0]["effects"]["dns"]["action"],
        json!({"type":"group","groupId":"quic-group"})
    );
    let mut loaded = canonical.clone();
    crate::migrate::migrate_all(&mut loaded);
    assert_eq!(loaded["dnsServers"], canonical["dnsServers"]);

    for category in [C::DnsResources, C::DnsRules] {
        let exported = pick_categories(&canonical, &[category]);
        let restored = merge_categories(&crate::default_config(), &exported, &[category]);
        assert!(restored.conflicts.is_empty());
        let restored = crate::ConfigStore::canonicalize_for_save(&restored.config).unwrap();
        for key in ["dnsServers", "dnsServerGroups", "dnsDefaults"] {
            assert_eq!(restored[key], canonical[key], "{key}");
        }
        if category == C::DnsRules {
            assert_eq!(restored["dnsRules"], canonical["dnsRules"]);
            assert_eq!(restored["dnsRuleOrder"], canonical["dnsRuleOrder"]);
        }
    }
}

#[test]
fn save_rejects_unreferenced_malformed_quic_resource_before_sanitization() {
    let mut config = crate::default_config();
    config["dnsServers"].as_array_mut().unwrap().push(json!({
        "id":"malformed","type":"h3","endpoint":{"host":"192.0.2.1","port":65536}
    }));
    assert!(matches!(
        crate::ConfigStore::canonicalize_for_save(&config),
        Err(crate::StoreError::DnsDependency(_))
    ));
}
