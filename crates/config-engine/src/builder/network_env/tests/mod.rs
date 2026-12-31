//! 网络场景 N1 单测（spec §8.1 U2–U13；U1 = `tests/golden_config_snapshot.rs` 零 diff，U14 在
//! `user_config/network_profile/tests` 与 `app_config/tests`）。
//!
//! 统一走 `generate_sing_box_config_with_report` 的**完整生成**：断言看最终 JSON，不看中间结构，
//! 这样 builder 注入、展开、剪枝三段是一起被测的。

use super::*;
use crate::builder::custom_rule_files::{build_custom_rule_files, custom_rule_file_base};
use crate::builder::generate::{generate_sing_box_config_with_report, GenerateConfigDeps};
use crate::singbox::DnsConfig;
use serde_json::{json, Value};

fn deps(platform: &str, custom_rules_dir: &str) -> GenerateConfigDeps {
    GenerateConfigDeps {
        neighbor_dns_fallback: false,
        proxy_dns_by_route: false,
        encrypted_dns_fallback: false,
        linux_resolved_external: false,
        platform: platform.into(),
        arch: "x64".into(),
        node_dns_decoy_override: None,
        probe_direct_port: None,
        probe_proxy_port: None,
        update_in_port: None,
        subscription_update_in_port: None,
        loopback_auth: None,
        probe_pool_ports: vec![],
        lan_resolver_for_dns: None,

        has_cronet: true,
        cronet_copy_failed: false,
        has_management_api: false,
        privacy_mode: false,
        log_level: crate::user_config::LogLevel::Info,
        disable_log_file: false,
        dashboard_serve_dir: None,
        tailscale_api_port: 0,
        cache_path: "/fake/cache.db".into(),
        log_file_path: None,
        runtime_rules_dir: "/fake/runtime-rules".into(),
        rule_resources_path: "/fake/rule-resources".into(),
        custom_rules_dir: custom_rules_dir.into(),
        tailscale_state_dir_prefix: "/fake/ts".into(),
        tailnet_rules_dir: "/fake/tailnet-rules".into(),
        observed_tailnet_addresses: Default::default(),
        is_valid_srs_fn: |_| false,
        own_lan_cidrs: vec![],
        netenv_dhcp_suppressed: false,
        network_canary_port: None,
        log: |_, _| {},
        on_degraded: || {},
    }
}

/// 基础配置 + 覆盖键。无节点（`__direct__` 哨兵），schema v4。
fn config(extra: Value) -> UserConfig {
    let mut base = json!({
        "configSchemaVersion": 4,
        "servers": [],
        "selectedServerId": "__direct__",
        "proxyMode": "smart",
        "proxyModeType": "systemProxy",
    });
    for (k, v) in extra.as_object().expect("extra 必须是 object") {
        base[k] = v.clone();
    }
    serde_json::from_value(base).expect("UserConfig 反序列化")
}

fn profile(id: &str, ssids: &[&str]) -> Value {
    json!({"id": id, "name": id, "enabled": true, "match": {"ssids": ssids}})
}

fn dns_rule(id: &str, suffix: &str, profile_id: Option<&str>, action: Value) -> Value {
    let mut rule = json!({"id": id, "type": "domainSuffix", "values": [suffix],
        "action": "direct", "enabled": true,
        "effects": {"dns": {"enabled": true, "action": action,
            "resolver": "inherit", "answerMode": "real"}}});
    if let Some(p) = profile_id {
        rule["networkProfileId"] = json!(p);
    }
    rule
}

fn traffic_rule(id: &str, suffix: &str, profile_id: Option<&str>, action: &str) -> Value {
    let mut rule = json!({"id": id, "type": "domainSuffix", "values": [suffix],
        "action": action, "enabled": true,
        "effects": {"route": {"enabled": true, "action": action}}});
    if let Some(p) = profile_id {
        rule["networkProfileId"] = json!(p);
    }
    rule
}

fn domestic() -> Value {
    json!({"type": "server", "serverId": "builtin-domestic"})
}

struct Out {
    json: Value,
    pruned: Vec<PrunedEnvRule>,
}

fn generate(cfg: &UserConfig, platform: &str) -> Out {
    generate_in(cfg, platform, "/fake/custom-rules")
}

fn generate_in(cfg: &UserConfig, platform: &str, dir: &str) -> Out {
    let outcome = generate_sing_box_config_with_report(cfg, &BTreeMap::new(), &deps(platform, dir))
        .expect("生成配置");
    Out {
        json: serde_json::to_value(&outcome.config).expect("序列化"),
        pruned: outcome.pruned_env_rules,
    }
}

/// 某平面里「文本里含 needle」的顶层规则（含 logical 子规则里的匹配值）。
fn rules_mentioning<'a>(out: &'a Out, plane: &str, needle: &str) -> Vec<&'a Value> {
    out.json[plane]["rules"]
        .as_array()
        .expect("rules 数组")
        .iter()
        .filter(|r| r.to_string().contains(needle))
        .collect()
}

fn server_tags(out: &Out) -> Vec<String> {
    out.json["dns"]["servers"]
        .as_array()
        .expect("dns.servers")
        .iter()
        .map(|s| s["tag"].as_str().unwrap_or_default().to_string())
        .collect()
}

fn env_keys(rule: &Value) -> Vec<&str> {
    ["wifi_ssid"]
        .into_iter()
        .filter(|k| rule.get(*k).is_some())
        .collect()
}

// ── U3 ─────────────────────────────────────────────────────────────────────────

#[test]
fn u3_ssids_are_alternatives_inside_a_single_rule_on_each_plane() {
    let cfg = config(json!({
        "networkProfiles": [profile("np", &["Office", " office ", "Office", "office"])],
        "dnsRules": [dns_rule("r-dns", "corp.example", Some("np"), domestic())],
        "trafficRules": [traffic_rule("r-rt", "corp.example", Some("np"), "direct")],
    }));
    let out = generate(&cfg, "linux");
    for plane in ["dns", "route"] {
        let rules = rules_mentioning(&out, plane, "corp.example");
        assert_eq!(rules.len(), 1, "{rules:?}");
        assert_eq!(
            rules[0]["wifi_ssid"],
            json!([" office ", "Office", "office"])
        );
        assert!(rules[0].get("dns_server_address").is_none());
        assert!(rules[0].get("dns_search_domain").is_none());
        assert!(rules[0].get("network_type").is_none());
    }
    let mut or_rule = dns_rule("alternatives", "unused.invalid", Some("np"), domestic());
    or_rule["combineMode"] = json!("or");
    or_rule["conditions"] = json!([
        {"type":"domain", "values":["first.office.invalid"]},
        {"type":"domainRegex", "values":["^second[.]office[.]invalid$"]}
    ]);
    let cfg = config(json!({
        "networkProfiles": [profile("np", &[" Office "])],
        "dnsRules": [or_rule]
    }));
    let alternatives = generate(&cfg, "linux");
    for name in ["first.office.invalid", "^second[.]office[.]invalid$"] {
        let rules = rules_mentioning(&alternatives, "dns", name);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0]["wifi_ssid"], json!([" Office "]));
    }
    assert!(!server_tags(&out).contains(&NETENV_DNS_TAG.to_string()));
    assert!(out.pruned.is_empty());
}

// ── U7 ─────────────────────────────────────────────────────────────────────────

#[test]
fn u7_missing_or_disabled_profile_never_degrades_to_unconditional() {
    let mut disabled = profile("np-off", &["Office"]);
    disabled["enabled"] = json!(false);
    let cases = [
        ("np-missing", vec![]),
        ("np-off", vec![disabled]),
        (
            "np-legacy",
            vec![json!({"id":"np-legacy", "match":{
            "dnsServerCidrs":["10.0.0.0/8"],"searchDomains":["corp.example"]}, "probe":"dhcp"})],
        ),
        ("np-empty", vec![profile("np-empty", &[])]),
    ];
    for (profile_id, profiles) in cases {
        let cfg = config(json!({
            "networkProfiles": profiles,
            "dnsRules": [dns_rule("r-dns", "corp.example", Some(profile_id), domestic())],
            "trafficRules": [traffic_rule("r-rt", "corp.example", Some(profile_id), "direct")],
        }));
        let out = generate(&cfg, "linux");
        for plane in ["dns", "route"] {
            let leaked = rules_mentioning(&out, plane, "corp.example");
            assert!(
                leaked.is_empty(),
                "{profile_id}：{plane} 平面出现了同 matcher 的规则（退化成无条件）：{leaked:?}"
            );
        }
        for id in ["r-rt", "r-dns"] {
            assert!(
                out.pruned.contains(&PrunedEnvRule {
                    rule_id: Some(id.into()),
                    reason: PRUNE_PROFILE_REF_INVALID,
                }),
                "{profile_id}/{id}：{:?}",
                out.pruned
            );
        }
    }
}

// ── U8 ─────────────────────────────────────────────────────────────────────────

#[test]
fn u8_logical_rules_wrap_and_udp443_pairs_carry_env() {
    let logical = |id: &str, mode: &str| {
        json!({"id": id, "type": "domainSuffix", "values": [format!("{id}.example")],
            "conditions": [
                {"type": "domainSuffix", "values": [format!("{id}.example")]},
                {"type": "port", "values": ["8443"]}],
            "combineMode": mode, "networkProfileId": "np",
            "action": "proxy", "enabled": true,
            "effects": {"route": {"enabled": true, "action": "proxy"}}})
    };
    let cfg = config(json!({
        "blockQuic": true,
        "selectedServerId": "s1",
        "servers": [{"id": "s1", "name": "HK", "protocol": "vless",
            "address": "hk.example.com", "port": 443, "uuid": "u", "security": "tls"}],
        "networkProfiles": [profile("np", &["Office"])],
        "trafficRules": [
            logical("land", "and"),
            logical("lor", "or"),
            traffic_rule("plain", "plain.example", Some("np"), "proxy"),
        ],
    }));
    let out = generate(&cfg, "linux");
    let env = json!(["Office"]);
    for (id, inner_mode) in [("land", "and"), ("lor", "or")] {
        let rules = rules_mentioning(&out, "route", &format!("{id}.example"));
        assert_eq!(rules.len(), 2, "{id}：udp443 配对 + 本体：{rules:?}");
        let (pair, main) = (rules[0], rules[1]);
        assert_eq!(main["type"], "logical");
        assert_eq!(main["mode"], "and", "{id} 外层必须包 AND");
        assert_eq!(main["rules"][0]["type"], "logical");
        assert_eq!(main["rules"][0]["mode"], inner_mode, "{id} 内层保留原 mode");
        assert!(main["rules"][0].get("action").is_none(), "内层不带 action");
        assert_eq!(main["rules"][1], json!({"wifi_ssid": env}));
        assert_eq!(pair["action"], "reject");
        assert!(
            pair.to_string().contains("wifi_ssid"),
            "{id} 的 udp443 配对必须同样带环境项（否则在家也拒 QUIC）：{pair}"
        );
    }
    let plain = rules_mentioning(&out, "route", "plain.example");
    assert_eq!(plain.len(), 2, "{plain:?}");
    for rule in plain {
        assert_eq!(
            rule["wifi_ssid"], env,
            "默认规则与其 udp443 配对都带环境项：{rule}"
        );
    }

    // The same network constraints survive a switch to direct. A pinned
    // proxy still needs its UDP/443 pair, including the SSID condition.
    let mut direct = cfg;
    direct.selected_server_id = Some("__direct__".into());
    let routes = generate(&direct, "linux");
    for id in ["land", "lor", "plain"] {
        let name = format!("{id}.example");
        let before = rules_mentioning(&out, "route", &name);
        let after = rules_mentioning(&routes, "route", &name);
        assert_eq!(after, [before[1]]);
    }
    direct.traffic_rules.as_mut().unwrap()[2]
        .effects
        .as_mut()
        .unwrap()
        .route
        .as_mut()
        .unwrap()
        .target_server_id = Some("s1".into());
    let pinned = generate(&direct, "linux");
    assert_eq!(
        rules_mentioning(&pinned, "route", "plain.example"),
        rules_mentioning(&out, "route", "plain.example")
    );
    assert_eq!(
        rules_mentioning(&pinned, "route", "lor.example"),
        rules_mentioning(&routes, "route", "lor.example")
    );

    // A malformed upstream also removes the pinned child. Its selector now
    // follows the home exit again, without changing the saved rule.
    direct.servers.push(
        serde_json::from_value(json!({
            "id":"bad", "protocol":"custom", "name":"bad", "address":"bad.example", "port":443
        }))
        .unwrap(),
    );
    direct.servers[0].detour = Some("bad".into());
    let pruned = generate(&direct, "linux");
    assert_eq!(
        rules_mentioning(&pruned, "route", "plain.example"),
        rules_mentioning(&routes, "route", "plain.example")
    );
}

// ── U9 ─────────────────────────────────────────────────────────────────────────

#[test]
fn u9_externalized_rule_carries_env_on_outer_rule_set_rule_only() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dir_str = dir.path().display().to_string();
    let cfg = config(json!({
        "networkProfiles": [profile("np", &["Office"])],
        "customRules": [traffic_rule("ext1", "corp.example", Some("np"), "direct")],
    }));
    let files = build_custom_rule_files(&cfg);
    assert!(!files.is_empty(), "夹具必须走外化腿，否则本测没有射程");
    for (name, content) in &files {
        assert!(
            !content.contains("wifi_ssid"),
            "落盘的 {name} 里出现了环境键（headless rule-set decode 即拒）：{content}"
        );
        std::fs::write(dir.path().join(name), content).expect("写外化文件");
    }
    let out = generate_in(&cfg, "linux", &dir_str);
    let base = custom_rule_file_base("ext1");
    let outer: Vec<&Value> = out.json["route"]["rules"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["rule_set"] == json!([base]))
        .collect();
    assert_eq!(outer.len(), 1, "{outer:?}");
    assert_eq!(outer[0]["wifi_ssid"], json!(["Office"]));
    let inline = rules_mentioning(&out, "route", "corp.example");
    assert!(
        inline.iter().all(|r| r.get("domain_suffix").is_none()),
        "外化后域名值不得再内联进 route.rules：{inline:?}"
    );
}

// ── U10 ────────────────────────────────────────────────────────────────────────

#[test]
fn u10_group_action_env_on_every_evaluate_not_on_respond() {
    let cfg = config(json!({
        "networkProfiles": [profile("np", &["Office"])],
        "dnsServerGroups": [{"id": "g1", "name": "g1", "enabled": true, "mode": "race",
            "members": ["builtin-domestic", "builtin-remote"]}],
        "dnsRules": [dns_rule("r-g", "corp.example", Some("np"),
            json!({"type": "group", "groupId": "g1"}))],
    }));
    let out = generate(&cfg, "linux");
    let rules = out.json["dns"]["rules"].as_array().unwrap();
    let evaluates: Vec<&Value> = rules
        .iter()
        .filter(|r| r["resolver_policy"].is_null() && r["action"] == "evaluate")
        .collect();
    let responds: Vec<&Value> = rules
        .iter()
        .filter(|r| {
            r["action"] == "respond"
                && r["match_response"]
                    .as_str()
                    .is_some_and(|t| t.starts_with("dns-eval-"))
        })
        .collect();
    assert_eq!(evaluates.len(), 2, "{rules:?}");
    assert_eq!(responds.len(), 2, "{rules:?}");
    let tags: std::collections::BTreeSet<_> = evaluates
        .iter()
        .map(|e| e["tag"].as_str().unwrap())
        .collect();
    assert_eq!(tags.len(), 2);
    for e in evaluates {
        assert!(!env_keys(e).is_empty());
        assert_eq!(
            responds
                .iter()
                .filter(|r| r["match_response"] == e["tag"])
                .count(),
            1
        );
    }
    for r in responds {
        assert!(env_keys(r).is_empty(), "respond 不得带环境项：{r}");
    }
}

// ── U11 ────────────────────────────────────────────────────────────────────────

#[test]
fn u11_fakeip_action_keeps_query_type_alongside_env() {
    let cfg = config(json!({
        "networkProfiles": [profile("np", &["Office"])],
        "dnsRules": [dns_rule("r-f", "corp.example", Some("np"), json!({"type": "fakeIp"}))],
    }));
    let out = generate(&cfg, "linux");
    let rules = rules_mentioning(&out, "dns", "corp.example");
    assert_eq!(rules.len(), 1, "{rules:?}");
    assert_eq!(rules[0]["server"], "fakeip");
    assert_eq!(rules[0]["query_type"], json!(["A", "AAAA"]));
    assert_eq!(rules[0]["wifi_ssid"], json!(["Office"]));
}

// ── U12 ────────────────────────────────────────────────────────────────────────

#[test]
fn u12_post_prune_drops_whole_rules_with_bad_env_refs() {
    let cfg = config(json!({}));
    let outcome =
        generate_sing_box_config_with_report(&cfg, &BTreeMap::new(), &deps("linux", "/x"))
            .expect("生成");
    let mut sb = outcome.config;
    let env = |tag: &str| {
        Some(BTreeMap::from([(
            tag.to_string(),
            vec!["10.0.0.0/8".into()],
        )]))
    };
    let route = sb.route.as_mut().unwrap();
    let before_route = route.rules.len();
    route.rules.push(RouteRule {
        domain_suffix: Some(vec!["unsupported.test".into()]),
        dns_server_address: env("dns-remote"),
        ..Default::default()
    });
    route.rules.push(RouteRule {
        type_field: Some("logical".into()),
        mode: Some("and".into()),
        rules: Some(vec![
            RouteRule {
                domain_suffix: Some(vec!["nested.test".into()]),
                ..Default::default()
            },
            RouteRule {
                dns_search_domain: env("dns-nope"),
                ..Default::default()
            },
        ]),
        ..Default::default()
    });
    route.rules.push(RouteRule {
        domain_suffix: Some(vec!["good.test".into()]),
        dns_server_address: env(LOCAL_DNS_TAG),
        ..Default::default()
    });
    let dns: &mut DnsConfig = sb.dns.as_mut().unwrap();
    let dns_rules = dns.rules.get_or_insert_with(Vec::new);
    dns_rules.push(DnsRule {
        domain_suffix: Some(vec!["missing.test".into()]),
        dns_search_domain: env("dns-nope"),
        ..Default::default()
    });

    let pruned = prune_invalid_env_condition_refs(&mut sb);
    let reasons: Vec<&str> = pruned.iter().map(|p| p.reason).collect();
    assert_eq!(
        reasons,
        [
            PRUNE_REF_UNSUPPORTED_TYPE,
            PRUNE_REF_MISSING,
            PRUNE_REF_MISSING
        ],
        "https transport ⇒ UNSUPPORTED_TYPE；不存在的 tag（含 logical 子规则里）⇒ MISSING"
    );
    let text = serde_json::to_string(&sb).unwrap();
    for gone in ["unsupported.test", "nested.test", "missing.test"] {
        assert!(!text.contains(gone), "{gone} 所在的整条顶层规则必须剔除");
    }
    assert!(
        text.contains("good.test"),
        "合格引用（dns-local）必须保留（正向对照）"
    );
    assert_eq!(sb.route.as_ref().unwrap().rules.len(), before_route + 1);
}

/// 不挂场景的规则：无条件（老配置零变化的机制层断言；字节级由金样 U1 兜）。
#[test]
fn rule_without_profile_is_unconditional_and_emits_no_netenv() {
    let cfg = config(json!({
        "networkProfiles": [profile("np", &["Office"])],
        "dnsRules": [dns_rule("r-dns", "corp.example", None, domestic())],
    }));
    let out = generate(&cfg, "win32");
    let rules = rules_mentioning(&out, "dns", "corp.example");
    assert_eq!(rules.len(), 1);
    assert!(env_keys(rules[0]).is_empty());
    assert!(
        !server_tags(&out).contains(&NETENV_DNS_TAG.to_string()),
        "场景未被任何规则引用 ⇒ 不生成 dns-netenv"
    );
}

/// D5：DNS 规则动作引用内置「当前网络 DHCP 下发的 DNS」⇒ 生成 dns-netenv 并路由到它。
#[test]
fn builtin_netenv_dhcp_action_emits_and_targets_dns_netenv() {
    let cfg = config(json!({
        "dnsRules": [dns_rule("r-d5", "corp.example", None,
            json!({"type": "server", "serverId": BUILTIN_NETENV_DHCP_ID}))],
    }));
    let out = generate(&cfg, "win32");
    assert!(server_tags(&out).contains(&NETENV_DNS_TAG.to_string()));
    let rules = rules_mentioning(&out, "dns", "corp.example");
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0]["server"], NETENV_DNS_TAG);
}

/// A malformed saved DNS resource cannot make a Wi-Fi scene consult DNS.
#[test]
fn reserved_netenv_id_collision_never_duplicates_tag_nor_leaks_bad_ref() {
    let mut cfg = config(json!({
        "networkProfiles": [profile("np", &["Office"])],
        "dnsRules": [dns_rule("r-dns", "corp.example", Some("np"), domestic())],
    }));
    cfg.dns_servers.push(
        serde_json::from_value(json!({"id": BUILTIN_NETENV_DHCP_ID, "name": "squat",
            "type": "udp", "enabled": true, "endpoint": {"host": "10.0.0.53", "port": 53}}))
        .unwrap(),
    );
    let out = generate(&cfg, "win32");
    let netenv: Vec<&Value> = out.json["dns"]["servers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["tag"] == NETENV_DNS_TAG)
        .collect();
    assert_eq!(netenv.len(), 1, "dns-netenv 不得重复：{netenv:?}");
    assert_eq!(
        netenv[0]["type"], "udp",
        "夹具前提：保留 id 被 udp 资源占用"
    );
    assert!(
        !out.json.to_string().contains("\"dns_se"),
        "引用非 dhcp 同名 transport 的环境项漏进了最终配置（Start 会 FATAL）"
    );
    assert!(out.pruned.is_empty());
    assert_eq!(
        rules_mentioning(&out, "dns", "corp.example")[0]["wifi_ssid"],
        json!(["Office"])
    );
}

// ── N2 ─────────────────────────────────────────────────────────────────────────

fn generate_suppressed(cfg: &UserConfig, platform: &str, suppressed: bool) -> Out {
    let mut d = deps(platform, "/fake/custom-rules");
    d.netenv_dhcp_suppressed = suppressed;
    let outcome =
        generate_sing_box_config_with_report(cfg, &BTreeMap::new(), &d).expect("生成配置");
    Out {
        json: serde_json::to_value(&outcome.config).expect("序列化"),
        pruned: outcome.pruned_env_rules,
    }
}

fn netenv_action() -> Value {
    json!({"type": "server", "serverId": BUILTIN_NETENV_DHCP_ID})
}

/// N2-B：Linux 系统代理（核无特权）下 DNS 规则动作引用内置 `builtin-netenv-dhcp` ⇒ 整条剔除并报
/// `PROBE_UNAVAILABLE`，不生成 dns-netenv，也不退化到 group 里别的成员。正向对照：Linux TUN 照常生成。
#[test]
fn n2b_linux_system_proxy_builtin_netenv_action_is_pruned_not_rerouted() {
    let rules = json!([
        dns_rule("r-d5", "corp.example", None, netenv_action()),
        dns_rule(
            "r-grp",
            "grp.example",
            None,
            json!({"type": "group", "groupId": "g1"})
        ),
    ]);
    let groups = json!([{"id": "g1", "name": "g1", "enabled": true, "mode": "race",
        "members": [BUILTIN_NETENV_DHCP_ID, "builtin-domestic"]}]);
    let cfg = config(json!({"dnsRules": rules, "dnsServerGroups": groups}));
    let out = generate(&cfg, "linux");
    assert!(!server_tags(&out).contains(&NETENV_DNS_TAG.to_string()));
    assert!(rules_mentioning(&out, "dns", "corp.example").is_empty());
    assert!(
        rules_mentioning(&out, "dns", "grp.example").is_empty(),
        "group 含内置解析器时不得退化成只剩其它成员"
    );
    assert_eq!(
        out.pruned,
        [
            PrunedEnvRule {
                rule_id: Some("r-d5".into()),
                reason: PRUNE_PROBE_UNAVAILABLE,
            },
            PrunedEnvRule {
                rule_id: Some("r-grp".into()),
                reason: PRUNE_PROBE_UNAVAILABLE,
            },
        ]
    );

    let mut tun = cfg.clone();
    tun.proxy_mode_type = crate::user_config::ProxyModeType::Tun;
    let out = generate(&tun, "linux");
    assert!(server_tags(&out).contains(&NETENV_DNS_TAG.to_string()));
    assert_eq!(
        rules_mentioning(&out, "dns", "corp.example")[0]["server"],
        NETENV_DNS_TAG
    );
    assert!(out.pruned.is_empty(), "{:?}", out.pruned);
}

/// followRouteDefault 解出的默认解析器是内置 `builtin-netenv-dhcp` 时同样算「用到」：生成 dns-netenv
/// 并路由到它（此前只看显式 server/group/hostsFirst，默认腿漏了 ⇒ 不生成 transport ⇒ 规则静默丢失）。
#[test]
fn n2b_follow_route_default_to_builtin_netenv_counts_as_use() {
    let cfg = config(json!({
        "dnsDefaults": {"directServerId": BUILTIN_NETENV_DHCP_ID,
            "proxyServerId": "builtin-remote"},
        "dnsRules": [dns_rule("r-f", "corp.example", None,
            json!({"type": "followRouteDefault"}))],
    }));
    let out = generate(&cfg, "win32");
    assert!(server_tags(&out).contains(&NETENV_DNS_TAG.to_string()));
    assert_eq!(
        rules_mentioning(&out, "dns", "corp.example")[0]["server"],
        NETENV_DNS_TAG
    );
    let out = generate(&cfg, "linux");
    assert_eq!(
        out.pruned,
        [PrunedEnvRule {
            rule_id: Some("r-f".into()),
            reason: PRUNE_PROBE_UNAVAILABLE,
        }]
    );
}

/// The explicit DHCP DNS action is independent of Wi-Fi scene matching.
#[test]
fn r4_suppressed_dhcp_prunes_netenv_users_and_keeps_system_rules() {
    let cfg = config(json!({
        "networkProfiles": [
            profile("np-wifi", &["Office"]),
        ],
        "dnsRules": [
            dns_rule("r-wifi", "corp.example", Some("np-wifi"), domestic()),
            dns_rule("r-d5", "d5.example", None, netenv_action()),
        ],
    }));
    let out = generate_suppressed(&cfg, "win32", true);
    assert!(!server_tags(&out).contains(&NETENV_DNS_TAG.to_string()));
    assert_eq!(rules_mentioning(&out, "dns", "corp.example").len(), 1);
    assert!(rules_mentioning(&out, "dns", "d5.example").is_empty());
    assert_eq!(
        out.pruned,
        vec![PrunedEnvRule {
            rule_id: Some("r-d5".into()),
            reason: PRUNE_DHCP_MONITOR_MISSING,
        }]
    );

    let out = generate_suppressed(&cfg, "win32", false);
    assert!(server_tags(&out).contains(&NETENV_DNS_TAG.to_string()));
    assert!(out.pruned.is_empty(), "{:?}", out.pruned);
}

/// IPC `reason` 的全部取值（camelCase，N3 按名映射文案）。牙：改任一变体名 / 去掉 rename_all → 转红。
#[test]
fn n2_probe_reason_wire_names_are_camel_case() {
    let cfg =
        config(json!({"networkProfiles": [profile("office", &["Office"]), profile("empty", &[])]}));
    let sources = cfg
        .network_profiles
        .iter()
        .map(resolved_probe)
        .collect::<Vec<_>>();
    assert_eq!(
        serde_json::to_value(sources).unwrap(),
        json!([
            {"profileId":"office","probeSource":"wifi","available":true,"reason":null,"matched":null},
            {"profileId":"empty","probeSource":"wifi","available":false,"reason":"profileInvalid","matched":null}
        ])
    );
    for permission in [None, Some(false), Some(true)] {
        let mut source = resolved_probe(&cfg.network_profiles[0]);
        source.matched = Some(true);
        source.set_wifi_permission(permission);
        let wire = serde_json::to_value(source).unwrap();
        assert_eq!(
            wire["matched"],
            json!((permission == Some(true)).then_some(true))
        );
        assert_eq!(
            wire.get("wifiPermissionGranted"),
            permission.map(Value::Bool).as_ref()
        );
    }
}

/// 内置解析器可用性查询与生成侧 B 同判据：不可用 ⇔ 引用它的 DNS 规则被 `dns_action_skip` 剔除；
/// JSON 形状即 IPC 契约（reason camelCase / null）。牙：让查询不看 `dhcp_unavailable`（恒可用）→ 转红。
#[test]
fn n2_builtin_dhcp_status_matches_generation_side_b() {
    let cfg = config(json!({
        "dnsRules": [dns_rule("r-d5", "corp.example", None, netenv_action())],
    }));
    let rule = cfg.ordered_dns_rules()[0].clone();
    let cases = [
        (
            Platform::Linux,
            false,
            false,
            json!({"available": false, "reason": "dhcpNeedsPrivilege"}),
        ),
        (
            Platform::Linux,
            true,
            false,
            json!({"available": true, "reason": null}),
        ),
        (
            Platform::Linux,
            true,
            true,
            json!({"available": false, "reason": "dhcpMonitorMissing"}),
        ),
        (
            Platform::Win,
            false,
            false,
            json!({"available": true, "reason": null}),
        ),
        (
            Platform::Mac,
            false,
            false,
            json!({"available": true, "reason": null}),
        ),
        // Android / iOS：核是应用沙箱里的 libbox，`VpnService` / NE 的 tun fd 不附带任何 capability ⇒
        // **TUN 与否都不可用**（与 Linux 桌面「TUN 腿由 helper 提权」不是一回事，`dhcp_privileged` 头注）。
        // 移动端 UI 把 DHCP 那一档置灰、DNS 动作里的内置 DHCP 解析器置灰，都读这一个结果。
        (
            Platform::Android,
            true,
            false,
            json!({"available": false, "reason": "dhcpNeedsPrivilege"}),
        ),
        (
            Platform::Android,
            false,
            false,
            json!({"available": false, "reason": "dhcpNeedsPrivilege"}),
        ),
        (
            Platform::Ios,
            true,
            false,
            json!({"available": false, "reason": "dhcpNeedsPrivilege"}),
        ),
    ];
    for (platform, tun, suppressed, want) in cases {
        let facts = ProbeFacts {
            platform,
            tun,
            dhcp_suppressed: suppressed,
        };
        let status = builtin_dhcp_status(&facts);
        assert_eq!(serde_json::to_value(status).unwrap(), want, "{facts:?}");
        let skipped = NetworkEnv::new(&[], &facts).dns_action_skip(&rule, &cfg);
        assert_eq!(
            skipped.is_some(),
            !status.available,
            "查询与生成侧 B 必须同判据：{facts:?}"
        );
    }
}

// ── N4 canary 探针（spec §6.3 方案 2 / §5.4）─────────────────────────────────────

const CANARY_PORT: u16 = 53999;

struct CanaryOut {
    json: Value,
    plan: Option<NetworkCanaryPlan>,
}

fn generate_canary(
    cfg: &UserConfig,
    platform: &str,
    port: Option<u16>,
    tweak: impl FnOnce(&mut GenerateConfigDeps),
) -> CanaryOut {
    let mut d = deps(platform, "/fake/custom-rules");
    d.network_canary_port = port;
    tweak(&mut d);
    let outcome =
        generate_sing_box_config_with_report(cfg, &BTreeMap::new(), &d).expect("生成配置");
    CanaryOut {
        json: serde_json::to_value(&outcome.config).expect("序列化"),
        plan: outcome.network_canary,
    }
}

fn canary_inbounds(json: &Value) -> Vec<&Value> {
    json["inbounds"]
        .as_array()
        .expect("inbounds")
        .iter()
        .filter(|i| i["tag"] == NETWORK_CANARY_INBOUND_TAG)
        .collect()
}

#[test]
fn n4_canary_rules_lead_dns_rules_and_hijack_leads_route_rules() {
    let cfg = config(json!({
        "networkProfiles": [
            profile("np-a", &["Office"]),
            json!({"id": "np-off", "name": "off", "enabled": false,
                "match": {"dnsServerCidrs": ["10.0.0.0/8"]}, "probe": "system"}),
            profile("np-empty", &[]),
        ],
        "dnsRules": [dns_rule("r-dns", "corp.example", Some("np-a"), domestic())],
        "trafficRules": [traffic_rule("r-route", "corp.example", Some("np-a"), "direct")],
    }));
    let out = generate_canary(&cfg, "linux", Some(CANARY_PORT), |_| {});
    let mut edited = cfg.clone();
    edited.network_profiles[0].criteria.ssids = vec!["Guest".into()];
    let updated = generate_canary(&edited, "linux", Some(CANARY_PORT), |_| {});
    assert_ne!(out.json["route"], updated.json["route"]);
    assert_ne!(out.json["dns"], updated.json["dns"]);
    assert_ne!(out.plan, updated.plan);

    edited.network_profiles.remove(0);
    let placeholders = generate_canary(&edited, "linux", Some(CANARY_PORT), |_| {});
    edited.network_profiles.clear();
    let absent = generate_canary(&edited, "linux", Some(CANARY_PORT), |_| {});
    assert_eq!(placeholders.json, absent.json);
    assert!(placeholders.plan.is_none());

    let plan = out.plan.expect("有可用场景 ⇒ 必须生成 canary");
    assert_eq!(
        NetworkCanaryPlan::for_profiles(&cfg.network_profiles, CANARY_PORT),
        Some(plan.clone())
    );
    assert_eq!(plan.port, CANARY_PORT);
    assert_eq!(
        plan.canaries,
        vec![NetworkCanary {
            profile_id: "np-a".into(),
            domain: format!("p0.{NETWORK_CANARY_SUFFIX}"),
            ssids: vec!["Office".into()],
        }],
        "disabled and unconfigured scenes have no canary"
    );
    let domain = format!("p0.{NETWORK_CANARY_SUFFIX}");
    let rules = out.json["dns"]["rules"].as_array().expect("dns.rules");
    let head = &rules[..2];
    for rule in head {
        assert_eq!(rule["domain"], json!([domain]));
        assert_eq!(rule["query_type"], json!(["A"]));
        assert_eq!(rule["inbound"], json!([NETWORK_CANARY_INBOUND_TAG]));
        assert_eq!(rule["action"], "predefined");
    }
    assert_eq!(head[0]["wifi_ssid"], json!(["Office"]));
    assert_eq!(head[0]["rcode"], "NOERROR");
    assert_eq!(
        head[0]["answer"],
        json!([format!("{domain}. IN A 127.0.0.1")])
    );
    assert_eq!(head[1]["rcode"], "SERVFAIL");
    assert!(env_keys(&head[1]).is_empty());
    assert_eq!(
        rules[2],
        json!({"inbound": [NETWORK_CANARY_INBOUND_TAG], "action": "predefined", "rcode": "REFUSED"})
    );

    let inbounds = canary_inbounds(&out.json);
    assert_eq!(inbounds.len(), 1);
    assert_eq!(
        *inbounds[0],
        json!({"type": "direct", "tag": NETWORK_CANARY_INBOUND_TAG,
            "listen": "127.0.0.1", "listen_port": CANARY_PORT, "network": "udp"})
    );
    assert_eq!(
        out.json["route"]["rules"][0],
        json!({"inbound": [NETWORK_CANARY_INBOUND_TAG], "action": "hijack-dns"})
    );
}

#[test]
fn n4_no_profile_or_no_port_emits_no_canary_byte() {
    // ④ 无场景：给了端口也一个字节不变（与不给端口逐字节相同）。
    let plain = config(json!({
        "dnsRules": [dns_rule("r-dns", "corp.example", None, domestic())],
    }));
    let with_port = generate_canary(&plain, "linux", Some(CANARY_PORT), |_| {});
    let without = generate_canary(&plain, "linux", None, |_| {});
    assert!(with_port.plan.is_none());
    assert_eq!(
        with_port.json, without.json,
        "无场景时 canary 端口不得改动配置"
    );
    assert!(!with_port.json.to_string().contains(NETWORK_CANARY_SUFFIX));

    // 有场景但没端口（分配失败）：同样不生成。
    let cfg = config(json!({
        "networkProfiles": [profile("np-a", &["Office"])],
    }));
    let out = generate_canary(&cfg, "linux", None, |_| {});
    assert!(out.plan.is_none());
    assert!(canary_inbounds(&out.json).is_empty());
    assert!(!out.json.to_string().contains(NETWORK_CANARY_SUFFIX));
}

#[test]
fn n4_canary_inbound_stays_loopback_under_allow_lan_and_privacy() {
    let cfg = config(json!({
        "allowLan": true,
        "networkProfiles": [profile("np-a", &["Office"])],
    }));
    let out = generate_canary(&cfg, "linux", Some(CANARY_PORT), |d| d.privacy_mode = true);
    assert!(
        out.plan.is_some(),
        "隐私模式不影响 canary 生成（命中态不依赖日志）"
    );
    let inbounds = canary_inbounds(&out.json);
    assert_eq!(inbounds.len(), 1);
    assert_eq!(
        inbounds[0]["listen"], "127.0.0.1",
        "allowLan 只放开 mixed-in"
    );
    let mixed = out.json["inbounds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["tag"] == "mixed-in")
        .expect("mixed-in");
    assert_eq!(
        mixed["listen"], "::",
        "正向对照：allowLan 确实生效在 mixed-in 上"
    );
}

/// 🔴 canary 入站不可借道（Android 回环全设备共享，`direct` 入站没有 `users`；陈先生 2026-09-25 口径）。
///
/// 外部应用向该口发 UDP 的全部去向由两处钉死，本测逐条正面断言：
///  1. 路由：`route.rules[0]` 恰为 `{inbound:[np-probe-in]} → hijack-dns`，且**别处再无**引用该入站的路由规则
///     ⇒ 这个口的包只能进 DNS 路由，不会被任何后续规则送到代理出站。
///  2. DNS：从 `dns.rules[0]` 起连续一段**全部**限定 `inbound:[np-probe-in]`，以
///     `{inbound} → predefined REFUSED` 收尾，且这条兜底之前没有任何不带 inbound 限定的规则
///     ⇒ 非 canary 域名在这里被拒，到不了通用规则 / `dns.final`（后者的 detour 可能是代理）。
#[test]
fn n4_canary_inbound_cannot_be_borrowed_on_android() {
    let cfg = config(json!({
        "networkProfiles": [profile("np-a", &["Office"])],
        "dnsRules": [dns_rule("r-dns", "corp.example", Some("np-a"), domestic())],
    }));
    let out = generate_canary(&cfg, "android", Some(CANARY_PORT), |_| {});
    let plan = out
        .plan
        .expect("android 上 system 源场景也出 canary（命中态是真值，不是恒未知）");
    assert_eq!(plan.canaries.len(), 1);
    assert_eq!(canary_inbounds(&out.json).len(), 1);

    let tag = json!([NETWORK_CANARY_INBOUND_TAG]);
    let route = out.json["route"]["rules"].as_array().expect("route.rules");
    assert_eq!(route[0], json!({"inbound": tag, "action": "hijack-dns"}));
    assert_eq!(
        route
            .iter()
            .filter(|r| r.to_string().contains(NETWORK_CANARY_INBOUND_TAG))
            .count(),
        1,
        "引用 canary 入站的路由规则只能是最前那条 hijack-dns"
    );

    let rules = out.json["dns"]["rules"].as_array().expect("dns.rules");
    let refused = json!({"inbound": tag, "action": "predefined", "rcode": "REFUSED"});
    let catch_all = rules
        .iter()
        .position(|r| *r == refused)
        .expect("缺入站级 REFUSED 兜底：非 canary 查询会落进通用规则");
    assert!(
        catch_all >= 2,
        "兜底之前必须先有 canary 规则（切片自检）：{catch_all}"
    );
    for r in &rules[..catch_all] {
        assert_eq!(
            r["inbound"], tag,
            "兜底之前出现了不限定 canary 入站的规则：{r}"
        );
        assert_eq!(r["action"], "predefined", "{r}");
    }
    assert!(
        rules[catch_all + 1..]
            .iter()
            .all(|r| !r.to_string().contains(NETWORK_CANARY_INBOUND_TAG)),
        "兜底之后不该再有引用 canary 入站的规则"
    );
}

#[test]
fn dns_and_environment_and_fakeip_predicates_are_headless_children() {
    let mut rule = dns_rule(
        "and-env",
        "corp.example",
        Some("np"),
        json!({"type": "fakeIp"}),
    );
    rule["combineMode"] = json!("and");
    rule["conditions"] = json!([
        {"type":"domain", "values":["api.corp.example"]},
        {"type":"domainRegex", "values":["^api\\."]}
    ]);
    let cfg = config(json!({
        "networkProfiles": [profile("np", &["Office"])],
        "dnsRules": [rule]
    }));
    let out = generate(&cfg, "linux");
    let rules = rules_mentioning(&out, "dns", "api.corp.example");
    assert_eq!(rules.len(), 1);
    assert_eq!(
        rules[0],
        &json!({
            "type":"logical", "mode":"and", "action":"route", "server":"fakeip",
            "rules":[
                {"domain":["api.corp.example"]}, {"domain_regex":["^api\\."]},
                {"query_type":["A","AAAA"]}, {"wifi_ssid":["Office"]}
            ]
        })
    );
}

#[test]
fn dns_post_prune_descends_logical_predicates_and_drops_whole_bad_parent() {
    let cfg = config(json!({}));
    let mut generated =
        generate_sing_box_config_with_report(&cfg, &BTreeMap::new(), &deps("linux", "/x"))
            .unwrap()
            .config;
    let rules = generated
        .dns
        .as_mut()
        .unwrap()
        .rules
        .get_or_insert_with(Vec::new);
    let before = rules.len();
    for tag in [LOCAL_DNS_TAG, "dns-missing", "dns-remote"] {
        rules.push(DnsRule {
            type_field: Some("logical".into()),
            mode: Some("and".into()),
            rules: Some(vec![
                DnsRule {
                    domain: Some(vec![format!("{tag}.example")]),
                    ..Default::default()
                },
                DnsRule {
                    dns_server_address: Some(BTreeMap::from([(
                        tag.into(),
                        vec!["10.0.0.0/8".into()],
                    )])),
                    ..Default::default()
                },
            ]),
            action: Some("reject".into()),
            ..Default::default()
        });
    }
    let pruned = prune_invalid_env_condition_refs(&mut generated);
    assert_eq!(pruned.len(), 2);
    let rules = generated.dns.unwrap().rules.unwrap();
    assert_eq!(rules.len(), before + 1);
    let survivor = rules.last().unwrap();
    assert_eq!(survivor.rules.as_ref().unwrap().len(), 2);
    assert_eq!(survivor.action.as_deref(), Some("reject"));
}

mod audit_regressions;
