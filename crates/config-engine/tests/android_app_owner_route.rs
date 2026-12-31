//! Android 按应用「指定节点 / 阻断」—— route 层 `package_name` 腿的回归面（2026-09-25 A5）。
//!
//! # 守的是什么
//!
//! 此前 Android 上应用策略只有「直连」一档按应用身份生效（tun `exclude_package`），「指定节点 /
//! 阻断」只剩 geosite/geoip 那条域名腿，且 route 里还发着 Android 上无意义的 `process_name` 应用规则。
//! 本批让应用规则的身份键随平台走（`builder::route::app_owner_leg`）：
//!
//! | 平台 | proxy / follow | block | direct |
//! |---|---|---|---|
//! | Android | `package_name` → `rule-sel-app-<id>` | `package_name` → `reject`(`no_drop`) | **不进 route**，由 tun `exclude_package` 兑现 |
//! | iOS PacketTunnel | 仅域名 / IP | 仅域名 / IP | 仅域名 / IP |
//! | 桌面 / Other | TUN 下发 `process_name`，其他接管方式仅域名 / IP | 同左 | 同左 |
//!
//! # 判据形态
//!
//! - 输入逐字取自**跨语言契约夹具** `fixtures/mobile-app-policy-writes.json`（UI 端
//!   `app-policy-write.test.ts` 读同一份）：缝的两侧被同一批对象夹住。
//! - 期望值**手写字面量**（包名、出站 tag、action），不从实现读、不从夹具的「期望」格读。
//! - 正面（Android 上 `package_name` 规则逐字在场）+ 反面（Android 零 `process_name` 应用规则、
//!   direct 不重复；桌面零 `package_name`）+ 正对照（桌面 `process_name` 规则在场，证明读的表不空）。

mod support;

use std::collections::BTreeMap;

use polaris_config_engine::builder::{generate_sing_box_config, Platform};
use polaris_config_engine::user_config::app_config::UserConfig;
use polaris_config_engine::user_config::proxy_mode::ProxyModeType;
use serde_json::{json, Value};
use support::kernel_gate::outbound_deps_for;

/// 内置 telegram 预设的 Android 包名（`app_rules_preset_data.rs` telegram 行）——手写，不从夹具读。
const TG_PACKAGE: &str = "org.telegram.messenger";
/// 内置 telegram 预设的桌面进程名之一（同一行）。
const TG_PROCESS: &str = "Telegram";
const TG_SELECTOR: &str = "rule-sel-app-telegram";

fn fixture() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fixtures/mobile-app-policy-writes.json"
    );
    let raw = std::fs::read_to_string(path).expect("读 mobile-app-policy-writes.json");
    serde_json::from_str(&raw).expect("解析 mobile-app-policy-writes.json")
}

fn pick_rule(fx: &Value, pick: &str) -> Value {
    fx["picks"]
        .as_array()
        .expect("picks")
        .iter()
        .find(|p| p["pick"] == pick)
        .unwrap_or_else(|| panic!("夹具缺 {pick} 那一档"))["rule"]
        .clone()
}

/// baseConfig + 两个节点（夹具 baseConfig 零节点；proxy 档的 `targetServerId` 指 `srv-hk-01`，
/// 缺席会被引用修剪链剪掉，量的就不是「指定节点」了）。
fn config_for(fx: &Value, rules: Vec<Value>, block_quic: bool) -> UserConfig {
    let mut v = fx["baseConfig"].clone();
    v["servers"] = json!([
        {"id": "srv-a", "name": "A", "protocol": "vless", "address": "198.51.100.1", "port": 443, "uuid": "uuid-a"},
        {"id": "srv-hk-01", "name": "HK", "protocol": "vless", "address": "203.0.113.7", "port": 443, "uuid": "uuid-hk"}
    ]);
    v["selectedServerId"] = json!("srv-a");
    v["appRules"] = Value::Array(rules);
    if block_quic {
        v["blockQuic"] = json!(true);
    }
    serde_json::from_value(v).expect("config 反序列化")
}

fn generate(cfg: &UserConfig, platform: &str) -> Value {
    let cfg = generate_sing_box_config(cfg, &BTreeMap::new(), &outbound_deps_for(platform))
        .unwrap_or_else(|e| panic!("[{platform}] 生成失败: {e}"));
    serde_json::to_value(cfg).expect("序列化")
}

fn rules(out: &Value) -> &Vec<Value> {
    out["route"]["rules"].as_array().expect("route.rules")
}

fn str_list(v: &Value) -> Vec<String> {
    match v {
        Value::Array(a) => a
            .iter()
            .filter_map(|x| x.as_str().map(str::to_owned))
            .collect(),
        Value::String(s) => vec![s.clone()],
        _ => vec![],
    }
}

/// 递归：规则树里（含 logical 子规则）有没有任何一处带 `key` 且值含 `needle`。
fn any_rule_has(rules: &[Value], key: &str, needle: &str) -> bool {
    rules.iter().any(|r| {
        str_list(&r[key]).iter().any(|s| s == needle)
            || r["rules"]
                .as_array()
                .is_some_and(|sub| any_rule_has(sub, key, needle))
    })
}

/// 规则树里一共有几个 `package_name` 键（任何值）。
fn package_name_keys(rules: &[Value]) -> usize {
    rules
        .iter()
        .map(|r| {
            usize::from(r.get("package_name").is_some())
                + r["rules"]
                    .as_array()
                    .map_or(0, |sub| package_name_keys(sub))
        })
        .sum()
}

/// 顶层 `package_name == [TG_PACKAGE]` 且非 udp443 配对的那条（配对规则带 `network`）。
fn tg_package_rules(out: &Value) -> Vec<&Value> {
    rules(out)
        .iter()
        .filter(|r| str_list(&r["package_name"]) == [TG_PACKAGE] && r.get("network").is_none())
        .collect()
}

fn tun_exclude_package(out: &Value) -> Vec<String> {
    out["inbounds"]
        .as_array()
        .expect("inbounds")
        .iter()
        .find(|i| i["tag"] == "tun-in")
        .map(|t| str_list(&t["exclude_package"]))
        .unwrap_or_default()
}

/// 期望的 package_name 规则：(action, outbound, no_drop)。
type WantRule = (&'static str, Option<&'static str>, Option<bool>);

/// **本批主判据**：UI 写出来的四档，喂 Android 生成后 route 层逐档的形态。
#[test]
fn android_mobile_picks_emit_package_name_for_proxy_and_block_only() {
    let fx = fixture();
    assert_eq!(
        fx["expectedPackage"], TG_PACKAGE,
        "夹具换了应用 —— 本文件的字面量要跟"
    );

    // (pick, 期望 action, 期望 outbound, 期望 no_drop)；None 行 = 不该有 package_name 规则。
    let table: [(&str, Option<WantRule>); 4] = [
        ("follow", Some(("route", Some(TG_SELECTOR), None))),
        ("proxy", Some(("route", Some(TG_SELECTOR), None))),
        ("block", Some(("reject", None, Some(true)))),
        ("direct", None),
    ];
    let mut emitted = 0usize;
    for (pick, want) in table {
        let out = generate(
            &config_for(&fx, vec![pick_rule(&fx, pick)], false),
            "android",
        );
        let hits = tg_package_rules(&out);
        let ctx = format!("[android/{pick}]");

        // Android 只提供 UID 和包名。任何桌面进程条件都会让 DNS 回退无法判定出口。
        assert!(
            rules(&out).iter().all(|r| r.get("process_name").is_none()),
            "{ctx} Android 上仍发了 process_name 规则"
        );
        // 域名 / IP 腿不受本批影响，恒在（正对照：读的这张表不是空的）。
        assert!(
            any_rule_has(rules(&out), "rule_set", "geosite-telegram"),
            "{ctx} geosite 腿不见了 —— 夹具前提塌了"
        );

        match want {
            Some((action, outbound, no_drop)) => {
                emitted += 1;
                assert_eq!(hits.len(), 1, "{ctx} package_name 规则应恰一条：{hits:?}");
                let r = hits[0];
                assert_eq!(r["action"].as_str(), Some(action), "{ctx} action");
                assert_eq!(r["outbound"].as_str(), outbound, "{ctx} outbound");
                assert_eq!(r["no_drop"].as_bool(), no_drop, "{ctx} no_drop");
                // 指定节点 / 阻断都**不**把包排出隧道（排出去 = 直连出网，方向相反）。
                assert!(
                    tun_exclude_package(&out).is_empty(),
                    "{ctx} 非 direct 档进了 exclude_package"
                );
            }
            None => {
                // direct：系统边界那一层在，route 那一层不在 —— 同一档只有一份真值。
                assert_eq!(
                    tun_exclude_package(&out),
                    [TG_PACKAGE],
                    "{ctx} exclude_package"
                );
                assert_eq!(
                    package_name_keys(rules(&out)),
                    0,
                    "{ctx} direct 档不该在 route 里重复发 package_name"
                );
            }
        }
    }
    assert_eq!(emitted, 3, "三档该发 package_name 的档数塌了");
}

/// blockQuic 下「指定节点」要配一条同 matcher 的 udp443 reject（与桌面 process_name 腿同形）。
#[test]
fn android_proxy_pick_pairs_udp443_reject_on_package_name() {
    let fx = fixture();
    let out = generate(
        &config_for(&fx, vec![pick_rule(&fx, "proxy")], true),
        "android",
    );
    let rs = rules(&out);
    let route_idx = rs
        .iter()
        .position(|r| str_list(&r["package_name"]) == [TG_PACKAGE] && r["action"] == "route")
        .expect("proxy 档 package_name 规则缺席");
    let pair = &rs[route_idx - 1];
    assert_eq!(
        str_list(&pair["package_name"]),
        [TG_PACKAGE],
        "配对规则 matcher 不是包名：{pair}"
    );
    assert_eq!(pair["action"], "reject");
    assert_eq!(str_list(&pair["network"]), ["udp"]);

    for (pick, expected) in [("proxy", 2), ("follow", 1)] {
        let mut cfg = config_for(&fx, vec![pick_rule(&fx, pick)], true);
        cfg.selected_server_id = Some("__direct__".into());
        let direct = generate(&cfg, "android");
        let matching: Vec<_> = rules(&direct)
            .iter()
            .filter(|rule| str_list(&rule["package_name"]) == [TG_PACKAGE])
            .collect();
        assert_eq!(matching.len(), expected);
        assert_eq!(matching.last().unwrap()["action"], "route");
        if pick == "proxy" {
            assert_eq!(matching[0], pair);
        }
    }

    // 反面：阻断档不配对（它自己就是 reject）。
    let out = generate(
        &config_for(&fx, vec![pick_rule(&fx, "block")], true),
        "android",
    );
    assert_eq!(
        rules(&out)
            .iter()
            .filter(|r| str_list(&r["package_name"]) == [TG_PACKAGE])
            .count(),
        1,
        "阻断档不该配 udp443 reject"
    );
}

#[test]
fn unavailable_owner_conditions_preserve_match_scope() {
    use polaris_config_engine::builder::custom_rule_files::build_custom_rule_files;
    use polaris_config_engine::user_config::rules::{
        project_process_conditions, retain_supported_process_conditions,
    };
    let mut cfg = config_for(&fixture(), vec![], false);
    cfg.bypass_processes = Some(vec!["legacy-owner".into()]);
    for (id, ty, values, mode) in [
        ("all", "processName", json!(["imported-owner"]), "and"),
        (
            "either",
            "processPath",
            json!(["/opt/imported-owner", "C:worker.exe"]),
            "or",
        ),
        ("only", "processName", json!(["imported-owner"]), "or"),
        (
            "alias",
            "processPath",
            json!([
                "/opt/imported-owner",
                "C:worker.exe",
                " org.example.legacy "
            ]),
            "and",
        ),
    ] {
        let owner = json!({"type":ty,"values":values});
        let domain = format!("{id}.example");
        let mut conditions = vec![owner];
        if id != "only" {
            conditions.push(json!({"type":"domain","values":[domain]}));
            conditions.push(json!({"type":"ipCidr","values":["203.0.113.244/32"]}));
        }
        cfg.custom_rules.push(
            serde_json::from_value(json!({
                "id":id, "type":ty,"values":values,"conditions":conditions,
                "combineMode":mode,"action":"block","enabled":true,"bypassFakeIP":true
            }))
            .unwrap(),
        );
    }
    let invalid_dns = json!({
        "id":"dns-only", "type":"processName", "values":["imported-owner"],
        "conditions":[{"type":"processName","values":["imported-owner"]},
            {"type":"domain","values":["invalid-dns.example"]}],
        "action":"direct", "enabled":true,
        "effects":{"dns":{"resolver":"direct","answerMode":"real"}}
    });
    let mut valid_dns = invalid_dns.clone();
    valid_dns["id"] = json!("valid-dns");
    valid_dns["type"] = json!("domain");
    valid_dns["values"] = json!(["valid-dns.example"]);
    valid_dns.as_object_mut().unwrap().remove("conditions");
    cfg.dns_rules = Some(vec![
        serde_json::from_value(invalid_dns).unwrap(),
        serde_json::from_value(valid_dns).unwrap(),
    ]);
    let mut valid_alias = cfg.custom_rules[3].clone();
    valid_alias.values.drain(..2);
    valid_alias.conditions.as_mut().unwrap()[0]
        .values
        .drain(..2);
    let original_alias = valid_alias.clone();
    assert!(retain_supported_process_conditions(&mut valid_alias, true));
    assert_eq!(valid_alias, original_alias);

    let saved = cfg.clone();
    use ProxyModeType::{Manual, SystemProxy, Tun};
    for (platform, name, mode) in [
        (Platform::Ios, "ios", Tun),
        (Platform::Android, "android", Tun),
        (Platform::Mac, "darwin", SystemProxy),
        (Platform::Mac, "darwin", Manual),
        (Platform::Win, "win32", SystemProxy),
        (Platform::Win, "win32", Manual),
        (Platform::Linux, "linux", SystemProxy),
        (Platform::Linux, "linux", Manual),
    ] {
        let mut input = cfg.clone();
        input.proxy_mode_type = mode;
        let mut equivalent = input.clone();
        equivalent.bypass_processes = None;
        equivalent
            .dns_rules
            .as_mut()
            .unwrap()
            .retain(|rule| rule.id == "valid-dns");
        equivalent
            .custom_rules
            .retain_mut(|rule| match rule.id.as_str() {
                "either" => {
                    let conditions = rule.conditions.as_mut().unwrap();
                    conditions.remove(0);
                    rule.type_field = conditions[0].type_field;
                    rule.values.clone_from(&conditions[0].values);
                    true
                }
                "alias" if platform == Platform::Android => {
                    rule.values.drain(..2);
                    rule.conditions.as_mut().unwrap()[0].values.drain(..2);
                    true
                }
                _ => false,
            });
        let out = generate(&input, name);
        let expected = generate(&equivalent, name);
        assert_eq!(out["route"], expected["route"], "{name}");
        assert_eq!(out["dns"], expected["dns"], "{name}");
        assert!(any_rule_has(
            out["dns"]["rules"].as_array().unwrap(),
            "domain",
            "valid-dns.example"
        ));
        assert!(any_rule_has(rules(&out), "domain", "either.example"));
        assert!(any_rule_has(rules(&out), "ip_cidr", "203.0.113.244/32"));
        assert_eq!(
            any_rule_has(rules(&out), "process_path", "org.example.legacy"),
            platform == Platform::Android
        );
        let files = build_custom_rule_files(&project_process_conditions(&input, platform));
        assert_eq!(files, build_custom_rule_files(&equivalent), "{name}");
    }
    assert_eq!(
        serde_json::to_value(&cfg).unwrap(),
        serde_json::to_value(saved).unwrap()
    );
    let desktop = generate(&cfg, "darwin");
    assert!(any_rule_has(
        rules(&desktop),
        "process_name",
        "legacy-owner"
    ));
    assert!(any_rule_has(
        rules(&desktop),
        "process_path",
        "/opt/imported-owner"
    ));
}

#[test]
fn android_rule_writes_accept_existing_package_aliases_as_process_paths() {
    use polaris_config_engine::user_config::rule::Rule;
    use polaris_config_engine::user_config::rule_validate::{
        validate_rule, validate_rule_for_platform,
    };

    for (path, accepted) in [
        ("org.Example.app_2", true),
        ("android", true),
        ("/usr/bin/example", true),
        ("relative/path", false),
        ("C:worker.exe", false),
        ("relative", false),
        ("org.2example", false),
        ("org..Example", false),
        ("org.example:service", false),
        ("\t org.Example.app_2 ", true),
    ] {
        let rule: Rule = serde_json::from_value(json!({
            "id":"saved-rule", "type":"processPath", "values":[path],
            "action":"block", "enabled":false
        }))
        .unwrap();
        assert_eq!(
            validate_rule_for_platform(&rule, Platform::Android).valid,
            accepted,
            "{path:?}"
        );
        assert_eq!(
            validate_rule(&rule).valid,
            path.starts_with('/'),
            "{path:?}"
        );
        assert_eq!(rule.values, [path]);
    }
}

#[test]
fn app_owner_matchers_follow_the_platform_capability() {
    let fx = fixture();
    let mut cfg = config_for(
        &fx,
        vec![
            pick_rule(&fx, "proxy"),
            json!({"appId": "netflix", "action": "block", "enabled": true}),
            json!({"appId": "deleted", "action": "proxy", "enabled": true, "targetServerId": "srv-hk-01"}),
        ],
        true,
    );
    cfg.custom_app_presets = serde_json::from_value(json!([
        {"id":"custom-process-only", "name":"Only Process", "emoji":"",
            "processNames":["standalone.exe"]},
        {"id":"custom-package-only", "name":"Only Package", "emoji":"",
            "packageNames":["org.example.standalone"]},
        {"id":"custom-geo-fallback", "name":"Package and GeoIP", "emoji":"",
            "packageNames":["org.example.withgeo"], "geoipTags":["telegram"]}
    ]))
    .unwrap();
    for id in [
        "custom-process-only",
        "custom-package-only",
        "custom-geo-fallback",
    ] {
        cfg.app_rules.push(
            serde_json::from_value(json!({"appId":id, "enabled":true, "action":"proxy"})).unwrap(),
        );
    }
    let has_selector = |out: &Value, id: &str| {
        let tag = format!("rule-sel-app-{id}");
        out["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|outbound| outbound["tag"] == tag)
    };
    let has_geo_fallback = |out: &Value| {
        rules(out).iter().any(|rule| {
            rule["outbound"] == "rule-sel-app-custom-geo-fallback"
                && str_list(&rule["rule_set"])
                    .iter()
                    .any(|tag| tag == "geoip-telegram")
        })
    };
    let mut checked = 0usize;
    for p in Platform::ALL.iter().copied() {
        // 平台 → builder 平台串。穷举 match：新增变体编译不过，逼着答题。
        let (plat, is_android) = match p {
            Platform::Mac => ("darwin", false),
            Platform::Win => ("win32", false),
            Platform::Linux => ("linux", false),
            Platform::Android => ("android", true),
            Platform::Ios => ("ios", false),
            Platform::Other => ("freebsd", false),
        };
        assert_eq!(Platform::parse(plat), p);
        let out = generate(&cfg, plat);
        let raw = serde_json::to_string(&out["route"]).unwrap();
        assert!(!has_selector(&out, "deleted"), "[{plat}] absent preset");
        assert_eq!(
            has_selector(&out, "custom-process-only"),
            !is_android && p != Platform::Ios,
            "[{plat}] process-only selector"
        );
        assert_eq!(
            has_selector(&out, "custom-package-only"),
            is_android,
            "[{plat}] package-only selector"
        );
        assert!(
            has_geo_fallback(&out),
            "[{plat}] independent GeoIP fallback"
        );
        if is_android {
            assert_eq!(
                tg_package_rules(&out).len(),
                1,
                "[{plat}] telegram package_name 规则"
            );
            assert!(
                raw.contains("com.netflix.mediaclient"),
                "[{plat}] netflix 阻断包名缺席"
            );
            assert!(
                !any_rule_has(rules(&out), "process_name", TG_PROCESS),
                "[{plat}]"
            );
            assert!(any_rule_has(
                rules(&out),
                "package_name",
                "org.example.standalone"
            ));
            let mut direct = cfg.clone();
            direct
                .app_rules
                .iter_mut()
                .find(|rule| rule.app_id == "custom-package-only")
                .unwrap()
                .action = polaris_config_engine::user_config::rule::RuleAction::Direct;
            let direct_out = generate(&direct, plat);
            assert_eq!(tun_exclude_package(&direct_out), ["org.example.standalone"]);
            assert!(!any_rule_has(
                rules(&direct_out),
                "package_name",
                "org.example.standalone"
            ));
        } else if p == Platform::Ios {
            assert!(!raw.contains("process_name") && !raw.contains("package_name"));
            assert!(any_rule_has(rules(&out), "rule_set", "geosite-telegram"));
        } else {
            assert_eq!(
                package_name_keys(rules(&out)),
                0,
                "[{plat}] 非 Android 平台发了 package_name"
            );
            assert!(
                !raw.contains("package_name"),
                "[{plat}] route 里出现 package_name 字样"
            );
            assert!(any_rule_has(rules(&out), "process_name", "standalone.exe"));

            // TUN 中应用规则**整对象**逐字等于此前的形态（手写字面量）。
            // `golden_config_snapshot` 的 appRules 用例是无进程名的自定义预设，**射程不含**
            // process_name 这条腿 ⇒ 桌面零变化的兜底在这里，不在那边。
            let tg_names = json!(["Telegram", "Telegram.exe", "Telegram Desktop"]);
            let tg: Vec<&Value> = rules(&out)
                .iter()
                .filter(|r| r["process_name"] == tg_names)
                .collect();
            assert_eq!(
                tg.len(),
                2,
                "[{plat}] telegram 应是 udp443 配对 + route 两条：{tg:?}"
            );
            assert_eq!(
                tg[1],
                &json!({"process_name": tg_names, "action": "route", "outbound": TG_SELECTOR}),
                "[{plat}] telegram 桌面应用规则形态变了"
            );
            assert_eq!(tg[0]["action"], "reject", "[{plat}] udp443 配对");
            let nf: Vec<&Value> = rules(&out)
                .iter()
                .filter(|r| r["process_name"] == json!(["Netflix", "Netflix.exe"]))
                .collect();
            assert_eq!(
                nf,
                [
                    &json!({"process_name": ["Netflix", "Netflix.exe"], "action": "reject", "no_drop": true})
                ],
                "[{plat}] netflix 桌面阻断规则形态变了"
            );
            for mode in [ProxyModeType::SystemProxy, ProxyModeType::Manual] {
                let mut input = cfg.clone();
                input.proxy_mode_type = mode;
                let out = generate(&input, plat);
                let route = serde_json::to_string(&out["route"]).unwrap();
                assert!(
                    !route.contains("\"process_name\"") && !route.contains("\"process_path\""),
                    "[{plat}/{mode:?}] process matchers are unavailable"
                );
                assert!(
                    !has_selector(&out, "custom-process-only"),
                    "[{plat}/{mode:?}]"
                );
                assert!(
                    !has_selector(&out, "custom-package-only"),
                    "[{plat}/{mode:?}]"
                );
                assert!(
                    has_geo_fallback(&out),
                    "[{plat}/{mode:?}] independent GeoIP fallback"
                );
                assert!(any_rule_has(rules(&out), "rule_set", "geosite-telegram"));
                assert!(any_rule_has(rules(&out), "rule_set", "geoip-telegram"));
            }
        }
        checked += 1;
    }
    assert_eq!(checked, Platform::ALL.len());
    assert!(checked >= 6, "平台轴塌了");
}
