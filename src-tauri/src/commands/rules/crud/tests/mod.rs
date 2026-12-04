use super::*;
use crate::commands::guard_scan::top_level_fn_body;
use crate::test_support::crate_code;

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

/// **接线变异锁**（测方法体 ≠ 测接线）：上面全部断言测的是 `plan_reorder` 这个纯函数。
/// 把命令壳里的 `Ok(None) => return ok_void()` 改回「照常 save + 广播」，它们**一条都不会红**
/// —— 而那正是本条 review 点名的假绿：净零序短路的收益（省一轮整核评估 + 一次全量 config 广播）
/// 全在命令壳那一行上。
///
/// 命令壳带 `State<AppRuntime>`、本仓未引 `tauri::test` → 按本仓既有源码扫描门钉调用点
/// （同 `runtime/rule_resource_scheduler::catalog_leg_cannot_short_circuit_the_resource_leg`）。
#[test]
fn command_shell_short_circuits_on_net_zero_order() {
    // 取材面 = `crud.rs` 全文的**剥注释面**里 `rules_reorder` 自己的函数体。
    //
    // 测试实体外移到 `crud/tests/` 之后，`crud.rs` 里已经不再有任何测试代码，于是「生产正文」
    // 就是全文 —— 此前那行按 `mod reorder_tests {` 切片、用来避开自指命中的写法不再需要。
    //
    // 切片器换成共用的 `top_level_fn_body`，换掉手写那份的两处放水：
    // ① `find("\n}")` 找不到时 `map_or(body.len(), ..)` **静默切到文件尾** ——
    //    守卫失去封顶却不转红，下面两条 `find` 的先后就由别的函数替 `rules_reorder` 作证；
    // ② 锚点缩进不校验（拿它切 `impl` 方法会一路切到整个 impl 块结束）。
    //
    // 取材再过 `crate_code`（剥注释、保留字符串字面量）：本条三条针全是**正面** `find` /
    // `contains`，把 `Ok(None) => return Decision::Skip(Ok(()))` 整行注释掉，注释里那份副本
    // 照样喂饱它们，而净零短路已经没了。
    let body = top_level_fn_body(
        &crate_code("commands/rules/crud.rs"),
        "pub fn rules_reorder(",
    );
    let body = body.as_str();
    let short = body
        .find("Ok(None) => return Decision::Skip(Ok(()))")
        .expect("净零序必须在原子事务闭包中返回 Skip");
    let write = body
        .find("Decision::Write(Ok(()))")
        .expect("真实重排仍须提交事务");
    assert!(short < write, "净零短路必须排在 Write 之前");
    assert!(
        body.contains("Ok((Ok(()), None)) => ok_void()"),
        "Skip 腿必须直接成功且不广播"
    );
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

/// 接线守卫：add / update 两条写入腿都在**配置事务闭包内**判场景引用，并以 `RULE_INVALID` 回报。
/// 牙：从任一腿删掉调用 → 对应断言转红。
#[test]
fn rule_writes_check_network_profile_ref_inside_the_transaction() {
    let src = crate_code("commands/rules/crud.rs");
    for head in ["pub async fn rules_add(", "pub async fn rules_update("] {
        let body = top_level_fn_body(&src, head);
        let tx = body
            .find("state.config().update(|cfg|")
            .unwrap_or_else(|| panic!("{head} 必须走配置事务"));
        let check = body
            .find("network_profile_ref_error(cfg,")
            .unwrap_or_else(|| panic!("{head} 漏了网络场景引用校验"));
        assert!(tx < check, "{head}：校验必须在事务闭包内（与写入同一把锁）");
        assert!(
            body.contains("ERR_RULE_INVALID"),
            "{head} 必须以 RULE_INVALID 回报"
        );
    }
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

/// Parse only the bounded writer closure, on a surface with strings/comments
/// masked before whitespace removal. Formatting cannot change this predicate.
fn guarded_mutation_is_inside_writer(body: &str, mutation: &str) -> bool {
    fn closing_brace(code: &str, open: usize) -> Option<usize> {
        let mut depth = 0usize;
        for (offset, byte) in code.as_bytes()[open..].iter().copied().enumerate() {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 {
                        return Some(open + offset);
                    }
                }
                _ => {}
            }
        }
        None
    }
    let surface = polaris_source_probe::mask_comments_and_strings(body);
    let compact: String = surface.chars().filter(|c| !c.is_whitespace()).collect();
    let compact = compact.replace(",)", ")");
    let writer = "state.config().update(|cfg|{";
    if compact.matches(writer).count() != 1 {
        return false;
    }
    let open = compact.find(writer).unwrap() + writer.len() - 1;
    let Some(close) = closing_brace(&compact, open) else {
        return false;
    };
    let closure = &compact[open + 1..close];
    let guard = "if!expected_rule_matches(&rules[idx],expected_rule.as_ref(),require_expected.unwrap_or(false)){";
    if compact.matches(guard).count() != 1 || closure.matches(guard).count() != 1 {
        return false;
    }
    let guard_open = closure.find(guard).unwrap() + guard.len() - 1;
    let Some(guard_close) = closing_brace(closure, guard_open) else {
        return false;
    };
    let failure = &closure[guard_open + 1..guard_close];
    let mutation: String = mutation.chars().filter(|c| !c.is_whitespace()).collect();
    compact.matches(mutation.as_str()).count() == 1
        && closure.matches(mutation.as_str()).count() == 1
        && guard_close < closure.find(mutation.as_str()).unwrap()
        && failure.starts_with("returnDecision::Skip(Err(")
        && failure.ends_with(';')
        && failure.matches(';').count() == 1
}

#[test]
fn guarded_comparison_is_inside_both_writer_transactions_before_mutation() {
    let source = crate_code("commands/rules/crud.rs");
    for (signature, mutation) in [
        ("pub async fn rules_update(", "rules[idx] = rule"),
        ("pub fn rules_delete(", "rules.remove(idx)"),
    ] {
        let body = top_level_fn_body(&source, signature);
        assert!(
            guarded_mutation_is_inside_writer(&body, mutation),
            "{signature}"
        );
    }
}

#[test]
fn guarded_writer_source_accepts_multiline_and_rejects_comparison_outside_or_after_mutation() {
    let guard = r#"if !expected_rule_matches(
            &rules[idx],
            expected_rule.as_ref(),
            require_expected.unwrap_or(false),
        ) {
            return Decision::Skip(Err("Rule changed; reopen and retry".to_string()));
        }"#;
    for (name, mutation) in [
        ("rules_update", "rules[idx] = rule;"),
        ("rules_delete", "rules.remove(idx);"),
    ] {
        let source = |outside: &str, inside: &str| {
            format!(
            "pub fn {name}() {{\n    {outside}\n    state.config().update(|cfg| {{\n        {inside}\n    }})\n}}\n"
        )
        };
        let probe = |source: &str| {
            let body = top_level_fn_body(source, &format!("pub fn {name}("));
            guarded_mutation_is_inside_writer(&body, mutation.trim_end_matches(';'))
        };
        let valid = source("", &format!("{guard}\n{mutation}"));
        assert!(probe(&valid), "multiline {name} positive control");
        assert!(
            !probe(&source(guard, mutation)),
            "comparison moved outside writer"
        );
        assert!(
            !probe(&source("", &format!("{mutation}\n{guard}"))),
            "comparison moved after mutation"
        );
        for (old, replacement) in [
            ("&rules[idx]", "&rules[0]"),
            ("expected_rule.as_ref()", "None"),
            ("require_expected.unwrap_or(false)", "true"),
            ("return Decision::Skip(Err", "record(Err"),
        ] {
            assert!(
                !probe(&valid.replace(old, replacement)),
                "lost guard contract: {old}"
            );
        }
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
fn add_identity_admission_and_reorder_validation_are_inside_writer_transaction() {
    let src = crate_code("commands/rules/crud.rs");
    let add = top_level_fn_body(&src, "pub async fn rules_add(");
    assert!(
        add.find("state.config().update(|cfg|").unwrap()
            < add.find("admit_rule_add(&rules, &new_rule)").unwrap()
    );
    assert!(
        add.find("admit_rule_add(&rules, &new_rule)").unwrap()
            < add.find("rules.push(new_rule)").unwrap()
    );
    assert!(add.contains("ERR_RULE_CONFLICT"));
    let reorder = top_level_fn_body(&src, "pub fn rules_reorder(");
    assert!(
        reorder.find("validate_rule_ids(&rules)").unwrap() < reorder.find("let by_id:").unwrap()
    );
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
fn syntax_admission_is_before_write_and_entity_check_is_after_await() {
    let src = crate_code("commands/rules/crud.rs");
    for head in ["pub async fn rules_add(", "pub async fn rules_update("] {
        let body = top_level_fn_body(&src, head);
        assert!(
            body.find("admit_patterns(").unwrap()
                < body.rfind("state.config().update(|cfg|").unwrap()
        );
    }
    let body = top_level_fn_body(&src, "pub async fn rules_update(");
    assert!(body.find(".await").unwrap() < body.find("rules[idx] != observed").unwrap());
    assert!(body.contains("!old_patterns.contains(p)"));
}

#[test]
fn delete_preserves_expected_fence_without_update_only_observed_binding() {
    let src = crate_code("commands/rules/crud.rs");
    let body = top_level_fn_body(&src, "pub fn rules_delete(");
    assert!(!body.contains("observed"));
    assert!(!body.contains("Decision::Skip(Err(("));
    assert!(body.contains("expected_rule_matches("));
    let update = top_level_fn_body(&src, "pub async fn rules_update(");
    assert!(update.contains("rules[idx] != observed"));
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
fn add_retry_preflight_skips_checker_but_final_admission_is_repeated() {
    let src = crate_code("commands/rules/crud.rs");
    let add = top_level_fn_body(&src, "pub async fn rules_add(");
    let checker = add.find("admit_patterns(").unwrap();
    let preflight = &add[..checker];
    assert!(preflight.contains("state.config().update(|cfg|"));
    assert!(preflight.contains("Decision::Skip(admit_rule_add(&rules, &new_rule))"));
    assert!(!preflight.contains("Decision::Write"));
    assert!(preflight.contains("Ok((Ok(false), None)) => return ApiResponse::ok(new_rule)"));
    assert!(preflight.contains(
        "Ok((Err(msg), None)) => return ApiResponse::err_with_code(msg, ERR_RULE_CONFLICT)"
    ));
    let final_admission = &add[checker..];
    assert!(
        final_admission.find(".await").unwrap()
            < final_admission.find("state.config().update(|cfg|").unwrap()
    );
    assert!(
        final_admission
            .find("admit_rule_add(&rules, &new_rule)")
            .unwrap()
            < final_admission.find("rules.push(new_rule)").unwrap()
    );
    assert_eq!(add.matches("admit_rule_add(&rules, &new_rule)").count(), 2);
}
