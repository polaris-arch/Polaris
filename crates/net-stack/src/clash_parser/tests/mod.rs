use super::*;

fn new_uuid() -> impl FnMut() -> String {
    let mut counter = 0u32;
    move || {
        counter += 1;
        format!("uuid-{}", counter)
    }
}

#[test]
fn mihomo_tailscale_requires_udp_and_preserves_local_path_warning() {
    use crate::singbox_import::ImportOrigin;
    let doc = try_load_clash_doc("proxies:\n  - name: TS\n    type: tailscale\n    udp: true\n    control-url: https://ctl.example.com\n    auth-key: tskey-secret\n    state-dir: /source/private\n").unwrap();
    let proxies = doc.get("proxies").unwrap();
    let local = parse_clash_proxies_with_origin(
        proxies,
        "sub",
        "now",
        &mut new_uuid(),
        ImportOrigin::LocalFile,
    );
    assert_eq!(local.servers.len(), 1, "{:?}", local.warnings);
    let ts = local.servers[0].tailscale_settings.as_deref().unwrap();
    assert_eq!(ts.source_tag.as_deref(), Some("TS"));
    assert_eq!(ts.auth_key.as_deref(), Some("tskey-secret"));
    assert!(local
        .warnings
        .iter()
        .any(|w| w.detail.contains("state_directory")));
    assert!(local
        .warnings
        .iter()
        .all(|w| !w.detail.contains("/source/private") && !w.detail.contains("tskey-secret")));

    let remote = parse_clash_proxies(proxies, "sub", "now", &mut new_uuid());
    assert!(
        remote.servers.is_empty(),
        "old public API must default remote"
    );
    assert!(remote
        .warnings
        .iter()
        .any(|w| w.detail.contains("state_directory")));

    let no_udp = try_load_clash_doc(
        "proxies:\n  - {name: TS, type: tailscale, control-url: https://ctl.example.com}\n",
    )
    .unwrap();
    let out = parse_clash_proxies_with_origin(
        no_udp.get("proxies").unwrap(),
        "sub",
        "now",
        &mut new_uuid(),
        ImportOrigin::LocalFile,
    );
    assert!(out.servers.is_empty());
    assert!(out.warnings.iter().any(|w| w.detail.contains("udp")));
    assert!(out.warnings.iter().any(|w| w.kind == Notice::TailscaleUdp));
}

// ── 文档加载 ──────────────────────────────────────────────────────────────
#[test]
fn load_valid_clash_doc() {
    let yaml = "proxies:\n  - name: a\n    type: ss\n    server: 1.2.3.4\n    port: 8388\n    cipher: aes-256-gcm\n    password: pw\n";
    let doc = try_load_clash_doc(yaml).unwrap();
    assert!(doc.get("proxies").is_some());
}

#[test]
fn load_merge_key_expanded() {
    let yaml = r#"
proxies:
  - &tpl
    type: ss
    cipher: aes-256-gcm
    password: shared
  - <<: *tpl
    name: node1
    server: 1.1.1.1
    port: 8388
"#;
    let doc = try_load_clash_doc(yaml).unwrap();
    let proxies = doc.get("proxies").unwrap().as_sequence().unwrap();
    let node = &proxies[1];
    // merge 后应有 type/cipher/password + 显式 name/server/port
    assert_eq!(node.get("name").unwrap().as_str(), Some("node1"));
    assert_eq!(node.get("type").unwrap().as_str(), Some("ss"));
    assert_eq!(node.get("cipher").unwrap().as_str(), Some("aes-256-gcm"));
    assert_eq!(node.get("password").unwrap().as_str(), Some("shared"));
}

#[test]
fn load_invalid_yaml_wraps_error() {
    let r = try_load_clash_doc("proxies: [unclosed");
    assert!(r.is_err());
    assert!(r.unwrap_err().contains("Clash YAML 解析失败"));
}

#[test]
fn clash_probe_detects_proxies() {
    assert!(is_clash_probe("proxies:\n  - name: x"));
    assert!(is_clash_probe("proxy-providers:\n  p1:"));
    assert!(!is_clash_probe("rules:\n  - DOMAIN-SUFFIX,x"));
}

// ── 各协议解析 ────────────────────────────────────────────────────────────
fn parse_one(yaml: &str) -> ClashParseResult {
    let mut id = new_uuid();
    let v: Value = serde_yaml::from_str(yaml).unwrap();
    parse_clash_proxies(&v, "sub-1", "2024-01-01T00:00:00Z", &mut id)
}

#[test]
fn parse_vless() {
    let r = parse_one(
        r#"
- name: vless1
  type: vless
  server: example.com
  port: 443
  uuid: abc-uuid
  flow: xtls-rprx-vision
  tls: true
  servername: example.com
  network: ws
  ws-opts:
    path: /ray
    headers:
      Host: cdn.example.com
"#,
    );
    assert_eq!(r.servers.len(), 1);
    let s = &r.servers[0];
    assert_eq!(s.protocol, Protocol::Vless);
    assert_eq!(s.uuid.as_deref(), Some("abc-uuid"));
    assert_eq!(s.encryption.as_deref(), Some("none"));
    assert_eq!(s.flow.as_deref(), Some("xtls-rprx-vision"));
    assert_eq!(s.security, Some(SecurityMode::Tls));
    assert_eq!(s.network.as_deref(), Some("ws"));
    assert_eq!(
        s.tls_settings.as_ref().unwrap().server_name.as_deref(),
        Some("example.com")
    );
    assert_eq!(
        s.ws_settings.as_ref().unwrap().path.as_deref(),
        Some("/ray")
    );
}

#[test]
fn parse_vmess() {
    let r = parse_one(
        r#"
- name: vmess1
  type: vmess
  server: example.com
  port: 443
  uuid: vm-uuid
  alterId: 64
  cipher: aes-128-gcm
  tls: true
  network: grpc
  grpc-opts:
    grpc-service-name: gun
"#,
    );
    let s = &r.servers[0];
    assert_eq!(s.protocol, Protocol::Vmess);
    assert_eq!(s.uuid.as_deref(), Some("vm-uuid"));
    assert_eq!(s.alter_id, Some(64));
    assert_eq!(s.vmess_security.as_deref(), Some("aes-128-gcm"));
    assert_eq!(s.network.as_deref(), Some("grpc"));
    assert_eq!(
        s.grpc_settings.as_ref().unwrap().service_name.as_deref(),
        Some("gun")
    );
}

#[test]
fn parse_trojan() {
    let r = parse_one(
        r#"
- name: trojan1
  type: trojan
  server: example.com
  port: 443
  password: trojan-pw
  sni: example.com
  skip-cert-verify: true
"#,
    );
    let s = &r.servers[0];
    assert_eq!(s.protocol, Protocol::Trojan);
    assert_eq!(s.password.as_deref(), Some("trojan-pw"));
    assert_eq!(s.security, Some(SecurityMode::Tls)); // force_tls
    assert!(s.tls_settings.as_ref().unwrap().allow_insecure.unwrap());
}

#[test]
fn parse_shadowsocks_basic() {
    let r = parse_one(
        r#"
- name: ss1
  type: ss
  server: 1.2.3.4
  port: 8388
  cipher: aes-256-gcm
  password: ss-pw
"#,
    );
    let s = &r.servers[0];
    assert_eq!(s.protocol, Protocol::Shadowsocks);
    let ss = s.shadowsocks_settings.as_ref().unwrap();
    assert_eq!(ss.method, "aes-256-gcm");
    assert_eq!(ss.password, "ss-pw");
    assert!(ss.plugin.is_none());
}

#[test]
fn parse_shadowsocks_obfs_plugin() {
    let r = parse_one(
        r#"
- name: ss-obfs
  type: ss
  server: 1.2.3.4
  port: 8388
  cipher: aes-256-gcm
  password: pw
  plugin: obfs
  plugin-opts:
    mode: tls
    host: bing.com
"#,
    );
    let ss = &r.servers[0].shadowsocks_settings.as_ref().unwrap();
    assert_eq!(ss.plugin.as_deref(), Some("obfs-local"));
    assert!(ss.plugin_opts.as_deref().unwrap().contains("obfs=tls"));
    assert!(ss
        .plugin_opts
        .as_deref()
        .unwrap()
        .contains("obfs-host=bing.com"));
}

#[test]
fn parse_shadowsocks_v2ray_plugin() {
    let r = parse_one(
        r#"
- name: ss-v2ray
  type: ss
  server: 1.2.3.4
  port: 8388
  cipher: aes-256-gcm
  password: pw
  plugin: v2ray-plugin
  plugin-opts:
    mode: websocket
    tls: true
    host: cdn.example.com
    path: /ws
"#,
    );
    let ss = &r.servers[0].shadowsocks_settings.as_ref().unwrap();
    assert_eq!(ss.plugin.as_deref(), Some("v2ray-plugin"));
    let opts = ss.plugin_opts.as_deref().unwrap();
    assert!(opts.contains("mode=websocket"));
    assert!(opts.contains("tls"));
    assert!(opts.contains("host=cdn.example.com"));
    assert!(opts.contains("path=/ws"));
}

#[test]
fn parse_shadowsocks_shadowtls_plugin() {
    let r = parse_one(
        r#"
- name: ss-stls
  type: ss
  server: 1.2.3.4
  port: 8388
  cipher: 2022-blake3-aes-128-gcm
  password: pw
  plugin: shadow-tls
  plugin-opts:
    password: stls-pw
    host: shadow.example.com
    port: 443
"#,
    );
    let s = &r.servers[0];
    let stls = s.shadow_tls_settings.as_ref().unwrap();
    assert_eq!(stls.password, "stls-pw");
    assert_eq!(stls.sni, "shadow.example.com");
    assert_eq!(stls.port, Some(443));
    assert!(stls.fingerprint.is_none());
}

#[test]
fn parse_shadowsocks_unknown_plugin_skipped() {
    let r = parse_one(
        r#"
- name: ss-restls
  type: ss
  server: 1.2.3.4
  port: 8388
  cipher: aes-256-gcm
  password: pw
  plugin: restls
"#,
    );
    assert_eq!(r.servers.len(), 0);
    assert_eq!(r.skipped, 1);
    assert!(r
        .warnings
        .iter()
        .any(|w| w.detail.contains("ss-plugin:restls")));
}

#[test]
fn parse_hysteria2() {
    let r = parse_one(
        r#"
- name: hy2-1
  type: hysteria2
  server: example.com
  port: 443
  password: hy2-pw
  sni: example.com
  obfs: salamander
  obfs-password: obfs-pw
  up: 100
  down: 200
  ports: 20000-30000
  hop-interval: 30
"#,
    );
    let s = &r.servers[0];
    assert_eq!(s.protocol, Protocol::Hysteria2);
    assert_eq!(s.password.as_deref(), Some("hy2-pw"));
    assert_eq!(s.security, Some(SecurityMode::Tls));
    let hy2 = s.hysteria2_settings.as_ref().unwrap();
    assert_eq!(hy2.up_mbps, Some(100));
    assert_eq!(hy2.down_mbps, Some(200));
    assert_eq!(hy2.server_ports.as_deref(), Some("20000:30000"));
    assert_eq!(hy2.hop_interval.as_deref(), Some("30s"));
    assert_eq!(
        hy2.obfs.as_ref().unwrap().type_field.as_deref(),
        Some("salamander")
    );
    assert_eq!(
        hy2.obfs.as_ref().unwrap().password.as_deref(),
        Some("obfs-pw")
    );
}

#[test]
fn parse_hysteria2_salamander_missing_obfs_password_rejected() {
    // 上游 #263 迁移：obfs=salamander 缺 obfs-password → 拒节点（与其他协议缺密码口径一致），
    // 而非静默跳过导致 obfs 丢失、节点连不上。
    let r = parse_one(
        r#"
- name: hy2-no-obfs-pw
  type: hysteria2
  server: example.com
  port: 443
  password: hy2-pw
  obfs: salamander
"#,
    );
    assert_eq!(r.servers.len(), 0);
    assert_eq!(r.failed, 1);
    assert!(
        r.warnings
            .iter()
            .any(|w| w.detail.contains("obfs=salamander requires obfs-password")),
        "warnings 应含拒节点原因，实际: {:?}",
        r.warnings
    );
}

#[test]
fn parse_tuic() {
    let r = parse_one(
        r#"
- name: tuic1
  type: tuic
  server: example.com
  port: 443
  uuid: tuic-uuid
  password: tuic-pw
  congestion-controller: bbr
  udp-relay-mode: native
  reduce-rtt: true
  heartbeat: 10000
  sni: example.com
"#,
    );
    let s = &r.servers[0];
    assert_eq!(s.protocol, Protocol::Tuic);
    assert_eq!(s.uuid.as_deref(), Some("tuic-uuid"));
    assert_eq!(s.password.as_deref(), Some("tuic-pw"));
    let ts = s.tuic_settings.as_ref().unwrap();
    assert_eq!(ts.congestion_control.as_deref(), Some("bbr"));
    assert_eq!(ts.udp_relay_mode.as_deref(), Some("native"));
    assert!(ts.zero_rtt_handshake.unwrap());
    assert_eq!(ts.heartbeat.as_deref(), Some("10000ms")); // 毫秒补单位
}

#[test]
fn parse_anytls() {
    let r = parse_one(
        r#"
- name: anytls1
  type: anytls
  server: example.com
  port: 443
  password: anytls-pw
  idle-session-timeout: 30s
  sni: example.com
"#,
    );
    let s = &r.servers[0];
    assert_eq!(s.protocol, Protocol::Anytls);
    assert_eq!(s.password.as_deref(), Some("anytls-pw"));
    assert_eq!(s.security, Some(SecurityMode::Tls)); // force_tls
    assert_eq!(
        s.any_tls_settings
            .as_ref()
            .unwrap()
            .idle_session_timeout
            .as_deref(),
        Some("30s")
    );
}

#[test]
fn parse_snell_v4_http_obfs() {
    let r = parse_one(
        r#"
- name: snell1
  type: snell
  server: example.com
  port: 443
  psk: psk-value
  version: 4
  obfs-opts:
    mode: http
    host: bing.com
"#,
    );
    let s = &r.servers[0];
    assert_eq!(s.protocol, Protocol::Snell);
    assert_eq!(s.password.as_deref(), Some("psk-value"));
    let snell = s.snell_settings.as_ref().unwrap();
    assert_eq!(snell.version, 4);
    assert_eq!(snell.obfs_mode.as_deref(), Some("http"));
    assert_eq!(snell.obfs_host.as_deref(), Some("bing.com"));
}

#[test]
fn parse_snell_unsupported_version_skipped() {
    let r = parse_one(
        r#"
- name: snell-old
  type: snell
  server: example.com
  port: 443
  psk: psk-value
  version: 3
"#,
    );
    assert_eq!(r.servers.len(), 0);
    assert_eq!(r.skipped, 1);
}

#[test]
fn parse_socks() {
    let r = parse_one(
        r#"
- name: socks1
  type: socks5
  server: 1.2.3.4
  port: 1080
  username: user
  password: pass
"#,
    );
    let s = &r.servers[0];
    assert_eq!(s.protocol, Protocol::Socks);
    assert_eq!(s.username.as_deref(), Some("user"));
    assert_eq!(s.password.as_deref(), Some("pass"));
    assert_eq!(s.network.as_deref(), Some("tcp"));
    assert_eq!(s.security, Some(SecurityMode::None));
}

#[test]
fn parse_http_tls() {
    let r = parse_one(
        r#"
- name: http1
  type: http
  server: example.com
  port: 443
  username: user
  password: pass
  tls: true
  sni: example.com
"#,
    );
    let s = &r.servers[0];
    assert_eq!(s.protocol, Protocol::Http);
    assert_eq!(s.security, Some(SecurityMode::Tls));
    assert_eq!(
        s.tls_settings.as_ref().unwrap().server_name.as_deref(),
        Some("example.com")
    );
}

#[test]
fn parse_ssh() {
    let r = parse_one(
        r#"
- name: ssh1
  type: ssh
  server: 1.2.3.4
  port: 22
  username: root
  password: toor
  client-version: SSH-2.0-OpenSSH_8.0
"#,
    );
    let s = &r.servers[0];
    assert_eq!(s.protocol, Protocol::Ssh);
    let ssh = s.ssh_settings.as_ref().unwrap();
    assert_eq!(ssh.user.as_deref(), Some("root"));
    assert_eq!(ssh.password.as_deref(), Some("toor"));
    assert_eq!(ssh.client_version.as_deref(), Some("SSH-2.0-OpenSSH_8.0"));
}

// ── 缺字段/不支持类型 ─────────────────────────────────────────────────────
#[test]
fn missing_required_field_fails() {
    let r = parse_one(
        r#"
- name: bad-vless
  type: vless
  server: example.com
  port: 443
"#,
    );
    assert_eq!(r.servers.len(), 0);
    assert_eq!(r.failed, 1);
    assert!(r.warnings.iter().any(|w| w.detail.contains("missing uuid")));
}

#[test]
fn unsupported_type_skipped() {
    let r = parse_one(
        r#"
- name: ssr1
  type: ssr
  server: 1.2.3.4
  port: 8388
"#,
    );
    assert_eq!(r.servers.len(), 0);
    assert_eq!(r.skipped, 1);
    assert!(r.warnings.iter().any(|w| w.detail.contains("ssr")));
}

/// mihomo `type: masque` 是 WARP 专用客户端（Cloudflare SNI + `cf-connect-ip` + ECDSA 密钥对），与 sing-box
/// `masque-client`（通用 CONNECT-IP + Basic/TLS）只是同名 ⇒ 必须跳过，不得被映射成 `MasqueClient`。
///
/// 断言跳过原因**恰为** `masque(1)`：若有人把它接到 `MasqueClient` 上、又被 `is_supported_clash_type`
/// 挡下，跳过原因会变成 `masqueclient`，只查「含 masque」会被这种半接线骗过。
#[test]
fn mihomo_masque_is_skipped_not_mapped_to_masque_client() {
    assert_eq!(normalize_clash_type(&Value::String("masque".into())), None);
    let r = parse_one(
        r#"
- name: warp-masque
  type: masque
  server: 162.159.198.1
  port: 443
  private-key: MHcCAQEEIFakeFakeFakeFakeFakeFakeFakeFakeFakeFakeoAoGCCqGSM49
  public-key: MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEFakeFakeFake
  ip: 172.16.0.2
  ipv6: 2606:4700:110:8a36::2
"#,
    );
    assert_eq!(r.servers.len(), 0, "mihomo masque 被误映射成了节点");
    assert_eq!((r.skipped, r.failed), (1, 0));
    assert!(
        r.warnings.iter().any(|w| w.detail.contains("masque(1)")),
        "跳过原因应恰为 masque：{:?}",
        r.warnings
    );
    assert!(r.warnings[0].kind == Notice::ClashMasque);
}

#[test]
fn mihomo_wireguard_simplified_and_single_peer_map_without_losing_routes() {
    let r = parse_one(
        r#"
- name: wg-simple
  type: wireguard
  server: wg.example
  port: 51820
  ip: 10.0.0.2
  ipv6: fd00::2/128
  private-key: private
  public-key: peer
  reserved: [1, 2, 3]
  workers: 4
- name: wg-peer
  type: wireguard
  ip: 10.0.0.3/32
  private-key: private
  peers:
    - server: mesh.example
      port: 51821
      public-key: meshkey
      allowed-ips: [10.20.0.0/16]
"#,
    );
    assert_eq!(
        (r.servers.len(), r.skipped, r.failed),
        (2, 0, 0),
        "{:?}",
        r.warnings
    );
    let simple = r.servers.iter().find(|s| s.name == "wg-simple").unwrap();
    let wg = simple.wireguard_settings.as_ref().unwrap();
    assert_eq!(wg.local_address, vec!["10.0.0.2/32", "fd00::2/128"]);
    assert_eq!(wg.allow_internet, Some(true));
    assert_eq!(wg.reserved, vec![1, 2, 3]);
    assert_eq!(wg.workers, Some(4));
    assert_eq!(wg.persistent_keepalive, Some(0));
    let mesh = r.servers.iter().find(|s| s.name == "wg-peer").unwrap();
    let wg = mesh.wireguard_settings.as_ref().unwrap();
    assert_eq!(wg.allowed_ips, vec!["10.20.0.0/16"]);
    assert_eq!(wg.allow_internet, Some(false));
}

#[test]
fn mihomo_wireguard_multi_peer_and_amnezia_rejected() {
    let r = parse_one(
        r#"
- name: multi
  type: wireguard
  ip: 10.0.0.2
  private-key: private
  peers:
    - {server: a.example, port: 51820, public-key: a, allowed-ips: [10.0.0.0/8]}
    - {server: b.example, port: 51820, public-key: b, allowed-ips: [192.168.0.0/16]}
- name: amnezia
  type: wireguard
  server: a.example
  port: 51820
  ip: 10.0.0.2
  private-key: private
  public-key: peer
  amnezia-wg-option: {jc: 5}
- name: malformed-peers
  type: wireguard
  server: a.example
  port: 51820
  ip: 10.0.0.2
  private-key: private
  public-key: peer
  peers: ignored
"#,
    );
    assert_eq!((r.servers.len(), r.skipped, r.failed), (0, 1, 2));
    assert!(r
        .warnings
        .iter()
        .any(|w| w.detail.contains("multiple peers")));
    assert!(r.warnings.iter().any(|w| w.detail.contains("AmneziaWG")));
    assert!(r
        .warnings
        .iter()
        .any(|w| w.detail.contains("peers must be an array")));
}

#[test]
fn mihomo_hysteria_v1_maps_auth_bandwidth_obfs_ports_tls() {
    let r = parse_one(
        r#"
- name: hy1
  type: hysteria
  server: hy.example
  port: 443
  auth-str: secret
  up: "1 Gbps"
  down: "200 Mbps"
  obfs: scramble
  ports: 443,8443-8450
  hop-interval: 30
  sni: hy.example
  skip-cert-verify: true
"#,
    );
    assert_eq!(
        (r.servers.len(), r.skipped, r.failed),
        (1, 0, 0),
        "{:?}",
        r.warnings
    );
    let s = &r.servers[0];
    assert_eq!(s.protocol, Protocol::Hysteria);
    let hy = s.hysteria_settings.as_ref().unwrap();
    assert_eq!(hy.auth_str.as_deref(), Some("secret"));
    assert_eq!(hy.up_mbps, Some(1000));
    assert_eq!(hy.down_mbps, Some(200));
    assert_eq!(hy.obfs.as_deref(), Some("scramble"));
    assert_eq!(hy.server_ports.as_deref(), Some("443:443,8443:8450"));
    assert_eq!(hy.hop_interval.as_deref(), Some("30s"));
    assert_eq!(
        s.tls_settings.as_ref().unwrap().server_name.as_deref(),
        Some("hy.example")
    );
}

#[test]
fn unsupported_transport_fails() {
    let r = parse_one(
        r#"
- name: bad-transport
  type: vmess
  server: example.com
  port: 443
  uuid: u
  network: kcp
"#,
    );
    assert_eq!(r.servers.len(), 0);
    assert!(r
        .warnings
        .iter()
        .any(|w| w.detail.contains("unsupported transport: kcp")));
}

#[test]
fn empty_proxies_returns_empty() {
    let r = parse_one("[]");
    assert_eq!(r.servers.len(), 0);
    assert_eq!(r.skipped, 0);
    assert_eq!(r.failed, 0);
}

#[test]
fn non_array_proxies_returns_empty() {
    let r = parse_one("null");
    assert_eq!(r.servers.len(), 0);
}

#[test]
fn alpn_dedup_and_split() {
    let r = parse_one(
        r#"
- name: alpn-test
  type: vless
  server: example.com
  port: 443
  uuid: u
  tls: true
  alpn:
    - h2
    - " http/1.1"
    - h2,http/3
"#,
    );
    let tls = r.servers[0].tls_settings.as_ref().unwrap();
    let alpn = tls.alpn.as_ref().unwrap();
    // h2 出现两次去重；" http/1.1" trim；h2,http/3 拆分
    assert!(alpn.contains(&"h2".to_string()));
    assert!(alpn.contains(&"http/1.1".to_string()));
    assert!(alpn.contains(&"http/3".to_string()));
}

// ── filter / override ─────────────────────────────────────────────────────
#[test]
fn apply_override_skip_cert_on_tls_nodes() {
    let mut id = new_uuid();
    let v: Value = serde_yaml::from_str(
        r#"
- name: t1
  type: trojan
  server: example.com
  port: 443
  password: pw
"#,
    )
    .unwrap();
    let mut result = parse_clash_proxies(&v, "s1", "now", &mut id);
    let ov: Value = serde_yaml::from_str("skip-cert-verify: true").unwrap();
    apply_override(&mut result.servers, &ov);
    assert!(result.servers[0]
        .tls_settings
        .as_ref()
        .unwrap()
        .allow_insecure
        .unwrap());
}

#[test]
fn apply_override_skip_cert_ignored_on_non_tls() {
    let mut id = new_uuid();
    let v: Value = serde_yaml::from_str(
        r#"
- name: s1
  type: socks5
  server: 1.2.3.4
  port: 1080
"#,
    )
    .unwrap();
    let mut result = parse_clash_proxies(&v, "s1", "now", &mut id);
    let ov: Value = serde_yaml::from_str("skip-cert-verify: true").unwrap();
    apply_override(&mut result.servers, &ov);
    // 非 TLS 节点不注入 tlsSettings（防代理指纹噪音）
    assert!(result.servers[0].tls_settings.is_none());
}

#[test]
fn apply_override_up_down_on_hysteria2() {
    let mut id = new_uuid();
    let v: Value = serde_yaml::from_str(
        r#"
- name: h
  type: hysteria2
  server: example.com
  port: 443
  password: pw
"#,
    )
    .unwrap();
    let mut result = parse_clash_proxies(&v, "s1", "now", &mut id);
    let ov: Value = serde_yaml::from_str("up: 50\ndown: 100").unwrap();
    apply_override(&mut result.servers, &ov);
    let hy2 = result.servers[0].hysteria2_settings.as_ref().unwrap();
    assert_eq!(hy2.up_mbps, Some(50));
    assert_eq!(hy2.down_mbps, Some(100));
}

#[test]
fn provider_filter_keeps_matching() {
    let mut id = new_uuid();
    let v: Value = serde_yaml::from_str(
        r#"
- name: HK-01
  type: ss
  server: 1.1.1.1
  port: 8388
  cipher: a
  password: p
- name: US-01
  type: ss
  server: 2.2.2.2
  port: 8388
  cipher: a
  password: p
"#,
    )
    .unwrap();
    let result = parse_clash_proxies(&v, "s1", "now", &mut id);
    let mut warns = Vec::new();
    let filtered = apply_provider_filters(
        result.servers,
        Some("HK"),
        None,
        &mut |m| warns.push(m),
        "p1",
    );
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].name, "HK-01");
}

#[test]
fn provider_exclude_filter_removes() {
    let mut id = new_uuid();
    let v: Value = serde_yaml::from_str(
        r#"
- name: HK-01
  type: ss
  server: 1.1.1.1
  port: 8388
  cipher: a
  password: p
- name: US-01
  type: ss
  server: 2.2.2.2
  port: 8388
  cipher: a
  password: p
"#,
    )
    .unwrap();
    let result = parse_clash_proxies(&v, "s1", "now", &mut id);
    let mut warns = Vec::new();
    let filtered = apply_provider_filters(
        result.servers,
        None,
        Some("HK"),
        &mut |m| warns.push(m),
        "p1",
    );
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].name, "US-01");
}

#[test]
fn provider_invalid_filter_warns() {
    let mut id = new_uuid();
    let v: Value = serde_yaml::from_str(
        r#"
- name: HK-01
  type: ss
  server: 1.1.1.1
  port: 8388
  cipher: a
  password: p
"#,
    )
    .unwrap();
    let result = parse_clash_proxies(&v, "s1", "now", &mut id);
    let mut warns = Vec::new();
    let filtered = apply_provider_filters(
        result.servers,
        Some("(unclosed"),
        None,
        &mut |m| warns.push(m),
        "p1",
    );
    // 非法正则 → 忽略 filter，保留全部
    assert_eq!(filtered.len(), 1);
    assert!(warns.iter().any(|w| w.contains("filter 非法")));
}

#[test]
fn compile_filter_accepts_long_patterns() {
    let long = format!("{}HK$", "JP|".repeat(100));
    let re = compile_provider_filter(Some(&long)).unwrap();
    assert!(re.is_match("Node-HK") && !re.is_match("Node-US"));
    assert!(compile_provider_filter(Some("HK.*")).is_some());
    assert!(compile_provider_filter(None).is_none());
}

#[test]
fn normalize_duration_rules() {
    assert_eq!(
        normalize_duration(&Value::Number(serde_yaml::Number::from(10000))),
        Some("10000ms".to_string())
    );
    assert_eq!(
        normalize_duration(&Value::String("30s".into())),
        Some("30s".to_string())
    );
    assert_eq!(
        normalize_duration(&Value::String("500".into())),
        Some("500ms".to_string())
    );
    assert_eq!(normalize_duration(&Value::String("".into())), None);
}

// ── mihomo `fingerprint`（证书固定）→ certificateSha256 ──────────────────────────
//
// 四个 TLS 装配点各一条：通用段（vless/vmess/trojan/anytls）、hysteria2、tuic、http。
// 同一条里放 `client-fingerprint` 作对照：两个名字相近的键不许串位。
#[test]
fn mihomo_fingerprint_maps_to_certificate_sha256_on_every_tls_arm() {
    let colon = "2D:71:16:42:B7:26:B0:44:01:62:7C:A9:FB:AC:32:F5:C8:53:0F:B1:90:3C:C4:DB:02:25:87:17:92:1A:48:81";
    let r = parse_one(&format!(
        r#"
- {{name: t, type: trojan, server: a.com, port: 443, password: pw, client-fingerprint: chrome, fingerprint: "{colon}"}}
- {{name: h2, type: hysteria2, server: a.com, port: 443, password: pw, fingerprint: "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881"}}
- {{name: tu, type: tuic, server: a.com, port: 443, uuid: u, password: pw, fingerprint: "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881"}}
- {{name: hp, type: http, server: a.com, port: 443, tls: true, fingerprint: "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881"}}
"#
    ));
    assert_eq!(r.servers.len(), 4);
    let t = r.servers[0].tls_settings.as_ref().unwrap();
    assert_eq!(
        t.certificate_sha256.as_deref(),
        Some(colon),
        "原文保留，转码归生成侧"
    );
    assert_eq!(
        t.fingerprint.as_deref(),
        Some("chrome"),
        "client-fingerprint 仍归 uTLS 指纹"
    );
    for s in &r.servers[1..] {
        assert_eq!(
            s.tls_settings
                .as_ref()
                .and_then(|t| t.certificate_sha256.as_deref()),
            Some("2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881"),
            "{} 的 fingerprint 没映射",
            s.name
        );
    }
}

/// 老配置把浏览器名误填进 `fingerprint`（mihomo 对它是报错）→ 不落成死值。
#[test]
fn mihomo_fingerprint_browser_name_is_not_a_pin() {
    let r = parse_one(
        "- {name: t, type: trojan, server: a.com, port: 443, password: pw, fingerprint: chrome}\n",
    );
    assert!(r.servers.is_empty());
    assert_eq!(r.failed, 1);
    assert!(r.warnings.iter().any(|w| w.kind == Notice::InvalidPin));
}

/// reality 节点带来的 `fingerprint` 不落盘：内核 reality 下静默忽略 pin，存下来只会「看不到、不生效」。
/// 同批 trojan+TLS 作正向对照，证明剔除只打到 reality。
#[test]
fn reality_node_fingerprint_is_not_stored() {
    let pin = "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881";
    let r = parse_one(&format!(
        r#"
- {{name: r, type: vless, server: a.com, port: 443, uuid: u, tls: true, servername: s.com, fingerprint: "{pin}", reality-opts: {{public-key: pk, short-id: ab}}}}
- {{name: t, type: trojan, server: a.com, port: 443, password: pw, fingerprint: "{pin}"}}
"#
    ));
    assert_eq!(r.servers.len(), 2, "{:?}", r.warnings);
    let pin_of = |i: usize| {
        r.servers[i]
            .tls_settings
            .as_ref()
            .and_then(|t| t.certificate_sha256.clone())
    };
    assert_eq!(pin_of(0), None, "reality 节点的 pin 必须剔除");
    assert_eq!(pin_of(1).as_deref(), Some(pin), "TLS 节点的 pin 必须保留");
}

#[test]
fn merge_sequence_first_wins_with_explicit_and_nested_overrides() {
    let doc = try_load_clash_doc(
        r#"
first: &first {password: A, server: first.example}
second: &second {password: B, port: 443}
node:
  <<: [*first, *second]
explicit:
  <<: [*first, *second]
  password: explicit
nested:
  <<: [{<<: [*first, *second], name: inner}, {name: later}]
"#,
    )
    .unwrap();
    assert_eq!(doc["node"]["password"].as_str(), Some("A"));
    assert_eq!(doc["node"]["server"].as_str(), Some("first.example"));
    assert_eq!(doc["node"]["port"].as_u64(), Some(443));
    assert_eq!(doc["explicit"]["password"].as_str(), Some("explicit"));
    assert_eq!(doc["nested"]["password"].as_str(), Some("A"));
    assert_eq!(doc["nested"]["name"].as_str(), Some("inner"));
}

#[test]
fn provider_warnings_never_split_utf8_patterns() {
    let name = "中".repeat(86);
    let servers = vec![ServerConfig {
        name: name.clone(),
        ..Default::default()
    }];
    let mut warnings = Vec::new();
    let invalid = format!("({}", "中".repeat(80));
    let kept = apply_provider_filters(
        servers.clone(),
        Some(&invalid),
        Some(&invalid),
        &mut |warning| warnings.push(warning),
        "utf8-provider",
    );
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].name, name);
    assert_eq!(warnings.len(), 2);
    assert!(warnings
        .iter()
        .all(|warning| warning.ends_with(&format!("({}", "中".repeat(26)))));
    let filtered =
        apply_provider_filters(servers, Some("^中+$"), None, &mut |_| {}, "next-provider");
    assert_eq!(
        filtered.len(),
        1,
        "one provider's warning must not abort the next provider"
    );
}

mod audit_regressions;

#[test]
fn clash_tls_and_shadow_import_preserve_absence_or_explicit_profile() {
    use polaris_config_engine::user_config::utls::{effective_server, node_utls};
    for fingerprint in [None, Some("none"), Some("firefox"), Some("randomized")] {
        for protocol in ["vless", "vmess", "trojan", "anytls", "http"] {
            let fp = fingerprint
                .map(|fp| format!(", client-fingerprint: {fp}"))
                .unwrap_or_default();
            let parsed = parse_one(&format!("- {{name: node, type: {protocol}, server: example.com, port: 443, uuid: uuid, password: secret, tls: true{fp}}}\n"));
            assert_eq!(parsed.servers.len(), 1, "{protocol}");
            let saved: ServerConfig =
                serde_json::from_value(serde_json::to_value(&parsed.servers[0]).unwrap()).unwrap();
            let effective = effective_server(&saved, Some("follow")).unwrap();
            if fingerprint == Some("none") {
                for policy in [None, Some("default"), Some("firefox")] {
                    let global = effective_server(&saved, policy).unwrap();
                    let tls = global.tls_settings.as_ref().unwrap();
                    assert!(
                        node_utls(tls.utls_mode, tls.fingerprint.as_deref(), "chrome").is_none(),
                        "explicit off must survive global override: {protocol}"
                    );
                }
            }
            let tls = effective.tls_settings.as_ref();
            assert_eq!(
                tls.and_then(|tls| tls.fingerprint.as_deref()),
                fingerprint,
                "{protocol}"
            );
            assert_eq!(
                node_utls(
                    tls.and_then(|tls| tls.utls_mode),
                    tls.and_then(|tls| tls.fingerprint.as_deref()),
                    "chrome"
                )
                .map(|utls| utls.fingerprint),
                if fingerprint == Some("none") {
                    None
                } else {
                    Some(fingerprint.unwrap_or("chrome").to_owned())
                }
            );
        }
        let fp = fingerprint
            .map(|fp| format!(", fingerprint: {fp}"))
            .unwrap_or_default();
        let parsed = parse_one(&format!("- {{name: shadow, type: ss, server: example.com, port: 443, cipher: aes-128-gcm, password: inner, plugin: shadow-tls, plugin-opts: {{password: outer, host: sni.example.com{fp}}}}}\n"));
        assert_eq!(parsed.servers.len(), 1);
        let tls = parsed.servers[0].shadow_tls_settings.as_ref().unwrap();
        assert!(tls.utls_mode.is_none());
        assert_eq!(tls.fingerprint.as_deref(), fingerprint);
    }
}

#[test]
fn import_finalization_validates_only_emitted_modeled_pins() {
    use polaris_config_engine::user_config::protocol_settings::TlsSettings;
    use polaris_config_engine::user_config::server_config::{Protocol, SecurityMode, ServerConfig};
    for (protocol, security, emitted) in [
        (Protocol::Trojan, None, true),
        (Protocol::MasqueClient, None, true),
        (Protocol::Vless, Some(SecurityMode::Reality), false),
        (Protocol::Naive, None, false),
        (Protocol::Tor, None, false),
        (Protocol::Tailcat, None, false),
        (Protocol::Ssh, None, false),
        (Protocol::Custom, None, false),
    ] {
        for pin in [
            None,
            Some("2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881"),
            Some("invalid-pin"),
        ] {
            let server = ServerConfig {
                protocol,
                security: security.clone(),
                tls_settings: Some(TlsSettings {
                    certificate_sha256: pin.map(str::to_owned),
                    allow_insecure: Some(true),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let mut result = ClashParseResult::default();
            result.servers.push(server);
            let result = result.finish();
            let rejected = emitted && pin == Some("invalid-pin");
            assert_eq!(result.servers.is_empty(), rejected);
            assert_eq!(result.failed, usize::from(rejected));
        }
    }
}

mod import_parity;

#[test]
fn snell_v4_tls_yaml_json_and_invalid_shapes_have_explicit_accounting() {
    use crate::singbox_import::ImportOrigin;
    for mode in ["http", "tls"] {
        for host in [
            serde_json::Value::Null,
            serde_json::json!(""),
            serde_json::json!("Cover.Example"),
        ] {
            let raw = serde_json::json!([{"name":"SN", "type":"snell", "server":"s.example",
                "port":443,"psk":"part1:part2+secret","version":4,"obfs-opts":{"mode":mode,"host":host}}]);
            let value: Value = serde_yaml::from_str(&raw.to_string()).unwrap();
            for text in [raw.to_string(), serde_yaml::to_string(&value).unwrap()] {
                let proxies: Value = serde_yaml::from_str(&text).unwrap();
                for origin in [ImportOrigin::LocalFile, ImportOrigin::RemoteSubscription] {
                    let r = parse_clash_proxies_with_origin(
                        &proxies,
                        "sub",
                        "now",
                        &mut new_uuid(),
                        origin,
                    );
                    assert_eq!((r.servers.len(), r.skipped, r.failed), (1, 0, 0));
                    let node = &r.servers[0];
                    assert_eq!(node.password.as_deref(), Some("part1:part2+secret"));
                    let sn = node.snell_settings.as_deref().unwrap();
                    assert_eq!(sn.obfs_mode.as_deref(), Some(mode));
                    assert_eq!(
                        sn.obfs_host.as_deref(),
                        host.as_str().filter(|h| !h.is_empty())
                    );
                    assert!(node.tls_settings.is_none());
                }
            }
        }
    }
    for (patch, reason) in [
        (serde_json::json!({"obfs-opts":true}), "invalid-options"),
        (serde_json::json!({"obfs-opts":{"mode":7}}), "invalid-mode"),
        (serde_json::json!({"obfs-opts":{"mode":"bogus"}}), "bogus"),
        (
            serde_json::json!({"obfs-opts":{"mode":"tls","host":7}}),
            "invalid-host",
        ),
        (
            serde_json::json!({"obfs-opts":{"mode":"http","host":[]}}),
            "invalid-host",
        ),
        (
            serde_json::json!({"version":6,"obfs-opts":{"mode":"http"}}),
            "http",
        ),
        (
            serde_json::json!({"version":6,"obfs-opts":{"mode":"tls"}}),
            "tls",
        ),
    ] {
        let mut raw = serde_json::json!({"name":"bad","type":"snell","server":"s.example",
            "port":443,"psk":"pw","version":4});
        raw.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let r = parse_one(&serde_json::json!([raw]).to_string());
        assert_eq!((r.servers.len(), r.skipped, r.failed), (0, 1, 0));
        assert!(
            r.warnings
                .iter()
                .any(|w| w.detail.contains(&format!("snell-obfs:{reason}"))),
            "{:?}",
            r.warnings
        );
    }
}

#[test]
fn snell_clash_defaults_inactive_hosts_and_v6_modes_are_not_upgraded() {
    for version in [None, Some(1), Some(2), Some(3), Some(5), Some(7)] {
        let mut node = serde_json::json!({"name":"old","type":"snell","server":"s.example","port":443,"psk":"pw"});
        if let Some(version) = version {
            node["version"] = serde_json::json!(version);
        }
        let r = parse_one(&serde_json::json!([node]).to_string());
        assert_eq!((r.servers.len(), r.skipped, r.failed), (0, 1, 0));
        assert!(r.warnings.iter().any(|w| w
            .detail
            .contains(&format!("snell-v{}", version.unwrap_or(1)))));
    }
    for version in [serde_json::json!("bad"), serde_json::json!("")] {
        let r = parse_one(
            &serde_json::json!([{"name":"old","type":"snell","server":"s.example",
            "port":443,"psk":"pw","version":version}])
            .to_string(),
        );
        assert_eq!((r.servers.len(), r.skipped, r.failed), (0, 1, 0));
    }
    for version in [4, 6] {
        for opts in [
            serde_json::json!(null),
            serde_json::json!({"host":"inactive.example"}),
            serde_json::json!({"mode":"","host":7}),
            serde_json::json!({"mode":"none","host":"inactive.example"}),
        ] {
            let r = parse_one(
                &serde_json::json!([{"name":"SN","type":"snell","server":"s.example",
                "port":443,"psk":"pw","version":version,"obfs-opts":opts}])
                .to_string(),
            );
            let sn = r.servers[0].snell_settings.as_deref().unwrap();
            assert_eq!(sn.version, version);
            assert!(sn.obfs_mode.is_none() && sn.obfs_host.is_none());
        }
    }
    for psk in [
        serde_json::json!(null),
        serde_json::json!(""),
        serde_json::json!("  "),
    ] {
        let r = parse_one(
            &serde_json::json!([{"name":"SN","type":"snell","server":"s.example",
            "port":443,"psk":psk,"version":4}])
            .to_string(),
        );
        assert_eq!((r.servers.len(), r.skipped, r.failed), (0, 0, 1));
    }
}
