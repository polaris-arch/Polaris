use super::*;

fn rules(ids: &[&str]) -> Vec<Value> {
    ids.iter()
            .map(|id| json!({ "id": id, "type": "domain", "values": ["x"], "action": "proxy", "enabled": true }))
            .collect()
}

fn ids_of(rules: &[Value]) -> Vec<&str> {
    rules
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_str))
        .collect()
}

fn want(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn plane_writes_keep_schema_v4_and_dns_out_of_traffic_projection() {
    let traffic = rules(&["route-a"]);
    let dns = rules(&["dns-a"]);
    let mut cfg = json!({ "customRules": traffic, "configSchemaVersion": 3 });

    write_plane_rules(&mut cfg, "dnsRules", dns.clone());
    assert_eq!(cfg["configSchemaVersion"], 4);
    assert_eq!(cfg["dnsRules"], Value::Array(dns));
    assert_eq!(
        ids_of(cfg["customRules"].as_array().unwrap()),
        vec!["route-a"]
    );

    let next_traffic = rules(&["route-b"]);
    write_plane_rules(&mut cfg, "trafficRules", next_traffic);
    for key in ["trafficRules", "policyRules", "customRules"] {
        assert_eq!(
            ids_of(cfg[key].as_array().unwrap()),
            vec!["route-b"],
            "流量投影 {key} 未同步"
        );
    }
}

#[test]
fn traffic_plane_rejects_every_dns_ownership_field() {
    let route = |extra: Value| {
        json!({
            "id": "route-a",
            "type": "domain",
            "values": ["example.com"],
            "action": "direct",
            "enabled": true,
            "effects": { "route": extra }
        })
    };

    assert!(validate_rule_plane(&route(json!({ "action": "direct" })), "route").is_ok());
    assert!(validate_rule_plane(
        &route(json!({
            "action": "direct",
            "destinationResolution": { "mode": "dnsRules" }
        })),
        "route"
    )
    .is_err());
    assert!(validate_rule_plane(
        &route(json!({ "action": "direct", "resolutionOnly": true })),
        "route"
    )
    .is_err());

    let mut legacy_bypass = route(json!({ "action": "direct" }));
    legacy_bypass["bypassFakeIP"] = json!(true);
    assert!(validate_rule_plane(&legacy_bypass, "route").is_err());

    let mut mixed = route(json!({ "action": "direct" }));
    mixed["effects"]["dns"] = json!({ "enabled": true, "action": { "type": "fakeIp" } });
    assert!(validate_rule_plane(&mixed, "route").is_err());
}

/// 真变化 → 按 orderedIds 逐位重排（规则体随 id 一起搬，不只是搬 id）。
#[test]
fn real_permutation_reorders_bodies() {
    let cur = rules(&["a", "b", "c"]);
    let out = plan_reorder(&cur, &want(&["c", "a", "b"]))
        .expect("合法排列")
        .expect("顺序真变了，须返回新序列");
    assert_eq!(ids_of(&out), vec!["c", "a", "b"]);
    // 搬的是整条规则不是裸 id。
    assert_eq!(out[0]["type"], "domain");
}

#[test]
fn native_rule_move_inserts_at_the_target_index_in_the_same_plane() {
    let mut config = json!({
        "trafficRules": rules(&["a", "b", "c", "d"]),
        "routeRuleOrder": ["b", "a", "c", "d"],
        "dnsRules": rules(&["a", "d"]),
        "dnsRuleOrder": ["d", "a"],
    });
    let dns = config["dnsRules"].clone();
    let dns_order = config["dnsRuleOrder"].clone();
    let (collection, order) = plane_keys("route").unwrap();
    assert!(matches!(
        apply_rule_move(&mut config, collection, order, "b", 3),
        Decision::Write(Ok(()))
    ));
    assert_eq!(config[order], json!(["a", "c", "d", "b"]));
    assert_eq!(
        ids_of(config[collection].as_array().unwrap()),
        ["a", "b", "c", "d"]
    );
    assert!(matches!(
        apply_rule_move(&mut config, collection, order, "b", -3),
        Decision::Write(Ok(()))
    ));
    assert_eq!(config[order], json!(["b", "a", "c", "d"]));
    let before = config.clone();
    for delta in [-1, 0, 4] {
        assert!(matches!(
            apply_rule_move(&mut config, collection, order, "b", delta),
            Decision::Skip(Ok(()))
        ));
    }
    assert!(matches!(
        apply_rule_move(&mut config, collection, order, "missing", 1),
        Decision::Skip(Err(ERR_RULE_CONFLICT))
    ));
    assert_eq!(config, before);
    assert_eq!(config["dnsRules"], dns);
    assert_eq!(config["dnsRuleOrder"], dns_order);
}

/// **净零序 → `Ok(None)`（跳过 save + 广播）**，契约 §Rules「净零序跳过 save」。
///
/// **变异锁**：把 `plan_reorder` 里的 `if unchanged { return Ok(None) }` 删掉（= 退回「恒 save」）
/// → 本断言拿到 `Some(..)` 转红。仅断言「排列合法」不足以杀掉这个变异，故必须断言 `is_none`。
#[test]
fn identical_order_is_net_zero_and_skips_save() {
    let cur = rules(&["a", "b", "c"]);
    assert!(
        plan_reorder(&cur, &want(&["a", "b", "c"]))
            .expect("合法排列")
            .is_none(),
        "逐位相同的顺序必须短路，不得落盘"
    );
    // 空规则集 + 空请求也是净零序（前端在空列表上误发一次 reorder 不该触发整核评估）。
    assert!(plan_reorder(&[], &[]).expect("空集合法").is_none());
}

/// 只挪了一位也算真变化（净零判据是**逐位序列相等**，不是集合相等 —— 集合恒相等）。
///
/// **变异锁**：把净零判据写成「集合相等」→ 本断言会拿到 `None` 转红。
#[test]
fn single_swap_is_not_net_zero() {
    let cur = rules(&["a", "b"]);
    let out = plan_reorder(&cur, &want(&["b", "a"]))
        .expect("合法排列")
        .expect("换位 = 真变化，必须落盘");
    assert_eq!(ids_of(&out), vec!["b", "a"]);
}

/// 非法入参三态：长度不符 / 有重复 / 含未知 id —— 都 Err，且**不得**被净零短路吞掉。
#[test]
fn rejects_non_permutations() {
    let cur = rules(&["a", "b", "c"]);
    assert!(plan_reorder(&cur, &want(&["a", "b"])).is_err(), "长度不符");
    assert!(
        plan_reorder(&cur, &want(&["a", "a", "b"])).is_err(),
        "有重复 id"
    );
    assert!(
        plan_reorder(&cur, &want(&["a", "b", "ghost"])).is_err(),
        "含未知 id"
    );
}

/// 现序里有畸形条目（缺 `id`）时不得误判净零 —— 否则那条坏数据永远修不回来。
#[test]
fn malformed_current_entry_is_not_net_zero() {
    let mut cur = rules(&["a", "b"]);
    cur[0] = json!({ "type": "domain" }); // 缺 id
                                          // 长度仍为 2，但 by_id 只认得 "b" → "a" 属未知 id。
    assert!(plan_reorder(&cur, &want(&["a", "b"])).is_err());
}

/// 规则挂的网络场景必须存在（spec §7 写入校验）：不存在 ⇒ 错误；存在 / 未挂场景 ⇒ 放行。
/// 牙：让 `network_profile_ref_error` 恒返回 None → 第一条转红。
#[test]
fn network_profile_ref_must_exist_in_the_config_being_written() {
    let cfg = json!({ "networkProfiles": [{ "id": "np-office", "name": "office" }] });
    let dangling = json!({ "id": "r1", "networkProfileId": "np-gone" });
    let msg = network_profile_ref_error(&cfg, &dangling).expect("悬空场景引用必须被拒");
    assert!(msg.contains("np-gone"), "{msg}");
    let ok = json!({ "id": "r1", "networkProfileId": "np-office" });
    assert_eq!(network_profile_ref_error(&cfg, &ok), None);
    assert_eq!(
        network_profile_ref_error(&cfg, &json!({ "id": "r2" })),
        None
    );
    assert!(
        network_profile_ref_error(&json!({}), &dangling).is_some(),
        "配置里没有 networkProfiles 键时同样视为不存在"
    );
}

#[test]
fn guarded_rule_writes_compare_exact_entity_and_fail_closed_on_null() {
    let rule = rules(&["r"]).remove(0);
    assert!(expected_rule_matches(&rule, Some(&rule), true));
    let mut changed = rule.clone();
    changed["remarks"] = json!("concurrent");
    assert!(!expected_rule_matches(&changed, Some(&rule), true));
    assert!(!expected_rule_matches(&rule, Some(&Value::Null), true));
    assert!(!expected_rule_matches(&rule, None, true));
    assert!(expected_rule_matches(&rule, None, false));
    for collection in ["trafficRules", "dnsRules"] {
        let mut cfg = json!({});
        write_plane_rules(&mut cfg, collection, vec![rule.clone()]);
        let before = plane_rules(&cfg, collection);
        write_plane_rules(
            &mut cfg,
            collection,
            vec![changed.clone(), rules(&["new"]).remove(0)],
        );
        let after = plane_rules(&cfg, collection);
        assert!(!expected_rule_matches(&after[0], Some(&before[0]), true));
        assert!(expected_rule_matches(&after[1], Some(&after[1]), true));
        write_plane_rules(&mut cfg, collection, vec![]);
        assert!(plane_rules(&cfg, collection).is_empty());
    }
}

#[test]
fn concurrent_guarded_edits_have_one_winner_under_the_real_config_writer_fence() {
    use crate::runtime::config::ConfigManager;
    use crate::test_support::TestDir;
    use std::sync::{Arc, Barrier};

    for collection in ["trafficRules", "dnsRules"] {
        let directory = TestDir::new("rule-snapshot-cas-");
        let manager = Arc::new(ConfigManager::new(directory.clone()));
        manager.update(|cfg| {
            let rule = if collection == "dnsRules" {
                json!({"id":"r","type":"domain","values":["a.example"],"action":"proxy","enabled":true,
                    "effects":{"dns":{"enabled":true,"resolver":"inherit","answerMode":"fakeIp",
                        "action":{"type":"fakeIp"}}}})
            } else {
                json!({"id":"r","type":"domain","values":["a.example"],"action":"proxy","enabled":true,
                    "effects":{"route":{"enabled":true,"action":"proxy"}}})
            };
            write_plane_rules(cfg, collection, vec![rule]);
            Decision::Write(())
        }).unwrap();
        let reloaded = manager.load_full().unwrap();
        let canonical = plane_rules(&reloaded, collection);
        assert_eq!(
            canonical.len(),
            1,
            "{collection} must survive the real save/reload"
        );
        assert_eq!(canonical[0]["id"], "r");
        assert_eq!(canonical[0]["action"], "proxy");
        if collection == "dnsRules" {
            assert_eq!(
                canonical[0]["effects"]["dns"],
                json!({
                    "enabled": true, "resolver": "inherit", "answerMode": "fakeIp",
                    "action": {"type": "fakeIp"}
                })
            );
        } else {
            assert_eq!(
                canonical[0]["effects"]["route"],
                json!({"enabled": true, "action": "proxy"})
            );
            assert!(canonical[0].pointer("/effects/dns").is_none());
        }
        let snapshot = canonical[0].clone();
        let barrier = Arc::new(Barrier::new(2));
        let workers: Vec<_> = ["one", "two"]
            .into_iter()
            .map(|label| {
                let manager = Arc::clone(&manager);
                let barrier = Arc::clone(&barrier);
                let expected = snapshot.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    manager
                        .update(|cfg| {
                            let mut current = plane_rules(cfg, collection);
                            if !expected_rule_matches(&current[0], Some(&expected), true) {
                                return Decision::Skip(false);
                            }
                            current[0]["remarks"] = json!(label);
                            write_plane_rules(cfg, collection, current);
                            Decision::Write(true)
                        })
                        .unwrap()
                        .0
                })
            })
            .collect();
        let results: Vec<_> = workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect();
        let wins = results.iter().filter(|won| **won).count();
        assert_eq!(wins, 1);
        assert_eq!(results.iter().filter(|won| !**won).count(), 1);
        let saved = plane_rules(&manager.load_full().unwrap(), collection);
        assert_eq!(saved.len(), 1);
        assert_ne!(saved[0], snapshot);
        assert_eq!(saved[0]["values"], snapshot["values"]);
        assert!(matches!(saved[0]["remarks"].as_str(), Some("one" | "two")));
        let mut expected = snapshot.clone();
        expected["remarks"] = saved[0]["remarks"].clone();
        assert_eq!(saved[0], expected, "the winning edit changes only remarks");
    }
}

#[test]
fn add_identity_retry_conflict_and_reorder_remain_unambiguous() {
    let mut current = rules(&["one"]);
    assert_eq!(admit_rule_add(&current, &current[0]), Ok(false));
    let mut conflict = current[0].clone();
    conflict["enabled"] = json!(false);
    assert!(admit_rule_add(&current, &conflict).is_err());
    let next = rules(&["two"]).remove(0);
    assert_eq!(admit_rule_add(&current, &next), Ok(true));
    current.push(next);
    assert!(plan_reorder(&current, &want(&["two", "one"]))
        .unwrap()
        .is_some());
    let dns = Vec::new();
    assert_eq!(admit_rule_add(&dns, &current[0]), Ok(true));
    current.push(current[0].clone());
    assert!(admit_rule_add(&current, &current[0]).is_err());
    assert!(plan_reorder(&current, &want(&["one", "two", "one"])).is_err());
}

#[test]
fn same_id_concurrent_admissions_under_writer_fence_never_append_twice() {
    let current = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut workers = Vec::new();
    for enabled in [true, false] {
        let current = current.clone();
        workers.push(std::thread::spawn(move || {
            let mut incoming = rules(&["one"]).remove(0);
            incoming["enabled"] = json!(enabled);
            let mut guard = current.lock().unwrap();
            let result = admit_rule_add(&guard, &incoming);
            if result == Ok(true) {
                guard.push(incoming);
            }
            result
        }));
    }
    let outcomes: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect();
    assert_eq!(
        outcomes
            .iter()
            .filter(|result| **result == Ok(true))
            .count(),
        1
    );
    assert_eq!(outcomes.iter().filter(|result| result.is_err()).count(), 1);
    assert_eq!(current.lock().unwrap().len(), 1);
}

#[test]
fn syntax_admission_extracts_only_effective_regex_values_without_rewriting() {
    let original = json!({"type":"domainRegex", "values":[r"\p{ASCII}", "[[:x]"]});
    assert_eq!(
        regex_patterns(&original),
        vec![r"\p{ASCII}".to_string(), "[[:x]".to_string()]
    );
    let multi = json!({"type":"domainRegex", "values":["ignored-mirror"],
        "conditions":[{"type":"domain", "values":["example.com"]},
                      {"type":"domainRegex", "values":[r"\Q[\E"]}]});
    assert_eq!(regex_patterns(&multi), vec![r"\Q[\E".to_string()]);
}

#[test]
fn legacy_long_regex_shape_and_unchanged_diff_remain_editable() {
    let pattern = "a".repeat(1025);
    let mut original = json!({"id":"legacy", "type":"domainRegex", "values":[pattern], "action":"direct", "enabled":true});
    let old_patterns = regex_patterns(&original);
    original["remarks"] = json!("renamed");
    assert!(validate_rule_payload(&original, "route").is_ok());
    let changed: Vec<_> = regex_patterns(&original)
        .into_iter()
        .filter(|p| !old_patterns.contains(p))
        .collect();
    assert!(changed.is_empty());
}

#[test]
fn placement_resolves_against_order_and_rejects_invalid_wire_data() {
    let order = want(&["b", "anchor", "a"]);
    for (value, index) in [
        (json!({"kind":"first"}), 0),
        (json!({"kind":"last"}), 3),
        (json!({"kind":"before","ruleId":"anchor"}), 1),
        (json!({"kind":"after","ruleId":"anchor"}), 2),
    ] {
        let placement = serde_json::from_value(value).unwrap();
        assert_eq!(rule_insertion_index(&placement, &order), Ok(index));
    }
    assert_eq!(
        rule_insertion_index(&NewRulePlacement::DefaultFirst, &order),
        Ok(0)
    );
    for invalid in [
        json!({"kind":"defaultFirst"}),
        json!({"kind":"before"}),
        json!({"kind":"after","rule_id":"anchor"}),
        json!({"kind":"first","ruleId":"anchor"}),
        json!({"kind":"absolute","index":3}),
    ] {
        assert!(serde_json::from_value::<NewRulePlacement>(invalid).is_err());
    }
}

#[test]
fn placement_uses_current_writer_order_and_retries_never_move_rules() {
    use crate::runtime::config::ConfigManager;
    use crate::test_support::TestDir;

    let directory = TestDir::new("rule-placement-");
    let manager = ConfigManager::new(directory.to_path_buf());
    let (rules_key, order_key) = plane_keys("route").unwrap();
    let rule = |id: &str| {
        json!({"id":id,"type":"domain","values":["example.com"],"action":"proxy","enabled":true,
               "effects":{"route":{"enabled":true,"action":"proxy"}}})
    };
    let incoming = rule("new");
    let apply = |rule: Value, placement: Option<&NewRulePlacement>| {
        manager
            .update(|cfg| apply_rule_insertion(cfg, rules_key, order_key, "new", rule, placement))
            .unwrap()
    };
    let arrange = |members: &[&str], order: &[&str]| {
        manager
            .update(|cfg| {
                write_plane_rules(cfg, rules_key, members.iter().map(|id| rule(id)).collect());
                write_plane_order(cfg, order_key, want(order));
                Decision::Write(())
            })
            .unwrap();
    };
    let before = NewRulePlacement::Before {
        rule_id: "anchor".to_owned(),
    };
    arrange(&["a", "anchor", "b"], &["a", "anchor", "b"]);
    // Another writer changes the user's observed order before the add takes its lock.
    arrange(&["a", "anchor", "b"], &["b", "a", "anchor"]);
    let (result, saved) = apply(incoming.clone(), Some(&before));
    assert_eq!(result, Ok(()));
    assert_eq!(
        saved.unwrap()[order_key],
        json!(["b", "a", "new", "anchor"])
    );
    for (members, order) in [
        (
            &["a", "anchor", "b", "new"][..],
            &["new", "b", "anchor", "a"][..],
        ),
        (&["a", "b", "new"][..], &["new", "b", "a"][..]),
    ] {
        arrange(members, order);
        assert_eq!(apply(incoming.clone(), Some(&before)), (Ok(()), None));
    }
    let mut different = incoming.clone();
    different["enabled"] = json!(false);
    assert!(matches!(
        apply(different, Some(&before)),
        (Err((_, ERR_RULE_CONFLICT)), None)
    ));
    arrange(&["a", "b"], &["b", "a"]);
    assert!(matches!(
        apply(incoming.clone(), Some(&before)),
        (Err((_, ERR_RULE_CONFLICT)), None)
    ));
    let (result, saved) = apply(incoming, None);
    assert_eq!(result, Ok(()));
    assert_eq!(saved.unwrap()[order_key], json!(["b", "a", "new"]));
}

#[test]
fn revising_staged_dns_rule_checks_revision_and_leaves_saved_config_unwritten() {
    use crate::runtime::config::{ConfigManager, StagedRoutingScope, StagedSettingsError};
    use crate::test_support::TestDir;

    let directory = TestDir::new("staged-dns-rule-");
    let config = ConfigManager::new(directory.to_path_buf());
    let saved = config.current().unwrap();
    let revision = config.saved_revision();
    let (collection, order) = plane_keys("dns").unwrap();
    assert_eq!(saved[collection], json!([]));
    assert_eq!(saved[order], json!([]));
    let incoming = json!({
        "id": "staged-dns", "remarks": "Pending", "type": "domain",
        "values": ["example.com"], "action": "proxy", "enabled": true,
        "effects": {"dns": {"enabled": true, "action": {"type": "followRouteDefault"}}}
    });
    assert!(validate_rule_payload(&incoming, "dns").is_ok());
    assert!(validate_rule_plane(&incoming, "dns").is_ok());
    let (result, prepared) = config
        .prepare_config_edit(|candidate| {
            apply_rule_insertion(candidate, collection, order, "staged-dns", incoming, None)
        })
        .unwrap();
    assert_eq!(result, Ok(()));
    let prepared = prepared.unwrap();
    assert_eq!(prepared.previous, saved);
    assert_eq!(prepared.candidate[order], json!(["staged-dns"]));
    let config_path = directory.join("config.json");
    let disk_before = std::fs::read(&config_path).ok();
    let scope = StagedRoutingScope::DnsRules;
    let draft = config
        .accept_routing_settings_edit(
            &prepared,
            Some(0),
            scope,
            crate::runtime::config::RoutingPlacement::Prepared,
            |_, effective, checks| {
                checks.rules == [&prepared.candidate[collection][0]]
                    && effective == &prepared.candidate
                    && polaris_store::validate::validate_for_save(effective).is_ok()
            },
            || true,
        )
        .unwrap();
    let mut revised = prepared.candidate[collection][0].clone();
    revised["remarks"] = "Revised".into();
    assert_eq!(
        config.revise_staged_rule(
            (&saved, revision),
            0,
            scope,
            &revised,
            |_, _, _| true,
            || true
        ),
        Err(StagedSettingsError::Conflict)
    );
    assert_eq!(
        config.revise_staged_rule(
            (&saved, revision),
            draft.revision,
            scope,
            &revised,
            |_, _, _| false,
            || true
        ),
        Err(StagedSettingsError::Conflict)
    );
    assert_eq!(
        config.staged_settings_snapshot().unwrap().revision,
        draft.revision
    );
    let updated = config
        .revise_staged_rule(
            (&saved, revision),
            draft.revision,
            scope,
            &revised,
            |_, effective, checks| {
                effective[collection][0] == revised
                    && checks.rules == [&revised]
                    && polaris_store::validate::validate_for_save(effective).is_ok()
            },
            || true,
        )
        .unwrap();
    assert_eq!(updated.fields, draft.fields);
    assert_eq!(updated.revision, draft.revision + 1);
    let mut shown = config.current().unwrap();
    assert_eq!(shown, saved);
    config.overlay_staged_settings(&mut shown).unwrap();
    assert_eq!(shown[collection][0], revised);
    assert_eq!(shown[order], prepared.candidate[order]);
    assert_eq!(config.saved_revision(), revision);
    assert_eq!(std::fs::read(config_path).ok(), disk_before);
}

#[test]
fn native_rule_toggle_keeps_sibling_rules_and_rejects_a_repeated_receipt() {
    let rule = json!({
        "id": "route-one",
        "type": "domain",
        "values": ["example.test"],
        "enabled": true,
        "action": "direct",
        "effects": { "route": { "action": "direct" } }
    });
    let dns = json!({
        "id": "dns-one",
        "type": "domain",
        "values": ["example.test"],
        "enabled": true,
        "action": "proxy",
        "effects": { "dns": { "resolver": "direct", "answerMode": "real" } }
    });
    let mut config = json!({
        "trafficRules": [rule],
        "dnsRules": [dns],
        "routeRuleOrder": ["route-one"],
        "dnsRuleOrder": ["dns-one"]
    });

    toggle_rule_in_candidate(&mut config, "route", "route-one", true).unwrap();
    assert_eq!(
        config["trafficRules"][0]["effects"]["route"]["enabled"],
        false
    );
    assert_eq!(config["trafficRules"], config["customRules"]);
    assert_eq!(config["trafficRules"], config["policyRules"]);
    assert_eq!(config["dnsRules"], json!([dns]));
    assert_eq!(config["routeRuleOrder"], json!(["route-one"]));
    let after = config.clone();
    assert_eq!(
        toggle_rule_in_candidate(&mut config, "route", "route-one", true),
        Err(ERR_RULE_CONFLICT)
    );
    assert_eq!(config, after);
}
