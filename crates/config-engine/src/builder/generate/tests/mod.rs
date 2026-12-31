use super::*;
use crate::builder::outbounds::INVALID_REASON_DETOUR_CASCADE;
use crate::user_config::dns_policy::{DnsPolicyAction, DnsServerGroup, DnsServerGroupMode};
use crate::user_config::proxy_mode::{ProxyMode, ProxyModeType};
use crate::user_config::rule::{
    Rule, RuleAction, RuleDnsAnswerMode, RuleDnsEffect, RuleDnsResolver, RuleEffects, RuleResource,
    RuleResourceFormat, RuleType,
};
use crate::user_config::server_config::{Protocol, SecurityMode, ServerConfig};

/// 构造最小 GenerateConfigDeps（Linux、无 probe、FS 全 false）。
fn deps_default() -> GenerateConfigDeps {
    GenerateConfigDeps {
        neighbor_dns_fallback: false,
        proxy_dns_by_route: false,
        encrypted_dns_fallback: false,
        linux_resolved_external: false,
        platform: "linux".into(),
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
        tailscale_api_port: 15490,
        cache_path: "/fake/cache.db".into(),
        log_file_path: Some("/fake/singbox.log".into()),
        runtime_rules_dir: "/fake/runtime-rules".into(),
        rule_resources_path: "/fake/rule-resources".into(),
        custom_rules_dir: "/fake/custom-rules".into(),
        tailscale_state_dir_prefix: "/fake/ts".into(),
        // A-0a：tailnet rule-set 目录。夹具里这个目录**不存在** ⇒ 块 0c 的存在性检查
        // 恒假 ⇒ 走 inline 降级腿 ⇒ 产出与本字段出现之前逐字节相同（金样不动）。
        tailnet_rules_dir: "/fake/userData/tailnet-rules".into(),
        // 无运行期观测（本批生产侧同样恒空）。
        observed_tailnet_addresses: Default::default(),
        is_valid_srs_fn: |_| false,
        own_lan_cidrs: vec![],
        log: |_, _| {},
        on_degraded: || {},
        netenv_dhcp_suppressed: false,
        network_canary_port: None,
    }
}

/// 最小 UserConfig：smart + systemProxy + 单 vless 节点。
fn base_config() -> UserConfig {
    UserConfig {
        servers: vec![ServerConfig {
            id: "s1".into(),
            name: "HK".into(),
            protocol: Protocol::Vless,
            address: "hk.example.com".into(),
            port: 443,
            uuid: Some("u".into()),
            security: Some(SecurityMode::Tls),
            ..Default::default()
        }],
        selected_server_id: Some("s1".into()),
        proxy_mode: ProxyMode::Smart,
        proxy_mode_type: ProxyModeType::SystemProxy,
        ..Default::default()
    }
}

#[test]
fn quic_reject_tracks_the_emitted_default_after_pruning() {
    use crate::user_config::auto_select::{AutoSelectPin, AutoSelectTarget, SelectionIntent};
    use crate::user_config::protocol_settings::CustomSettings;
    let mut cfg = base_config();
    cfg.block_quic = Some(true);
    cfg.proxy_mode_type = ProxyModeType::Tun;
    let mut deps = deps_default();
    deps.is_valid_srs_fn = |_| true;
    let fallback = serde_json::json!({"action":"reject", "network":["udp"], "port":[443]});
    let check = |cfg: &UserConfig, deps: &GenerateConfigDeps, expected| {
        let graph = generate_sing_box_config(cfg, &BTreeMap::new(), deps).unwrap();
        let rules = serde_json::to_value(graph.route.unwrap().rules).unwrap();
        assert_eq!(
            rules.as_array().unwrap().contains(&fallback),
            expected,
            "{}",
            deps.platform
        );
    };
    for platform in ["darwin", "win32", "linux", "android", "ios"] {
        deps.platform = platform.into();
        cfg.selected_server_id = Some("s1".into());
        check(&cfg, &deps, true);
        cfg.selected_server_id = Some("__direct__".into());
        check(&cfg, &deps, false);
    }
    deps.platform = "linux".into();
    // No usable member survives the outbound gate.
    cfg.selected_server_id = Some("s1".into());
    cfg.servers[0].protocol = Protocol::Custom;
    check(&cfg, &deps, false);
    cfg.servers[0].custom_settings = Some(CustomSettings {
        outbound: serde_json::json!({"type":"direct"}),
        is_endpoint: None,
        secret_keys: None,
    });
    check(&cfg, &deps, false);

    // Paused Auto uses the last confirmed pin, through its group selector.
    cfg.auto_select_enabled = false;
    cfg.selection_intent = Some(SelectionIntent {
        mode: "auto".into(),
        target: AutoSelectTarget::Global,
    });
    cfg.auto_select_pins = vec![AutoSelectPin {
        target: AutoSelectTarget::Global,
        server_id: "s1".into(),
    }];
    check(&cfg, &deps, false);
}

#[test]
fn tun_ipv6_answer_preference_only_changes_the_dns_policy() {
    let mut config = base_config();
    config.proxy_mode_type = ProxyModeType::Tun;
    let mut deps = deps_default();
    deps.proxy_dns_by_route = true;
    deps.lan_resolver_for_dns = Some("192.168.1.1".into());
    for platform in ["darwin", "linux", "win32", "android", "ios"] {
        deps.platform = platform.into();
        config.enable_ipv6 = Some(false);
        let mut off = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
        let dns = off.dns.as_mut().unwrap();
        assert_eq!(dns.strategy.as_deref(), Some("prefer_ipv4"));
        assert_eq!(dns.proxy_ipv4_only.take(), Some(true));
        config.enable_ipv6 = Some(true);
        let on = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
        assert_eq!(off, on, "{platform}");
    }
}

#[test]
fn windows_tun_does_not_promote_magicdns_to_a_lan_resolver_or_bootstrap_exception() {
    let mut config = base_config();
    config.proxy_mode_type = ProxyModeType::Tun;
    let mut deps = deps_default();
    deps.platform = "win32".into();
    let baseline = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
    for address in ["100.100.100.100", "FD7A:115C:A1E0:0:0:0:0:53"] {
        deps.lan_resolver_for_dns = Some(address.into());
        let actual = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
        assert_eq!(actual.dns, baseline.dns);
        assert_eq!(actual.route, baseline.route);
        assert_eq!(actual.outbounds, baseline.outbounds);
    }
}

#[test]
fn android_single_no_exit_ts_precompiles_both_policies_without_web_dashboard() {
    use crate::builder::mesh_mode::{
        dashboard_mode_selector, has_compiled_modes, DASHBOARD_SELECTOR,
    };

    let mut config = base_config();
    config.singbox_dashboard = Some(true);
    let mut deps = deps_default();
    deps.platform = "android".into();
    deps.has_management_api = true;
    let running = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();

    config.servers.push(ServerConfig {
        id: "ts".into(),
        name: "Tailnet".into(),
        protocol: Protocol::Tailscale,
        tailscale_settings: Some(Box::default()),
        ..Default::default()
    });
    let ordinary = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
    assert!(ordinary.services.as_ref().unwrap()[0].dashboard.is_none());
    let ordinary_base = generate_base_config(&config, &BTreeMap::new(), &deps, &BTreeMap::new())
        .unwrap()
        .config;
    let candidate = generate_running_candidate(&config, &deps, &BTreeMap::new(), &running, None)
        .unwrap()
        .config;
    assert_eq!(candidate, ordinary_base);
    assert_eq!(candidate.experimental, running.experimental);
    assert_eq!(candidate.services, running.services);
    assert!(candidate.endpoints.as_ref().is_some_and(|endpoints| {
        endpoints
            .iter()
            .any(|endpoint| endpoint.type_field == "tailscale")
    }));
    let existing_dual =
        generate_running_candidate(&config, &deps, &BTreeMap::new(), &ordinary, Some("ts"))
            .unwrap()
            .config;
    assert_eq!(existing_dual, ordinary);
    assert_eq!(
        ordinary
            .experimental
            .as_ref()
            .unwrap()
            .clash_api
            .as_ref()
            .map(|x| x.default_mode.as_str()),
        Some("normal")
    );
    assert!(ordinary
        .outbounds
        .iter()
        .all(|o| o.tag != DASHBOARD_SELECTOR));
    let mut mesh_config = config;
    mesh_config.selected_server_id = Some("ts".into());
    let mesh = generate_sing_box_config(&mesh_config, &BTreeMap::new(), &deps).unwrap();
    let mesh_base = generate_base_config(&mesh_config, &BTreeMap::new(), &deps, &BTreeMap::new())
        .unwrap()
        .config;
    assert_eq!(
        mesh.experimental
            .as_ref()
            .unwrap()
            .clash_api
            .as_ref()
            .map(|x| x.default_mode.as_str()),
        Some("mesh-direct")
    );
    assert_eq!(ordinary.route, mesh.route);
    assert_eq!(ordinary.dns, mesh.dns);
    let scoped = |value: &SingBoxConfig| {
        value
            .dns
            .as_ref()
            .unwrap()
            .rules
            .as_ref()
            .unwrap()
            .iter()
            .filter(|rule| rule.resolver_policy.is_some())
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(scoped(&ordinary), scoped(&ordinary_base));
    assert!(scoped(&ordinary)
        .iter()
        .all(|rule| rule.clash_mode.is_none()));

    assert!(compiled_projection_matches_base(
        &ordinary,
        &ordinary_base,
        "normal"
    ));
    assert!(compiled_projection_matches_base(
        &ordinary,
        &mesh_base,
        "mesh-direct"
    ));
    if let Ok(path) = std::env::var("POLARIS_MESH_MODE_TEST_OUTPUT") {
        std::fs::write(path, serde_json::to_vec_pretty(&ordinary).unwrap()).unwrap();
    }

    mesh_config.selected_server_id = Some("s1".into());
    mesh_config.servers[0].name = DASHBOARD_SELECTOR.into();
    let collision = generate_sing_box_config(&mesh_config, &BTreeMap::new(), &deps).unwrap();
    assert!(has_compiled_modes(&collision));
    assert!(collision
        .outbounds
        .iter()
        .any(|outbound| outbound.tag == DASHBOARD_SELECTOR && outbound.type_field == "vless"));
    assert!(dashboard_mode_selector(&collision).is_none());

    let mut legacy = ordinary;
    legacy.outbounds.push(
        serde_json::from_value(serde_json::json!({
            "type": "selector", "tag": DASHBOARD_SELECTOR,
            "outbounds": ["direct", "proxy-selector"], "default": "proxy-selector",
        }))
        .unwrap(),
    );
    assert!(dashboard_mode_selector(&legacy).is_none());
    legacy.services.as_mut().unwrap()[0].dashboard = Some(ApiDashboard {
        enabled: true,
        path: None,
        http_client: Some(HttpClient {
            detour: DASHBOARD_SELECTOR.into(),
        }),
    });
    assert!(dashboard_mode_selector(&legacy).is_some());
}

#[test]
fn android_mesh_shadow_projections_do_not_repeat_the_exit_fallback_warn() {
    thread_local! {
        static WARNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    fn count(level: LogLevel, message: &str) {
        if level == LogLevel::Warn && message.starts_with("选中的组网节点已关闭外网访问")
        {
            WARNS.with(|warns| warns.set(warns.get() + 1));
        }
    }
    let mut config = base_config();
    config.servers.push(ServerConfig {
        id: "ts".into(),
        name: "Tailnet".into(),
        protocol: Protocol::Tailscale,
        tailscale_settings: Some(Box::default()),
        ..Default::default()
    });
    let mut deps = deps_default();
    deps.platform = "android".into();
    deps.has_management_api = true;
    deps.log = count;
    for (selected, expected) in [("s1", 0), ("ts", 1)] {
        config.selected_server_id = Some(selected.into());
        WARNS.with(|warns| warns.set(0));
        generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
        assert_eq!(WARNS.with(std::cell::Cell::get), expected, "{selected}");
    }
}

#[test]
fn android_warm_block_keeps_the_existing_clash_control_and_uses_block_policy() {
    use crate::builder::mesh_mode::{has_compiled_modes, selected_mode, MESH_DIRECT, NORMAL};
    use crate::user_config::dns_constants::{BLOCK_SERVER_ID, DIRECT_SERVER_ID};

    let mut config = base_config();
    config.servers[0].address = "203.0.113.10".into();
    config.servers.push(ServerConfig {
        id: "s2".into(),
        name: "JP".into(),
        address: "203.0.113.20".into(),
        ..config.servers[0].clone()
    });
    config.servers.push(ServerConfig {
        id: "ts".into(),
        name: "Tailnet".into(),
        protocol: Protocol::Tailscale,
        tailscale_settings: Some(Box::default()),
        ..Default::default()
    });
    let mut deps = deps_default();
    deps.platform = "android".into();
    deps.has_management_api = true;
    deps.subscription_update_in_port = Some(15491);
    let bindings = BTreeMap::new();

    for sentinel in [BLOCK_SERVER_ID, DIRECT_SERVER_ID] {
        config.selected_server_id = Some(sentinel.into());
        let cold = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
        assert!(cold
            .dns
            .as_ref()
            .and_then(|dns| dns.rules.as_ref())
            .is_some_and(|rules| rules.iter().all(|rule| rule.clash_mode.is_none())));
    }
    let direct_base = generate_base_config(&config, &BTreeMap::new(), &deps, &bindings).unwrap();
    config.selected_server_id = Some("s1".into());
    let s1_base = generate_base_config(&config, &BTreeMap::new(), &deps, &bindings).unwrap();
    assert_eq!(direct_base.config.dns, s1_base.config.dns);

    for starting_exit in ["s1", "s2", "ts"] {
        config.selected_server_id = Some(starting_exit.into());
        let running = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
        assert!(has_compiled_modes(&running));

        config.selected_server_id = Some(BLOCK_SERVER_ID.into());
        let blocked = generate_running_candidate(&config, &deps, &bindings, &running, Some("ts"))
            .unwrap()
            .config;
        let mut block_policy = generate_base_config(&config, &BTreeMap::new(), &deps, &bindings)
            .unwrap()
            .config;
        assert_eq!(blocked.experimental, running.experimental);
        let rules = &mut block_policy.route.as_mut().unwrap().rules;
        let reject = rules.pop().unwrap();
        assert_eq!(reject.action.as_deref(), Some("reject"));
        rules.extend([NORMAL, MESH_DIRECT].into_iter().map(|mode| RouteRule {
            clash_mode: Some(mode.into()),
            ..reject.clone()
        }));
        rules.push(reject);
        assert_eq!(blocked.route, block_policy.route);
        assert_eq!(blocked.dns, running.dns);
        assert!(!has_compiled_modes(&blocked));

        config.selected_server_id = Some(DIRECT_SERVER_ID.into());
        let direct = generate_running_candidate(&config, &deps, &bindings, &blocked, Some("ts"))
            .unwrap()
            .config;
        assert_eq!(direct.experimental, running.experimental);
        assert!(!has_compiled_modes(&direct));
        assert_eq!(direct.dns, running.dns);
        assert_eq!(selected_mode(&config), NORMAL);
        let from_exit = generate_running_candidate(&config, &deps, &bindings, &running, Some("ts"))
            .unwrap()
            .config;
        assert_eq!(from_exit.dns, running.dns);
        assert_eq!(from_exit.route, direct.route);
        let route = direct.route.as_ref().unwrap();
        for (rule, mode) in route
            .rules
            .iter()
            .rev()
            .take(2)
            .rev()
            .zip([NORMAL, MESH_DIRECT])
        {
            assert_eq!(rule.clash_mode.as_deref(), Some(mode));
            assert_eq!(rule.outbound, route.final_outbound);
        }

        config.selected_server_id = Some(BLOCK_SERVER_ID.into());
        let reblocked = generate_running_candidate(&config, &deps, &bindings, &direct, Some("ts"))
            .unwrap()
            .config;
        config.selected_server_id = Some(DIRECT_SERVER_ID.into());
        let redirect =
            generate_running_candidate(&config, &deps, &bindings, &reblocked, Some("ts"))
                .unwrap()
                .config;
        assert_eq!(reblocked.dns, direct.dns);
        assert_eq!(redirect.dns, direct.dns);

        for (previous, next_exit) in [
            (&blocked, "s1"),
            (&blocked, "s2"),
            (&blocked, "ts"),
            (&direct, "s1"),
            (&from_exit, starting_exit),
        ] {
            config.selected_server_id = Some(next_exit.into());
            let resumed =
                generate_running_candidate(&config, &deps, &bindings, previous, Some("ts"))
                    .unwrap()
                    .config;
            assert_eq!(resumed.experimental, running.experimental);
            assert!(has_compiled_modes(&resumed));
            assert_eq!(resumed.dns, running.dns);
            let base = generate_base_config(&config, &BTreeMap::new(), &deps, &bindings)
                .unwrap()
                .config;
            assert!(compiled_projection_matches_base(
                &resumed,
                &base,
                selected_mode(&config)
            ));
        }
    }
}

#[test]
fn android_warm_tailscale_add_preserves_admitted_dual_mode_without_web_dashboard() {
    let mut config = base_config();
    config.singbox_dashboard = Some(true);
    config.servers.push(ServerConfig {
        id: "original".into(),
        name: "Original tailnet".into(),
        protocol: Protocol::Tailscale,
        on_demand: Some(true),
        tailscale_settings: Some(Box::default()),
        ..Default::default()
    });
    let mut deps = deps_default();
    deps.platform = "android".into();
    deps.has_management_api = true;
    let bindings = BTreeMap::new();
    let running = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
    let (_, anchor) = super::super::mesh_mode::mode_candidates(&config).unwrap();
    config.servers.push(ServerConfig {
        id: "fresh".into(),
        name: "Fresh tailnet".into(),
        protocol: Protocol::Tailscale,
        tailscale_settings: Some(Box::default()),
        ..Default::default()
    });
    let cold = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
    let running_wire = serde_json::to_value(&running).unwrap();
    let cold_wire = serde_json::to_value(&cold).unwrap();
    assert_ne!(
        cold_wire["experimental"]["clash_api"],
        running_wire["experimental"]["clash_api"]
    );
    assert_eq!(cold_wire["services"], running_wire["services"]);
    assert!(running.services.as_ref().unwrap()[0].dashboard.is_none());

    for active in ["s1", "original"] {
        config.selected_server_id = Some(active.into());
        let candidate =
            generate_running_candidate(&config, &deps, &bindings, &running, Some(&anchor))
                .unwrap()
                .config;
        let wire = serde_json::to_value(&candidate).unwrap();
        assert_eq!(
            wire["experimental"]["clash_api"],
            running_wire["experimental"]["clash_api"]
        );
        assert_eq!(wire["services"], running_wire["services"]);
        assert_eq!(candidate.endpoints.as_ref().unwrap().len(), 2);
        assert!(candidate
            .outbounds
            .iter()
            .all(|outbound| outbound.tag != super::super::mesh_mode::DASHBOARD_SELECTOR));
        let base = generate_base_config(&config, &BTreeMap::new(), &deps, &bindings)
            .unwrap()
            .config;
        assert!(compiled_projection_matches_base(
            &candidate,
            &base,
            super::super::mesh_mode::selected_mode(&config)
        ));
    }

    config.singbox_dashboard = Some(false);
    let disabled = generate_running_candidate(&config, &deps, &bindings, &running, Some(&anchor))
        .unwrap()
        .config;
    assert_eq!(disabled.services, running.services);

    config.singbox_dashboard = Some(true);
    config.selected_server_id = Some("fresh".into());
    let unadmitted = generate_running_candidate(&config, &deps, &bindings, &running, Some(&anchor))
        .unwrap()
        .config;
    assert!(unadmitted.experimental.unwrap().clash_api.is_none());

    config.selected_server_id = Some("s1".into());
    let accepted = generate_running_candidate(&config, &deps, &bindings, &running, Some(&anchor))
        .unwrap()
        .config;
    config.servers.push(ServerConfig {
        id: "third".into(),
        name: "Third tailnet".into(),
        protocol: Protocol::Tailscale,
        tailscale_settings: Some(Box::default()),
        ..Default::default()
    });
    let third = generate_running_candidate(&config, &deps, &bindings, &accepted, Some(&anchor))
        .unwrap()
        .config;
    assert_eq!(third.experimental, accepted.experimental);
    assert_eq!(third.services, accepted.services);
    assert_eq!(third.endpoints.unwrap().len(), 3);

    config
        .servers
        .iter_mut()
        .find(|s| s.id == anchor)
        .unwrap()
        .id = "replacement".into();
    let replaced = generate_running_candidate(&config, &deps, &bindings, &accepted, Some(&anchor))
        .unwrap()
        .config;
    let base = generate_base_config(&config, &BTreeMap::new(), &deps, &bindings)
        .unwrap()
        .config;
    assert_eq!(replaced, base);
}

#[test]
fn existing_third_clash_mode_rejects_compilation_without_mutating_config() {
    let mut config = base_config();
    config.servers.push(ServerConfig {
        id: "ts".into(),
        name: "Tailnet".into(),
        protocol: Protocol::Tailscale,
        tailscale_settings: Some(Box::default()),
        ..Default::default()
    });
    let mut deps = deps_default();
    deps.platform = "android".into();
    deps.has_management_api = true;
    let mut normal = generate_base_config(&config, &BTreeMap::new(), &deps, &BTreeMap::new())
        .unwrap()
        .config;
    let mut mesh_config = config;
    mesh_config.selected_server_id = Some("ts".into());
    let mesh = generate_base_config(&mesh_config, &BTreeMap::new(), &deps, &BTreeMap::new())
        .unwrap()
        .config;
    normal.route.as_mut().unwrap().rules[0].clash_mode = Some("custom".into());
    let before = normal.clone();
    assert!(!super::super::mesh_mode::try_compile(
        &mut normal,
        &before,
        &mesh,
        "normal"
    ));
    assert_eq!(normal, before);
}

#[test]
fn differing_node_policy_rejects_dual_mode_without_partial_mutation() {
    let mut config = base_config();
    config.servers.push(ServerConfig {
        id: "ts".into(),
        name: "Tailnet".into(),
        protocol: Protocol::Tailscale,
        tailscale_settings: Some(Box::default()),
        ..Default::default()
    });
    let mut deps = deps_default();
    deps.platform = "android".into();
    deps.has_management_api = true;
    let normal = generate_base_config(&config, &BTreeMap::new(), &deps, &BTreeMap::new())
        .unwrap()
        .config;
    config.selected_server_id = Some("ts".into());
    let mesh = generate_base_config(&config, &BTreeMap::new(), &deps, &BTreeMap::new())
        .unwrap()
        .config;
    for mutation in ["timeout", "protection", "missing"] {
        let mut changed = mesh.clone();
        let rules = changed.dns.as_mut().unwrap().rules.as_mut().unwrap();
        let position = rules
            .iter()
            .position(|rule| {
                rule.resolver_policy.is_some() && rule.action.as_deref() == Some("evaluate")
            })
            .unwrap();
        match mutation {
            "timeout" => rules[position].timeout = Some("1s".into()),
            "protection" => {
                rules
                    .iter_mut()
                    .find(|rule| rule.resolver_policy.is_some())
                    .unwrap()
                    .server = Some("dns-domestic".into())
            }
            "missing" => {
                rules.remove(position);
            }
            _ => unreachable!(),
        }
        let mut actual = normal.clone();
        assert!(
            !super::super::mesh_mode::try_compile(&mut actual, &normal, &changed, "normal"),
            "{mutation}"
        );
        assert_eq!(actual, normal, "{mutation}");
    }
}

#[test]
fn android_dns_group_keeps_valid_single_policy_when_dual_mode_cannot_namespace_evaluate() {
    let mut config = base_config();
    config.servers.push(ServerConfig {
        id: "ts".into(),
        name: "Tailnet".into(),
        protocol: Protocol::Tailscale,
        tailscale_settings: Some(Box::default()),
        ..Default::default()
    });
    config.config_schema_version = Some(2);
    config.dns_server_groups = vec![DnsServerGroup {
        id: "race".into(),
        name: "Race".into(),
        enabled: true,
        mode: DnsServerGroupMode::Race,
        members: vec!["builtin-domestic".into(), "builtin-remote".into()],
        fallback_server_id: Some("builtin-domestic".into()),
    }];
    let mut rule = dns_rule_set_rule("group", "unused");
    rule.type_field = RuleType::Domain;
    rule.values = vec!["race.example".into()];
    rule.effects.as_mut().unwrap().dns.as_mut().unwrap().action = Some(DnsPolicyAction::Group {
        group_id: "race".into(),
    });
    config.policy_rules = Some(vec![rule]);
    let mut deps = deps_default();
    deps.platform = "android".into();
    deps.has_management_api = true;
    let generated = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
    assert!(generated
        .dns
        .as_ref()
        .unwrap()
        .rules
        .as_deref()
        .unwrap()
        .iter()
        .any(|rule| rule.action.as_deref() == Some("evaluate")));
    assert!(generated.experimental.as_ref().unwrap().clash_api.is_none());
    assert_eq!(
        generated,
        generate_base_config(&config, &BTreeMap::new(), &deps, &BTreeMap::new())
            .unwrap()
            .config
    );
    if let Ok(path) = std::env::var("POLARIS_DNS_GROUP_TEST_OUTPUT") {
        std::fs::write(path, serde_json::to_vec_pretty(&generated).unwrap()).unwrap();
    }
}

fn compiled_projection_matches_base(
    compiled: &SingBoxConfig,
    original: &SingBoxConfig,
    mode: &str,
) -> bool {
    let (Some(mut route), Some(mut dns), Some(base_route), Some(base_dns)) = (
        compiled.route.clone(),
        compiled.dns.clone(),
        original.route.as_ref(),
        original.dns.as_ref(),
    ) else {
        return false;
    };
    let Some(final_route_index) = route.rules.iter().rposition(|r| {
        r.clash_mode.as_deref() == Some(mode)
            && r.action.as_deref() == Some("route")
            && r.outbound.is_some()
    }) else {
        return false;
    };
    let final_route = route.rules[final_route_index].outbound.clone().unwrap();
    route.rules.remove(final_route_index);
    route
        .rules
        .retain(|r| r.clash_mode.is_none() || r.clash_mode.as_deref() == Some(mode));
    for rule in &mut route.rules {
        rule.clash_mode = None;
        if mode == "mesh-direct" {
            for tag in [&mut rule.server, &mut rule.domain_resolver] {
                if let Some(name) = tag.as_mut() {
                    if let Some(base) = name.strip_suffix("-mesh-direct") {
                        *name = base.into();
                    }
                }
            }
        }
    }
    route.final_outbound = Some(final_route);
    if route != *base_route {
        return false;
    }

    let Some(final_dns_index) = dns.rules.as_ref().and_then(|rules| {
        rules.iter().rposition(|r| {
            r.clash_mode.as_deref() == Some(mode)
                && r.server.is_some()
                && r.domain.is_none()
                && r.rule_set.is_none()
        })
    }) else {
        return false;
    };
    let mut rules = dns.rules.take().unwrap_or_default();
    let mut final_dns = rules.remove(final_dns_index).server.unwrap();
    if mode == "mesh-direct" {
        if let Some(base) = final_dns.strip_suffix("-mesh-direct") {
            final_dns = base.into();
        }
    }
    rules.retain(|r| r.clash_mode.is_none() || r.clash_mode.as_deref() == Some(mode));
    for rule in &mut rules {
        rule.clash_mode = None;
        if mode == "mesh-direct" {
            if let Some(server) = rule.server.as_mut() {
                if let Some(base) = server.strip_suffix("-mesh-direct") {
                    *server = base.into();
                }
            }
        }
    }
    dns.rules = if base_dns.rules.is_none() && rules.is_empty() {
        None
    } else {
        Some(rules)
    };
    dns.final_server = Some(final_dns);
    let mut servers = Vec::with_capacity(base_dns.servers.len());
    for server in &base_dns.servers {
        let selected = if mode == "mesh-direct" {
            dns.servers
                .iter()
                .find(|candidate| candidate.tag == format!("{}-mesh-direct", server.tag))
                .unwrap_or_else(|| {
                    dns.servers
                        .iter()
                        .find(|candidate| candidate.tag == server.tag)
                        .unwrap()
                })
        } else {
            dns.servers
                .iter()
                .find(|candidate| candidate.tag == server.tag)
                .unwrap()
        };
        let mut selected = selected.clone();
        if mode == "mesh-direct" {
            selected.tag = server.tag.clone();
            for name in selected
                .domain_resolver
                .iter_mut()
                .flat_map(|r| r.servers_mut())
                .chain(selected.address_resolver.iter_mut())
            {
                if let Some(base) = name.strip_suffix("-mesh-direct") {
                    *name = base.into();
                }
            }
        }
        servers.push(selected);
    }
    dns.servers = servers;
    dns == *base_dns
}

#[test]
fn restored_android_config_precompiles_when_fixture_is_available() {
    let Ok(path) = std::env::var("POLARIS_RESTORED_CONFIG_FIXTURE") else {
        return;
    };
    let input = std::fs::read_to_string(path).unwrap();
    let config: UserConfig = serde_json::from_str(&input).unwrap();
    let mut deps = deps_default();
    deps.platform = "android".into();
    deps.has_management_api = true;
    let output = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
    assert!(
        output
            .experimental
            .as_ref()
            .and_then(|x| x.clash_api.as_ref())
            .is_some(),
        "restored configuration did not pass the dual policy equivalence gate"
    );
    let (normal_id, mesh_id) = super::super::mesh_mode::mode_candidates(&config).unwrap();
    for (id, mode) in [(normal_id, "normal"), (mesh_id, "mesh-direct")] {
        let mut variant = config.clone();
        variant.selected_server_id = Some(id);
        let base = generate_base_config(&variant, &BTreeMap::new(), &deps, &BTreeMap::new())
            .unwrap()
            .config;
        assert!(
            compiled_projection_matches_base(&output, &base, mode),
            "restored configuration route/DNS projection differs in mode {mode}"
        );
    }
}

fn rule_resource(id: &str, format: RuleResourceFormat) -> RuleResource {
    RuleResource {
        id: id.into(),
        name: id.into(),
        category: "test".into(),
        source_url: format!("https://rules.invalid/{id}.srs"),
        file_name: format!("{id}.srs"),
        format,
        size: 3,
        downloaded_at: "2026-01-01T00:00:00Z".into(),
        etag: None,
        last_modified: None,
    }
}

fn dns_rule_set_rule(id: &str, rule_set: &str) -> Rule {
    Rule {
        id: id.into(),
        type_field: RuleType::RuleSet,
        values: vec![format!("res:{rule_set}")],
        conditions: None,
        combine_mode: None,
        effects: Some(RuleEffects {
            route: None,
            dns: Some(RuleDnsEffect {
                enabled: true,
                action: None,
                migrated_implicit_resolve: false,
                resolver: RuleDnsResolver::Direct,
                answer_mode: RuleDnsAnswerMode::Real,
            }),
        }),
        action: RuleAction::Direct,
        enabled: true,
        bypass_fakeip: None,
        target_server_id: None,
        target_auto_select: None,
        remarks: None,
        tls_spoof: None,
        tls_spoof_method: None,
        network_profile_id: None,
    }
}

fn traffic_rule_set_rule(id: &str, rule_set: &str) -> Rule {
    Rule {
        id: id.into(),
        type_field: RuleType::RuleSet,
        values: vec![format!("res:{rule_set}")],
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
    }
}

fn route_rule_set_count(config: &SingBoxConfig, tag: &str) -> usize {
    config
        .route
        .as_ref()
        .and_then(|route| route.rule_set.as_deref())
        .unwrap_or(&[])
        .iter()
        .filter(|entry| entry.tag == tag)
        .count()
}

fn dns_references_rule_set(config: &SingBoxConfig, tag: &str) -> bool {
    config
        .dns
        .as_ref()
        .is_some_and(|dns| dns_rule_set_references(dns).contains(tag))
}

/// DNS 规则与流量规则的作用域不同：前者在 smart/global/direct 都生效，后者只在 smart
/// 生效。这个矩阵锁住「DNS 引用 ⇒ route.rule_set 定义」的跨平面闭环，并确认不会顺手把未引用
/// 的资源预加载进核配置。
#[test]
fn dns_local_rule_set_definitions_follow_dns_across_modes_without_preloading_unused_resources() {
    for mode in [ProxyMode::Smart, ProxyMode::Global, ProxyMode::Direct] {
        for format in [RuleResourceFormat::Binary, RuleResourceFormat::Source] {
            for traffic_also_references in [false, true] {
                let mut config = base_config();
                config.proxy_mode = mode;
                config.rule_resources = vec![
                    rule_resource("dns-resource", format),
                    rule_resource("unused-resource", RuleResourceFormat::Binary),
                ];
                config.custom_rules = vec![dns_rule_set_rule("dns-rule", "dns-resource")];
                if traffic_also_references {
                    config
                        .custom_rules
                        .push(traffic_rule_set_rule("traffic-rule", "dns-resource"));
                }
                let dir = tempfile::tempdir().unwrap();
                // Actual JSON bytes cannot satisfy the SRS magic callback. This used to
                // be hidden by an unconditional true stub for both resource formats.
                let content: &[u8] = match format {
                    RuleResourceFormat::Source => {
                        br#"{"version":3,"rules":[{"domain":["api.example.com"]}]}"#
                    }
                    RuleResourceFormat::Binary => b"SRS\x03\x78\x9c\x63\x00\x00\x00\x01\x00\x01",
                };
                std::fs::write(dir.path().join("dns-resource.srs"), content).unwrap();
                let mut deps = deps_default();
                deps.rule_resources_path = dir.path().to_string_lossy().into_owned();
                deps.is_valid_srs_fn = |path| {
                    crate::user_config::builtin_geo_rulesets::is_valid_srs_file(
                        std::path::Path::new(path),
                    )
                };

                let outcome =
                    generate_sing_box_config_with_report(&config, &BTreeMap::new(), &deps)
                        .expect("DNS 资源有效时完整配置必须可生成");
                let tag = "local-rs-dns-resource";
                assert!(
                    dns_references_rule_set(&outcome.config, tag),
                    "{mode:?}/{format:?}/traffic={traffic_also_references}: DNS 引用不应被流量模式裁掉"
                );
                assert_eq!(
                    route_rule_set_count(&outcome.config, tag),
                    1,
                    "{mode:?}/{format:?}/traffic={traffic_also_references}: DNS 引用必须有且仅有一个定义"
                );
                let definition = outcome
                    .config
                    .route
                    .as_ref()
                    .and_then(|route| route.rule_set.as_deref())
                    .unwrap_or(&[])
                    .iter()
                    .find(|entry| entry.tag == tag)
                    .expect("上面的定义计数已证明存在");
                assert_eq!(
                    definition.format,
                    match format {
                        RuleResourceFormat::Binary => "binary",
                        RuleResourceFormat::Source => "source",
                    },
                    "资源格式必须保留，不能因 DNS 保活被硬改"
                );
                assert_eq!(
                    route_rule_set_count(&outcome.config, "local-rs-unused-resource"),
                    0,
                    "{mode:?}/{format:?}/traffic={traffic_also_references}: 未被 DNS/流量引用的资源不得预加载"
                );
            }
        }
    }
}

/// 内置/目录型资源同样可被 DNS 单独引用；direct 模式不能再以「流量全直连」为由省掉其定义。
#[test]
fn dns_builtin_rule_set_definitions_survive_all_proxy_modes() {
    for mode in [ProxyMode::Smart, ProxyMode::Global, ProxyMode::Direct] {
        let mut config = base_config();
        config.proxy_mode = mode;
        config.custom_rules = vec![Rule {
            id: "dns-builtin".into(),
            type_field: RuleType::Geosite,
            values: vec!["cn".into()],
            conditions: None,
            combine_mode: None,
            effects: Some(RuleEffects {
                route: None,
                dns: Some(RuleDnsEffect {
                    enabled: true,
                    action: None,
                    migrated_implicit_resolve: false,
                    resolver: RuleDnsResolver::Direct,
                    answer_mode: RuleDnsAnswerMode::Real,
                }),
            }),
            action: RuleAction::Direct,
            enabled: true,
            bypass_fakeip: None,
            target_server_id: None,
            target_auto_select: None,
            remarks: None,
            tls_spoof: None,
            tls_spoof_method: None,
            network_profile_id: None,
        }];
        let mut deps = deps_default();
        deps.is_valid_srs_fn = |_| true;
        let outcome = generate_sing_box_config_with_report(&config, &BTreeMap::new(), &deps)
            .expect("内置 DNS rule_set 应可生成");
        assert!(dns_references_rule_set(&outcome.config, "geosite-cn"));
        assert_eq!(route_rule_set_count(&outcome.config, "geosite-cn"), 1);
    }
}

#[test]
fn only_referenced_factory_geo_sources_are_sent_to_core() {
    use crate::user_config::rule::{CombineMode, RuleCondition};

    let with_domain = |mut rule: Rule, tag: &str| {
        rule.combine_mode = Some(CombineMode::And);
        rule.conditions = Some(vec![
            RuleCondition {
                type_field: RuleType::Domain,
                values: vec!["example.com".into()],
            },
            RuleCondition {
                type_field: RuleType::RuleSet,
                values: vec![format!("res:builtin:{tag}")],
            },
        ]);
        rule
    };
    let mut config = base_config();
    config.custom_rules = vec![
        with_domain(
            dns_rule_set_rule("dns-only", "builtin:geosite-netflix"),
            "geosite-netflix",
        ),
        with_domain(
            traffic_rule_set_rule("traffic-only", "builtin:geoip-telegram"),
            "geoip-telegram",
        ),
    ];
    let mut deps = deps_default();
    deps.is_valid_srs_fn = |_| true;
    for mode in [ProxyMode::Smart, ProxyMode::Global, ProxyMode::Direct] {
        config.proxy_mode = mode;
        let built = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
        assert!(
            dns_references_rule_set(&built, "geosite-netflix"),
            "{mode:?}"
        );
        assert_eq!(
            route_rule_set_count(&built, "geosite-netflix"),
            1,
            "{mode:?}"
        );
        assert_eq!(
            route_rule_set_count(&built, "geoip-telegram"),
            usize::from(mode == ProxyMode::Smart),
            "{mode:?}",
        );
        assert_eq!(
            route_rule_set_count(&built, "geosite-youtube"),
            0,
            "{mode:?}"
        );
    }
}

#[test]
fn expected_builtin_defaults_match_route_and_dns_even_with_region_routing_off() {
    use crate::user_config::dns_config::DnsConfig as UserDnsConfig;
    use crate::user_config::region_routing::RegionRoutingConfig;
    use crate::user_config::{DnsPolicyDefaults, DnsRejectMethod};

    let mut config = base_config();
    config.region_routing = Some(RegionRoutingConfig {
        enabled: false,
        region: "ru".into(),
        reverse: false,
    });
    let mut deps = deps_default();
    deps.is_valid_srs_fn = |_| true;
    for (mode, bypass, legacy_fake_ip, action, geo_dns, geo_lan) in [
        (ProxyMode::Global, true, true, None, true, true),
        (ProxyMode::Global, true, false, None, false, true),
        (ProxyMode::Smart, false, false, None, true, false),
        (ProxyMode::Direct, true, true, None, false, false),
        (
            ProxyMode::Direct,
            true,
            false,
            Some(DnsPolicyAction::FakeIp),
            true,
            false,
        ),
        (
            ProxyMode::Global,
            false,
            true,
            Some(DnsPolicyAction::Reject {
                method: DnsRejectMethod::Default,
            }),
            false,
            false,
        ),
    ] {
        config.proxy_mode = mode;
        config.bypass_lan = Some(bypass);
        config.dns_config = Some(UserDnsConfig {
            enable_fake_ip: Some(legacy_fake_ip),
            ..Default::default()
        });
        config.config_schema_version = action.as_ref().map(|_| 2);
        config.dns_defaults = action.map(|unmatched_action| DnsPolicyDefaults {
            unmatched_action: Some(unmatched_action),
            ..Default::default()
        });
        let expected = implicit_builtin_rule_tags(&config);
        let built = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
        for (tag, used) in [
            ("geosite-category-ru", geo_dns),
            ("geosite-private", geo_lan),
            ("geosite-youtube", false),
        ] {
            assert_eq!(expected.contains(tag), used, "{mode:?}/{tag}");
            assert_eq!(
                route_rule_set_count(&built, tag),
                usize::from(used),
                "{mode:?}/{tag}",
            );
        }
    }
}

/// DNS 的 `rule_set: [A, B]` 是一个复合 matcher，不是两个可独立降级的规则；B 缺失时若保留
/// A 会把原本的交集/并集语义静默改写。因此任一 tag 悬空都必须整条 fail-closed，报告仍按 tag 去重。
/// Geosite/GeoIP 文件缺失或损坏时，引用它的整条规则在路由和 DNS 同时暂停，
/// 不只剪掉 geo 分支而留下同规则里的域名；文件可用时两边都恢复。
#[test]
fn geo_condition_without_a_usable_file_pauses_the_whole_rule_in_route_and_dns() {
    use crate::user_config::rule::{CombineMode, RuleCondition};
    let mut config = base_config();
    config.proxy_mode = ProxyMode::Smart;
    for geo in [RuleType::Geosite, RuleType::Geoip] {
        let conditions = vec![
            RuleCondition {
                type_field: geo,
                values: vec!["cn".into()],
            },
            RuleCondition {
                type_field: RuleType::Domain,
                values: vec!["geo-or.fixture.invalid".into()],
            },
        ];
        let mut route_rule = traffic_rule_set_rule("geo-or", "unused");
        let mut dns_rule = dns_rule_set_rule("dns-geo-or", "unused");
        for rule in [&mut route_rule, &mut dns_rule] {
            rule.conditions = Some(conditions.clone());
            rule.combine_mode = Some(CombineMode::Or);
        }
        config.traffic_rules = Some(vec![route_rule]);
        config.dns_rules = Some(vec![dns_rule]);
        for usable in [false, true] {
            let mut deps = deps_default();
            if usable {
                deps.is_valid_srs_fn = |_| true;
            }
            let built = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
            let route = serde_json::to_string(&built.route.as_ref().unwrap().rules).unwrap();
            let dns = serde_json::to_string(&built.dns.as_ref().unwrap().rules).unwrap();
            assert_eq!(
                route.contains("geo-or.fixture.invalid"),
                usable,
                "{geo:?} route"
            );
            // DNS 规则不支持 GeoIP 条件，含它的规则在 DNS 侧本就整条跳过。
            assert_eq!(
                dns.contains("geo-or.fixture.invalid"),
                usable && geo == RuleType::Geosite,
                "{geo:?} dns"
            );
        }
    }
}

#[test]
fn dns_multi_rule_set_with_any_missing_definition_is_removed_as_one_rule() {
    let mut dns = DnsConfig {
        servers: vec![],
        rules: Some(vec![
            DnsRule {
                rule_set: Some(OneOrMany::Many(vec!["defined".into(), "missing".into()])),
                ..Default::default()
            },
            DnsRule {
                rule_set: Some(OneOrMany::One("missing".into())),
                ..Default::default()
            },
        ]),
        final_server: None,
        strategy: None,
        proxy_ipv4_only: None,
        fakeip: None,
        reverse_mapping: None,
        optimistic: None,
        timeout: None,
    };

    let pruned = prune_unresolved_dns_rule_sets(&mut dns, &BTreeSet::from(["defined".into()]));

    assert_eq!(pruned, vec!["missing"]);
    assert!(dns.rules.as_deref().unwrap_or(&[]).is_empty());
}

/// 造一份「合法 vless（选中） + 一个 Tailscale 节点」的配置，TS 的 `control_url` 由入参给定。
fn config_with_ts_control_url(control_url: &str) -> UserConfig {
    use crate::user_config::server_config::TailscaleSettings;
    let mut cfg = base_config();
    cfg.servers.push(ServerConfig {
        id: "ts1".into(),
        name: "我的 headscale".into(),
        protocol: Protocol::Tailscale,
        tailscale_settings: Some(Box::new(TailscaleSettings {
            control_url: Some(control_url.to_string()),
            ..Default::default()
        })),
        ..Default::default()
    });
    cfg
}

/// **拦截必须发生在「下发到核」之前** —— 这条钉的是发射面，不是谓词。
///
/// `control_url.rs` 的单测只证明「谓词判得对」；就算谓词全绿，只要 `outbounds.rs` 里那段 gate
/// 没接上，坏 endpoint 照样会进 `config.endpoints` 被写进磁盘配置。
/// 故这里断言的是**最终产物**：endpoints 里不得出现该节点，且 `invalid_nodes` 要带对成因。
///
#[test]
fn unsupported_control_url_never_reaches_generated_endpoints() {
    for (url, want_token) in [
        ("http://192.168.001.010:8080", "control-url-ip"),
        ("http://[192.168.1.10]:8080", "control-url-ip"),
        ("http://[fe80::1%25eth0]:8080", "control-url-ip"),
        ("hs.example.com", "control-url-scheme"),
        ("http://:8080", "control-url-invalid"),
        ("http://[::1", "control-url-invalid"),
        ("http://fd7a::1", "control-url-invalid"),
    ] {
        let cfg = config_with_ts_control_url(url);
        let out = generate_sing_box_config_with_report(&cfg, &BTreeMap::new(), &deps_default())
            .expect("坏 TS 节点只该被剔除，不该让整份配置生成失败");

        // ① 发射面：endpoints 里不得有任何带这个 control_url 的条目。
        let eps = out.config.endpoints.clone().unwrap_or_default();
        assert!(
            !eps.iter().any(|e| e.control_url.is_some()),
            "control_url={url} 的 endpoint 竟被下发到内核配置里（gate 没接上）"
        );
        assert!(
            !eps.iter().any(|e| e.tag.contains("headscale")),
            "被剔节点的 endpoint 仍出现在配置里: {url}"
        );

        // ② 报告面：成因要带对 token（这是用户 tooltip 的真值源）。
        let n = out
            .invalid_nodes
            .iter()
            .find(|n| n.id == "ts1")
            .unwrap_or_else(|| panic!("control_url={url} 未被记进 invalid_nodes"));
        assert_eq!(n.reason, want_token, "成因 token 不对: {url}");

        // ③ 其余节点不受牵连（只剔坏节点，不 FATAL 整份配置）。
        assert!(
            out.config.outbounds.iter().any(|o| o.tag.contains("HK")),
            "合法节点被无辜牵连: {url}"
        );
    }
}

/// 规范 IP 与原有域名都必须实际到达生成产物，且不落 invalid_nodes。
///
/// 没有这条，把 gate 写成「所有 Tailscale 节点一律剔除」也能让上面那条全绿 —— 那样的门
/// 只是让 Tailscale 永远用不了。此处走真实生成入口，不代签新内核/native 联测。
#[test]
fn supported_ip_and_domain_control_urls_reach_generated_endpoints() {
    for url in [
        "http://192.0.2.1:8080",
        "https://127.0.0.1:39824",
        "http://[2001:db8::1]:8080",
        "http://[::ffff:192.0.2.1]:8080",
        "https://hs.example.com",
        "http://localhost:8080",
        "https://controlplane.tailscale.com",
    ] {
        let cfg = config_with_ts_control_url(url);
        let out = generate_sing_box_config_with_report(&cfg, &BTreeMap::new(), &deps_default())
            .expect("合法 TS 节点应能生成");
        let eps = out.config.endpoints.clone().unwrap_or_default();
        assert!(
            eps.iter().any(|e| e.control_url.as_deref() == Some(url)),
            "合法 control_url={url} 没被下发（阴性对照失败 = gate 误伤）"
        );
        assert!(
            !out.invalid_nodes.iter().any(|n| n.id == "ts1"),
            "合法 control_url={url} 被误记进 invalid_nodes"
        );
    }
}

/// Selected TS exercises selector admission as well as endpoint emission;
/// serialize/round-trip the user config before generation, retaining the literal URL.
#[test]
fn selected_ip_control_url_survives_config_round_trip_and_generation() {
    for url in ["http://192.0.2.1:8080", "https://[2001:db8::1]:8443"] {
        let mut cfg = config_with_ts_control_url(url);
        cfg.selected_server_id = Some("ts1".into());
        let saved = serde_json::to_value(&cfg).unwrap();
        let restored: UserConfig = serde_json::from_value(saved).unwrap();
        let out =
            generate_sing_box_config_with_report(&restored, &BTreeMap::new(), &deps_default())
                .expect("规范 IP 控制面的选中 TS 节点应能生成");
        assert!(!out.invalid_nodes.iter().any(|node| node.id == "ts1"));
        let emitted = serde_json::to_value(&out.config).unwrap();
        assert!(emitted["endpoints"]
            .as_array()
            .unwrap()
            .iter()
            .any(|endpoint| endpoint["control_url"].as_str() == Some(url)));
    }
}

/// 造「detour 级联剔除」场景：naive 节点缺 cronet 被丢 → 链到它的 ss 节点 detour 死引用被剔。
/// 返回 (config, deps)。selected 是独立的合法 vless（保证生成成功、剔除的是非选中节点）。
fn config_with_cascade_invalid() -> (UserConfig, GenerateConfigDeps) {
    use crate::user_config::protocol_settings::{NaiveSettings, ShadowsocksSettings};
    let selected = ServerConfig {
        id: "sel".into(),
        name: "SEL".into(),
        protocol: Protocol::Vless,
        address: "sel.example.com".into(),
        port: 443,
        uuid: Some("u".into()),
        security: Some(SecurityMode::Tls),
        ..Default::default()
    };
    // naive 节点：deps.has_cronet=false 时在 build_outbounds 里被 `continue` 丢弃（不进 outbounds）。
    let naive = ServerConfig {
        id: "nv".into(),
        name: "NAIVE".into(),
        protocol: Protocol::Naive,
        address: "nv.example.com".into(),
        port: 443,
        naive_settings: Some(NaiveSettings { use_http3: None }),
        ..Default::default()
    };
    // ss 节点：detour 指向被丢的 naive → detour 死引用 → 被 prune 剔除 + 记进 gate_invalid_nodes。
    let chained = ServerConfig {
        id: "ch".into(),
        name: "CHAINED".into(),
        protocol: Protocol::Shadowsocks,
        address: "ch.example.com".into(),
        port: 8388,
        detour: Some("nv".into()),
        shadowsocks_settings: Some(Box::new(ShadowsocksSettings {
            method: "aes-256-gcm".into(),
            password: "p".into(),
            ..Default::default()
        })),
        ..Default::default()
    };
    let config = UserConfig {
        servers: vec![selected, naive, chained],
        selected_server_id: Some("sel".into()),
        proxy_mode: ProxyMode::Smart,
        proxy_mode_type: ProxyModeType::SystemProxy,
        ..Default::default()
    };
    let mut deps = deps_default();
    deps.has_cronet = false; // 逼 naive 节点被丢
    (config, deps)
}

#[test]
fn report_surfaces_cascade_invalid_node_with_id_tag_reason() {
    let (config, deps) = config_with_cascade_invalid();
    let outcome = generate_sing_box_config_with_report(&config, &BTreeMap::new(), &deps).unwrap();
    // 「ch」经 nv 的死 detour 被剔 → 必须现身报告，且带 id / 非空 tag / detour-cascade reason。
    // 这一断言锁死的是 generate.rs 末尾「把 gate_invalid_nodes 映射成 InvalidNode」那段接线：
    // 删掉那段 → invalid_nodes 恒空 → 本测转红（变异验证见 report_empty_when_no_invalid_nodes 反面）。
    assert_eq!(outcome.invalid_nodes.len(), 1, "恰一个级联剔除节点");
    let n = &outcome.invalid_nodes[0];
    assert_eq!(n.id, "ch", "记录被剔的引用方 id");
    assert!(!n.tag.is_empty(), "tag 取自剔除前的 id_to_tag_map，非空");
    assert_eq!(n.reason, INVALID_REASON_DETOUR_CASCADE, "成因=detour 级联");
    // 被丢的 naive 本身不进报告（它是 continue 跳过，非 prune 剔除，无 gate 记录）——
    // 报告只含「因死引用被主动剔」的节点，语义与前端 tooltip 一致。
    assert!(
        !outcome.invalid_nodes.iter().any(|x| x.id == "nv"),
        "naive 被 continue 丢弃，不计入 gate 剔除报告"
    );
    // config 本身仍生成成功（选中节点合法）。
    assert!(!outcome.config.outbounds.is_empty());
}

#[test]
fn report_empty_when_no_invalid_nodes() {
    // 全合法配置 → 报告空 Vec（**有意义的空**：渲染端据此清陈旧标灰）。
    let outcome =
        generate_sing_box_config_with_report(&base_config(), &BTreeMap::new(), &deps_default())
            .unwrap();
    assert!(
        outcome.invalid_nodes.is_empty(),
        "无非法节点时报告为空（非 None，是空 Vec）"
    );
}

#[test]
fn wrapper_and_report_produce_identical_config() {
    // `generate_sing_box_config` 是 `_with_report` 的薄 wrapper → 二者 config 必须逐字节同源
    // （证「多返回一个副产物」没有派生出第二条生成路径）。
    let (config, deps) = config_with_cascade_invalid();
    let via_wrapper = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
    let via_report = generate_sing_box_config_with_report(&config, &BTreeMap::new(), &deps)
        .unwrap()
        .config;
    assert_eq!(
        serde_json::to_value(&via_wrapper).unwrap(),
        serde_json::to_value(&via_report).unwrap(),
        "wrapper 与 report 入口生成的 config 必须完全一致"
    );
}

#[test]
fn generate_returns_full_config_with_required_sections() {
    let cfg = base_config();
    let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default()).unwrap();
    // log/dns/inbounds/outbounds/route/experimental 恒存在。
    assert!(!result.inbounds.is_empty(), "inbounds non-empty");
    assert!(!result.outbounds.is_empty(), "outbounds non-empty");
    assert!(result.dns.is_some(), "dns present");
    assert!(result.route.is_some(), "route present");
    assert!(result.experimental.is_some(), "experimental present");
    // services 未注入（has_management_api=false）。
    assert!(result.services.is_none());
}

#[test]
fn cache_file_has_polaris_brand_id_and_store_flags() {
    let result =
        generate_sing_box_config(&base_config(), &BTreeMap::new(), &deps_default()).unwrap();
    let cache = result
        .experimental
        .as_ref()
        .unwrap()
        .cache_file
        .as_ref()
        .unwrap();
    assert!(cache.enabled);
    assert_eq!(cache.path, "/fake/cache.db");
    assert_eq!(cache.cache_id.as_deref(), Some("polaris-dns-v2"));
    assert_eq!(cache.store_fakeip, Some(true));
    assert_eq!(cache.store_dns, Some(true));
}

#[test]
fn direct_selection_skips_server_validation() {
    // __direct__ 哨兵 → 不校验 selectedServer（即使 servers 空也不报错）。
    let mut cfg = base_config();
    cfg.selected_server_id = Some("__direct__".into());
    let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default());
    assert!(result.is_ok(), "直连哨兵不报错");
}

/// __block__ 哨兵同样豁免 selectedServer 校验 —— 漏了这条，选阻断后**根本起不了核**
/// （报 "Selected server not found"），而 UI 那侧只会显示一个点了没反应的按钮。
///
/// 变异锁：把 `is_sentinel_selection` 换回 `is_direct_selection` → 转红。
#[test]
fn block_selection_skips_server_validation() {
    let mut cfg = base_config();
    cfg.selected_server_id = Some("__block__".into());
    let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default());
    assert!(result.is_ok(), "阻断哨兵不报错: {:?}", result.err());
}

/// 零节点 + 阻断哨兵也必须能生成（阻断出口不需要任何节点承载）。
#[test]
fn block_selection_generates_with_zero_servers() {
    let mut cfg = base_config();
    cfg.servers = vec![];
    cfg.selected_server_id = Some("__block__".into());
    let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default());
    assert!(result.is_ok(), "零节点阻断不报错: {:?}", result.err());
}

#[test]
fn missing_selected_server_returns_error() {
    let mut cfg = base_config();
    cfg.selected_server_id = Some("nonexistent".into());
    let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default());
    assert_eq!(result.unwrap_err(), "Selected server not found");
}

#[test]
fn naive_without_cronet_returns_unavailable_error() {
    // 选中 naive 节点 + has_cronet=false → Err（不静默切节点）。
    let mut cfg = base_config();
    cfg.servers[0].protocol = Protocol::Naive;
    cfg.servers[0].name = "NaiveNode".into();
    let mut deps = deps_default();
    deps.has_cronet = false;
    let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps);
    let err = result.unwrap_err();
    assert!(err.contains("NaiveNode"), "错误含节点名");
    assert!(err.contains("libcronet"), "错误含 libcronet 原因");
}

#[test]
fn naive_without_cronet_copy_failed_branch() {
    let mut cfg = base_config();
    cfg.servers[0].protocol = Protocol::Naive;
    cfg.servers[0].name = "N".into();
    let mut deps = deps_default();
    deps.has_cronet = false;
    deps.cronet_copy_failed = true;
    let err = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps).unwrap_err();
    assert!(err.contains("拷贝到核心目录失败"), "copy-failed 文案");
}

#[test]
fn naive_without_cronet_darwin_branch() {
    let mut cfg = base_config();
    cfg.servers[0].protocol = Protocol::Naive;
    cfg.servers[0].name = "N".into();
    let mut deps = deps_default();
    deps.has_cronet = false;
    deps.platform = "darwin".into();
    let err = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps).unwrap_err();
    assert!(err.contains("macOS"), "darwin 文案");
}

#[test]
fn naive_with_cronet_is_usable() {
    // naive + has_cronet=true → 可用（isNodeUsable 通过）。
    let mut cfg = base_config();
    cfg.servers[0].protocol = Protocol::Naive;
    let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default());
    assert!(result.is_ok(), "naive + cronet 可用");
}

#[test]
fn snapshots_emit_native_policy_without_runtime_listener() {
    let result =
        generate_sing_box_config(&base_config(), &BTreeMap::new(), &deps_default()).unwrap();
    let dns = result.dns.as_ref().unwrap();
    assert!(dns
        .rules
        .as_ref()
        .unwrap()
        .iter()
        .any(|r| r.resolver_policy.as_deref() == Some(crate::node_dns::POLICY)));
    assert!(!dns
        .servers
        .iter()
        .any(|s| s.server.as_deref() == Some("127.0.0.1")));
}

#[test]
fn saved_explicit_disable_keeps_single_resolver() {
    let mut cfg = base_config();
    cfg.dns_config = Some(crate::user_config::dns_config::DnsConfig {
        resolve_node_domains_ahead: Some(false),
        ..Default::default()
    });
    let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default()).unwrap();
    assert!(result
        .dns
        .unwrap()
        .rules
        .unwrap()
        .iter()
        .all(|r| r.resolver_policy.is_none()));
}

#[test]
fn native_policy_is_referenced_only_by_node_dial_resolution() {
    let deps = deps_default();
    let result = generate_sing_box_config(&base_config(), &BTreeMap::new(), &deps).unwrap();

    let node_outbound = result
        .outbounds
        .iter()
        .find(|outbound| outbound.server.as_deref() == Some("hk.example.com"))
        .expect("节点出站应存在");
    assert_eq!(
        node_outbound.domain_resolver,
        Some(crate::node_dns::resolver())
    );

    let node_dns_rule = result
        .dns
        .as_ref()
        .unwrap()
        .rules
        .as_ref()
        .unwrap()
        .iter()
        .find(|rule| {
            matches!(&rule.rule_set, Some(OneOrMany::One(tag)) if tag == NODE_DOMAINS_RULE_SET_TAG)
        })
        .expect("节点域名 DNS 规则应存在");
    assert_eq!(node_dns_rule.server.as_deref(), Some("dns-domestic"));
    assert!(result
        .dns
        .as_ref()
        .unwrap()
        .rules
        .as_ref()
        .unwrap()
        .iter()
        .all(|rule| rule.server.as_deref() != Some("dns-node-race")));
}

/// 订阅只换节点域名：DNS 段逐字节不变，域名只落在 inline rule_set，rule1 未被悬空剪枝。
#[test]
fn node_domain_change_leaves_dns_section_unchanged() {
    let deps = deps_default();
    let before = base_config();
    let mut after = base_config();
    after.servers[0].address = "jp.example.com".into();
    let generate =
        |config: &UserConfig| generate_sing_box_config(config, &BTreeMap::new(), &deps).unwrap();
    let (old, new) = (generate(&before), generate(&after));
    assert_eq!(
        serde_json::to_string(&old.dns).unwrap(),
        serde_json::to_string(&new.dns).unwrap()
    );
    assert!(new
        .dns
        .as_ref()
        .unwrap()
        .rules
        .as_ref()
        .unwrap()
        .iter()
        .any(|rule| {
            matches!(&rule.rule_set, Some(OneOrMany::One(tag)) if tag == NODE_DOMAINS_RULE_SET_TAG)
        }));
    let set = new
        .route
        .as_ref()
        .unwrap()
        .rule_set
        .as_ref()
        .unwrap()
        .iter()
        .find(|set| set.tag == NODE_DOMAINS_RULE_SET_TAG)
        .expect("节点域名 inline rule_set 应存在");
    assert_eq!(
        serde_json::to_value(set).unwrap(),
        serde_json::json!({
            "tag": NODE_DOMAINS_RULE_SET_TAG,
            "type": "inline",
            "rules": [{
                "domain": ["jp.example.com"],
                "domain_suffix": ["jp.example.com", ".jp.example.com"],
            }],
        })
    );
}

/// 取 DNS 直连放行规则的端口集（`ip_cidr` 含引导 DNS + route→direct 的那条）。
fn dns_direct_ports(result: &SingBoxConfig) -> Vec<u32> {
    let route = result.route.as_ref().expect("route 必在");
    let rule = route
        .rules
        .iter()
        .find(|r| {
            r.outbound.as_deref() == Some("direct")
                && r.ip_cidr
                    .as_ref()
                    .is_some_and(|c| c.contains(&"223.5.5.5/32".to_string()))
        })
        .expect("DNS 直连放行规则必存在");
    match rule.port.as_ref().expect("该规则必带端口集") {
        crate::singbox::OneOrMany::One(p) => vec![*p],
        crate::singbox::OneOrMany::Many(v) => v.clone(),
    }
}

#[test]
fn native_dns_keeps_only_independent_bootstrap_route_exemptions() {
    let result =
        generate_sing_box_config(&base_config(), &BTreeMap::new(), &deps_default()).unwrap();
    assert_eq!(dns_direct_ports(&result), vec![53, 443]);
}

#[test]
fn native_custom_upstream_does_not_add_route_exemptions() {
    let mut cfg = base_config();
    cfg.dns_config = Some(crate::user_config::dns_config::DnsConfig {
        node_resolver_pool: Some(vec!["custom".into()]),
        node_resolver_custom: Some(vec![crate::user_config::dns_config::CustomDnsUpstream {
            id: "custom".into(),
            spec: "https://9.9.9.9:8443/q".into(),
        }]),
        ..Default::default()
    });
    let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default()).unwrap();
    assert_eq!(dns_direct_ports(&result), vec![53, 443]);
    assert!(result
        .dns
        .unwrap()
        .servers
        .iter()
        .any(|s| s.server_port == Some(8443) && s.detour.is_none()));
}

#[test]
fn endpoints_injected_when_present() {
    // WireGuard 节点 → pendingEndpoints 非空 → 顶层 endpoints 注入。
    let mut cfg = base_config();
    cfg.servers[0] = ServerConfig {
        id: "wg1".into(),
        name: "WARP".into(),
        protocol: Protocol::Wireguard,
        address: "engage.cloudflareclient.com".into(),
        port: 2408,
        wireguard_settings: Some(Box::new(
            crate::user_config::server_config::WireGuardSettings {
                private_key: Some("priv".into()),
                local_address: vec!["172.16.0.2/32".into()],
                peer_public_key: Some("pub".into()),
                ..Default::default()
            },
        )),
        ..Default::default()
    };
    cfg.selected_server_id = Some("wg1".into());
    let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default()).unwrap();
    assert!(
        result.endpoints.is_some(),
        "WireGuard 节点 → endpoints 注入顶层"
    );
    assert!(!result.endpoints.as_ref().unwrap().is_empty());
}

fn mesh_policy_config() -> UserConfig {
    let mut cfg = base_config();
    cfg.servers[0] = ServerConfig {
        id: "wg1".into(),
        name: "Mesh".into(),
        protocol: Protocol::Wireguard,
        address: "peer.example.com".into(),
        port: 51820,
        wireguard_settings: Some(Box::new(
            crate::user_config::server_config::WireGuardSettings {
                private_key: Some("priv".into()),
                local_address: vec!["10.8.0.1/32".into()],
                peer_public_key: Some("pub".into()),
                ..Default::default()
            },
        )),
        ..Default::default()
    };
    cfg.selected_server_id = Some("wg1".into());
    cfg
}

/// 无显式入站策略时，五种会由内核映射本机地址到 loopback 的 userspace endpoint
/// 必须在完整生成产物中得到 *仅限该 inbound* 的双栈本机出口。
#[test]
fn legacy_userspace_mesh_local_mapping_is_inbound_scoped_and_independent_of_lan_bypass() {
    use crate::user_config::protocol_settings::{
        OpenconnectSettings, OpenvpnClientSettings, OpenvpnTlsSettings,
    };
    use crate::user_config::server_config::{TailscaleSettings, WireGuardSettings};

    for protocol in [
        Protocol::Wireguard,
        Protocol::Tailscale,
        Protocol::Openconnect,
        Protocol::OpenvpnClient,
        Protocol::MasqueClient,
    ] {
        for bypass_lan in [false, true] {
            let mut cfg = base_config();
            cfg.bypass_lan = Some(bypass_lan);
            cfg.bypass_lan_list = Some(vec!["10.42.0.0/16".into()]);
            let mut mesh = ServerConfig {
                id: "mesh1".into(),
                name: "Mesh".into(),
                protocol,
                address: "mesh.example.com".into(),
                port: 443,
                ..Default::default()
            };
            match protocol {
                Protocol::Wireguard => {
                    mesh.wireguard_settings = Some(Box::new(WireGuardSettings {
                        private_key: Some("priv".into()),
                        peer_public_key: Some("pub".into()),
                        local_address: vec!["10.8.0.1/32".into()],
                        ..Default::default()
                    }));
                }
                Protocol::Tailscale => {
                    mesh.tailscale_settings = Some(Box::new(TailscaleSettings::default()));
                }
                Protocol::Openconnect => {
                    mesh.openconnect_settings = Some(Box::new(OpenconnectSettings {
                        server: Some("mesh.example.com:443".into()),
                        ..Default::default()
                    }));
                }
                Protocol::OpenvpnClient => {
                    mesh.openvpn_client_settings = Some(Box::new(OpenvpnClientSettings {
                        server: Some("mesh.example.com".into()),
                        server_port: Some(443),
                        tls: Some(OpenvpnTlsSettings::default()),
                        ..Default::default()
                    }));
                }
                Protocol::MasqueClient => {}
                _ => unreachable!(),
            }
            cfg.servers.push(mesh);
            let output = serde_json::to_value(
                generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default()).unwrap(),
            )
            .unwrap();
            assert!(output["route"].get("local_endpoint_inbound").is_none());
            let endpoints = output["endpoints"].as_array().expect("emitted endpoints");
            assert_eq!(endpoints.len(), 1, "{protocol:?}, bypass_lan={bypass_lan}");
            let tag = endpoints[0]["tag"].as_str().unwrap();
            let route = output["route"]["rules"].as_array().unwrap();
            assert_eq!(route[0]["action"], "reject");
            assert_eq!(route[0]["rules"][0]["inbound"], serde_json::json!([tag]));
            assert_eq!(route[0]["rules"][1]["invert"], true);
            assert_eq!(
                route[0]["rules"][1]["ip_cidr"],
                serde_json::json!(["127.0.0.1/32", "::1/128"])
            );
            let hijack = route
                .iter()
                .position(|rule| {
                    rule["action"] == "hijack-dns" && rule["port"] == serde_json::json!([53])
                })
                .expect("generic DNS hijack must remain before legacy local route");
            let dns_service = route
                .iter()
                .position(|rule| {
                    rule["inbound"] == serde_json::json!([tag])
                        && rule["port"] == serde_json::json!([53])
                        && rule["outbound"] == "direct"
                })
                .unwrap();
            assert!(dns_service < hijack);
            let local_index = route
                .iter()
                .position(|rule| {
                    rule["inbound"] == serde_json::json!([tag]) && rule.get("port").is_none()
                })
                .expect("legacy local fallback must be emitted for this endpoint");
            assert!(
                hijack < local_index,
                "DNS hijack must precede local fallback"
            );
            let local = &route[local_index];
            assert_eq!(local["inbound"], serde_json::json!([tag]));
            assert_eq!(
                local["ip_cidr"],
                serde_json::json!(["127.0.0.1/32", "::1/128"])
            );
            assert_eq!(local["action"], "route");
            assert_eq!(local["outbound"], "direct");
            assert!(local.get("source_ip_cidr").is_none());
            assert_eq!(
                route
                    .iter()
                    .filter(|rule| rule["inbound"] == serde_json::json!([tag]))
                    .count(),
                2,
                "{protocol:?}: only DNS and local-service delivery apply"
            );
            assert!(
                output["dns"]["rules"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .all(|rule| rule["inbound"] != serde_json::json!([tag])),
                "{protocol:?}: legacy DNS routing must remain unchanged"
            );
        }
    }
}

#[test]
fn legacy_mesh_local_fallback_preserves_user_destination_reject_precedence() {
    let mut cfg = mesh_policy_config();
    cfg.custom_rules.push(Rule {
        id: "deny-local-v6".into(),
        type_field: RuleType::IpCidr,
        values: vec!["::1/128".into()],
        conditions: None,
        combine_mode: None,
        effects: None,
        action: RuleAction::Block,
        enabled: true,
        bypass_fakeip: None,
        target_server_id: None,
        target_auto_select: None,
        remarks: None,
        tls_spoof: None,
        tls_spoof_method: None,
        network_profile_id: None,
    });
    let output = serde_json::to_value(
        generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default()).unwrap(),
    )
    .unwrap();
    let tag = output["endpoints"][0]["tag"].as_str().unwrap();
    let route = output["route"]["rules"].as_array().unwrap();
    let hijack = route
        .iter()
        .position(|rule| rule["action"] == "hijack-dns" && rule["port"] == serde_json::json!([53]))
        .unwrap();
    let deny = route
        .iter()
        .position(|rule| {
            rule["action"] == "reject" && rule["ip_cidr"] == serde_json::json!(["::1/128"])
        })
        .expect("user ::1 reject must be generated");
    let local = route
        .iter()
        .position(|rule| rule["inbound"] == serde_json::json!([tag]) && rule.get("port").is_none())
        .expect("legacy endpoint fallback must be generated");
    assert!(
        hijack < deny && deny < local,
        "DNS and user deny must win before fallback"
    );
    assert_eq!(
        route[local]["ip_cidr"],
        serde_json::json!(["127.0.0.1/32", "::1/128"])
    );
    assert_eq!(route[local]["outbound"], "direct");
}

#[test]
fn legacy_mesh_local_mapping_is_absent_for_warp_and_unemitted_endpoints() {
    // WARP 虽同为 WG endpoint，却是全隧道出口，不是可反向访问的 mesh 节点。
    let mut warp = mesh_policy_config();
    warp.servers[0].address = "engage.cloudflareclient.com".into();
    let warp = serde_json::to_value(
        generate_sing_box_config(&warp, &BTreeMap::new(), &deps_default()).unwrap(),
    )
    .unwrap();
    assert_eq!(warp["endpoints"][0]["type"], "wireguard");
    let warp_tag = warp["endpoints"][0]["tag"].as_str().unwrap();
    assert!(warp["route"]["rules"]
        .as_array()
        .unwrap()
        .iter()
        .all(|rule| { rule["inbound"] != serde_json::json!([warp_tag]) }));

    // MASQUE path 非法时节点被剪枝，不能为未发射 tag 留下孤儿直连规则。
    let mut invalid = base_config();
    invalid.servers.push(ServerConfig {
        id: "mq1".into(),
        name: "MQ".into(),
        protocol: Protocol::MasqueClient,
        address: "mq.example.com".into(),
        port: 443,
        masque_client_settings: Some(Box::new(
            serde_json::from_value(serde_json::json!({"path":"invalid"})).unwrap(),
        )),
        ..Default::default()
    });
    let invalid = serde_json::to_value(
        generate_sing_box_config(&invalid, &BTreeMap::new(), &deps_default()).unwrap(),
    )
    .unwrap();
    assert!(invalid["endpoints"].is_null());
    assert!(invalid["route"]["rules"]
        .as_array()
        .unwrap()
        .iter()
        .all(|rule| { rule["inbound"] != serde_json::json!(["MQ"]) }));
}

#[test]
fn mesh_advertised_subnets_reach_services_before_dns_and_exit_rules() {
    use crate::user_config::server_config::{MeshInboundPolicy, TailscaleSettings};
    let mut cfg = base_config();
    cfg.proxy_mode_type = ProxyModeType::Tun;
    cfg.servers.push(ServerConfig {
        id: "router".into(),
        name: "Subnet".into(),
        protocol: Protocol::Tailscale,
        tailscale_settings: Some(Box::new(TailscaleSettings {
            advertise_routes: vec![
                "10.20.0.0/24".into(),
                "fd12::/64".into(),
                "10.10.10.10/0".into(),
                "0:0:0:0:0:0:0:0/0".into(),
                "0.0.0.0/0".into(),
                "::/0".into(),
            ],
            routes: vec!["10.30.0.0/24".into()],
            ..Default::default()
        })),
        ..Default::default()
    });
    let mut deps = deps_default();
    for platform in ["linux", "darwin", "win32", "ios", "android"] {
        deps.platform = platform.into();
        let built = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps).unwrap();
        let route = built.route.unwrap();
        let tag = &built.endpoints.as_ref().unwrap()[0].tag;
        let native_host = matches!(platform, "darwin" | "ios");
        if native_host {
            assert!(route.local_endpoint_inbound.is_empty(), "{platform}");
        } else {
            assert_eq!(route.local_endpoint_inbound, [tag.as_str()]);
        }
        let hosts: Vec<_> = route
            .rules
            .iter()
            .filter(|r| r.inbound == Some(crate::singbox::OneOrMany::Many(vec![tag.clone()])))
            .filter_map(|r| r.override_address.as_deref())
            .collect();
        if native_host {
            assert!(hosts.is_empty(), "{platform}");
        } else {
            assert_eq!(hosts, ["172.19.0.1", "fdfe:dcba:9876::1"], "{platform}");
        }
        assert_eq!(
            serde_json::to_value(&route.rules[0]).unwrap(),
            serde_json::json!({"inbound":[tag], "ip_cidr":["10.20.0.0/24", "fd12::/64"],
                "network":["tcp","udp"],"action":"route","outbound":"direct"}),
            "{platform}"
        );
    }
    for (kind, routes) in [
        ("tailscale", serde_json::json!(["10.20.0.0/24", "::/0"])),
        ("masque-client", serde_json::json!("10.20.0.0/24")),
    ] {
        let mut custom = cfg.clone();
        *custom.servers.last_mut().unwrap() = serde_json::from_value(serde_json::json!({
            "id":"router", "name":"Subnet", "protocol":"custom",
            "customSettings":{"isEndpoint":true, "outbound":{
                "type":kind, "advertise_routes":routes, "system":true
            }}
        }))
        .unwrap();
        let built = generate_sing_box_config(&custom, &BTreeMap::new(), &deps).unwrap();
        assert_eq!(
            built.route.unwrap().rules[0].ip_cidr.as_deref().unwrap(),
            ["10.20.0.0/24"]
        );
        let node = &built.endpoints.as_ref().unwrap()[0];
        assert_eq!(node.extra["advertise_routes"], routes);
        assert!(!node.extra.contains_key("system"));
    }
    cfg.servers.last_mut().unwrap().mesh_inbound_policy = Some(MeshInboundPolicy::Block);
    let built = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps).unwrap();
    assert_eq!(
        built.route.unwrap().rules[0].action.as_deref(),
        Some("reject")
    );
}

#[test]
fn mesh_forward_switch_only_changes_the_requested_subnets() {
    let mut cfg = mesh_policy_config();
    let project = |config: &UserConfig| {
        generate_sing_box_config(config, &BTreeMap::new(), &deps_default())
            .unwrap()
            .route
            .unwrap()
            .rules
    };
    let original = project(&cfg);
    let fingerprint = crate::builder::orchestration::server_fingerprint;
    let initial = fingerprint(&cfg.servers[0]);
    let targets = ["10.20.0.0/24", "fd12::/64"];
    for forward in [true, false] {
        let stored = serde_json::json!({"mode":"services","forward":forward,"targetCidrs":targets});
        cfg.servers[0].mesh_inbound_policy = Some(serde_json::from_value(stored.clone()).unwrap());
        assert_eq!(fingerprint(&cfg.servers[0]) != initial, forward);
        let mut rules = project(&cfg);
        if forward {
            let rule = rules.remove(0);
            assert_eq!(rule.outbound.as_deref(), Some("direct"));
            assert_eq!(rule.ip_cidr.unwrap(), targets);
        }
        assert_eq!(
            serde_json::to_value(rules).unwrap(),
            serde_json::to_value(&original).unwrap()
        );
        assert_eq!(
            serde_json::to_value(&cfg.servers[0]).unwrap()["meshInboundPolicy"],
            stored
        );
        let mut mq = cfg.clone();
        mq.servers[0].protocol = Protocol::MasqueClient;
        mq.servers[0].wireguard_settings = None;
        let node = generate_sing_box_config(&mq, &BTreeMap::new(), &deps_default())
            .unwrap()
            .endpoints
            .unwrap()
            .remove(0);
        assert_eq!(node.advertise_routes.is_some(), forward);
        assert_eq!(node.on_demand.unwrap_or_default(), !forward);
    }

    // A restrictive MASQUE grant also needs a route advertisement, but not a default route.
    cfg.servers[0].protocol = Protocol::MasqueClient;
    cfg.servers[0].wireguard_settings = None;
    cfg.servers[0].mesh_inbound_policy = Some(
        serde_json::from_value(serde_json::json!({
            "mode":"allowlist","rules":[{"sourceCidrs":["10.42.0.1/32"],"network":"udp",
            "ports":["53"],"target":"forward","targetCidrs":["10.20.0.0/24","::/0"]}]
        }))
        .unwrap(),
    );
    let narrowed = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default()).unwrap();
    assert_eq!(
        narrowed.endpoints.unwrap()[0]
            .advertise_routes
            .as_deref()
            .unwrap(),
        ["10.20.0.0/24"]
    );
}

#[test]
fn mesh_policy_heads_generated_route_and_dns_with_scope_separation() {
    use crate::user_config::server_config::MeshInboundPolicy;
    let mut cfg = mesh_policy_config();
    cfg.proxy_mode_type = ProxyModeType::Tun;
    cfg.servers[0].mesh_inbound_policy = Some(
        serde_json::from_value(serde_json::json!({
            "mode":"allowlist", "rules":[
                {"sourceCidrs":[" 10.8.0.2/32 "], "network":"tcp", "ports":["8080"], "target":"local"},
                {"sourceCidrs":["10.8.0.2/32"], "network":"both", "ports":["80-90"],
                 "target":"forward", "targetCidrs":[" 0.0.0.0/0 ", "::/0"]}
            ]
        })).unwrap()
    );
    let built = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default()).unwrap();
    let output = serde_json::to_value(built).unwrap();
    let tag = output["endpoints"][0]["tag"].as_str().unwrap();
    assert_eq!(
        output["route"]["local_endpoint_inbound"],
        serde_json::json!([tag])
    );
    let route = output["route"]["rules"].as_array().unwrap();
    assert_eq!(route[0]["inbound"][0], tag);
    assert_eq!(route[0]["action"], "route");
    assert_eq!(route[0]["outbound"], "direct");
    assert_eq!(route[0]["source_ip_cidr"][0], "10.8.0.2/32");
    assert_eq!(route[0]["ip_cidr"][0], "127.0.0.1/32");
    assert!(
        !route[0]["ip_cidr"]
            .as_array()
            .unwrap()
            .iter()
            .any(|cidr| cidr == "127.0.0.0/8"),
        "本机 grant 不应开放其他 127/8 别名"
    );
    assert_eq!(route[1]["action"], "reject");
    assert!(route[1]["ip_cidr"]
        .as_array()
        .unwrap()
        .iter()
        .any(|cidr| cidr == "::ffff:127.0.0.0/104"));
    assert!(route[1]["ip_cidr"]
        .as_array()
        .unwrap()
        .iter()
        .any(|cidr| cidr == "::ffff:0.0.0.0/128"));
    assert_eq!(route[2]["action"], "route");
    assert_eq!(route[2]["ip_cidr"][0], "0.0.0.0/0");
    assert_eq!(route[3]["action"], "reject");
    assert!(route[3].get("ip_cidr").is_none());
    assert_eq!(
        route
            .iter()
            .filter(|rule| rule["inbound"] == serde_json::json!([tag]))
            .count(),
        4,
        "显式 allowlist 不得额外落入无 source/port 的 legacy 回环放行"
    );
    assert_eq!(output["dns"]["rules"][0]["inbound"][0], tag);
    assert_eq!(output["dns"]["rules"][0]["action"], "reject");
    assert_eq!(output["dns"]["rules"][0]["method"], "default");
    assert_eq!(output["dns"]["rules"][0]["no_drop"], true);

    cfg.servers[0].mesh_inbound_policy = Some(MeshInboundPolicy::Block);
    let blocked = serde_json::to_value(
        generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default()).unwrap(),
    )
    .unwrap();
    assert_eq!(blocked["route"]["rules"][0]["action"], "reject");
    assert!(blocked["route"]["rules"][0].get("ip_cidr").is_none());
    let blocked_tag = blocked["endpoints"][0]["tag"].as_str().unwrap();
    assert_eq!(
        blocked["route"]["local_endpoint_inbound"],
        serde_json::json!([blocked_tag])
    );
    assert_eq!(
        blocked["route"]["rules"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|rule| rule["inbound"] == serde_json::json!([blocked_tag]))
            .count(),
        1,
        "显式 block 后不得再有 legacy 回环放行"
    );
}

#[test]
fn mesh_legacy_settings_use_userspace_and_keep_inbound_restrictions() {
    let mut cfg = mesh_policy_config();
    cfg.proxy_mode_type = ProxyModeType::Tun;
    let mut old = serde_json::to_value(&cfg.servers[0]).unwrap();
    old["wireguardSettings"]["reverseMesh"] = serde_json::json!(true);
    old["meshInboundPolicy"] = serde_json::json!({"mode":"block"});
    cfg.servers[0] = serde_json::from_value(old).unwrap();
    for id in ["ts1", "ts2"] {
        cfg.servers.push(
            serde_json::from_value(serde_json::json!({
                "id":id, "name":id, "protocol":"tailscale",
                "tailscaleSettings":{"reverseMesh":true}
            }))
            .unwrap(),
        );
    }
    let built = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default()).unwrap();
    let endpoints = built.endpoints.unwrap();
    assert_eq!(endpoints.len(), 3);
    for ep in &endpoints {
        let wire = serde_json::to_value(ep).unwrap();
        assert_ne!(wire.get("system"), Some(&serde_json::Value::Bool(true)));
        for key in ["system_interface", "system_interface_name", "name"] {
            assert!(wire.get(key).is_none(), "{key}");
        }
    }
    let route = built.route.unwrap();
    assert_eq!(
        route.local_endpoint_inbound,
        endpoints
            .iter()
            .map(|ep| ep.tag.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(route.rules[0].action.as_deref(), Some("reject"));
}

// ══════════════════════════════════════════════════════════════════════════
// endpoint 前置代理（detour）—— 对 上游的**有意偏离**（上游 三个组网表单与
// `SingBoxEndpoint` 类型都没有 detour）。语义实测与「WG 需 UDP 转发」见
// `singbox/endpoint.rs` 的 `Endpoint::detour`。
//
// 三条门都断言**序列化后的 JSON**（不是 struct 字段），因为这一整条接线的失效模式就是
// 「struct 上有值、serde 把它丢了」——`Endpoint` 结构体本轮之前根本没有这个字段，
// WarpDialog 那个 select 写进 `server.detour` 后在生成侧被静默丢弃，是个装饰开关。
// ══════════════════════════════════════════════════════════════════════════

/// 三种 endpoint（普通 WG / WARP / Tailscale）＋一个代理节点，前三者 detour 全指向后者。
/// selected 另取一个独立 vless，保证生成成功、被测的三个都是非选中节点。
fn config_with_three_endpoint_detours() -> UserConfig {
    use crate::user_config::server_config::{TailscaleSettings, WireGuardSettings};
    let selected = ServerConfig {
        id: "sel".into(),
        name: "SEL".into(),
        protocol: Protocol::Vless,
        address: "sel.example.com".into(),
        port: 443,
        uuid: Some("u".into()),
        security: Some(SecurityMode::Tls),
        ..Default::default()
    };
    // 前置代理本体（detour 目标）。
    let front = ServerConfig {
        id: "front".into(),
        name: "FRONT".into(),
        protocol: Protocol::Vless,
        address: "front.example.com".into(),
        port: 443,
        uuid: Some("u".into()),
        security: Some(SecurityMode::Tls),
        ..Default::default()
    };
    let wg = ServerConfig {
        id: "wg1".into(),
        name: "WG".into(),
        protocol: Protocol::Wireguard,
        address: "wg.example.com".into(),
        port: 51820,
        detour: Some("front".into()),
        wireguard_settings: Some(Box::new(WireGuardSettings {
            private_key: Some("priv".into()),
            peer_public_key: Some("pub".into()),
            local_address: vec!["10.0.0.2/32".into()],
            allow_internet: Some(true),
            ..Default::default()
        })),
        ..Default::default()
    };
    // WARP：判据是端点域名（`domain/warp.ts` / `crate::warp::is_warp_server`），不是名字。
    let warp = ServerConfig {
        id: "warp1".into(),
        name: "WARP".into(),
        protocol: Protocol::Wireguard,
        address: "engage.cloudflareclient.com".into(),
        port: 2408,
        detour: Some("front".into()),
        wireguard_settings: Some(Box::new(WireGuardSettings {
            private_key: Some("priv".into()),
            peer_public_key: Some("pub".into()),
            local_address: vec!["172.16.0.2/32".into()],
            allow_internet: Some(true),
            ..Default::default()
        })),
        ..Default::default()
    };
    let ts = ServerConfig {
        id: "ts1".into(),
        name: "TS".into(),
        protocol: Protocol::Tailscale,
        detour: Some("front".into()),
        tailscale_settings: Some(Box::new(TailscaleSettings {
            exit_node: Some("exit-peer".into()),
            ..Default::default()
        })),
        ..Default::default()
    };
    UserConfig {
        servers: vec![selected, front, wg, warp, ts],
        selected_server_id: Some("sel".into()),
        proxy_mode: ProxyMode::Smart,
        proxy_mode_type: ProxyModeType::SystemProxy,
        ..Default::default()
    }
}

/// 【门 ①】三种 endpoint 的 detour 都真的落进生成的 JSON，且值 = 前置代理的 **outbound tag**。
///
/// 期望 tag 不写死字面量，而是从产物里按 `server` 地址反查那个 outbound 的 tag ——
/// 手拼 `"proxy-front"` 会在 `build_id_to_tag_map` 改命名规则时静默变成一条永假的断言。
#[test]
fn endpoint_detour_lands_in_generated_json() {
    let cfg = config_with_three_endpoint_detours();
    let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default()).unwrap();
    let json = serde_json::to_value(&result).unwrap();

    let front_tag = json["outbounds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["server"] == "front.example.com")
        .and_then(|o| o["tag"].as_str())
        .expect("前置代理 outbound 必须在产物里")
        .to_string();

    let eps = json["endpoints"]
        .as_array()
        .expect("endpoints 必须注入顶层");
    assert_eq!(eps.len(), 3, "三个 endpoint 全发射，实得 {eps:?}");
    for want_type in ["wireguard", "tailscale"] {
        assert!(
            eps.iter().any(|e| e["type"] == want_type),
            "{want_type} endpoint 必须在产物里"
        );
    }
    for ep in eps {
        assert_eq!(
            ep["detour"].as_str(),
            Some(front_tag.as_str()),
            "endpoint「{}」的 detour 必须序列化进 JSON 且等于前置代理 tag",
            ep["tag"]
        );
    }
}

/// Unsupported endpoint targets must fail before any direct physical dial is emitted.
#[test]
fn endpoint_detour_target_endpoint_excluded() {
    use crate::user_config::server_config::{TailscaleSettings, WireGuardSettings};
    let mut cfg = base_config();
    cfg.servers.push(ServerConfig {
        id: "ts1".into(),
        name: "TS".into(),
        protocol: Protocol::Tailscale,
        tailscale_settings: Some(Box::new(TailscaleSettings::default())),
        ..Default::default()
    });
    cfg.servers.push(ServerConfig {
        id: "wg1".into(),
        name: "WG".into(),
        protocol: Protocol::Wireguard,
        address: "wg.example.com".into(),
        port: 51820,
        detour: Some("ts1".into()), // ← 目标是 endpoint
        wireguard_settings: Some(Box::new(WireGuardSettings {
            private_key: Some("priv".into()),
            peer_public_key: Some("pub".into()),
            local_address: vec!["10.0.0.2/32".into()],
            allow_internet: Some(true),
            ..Default::default()
        })),
        ..Default::default()
    });
    assert!(generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default()).is_err());
}

/// Explicit detours to OpenConnect endpoints must fail generation, never silently dial directly.
#[test]
fn detour_target_openconnect_excluded() {
    use crate::user_config::protocol_settings::OpenconnectSettings;
    let mut cfg = base_config();
    cfg.servers.push(ServerConfig {
        id: "oc1".into(),
        name: "OC".into(),
        protocol: Protocol::Openconnect,
        openconnect_settings: Some(Box::new(OpenconnectSettings {
            server: Some("vpn.example.com:443".into()),
            ..Default::default()
        })),
        ..Default::default()
    });
    cfg.servers.push(ServerConfig {
        id: "v1".into(),
        name: "V".into(),
        protocol: Protocol::Vless,
        address: "v.example.com".into(),
        port: 443,
        uuid: Some("11111111-1111-1111-1111-111111111111".into()),
        detour: Some("oc1".into()), // ← 目标是 endpoint 腿
        ..Default::default()
    });
    let error = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default()).unwrap_err();
    assert!(error.contains("V"), "{error}");
    assert!(error.contains("OC"), "{error}");
    assert!(error.contains("端点目标"), "{error}");
}

/// 用户为 openconnect / openvpn-client 声明的内网段，必须真的变成 force-route 规则。
///
/// 这是「组网资格由节点决定」那条判据的**产出侧**验证：不声明 ⇒ 没有任何规则指向它（它只是个
/// 普通出口）；声明了 ⇒ 该段被路由到它自己的 tag，与一个填了 `allowedIPs` 的 WG 节点无分别。
///
/// 变异对照：删掉 `endpoint_forced_route_cidrs` 里的 openconnect/openvpn 那支 ⇒ 第二段断言转红。
#[test]
fn declared_mesh_routes_become_force_route_rules() {
    use crate::user_config::protocol_settings::OpenconnectSettings;
    let mk = |routes: Vec<String>| {
        let mut cfg = base_config();
        cfg.servers.push(ServerConfig {
            id: "oc1".into(),
            name: "OC".into(),
            protocol: Protocol::Openconnect,
            mesh_routes: routes,
            openconnect_settings: Some(Box::new(OpenconnectSettings {
                server: Some("vpn.example.com:443".into()),
                ..Default::default()
            })),
            ..Default::default()
        });
        let r = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default()).unwrap();
        serde_json::to_value(&r).unwrap()
    };

    let oc_tag = |json: &serde_json::Value| -> String {
        json["endpoints"]
            .as_array()
            .expect("endpoints")
            .iter()
            .find(|e| e["type"] == "openconnect")
            .expect("openconnect 必须落 endpoints[]")["tag"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let routed_cidrs = |json: &serde_json::Value, tag: &str| -> Vec<String> {
        json["route"]["rules"]
            .as_array()
            .map(|rs| {
                rs.iter()
                    .filter(|r| r["outbound"].as_str() == Some(tag))
                    .filter_map(|r| r["ip_cidr"].as_array())
                    .flatten()
                    .filter_map(|c| c.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };

    // 不声明 → 只是个普通出口，没有任何段被强制路由过去。
    let bare = mk(vec![]);
    let bare_tag = oc_tag(&bare);
    assert!(
        routed_cidrs(&bare, &bare_tag).is_empty(),
        "没声明内网段的 openconnect 不该有 force-route 规则"
    );

    // 声明 → 该段进 force-route。0/0 被剥掉（全隧道是另一件事，由出网开关表达）。
    let declared = mk(vec!["10.10.0.0/16".into(), "0.0.0.0/0".into()]);
    let declared_tag = oc_tag(&declared);
    assert_eq!(
        routed_cidrs(&declared, &declared_tag),
        vec!["10.10.0.0/16".to_string()],
        "声明的内网段必须被路由到该节点自己的 tag，且 catch-all 不混进来"
    );
}

/// 【门 ③】endpoint 的悬空 detour（目标节点在生成集合里不存在）→ 整个 endpoint 被剪掉，
/// 不进产物、不留在 selector 成员里，并作为「detour 级联剔除」上报给渲染端。
///
/// 场景复用既有的 naive-缺-cronet 造死引用手法（`config_with_cascade_invalid` 同款）：
/// naive 节点在发射循环里被 `continue` 丢弃，而 `id_to_tag` 仍有它的条目 ⇒
/// WG 的 detour 解析成一个**没有对应 outbound** 的 tag。
///
/// 变异对照：删掉 `prune_detour_dead_references` 的 endpoint 腿 ⇒ 悬空 detour 原样进产物
/// （真核起核即 FATAL，本地测不到那一步）⇒ 前两条断言转红。
#[test]
fn endpoint_dangling_detour_pruned_from_output() {
    use crate::user_config::protocol_settings::NaiveSettings;
    use crate::user_config::server_config::WireGuardSettings;
    let mut cfg = base_config();
    cfg.servers.push(ServerConfig {
        id: "nv".into(),
        name: "NAIVE".into(),
        protocol: Protocol::Naive,
        address: "nv.example.com".into(),
        port: 443,
        naive_settings: Some(NaiveSettings { use_http3: None }),
        ..Default::default()
    });
    cfg.servers.push(ServerConfig {
        id: "wg1".into(),
        name: "WG".into(),
        protocol: Protocol::Wireguard,
        address: "wg.example.com".into(),
        port: 51820,
        detour: Some("nv".into()),
        wireguard_settings: Some(Box::new(WireGuardSettings {
            private_key: Some("priv".into()),
            peer_public_key: Some("pub".into()),
            local_address: vec!["10.0.0.2/32".into()],
            allow_internet: Some(true),
            ..Default::default()
        })),
        ..Default::default()
    });
    let mut deps = deps_default();
    deps.has_cronet = false; // 逼 naive 被丢 → WG 的 detour 成悬空引用
    let outcome = generate_sing_box_config_with_report(&cfg, &BTreeMap::new(), &deps).unwrap();
    let json = serde_json::to_value(&outcome.config).unwrap();

    let eps = json["endpoints"].as_array().cloned().unwrap_or_default();
    assert!(
        !eps.iter().any(|e| e["type"] == "wireguard"),
        "悬空 detour 的 WG endpoint 必须被剪掉，实得 {eps:?}"
    );
    // selector 成员表里也不得留它的 tag（否则 selector 引用不存在的 tag，同样 FATAL）。
    let dangling_in_selector = json["outbounds"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|o| o["type"] == "selector")
        .filter_map(|o| o["outbounds"].as_array())
        .flatten()
        .any(|m| m.as_str() == Some("WG"));
    assert!(
        !dangling_in_selector,
        "被剪掉的 endpoint tag 不得留在任何 selector 成员表里"
    );
    // 上报给渲染端（标灰 + tooltip 归因），与 outbound 腿同一个 reason token。
    assert!(
        outcome
            .invalid_nodes
            .iter()
            .any(|n| n.id == "wg1" && n.reason == INVALID_REASON_DETOUR_CASCADE),
        "被剪的 endpoint 必须进 invalid_nodes 报告，实得 {:?}",
        outcome.invalid_nodes
    );
}

#[test]
fn services_not_injected_without_management_api() {
    let result =
        generate_sing_box_config(&base_config(), &BTreeMap::new(), &deps_default()).unwrap();
    assert!(
        result.services.is_none(),
        "无 management API 不注入 services"
    );
}

#[test]
fn services_injected_with_management_api() {
    let mut deps = deps_default();
    deps.has_management_api = true;
    let result = generate_sing_box_config(&base_config(), &BTreeMap::new(), &deps).unwrap();
    let services = result.services.as_ref().unwrap();
    assert_eq!(services.len(), 1);
    assert_eq!(services[0].type_field, "api");
    assert_eq!(services[0].listen, "127.0.0.1");
    assert_eq!(services[0].listen_port, 15490);
    assert!(services[0].dashboard.is_none(), "singboxDashboard 未开");
}

#[test]
fn services_include_clash_api_secret() {
    let mut cfg = base_config();
    cfg.clash_api_secret = Some("secret123".into());
    let mut deps = deps_default();
    deps.has_management_api = true;
    let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps).unwrap();
    let svc = &result.services.as_ref().unwrap()[0];
    assert_eq!(svc.secret.as_deref(), Some("secret123"));
}

#[test]
fn dashboard_injected_when_opted_in() {
    let mut cfg = base_config();
    cfg.singbox_dashboard = Some(true);
    let mut deps = deps_default();
    deps.has_management_api = true;
    deps.dashboard_serve_dir = Some("/fake/dashboard".into());
    let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps).unwrap();
    let dash = result.services.as_ref().unwrap()[0]
        .dashboard
        .as_ref()
        .unwrap();
    assert!(dash.enabled);
    assert_eq!(dash.path.as_deref(), Some("/fake/dashboard"));
    // 显式 HTTP client：detour 必须逐字等于 route.final（= 核的默认出站），
    // 否则就是把「隐式回落走默认出站」悄悄改成了走别的出站。
    let final_tag = result.route.as_ref().unwrap().final_outbound.clone();
    assert_eq!(
        dash.http_client.as_ref().map(|h| h.detour.clone()),
        final_tag,
        "dashboard.http_client.detour 必须 = route.final"
    );
}

#[test]
fn dashboard_enabled_without_serve_dir_omits_path() {
    // singboxDashboard=true 但 serve_dir=None → dashboard.enabled=true、path 省略（核联网兜底）。
    let mut cfg = base_config();
    cfg.singbox_dashboard = Some(true);
    let mut deps = deps_default();
    deps.has_management_api = true;
    deps.dashboard_serve_dir = None;
    let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps).unwrap();
    let dash = result.services.as_ref().unwrap()[0]
        .dashboard
        .as_ref()
        .unwrap();
    assert!(dash.enabled);
    assert!(dash.path.is_none(), "无 serve_dir 时 path 省略");
    // 这条路径恰恰是**唯一真的会用到**该 transport 的路径（无本地 dashboard → 核联网拉取），
    // 故 http_client 在此不可缺省。
    let final_tag = result.route.as_ref().unwrap().final_outbound.clone();
    assert_eq!(
        dash.http_client.as_ref().map(|h| h.detour.clone()),
        final_tag,
        "联网兜底路径上 dashboard.http_client 更不能缺"
    );
}

#[test]
fn dashboard_not_injected_when_off() {
    let mut cfg = base_config();
    cfg.singbox_dashboard = Some(false);
    let mut deps = deps_default();
    deps.has_management_api = true;
    deps.dashboard_serve_dir = Some("/fake/dashboard".into());
    let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps).unwrap();
    assert!(
        result.services.as_ref().unwrap()[0].dashboard.is_none(),
        "singboxDashboard=false 不注入 dashboard"
    );
}

#[test]
fn mobile_dashboard_opt_in_is_ignored_while_management_api_is_available() {
    let mut cfg = base_config();
    cfg.singbox_dashboard = Some(true);
    cfg.clash_api_secret = Some("test-secret".into());
    let mut deps = deps_default();
    deps.has_management_api = true;
    deps.dashboard_serve_dir = Some("/fake/dashboard".into());

    for platform in ["android", "ios"] {
        deps.platform = platform.into();
        let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps).unwrap();
        let wire = serde_json::to_value(result).unwrap();
        let service = &wire["services"][0];
        assert_eq!(
            service,
            &serde_json::json!({
                "type": "api",
                "listen": "127.0.0.1",
                "listen_port": 15490,
                "secret": "test-secret"
            }),
            "{platform}"
        );
        assert!(wire.get("http_clients").is_none(), "{platform}");
    }
}

#[test]
fn vpn_clients_always_use_userspace_without_changing_other_options() {
    let mut cfg = base_config();
    cfg.servers = serde_json::from_value(serde_json::json!([
        {
            "id": "oc", "name": "OpenConnect", "protocol": "openconnect",
            "openconnectSettings": {
                "server": "vpn.example:443", "system": true, "name": "oc-test"
            }
        },
        {
            "id": "ov", "name": "OpenVPN", "protocol": "openvpn-client",
            "openvpnClientSettings": {
                "server": "vpn.example", "server_port": 1194, "tls": {},
                "system": true, "name": "ov-test"
            }
        },
    ]))
    .unwrap();
    cfg.selected_server_id = Some("oc".into());
    let saved = cfg.servers.clone();
    for (platform, mode) in [
        ("linux", ProxyModeType::SystemProxy),
        ("darwin", ProxyModeType::Manual),
        ("win32", ProxyModeType::SystemProxy),
        ("android", ProxyModeType::Tun),
        ("ios", ProxyModeType::Tun),
        ("linux", ProxyModeType::Tun),
        ("darwin", ProxyModeType::Tun),
        ("win32", ProxyModeType::Tun),
    ] {
        cfg.proxy_mode_type = mode;
        let mut deps = deps_default();
        deps.platform = platform.into();
        let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps).unwrap();
        let endpoints = result.endpoints.unwrap();
        assert_eq!(endpoints.len(), 2);
        for (endpoint, (kind, server)) in endpoints.iter().zip([
            ("openconnect", "vpn.example:443"),
            ("openvpn-client", "vpn.example"),
        ]) {
            let wire = serde_json::to_value(endpoint).unwrap();
            assert_eq!(wire["type"], kind);
            assert_eq!(wire["server"], server);
            assert!(wire.get("system").is_none(), "{platform} {mode:?}");
            assert!(wire.get("name").is_none());
        }
        assert_eq!(cfg.servers, saved);
    }
}

#[test]
fn probe_ports_propagate_to_inbounds_and_dns() {
    // probe_direct/proxy/port 注入 → inbounds 含 probe-direct-in/proxy-in。
    let mut deps = deps_default();
    deps.probe_direct_port = Some(100);
    deps.probe_proxy_port = Some(101);
    deps.update_in_port = Some(102);
    let result = generate_sing_box_config(&base_config(), &BTreeMap::new(), &deps).unwrap();
    let tags: Vec<String> = result.inbounds.iter().map(|i| i.tag.clone()).collect();
    assert!(tags.iter().any(|t| t == "probe-direct-in"));
    assert!(tags.iter().any(|t| t == "probe-proxy-in"));
    assert!(tags.iter().any(|t| t == "update-in"));
}

#[test]
fn fix_route_dead_references_applied() {
    // 死引用兜底：即使 route 引用不存在的 outbound，经 fix 后改写 proxy-selector。
    // 此处验证 generate 不 panic 且 route.rules 可迭代（fix 已内联）。
    let result =
        generate_sing_box_config(&base_config(), &BTreeMap::new(), &deps_default()).unwrap();
    let rules_len = result.route.as_ref().map(|r| r.rules.len()).unwrap_or(0);
    // route.rules 非空（至少有 default/dns-hijack 等基础规则），fix 已内联不 panic。
    assert!(rules_len > 0, "route.rules 非空（fix 已应用）");
}

#[test]
fn generation_preserves_saved_node_dns_preferences() {
    let mut cfg = base_config();
    cfg.dns_config = Some(crate::user_config::dns_config::DnsConfig {
        resolve_node_domains_ahead: Some(true),
        optimistic_cache: Some(true),
        ..Default::default()
    });
    let before = cfg.clone();
    let result = generate_sing_box_config(&cfg, &BTreeMap::new(), &deps_default()).unwrap();
    assert_eq!(
        serde_json::to_value(&cfg).unwrap(),
        serde_json::to_value(&before).unwrap()
    );
    assert_eq!(result.dns.unwrap().optimistic, Some(true));
}

// ══════════════════════════════════════════════════════════════════════════
// 组合面：生成方（本文件产 selector）× 消费方（hotswitch 规划 PUT 目标）
//
// §K7.1 的教训是「A 有门、B 有门、组合面无门」：outbounds 生成 selector 有测试、
// hotswitch 规划 PUT 也有测试，但**没有任何测试断言二者说的是同一个 tag**。
// 一旦漂移：PUT 打到不存在的 selector → 核返 NotFound → executor 判 Failed →
// **静默退回去抖重启** → 用户看到「切换成功」，实际是断流重启，热切换永久失效且无人报错。
// 下面两条就是那扇缺失的门。
// ══════════════════════════════════════════════════════════════════════════

/// 生成产物里**必须真的存在** `PROXY_SELECTOR_TAG` 这个 selector 出站。
/// 它正是 `plan_hot_switch` 下发 `SelectOutbound` 的目标 —— 不存在即热切换全链路失效。
#[test]
fn generated_config_contains_the_selector_that_hotswitch_puts_to() {
    use crate::user_config::dns_constants::PROXY_SELECTOR_TAG;
    let config = base_config();
    let out = generate_sing_box_config(&config, &BTreeMap::new(), &deps_default()).unwrap();
    let sel = out
        .outbounds
        .iter()
        .find(|o| o.tag == PROXY_SELECTOR_TAG)
        .unwrap_or_else(|| {
            panic!(
                "生成产物里找不到 tag={PROXY_SELECTOR_TAG} 的出站 —— 热切换 PUT 必然 NotFound。\
                     实有出站：{:?}",
                out.outbounds.iter().map(|o| &o.tag).collect::<Vec<_>>()
            )
        });
    assert_eq!(
        sel.type_field, "selector",
        "{PROXY_SELECTOR_TAG} 必须是 selector 类型，否则 SelectOutbound 无从切换"
    );
}

/// `plan_hot_switch` 算出的 `selector_tag`，必须逐条命中生成产物里真实存在的 selector。
///
/// 这条直接对拍「PUT 目标」与「核里实际有什么」——即便将来有人把某处 tag 改回内联字面量，
/// 只要两侧不一致，这条立刻转红。
#[test]
fn hotswitch_plan_put_targets_all_exist_as_selectors_in_generated_config() {
    use crate::builder::hotswitch::{plan_hot_switch, HotSwitchDeps};
    use crate::user_config::dns_constants::PROXY_SELECTOR_TAG;

    // old：选中 node-a；new：切到 node-b（纯值变更 → 走全局热切腿）。
    let mut old = base_config();
    old.servers.push(ServerConfig {
        id: "node-b".into(),
        name: "Node B".into(),
        protocol: Protocol::Shadowsocks,
        address: "2.2.2.2".into(),
        port: 8388,
        ..Default::default()
    });
    old.selected_server_id = Some(old.servers[0].id.clone());
    let mut new = old.clone();
    new.selected_server_id = Some("node-b".into());

    // idToTagMap 与生成侧同源（build_id_to_tag_map）——生产路径也是这么喂的。
    struct S<'a>(&'a ServerConfig);
    impl ServerLike for S<'_> {
        fn id(&self) -> &str {
            &self.0.id
        }
        fn name(&self) -> &str {
            &self.0.name
        }
    }
    let wrappers: Vec<S> = old.servers.iter().map(S).collect();
    let deps = HotSwitchDeps {
        current_id_to_tag_map: Some(build_id_to_tag_map(&wrappers)),
        ..Default::default()
    };

    let plan = plan_hot_switch(&old, &new, &deps);
    assert!(
        !plan.puts.is_empty(),
        "切节点应产出至少一条 PUT（前提失败则本测试失去意义）"
    );

    let out = generate_sing_box_config(&old, &BTreeMap::new(), &deps_default()).unwrap();
    let selectors: Vec<&str> = out
        .outbounds
        .iter()
        .filter(|o| o.type_field == "selector")
        .map(|o| o.tag.as_str())
        .collect();
    for p in &plan.puts {
        assert!(
            selectors.contains(&p.selector_tag.as_str()),
            "PUT 目标 selector `{}` 在生成产物里不存在 → 核会返 NotFound → 静默退回重启。\
                 实有 selector：{selectors:?}",
            p.selector_tag
        );
        // 成员也必须真在该 selector 里，否则 SelectOutbound 同样 NotFound。
        let sel = out
            .outbounds
            .iter()
            .find(|o| o.tag == p.selector_tag)
            .unwrap();
        let members = sel.outbounds.clone().unwrap_or_default();
        assert!(
            members.contains(&p.member_tag),
            "PUT 成员 `{}` 不在 selector `{}` 的成员表里（实有：{members:?}）",
            p.member_tag,
            p.selector_tag
        );
    }
    assert!(
        selectors.contains(&PROXY_SELECTOR_TAG),
        "全局热切腿的目标必须是 {PROXY_SELECTOR_TAG}"
    );
}

#[test]
fn inbound_exclude_warn_survives_full_assembly() {
    // 变异锁：锁死本函数「── 7. buildInbounds ──」块里的 `log: deps.log` 透传。
    // inbounds.rs 自身的单测直调 build_inbounds，测不出 generate.rs 这一行接线——
    // 如果有人把它删掉（编译期即报错，因 InboundsDeps.log 非 Option 无默认值）或换成
    // `log: |_, _| {}` 这种「看似接了、实为 no-op」的静默逃逸（编译能过，行为悄悄失聪），
    // 只有走这条真实装配路径（generate_sing_box_config_with_report）才抓得住。
    thread_local! {
        static SINK: std::cell::RefCell<Vec<String>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    fn capture(_lvl: LogLevel, msg: &str) {
        SINK.with(|s| s.borrow_mut().push(msg.to_string()));
    }

    let mut config = base_config();
    config.proxy_mode_type = ProxyModeType::Tun;
    config.tun_config = Some(crate::user_config::tun_config::TunModeConfig {
        inbound_exclude_cidrs: Some(vec!["not-a-cidr".into()]),
        ..Default::default()
    });

    let mut deps = deps_default();
    deps.platform = "darwin".into();
    deps.log = capture;

    let result = generate_sing_box_config_with_report(&config, &BTreeMap::new(), &deps);
    assert!(result.is_ok(), "生成应成功: {:?}", result.err());

    let warns = SINK.with(|s| s.borrow_mut().drain(..).collect::<Vec<String>>());
    assert!(
        warns.iter().any(|m| m.contains("非法/过宽网段")),
        "InboundsDeps.log 透传断裂：完整装配路径下未见「连入来源排除」非法段告警。实际: {warns:?}"
    );
}

#[test]
fn dns_and_source_rule_set_closes_graph_across_modes_and_missing_binary_fails_closed() {
    use crate::user_config::rule::{CombineMode, RuleCondition};
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("source.srs"),
        br#"{"version":3,"rules":[{"domain_suffix":["example.com"]}]}"#,
    )
    .unwrap();
    std::fs::write(dir.path().join("broken.srs"), b"corrupt").unwrap();
    for mode in [ProxyMode::Smart, ProxyMode::Global, ProxyMode::Direct] {
        let mut config = base_config();
        config.proxy_mode = mode;
        config.rule_resources = vec![
            rule_resource("source", RuleResourceFormat::Source),
            rule_resource("broken", RuleResourceFormat::Binary),
        ];
        let mut rule = dns_rule_set_rule("dns-and-source", "source");
        rule.combine_mode = Some(CombineMode::And);
        rule.conditions = Some(vec![
            RuleCondition {
                type_field: RuleType::Domain,
                values: vec!["api.example.com".into()],
            },
            RuleCondition {
                type_field: RuleType::RuleSet,
                values: vec!["res:source".into()],
            },
        ]);
        config.custom_rules = vec![rule.clone()];
        let mut deps = deps_default();
        deps.rule_resources_path = dir.path().to_string_lossy().into_owned();
        deps.is_valid_srs_fn = |path| {
            crate::user_config::builtin_geo_rulesets::is_valid_srs_file(std::path::Path::new(path))
        };
        let built = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
        assert!(
            dns_references_rule_set(&built, "local-rs-source"),
            "{mode:?}"
        );
        assert_eq!(route_rule_set_count(&built, "local-rs-source"), 1);
        config.custom_rules[0].conditions.as_mut().unwrap()[1].values = vec!["res:broken".into()];
        let broken = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
        assert!(!dns_references_rule_set(&broken, "local-rs-broken"));
        assert_eq!(route_rule_set_count(&broken, "local-rs-broken"), 0);
        assert!(
            !broken
                .dns
                .unwrap()
                .rules
                .unwrap()
                .iter()
                .any(|rule| rule.type_field.as_deref() == Some("logical")),
            "missing AND resource must remove the entire predicate, not broaden it"
        );
    }
}

#[test]
fn user_rule_requires_every_referenced_resource_in_both_planes() {
    use crate::user_config::rule::{CombineMode, RuleCondition};

    let dir = tempfile::tempdir().unwrap();
    let primary = dir.path().join("primary.srs");
    let other = dir.path().join("other.srs");
    let source = br#"{"version":3,"rules":[{"domain":["resource.fixture.invalid"]}]}"#;
    std::fs::write(other, source).unwrap();
    let mut deps = deps_default();
    deps.rule_resources_path = dir.path().to_string_lossy().into_owned();

    for shape in ["single", "and", "or", "multiple"] {
        let mut config = base_config();
        config.proxy_mode = ProxyMode::Smart;
        config.rule_resources = vec![
            rule_resource("primary", RuleResourceFormat::Source),
            rule_resource("other", RuleResourceFormat::Source),
        ];
        let mut traffic = traffic_rule_set_rule("test-traffic", "primary");
        let mut dns = dns_rule_set_rule("test-dns", "primary");
        for rule in [&mut traffic, &mut dns] {
            match shape {
                "and" | "or" => {
                    rule.combine_mode = Some(if shape == "and" {
                        CombineMode::And
                    } else {
                        CombineMode::Or
                    });
                    rule.conditions = Some(vec![
                        RuleCondition {
                            type_field: RuleType::Domain,
                            values: vec!["inline.fixture.invalid".into()],
                        },
                        RuleCondition {
                            type_field: RuleType::RuleSet,
                            values: rule.values.clone(),
                        },
                    ]);
                }
                "multiple" => rule.values.insert(0, "res:other".into()),
                _ => {}
            }
        }
        config.custom_rules = vec![traffic, dns];

        for state in ["available", "missing", "restored", "corrupt"] {
            let available = match state {
                "missing" => {
                    std::fs::remove_file(&primary).unwrap();
                    false
                }
                "corrupt" => {
                    std::fs::write(&primary, b"{corrupt").unwrap();
                    false
                }
                _ => {
                    std::fs::write(&primary, source).unwrap();
                    true
                }
            };
            let output = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
            let expected_domain = shape == "and" || shape == "or";
            let traffic_rules =
                serde_json::to_string(&output.route.as_ref().unwrap().rules).unwrap();
            let dns_rules = serde_json::to_string(&output.dns.as_ref().unwrap().rules).unwrap();
            assert_eq!(
                traffic_rules.contains("rule-sel-test-traffic"),
                available,
                "{shape} {state}"
            );
            assert_eq!(
                dns_references_rule_set(&output, "local-rs-primary"),
                available,
                "{shape} {state}"
            );
            assert_eq!(
                dns_rules.contains("inline.fixture.invalid"),
                expected_domain && available,
                "{shape} {state}"
            );
            assert_eq!(
                route_rule_set_count(&output, "local-rs-other"),
                usize::from(shape == "multiple" && available),
                "{shape} {state}"
            );
            assert!(config.custom_rules.iter().all(|rule| rule.enabled));
        }
    }
}

#[test]
fn unresolved_nested_dns_rules_preserve_and_or_fail_closed_semantics() {
    let child = |tag: &str| DnsRule {
        rule_set: Some(OneOrMany::One(tag.into())),
        ..Default::default()
    };
    let logical = |mode: &str| DnsRule {
        type_field: Some("logical".into()),
        mode: Some(mode.into()),
        rules: Some(vec![child("present"), child("missing")]),
        action: Some("reject".into()),
        ..Default::default()
    };
    let defined = BTreeSet::from(["present".to_string()]);
    let mut pruned = BTreeSet::new();
    let mut and = logical("and");
    assert!(!retain_defined_dns_rule_sets(
        &mut and,
        &defined,
        &mut pruned
    ));
    assert!(pruned.contains("missing"));
    let mut or = logical("or");
    assert!(retain_defined_dns_rule_sets(&mut or, &defined, &mut pruned));
    assert_eq!(or.rules.as_ref().unwrap().len(), 1);
    assert_eq!(or.action.as_deref(), Some("reject"));
    let mut empty = logical("or");
    assert!(!retain_defined_dns_rule_sets(
        &mut empty,
        &BTreeSet::new(),
        &mut pruned
    ));
}

#[test]
fn dns_geosite_source_fallback_keeps_its_declared_format_across_modes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("geosite-cn.srs"),
        br#"{"version":3,"rules":[{"domain_suffix":["example.cn"]}]}"#,
    )
    .unwrap();
    for mode in [ProxyMode::Smart, ProxyMode::Global, ProxyMode::Direct] {
        let mut config = base_config();
        config.proxy_mode = mode;
        config.rule_resources = vec![rule_resource("geosite-cn", RuleResourceFormat::Source)];
        let mut rule = dns_rule_set_rule("dns-source-geo", "unused");
        rule.type_field = RuleType::Geosite;
        rule.values = vec!["cn".into()];
        config.custom_rules = vec![rule];
        let mut deps = deps_default();
        deps.rule_resources_path = dir.path().to_string_lossy().into_owned();
        deps.is_valid_srs_fn = |path| {
            crate::user_config::builtin_geo_rulesets::is_valid_srs_file(std::path::Path::new(path))
        };
        let built = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
        assert!(dns_references_rule_set(&built, "geosite-cn"), "{mode:?}");
        let definitions: Vec<_> = built
            .route
            .as_ref()
            .unwrap()
            .rule_set
            .as_ref()
            .unwrap()
            .iter()
            .filter(|rule_set| rule_set.tag == "geosite-cn")
            .collect();
        assert_eq!(definitions.len(), 1, "{mode:?}");
        assert_eq!(definitions[0].format, "source");
    }
}

#[test]
fn stale_dns_dependency_fails_generation_without_domestic_fallback() {
    use crate::user_config::dns_policy::{DnsPolicyDefaults, DnsServerResource};
    for case in [
        "missing-policy",
        "disabled-policy",
        "missing-bootstrap",
        "bootstrap-cycle",
    ] {
        let mut config = base_config();
        config.dns_defaults = Some(DnsPolicyDefaults {
            unmatched_action: Some(DnsPolicyAction::Server {
                server_id: "private-dns".into(),
            }),
            ..Default::default()
        });
        if case != "missing-policy" {
            let resource: DnsServerResource = serde_json::from_value(serde_json::json!({
                "id":"private-dns", "name":"Private", "enabled":case != "disabled-policy",
                "type":"https", "endpoint":{"host":"resolver.example"},
                "bootstrapServerId": if case == "bootstrap-cycle" { "private-dns" } else { "absent" },
                "outbound":{"type":"direct"}
            })).unwrap();
            config.dns_servers.push(resource);
        }
        let error =
            generate_sing_box_config(&config, &BTreeMap::new(), &deps_default()).unwrap_err();
        assert!(error.contains("DNS"), "{case}: {error}");
    }
}

#[test]
fn dns_node_dependency_removed_by_platform_gate_rejects_generation() {
    use crate::user_config::dns_policy::DnsServerResource;
    let mut config = base_config();
    config.servers.push(ServerConfig {
        id: "naive-dns".into(),
        name: "Naive DNS".into(),
        protocol: Protocol::Naive,
        address: "proxy.example".into(),
        port: 443,
        username: Some("user".into()),
        password: Some("password".into()),
        ..Default::default()
    });
    config.dns_servers.push(
        serde_json::from_value::<DnsServerResource>(serde_json::json!({
            "id":"private-dns", "name":"Private", "enabled":true, "type":"udp",
            "endpoint":{"host":"10.0.0.53"}, "outbound":{"type":"node","nodeId":"naive-dns"}
        }))
        .unwrap(),
    );
    let mut deps = deps_default();
    deps.has_cronet = false;
    let error = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap_err();
    assert!(error.contains("DNS"));
    assert!(error.contains("Naive DNS"));
}

#[test]
fn default_native_auto_does_not_validate_or_route_by_stale_concrete_seed() {
    use crate::user_config::auto_select::{wrapper_tag, AutoSelectTarget, SelectionIntent};
    let mut config = base_config();
    config.auto_select_enabled = true;
    config.interrupt_connections_on_switch = Some(true);
    config.selection_intent = Some(SelectionIntent {
        mode: "auto".into(),
        target: AutoSelectTarget::Global,
    });
    for saved in [None, Some("missing"), Some("__direct__"), Some("__block__")] {
        config.selected_server_id = saved.map(str::to_owned);
        let generated =
            generate_sing_box_config_with_report(&config, &BTreeMap::new(), &deps_default())
                .unwrap();
        let selector = generated
            .config
            .outbounds
            .iter()
            .find(|o| o.tag == "proxy-selector")
            .unwrap();
        assert_eq!(
            selector.default.as_deref(),
            Some(wrapper_tag(&AutoSelectTarget::Global).as_str())
        );
        assert_eq!(selector.interrupt_exist_connections, Some(false));
        assert!(!crate::builder::route::mesh_selected_exit_falls_back_to_direct(&config));
    }
}

#[test]
fn every_full_generator_rejects_missing_protected_dns_without_synthesis() {
    use crate::user_config::dns_policy::{
        BUILTIN_BOOTSTRAP_DNS_ID, BUILTIN_DOMESTIC_DNS_ID, BUILTIN_REMOTE_DNS_ID,
    };
    for id in [
        BUILTIN_DOMESTIC_DNS_ID,
        BUILTIN_REMOTE_DNS_ID,
        BUILTIN_BOOTSTRAP_DNS_ID,
    ] {
        let mut config = base_config();
        config.dns_servers.retain(|server| server.id != id);
        let before = serde_json::to_value(&config).unwrap();
        let deps = deps_default();
        assert!(generate_sing_box_config(&config, &BTreeMap::new(), &deps).is_err());
        assert!(generate_sing_box_config_with_report(&config, &BTreeMap::new(), &deps).is_err());
        assert!(generate_sing_box_config_with_report_and_runtime_bindings(
            &config,
            &BTreeMap::new(),
            &deps,
            &BTreeMap::new()
        )
        .is_err());
        assert_eq!(serde_json::to_value(&config).unwrap(), before);
    }
}

#[test]
fn all_full_generators_accept_custom_defaults_and_unused_disabled_dns() {
    let mut config = base_config();
    config.dns_servers.extend(serde_json::from_value::<Vec<crate::user_config::dns_policy::DnsServerResource>>(serde_json::json!([
        {"id":"custom","name":"Custom","enabled":true,"type":"udp",
         "endpoint":{"host":"9.9.9.9","port":53},"outbound":{"type":"direct"}},
        {"id":"unused","name":"Unused","enabled":false,"type":"udp","outbound":{"type":"direct"}}
    ])).unwrap());
    config.dns_defaults = Some(
        serde_json::from_value(serde_json::json!({
            "directServerId":"custom", "proxyServerId":"custom",
            "unmatchedAction":{"type":"server","serverId":"custom"},
            "realQueryFallbackAction":{"type":"server","serverId":"custom"}
        }))
        .unwrap(),
    );
    let deps = deps_default();
    assert!(generate_sing_box_config(&config, &BTreeMap::new(), &deps).is_ok());
    assert!(generate_sing_box_config_with_report(&config, &BTreeMap::new(), &deps).is_ok());
    assert!(generate_sing_box_config_with_report_and_runtime_bindings(
        &config,
        &BTreeMap::new(),
        &deps,
        &BTreeMap::new()
    )
    .is_ok());
}

#[test]
fn external_resolved_owner_is_linux_tun_only_and_keeps_dns_mode() {
    for platform in ["linux", "darwin", "win32", "android", "ios", "unknown"] {
        let mut config = base_config();
        config.proxy_mode_type = ProxyModeType::Tun;
        let mut deps = deps_default();
        deps.platform = platform.into();
        let ordinary = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
        deps.linux_resolved_external = true;
        let external = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
        let mut actual = serde_json::to_value(&external).unwrap();
        let expected = serde_json::to_value(&ordinary).unwrap();
        let mut owner_count = 0;
        for inbound in actual["inbounds"].as_array_mut().unwrap() {
            if inbound["type"] == "tun" && platform == "linux" {
                assert_eq!(inbound["linux_resolved_external"], true);
                owner_count += 1;
                inbound
                    .as_object_mut()
                    .unwrap()
                    .remove("linux_resolved_external");
            } else {
                assert!(inbound.get("linux_resolved_external").is_none());
            }
        }
        assert_eq!(owner_count, usize::from(platform == "linux"));
        assert_eq!(
            actual, expected,
            "DNS hijack and all other config must stay unchanged"
        );
    }
}

#[test]
fn quic_dns_uses_native_transports_in_legacy_and_structured_configs() {
    use crate::user_config::dns_policy::DnsServerResource;

    for platform in ["linux", "win32", "darwin", "ios", "android"] {
        let mut deps = deps_default();
        deps.platform = platform.into();
        let mut config = base_config();
        config.config_schema_version = Some(1);
        let legacy = config.dns_config.get_or_insert_with(Default::default);
        legacy.domestic_dns = Some("h3://h3.example".into());
        legacy.foreign_dns = Some("quic://[2001:db8::1]:8853".into());

        let generated = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
        let servers = generated.dns.unwrap().servers;
        let h3 = serde_json::to_value(
            servers
                .iter()
                .find(|row| row.tag == "dns-domestic")
                .unwrap(),
        )
        .unwrap();
        let doq = serde_json::to_value(servers.iter().find(|row| row.tag == "dns-remote").unwrap())
            .unwrap();
        assert_eq!(h3["type"], "h3");
        assert_eq!(h3["domain_resolver"], "dns-bootstrap");
        assert_eq!(h3["server_port"], 443);
        assert_eq!(h3["path"], "/dns-query");
        assert_eq!(doq["type"], "quic");
        assert_eq!(doq["server"], "2001:db8::1");
        assert_eq!(doq["server_port"], 8853);
        assert!(doq.get("path").is_none());

        config.config_schema_version = Some(4);
        config.dns_servers.extend(serde_json::from_value::<Vec<DnsServerResource>>(serde_json::json!([
            {"id":"my-h3","type":"h3","endpoint":{"host":"h3.example","path":"/custom"},
             "bootstrapServerId":"builtin-bootstrap","outbound":{"type":"direct"}},
            {"id":"my-doq","type":"quic","endpoint":{"host":"[2001:db8::1]"},"outbound":{"type":"direct"}}
        ])).unwrap());
        let generated = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap();
        let servers = generated.dns.unwrap().servers;
        let h3 = serde_json::to_value(
            servers
                .iter()
                .find(|row| row.tag == "dns-user-my-h3")
                .unwrap(),
        )
        .unwrap();
        let doq = serde_json::to_value(
            servers
                .iter()
                .find(|row| row.tag == "dns-user-my-doq")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(h3["type"], "h3");
        assert_eq!(h3["domain_resolver"], "dns-bootstrap");
        assert_eq!(h3["detour"], "direct");
        assert_eq!(h3["path"], "/custom");
        assert_eq!(doq["type"], "quic");
        assert_eq!(doq["server"], "2001:db8::1");
        assert_eq!(doq["server_port"], 853);
        assert!(doq.get("path").is_none());
        assert!(doq.get("domain_resolver").is_none());
        assert_eq!(
            servers
                .iter()
                .find(|row| row.tag == "dns-domestic")
                .unwrap()
                .type_field
                .as_deref(),
            Some("https")
        );
    }
}

#[test]
fn quic_dns_rejects_bad_endpoints_without_changing_resolver() {
    use crate::user_config::dns_policy::DnsServerResource;
    let deps = deps_default();
    for resource in [
        serde_json::json!({"id":"bad","type":"h3","endpoint":{"host":"resolver.example"}}),
        serde_json::json!({"id":"bad","type":"h3","endpoint":{"host":"192.0.2.1","path":"missing-slash"}}),
        serde_json::json!({"id":"bad","type":"quic","endpoint":{"host":"192.0.2.1","path":"/dns-query"}}),
        serde_json::json!({"id":"bad","type":"quic","endpoint":{"host":"[invalid]","port":853}}),
    ] {
        let mut config = base_config();
        config
            .dns_servers
            .push(serde_json::from_value::<DnsServerResource>(resource).unwrap());
        let err = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap_err();
        assert!(err.contains("bad"), "{err}");
    }
    let mut config = base_config();
    config.config_schema_version = Some(1);
    config
        .dns_config
        .get_or_insert_with(Default::default)
        .domestic_dns = Some("quic://resolver.example/dns-query".into());
    let err = generate_sing_box_config(&config, &BTreeMap::new(), &deps).unwrap_err();
    assert!(err.contains("domesticDns"), "{err}");
}
