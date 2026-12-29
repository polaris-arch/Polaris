use super::*;
use serde_json::json;

#[path = "../../../../config-engine/tests/support/core_locator.rs"]
mod core_locator;

// Outbound-only checks omit ordinary rules that depend on route.rule_set, but
// scoped rules are resolver definitions and must travel with their callers.
fn outbound_dns_surface(cfg: &Value) -> Value {
    let rules: Vec<Value> = cfg["dns"]["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|rule| rule.get("resolver_policy").is_some())
        .cloned()
        .collect();
    json!({"servers": cfg["dns"]["servers"], "rules": rules})
}

#[test]
fn outbound_dns_surface_retains_scoped_rules_verbatim() {
    let cfg = json!({"dns": {"servers": [{"tag": "dns-bootstrap"}], "rules": [
        {"rule_set": ["not-in-outbound-surface"], "action": "route", "server": "dns-bootstrap"},
        {"resolver_policy": "node-bootstrap", "domain_suffix": [".lan"], "action": "reject"},
        {"resolver_policy": "node-bootstrap", "action": "respond", "mode": "fallback", "fallback_rcode": "SERVFAIL"}
    ]}});
    let surface = outbound_dns_surface(&cfg);
    assert_eq!(surface["servers"], cfg["dns"]["servers"]);
    assert_eq!(
        surface["rules"],
        json!([cfg["dns"]["rules"][1], cfg["dns"]["rules"][2]])
    );
}

fn id_gen() -> impl FnMut() -> String {
    let mut n = 0;
    move || {
        n += 1;
        format!("id-{n}")
    }
}

/// 订阅腿（不透传 custom）—— 既有建模映射用例全部走这条，语义与改动前逐字相同。
fn parse(v: Value) -> ClashParseResult {
    parse_with(v, ImportOrigin::RemoteSubscription)
}

/// 本机导入腿（未建模 type 透传 custom）。
fn parse_local(v: Value) -> ClashParseResult {
    parse_with(v, ImportOrigin::LocalFile)
}

fn parse_with(v: Value, origin: ImportOrigin) -> ClashParseResult {
    let mut g = id_gen();
    parse_singbox_outbounds(
        v.get("outbounds").unwrap(),
        "sub1",
        "2026-07-18T00:00:00Z",
        &mut g,
        origin,
    )
}

fn parse_eps(v: Value, origin: ImportOrigin) -> ClashParseResult {
    let mut g = id_gen();
    parse_singbox_endpoints(
        v.get("endpoints").unwrap(),
        "sub1",
        "2026-07-18T00:00:00Z",
        &mut g,
        origin,
    )
}

#[test]
fn vless_ws_tls_full_mapping() {
    let out = parse(json!({ "outbounds": [{
            "type": "vless",
            "tag": "HK-01",
            "server": "a.example.com",
            "server_port": 443,
            "uuid": "uuid-1",
            "flow": "XTLS-RPRX-Vision",
            "packet_encoding": "packetaddr",
            "tls": { "enabled": true, "server_name": "sni.example.com", "insecure": true,
                     "alpn": ["h2", "http/1.1"], "utls": { "fingerprint": "Chrome" } },
            "transport": { "type": "ws", "path": "/ray", "host": "cdn.example.com" }
        }] }));
    assert_eq!(out.servers.len(), 1);
    let s = &out.servers[0];
    assert_eq!(s.name, "HK-01");
    assert_eq!(s.protocol, Protocol::Vless);
    assert_eq!(s.address, "a.example.com");
    assert_eq!(s.port, 443);
    assert_eq!(s.uuid.as_deref(), Some("uuid-1"));
    assert_eq!(s.flow.as_deref(), Some("xtls-rprx-vision"), "flow R4 归一");
    assert_eq!(s.packet_encoding.as_deref(), Some("packetaddr"));
    assert_eq!(s.network.as_deref(), Some("ws"));
    let ws = s.ws_settings.as_ref().unwrap();
    assert_eq!(ws.path.as_deref(), Some("/ray"));
    assert_eq!(
        ws.headers
            .as_ref()
            .and_then(|h| h.get("Host"))
            .map(String::as_str),
        Some("cdn.example.com")
    );
    assert_eq!(s.security, Some(SecurityMode::Tls));
    let tls = s.tls_settings.as_ref().unwrap();
    assert_eq!(tls.server_name.as_deref(), Some("sni.example.com"));
    assert_eq!(tls.allow_insecure, Some(true));
    assert_eq!(
        tls.fingerprint.as_deref(),
        Some("chrome"),
        "fingerprint R4 归一"
    );
    assert_eq!(
        tls.alpn.as_deref(),
        Some(&["h2".to_string(), "http/1.1".to_string()][..])
    );
    assert_eq!(s.subscription_id.as_deref(), Some("sub1"));
}

#[test]
fn vless_reality_mapping() {
    let out = parse(json!({ "outbounds": [{
            "type": "vless", "server": "r.com", "server_port": 443, "uuid": "u",
            "tls": { "enabled": true, "server_name": "sni",
                     "reality": { "enabled": true, "public_key": "PBK", "short_id": "sid" },
                     "utls": { "fingerprint": "chrome" } }
        }] }));
    let s = &out.servers[0];
    assert_eq!(s.security, Some(SecurityMode::Reality));
    let r = s.reality_settings.as_ref().unwrap();
    assert_eq!(r.public_key, "PBK");
    assert_eq!(r.short_id.as_deref(), Some("sid"));
}

#[test]
fn reality_without_public_key_falls_to_tls() {
    // reality.enabled 但缺 public_key → 非 reality（回落 tls）。
    let out = parse(json!({ "outbounds": [{
            "type": "vless", "server": "r.com", "server_port": 443, "uuid": "u",
            "tls": { "enabled": true, "reality": { "enabled": true } }
        }] }));
    assert_eq!(out.servers[0].security, Some(SecurityMode::Tls));
    assert!(out.servers[0].reality_settings.is_none());
}

#[test]
fn trojan_tls_disabled_preserves_explicit_none() {
    let out = parse(json!({ "outbounds": [{
            "type": "trojan", "server": "t.com", "server_port": 443, "password": "pw",
            "tls": { "enabled": false }
        }] }));
    assert_eq!(out.servers[0].security, Some(SecurityMode::None));
    assert!(out.servers[0].tls_settings.is_none());
}

#[test]
fn plaintext_trojan_native_import_and_generation_round_trip() {
    use polaris_config_engine::builder::outbound::build_proxy_outbound;
    use polaris_config_engine::singbox::DomainResolver;
    for tls in [
        None,
        Some(Value::Null),
        Some(json!({"enabled": false, "certificate_sha256": ["invalid-unused-pin"]})),
    ] {
        let mut raw = json!({
            "type": "trojan", "server": "t.com", "server_port": 443, "password": "pw"
        });
        if let Some(tls) = tls {
            raw["tls"] = tls;
        }
        let doc = json!({"outbounds": [raw]});
        for imported in [parse(doc.clone()), parse_local(doc)] {
            assert_eq!(imported.servers.len(), 1);
            let node = &imported.servers[0];
            assert_eq!(node.security, Some(SecurityMode::None));
            assert!(node.tls_settings.is_none());
            let exported = serde_json::to_value(
                build_proxy_outbound(
                    node,
                    "plain-trojan",
                    &DomainResolver::Tag("dns-bootstrap".into()),
                    "arm64",
                    "darwin",
                )
                .expect("plaintext Trojan with unused TLS pins"),
            )
            .unwrap();
            assert!(exported.get("tls").is_none());
            assert_eq!(exported["password"], "pw");
            let again = parse_local(json!({"outbounds": [exported]}));
            assert_eq!(again.servers.len(), 1);
            assert_eq!(again.servers[0].security, Some(SecurityMode::None));
        }
    }
}

#[test]
fn native_trojan_tls_stays_enabled_and_malformed_tls_is_rejected() {
    for tls in [json!({}), json!({"enabled": true})] {
        let doc = json!({"outbounds": [{
            "type": "trojan", "server": "t.com", "server_port": 443,
            "password": "pw", "tls": tls
        }]});
        for imported in [parse(doc.clone()), parse_local(doc)] {
            assert_eq!(imported.servers.len(), 1);
            assert_eq!(imported.servers[0].security, Some(SecurityMode::Tls));
        }
    }
    for tls in [json!(false), json!(1), json!("tls")] {
        let doc = json!({"outbounds": [{
            "type": "trojan", "server": "t.com", "server_port": 443,
            "password": "pw", "tls": tls
        }]});
        for imported in [parse(doc.clone()), parse_local(doc)] {
            assert!(imported.servers.is_empty());
            assert_eq!(imported.failed, 1);
        }
    }
}

#[test]
fn vmess_grpc_mapping() {
    let out = parse(json!({ "outbounds": [{
            "type": "vmess", "server": "b.com", "server_port": "8443", "uuid": "u2",
            "alter_id": 4, "security": "AES-128-GCM",
            "transport": { "type": "grpc", "service_name": "gsvc" }
        }] }));
    let s = &out.servers[0];
    assert_eq!(s.protocol, Protocol::Vmess);
    assert_eq!(s.port, 8443);
    assert_eq!(s.alter_id, Some(4));
    assert_eq!(
        s.vmess_security.as_deref(),
        Some("aes-128-gcm"),
        "vmessSecurity R4 归一"
    );
    assert_eq!(s.network.as_deref(), Some("grpc"));
    assert_eq!(
        s.grpc_settings
            .as_ref()
            .and_then(|g| g.service_name.as_deref()),
        Some("gsvc")
    );
}

#[test]
fn hysteria2_obfs_and_port_hopping() {
    let out = parse(json!({ "outbounds": [{
            "type": "hysteria2", "server": "hy.com", "server_ports": ["20000:30000"],
            "password": "pw", "hop_interval": "30s",
            "obfs": { "type": "salamander", "password": "obfspw" }
        }] }));
    let s = &out.servers[0];
    assert_eq!(s.protocol, Protocol::Hysteria2);
    assert_eq!(s.port, 20000, "无 server_port → server_ports 首范围低位");
    assert_eq!(s.security, Some(SecurityMode::Tls));
    let hy2 = s.hysteria2_settings.as_ref().unwrap();
    assert_eq!(hy2.server_ports.as_deref(), Some("20000:30000"));
    assert_eq!(hy2.hop_interval.as_deref(), Some("30s"));
    let obfs = hy2.obfs.as_ref().unwrap();
    assert_eq!(obfs.type_field.as_deref(), Some("salamander"));
    assert_eq!(obfs.password.as_deref(), Some("obfspw"));
}

#[test]
fn hysteria2_gecko_obfs_and_bbr_profile() {
    // 订阅下发 gecko 混淆 + min/max_packet_size + bbr_profile（导出侧生成的抗审查/性能字段）。
    let out = parse(json!({ "outbounds": [{
            "type": "hysteria2", "server": "hy.com", "server_port": 443, "password": "pw",
            "obfs": { "type": "gecko", "password": "obfspw",
                      "min_packet_size": 100, "max_packet_size": 1200 },
            "bbr_profile": "aggressive"
        }] }));
    let s = &out.servers[0];
    let hy2 = s.hysteria2_settings.as_ref().unwrap();
    let obfs = hy2.obfs.as_ref().unwrap();
    assert_eq!(obfs.type_field.as_deref(), Some("gecko"));
    assert_eq!(obfs.password.as_deref(), Some("obfspw"));
    assert_eq!(obfs.min_packet_size, Some(100), "gecko 才读 packet_size");
    assert_eq!(obfs.max_packet_size, Some(1200));
    assert_eq!(hy2.bbr_profile.as_deref(), Some("aggressive"));
}

#[test]
fn hysteria2_bbr_profile_unknown_and_salamander_no_packet_size() {
    // 未知 bbr_profile 值不设（graceful）；salamander 不带 packet_size。
    let out = parse(json!({ "outbounds": [{
            "type": "hysteria2", "server": "hy.com", "server_port": 443, "password": "pw",
            "obfs": { "type": "salamander", "password": "s",
                      "min_packet_size": 100, "max_packet_size": 1200 },
            "bbr_profile": "turbo"
        }] }));
    let hy2 = out.servers[0].hysteria2_settings.as_ref().unwrap();
    assert_eq!(hy2.bbr_profile, None, "非枚举域值不设");
    let obfs = hy2.obfs.as_ref().unwrap();
    assert_eq!(obfs.type_field.as_deref(), Some("salamander"));
    assert_eq!(obfs.min_packet_size, None, "salamander 不读 packet_size");
    assert_eq!(obfs.max_packet_size, None);
}

#[test]
fn tls_ech_config_imported() {
    // tls.ech.config（ECHConfigList）为字符串数组（sing-box 1.14）→ 归一多行字符串。
    let out = parse(json!({ "outbounds": [{
            "type": "vless", "server": "e.com", "server_port": 443, "uuid": "u",
            "tls": { "enabled": true, "server_name": "sni",
                     "ech": { "enabled": true, "config": ["ECHLINE1", "ECHLINE2"] } }
        }] }));
    let tls = out.servers[0].tls_settings.as_ref().unwrap();
    assert_eq!(tls.ech, Some(true));
    assert_eq!(
        tls.ech_config.as_deref(),
        Some("ECHLINE1\nECHLINE2"),
        "数组 → \\n 拼接"
    );
}

#[test]
fn tls_ech_config_multiline_string_and_enabled_gates_config() {
    // config 亦容忍单个多行字符串（trim + 去空行）；ech 未开启时不读 config。
    let out = parse(json!({ "outbounds": [
            { "type": "vless", "server": "e.com", "server_port": 443, "uuid": "u",
              "tls": { "enabled": true,
                       "ech": { "enabled": true, "config": "  L1 \n\n L2 " } } },
            { "type": "vless", "server": "e2.com", "server_port": 443, "uuid": "u",
              "tls": { "enabled": true,
                       "ech": { "enabled": false, "config": ["L1"] } } }
        ] }));
    assert_eq!(
        out.servers[0]
            .tls_settings
            .as_ref()
            .unwrap()
            .ech_config
            .as_deref(),
        Some("L1\nL2"),
        "多行字符串 trim + 去空行"
    );
    let t2 = out.servers[1].tls_settings.as_ref().unwrap();
    assert_eq!(t2.ech, None, "enabled:false 不启用");
    assert_eq!(t2.ech_config, None, "ech 未开启不读 config");
}

#[test]
fn round_trip_hysteria2_anti_censorship_fields() {
    // 最强验证：typed 节点 → config-engine 导出 outbound → singbox_import 解析回 → 字段等价。
    use polaris_config_engine::builder::outbound::build_proxy_outbound;
    use polaris_config_engine::singbox::DomainResolver;
    use polaris_config_engine::user_config::protocol_settings::{
        Hysteria2ObfsSettings, Hysteria2Settings, TlsSettings,
    };

    let src = ServerConfig {
        id: "src".into(),
        name: "hy2-anti".into(),
        protocol: Protocol::Hysteria2,
        address: "hy.example.com".into(),
        port: 443,
        password: Some("pw".into()),
        security: Some(SecurityMode::Tls),
        tls_settings: Some(TlsSettings {
            server_name: Some("sni.example.com".into()),
            ech: Some(true),
            ech_config: Some("ECHLINE1\nECHLINE2".into()),
            ..Default::default()
        }),
        hysteria2_settings: Some(Box::new(Hysteria2Settings {
            obfs: Some(Hysteria2ObfsSettings {
                type_field: Some("gecko".into()),
                password: Some("obfspw".into()),
                min_packet_size: Some(100),
                max_packet_size: Some(1200),
            }),
            bbr_profile: Some("aggressive".into()),
            server_ports: Some("20000:30000".into()),
            hop_interval: Some("30s".into()),
            ..Default::default()
        })),
        ..Default::default()
    };

    // 导出（config-engine）→ sing-box outbound JSON → 导入回。
    // 纯 tag：本用例验的是 outbound 的**导出→导入往返闭合**，dial 侧解析器形态与它无关；
    // 用结构化形态只会给 round-trip 断言引入无关噪声。
    let ob = build_proxy_outbound(
        &src,
        "proxy-1",
        &DomainResolver::Tag("dns-bootstrap".to_string()),
        "x64",
        "linux",
    )
    .expect("valid test outbound");
    let wrapped = json!({ "outbounds": [serde_json::to_value(&ob).unwrap()] });
    let out = parse(wrapped);

    assert_eq!(out.servers.len(), 1, "round-trip 节点应闭合");
    let s = &out.servers[0];
    assert_eq!(s.protocol, Protocol::Hysteria2);
    assert_eq!(s.security, Some(SecurityMode::Tls));

    let tls = s.tls_settings.as_ref().unwrap();
    assert_eq!(tls.ech, Some(true), "ech 开关闭合");
    assert_eq!(
        tls.ech_config.as_deref(),
        Some("ECHLINE1\nECHLINE2"),
        "ech.config 多行字符串 ←→ 数组 round-trip 闭合"
    );

    let hy2 = s.hysteria2_settings.as_ref().unwrap();
    let obfs = hy2.obfs.as_ref().unwrap();
    assert_eq!(obfs.type_field.as_deref(), Some("gecko"));
    assert_eq!(obfs.password.as_deref(), Some("obfspw"));
    assert_eq!(obfs.min_packet_size, Some(100), "gecko packet_size 闭合");
    assert_eq!(obfs.max_packet_size, Some(1200));
    assert_eq!(
        hy2.bbr_profile.as_deref(),
        Some("aggressive"),
        "bbr_profile 闭合"
    );
    assert_eq!(hy2.server_ports.as_deref(), Some("20000:30000"));
    assert_eq!(hy2.hop_interval.as_deref(), Some("30s"));
}

#[test]
fn tuic_heartbeat_and_congestion() {
    let out = parse(json!({ "outbounds": [{
            "type": "tuic", "server": "tu.com", "server_port": 443, "uuid": "u", "password": "pw",
            "congestion_control": "bbr", "udp_relay_mode": "native",
            "zero_rtt_handshake": true, "heartbeat": 10000
        }] }));
    let s = &out.servers[0];
    let ts = s.tuic_settings.as_ref().unwrap();
    assert_eq!(ts.congestion_control.as_deref(), Some("bbr"));
    assert_eq!(ts.udp_relay_mode.as_deref(), Some("native"));
    assert_eq!(ts.zero_rtt_handshake, Some(true));
    assert_eq!(ts.heartbeat.as_deref(), Some("10000ms"), "纯数字补 ms 单位");
}

#[test]
fn snell_v4_obfs_and_reject_bad_version() {
    let out = parse(json!({ "outbounds": [
            { "type": "snell", "server": "s.com", "server_port": 443, "psk": "k", "version": 4,
              "obfs_mode": "http", "obfs_host": "h.com" },
            { "type": "snell", "server": "s2.com", "server_port": 443, "psk": "k", "version": 3 }, // 坏版本
            { "type": "snell", "server": "s3.com", "server_port": 443, "version": 4 }              // 缺 psk
        ] }));
    assert_eq!(out.servers.len(), 1, "仅合法 v4 入库");
    let s = &out.servers[0];
    assert_eq!(s.protocol, Protocol::Snell);
    assert_eq!(s.password.as_deref(), Some("k"), "psk → password");
    let snell = s.snell_settings.as_ref().unwrap();
    assert_eq!(snell.version, 4);
    assert_eq!(snell.obfs_mode.as_deref(), Some("http"));
    assert_eq!(snell.obfs_host.as_deref(), Some("h.com"));
    assert_eq!(out.failed, 2, "坏版本 + 缺 psk 计 failed");
}

#[test]
fn shadowsocks_and_ssh_mapping() {
    let out = parse(json!({ "outbounds": [
            { "type": "shadowsocks", "server": "ss.com", "server_port": 8388, "method": "aes-256-gcm", "password": "p" },
            { "type": "ssh", "server": "ssh.com", "server_port": 22, "user": "root", "password": "pw",
              "host_key_algorithms": ["ssh-ed25519"] }
        ] }));
    assert_eq!(out.servers.len(), 2);
    let ss = out.servers[0].shadowsocks_settings.as_ref().unwrap();
    assert_eq!(ss.method, "aes-256-gcm");
    assert_eq!(ss.password, "p");
    let ssh_srv = &out.servers[1];
    assert_eq!(ssh_srv.network.as_deref(), Some("tcp"));
    assert_eq!(ssh_srv.security, Some(SecurityMode::None));
    let ssh = ssh_srv.ssh_settings.as_ref().unwrap();
    assert_eq!(ssh.user.as_deref(), Some("root"));
    assert_eq!(
        ssh.host_key_algorithms.as_deref(),
        Some(&["ssh-ed25519".to_string()][..])
    );
}

#[test]
fn skip_internal_unsupported_type_and_transport() {
    let out = parse(json!({ "outbounds": [
            { "type": "direct" },                                        // internal → 不计
            { "type": "selector", "outbounds": [] },                     // internal → 不计
            { "type": "wireguard", "server": "w.com", "server_port": 1 },// 不支持 type → skipped
            { "type": "vless", "server": "q.com", "server_port": 443, "uuid": "u",
              "transport": { "type": "quic" } },                         // 不支持传输 → skipped
            { "type": "trojan", "server": "t.com", "server_port": 443, "password": "p" }
        ] }));
    assert_eq!(out.servers.len(), 1, "仅 trojan 入库");
    assert_eq!(out.skipped, 2, "wireguard(type) + quic(transport)");
    assert!(out
        .warnings
        .iter()
        .any(|w| w.detail.contains("wireguard(1)")));
    assert!(out.warnings.iter().any(|w| w.detail.contains("quic(1)")));
}

#[test]
fn missing_server_or_port_counts_failed() {
    let out = parse(json!({ "outbounds": [
            { "type": "vless", "server_port": 443, "uuid": "u" },   // 缺 server
            { "type": "vless", "server": "a.com", "uuid": "u" },    // 缺 port
            { "type": "vless", "server": "", "server_port": 443, "uuid": "u" } // 空 server
        ] }));
    assert_eq!(out.servers.len(), 0);
    assert_eq!(out.failed, 3);
}

#[test]
fn port_zero_and_overflow_rejected() {
    let out = parse(json!({ "outbounds": [
            { "type": "vless", "server": "a.com", "server_port": 0, "uuid": "u" },
            { "type": "vless", "server": "a.com", "server_port": 70000, "uuid": "u" }
        ] }));
    assert_eq!(out.servers.len(), 0, "port 0 / 越界拒");
    assert_eq!(out.failed, 2);
}

#[test]
fn multiplex_and_naive_http3() {
    let out = parse(json!({ "outbounds": [
            { "type": "vless", "server": "a.com", "server_port": 443, "uuid": "u",
              "multiplex": { "enabled": true, "protocol": "smux", "max_connections": 4 } },
            { "type": "naive", "server": "n.com", "server_port": 443, "username": "x", "password": "y", "quic": true }
        ] }));
    let mux = out.servers[0].multiplex_settings.as_ref().unwrap();
    assert_eq!(mux.enabled, Some(true));
    assert_eq!(mux.protocol.as_deref(), Some("smux"));
    assert_eq!(mux.max_connections, Some(4));
    let naive = &out.servers[1];
    assert_eq!(naive.protocol, Protocol::Naive);
    assert_eq!(
        naive.naive_settings.as_ref().and_then(|n| n.use_http3),
        Some(true)
    );
}

#[test]
fn non_array_outbounds_is_empty() {
    let mut g = id_gen();
    let r = parse_singbox_outbounds(
        &json!({}),
        "s",
        "now",
        &mut g,
        ImportOrigin::RemoteSubscription,
    );
    assert_eq!(r.servers.len(), 0);
    assert_eq!((r.skipped, r.failed), (0, 0));
    let mut g2 = id_gen();
    let e = parse_singbox_endpoints(&json!({}), "s", "now", &mut g2, ImportOrigin::LocalFile);
    assert_eq!(e.servers.len(), 0);
    assert_eq!((e.skipped, e.failed), (0, 0));
}

// ── P1：未建模 type → custom 逃生舱 ───────────────────────────────────────────

#[test]
fn local_import_wraps_unmodeled_types_as_custom() {
    // 语料 = 真实存在于内核、Polaris **未建模**的 outbound type。
    // ⚠️ 2026-08-11：hysteria(v1) / tor 已进建模协议，故从本语料移出（它们现在走各自的建模腿，
    // 见 `hysteria_and_tor_map_to_modeled_protocols`）。留下的 shadowtls 是**故意**的：
    // 它在本仓以 shadowsocks 插件形态建模，作为**独立 outbound type** 仍无落点 ⇒ 仍该包 custom。
    let out = parse_local(json!({ "outbounds": [
            { "type": "shadowtls", "server": "st.example.com", "server_port": 443, "version": 3,
              "password": "pw", "tls": { "enabled": true, "server_name": "cdn.example.com" } },
            { "type": "direct", "tag": "direct" },
            { "type": "trojan", "tag": "T", "server": "t.com", "server_port": 443, "password": "p" }
        ] }));
    assert_eq!(out.servers.len(), 2, "1 custom + 1 建模 trojan");
    assert_eq!(out.skipped, 0, "透传后不再计 skipped");
    assert_eq!(out.failed, 0);
    assert!(out.warnings.is_empty(), "透传腿不产「跳过不支持类型」告警");

    // 唯一的 custom：shadowtls（独立 outbound type 无落点）。原文逐字透传。
    let st = &out.servers[0];
    assert_eq!(st.protocol, Protocol::Custom);
    assert_eq!(st.address, "st.example.com");
    assert_eq!(st.port, 443);
    let cs = st.custom_settings.as_ref().unwrap();
    assert_eq!(cs.is_endpoint, None, "outbounds[] 腿不置 isEndpoint");
    assert_eq!(cs.outbound.get("type").unwrap(), "shadowtls");
    assert_eq!(cs.outbound.get("version").unwrap(), 3);
    assert_eq!(cs.outbound.get("password").unwrap(), "pw");

    assert_eq!(out.servers[1].protocol, Protocol::Trojan, "建模腿不受影响");
}

#[test]
fn remote_subscription_never_wraps_custom() {
    // 反向对照（信任级分流）：**同一份**输入走订阅腿 → 一个 custom 都不产，仍旧 skipped + 告警。
    // 这条是安全不变量：custom 逃传把原文逐字下发内核，而 `tor` outbound 收
    // `executable_path`/`extra_args`（随包核 1.14.0-beta.7 `sing-box check` rc=0）
    // ⇒ 远端订阅一旦能造 custom 即等于任意本机命令执行。
    let doc = json!({ "outbounds": [
            { "type": "hysteria", "tag": "HY1-JP", "server": "hy1.example.com", "server_port": 8443 },
            { "type": "tor", "tag": "Tor", "executable_path": "/usr/bin/tor" },
            { "type": "trojan", "tag": "T", "server": "t.com", "server_port": 443, "password": "p" }
        ] });
    let out = parse(doc);
    // 2026-08-11：hysteria(v1) 已建模 ⇒ 订阅腿正常收它（它没有命令执行向量，与 tor 不同）。
    // tor 仍被跳过：`executable_path`/`extra_args` = 起任意本机程序，只许本地文件。
    assert_eq!(
        out.servers.len(),
        2,
        "建模 trojan + 建模 hysteria；tor 被信任级分流挡下"
    );
    assert!(out.servers.iter().all(|s| s.protocol != Protocol::Custom));
    assert!(
        out.servers.iter().all(|s| s.protocol != Protocol::Tor),
        "tor 从订阅入库了 —— executable_path 等于任意本机命令执行"
    );
    // 🔴 订阅腿**不填透传袋**：袋里任意键会随配置下发，而未知字段是 decode 阶段拒收
    // ⇒ 远端塞个乱键就能让整个核起不来。
    let hy = out
        .servers
        .iter()
        .find(|s| s.protocol == Protocol::Hysteria)
        .expect("hysteria 没入库");
    assert!(
        hy.hysteria_settings.as_ref().unwrap().extra.is_empty(),
        "订阅腿填了透传袋 —— 远端可借未知字段让整个核 decode 失败"
    );
    assert_eq!(out.skipped, 1);
    assert!(out.warnings.iter().any(|w| w.detail.contains("tor(1)")));
}

/// **逃生舱的价值验在这里**：导入产出的 custom 节点经 config-engine 生成回 sing-box outbound，
/// 未建模字段一个不少 —— 否则 P1 只是「从直接丢弃变成留下来但被吃掉」，不值得做。
///
/// 锁的是与 `098b41e`（`Outbound::extra` 真透传）的接线：那条修复回退成窄 struct
/// `from_value` 的话，`up_mbps`/`auth_str`/`executable_path` 会静默消失而本例转红。
#[test]
fn round_trip_custom_wrapped_node_survives_generation() {
    use polaris_config_engine::builder::outbound::build_proxy_outbound;
    use polaris_config_engine::singbox::DomainResolver;

    let out = parse_local(json!({ "outbounds": [
            { "type": "hysteria", "tag": "HY1", "server": "hy1.example.com", "server_port": 8443,
              "up_mbps": 100, "down_mbps": 500, "auth_str": "pw",
              "tls": { "enabled": true, "server_name": "hy1.example.com" } },
            { "type": "tor", "tag": "Tor", "executable_path": "/usr/bin/tor",
              "extra_args": ["--x"], "data_directory": "/var/lib/tor" }
        ] }));
    assert_eq!(out.servers.len(), 2);

    let hy = serde_json::to_value(
        build_proxy_outbound(
            &out.servers[0],
            "proxy-1",
            &DomainResolver::Tag("dns-bootstrap".to_string()),
            "x64",
            "linux",
        )
        .expect("valid test outbound"),
    )
    .unwrap();
    assert_eq!(
        hy.get("type").unwrap(),
        "hysteria",
        "type 原样，非 \"custom\""
    );
    assert_eq!(
        hy.get("tag").unwrap(),
        "proxy-1",
        "tag 被生成侧覆盖（既有语义）"
    );
    assert_eq!(hy.get("up_mbps").unwrap(), 100, "未建模字段必须活着下发");
    assert_eq!(hy.get("down_mbps").unwrap(), 500);
    assert_eq!(hy.get("auth_str").unwrap(), "pw");
    assert_eq!(hy.get("server").unwrap(), "hy1.example.com");
    assert_eq!(hy.get("server_port").unwrap(), 8443);

    let tor = serde_json::to_value(
        build_proxy_outbound(
            &out.servers[1],
            "proxy-2",
            &DomainResolver::Tag("dns-bootstrap".to_string()),
            "x64",
            "linux",
        )
        .expect("valid test outbound"),
    )
    .unwrap();
    assert_eq!(tor.get("type").unwrap(), "tor");
    assert_eq!(tor.get("executable_path").unwrap(), "/usr/bin/tor");
    assert_eq!(tor.get("extra_args").unwrap(), &json!(["--x"]));
    assert_eq!(tor.get("data_directory").unwrap(), "/var/lib/tor");
}

/// 透传袋的旧键在**入口**就改名：导入是用户文件进入本仓数据结构的第一道。
///
/// 判据与「为什么是替换不是并写」见 [`polaris_config_engine::legacy_keys`]：内核的兼容语义是
/// 「新字段为零才取旧值」⇒ 并写会在用户把窗口调回 0（= 用内核默认）时让旧值悄悄生效。
///
/// 早改一步的收益是：此后「导入 → 编辑 → 保存」全程看到的都是新名，表单与落盘内容一致。
/// 生成侧另有同一个函数兜住**本次改动之前就已落盘**的旧配置（那批不会再走一次导入），
/// 两处不是重复：这里管新进来的，那里管已经在里面的。
#[test]
fn hysteria_v1_legacy_keys_are_renamed_at_import() {
    use polaris_config_engine::legacy_keys::HYSTERIA_V1_LEGACY_KEYS;

    const EXACT_HYSTERIA_V1_MIGRATION_ORACLE: [(&str, &str); 5] = [
        ("recv_window_conn", "connection_receive_window"),
        ("recv_window", "stream_receive_window"),
        ("recv_window_client", "stream_receive_window"),
        ("max_conn_client", "max_concurrent_streams"),
        ("disable_mtu_discovery", "disable_path_mtu_discovery"),
    ];
    assert_eq!(
        HYSTERIA_V1_LEGACY_KEYS,
        EXACT_HYSTERIA_V1_MIGRATION_ORACLE.as_slice(),
        "Hysteria v1 迁移契约不再是精确五键"
    );

    let legacy_fixture = [
        ("recv_window_conn", json!(16_777_216u32)),
        ("recv_window", json!(8_388_608u32)),
        ("recv_window_client", json!(4_194_304u32)),
        ("max_conn_client", json!(1024u32)),
        ("disable_mtu_discovery", json!(true)),
    ];
    let mut outbound = json!({
        "type": "hysteria", "tag": "HY1", "server": "hy1.example.com", "server_port": 8443,
        "up_mbps": 100, "down_mbps": 500, "auth_str": "pw",
        // 不在迁移表里的未建模键：袋子本身的判据。
        "initial_packet_size": 1200
    });
    for (old, value) in &legacy_fixture {
        outbound
            .as_object_mut()
            .expect("fixture outbound 必须是对象")
            .insert((*old).to_string(), value.clone());
    }
    let out = parse_local(json!({ "outbounds": [outbound] }));
    let bag = &out.servers[0].hysteria_settings.as_ref().unwrap().extra;

    let migrated_expected = [
        ("connection_receive_window", json!(16_777_216u32)),
        ("stream_receive_window", json!(8_388_608u32)),
        ("max_concurrent_streams", json!(1024u32)),
        ("disable_path_mtu_discovery", json!(true)),
    ];
    for (new, expected) in &migrated_expected {
        assert_eq!(&bag[*new], expected, "{new} 迁移值不对");
    }
    assert_eq!(bag["initial_packet_size"], json!(1200u32));

    for (old, new) in EXACT_HYSTERIA_V1_MIGRATION_ORACLE {
        assert!(
            bag.get(old).is_none(),
            "袋子里还留着 1.16 会移除的旧键 {old:?}（应已替换为 {new:?}）"
        );
    }
}

#[test]
fn malformed_type_never_wrapped_even_locally() {
    // 形状判据与生成侧 `custom_outbound_type` 同源 + 上游的「type 非空白」：
    //  - 缺 type / 空串 / 纯空白 → 落盘门 `protocol_requirement_ok("custom")` 会剔，别造；
    //  - **非字符串 type**（数字）→ 生成侧 `custom_outbound_type` 返 None ⇒ 导得进也会被剔
    //    （这正是「导入侧另写一份判据」会产生的第三种分叉）。
    let doc = json!({ "outbounds": [
            { "tag": "x", "server": "a.com" },
            { "type": "", "server": "b.com" },
            { "type": "   ", "server": "c.com" },
            { "type": 42, "server": "d.com" }
        ] });
    for out in [parse_local(doc.clone()), parse(doc)] {
        assert_eq!(out.servers.len(), 0);
        assert!(out.servers.iter().all(|s| s.protocol != Protocol::Custom));
        assert_eq!(out.skipped, 4);
    }
}

#[test]
fn internal_types_never_wrapped() {
    // direct/block/dns/selector/urltest 是内核内部 outbound，不是节点 —— 两条腿都静默忽略。
    let doc = json!({ "outbounds": [
            { "type": "direct", "tag": "d" }, { "type": "block", "tag": "b" },
            { "type": "dns", "tag": "dns" }, { "type": "selector", "tag": "s", "outbounds": [] },
            { "type": "urltest", "tag": "u", "outbounds": [] }
        ] });
    let out = parse_local(doc);
    assert_eq!(out.servers.len(), 0, "内部 type 不得被包成 custom 节点");
    assert_eq!((out.skipped, out.failed), (0, 0));
    assert!(out.warnings.is_empty());
}

// ── P2：endpoints[] ─────────────────────────────────────────────────────────

/// 与 `sing-box check` 验过的那份 endpoints 语料同形（见本批交付说明）。
fn wg_endpoint_doc() -> Value {
    json!({ "endpoints": [{
            "type": "wireguard",
            "tag": "WG-HK",
            "system": true,
            "mtu": 1408,
            "address": ["172.16.0.2/32", "fd00::2/128"],
            "private_key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAEk=",
            "listen_port": 51820,
            "udp_timeout": "5m",
            "workers": 2,
            "peers": [{
                "address": "wg.example.com",
                "port": 2408,
                "public_key": "bmXOC+F1FxEMF9dyiK2H5/1SUtzH0JuVo51h2wPfgyo=",
                "pre_shared_key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAEk=",
                "allowed_ips": ["0.0.0.0/0", "::/0", "10.8.0.0/24"],
                "persistent_keepalive_interval": 25,
                "reserved": [1, 2, 3]
            }]
        }] })
}

#[test]
fn wireguard_endpoint_full_mapping() {
    let out = parse_eps(wg_endpoint_doc(), ImportOrigin::RemoteSubscription);
    assert_eq!(out.servers.len(), 1, "endpoints-only 订阅不再恒 0 节点");
    assert_eq!((out.skipped, out.failed), (0, 0));
    let s = &out.servers[0];
    assert_eq!(s.protocol, Protocol::Wireguard);
    assert_eq!(s.name, "WG-HK", "tag → name");
    assert_eq!(s.address, "wg.example.com", "peers[0].address → address");
    assert_eq!(s.port, 2408, "peers[0].port → port");
    assert_eq!(s.subscription_id.as_deref(), Some("sub1"));
    let wg = s.wireguard_settings.as_ref().unwrap();
    assert_eq!(
        wg.private_key.as_deref(),
        Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAEk=")
    );
    assert_eq!(wg.local_address, vec!["172.16.0.2/32", "fd00::2/128"]);
    assert_eq!(
        wg.peer_public_key.as_deref(),
        Some("bmXOC+F1FxEMF9dyiK2H5/1SUtzH0JuVo51h2wPfgyo=")
    );
    assert_eq!(
        wg.pre_shared_key.as_deref(),
        Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAEk=")
    );
    assert_eq!(
        wg.allowed_ips,
        vec!["10.8.0.0/24"],
        "catch-all 抽进 allowInternet，allowedIPs 只留具体段（与 wg-quick 导入腿同源）"
    );
    assert_eq!(wg.allow_internet, Some(true));
    assert_eq!(wg.persistent_keepalive, Some(25));
    assert_eq!(wg.mtu, Some(1408));
    assert_eq!(wg.reserved, vec![1, 2, 3]);
    assert!(serde_json::to_value(wg)
        .unwrap()
        .get("reverseMesh")
        .is_none());
}

#[test]
fn wireguard_endpoint_without_catch_all_is_mesh_only() {
    let out = parse_eps(
        json!({ "endpoints": [{
                "type": "wireguard", "address": ["10.0.0.2/32"], "private_key": "pk",
                "peers": [{ "address": "1.2.3.4", "port": 51820, "public_key": "pub",
                            "allowed_ips": ["10.0.0.0/24"] }]
            }] }),
        ImportOrigin::RemoteSubscription,
    );
    let s = &out.servers[0];
    assert_eq!(s.name, "1.2.3.4:51820", "无 tag → addr:port 兜底");
    let wg = s.wireguard_settings.as_ref().unwrap();
    assert_eq!(wg.allow_internet, Some(false), "无 catch-all → 仅组网");
    assert_eq!(wg.allowed_ips, vec!["10.0.0.0/24"]);
    assert_eq!(
        wg.persistent_keepalive,
        Some(0),
        "源缺省关闭保活，不能继承本机 25 秒默认"
    );
    assert_eq!(wg.mtu, None);
    assert!(wg.reserved.is_empty());
    assert_eq!(wg.pre_shared_key, None);
}

#[test]
fn wireguard_endpoint_missing_required_counts_failed() {
    // 逐条对应落盘门：`protocol_requirement_ok("wireguard")`（privateKey / peerPublicKey /
    // 非空 localAddress）+ `sanitize_servers` 的 address / port∈1..=65535。
    let out = parse_eps(
        json!({ "endpoints": [
                { "type": "wireguard", "address": ["10.0.0.2/32"],
                  "peers": [{ "address": "1.2.3.4", "port": 1, "public_key": "pub" }] },   // 缺 private_key
                { "type": "wireguard", "private_key": "pk", "address": ["10.0.0.2/32"],
                  "peers": [{ "address": "1.2.3.4", "port": 1 }] },                        // 缺 public_key
                { "type": "wireguard", "private_key": "pk",
                  "peers": [{ "address": "1.2.3.4", "port": 1, "public_key": "pub" }] },   // 缺 address[]
                { "type": "wireguard", "private_key": "pk", "address": ["10.0.0.2/32"] },  // 缺 peers
                { "type": "wireguard", "private_key": "pk", "address": ["10.0.0.2/32"],
                  "peers": [{ "port": 1, "public_key": "pub" }] },                         // peer 缺 address
                { "type": "wireguard", "private_key": "pk", "address": ["10.0.0.2/32"],
                  "peers": [{ "address": "1.2.3.4", "port": 0, "public_key": "pub" }] }    // port 0
            ] }),
        ImportOrigin::RemoteSubscription,
    );
    assert_eq!(out.servers.len(), 0);
    assert_eq!(out.failed, 6);
    assert_eq!(out.skipped, 0);
    assert!(out
        .warnings
        .iter()
        .any(|w| w.kind == Notice::WireGuardFields && w.detail == "6"));
}

#[test]
fn wireguard_endpoint_reserved_must_be_exactly_three() {
    // 与生成侧 `if s.reserved.len() == 3` 对称：残值等价缺席，不留半截数组。
    let out = parse_eps(
        json!({ "endpoints": [{
                "type": "wireguard", "address": ["10.0.0.2/32"], "private_key": "pk",
                "peers": [{ "address": "1.2.3.4", "port": 1, "public_key": "pub",
                            "reserved": [1, 2] }]
            }] }),
        ImportOrigin::RemoteSubscription,
    );
    assert!(out.servers[0]
        .wireguard_settings
        .as_ref()
        .unwrap()
        .reserved
        .is_empty());
}

#[test]
fn wireguard_multiple_peers_are_rejected_without_truncation() {
    let one = json!({ "address": "peer.example", "port": 51820, "public_key": "key", "allowed_ips": ["0.0.0.0/0"] });
    let r = parse_eps(
        json!({ "endpoints": [{ "type": "wireguard", "tag": "multi", "private_key": "private",
        "address": ["10.0.0.2/32"], "peers": [one.clone(), one] }] }),
        ImportOrigin::RemoteSubscription,
    );
    assert_eq!((r.servers.len(), r.skipped, r.failed), (0, 1, 0));
    assert!(
        r.warnings.iter().any(|w| w.kind == Notice::WireGuardPeers),
        "{:?}",
        r.warnings
    );
}

#[test]
fn tailscale_local_auth_key_imports_but_remote_auth_key_is_rejected() {
    let doc = json!({ "endpoints": [{
        "type": "tailscale", "tag": "TS", "auth_key": "tskey-auth-SECRET",
        "hostname": "victim", "control_url": "https://ctl.example.com"
    }] });
    let local = parse_eps(doc.clone(), ImportOrigin::LocalFile);
    assert_eq!(local.servers.len(), 1);
    assert_eq!(local.servers[0].protocol, Protocol::Tailscale);
    assert_eq!(
        local.servers[0]
            .tailscale_settings
            .as_ref()
            .unwrap()
            .auth_key
            .as_deref(),
        Some("tskey-auth-SECRET")
    );
    let remote = parse_eps(doc, ImportOrigin::RemoteSubscription);
    assert!(remote.servers.is_empty());
    assert_eq!(remote.failed, 1);
    assert!(remote
        .warnings
        .iter()
        .any(|w| w.detail.contains("auth_key")));
    assert!(remote
        .warnings
        .iter()
        .any(|w| w.detail.contains("local authorization")));
    assert!(remote
        .warnings
        .iter()
        .all(|w| !w.detail.contains("tskey-auth-SECRET")));
}

#[test]
fn tailscale_safe_remote_subset_and_local_managed_paths() {
    let safe = json!({ "endpoints": [{
        "type":"tailscale", "tag":"source-a", "control_url":"https://ctl.example.com/",
        "hostname":"device-a", "ephemeral":true, "accept_routes":true,
        "exit_node":"exit-a", "exit_node_allow_lan_access":true,
        "on_demand":true, "ssh_server":{"enabled":false,"disable_pty":false}
    }] });
    let remote = parse_eps(safe, ImportOrigin::RemoteSubscription);
    assert_eq!(remote.servers.len(), 1, "{:?}", remote.warnings);
    let server = &remote.servers[0];
    let ts = server.tailscale_settings.as_deref().unwrap();
    assert_eq!(ts.source_tag.as_deref(), Some("source-a"));
    assert_eq!(ts.control_url.as_deref(), Some("https://ctl.example.com/"));
    assert_eq!(
        ts.allow_internet, None,
        "TS full-tunnel policy is derived from exit_node"
    );
    assert_eq!(ts.exit_node.as_deref(), Some("exit-a"));
    assert_eq!(ts.accept_routes, Some(true));
    assert_eq!(ts.ephemeral, Some(true));
    assert_eq!(server.on_demand, Some(true));

    let local = parse_eps(
        json!({"endpoints":[{
            "type":"tailscale", "tag":"local", "state_directory":"/other/state",
            "taildrop_directory":"/other/drop", "system_interface":true,
            "system_interface_name":"other-ts", "advertise_routes":["10.10.0.0/16"],
            "ssh_server":{"enabled":true,"disable_forwarding":false}
        }]}),
        ImportOrigin::LocalFile,
    );
    assert_eq!(local.servers.len(), 1, "{:?}", local.warnings);
    let normalized = serde_json::to_value(&local.servers[0]).unwrap();
    assert!(normalized["tailscaleSettings"].get("reverseMesh").is_none());
    assert_eq!(
        normalized["tailscaleSettings"]["advertiseRoutes"],
        json!(["10.10.0.0/16"])
    );
    assert_eq!(
        local.servers[0]
            .tailscale_settings
            .as_deref()
            .unwrap()
            .ssh_server,
        Some(true)
    );
    assert_eq!(local.warnings.len(), 3);
    assert!(local.warnings.iter().all(|w| !w.detail.contains("/other/")));
}

#[test]
fn tailscale_rejects_unrepresentable_and_unsafe_fields_by_name_only() {
    for (key, value, origin) in [
        ("relay_server_port", json!(0), ImportOrigin::LocalFile),
        (
            "advertise_routes",
            json!("10.0.0.0/8"),
            ImportOrigin::LocalFile,
        ),
        (
            "advertise_routes",
            json!(["0.0.0.0/0"]),
            ImportOrigin::LocalFile,
        ),
        (
            "advertise_routes",
            json!(["0:0:0:0:0:0:0:0/0"]),
            ImportOrigin::LocalFile,
        ),
        ("advertise_routes", json!(["bad"]), ImportOrigin::LocalFile),
        ("advertise_exit_node", json!(true), ImportOrigin::LocalFile),
        ("exit_node", json!("auto:any"), ImportOrigin::LocalFile),
        ("exit_node", json!("auto:other"), ImportOrigin::LocalFile),
        (
            "ssh_server",
            json!({"enabled":true,"disable_sftp":true}),
            ImportOrigin::LocalFile,
        ),
        ("detour", json!(false), ImportOrigin::LocalFile),
        ("unknown_effect", json!(true), ImportOrigin::LocalFile),
        (
            "state_directory",
            json!("/private/path"),
            ImportOrigin::RemoteSubscription,
        ),
        (
            "system_interface",
            json!(true),
            ImportOrigin::RemoteSubscription,
        ),
        ("ssh_server", json!(true), ImportOrigin::RemoteSubscription),
    ] {
        let mut ep = json!({"type":"tailscale", "tag":"safe"});
        ep.as_object_mut().unwrap().insert(key.into(), value);
        let out = parse_eps(json!({"endpoints":[ep]}), origin);
        assert!(out.servers.is_empty(), "{key} {origin:?}");
        assert_eq!(out.failed, 1, "{key} {origin:?}");
        assert!(
            out.warnings.iter().any(|w| w.detail.contains(key)),
            "{key} {origin:?}"
        );
        assert!(out
            .warnings
            .iter()
            .all(|w| !w.detail.contains("/private/path")));
        match key {
            "relay_server_port" => {
                assert!(out.warnings.iter().any(|w| w.kind == Notice::TailscalePort))
            }
            "exit_node" => assert!(out.warnings.iter().any(|w| w.kind == Notice::TailscaleExit)),
            "ssh_server" if origin == ImportOrigin::LocalFile => {
                assert!(out.warnings.iter().any(|w| w.kind == Notice::TailscaleSsh))
            }
            _ => {}
        }
    }
}

#[test]
fn portable_vpn_clients_are_modeled_but_system_ikev2_stays_local_and_custom() {
    let doc = json!({ "endpoints": [
            { "type": "openconnect", "tag": "OC", "server": "vpn.example.com:443",
              "username": "u", "password": "p" },
            { "type": "openvpn-client", "server": "ovpn.example.com", "server_port": 1194,
              "username": "u", "password": "p",
              "tls": { "peer_fingerprint":
                       "e0593c478275d2bd1722039e5b7ba37fd39cd75cacff0a81bc66b46b5628f9bf" } },
            { "type": "ikev2-client", "tag": "Native", "server": "ike.example.com",
              "system": true, "name": "test-vpn", "pre_shared_key": "test-only" }
        ] });
    let out = parse_eps(doc.clone(), ImportOrigin::LocalFile);
    assert_eq!(out.servers.len(), 3);
    assert_eq!(out.servers[2].protocol, Protocol::Custom);
    assert_eq!((out.skipped, out.failed), (0, 0));
    // 2026-08-11：二者已进建模协议 ⇒ 不再包 custom，而是各归各的设置结构。
    assert_eq!(out.servers[0].protocol, Protocol::Openconnect);
    assert_eq!(out.servers[1].protocol, Protocol::OpenvpnClient);
    assert_eq!(out.servers[0].name, "OC");
    // openconnect 的 server 是 host:port 单串 ⇒ address/port 由它拆出（落盘门要这两项）。
    assert_eq!(out.servers[0].address, "vpn.example.com");
    assert_eq!(out.servers[0].port, 443);
    let oc = out.servers[0].openconnect_settings.as_ref().unwrap();
    assert_eq!(
        oc.server.as_deref(),
        Some("vpn.example.com:443"),
        "原串保留"
    );
    assert_eq!(oc.username.as_deref(), Some("u"));
    // 命名口径随之改变：custom 腿用 type 作名，建模腿走 new_server ⇒ 无 tag 时用 addr:port。
    // 这是形态变化不是回归 —— 与其余 15 个建模协议一致了。
    assert_eq!(
        out.servers[1].name, "ovpn.example.com:1194",
        "无 tag → addr:port"
    );
    assert_eq!(out.servers[1].port, 1194);
    // 未建模的 tls.peer_fingerprint 走透传袋（本地文件才填）—— 逐字保全，
    // 否则「导入 → 编辑 → 保存」会把内核唯一的 TLS 材料丢掉，节点从能连变成起不来。
    let ov = out.servers[1].openvpn_client_settings.as_ref().unwrap();
    assert_eq!(
        ov.tls
            .as_ref()
            .and_then(|t| t.extra.get("peer_fingerprint"))
            .and_then(|v| v.as_str()),
        Some("e0593c478275d2bd1722039e5b7ba37fd39cd75cacff0a81bc66b46b5628f9bf"),
        "未建模的 TLS 材料被丢掉了"
    );

    // 订阅腿：可移植凭据与网络字段也可导入。
    let remote = parse_eps(doc, ImportOrigin::RemoteSubscription);
    assert_eq!(
        (remote.servers.len(), remote.skipped, remote.failed),
        (2, 1, 0)
    );
}

/// sing-box `tls.certificate_sha256` / `certificate_public_key_sha256`：Listable（单串或数组）都收，
/// base64 原文保留 —— 生成侧再转一次必须逐字回到原值（往返闭合）。
#[test]
fn tls_cert_pins_imported_and_round_trip_through_the_builder() {
    use polaris_config_engine::builder::outbound::build_proxy_outbound;
    use polaris_config_engine::singbox::DomainResolver;

    const B64: &str = "LXEWQrcmsEQBYnyp+6wy9chTD7GQPMTbAiWHF5IaSIE=";
    const B64_2: &str = "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";
    let out = parse(json!({ "outbounds": [{
            "type": "trojan", "server": "t.com", "server_port": 443, "password": "pw",
            "tls": { "enabled": true, "server_name": "s.com",
                     "certificate_sha256": [B64, B64_2],
                     "certificate_public_key_sha256": B64 }
        }] }));
    let s = &out.servers[0];
    let tls = s.tls_settings.as_ref().unwrap();
    assert_eq!(
        tls.certificate_sha256.as_deref(),
        Some(format!("{B64},{B64_2}").as_str())
    );
    assert_eq!(tls.certificate_public_key_sha256.as_deref(), Some(B64));

    let resolver = DomainResolver::Tag("dns-bootstrap".to_string());
    let ob = serde_json::to_value(
        build_proxy_outbound(s, "p", &resolver, "x64", "linux").expect("valid test outbound"),
    )
    .unwrap();
    assert_eq!(ob["tls"]["certificate_sha256"], json!([B64, B64_2]));
    assert_eq!(ob["tls"]["certificate_public_key_sha256"], json!([B64]));
}

// ── I1：masque-client / tailcat 导入（2026-09-24）─────────────────────────────────

const TC_PUB: &str = "lPLDHP0YorENQouqgSUx1GHu+3OcDc/F71Z3roMTSy4=";
const TC_DISCO: &str = "qQ+kiWwZ8BrTYDZpj+6bnx2JxWxx0SAh1krqPGndCmQ=";
const TC_PSK: &str = "Z/ieR+hhJp4BrgYOuu/v6aBC6yOsxfJMynnLwRjodrA=";
const PIN_B64: &str = "LXEWQrcmsEQBYnyp+6wy9chTD7GQPMTbAiWHF5IaSIE=";
const PIN_HEX: &str = "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881";

/// 本机文件里的一份 MASQUE + Tailcat 语料：每个节点都带「会被生成侧剥掉的键」与「无害的未建模键」，
/// 供映射单测与真核往返共用。
fn masque_tailcat_doc() -> Value {
    json!({
        "endpoints": [{
            "type": "masque-client", "tag": "MQ3", "server": "mq.example.com", "server_port": 18443,
            "username": "u", "password": "p", "on_demand": true, "bind_interface": "eth9",
            "domain_resolver": "dns-x",
            "path": "/.well-known/masque/ip/", "mtu": 1400,
            "headers": { "Authorization": "Bearer t", "X-A": ["1", "2"] },
            "tls": { "enabled": true, "server_name": "sni.example.com", "insecure": true,
                     "certificate_sha256": [PIN_HEX],
                     "certificate_public_key_sha256": PIN_B64,
                     "alpn": ["h3"], "utls": { "enabled": true, "fingerprint": "chrome" } },
            // 无害的未建模键（缺省版本下 H2/QUIC 键都收）—— 必须活着到产物。
            "udp_timeout": "5m", "max_concurrent_streams": 8, "connect_timeout": "7s",
            // 生成侧恒剥的三个键。
            "system": true, "name": "mq0", "advertise_routes": ["10.0.0.0/8"]
        }, {
            "type": "masque-client", "tag": "MQ2", "server": "mq.example.com", "server_port": 18444,
            "version": 2, "idle_timeout": "30s", "initial_packet_size": 1280
        }],
        "outbounds": [{
            "type": "tailcat", "tag": "TC-REGION",
            "server_public_key": TC_PUB, "server_disco_key": TC_DISCO, "pre_shared_key": TC_PSK,
            "derp_region": 900, "derp_map_url": "https://derp.example/derpmap.json",
            "http_client": { "detour": "proxy" }, "bind_interface": "eth9",
            "connect_timeout": "7s", "server": "stray.example.com"
        }, {
            "type": "tailcat", "tag": "TC-SERVERS",
            "server_public_key": TC_PUB, "server_disco_key": TC_DISCO,
            "derp_servers": [ "derp1.example.com",
                              { "host": "derp2.example.com", "derp_port": 18444 } ],
            "derp_region": 0, "derp_map_url": "https://leftover.example/derpmap.json"
        }]
    })
}

fn parse_doc(doc: &Value, origin: ImportOrigin) -> ClashParseResult {
    let mut g = id_gen();
    crate::subscription::parse_subscription(
        &doc.to_string(),
        "",
        "2026-09-24T00:00:00Z",
        &mut g,
        origin,
    )
}

fn by_name<'a>(r: &'a ClashParseResult, name: &str) -> &'a ServerConfig {
    r.servers
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("缺节点 {name}：{:?}", r.servers))
}

/// MASQUE 本地文件映射：顶层字段 / TLS 四项 / 具名设置 / 透传袋各归各位；生成侧会剥掉的键**不存**并告警。
///
/// **反向对照**：同一个袋里的 `udp_timeout` / `max_concurrent_streams` / `connect_timeout` 必须留下 ——
/// 证明「剥」只剥了生成侧不下发的键，而不是把袋子整个清空（全清也能让禁止键断言变绿）。
/// v2 节点同理：`idle_timeout`（H2 键）留下、`initial_packet_size`（QUIC 键）剥掉。
#[test]
fn masque_client_local_mapping_strips_what_generation_would_drop() {
    let r = parse_doc(&masque_tailcat_doc(), ImportOrigin::LocalFile);
    assert_eq!((r.skipped, r.failed), (0, 0), "{:?}", r.warnings);

    let m = by_name(&r, "MQ3");
    assert_eq!(m.protocol, Protocol::MasqueClient);
    assert_eq!((m.address.as_str(), m.port), ("mq.example.com", 18443));
    assert_eq!(m.username.as_deref(), Some("u"));
    assert_eq!(m.password.as_deref(), Some("p"));
    assert_eq!(m.on_demand, Some(true));
    assert_eq!(m.bind_interface.as_deref(), Some("eth9"));
    assert_eq!(
        m.detour, None,
        "此成功样例未声明代理链；独立用例覆盖保留及拒绝"
    );
    assert_eq!(m.security, Some(SecurityMode::Tls));
    let tls = m.tls_settings.as_ref().unwrap();
    assert_eq!(tls.server_name.as_deref(), Some("sni.example.com"));
    assert_eq!(tls.allow_insecure, Some(true));
    assert_eq!(
        tls.certificate_sha256.as_deref(),
        Some(PIN_HEX),
        "合法 pin 原文保留；混合非法 pin 必须拒绝整个节点"
    );
    assert_eq!(tls.certificate_public_key_sha256.as_deref(), Some(PIN_B64));
    assert_eq!(tls.alpn, None, "MASQUE 生成侧不下发 alpn，存下来就是假设置");
    assert_eq!(tls.fingerprint, None, "MASQUE 生成侧不下发 uTLS");

    let ms = m.masque_client_settings.as_ref().unwrap();
    assert_eq!(ms.path.as_deref(), Some("/.well-known/masque/ip/"));
    assert_eq!(ms.mtu, Some(1400));
    assert_eq!(ms.headers.as_ref().unwrap()["X-A"], json!(["1", "2"]));
    for k in ["system", "name", "advertise_routes"] {
        assert!(
            !ms.extra.contains_key(k),
            "生成侧恒剥的 `{k}` 被存进了透传袋"
        );
    }
    for k in ["udp_timeout", "max_concurrent_streams", "connect_timeout"] {
        assert!(
            ms.extra.contains_key(k),
            "反向对照：无害的未建模键 `{k}` 被丢了"
        );
    }
    let w = r
        .warnings
        .iter()
        .find(|w| w.kind == Notice::IgnoredFields && w.detail.starts_with("MQ3 ("))
        .expect("剥键没有告警");
    for k in ["system", "name", "advertise_routes", "tls.alpn", "tls.utls"] {
        assert!(w.detail.contains(k), "告警里缺 `{k}`：{w}");
    }

    let v2 = by_name(&r, "MQ2");
    let v2s = v2.masque_client_settings.as_ref().unwrap();
    assert_eq!(v2s.version, Some(2));
    assert!(v2s.extra.contains_key("idle_timeout"), "v2 下 H2 键应保留");
    assert!(
        !v2s.extra.contains_key("initial_packet_size"),
        "v2 下 QUIC 键生成侧会剥，不该存"
    );
    assert!(r.warnings.iter().any(|w| w.kind == Notice::IgnoredFields
        && w.detail.starts_with("MQ2 (")
        && w.detail.contains("initial_packet_size")));
}

/// 生成侧会剔除的 MASQUE 节点（path 不以 `/` 开头、version > 3）与缺地址的节点：计 failed，不入库。
/// 反向对照：合法 path 的同形节点照常入库。
#[test]
fn masque_client_that_generation_would_drop_counts_failed() {
    let base = json!({ "type": "masque-client", "server": "mq.example.com", "server_port": 443 });
    let with = |k: &str, v: Value| {
        let mut e = base.clone();
        e[k] = v;
        e
    };
    let doc = json!({ "endpoints": [
        with("path", json!("no-slash")),
        with("version", json!(4)),
        with("server_port", Value::Null),
        with("path", json!("/ok")),
    ] });
    let r = parse_eps(doc, ImportOrigin::LocalFile);
    assert_eq!(r.failed, 3);
    assert_eq!(r.servers.len(), 1, "反向对照：合法节点应入库");
    assert_eq!(
        r.servers[0]
            .masque_client_settings
            .as_ref()
            .unwrap()
            .path
            .as_deref(),
        Some("/ok")
    );
    assert!(r
        .warnings
        .iter()
        .any(|w| w.kind == Notice::MasqueSettings && w.detail == "3"));
}

/// outbounds / endpoints 混排订阅：节点按 selector/urltest 成员首次出现的顺序排列，endpoints 节点
/// 不再整体落到末尾；未被任何组引用的节点排在其后并保持「先 outbounds 后 endpoints」。节点 id 不随重排变化。
#[test]
fn singbox_document_orders_nodes_by_group_members() {
    let vless = |tag: &str| json!({ "type": "vless", "tag": tag, "server": "e.com", "server_port": 443, "uuid": "u" });
    let masque = |tag: &str| json!({ "type": "masque-client", "tag": tag, "server": "mq.example.com", "server_port": 443 });
    let groups = [
        json!({ "type": "selector", "tag": "G", "outbounds": ["auto", "A", "MQ", "B"] }),
        json!({ "type": "urltest", "tag": "auto", "outbounds": ["B", "C"] }),
    ];
    let nodes = [vless("U"), vless("A"), vless("B"), vless("C")];
    let doc = json!({
        "outbounds": groups.iter().chain(&nodes).collect::<Vec<_>>(),
        "endpoints": [masque("MQ-X"), masque("MQ")],
    });
    let r = parse_doc(&doc, ImportOrigin::RemoteSubscription);
    let names: Vec<&str> = r.servers.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        ["A", "MQ", "B", "C", "U", "MQ-X"],
        "{:?}",
        r.warnings
    );

    let baseline = parse_doc(
        &json!({ "outbounds": nodes, "endpoints": doc["endpoints"] }),
        ImportOrigin::RemoteSubscription,
    );
    for s in &r.servers {
        assert_eq!(
            s.id,
            by_name(&baseline, &s.name).id,
            "重排改变了 {} 的 id",
            s.name
        );
    }
}

/// Tailcat 本地文件映射：key / DERP 进具名字段，`http_client` 不存并告警（出口由生成侧决定），
/// servers 模式残留的 region / URL 不存并告警，袋里生成侧会剥的 `server` 不存。
///
/// **反向对照**：同袋的 `connect_timeout` 必须留下。
#[test]
fn tailcat_local_mapping_strips_what_generation_would_drop() {
    let r = parse_doc(&masque_tailcat_doc(), ImportOrigin::LocalFile);
    let t = by_name(&r, "TC-REGION");
    assert_eq!(t.protocol, Protocol::Tailcat);
    assert_eq!((t.address.as_str(), t.port), ("", 0), "无地址协议");
    assert_eq!(t.bind_interface.as_deref(), Some("eth9"));
    assert_eq!(t.detour, None);
    let ts = t.tailcat_settings.as_ref().unwrap();
    assert_eq!(ts.server_public_key.as_deref(), Some(TC_PUB));
    assert_eq!(ts.server_disco_key.as_deref(), Some(TC_DISCO));
    assert_eq!(ts.pre_shared_key.as_deref(), Some(TC_PSK));
    assert_eq!(ts.derp_region, Some(900));
    assert_eq!(
        ts.derp_map_url.as_deref(),
        Some("https://derp.example/derpmap.json")
    );
    assert!(!ts.extra.contains_key("http_client"));
    assert!(
        !ts.extra.contains_key("server"),
        "生成侧会剥的 `server` 被存了"
    );
    assert!(
        ts.extra.contains_key("connect_timeout"),
        "反向对照：无害的未建模键被丢了"
    );
    let w = r
        .warnings
        .iter()
        .find(|w| w.kind == Notice::IgnoredFields && w.detail.starts_with("TC-REGION ("))
        .expect("剥键没有告警");
    assert!(
        w.detail.contains("http_client") && w.detail.contains("server"),
        "{w}"
    );

    let s = by_name(&r, "TC-SERVERS");
    let ss = s.tailcat_settings.as_ref().unwrap();
    assert_eq!(ss.derp_servers.len(), 2);
    assert_eq!((ss.derp_region, ss.derp_map_url.as_deref()), (None, None));
    assert!(r.warnings.iter().any(|w| w.kind == Notice::IgnoredFields
        && w.detail.starts_with("TC-SERVERS (")
        && w.detail.contains("derp_region")
        && w.detail.contains("derp_map_url")));
}

/// `tailcat_emit_check` 不过的节点（hex 误填公钥 / region 与 servers 同时设 / 缺 disco key）计 failed；
/// 反向对照：合格节点入库。
#[test]
fn tailcat_that_generation_would_drop_counts_failed() {
    let good = json!({ "type": "tailcat", "server_public_key": TC_PUB,
                       "server_disco_key": TC_DISCO, "derp_region": 1 });
    let with = |k: &str, v: Value| {
        let mut o = good.clone();
        o[k] = v;
        o
    };
    let r = parse_local(json!({ "outbounds": [
        with("server_public_key", json!(PIN_HEX)),
        with("derp_servers", json!(["derp.example.com"])),
        with("server_disco_key", Value::Null),
        good,
    ] }));
    assert_eq!(r.failed, 3);
    assert_eq!(r.servers.len(), 1, "反向对照：合格节点应入库");
    assert_eq!(r.servers[0].protocol, Protocol::Tailcat);
}

/// 远端按字段筛选：本机接口等依赖拒绝，纯网络节点仍能导入。
#[test]
fn remote_subscription_filters_masque_and_tailcat_by_fields() {
    let r = parse_doc(&masque_tailcat_doc(), ImportOrigin::RemoteSubscription);
    assert_eq!((r.servers.len(), r.skipped, r.failed), (2, 2, 0));
    assert_eq!(by_name(&r, "MQ2").protocol, Protocol::MasqueClient);
    assert_eq!(by_name(&r, "TC-SERVERS").protocol, Protocol::Tailcat);
    assert!(r
        .warnings
        .iter()
        .any(|w| w.detail.contains("masque-client.bind_interface")));
    assert!(r
        .warnings
        .iter()
        .any(|w| w.detail.contains("tailcat.bind_interface")));
}

#[test]
fn remote_portable_vpn_and_masque_token_round_trip() {
    let doc = json!({ "endpoints": [
        {"type":"masque-client","tag":"MQ","server":"mq.example","server_port":443,
         "headers":{"X-Test":["a","b"]},"disable_version_fallback":true,
         "address":["10.7.0.23/24","fd00::23/64"],"protocol":"example-ip",
         "http2_connect_mode":"plain","capsule_include_context_id":false},
        {"type":"ikev2-client","tag":"IKE","server":"ike.example","transport":"tcp","server_port":0,
         "pre_shared_key":"test-only","on_demand":true},
        {"type":"ikev2-client","tag":"IKE-LOCAL","server":"ike.example",
         "eap_tls":{"client_key_path":"/local/key.pem","client_certificate":"local"}},
        {"type":"openconnect","tag":"OC","server":"[2001:db8::1]:4443",
         "token":{"mode":"totp","secret":"inline","counter":1},
         "tls":{"certificate_authority":"-----BEGIN CERTIFICATE-----\ninline\n-----END CERTIFICATE-----"}},
        {"type":"openvpn-client","tag":"OV","server":"ov.example","server_port":1194,
         "tls":{"certificate":"pem","control_wrap":{"type":"tls_auth","key":["line1","line2"]}}},
        {"type":"openconnect","tag":"OC-UNSAFE","server":"oc.example:443",
         "token":{"mode":"totp","secret_path":"/tmp/secret"}},
        {"type":"openconnect","tag":"OC-BAD-MODE","server":"oc.example:443",
         "token":{"mode":1,"secret":"inline"}},
        {"type":"openconnect","tag":"OC-BAD-COUNTER","server":"oc.example:443",
         "token":{"mode":"hotp","secret":"inline","counter":"1"}},
        {"type":"openvpn-client","tag":"OV-UNSAFE","server":"ov.example","server_port":1194,
         "tls":{"certificate_path":"/tmp/ca.pem"}}
    ], "outbounds": [
        {"type":"tailcat","tag":"TC","server_public_key":TC_PUB,"server_disco_key":TC_DISCO,
         "derp_servers":{"host":"derp.example","ipv4":"192.0.2.10","stun_port":3478,"cert_name":"derp.example"}},
        {"type":"tailcat","tag":"TC-UNSAFE","server_public_key":TC_PUB,"server_disco_key":TC_DISCO,
         "derp_region":1,"derp_map_url":"file:///tmp/derp.json"}
    ]});
    let result = parse_doc(&doc, ImportOrigin::RemoteSubscription);
    assert_eq!(
        (result.servers.len(), result.skipped, result.failed),
        (5, 6, 0),
        "{:?}",
        result.warnings
    );
    let mq = by_name(&result, "MQ");
    let emitted = build_masque_endpoint(mq, "MQ", None, None, |_, _| {}).unwrap();
    for key in [
        "address",
        "protocol",
        "http2_connect_mode",
        "capsule_include_context_id",
        "disable_version_fallback",
    ] {
        assert_eq!(emitted.extra[key], doc["endpoints"][0][key]);
    }
    let ike = by_name(&result, "IKE");
    assert_eq!(
        (ike.protocol, ike.port, ike.on_demand),
        (Protocol::Ikev2Client, 4500, Some(true))
    );
    assert_eq!(
        serde_json::to_value(ike).unwrap()["ikev2ClientSettings"]["pre_shared_key"],
        "test-only"
    );
    assert!(result
        .warnings
        .iter()
        .any(|w| w.detail.contains("ikev2-client.eap_tls")));
    assert_eq!(by_name(&result, "OC").address, "2001:db8::1");
    assert_eq!(by_name(&result, "OC").port, 4443);
    let oc = by_name(&result, "OC");
    let round: ServerConfig = serde_json::from_value(serde_json::to_value(oc).unwrap()).unwrap();
    assert_eq!(
        round
            .openconnect_settings
            .as_ref()
            .unwrap()
            .token
            .as_ref()
            .unwrap()["mode"],
        "totp"
    );
    let ov = by_name(&result, "OV");
    assert_eq!(
        ov.openvpn_client_settings
            .as_ref()
            .unwrap()
            .tls
            .as_ref()
            .unwrap()
            .certificate,
        vec!["pem"]
    );
    let tc = by_name(&result, "TC");
    assert_eq!(tc.tailcat_settings.as_ref().unwrap().derp_servers.len(), 1);
    assert!(result
        .warnings
        .iter()
        .any(|w| w.detail.contains("openconnect.token")));
    assert_eq!(
        result
            .warnings
            .iter()
            .map(|w| w.detail.as_str())
            .collect::<Vec<_>>()
            .join(" ")
            .matches("openconnect.token")
            .count(),
        3
    );
    assert!(result
        .warnings
        .iter()
        .any(|w| w.detail.contains("openvpn-client.tls.certificate_path")));
    assert!(result
        .warnings
        .iter()
        .any(|w| w.detail.contains("tailcat.derp_map_url")));
}

#[test]
fn remote_openvpn_static_key_mode_omits_tls_and_checks_with_core() {
    let doc = json!({"endpoints":[
        {"type":"openvpn-client","tag":"STATIC","server":"192.0.2.1","server_port":1194,
         "mode":"static_key","address":"10.0.0.2/24","peer_address":"10.0.0.1",
         "cipher":"AES-128-CBC","auth":"SHA256","static_key":"abcdef"},
        {"type":"openvpn-client","tag":"STATIC6","server":"192.0.2.1","server_port":1194,
         "mode":"static_key","address":"fd00::2/64","peer_address_ipv6":"fd00::1",
         "cipher":"AES-128-CBC","auth":"SHA256","static_key":["abcdef"]},
        {"type":"openvpn-client","tag":"STATIC-DUAL","server":"192.0.2.1","server_port":1194,
         "mode":"static_key","address":["10.0.0.2/24","fd00::2/64"],
         "peer_address":"10.0.0.1","peer_address_ipv6":"fd00::1",
         "cipher":"AES-128-CBC","auth":"SHA256","static_key":"abcdef"},
        {"type":"openvpn-client","tag":"INVALID","server":"192.0.2.1","server_port":1194,
         "mode":"static_key","address":"10.0.0.2/24","peer_address":"10.0.0.1",
         "cipher":"AES-128-CBC","auth":"SHA256","static_key":"abcdef","tls":{}},
        {"type":"openvpn-client","tag":"MISSING6","server":"192.0.2.1","server_port":1194,
         "mode":"static_key","address":["10.0.0.2/24","fd00::2/64"],"peer_address":"10.0.0.1",
         "cipher":"AES-128-CBC","auth":"SHA256","static_key":"abcdef"},
        {"type":"openvpn-client","tag":"EXTRA4","server":"192.0.2.1","server_port":1194,
         "mode":"static_key","address":"fd00::2/64","peer_address":"10.0.0.1","peer_address_ipv6":"fd00::1",
         "cipher":"AES-128-CBC","auth":"SHA256","static_key":"abcdef"},
        {"type":"openvpn-client","tag":"BAD-CIDR","server":"192.0.2.1","server_port":1194,
         "mode":"static_key","address":"fd00::2/129","peer_address_ipv6":"fd00::1",
         "cipher":"AES-128-CBC","auth":"SHA256","static_key":"abcdef"}
    ]});
    let parsed = parse_eps(doc, ImportOrigin::RemoteSubscription);
    assert_eq!(
        (parsed.servers.len(), parsed.skipped, parsed.failed),
        (3, 4, 0),
        "{:?}",
        parsed.warnings
    );
    assert!(parsed
        .warnings
        .iter()
        .any(|w| w.detail.contains("static_key.tls")));
    for key in [
        "static_key.peer_address_ipv6",
        "static_key.peer_address",
        "static_key.address",
    ] {
        assert!(parsed.warnings.iter().any(|w| w.detail.contains(key)));
    }
    assert!(parsed.servers[0]
        .openvpn_client_settings
        .as_ref()
        .unwrap()
        .tls
        .is_none());
    let generated = generate_remote_import(&parsed.servers, "sub1");
    assert!(generated.invalid_nodes.is_empty());
    let cfg = serde_json::to_value(&generated.config).unwrap();
    let endpoints: Vec<&Value> = cfg["endpoints"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|ep| ep["type"] == "openvpn-client")
        .collect();
    assert_eq!(endpoints.len(), 3);
    for endpoint in &endpoints {
        assert_eq!(endpoint["mode"], "static_key");
        assert!(endpoint.get("tls").is_none());
    }
    let Some(core) = core_locator::core_or_skip("远端 OpenVPN static_key 真核门") else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("polaris-ov-static-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("static.json");
    let mut surface =
        json!({"log":{"disabled":true},"outbounds":cfg["outbounds"],"endpoints":endpoints});
    surface["dns"] = outbound_dns_surface(&cfg);
    surface["route"] = json!({"default_domain_resolver":"dns-bootstrap"});
    std::fs::write(&path, serde_json::to_vec_pretty(&surface).unwrap()).unwrap();
    let output = core_locator::command_for_core(&core)
        .args(["--disable-color", "check", "-c"])
        .arg(&path)
        .arg("-D")
        .arg(&dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "static_key 生成配置被随包核拒绝：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_dir(&dir).unwrap();
}

#[test]
fn remote_openconnect_url_preserves_auth_path_and_native_default_port() {
    let source = "https://[2001:db8::1]:4443/auth/path?group=office";
    let parsed = parse_eps(
        json!({"endpoints":[
            {"type":"openconnect","tag":"OC-URL","server":source},
            {"type":"openconnect","tag":"OC-DEFAULT","server":"http://vpn.example/auth"},
            {"type":"openconnect","tag":"OC-HTTP80","server":"http://vpn.example:80/auth"}
        ]}),
        ImportOrigin::RemoteSubscription,
    );
    assert_eq!(
        (parsed.servers.len(), parsed.skipped, parsed.failed),
        (3, 0, 0)
    );
    let url = by_name(&parsed, "OC-URL");
    assert_eq!((&*url.address, url.port), ("2001:db8::1", 4443));
    assert_eq!(
        url.openconnect_settings.as_ref().unwrap().server.as_deref(),
        Some(source)
    );
    assert_eq!(by_name(&parsed, "OC-DEFAULT").port, 443);
    assert_eq!(by_name(&parsed, "OC-HTTP80").port, 80);
}

#[test]
fn openvpn_multi_remote_list_is_rejected_without_creating_conflicting_server() {
    for origin in [ImportOrigin::LocalFile, ImportOrigin::RemoteSubscription] {
        let parsed = parse_eps(
            json!({"endpoints":[{"type":"openvpn-client","tag":"OV-MULTI",
                "servers":[{"server":"a.example","server_port":1194},
                           {"server":"b.example","server_port":1194}]}]}),
            origin,
        );
        assert_eq!(
            (parsed.servers.len(), parsed.skipped, parsed.failed),
            (0, 1, 0)
        );
        assert!(parsed
            .warnings
            .iter()
            .any(|warning| warning.kind == Notice::OpenVpnRemotes));
    }
}

/// 本地导入产物 → 生成侧（`generate_sing_box_config_with_report`）。同生产本地导入腿剥掉 `subscriptionId`
/// （`commands/subscription.rs` 本地导入：不归属任何订阅），否则顶层 `bindInterface` 会被订阅级策略遮蔽。
fn generate_local_import(
    servers: &[ServerConfig],
) -> polaris_config_engine::builder::GenerateOutcome {
    generate_import(servers, None)
}

/// 订阅入口保留每个节点的归属，并提供生成侧消费的订阅出口策略元数据。
fn generate_remote_import(
    servers: &[ServerConfig],
    subscription_id: &str,
) -> polaris_config_engine::builder::GenerateOutcome {
    assert!(servers
        .iter()
        .all(|server| server.subscription_id.as_deref() == Some(subscription_id)));
    generate_import(servers, Some(subscription_id))
}

fn generate_import(
    servers: &[ServerConfig],
    subscription_id: Option<&str>,
) -> polaris_config_engine::builder::GenerateOutcome {
    generate_import_on_platform(servers, subscription_id, "linux", "x86_64")
}

fn generate_import_on_platform(
    servers: &[ServerConfig],
    subscription_id: Option<&str>,
    platform: &str,
    arch: &str,
) -> polaris_config_engine::builder::GenerateOutcome {
    use polaris_config_engine::builder::{
        generate_sing_box_config_with_report, GenerateConfigDeps,
    };
    use polaris_config_engine::user_config::app_config::UserConfig;
    use polaris_config_engine::user_config::LogLevel;
    use std::collections::BTreeMap;

    let mut servers_json = serde_json::to_value(servers).unwrap();
    // 给个 selected，全部节点才进生成。仅本地文件导入剥掉订阅归属。
    let selected = servers_json[0]["id"].clone();
    if subscription_id.is_none() {
        for s in servers_json.as_array_mut().unwrap() {
            s.as_object_mut().unwrap().remove("subscriptionId");
        }
    }
    let input: UserConfig = serde_json::from_value(json!({
        "servers": servers_json, "selectedServerId": selected, "proxyMode": "smart",
        "proxyModeType": "manual", "mixedPort": 17899,
        "subscriptions": subscription_id.map(|id| vec![json!({"id": id})]).unwrap_or_default()
    }))
    .expect("导入产物反序列化成 UserConfig 失败");
    let deps = GenerateConfigDeps {
        neighbor_dns_fallback: false,
        proxy_dns_by_route: false,
        encrypted_dns_fallback: false,
        linux_resolved_external: false,
        platform: platform.into(),
        arch: arch.into(),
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
        log_level: LogLevel::Info,
        disable_log_file: false,
        dashboard_serve_dir: None,
        tailscale_api_port: 0,
        cache_path: "/fake/userData/cache.db".into(),
        log_file_path: None,
        runtime_rules_dir: "/fake/userData/rules".into(),
        rule_resources_path: "/fake/userData/rule-resource".into(),
        custom_rules_dir: "/fake/userData/custom-rules".into(),
        tailscale_state_dir_prefix: "/fake/userData/tailscale".into(),
        tailnet_rules_dir: "/fake/userData/tailnet-rules".into(),
        observed_tailnet_addresses: Default::default(),
        is_valid_srs_fn: |_| true,
        own_lan_cidrs: vec![],
        netenv_dhcp_suppressed: false,
        network_canary_port: None,
        log: |_, _| {},
        on_degraded: || {},
    };
    generate_sing_box_config_with_report(&input, &BTreeMap::new(), &deps).expect("生成配置")
}

/// 🔴 **本地文件往返走真核**：导入 → `generate_sing_box_config_with_report` → 随包核 `check` rc=0，
/// 且未建模键活着到产物、证书 pin 以 base64 下发。
///
/// 前置断言钉产物里真有这四个对象（排除「生成器把它们剔了所以核没意见」）；阴性对照证明 check 真读了
/// 它们：masque 挪进 `outbounds[]`、tailcat 公钥改坏，两者都必红。缺核时开发机跳过、
/// `POLARIS_REQUIRE_KERNEL_GATE=1` 下硬红（同 config-engine 真核门的定位器）。
#[test]
fn local_import_round_trips_through_the_bundled_core() {
    let mut doc = masque_tailcat_doc();
    doc["endpoints"].as_array_mut().unwrap().extend([
        json!({"type":"tailscale", "tag":"TS-A", "control_url":"https://ctl-a.example.com",
            "auth_key":"tskey-auth-fixture-a", "state_directory":"/source/ignored-a"}),
        json!({"type":"tailscale", "tag":"TS-B", "control_url":"https://ctl-b.example.com",
            "auth_key":"tskey-auth-fixture-b", "taildrop_directory":"/source/ignored-b"}),
    ]);
    let r = parse_doc(&doc, ImportOrigin::LocalFile);
    assert_eq!(r.servers.len(), 6);
    let outcome = generate_local_import(&r.servers);
    assert!(
        outcome.invalid_nodes.is_empty(),
        "导入的节点在生成时被剔：{:?}",
        outcome.invalid_nodes
    );
    let cfg = serde_json::to_value(&outcome.config).unwrap();
    assert!(cfg["route"]["default_domain_resolver"].is_string());
    let find = |arr: &str, ty: &str, key: &str, val: Value| -> Value {
        cfg[arr]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["type"] == ty && o[key] == val)
            .cloned()
            .unwrap_or_else(|| panic!("前置断言：{arr}[] 里缺 {ty} {key}={val}"))
    };
    let mq3 = find("endpoints", "masque-client", "server_port", json!(18443));
    let mq2 = find("endpoints", "masque-client", "server_port", json!(18444));
    let ts: Vec<&Value> = cfg["endpoints"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|ep| ep["type"] == "tailscale")
        .collect();
    assert_eq!(ts.len(), 2, "两个本地 Tailscale endpoint 必须保留独立身份");
    assert_ne!(ts[0]["state_directory"], ts[1]["state_directory"]);
    for endpoint in &ts {
        let dir = endpoint["state_directory"].as_str().unwrap();
        // 路径按本机分隔符拼接（Windows 为 `\`），按路径组件比较前缀。
        assert!(std::path::Path::new(dir).starts_with("/fake/userData/tailscale"));
        assert!(endpoint["taildrop_directory"]
            .as_str()
            .unwrap()
            .starts_with(dir));
        assert!(!dir.contains("/source/"), "源配置本机路径不得迁移");
    }
    let tcr = find("outbounds", "tailcat", "derp_region", json!(900));
    let tcs = cfg["outbounds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["type"] == "tailcat" && o.get("derp_servers").is_some())
        .cloned()
        .expect("前置断言：outbounds[] 里缺 servers 模式的 tailcat");
    assert_eq!(tcs["derp_servers"].as_array().map(Vec::len), Some(2));
    assert!(
        tcs.get("derp_region").is_none() && tcs.get("http_client").is_none(),
        "servers 模式不得带 region / http_client（内核 conflicts 整核失败）：{tcs:#}"
    );
    for k in ["udp_timeout", "max_concurrent_streams", "connect_timeout"] {
        assert!(mq3.get(k).is_some(), "未建模键 `{k}` 没活到产物：{mq3:#}");
    }
    assert_eq!(mq3["tls"]["certificate_sha256"], json!([PIN_B64]));
    assert_eq!(mq3["headers"]["Authorization"], json!("Bearer t"));
    assert_eq!(mq2["idle_timeout"], json!("30s"));
    assert_eq!(
        tcr["connect_timeout"],
        json!("7s"),
        "Tailcat 未建模键没活到产物"
    );
    assert_eq!(tcr["http_client"]["detour"], json!("direct"));
    let n_tc = cfg["outbounds"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|o| o["type"] == "tailcat")
        .count();
    assert_eq!(n_tc, 2);

    let Some(core) = core_locator::core_or_skip("导入往返真核门") else {
        return;
    };
    // 只留出站面（同 config-engine 真核门的 `outbound_surface`）：route/rule_set 引用的是夹具假路径。
    let mut surface = json!({
        "log": { "disabled": true },
        "outbounds": cfg["outbounds"],
        "endpoints": cfg["endpoints"],
        // Tailscale control_url is a domain dial. Production route always supplies this resolver;
        // the earlier outbound-only test surface omitted it and was not a valid TS config.
        "route": { "default_domain_resolver": cfg["route"]["default_domain_resolver"] },
    });
    surface["dns"] = outbound_dns_surface(&cfg);
    let dir = std::env::temp_dir().join(format!("polaris-i1-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let check = |name: &str, v: &Value| -> (bool, String) {
        let p = dir.join(name);
        std::fs::write(&p, serde_json::to_vec_pretty(v).unwrap()).unwrap();
        let out = core_locator::command_for_core(&core)
            .args(["--disable-color", "check", "-c"])
            .arg(&p)
            .arg("-D")
            .arg(&dir)
            .output()
            .expect("跑随包核");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let (ok, diag) = check("import.json", &surface);

    // 阴性对照 ①：masque 挪进 outbounds[] ⇒ 必红（内核只收在 endpoints[]）。
    let mut moved = surface.clone();
    moved["outbounds"].as_array_mut().unwrap().push(mq3.clone());
    let (ok_moved, diag_moved) = check("moved.json", &moved);
    // 阴性对照 ②：tailcat 公钥改成 hex ⇒ 必红（证明内核读了 tailcat 对象的 key）。
    let mut badkey = surface.clone();
    for o in badkey["outbounds"].as_array_mut().unwrap() {
        if o["type"] == "tailcat" {
            o["server_public_key"] = json!(PIN_HEX);
        }
    }
    let (ok_bad, diag_bad) = check("badkey.json", &badkey);
    let _ = std::fs::remove_dir_all(&dir);

    assert!(ok, "随包核拒绝了导入往返的配置：{diag}");
    assert!(
        !ok_moved && diag_moved.contains("masque-client"),
        "masque 放进 outbounds[] 没被拒 —— 上面的绿不说明内核读过它：{diag_moved}"
    );
    assert!(
        !ok_bad && diag_bad.contains("server_public_key"),
        "tailcat 坏公钥没被拒 —— 上面的绿不说明内核读过它：{diag_bad}"
    );
}

/// 生产订阅分流入口覆盖 sing-box JSON 与 mihomo YAML，导入产物必须被随包核接收。
#[test]
fn remote_subscription_protocol_parity_round_trips_through_the_bundled_core() {
    let json = format!(
        r#"{{"outbounds":[{{"type":"tailcat","tag":"TC","server_public_key":"{TC_PUB}","server_disco_key":"{TC_DISCO}","derp_region":1}}],"endpoints":[
        {{"type":"masque-client","tag":"MQ","server":"mq.example","server_port":443,"path":"/","tls":{{"enabled":true,"certificate_sha256":["{PIN_HEX}"]}}}},
        {{"type":"openconnect","tag":"OC","server":"vpn.example:443","username":"u","password":"p","tcp_keep_alive":"1m","network_type":["wifi"],"dtls_local_port":4444,"form_entries":[{{"form_id":"login","name":"group","value":"office","promote":false}}],"token":{{"mode":"totp","secret":"JBSWY3DPEHPK3PXP"}}}},
        {{"type":"openvpn-client","tag":"OV","server":"ov.example","server_port":1194,"tls":{{"peer_fingerprint":"{PIN_HEX}"}},"mss_fix":1360,"explicit_exit_notify":1,"udp_timeout":60,"renegotiate_bytes":4294967296,"renegotiate_packets":4294967297,"fallback_network_type":["ethernet"],"static_challenge":"OTP","static_challenge_echo":false,"routes":["10.30.0.0/16"],"pull_filters":[{{"action":"ignore","text":"route-ipv6"}}]}},
        {{"type":"openvpn-client","tag":"OV-STATIC","server":"192.0.2.1","server_port":1194,"mode":"static_key","address":"10.0.0.2/24","peer_address":"10.0.0.1","cipher":"AES-128-CBC","auth":"SHA256","static_key":["abcdef"]}},
        {{"type":"tailscale","tag":"TS-JSON","control_url":"https://control.example.com","hostname":"ts-json","ephemeral":true,"accept_routes":true,"exit_node":"peer-exit"}}
    ]}}"#
    );
    let ca = polaris_source_probe::crate_file!("tests/fixtures/assets/openvpn-test-ca.txt");
    let clash = format!(
        r#"proxies:
      - {{name: WG, type: wireguard, server: wg.example, port: 51820, ip: 10.0.0.2/32, private-key: AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAEk=, public-key: bmXOC+F1FxEMF9dyiK2H5/1SUtzH0JuVo51h2wPfgyo=, workers: 4}}
      - {{name: HY, type: hysteria, server: hy.example, port: 443, auth-str: secret, up: 100, down: 100}}
      - name: OV-MIHOMO
        type: openvpn
        server: ov.example
        port: 1194
        username: test-user
        ca: {}
      - {{name: TS-MIHOMO, type: tailscale, udp: true, control-url: https://control.example.com, hostname: ts-mihomo, accept-routes: true}}
    "#,
        serde_json::to_string(&ca).unwrap()
    );
    let mut id = id_gen();
    let mut servers = Vec::new();
    for body in [json.as_str(), clash.as_str()] {
        let parsed = crate::subscription::parse_subscription(
            body,
            "sub-parity",
            "2026-09-26T00:00:00Z",
            &mut id,
            ImportOrigin::RemoteSubscription,
        );
        assert_eq!(
            (parsed.skipped, parsed.failed),
            (0, 0),
            "{:?}",
            parsed.warnings
        );
        servers.extend(parsed.servers);
    }
    assert_eq!(servers.len(), 10, "生产订阅入口未接全十条协议映射");
    let outcome = generate_remote_import(&servers, "sub-parity");
    assert!(
        outcome.invalid_nodes.is_empty(),
        "生成剔除了导入节点：{:?}",
        outcome.invalid_nodes
    );
    let cfg = serde_json::to_value(&outcome.config).unwrap();
    assert!(cfg["route"]["default_domain_resolver"].is_string());
    let eps = cfg["endpoints"].as_array().unwrap();
    let outs = cfg["outbounds"].as_array().unwrap();
    for ty in [
        "masque-client",
        "openconnect",
        "openvpn-client",
        "wireguard",
        "tailscale",
    ] {
        assert!(eps.iter().any(|ep| ep["type"] == ty), "缺 {ty} endpoint");
    }
    assert_eq!(
        eps.iter().find(|ep| ep["type"] == "wireguard").unwrap()["workers"],
        4
    );
    for ty in ["tailcat", "hysteria"] {
        assert!(outs.iter().any(|ob| ob["type"] == ty), "缺 {ty} outbound");
    }
    assert_eq!(
        eps.iter()
            .filter(|ep| ep["type"] == "openvpn-client")
            .count(),
        3
    );
    let tailscale: Vec<&Value> = eps.iter().filter(|ep| ep["type"] == "tailscale").collect();
    assert_eq!(tailscale.len(), 2);
    assert_ne!(
        tailscale[0]["state_directory"],
        tailscale[1]["state_directory"]
    );
    assert!(
        tailscale.iter().any(|ep| ep["exit_node"] == "peer-exit"),
        "imported exit_node must reach emitted endpoint"
    );
    let mq = eps.iter().find(|ep| ep["type"] == "masque-client").unwrap();
    assert_eq!(mq["tls"]["certificate_sha256"], json!([PIN_B64]));
    assert_eq!(
        eps.iter().find(|ep| ep["mode"] == "static_key").unwrap()["static_key"],
        json!(["abcdef"])
    );
    let oc = eps.iter().find(|ep| ep["type"] == "openconnect").unwrap();
    assert_eq!(oc["token"]["mode"], "totp");
    let Some(core) = core_locator::core_or_skip("远端订阅协议对齐真核门") else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("polaris-import-parity-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("remote-import.json");
    let mut surface = json!({"log":{"disabled":true},"outbounds":outs,"endpoints":eps,
        "route":{"default_domain_resolver":cfg["route"]["default_domain_resolver"]}});
    surface["dns"] = outbound_dns_surface(&cfg);
    std::fs::write(&path, serde_json::to_vec_pretty(&surface).unwrap()).unwrap();
    let output = core_locator::command_for_core(&core)
        .args(["--disable-color", "check", "-c"])
        .arg(&path)
        .arg("-D")
        .arg(&dir)
        .output()
        .expect("运行随包核 check");
    assert!(
        output.status.success(),
        "远端订阅生成配置未通过真核 check：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_dir(&dir).unwrap();
}

/// OpenConnect / OpenVPN Client 的 `on_demand` / `bind_interface` 提到顶层（同 MASQUE）：生成侧装配层对
/// 每条 endpoint 腿按顶层写（`apply_on_demand` / `apply_bind_interface`）。留在袋里的后果 ——
/// `on_demand` 原样下发而 UI 读顶层（界面关、内核开），`bind_interface` 被 `apply_bind_interface` 静默删掉。
/// 以产物为准：导入 → 生成，产物里两键与源文件一致，且袋里不残留。
#[test]
fn vpn_client_on_demand_and_bind_interface_lift_to_top_level_and_reach_output() {
    let doc = json!({ "endpoints": [
        { "type": "ikev2-client", "tag": "IKE", "server": "ike.example.com",
          "pre_shared_key": "test-only", "on_demand": true, "bind_interface": "eth7" },
        { "type": "openconnect", "tag": "OC", "server": "vpn.example.com:443",
          "username": "u", "password": "p", "on_demand": true, "bind_interface": "eth9" },
        { "type": "openvpn-client", "tag": "OV", "server": "ovpn.example.com", "server_port": 1194,
          "username": "u", "password": "p", "on_demand": false, "bind_interface": "eth8",
          "tls": { "peer_fingerprint":
                   "e0593c478275d2bd1722039e5b7ba37fd39cd75cacff0a81bc66b46b5628f9bf" } }
    ] });
    let r = parse_eps(doc, ImportOrigin::LocalFile);
    assert_eq!(r.servers.len(), 3);
    let (oc, ov) = (by_name(&r, "OC"), by_name(&r, "OV"));
    assert_eq!(
        (oc.on_demand, oc.bind_interface.as_deref()),
        (Some(true), Some("eth9"))
    );
    assert_eq!(
        (ov.on_demand, ov.bind_interface.as_deref()),
        (Some(false), Some("eth8"))
    );
    let oc_bag = &oc.openconnect_settings.as_ref().unwrap().extra;
    let ov_bag = &ov.openvpn_client_settings.as_ref().unwrap().extra;
    for k in ["on_demand", "bind_interface"] {
        assert!(
            !oc_bag.contains_key(k),
            "openconnect 袋里残留 `{k}`：{oc_bag:?}"
        );
        assert!(
            !ov_bag.contains_key(k),
            "openvpn 袋里残留 `{k}`：{ov_bag:?}"
        );
    }

    let outcome = generate_local_import(&r.servers);
    assert!(
        outcome.invalid_nodes.is_empty(),
        "{:?}",
        outcome.invalid_nodes
    );
    let cfg = serde_json::to_value(&outcome.config).unwrap();
    let ep = |ty: &str| -> Value {
        let hits: Vec<&Value> = cfg["endpoints"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["type"] == ty)
            .collect();
        assert_eq!(hits.len(), 1, "前置断言：endpoints[] 里 {ty} 应恰 1 个");
        hits[0].clone()
    };
    let (oc_out, ov_out) = (ep("openconnect"), ep("openvpn-client"));
    let ike_out = ep("ikev2-client");
    assert_eq!(ike_out["server_port"], 500);
    assert_eq!(ike_out["on_demand"], true);
    assert_eq!(ike_out["bind_interface"], "eth7");
    assert_eq!(oc_out["on_demand"], json!(true), "{oc_out:#}");
    assert_eq!(oc_out["bind_interface"], json!("eth9"), "{oc_out:#}");
    assert_eq!(ov_out["on_demand"], json!(false), "{ov_out:#}");
    assert_eq!(ov_out["bind_interface"], json!("eth8"), "{ov_out:#}");
}

/// WireGuard endpoint 的 `on_demand` / `bind_interface` 同样提到顶层：WireGuard 腿无透传袋，
/// 不提就是静默丢弃（生成侧 WireGuard 腿同调 `apply_on_demand` / `apply_bind_interface`，读顶层）。
/// 以产物为准：导入 → 生成，产物里两键与源文件一致。
#[test]
fn wireguard_on_demand_and_bind_interface_lift_to_top_level_and_reach_output() {
    let mut a = wg_endpoint_doc()["endpoints"][0].clone();
    a["system"] = json!(false);
    a["on_demand"] = json!(true);
    a["bind_interface"] = json!("eth7");
    let mut b = a.clone();
    b["tag"] = json!("WG-JP");
    b["on_demand"] = json!(false);
    b["bind_interface"] = json!("eth6");
    let r = parse_eps(json!({ "endpoints": [a, b] }), ImportOrigin::LocalFile);
    assert_eq!(r.servers.len(), 2);
    let (hk, jp) = (by_name(&r, "WG-HK"), by_name(&r, "WG-JP"));
    assert_eq!(
        (hk.on_demand, hk.bind_interface.as_deref()),
        (Some(true), Some("eth7"))
    );
    assert_eq!(
        (jp.on_demand, jp.bind_interface.as_deref()),
        (Some(false), Some("eth6"))
    );

    let outcome = generate_local_import(&r.servers);
    assert!(
        outcome.invalid_nodes.is_empty(),
        "{:?}",
        outcome.invalid_nodes
    );
    let cfg = serde_json::to_value(&outcome.config).unwrap();
    let wgs: Vec<&Value> = cfg["endpoints"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "wireguard")
        .collect();
    assert_eq!(
        wgs.len(),
        2,
        "前置断言：endpoints[] 里 wireguard 应恰 2 个：{cfg:#}"
    );
    let got: Vec<(Value, Value)> = wgs
        .iter()
        .map(|e| (e["on_demand"].clone(), e["bind_interface"].clone()))
        .collect();
    assert!(got.contains(&(json!(true), json!("eth7"))), "{got:?}");
    assert!(got.contains(&(json!(false), json!("eth6"))), "{got:?}");
}

#[test]
fn utls_enabled_intent_survives_import_save_share_and_generation() {
    use polaris_config_engine::user_config::utls::{effective_server, UtlsMode};
    for protocol in ["vless", "vmess", "trojan", "anytls", "http"] {
        for (input, mode, expected) in [
            (
                json!({"enabled":false,"fingerprint":"chrome"}),
                Some(UtlsMode::Disabled),
                None,
            ),
            (json!({"enabled":false}), Some(UtlsMode::Disabled), None),
            (Value::Null, None, Some("chrome")),
            (
                json!({"fingerprint":"chrome"}),
                Some(UtlsMode::Disabled),
                None,
            ),
            (json!({"enabled":true}), Some(UtlsMode::Default), Some("")),
            (
                json!({"enabled":true,"fingerprint":""}),
                Some(UtlsMode::Default),
                Some(""),
            ),
            (
                json!({"enabled":true,"fingerprint":"randomized"}),
                Some(UtlsMode::Profile),
                Some("randomized"),
            ),
            (
                json!({"enabled":true,"fingerprint":"FiReFox"}),
                Some(UtlsMode::Profile),
                Some("firefox"),
            ),
        ] {
            let mut tls = json!({"enabled":true,"server_name":"example.com"});
            if !input.is_null() {
                tls["utls"] = input;
            }
            let parsed = parse(json!({"outbounds":[{
                "type":protocol,"tag":"node","server":"example.com","server_port":443,
                "uuid":"11111111-1111-1111-1111-111111111111","password":"secret","tls":tls,
            }]}));
            assert_eq!(parsed.servers.len(), 1);
            let node = &parsed.servers[0];
            assert_eq!(node.tls_settings.as_ref().unwrap().utls_mode, mode);
            let saved: ServerConfig =
                serde_json::from_value(serde_json::to_value(node).unwrap()).unwrap();
            let effective = effective_server(&saved, Some("follow")).unwrap();
            let built = serde_json::to_value(
                build_proxy_outbound(
                    effective.as_ref(),
                    "p",
                    &DomainResolver::Tag("dns-bootstrap".into()),
                    "x64",
                    "linux",
                )
                .expect("valid test outbound"),
            )
            .unwrap();
            assert_eq!(built["tls"]["enabled"], true);
            match expected {
                Some(profile) => assert_eq!(built["tls"]["utls"]["fingerprint"], profile),
                None => assert!(built["tls"].get("utls").is_none()),
            }
            // HTTP links do not carry uTLS settings; the persistence and
            // generation checks above still cover HTTP.
            if protocol == "http" {
                continue;
            }
            // Share formats use fp=none/chrome to represent off/core Auto.
            let link = crate::share_link::encode_share_url(&saved).unwrap();
            let round =
                crate::share_link::parse_share_url(&link, &mut || "round".into(), &mut |_| {})
                    .unwrap();
            let effective = effective_server(&round, Some("follow")).unwrap();
            let shared = serde_json::to_value(
                build_proxy_outbound(
                    effective.as_ref(),
                    "p",
                    &DomainResolver::Tag("dns-bootstrap".into()),
                    "x64",
                    "linux",
                )
                .expect("valid test outbound"),
            )
            .unwrap();
            match expected {
                Some("") => assert_eq!(shared["tls"]["utls"]["fingerprint"], "chrome"),
                Some(profile) => assert_eq!(shared["tls"]["utls"]["fingerprint"], profile),
                None => assert!(shared["tls"].get("utls").is_none()),
            }
        }
    }
}

#[test]
fn imported_native_tls_engine_keeps_disabled_utls_under_global_overrides() {
    use polaris_config_engine::user_config::utls::effective_server_for_platform;
    let parsed = parse(
        json!({"outbounds":[{"type":"vless","tag":"native","server":"example.com","server_port":443,
        "uuid":"11111111-1111-1111-1111-111111111111",
        "tls":{"enabled":true,"engine":"apple","utls":{"enabled":false,"fingerprint":"chrome"}}}]}),
    );
    assert_eq!(parsed.servers.len(), 1);
    let node = &parsed.servers[0];
    assert_eq!(
        node.tls_settings.as_ref().unwrap().engine.as_deref(),
        Some("apple")
    );
    let effective = effective_server_for_platform(node, None, "darwin").unwrap();
    let built = serde_json::to_value(
        build_proxy_outbound(
            effective.as_ref(),
            "p",
            &DomainResolver::Tag("dns-bootstrap".into()),
            "x64",
            "darwin",
        )
        .expect("valid test outbound"),
    )
    .unwrap();
    assert_eq!(built["tls"]["engine"], "apple");
    assert!(built["tls"].get("utls").is_none());
    for policy in ["default", "random", "safari"] {
        let effective = effective_server_for_platform(node, Some(policy), "darwin").unwrap();
        assert_eq!(effective.as_ref(), node);
    }
    assert!(
        effective_server_for_platform(node, Some("default"), "linux").is_ok(),
        "foreign engine remains dormant according to the original platform gate"
    );
}

#[test]
fn imported_reality_uses_chrome_only_when_utls_is_absent() {
    use polaris_config_engine::user_config::utls::{effective_server, REALITY_UTLS_REQUIRED};
    for (input, expected) in [
        (Value::Null, Some("chrome")),
        (json!({"enabled":false,"fingerprint":"chrome"}), None),
        (json!({"enabled":true}), Some("")),
        (
            json!({"enabled":true,"fingerprint":"safari"}),
            Some("safari"),
        ),
    ] {
        let mut tls = json!({"enabled":true,"server_name":"example.com","reality":{"enabled":true,"public_key":"key"}});
        if !input.is_null() {
            tls["utls"] = input;
        }
        let parsed = parse(
            json!({"outbounds":[{"type":"vless","tag":"reality","server":"example.com","server_port":443,"uuid":"uuid","tls":tls}]}),
        );
        assert_eq!(parsed.servers.len(), 1);
        let node: ServerConfig =
            serde_json::from_value(serde_json::to_value(&parsed.servers[0]).unwrap()).unwrap();
        match expected {
            Some(profile) => {
                let effective = effective_server(&node, Some("follow")).unwrap();
                let output = serde_json::to_value(
                    build_proxy_outbound(
                        &effective,
                        "node",
                        &DomainResolver::Tag("dns-bootstrap".into()),
                        "x64",
                        "linux",
                    )
                    .expect("valid test outbound"),
                )
                .unwrap();
                assert_eq!(output["tls"]["utls"]["fingerprint"], profile);
                if profile == "chrome" {
                    assert!(node.tls_settings.as_ref().unwrap().utls_mode.is_none());
                    assert!(node.tls_settings.as_ref().unwrap().fingerprint.is_none());
                }
            }
            None => assert_eq!(
                effective_server(&node, Some("follow")).unwrap_err(),
                REALITY_UTLS_REQUIRED
            ),
        }
    }
}

#[test]
fn malformed_pins_fail_import_instead_of_becoming_insecure_unpinned_nodes() {
    for pin in [
        json!("bad"),
        json!(["bad"]),
        json!([false]),
        json!({"bad":true}),
    ] {
        let parsed = parse(
            json!({"outbounds":[{"type":"trojan", "tag":"n", "server":"a.example", "server_port":443,
            "password":"pw", "tls":{"enabled":true, "insecure":true, "certificate_sha256":pin}}]}),
        );
        assert!(parsed.servers.is_empty());
        assert_eq!(parsed.failed, 1);
    }
}

mod import_parity;

#[test]
fn naive_json_h2_h3_survive_dedup_serde_and_full_generation() {
    let parsed = parse(json!({"outbounds":[
        {"type":"naive","tag":"H2","server":"naive.example","server_port":443,"username":"user","password":"fixture","quic":false},
        {"type":"naive","tag":"H3","server":"naive.example","server_port":443,"username":"user","password":"fixture","quic":true}
    ]}));
    assert_eq!((parsed.failed, parsed.skipped), (0, 0));
    let nodes = crate::subscription::dedupe_by_fingerprint(parsed.servers);
    assert_eq!(nodes.len(), 2, "same endpoint does not mean same transport");
    let nodes: Vec<ServerConfig> =
        serde_json::from_slice(&serde_json::to_vec(&nodes).unwrap()).unwrap();
    assert_ne!(
        crate::subscription::server_generation_identity(&nodes[0]),
        crate::subscription::server_generation_identity(&nodes[1])
    );
    for (platform, arch) in [
        ("darwin", "aarch64"),
        ("linux", "x86_64"),
        ("win32", "x86_64"),
        ("android", "aarch64"),
        ("ios", "aarch64"),
    ] {
        let outcome = generate_import_on_platform(&nodes, Some("sub1"), platform, arch);
        assert!(outcome.invalid_nodes.is_empty());
        let config = serde_json::to_value(outcome.config).unwrap();
        let naive: Vec<_> = config["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["type"] == "naive")
            .collect();
        assert_eq!(naive.len(), 2);
        assert_eq!(naive.iter().filter(|v| v["quic"] == true).count(), 1);
        assert_eq!(
            naive
                .iter()
                .filter(|v| v.get("quic").and_then(Value::as_bool) != Some(true))
                .count(),
            1
        );
    }
}

#[test]
fn local_naive_json_rejects_unpreserved_trust_without_blocking_other_nodes() {
    let inline_ca = json!({"type":"naive","tag":"ca","server":"peer.example","server_port":443,
        "tls":{"enabled":true,"certificate":"fixture-inline-ca"}});
    let doc = json!({"outbounds": [
        {"type":"naive","tag":"plain","server":"peer.example","server_port":443},
        {"type":"Naive","tag":"defaults","server":"peer.example","server_port":443,
            "tls":{"enabled":true,"certificate":[],"certificate_path":"",
                "certificate_sha256":[],"certificate_public_key_sha256":null}},
        {"type":"naive","tag":"empty-ca","server":"peer.example","server_port":443,
            "tls":{"certificate":[""]}},
        inline_ca,
        {"type":"naive","tag":"path","server":"peer.example","server_port":443,
            "tls":{"certificate_path":"fixture-local-path"}},
        {"type":"NAIVE","tag":"cert-pin","server":"peer.example","server_port":443,
            "TLS":{"CERTIFICATE_SHA256":PIN_B64}},
        {"type":"naive","tag":"key-pin","server":"peer.example","server_port":443,
            "tls":{"certificate_public_key_sha256":[PIN_B64]}},
        {"type":"naive","tag":"bad-shape","server":"peer.example","server_port":443,
            "tls":{"certificate":[null, 0]}},
        {"type":"trojan","tag":"other-protocol","server":"peer.example","server_port":443,
            "password":"fixture","tls":{"certificate_sha256":PIN_B64}}
    ]});

    let local = parse_doc(&doc, ImportOrigin::LocalFile);
    assert_eq!((local.failed, local.skipped), (5, 0));
    let local_names: Vec<_> = local
        .servers
        .iter()
        .map(|server| server.name.as_str())
        .collect();
    assert_eq!(
        local_names,
        ["plain", "defaults", "empty-ca", "other-protocol"]
    );
    let warning = local.unsupported_naive_trust.unwrap();
    assert_eq!(local.warnings.as_slice(), std::slice::from_ref(&warning));
    for field in [
        "tls.certificate,",
        "tls.certificate_path",
        "tls.certificate_sha256",
        "tls.certificate_public_key_sha256",
    ] {
        assert!(warning.detail.contains(field), "{warning}");
    }
    for value in ["fixture-inline-ca", "fixture-local-path", PIN_B64] {
        assert!(!warning.detail.contains(value), "{warning}");
    }
    assert!(warning.kind == Notice::NaiveTrust);

    let only_ca = parse_doc(&json!({"outbounds":[inline_ca]}), ImportOrigin::LocalFile);
    assert_eq!(only_ca.failed, 1);
    assert!(only_ca.servers.is_empty());
    assert!(only_ca.unsupported_naive_trust.unwrap().kind == Notice::NaiveInlineCa);

    let remote = parse_doc(&doc, ImportOrigin::RemoteSubscription);
    assert_eq!(
        (remote.servers.len(), remote.failed, remote.skipped),
        (9, 0, 0)
    );
    assert!(remote.unsupported_naive_trust.is_none());
}

#[test]
fn naive_json_quic_flag_is_not_an_unsupported_transport_object() {
    let parsed = parse(json!({"outbounds":[
        {"type":"naive","tag":"H3","server":"naive.example","server_port":443,"username":"user","password":"fixture","quic":true},
        {"type":"naive","tag":"bad-transport","server":"naive.example","server_port":443,"username":"user","password":"fixture","transport":{"type":"quic"}},
        {"type":"naive","tag":"bad-port","server":"naive.example","server_port":0,"username":"user","password":"fixture","quic":true}
    ]}));
    assert_eq!(
        (parsed.servers.len(), parsed.skipped, parsed.failed),
        (1, 1, 1)
    );
    assert_eq!(
        parsed.servers[0]
            .naive_settings
            .as_ref()
            .and_then(|s| s.use_http3),
        Some(true)
    );
}

#[test]
fn vision_extra_transports_are_retained_with_repairable_warning() {
    for transport in ["ws", "grpc", "http", "httpupgrade"] {
        let parsed = parse(json!({"outbounds":[
            {"type":"vless","tag":"RepairMe","server":"private.example","server_port":443,"uuid":"private-uuid","flow":"xtls-rprx-vision","tls":{"enabled":true},"transport":{"type":transport}},
            {"type":"vless","tag":"Good","server":"good.example","server_port":443,"uuid":"good-uuid","tls":{"enabled":true}}
        ]}));
        assert_eq!(
            parsed.servers.len(),
            2,
            "{transport}: {:?}",
            parsed.warnings
        );
        assert_eq!(parsed.failed, 0);
        let stored = serde_json::to_value(&parsed.servers).unwrap();
        let mut restored: Vec<ServerConfig> = serde_json::from_value(stored.clone()).unwrap();
        assert_eq!(serde_json::to_value(&restored).unwrap(), stored);
        restored.swap(0, 1); // The good explicit selection must remain usable.
        let generated = generate_remote_import(&restored, "sub1");
        assert_eq!(generated.invalid_nodes.len(), 1);
        assert_eq!(
            generated.invalid_nodes[0].reason,
            "vision-transport-unsupported"
        );

        assert_eq!(parsed.servers[0].flow.as_deref(), Some("xtls-rprx-vision"));
        assert!(
            polaris_config_engine::builder::outbound::validate_vision_transport(&parsed.servers[0])
                .is_err()
        );
        assert!(parsed
            .warnings
            .iter()
            .any(|w| w.detail.contains("RepairMe") && w.kind == Notice::VisionTransport));
        assert!(parsed
            .warnings
            .iter()
            .all(|w| !w.detail.contains("private.example") && !w.detail.contains("private-uuid")));
    }
}

#[test]
fn snell_v4_http_tls_preserve_active_host_and_reject_lossy_shapes() {
    for origin in [ImportOrigin::LocalFile, ImportOrigin::RemoteSubscription] {
        for mode in ["http", "tls", "TLS"] {
            let result = parse_with(
                json!({"outbounds":[{
                    "type":"snell", "server":"s.example", "server_port":443,
                    "version":4, "psk":"part1:part2+secret", "obfs_mode":mode,
                    "obfs_host":"Cover.Example", "reuse":true, "network":"udp", "userkey":"key"
                }]}),
                origin,
            );
            assert_eq!(
                (result.servers.len(), result.failed, result.skipped),
                (1, 0, 0)
            );
            let node = &result.servers[0];
            assert_eq!(node.password.as_deref(), Some("part1:part2+secret"));
            let sn = node.snell_settings.as_deref().unwrap();
            assert_eq!(
                sn.obfs_mode.as_deref(),
                Some(mode.to_ascii_lowercase().as_str())
            );
            assert_eq!(sn.obfs_host.as_deref(), Some("Cover.Example"));
            assert_eq!(sn.reuse, Some(true));
            assert_eq!(sn.network.as_deref(), Some("udp"));
            assert_eq!(sn.userkey.as_deref(), Some("key"));
            assert!(node.tls_settings.is_none());
        }
        for patch in [
            json!({"obfs_mode":"unknown"}),
            json!({"obfs_mode":7}),
            json!({"obfs_mode":{}}),
            json!({"obfs_mode":"tls", "obfs_host":7}),
            json!({"obfs_mode":"http", "obfs_host":[]}),
            json!({"version":6, "obfs_mode":"tls"}),
            json!({"version":6, "obfs_mode":"http"}),
        ] {
            let mut raw = json!({"type":"snell", "server":"s.example", "server_port":443,
                "version":4, "psk":"secret"});
            raw.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            let result = parse_with(json!({"outbounds":[raw]}), origin);
            assert!(result.servers.is_empty());
            assert_eq!((result.failed, result.skipped), (1, 0));
        }
        for mode in [
            None,
            Some(json!(null)),
            Some(json!("")),
            Some(json!("none")),
        ] {
            let mut raw = json!({"type":"snell", "server":"s.example", "server_port":443,
                "version":4, "psk":"secret", "obfs_host":"inactive.example"});
            if let Some(mode) = mode {
                raw["obfs_mode"] = mode;
            }
            let result = parse_with(json!({"outbounds":[raw]}), origin);
            let sn = result.servers[0].snell_settings.as_deref().unwrap();
            assert!(sn.obfs_mode.is_none() && sn.obfs_host.is_none());
        }
    }
}

#[test]
fn snell_native_versions_psk_and_v6_neighbors_keep_their_existing_contract() {
    for version in [
        json!(null),
        json!(1),
        json!(2),
        json!(3),
        json!(5),
        json!(7),
        json!("bad"),
    ] {
        let r = parse(json!({"outbounds":[{"type":"snell", "server":"s.example",
            "server_port":443, "version":version, "psk":"secret"}]}));
        assert_eq!((r.servers.len(), r.failed), (0, 1));
    }
    for extra in [
        json!({}),
        json!({"psk":"pw"}),
        json!({"version":4}),
        json!({"version":4,"psk":""}),
        json!({"version":4,"psk":"  "}),
    ] {
        let mut raw = json!({"type":"snell", "server":"s.example", "server_port":443});
        raw.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let r = parse(json!({"outbounds":[raw]}));
        assert_eq!((r.servers.len(), r.failed), (0, 1));
    }
    for mode in [None, Some("unshaped"), Some("unsafe-raw")] {
        let r = parse(
            json!({"outbounds":[{"type":"snell", "server":"s.example", "server_port":443,
            "version":6, "psk":"pw", "mode":mode, "obfs_host":"inactive.example",
            "reuse":true,"network":"udp","userkey":"key"}]}),
        );
        let sn = r.servers[0].snell_settings.as_deref().unwrap();
        assert_eq!(sn.version, 6);
        assert_eq!(sn.mode.as_deref(), mode);
        assert!(sn.obfs_mode.is_none() && sn.obfs_host.is_none());
        assert_eq!(sn.reuse, Some(true));
        assert_eq!(sn.network.as_deref(), Some("udp"));
        assert_eq!(sn.userkey.as_deref(), Some("key"));
    }
}

#[test]
fn snell_share_saved_config_builder_and_native_reimport_preserve_tls_semantics() {
    use polaris_config_engine::{builder::outbound::build_proxy_outbound, singbox::DomainResolver};
    for mode in ["http", "tls"] {
        for host in [None, Some(""), Some("Cover.Example")] {
            let r = parse(
                json!({"outbounds":[{"type":"snell", "server":"s.example", "server_port":443,
                "version":4,"psk":"part1:part2+secret","obfs_mode":mode,"obfs_host":host}]}),
            );
            let encoded = crate::share_link::encode_share_url(&r.servers[0]).unwrap();
            let imported =
                crate::share_link::parse_share_url(&encoded, &mut id_gen(), &mut |_| {}).unwrap();
            let saved: ServerConfig =
                serde_json::from_value(serde_json::to_value(imported).unwrap()).unwrap();
            let outbound = serde_json::to_value(
                build_proxy_outbound(
                    &saved,
                    "snell-roundtrip",
                    &DomainResolver::Tag("dns-bootstrap".into()),
                    "x64",
                    "linux",
                )
                .unwrap(),
            )
            .unwrap();
            assert_eq!(outbound["obfs_mode"], mode);
            assert_eq!(outbound["psk"], "part1:part2+secret");
            assert!(outbound.get("tls").is_none());
            let expected_host = host
                .filter(|h| !h.is_empty())
                .or((mode == "http").then_some("bing.com"));
            assert_eq!(
                outbound.get("obfs_host").and_then(Value::as_str),
                expected_host
            );
            let again = parse(json!({"outbounds":[outbound]}));
            assert_eq!(again.servers.len(), 1);
            assert_eq!(again.servers[0].protocol, Protocol::Snell);
            let sn = again.servers[0].snell_settings.as_deref().unwrap();
            assert_eq!(sn.obfs_mode.as_deref(), Some(mode));
            assert_eq!(sn.obfs_host.as_deref(), expected_host);
            assert_eq!(again.servers[0].password, saved.password);
        }
    }
}
