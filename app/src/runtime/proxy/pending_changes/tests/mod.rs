use super::*;

fn has_debt(applied: &Value, disk: &Value, platform: Platform) -> Option<bool> {
    non_node_runtime_debt(applied, disk, platform, None)
}

#[test]
fn pending_bypass_list_distinguishes_defaults_from_real_edits() {
    for platform in [Platform::Linux, Platform::Android] {
        let mut applied = serde_json::to_value(UserConfig::default()).unwrap();
        applied.as_object_mut().unwrap().remove("bypassLANList");
        let mut saved = applied.clone();
        polaris_config_engine::user_config::system_proxy_bypass::ensure_bypass_lan_list(&mut saved);

        for (old, new) in [(&applied, &saved), (&saved, &applied)] {
            let mut details = Vec::new();
            assert_eq!(
                non_node_runtime_debt(old, new, platform, Some(&mut details)),
                Some(false)
            );
            assert!(details.is_empty());
        }
        applied["bypassLANList"] = Value::Null;
        assert_eq!(has_debt(&applied, &saved, platform), Some(false));

        let mut reordered = saved["bypassLANList"].as_array().unwrap().clone();
        reordered.reverse();
        for list in [
            serde_json::json!([]),
            serde_json::json!(["192.0.2.0/24"]),
            Value::Array(reordered),
        ] {
            saved["bypassLANList"] = list;
            let mut details = Vec::new();
            assert_eq!(
                non_node_runtime_debt(&applied, &saved, platform, Some(&mut details)),
                Some(true)
            );
            assert_eq!(
                serde_json::to_value(details).unwrap(),
                serde_json::json!([{
                    "kind": "setting", "field": "bypassLANList", "before": null, "after": null
                }])
            );
        }

        applied["bypassLAN"] = false.into();
        saved["bypassLAN"] = false.into();
        applied.as_object_mut().unwrap().remove("bypassLANList");
        saved["bypassLANList"] = serde_json::json!([]);
        let mut details = Vec::new();
        assert_eq!(
            non_node_runtime_debt(&applied, &saved, platform, Some(&mut details)),
            Some(false)
        );
        assert!(details.is_empty());
    }
}

#[test]
fn pending_changes_compare_effective_settings_without_losing_active_policy() {
    use serde_json::json;

    let baseline = serde_json::to_value(UserConfig::default()).unwrap();
    let config = |patch: Value| {
        let mut cfg = baseline.clone();
        cfg["proxyMode"] = "smart".into();
        cfg.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        cfg
    };
    let check = |case, old, new, changed| {
        let (old, new) = (config(old), config(new));
        for platform in [Platform::Linux, Platform::Android] {
            assert_eq!(
                has_debt(&old, &new, platform),
                Some(changed),
                "{case} {platform:?}"
            );
        }
    };
    let app = |gate, enabled, action, target| {
        json!({
            "appRoutingEnabled": gate, "appRules": [{
                "appId": "telegram", "enabled": enabled, "action": action, "targetAutoSelect": target
            }]
        })
    };
    check(
        "app flag default",
        json!({}),
        json!({"appRoutingEnabled": true}),
        false,
    );
    for (gate, enabled) in [(false, true), (true, false), (true, true)] {
        check(
            "app action",
            app(gate, enabled, "direct", Value::Null),
            app(gate, enabled, "block", Value::Null),
            gate && enabled,
        );
    }
    check(
        "app routing enabled",
        app(false, true, "block", Value::Null),
        app(true, true, "block", Value::Null),
        true,
    );
    let auto = json!({"scope":"global"});
    check(
        "native Auto target",
        app(false, true, "direct", auto.clone()),
        app(false, true, "proxy", auto),
        true,
    );

    let doh = |enabled, suffixes: &[&str]| {
        json!({
            "blockBrowserDoh": enabled, "browserDohList": suffixes
        })
    };
    check(
        "disabled DoH list",
        doh(false, &["a.example"]),
        doh(false, &["b.example"]),
        false,
    );
    check(
        "DoH suffix spelling",
        doh(true, &[" DNS.Example ", " "]),
        doh(true, &["dns.example"]),
        false,
    );
    check(
        "DoH suffix changes",
        doh(true, &["a.example"]),
        doh(true, &["b.example"]),
        true,
    );
    check(
        "DoH enabled",
        doh(false, &["dns.example"]),
        doh(true, &["dns.example"]),
        true,
    );

    let optimistic = |enabled| json!({"dnsConfig": {"optimisticCache": enabled}});
    check("DNS default", json!({}), optimistic(false), false);
    check("optimistic DNS", optimistic(false), optimistic(true), true);
    let dns = |name, host, members| {
        json!({
            "dnsServers": [{"id":"resolver","name":name,"type":"udp","endpoint":{"host":host}}],
            "dnsServerGroups": [{"id":"group","name":name,"members":members}]
        })
    };
    check(
        "DNS labels",
        dns("Old", "192.0.2.1", ["resolver"]),
        dns("New", "192.0.2.1", ["resolver"]),
        false,
    );
    check(
        "DNS group member",
        dns("DNS", "192.0.2.1", ["resolver"]),
        dns("DNS", "192.0.2.1", ["other"]),
        true,
    );
    check(
        "DNS address",
        dns("DNS", "192.0.2.1", ["resolver"]),
        dns("DNS", "192.0.2.2", ["resolver"]),
        true,
    );
    let policies = |profiles| {
        json!({
            "networkProfiles": profiles,
            "trafficRules": [{"id":"route", "type":"domainSuffix", "values":["route.example"],
                "networkProfileId":"office", "action":"direct", "enabled":true,
                "effects":{"route":{"enabled":true,"action":"direct"}}}],
            "dnsRules": [{"id":"dns", "type":"domainSuffix", "values":["dns.example"],
                "networkProfileId":"office", "action":"direct", "enabled":true,
                "effects":{"dns":{"enabled":true,"action":{
                    "type":"predefined","rcode":"NXDOMAIN"
                }}}}]
        })
    };
    let profile = |name, enabled, criteria| {
        policies(json!([{"id":"office", "name":name, "enabled":enabled, "match":criteria}]))
    };
    let wifi = |name, enabled, ssids: [&str; 2]| profile(name, enabled, json!({"ssids":ssids}));
    let office = wifi("Office", true, ["Office", "Guest"]);
    let edited = wifi("Office", true, ["office", "Guest"]);
    let empty = policies(json!([]));
    let legacy = profile("Office", true, json!({"dnsServerCidrs":["192.0.2.0/24"]}));
    let check_scene = |case, old: &Value, new: &Value, changed| {
        check(case, old.clone(), new.clone(), changed);
        check(case, new.clone(), old.clone(), changed);
    };
    for (case, saved, changed) in [
        (
            "scene label and order",
            wifi("Renamed", true, ["Guest", "Office"]),
            false,
        ),
        ("scene match", edited.clone(), true),
        (
            "disable scene",
            wifi("Office", false, ["Office", "Guest"]),
            true,
        ),
        ("delete last effective scene", empty.clone(), true),
        ("fill legacy scene", legacy.clone(), true),
    ] {
        check_scene(case, &office, &saved, changed);
    }
    let mut restored = edited;
    restored["networkProfiles"] = office["networkProfiles"].clone();
    check("scene restored", office, restored, false);
    let legacy_edit = profile(
        "Renamed",
        true,
        json!({"dnsServerCidrs":["198.51.100.0/24"]}),
    );
    check_scene("edit legacy DNS criteria", &legacy, &legacy_edit, false);
    check_scene(
        "disable legacy scene",
        &legacy,
        &profile("Office", false, json!({})),
        false,
    );
    check_scene("delete legacy scene", &legacy, &empty, false);
    let mut missing = empty.clone();
    missing.as_object_mut().unwrap().remove("networkProfiles");
    check_scene("absent scene list equals empty", &missing, &empty, false);
    check_scene(
        "persist first disabled scene",
        &missing,
        &wifi("Office", false, ["Office", "Guest"]),
        false,
    );

    let subs = |rows| json!({"subscriptions": rows});
    let (a, b) = (json!({"id":"a"}), json!({"id":"b"}));
    check(
        "subscription order",
        subs(json!([a, b])),
        subs(json!([b, a])),
        false,
    );
    check(
        "subscription interface",
        subs(json!([a, b])),
        subs(json!([b,{"id":"a","proxyBindInterface":"eth-test"}])),
        true,
    );

    let region =
        |reverse| json!({"regionRouting":{"enabled":true,"region":"cn","reverse":reverse}});
    check("default region", json!({}), region(false), false);
    check("reverse region", region(false), region(true), true);
    check("LAN default", json!({}), json!({"allowLan":false}), false);
    check(
        "LAN listener",
        json!({"allowLan":false}),
        json!({"allowLan":true}),
        true,
    );
    // TUN settings only count while TUN takes over; inactive edits are covered in runtime_config.
    let tun = |cidrs| {
        json!({"proxyModeType":"tun","tunConfig":{
            "autoRoute":true,"strictRoute":true,"inboundExcludeCidrs":cidrs
        }})
    };
    check("TUN exclusion default", tun(None), tun(Some(vec![])), false);
    check(
        "TUN exclusion changes",
        tun(None),
        tun(Some(vec!["192.0.2.0/24"])),
        true,
    );

    let old = config(json!({"proxyModeType":"systemProxy"}));
    let new = config(json!({"proxyModeType":"tun"}));
    for (platform, changed) in [(Platform::Linux, true), (Platform::Android, false)] {
        assert_eq!(has_debt(&old, &new, platform), Some(changed));
    }

    let route = |id, domain| {
        json!({
            "id":id, "enabled":true, "action":"proxy", "targetServerId":"node-a",
            "type":"domain", "values":[domain]
        })
    };
    let a = route("a", "a.example");
    let b = route("b", "b.example");
    let process = json!({"type":"processName", "values":["portable"]});
    let mut mixed = a.clone();
    mixed["combineMode"] = json!("or");
    mixed["conditions"] = json!([process, {"type":"domain", "values":["a.example"]}]);
    let mut dns_process = mixed.clone();
    dns_process["id"] = json!("legacy");
    dns_process["effects"] = json!({"dns":{"enabled":true,"answerMode":"real"}});
    let before = config(json!({"trafficRules":[a, b]}));
    let mut after = config(json!({
        "trafficRules":[mixed, b], "routeRuleOrder":["a", "b"],
        "dnsRules":[dns_process], "dnsRuleOrder":["legacy"]
    }));
    assert_eq!(has_debt(&before, &after, Platform::Ios), Some(false));
    assert_eq!(has_debt(&after, &before, Platform::Ios), Some(false));
    assert_eq!(has_debt(&before, &after, Platform::Linux), Some(true));
    after["routeRuleOrder"] = json!(["b", "a"]);
    assert_eq!(has_debt(&before, &after, Platform::Ios), Some(true));
    after["routeRuleOrder"] = json!(["a", "b"]);
    after["trafficRules"][0]["targetServerId"] = json!("node-b");
    assert_eq!(has_debt(&before, &after, Platform::Ios), Some(true));

    let mut resolver_before = config(dns("DNS", "192.0.2.1", ["resolver"]));
    resolver_before["dnsRules"] = json!([dns_process]);
    let mut resolver_after = resolver_before.clone();
    resolver_after["dnsServers"][0]["endpoint"]["host"] = json!("192.0.2.2");
    assert_eq!(
        has_debt(&resolver_before, &resolver_after, Platform::Ios),
        Some(true)
    );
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
    polaris_config_engine::user_config::system_proxy_bypass::ensure_bypass_lan_list(&mut saved);
    saved["mixedPort"] = 7891.into();
    saved["clashApiSecret"] = "saved-private-value".into();
    saved["trafficRules"] = serde_json::json!([
        rule("edited", "private-new.example", "Work routing"),
        rule("added", "private-added.example", "New routing")
    ]);
    saved["customRules"] = saved["trafficRules"].clone();
    saved["networkProfiles"] = serde_json::json!([
        {"id": "home", "name": "Home network", "enabled": true, "match": {"ssids": ["Home"]}}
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
