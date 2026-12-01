use super::*;

fn has_debt(applied: &Value, disk: &Value, platform: Platform) -> Option<bool> {
    non_node_runtime_debt(applied, disk, platform, None)
}

#[test]
fn pending_details_count_effective_rule_changes_without_exposing_configuration_values() {
    let rule = |id, domain, name| {
        serde_json::json!({
            "id": id, "type": "domain", "values": [domain], "action": "block", "enabled": true, "remarks": name
        })
    };
    let mut applied = serde_json::to_value(UserConfig::default()).unwrap();
    applied["proxyMode"] = "smart".into();
    applied["mixedPort"] = 7890.into();
    applied["clashApiSecret"] = "previous-private-value".into();
    applied["trafficRules"] = serde_json::json!([
        rule("edited", "private-old.example", "Work routing"),
        rule(
            "removed",
            "private-removed.example",
            "private-removed.example"
        )
    ]);
    applied["customRules"] = applied["trafficRules"].clone();
    let mut saved = applied.clone();
    saved["mixedPort"] = 7891.into();
    saved["clashApiSecret"] = "saved-private-value".into();
    saved["trafficRules"] = serde_json::json!([
        rule("edited", "private-new.example", "Work routing"),
        rule("added", "private-added.example", "New routing")
    ]);
    saved["customRules"] = saved["trafficRules"].clone();
    saved["networkProfiles"] = serde_json::json!([
        {"id": "home", "name": "Home network", "enabled": false, "match": {"dnsServerCidrs": ["192.0.2.0/24"]}}
    ]);

    let mut changes = Vec::new();
    assert_eq!(
        non_node_runtime_debt(&applied, &saved, Platform::Linux, Some(&mut changes)),
        Some(true)
    );
    assert_eq!(
        serde_json::to_value(changes).unwrap(),
        serde_json::json!([
            { "kind": "rules", "field": "trafficRules", "added": 1, "addedName": "New routing",
              "modified": 1, "modifiedName": "Work routing", "removed": 1, "reordered": false },
            { "kind": "rules", "field": "networkProfiles", "added": 1, "addedName": "Home network",
              "modified": 0, "removed": 0, "reordered": false },
            { "kind": "setting", "field": "clashApiSecret", "before": null, "after": null },
            { "kind": "setting", "field": "mixedPort", "before": 7890, "after": 7891 }
        ])
    );
}

#[test]
fn global_utls_change_creates_runtime_debt_and_missing_restores_follow_projection() {
    let config = UserConfig::default();
    let applied = serde_json::to_value(config).unwrap();
    let mut disk = applied.clone();
    disk["utlsPolicy"] = "random".into();
    assert_eq!(has_debt(&applied, &disk, Platform::Linux), Some(true));
    disk["utlsPolicy"] = "follow".into();
    assert_eq!(has_debt(&applied, &disk, Platform::Linux), Some(false));
    disk["utlsPolicy"] = "default".into();
    assert_eq!(has_debt(&applied, &disk, Platform::Linux), Some(true));
    disk.as_object_mut().unwrap().remove("utlsPolicy");
    assert_eq!(has_debt(&applied, &disk, Platform::Linux), Some(false));
}

#[test]
fn host_dns_debt_is_effective_platform_state_not_a_typed_dns_change() {
    let mut applied = serde_json::to_value(UserConfig::default()).unwrap();
    applied["proxyModeType"] = "tun".into();
    applied["dnsConfig"] = serde_json::json!({"takeoverSystemDns": true});
    let mut disk = applied.clone();
    disk["dnsConfig"]["takeoverSystemDns"] = false.into();
    for platform in [Platform::Mac, Platform::Linux] {
        assert_eq!(has_debt(&applied, &disk, platform), Some(true));
        assert_eq!(has_debt(&disk, &applied, platform), Some(true));
        assert_eq!(has_debt(&applied, &applied, platform), Some(false));
    }
    for platform in [
        Platform::Win,
        Platform::Android,
        Platform::Ios,
        Platform::Other,
    ] {
        assert_eq!(has_debt(&applied, &disk, platform), Some(false));
    }
    disk["dnsConfig"]
        .as_object_mut()
        .unwrap()
        .remove("takeoverSystemDns");
    assert_eq!(has_debt(&applied, &disk, Platform::Mac), Some(false));
}
