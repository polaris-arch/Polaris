use super::*;

#[test]
fn stable_stringify_sorts_keys() {
    let v: serde_json::Value = serde_json::from_str(r#"{"c":3,"a":1,"b":2}"#).unwrap();
    let s = stable_stringify(&v);
    // 键应按字母序：a,b,c
    assert_eq!(s, r#"{"a":1,"b":2,"c":3}"#);
}

#[test]
fn stable_stringify_preserves_array_order() {
    let v: serde_json::Value = serde_json::from_str(r#"[3,1,2]"#).unwrap();
    let s = stable_stringify(&v);
    assert_eq!(s, "[3,1,2]");
}

#[test]
fn stable_stringify_recursive_nested() {
    let v: serde_json::Value = serde_json::from_str(r#"{"z":{"b":2,"a":1},"y":[1,2]}"#).unwrap();
    let s = stable_stringify(&v);
    assert_eq!(s, r#"{"y":[1,2],"z":{"a":1,"b":2}}"#);
}

#[test]
fn stable_stringify_equal_despite_key_order() {
    let a: serde_json::Value = serde_json::from_str(r#"{"a":1,"b":2}"#).unwrap();
    let b: serde_json::Value = serde_json::from_str(r#"{"b":2,"a":1}"#).unwrap();
    assert_eq!(stable_stringify(&a), stable_stringify(&b));
}

#[test]
fn config_generation_norm_excludes_ui_fields() {
    let mut config = UserConfig::default();
    config.servers = vec![crate::user_config::server_config::ServerConfig {
        id: "s1".into(),
        name: "s1".into(),
        protocol: crate::user_config::server_config::Protocol::Shadowsocks,
        address: "1.1.1.1".into(),
        port: 443,
        ..Default::default()
    }];
    config.selected_server_id = Some("s1".into());
    let norm1 = config_generation_norm(&config, None);
    // 切换 selectedServerId → norm 不变（已排除）
    config.selected_server_id = Some("s2".into());
    let norm2 = config_generation_norm(&config, None);
    assert_eq!(norm1, norm2, "selectedServerId 变化不应翻转 norm");
}

#[test]
fn config_generation_norm_global_ignores_user_routing() {
    use crate::user_config::proxy_mode::ProxyMode;
    use crate::user_config::rule::{Rule, RuleAction, RuleType};
    let mut config = UserConfig::default();
    config.proxy_mode = ProxyMode::Global;
    config.servers = vec![crate::user_config::server_config::ServerConfig {
        id: "s1".into(),
        name: "s1".into(),
        protocol: crate::user_config::server_config::Protocol::Shadowsocks,
        address: "1.1.1.1".into(),
        port: 443,
        ..Default::default()
    }];
    config.custom_rules = vec![Rule {
        id: "r1".into(),
        type_field: RuleType::Domain,
        values: vec!["x.com".into()],
        conditions: None,
        combine_mode: None,
        effects: None,
        action: RuleAction::Proxy,
        enabled: true,
        bypass_fakeip: None,
        target_server_id: None,
        target_auto_select: None,
        remarks: None,
        tls_spoof: None,
        tls_spoof_method: None,
        network_profile_id: None,
    }];
    let norm = config_generation_norm(&config, None);
    // global 模式 → authoritative trafficRules 投影为 []
    assert!(norm.contains(r#""trafficRules":[]"#));
}

#[test]
fn norm_compares_referenced_rule_resource_path_and_format() {
    use crate::user_config::proxy_mode::ProxyMode;
    use crate::user_config::rule::{
        Rule, RuleAction, RuleEffects, RuleResource, RuleResourceFormat,
    };

    let resource = RuleResource {
        id: "local".into(),
        name: "Original".into(),
        category: "custom".into(),
        source_url: "https://example.invalid/local".into(),
        file_name: "previous.srs".into(),
        format: RuleResourceFormat::Binary,
        size: 128,
        downloaded_at: "previous".into(),
        etag: None,
        last_modified: None,
    };
    let traffic_rule = Rule {
        id: "route".into(),
        type_field: RuleType::RuleSet,
        values: vec!["res:local".into()],
        action: RuleAction::Direct,
        enabled: true,
        ..Default::default()
    };
    let dns_rule = Rule {
        id: "dns".into(),
        values: vec![" res:local ".into()],
        effects: Some(RuleEffects {
            dns: Some(serde_json::from_value(serde_json::json!({})).unwrap()),
            ..Default::default()
        }),
        ..traffic_rule.clone()
    };

    for config in [
        UserConfig {
            proxy_mode: ProxyMode::Smart,
            traffic_rules: Some(vec![traffic_rule]),
            rule_resources: vec![resource.clone()],
            ..Default::default()
        },
        UserConfig {
            proxy_mode: ProxyMode::Direct,
            dns_rules: Some(vec![dns_rule]),
            rule_resources: vec![resource.clone()],
            ..Default::default()
        },
    ] {
        let before = config_generation_norm(&config, None);
        let mut next = config.clone();
        next.rule_resources[0].file_name = "next.srs".into();
        assert_ne!(before, config_generation_norm(&next, None));
        next.rule_resources[0] = RuleResource {
            format: RuleResourceFormat::Source,
            ..resource.clone()
        };
        assert_ne!(before, config_generation_norm(&next, None));
        next.rule_resources[0] = RuleResource {
            name: "Renamed".into(),
            source_url: "https://example.invalid/different".into(),
            size: 256,
            downloaded_at: "next".into(),
            ..resource.clone()
        };
        assert_eq!(before, config_generation_norm(&next, None));
        next.rule_resources.push(RuleResource {
            id: "unreferenced".into(),
            file_name: "unreferenced.srs".into(),
            ..resource.clone()
        });
        assert_eq!(before, config_generation_norm(&next, None));
    }
}

#[test]
fn traffic_rules_target_is_hot_switch_axis_and_legacy_mirror_is_ignored() {
    use crate::user_config::proxy_mode::ProxyMode;
    use crate::user_config::rule::{Rule, RuleAction, RuleEffects, RuleRouteEffect, RuleType};

    let rule = |id: &str, target: &str| Rule {
        id: id.into(),
        type_field: RuleType::Domain,
        values: vec!["example.com".into()],
        action: RuleAction::Proxy,
        enabled: true,
        target_server_id: Some(target.into()),
        target_auto_select: None,
        ..Default::default()
    };
    let mut old = UserConfig {
        proxy_mode: ProxyMode::Smart,
        custom_rules: vec![rule("legacy", "legacy-a")],
        traffic_rules: Some(vec![rule("active", "node-a")]),
        ..Default::default()
    };
    let mut next = old.clone();
    next.traffic_rules = Some(vec![rule("active", "node-b")]);
    assert_eq!(
        config_generation_norm(&old, None),
        config_generation_norm(&next, None),
        "trafficRules.targetServerId 必须留给 selector 热切换"
    );

    old.custom_rules = vec![rule("stale", "stale-b")];
    assert_eq!(
        config_generation_norm(&old, None),
        config_generation_norm(&next, None),
        "trafficRules 存在时陈旧 customRules 不得再影响生成判等"
    );

    let effects_rule = |target: &str| Rule {
        id: "effects-active".into(),
        type_field: RuleType::Domain,
        values: vec!["effects.example.com".into()],
        action: RuleAction::Proxy,
        enabled: true,
        effects: Some(RuleEffects {
            route: Some(RuleRouteEffect {
                enabled: true,
                action: RuleAction::Proxy,
                target_server_id: Some(target.into()),
                target_auto_select: None,
                destination_resolution: None,
                resolution_only: false,
            }),
            dns: None,
        }),
        ..Default::default()
    };
    let effects_old = UserConfig {
        proxy_mode: ProxyMode::Smart,
        traffic_rules: Some(vec![effects_rule("node-a")]),
        ..Default::default()
    };
    let effects_next = UserConfig {
        traffic_rules: Some(vec![effects_rule("node-b")]),
        ..effects_old.clone()
    };
    assert_eq!(
        config_generation_norm(&effects_old, None),
        config_generation_norm(&effects_next, None),
        "effects.route.targetServerId 也必须留给 selector 热切换"
    );
}

#[test]
fn norm_server_projection_preserves_id_order_filter_and_duplicate_order() {
    use crate::user_config::server_config::ServerConfig;
    let mut config = UserConfig::default();
    config.servers = ["z", "a", "a", "m"]
        .into_iter()
        .enumerate()
        .map(|(index, id)| ServerConfig {
            id: id.into(),
            name: format!("node-{index}"),
            address: format!("192.0.2.{}", index + 1),
            port: 443,
            ..Default::default()
        })
        .collect();
    let selected = BTreeSet::from(["a".to_owned(), "z".to_owned()]);
    let empty = BTreeSet::new();
    for filter in [None, Some(&selected), Some(&empty)] {
        let mut expected: Vec<_> = config
            .servers
            .iter()
            .filter(|server| filter.is_none_or(|ids| ids.contains(&server.id)))
            .collect();
        expected.sort_by(|left, right| left.id.cmp(&right.id));
        let expected: Vec<_> = expected.into_iter().map(server_fingerprint).collect();
        let actual: serde_json::Value =
            serde_json::from_str(&config_generation_norm(&config, filter)).unwrap();
        assert_eq!(actual["servers"], serde_json::json!(expected));
    }
    let before = config_generation_norm(&config, None);
    config.servers[0].address = "198.51.100.1".into();
    assert_ne!(before, config_generation_norm(&config, None));
    config.servers.clear();
    let actual: serde_json::Value =
        serde_json::from_str(&config_generation_norm(&config, None)).unwrap();
    assert_eq!(actual["servers"], serde_json::json!([]));
}

mod audit_regressions;

#[test]
fn native_measurement_settings_are_structural_only_with_native_groups() {
    use crate::user_config::auto_select::{AutoSelectTarget, SelectionIntent};
    let old = UserConfig::default();
    let mut next = old.clone();
    next.auto_select_enabled = true;
    next.speed_test_url = Some("https://example.test/check".into());
    assert_eq!(
        config_generation_norm(&old, None),
        config_generation_norm(&next, None)
    );
    next.selection_intent = Some(SelectionIntent {
        mode: "auto".into(),
        target: AutoSelectTarget::Global,
    });
    assert_ne!(
        config_generation_norm(&old, None),
        config_generation_norm(&next, None)
    );
    let mut changed_url = next.clone();
    changed_url.speed_test_url = Some("https://other.test/check".into());
    assert_ne!(
        config_generation_norm(&next, None),
        config_generation_norm(&changed_url, None)
    );
}
