//! WireGuard/Tailscale endpoint 构造（上游 `buildWireGuardEndpoint` + `buildTailscaleEndpoint`）。

#![forbid(unsafe_code)]

use crate::builder::endpoint_routes::{mesh_node_carries_full_tunnel, wireguard_peer_allowed_ips};
use crate::singbox::{DomainResolver, Endpoint, OneOrMany, WireGuardPeer};
use crate::user_config::ip::is_ip_literal;
use crate::user_config::protocol_settings::{
    custom_outbound_type, Ikev2CertificateSettings, Ikev2ClientSettings,
};
use crate::user_config::server_config::{
    lands_in_endpoints, Protocol, ServerConfig, ALL_PROTOCOLS,
};

/// Taildrop 收件目录相对 `state_dir` 的子目录名。取与内核默认值相同的字面量（`"Taildrop"`），
/// 差别只在**我们把它锚成绝对路径**、不让它跟着 CWD 漂 —— 见
/// [`crate::singbox::Endpoint::taildrop_directory`]。
pub const TAILDROP_SUBDIR: &str = "Taildrop";

/// 自定义端点与表单节点共享相同的协议判定。未知类型不推断其入站能力。
pub(super) fn endpoint_protocol(server: &ServerConfig) -> Option<Protocol> {
    if server.protocol != Protocol::Custom {
        return lands_in_endpoints(server.protocol).then_some(server.protocol);
    }
    let settings = server
        .custom_settings
        .as_ref()
        .filter(|s| s.is_endpoint == Some(true))?;
    let kind = custom_outbound_type(&settings.outbound)?;
    ALL_PROTOCOLS
        .iter()
        .copied()
        .filter(|p| lands_in_endpoints(*p))
        .find(|p| crate::builder::outbound::protocol_str(*p) == kind)
}

/// Older client profiles may still carry native interface options in flattened settings.
pub fn strip_vpn_interface_fields(settings: &mut serde_json::Map<String, serde_json::Value>) {
    settings.retain(|key, _| {
        ![
            "reverseMesh",
            "system",
            "name",
            "system_interface",
            "system_interface_name",
            "system_interface_mtu",
        ]
        .iter()
        .any(|retired| key.eq_ignore_ascii_case(retired))
    });
}

/// OpenConnect / OpenVPN 客户端 endpoint 的共享构造器。
/// 两者的设置结构 serde 名就是 sing-box wire 键，因此整体 flatten 到 `extra`；主核与临时测速核
/// 必须走同一入口，防止后者只生成 `type/tag` 空壳却仍被误判为“可测”。
pub fn build_vpn_client_endpoint(
    server: &ServerConfig,
    tag: &str,
    domain_resolver: Option<&DomainResolver>,
) -> Result<Endpoint, String> {
    let payload = match server.protocol {
        Protocol::Openconnect => server
            .openconnect_settings
            .as_ref()
            .and_then(|settings| serde_json::to_value(settings).ok()),
        Protocol::OpenvpnClient => server
            .openvpn_client_settings
            .as_ref()
            .and_then(|settings| serde_json::to_value(settings).ok()),
        _ => return Err("节点不是 OpenConnect/OpenVPN 客户端 endpoint".to_owned()),
    };
    let mut extra = match payload {
        Some(serde_json::Value::Object(extra)) => extra,
        _ => serde_json::Map::new(),
    };
    strip_vpn_interface_fields(&mut extra);
    Ok(Endpoint {
        type_field: crate::builder::outbound::protocol_str(server.protocol),
        tag: tag.to_owned(),
        domain_resolver: domain_resolver.cloned(),
        extra,
        ..Default::default()
    })
}

const INVALID_REASON_IKEV2_SETTINGS_MISSING: &str = "ikev2-settings-missing";
const INVALID_REASON_IKEV2_SERVER_INVALID: &str = "ikev2-server-invalid";
const INVALID_REASON_IKEV2_TRANSPORT_INVALID: &str = "ikev2-transport-invalid";
const INVALID_REASON_IKEV2_AUTHENTICATION_METHOD_INVALID: &str =
    "ikev2-authentication-method-invalid";
const INVALID_REASON_IKEV2_CREDENTIALS_INCOMPLETE: &str = "ikev2-credentials-incomplete";
const INVALID_REASON_IKEV2_CLIENT_CERTIFICATE_INCOMPLETE: &str =
    "ikev2-client-certificate-incomplete";
const INVALID_REASON_IKEV2_EAP_TLS_INCOMPLETE: &str = "ikev2-eap-tls-incomplete";
const INVALID_REASON_IKEV2_CERTIFICATE_SOURCE_CONFLICT: &str = "ikev2-certificate-source-conflict";
const INVALID_REASON_IKEV2_CERTIFICATE_EMPTY: &str = "ikev2-certificate-empty";
const INVALID_REASON_IKEV2_SETTINGS_INVALID: &str = "ikev2-settings-invalid";

/// Check the client settings before saving/importing or emitting the endpoint.
/// Core validates the actual certificate, key and advanced option contents.
pub fn validate_ikev2_client(server: &ServerConfig) -> Result<(), &'static str> {
    checked_ikev2_client(server).map(|_| ())
}

fn checked_ikev2_client(server: &ServerConfig) -> Result<&Ikev2ClientSettings, &'static str> {
    let settings = server
        .ikev2_client_settings
        .as_deref()
        .ok_or(INVALID_REASON_IKEV2_SETTINGS_MISSING)?;
    if server.address.trim().is_empty() || server.port == 0 {
        return Err(INVALID_REASON_IKEV2_SERVER_INVALID);
    }
    let transport = settings.transport.as_deref().unwrap_or_default();
    if !matches!(transport, "" | "udp" | "udp_encapsulation" | "tcp")
        || (settings.nat_traversal_port.unwrap_or_default() != 0
            && !matches!(transport, "" | "udp"))
        || (settings.tcp_fallback == Some(true) && transport == "tcp")
        || (settings.tcp_fallback != Some(true)
            && settings.tcp_fallback_port.unwrap_or_default() != 0)
    {
        return Err(INVALID_REASON_IKEV2_TRANSPORT_INVALID);
    }

    let (client_certificate, client_key) = ikev2_certificate_pair(&settings.certificates)?;
    let psk = settings
        .pre_shared_key
        .as_ref()
        .is_some_and(|psk| !psk.is_empty());
    let username = settings.username.as_deref().unwrap_or_default();
    let password = settings.password.as_deref().unwrap_or_default();
    let use_password = !username.is_empty() || !password.is_empty();
    let use_certificate = client_certificate || client_key;
    let use_eap_tls = settings.eap_tls.is_some();
    if [psk, use_password, use_certificate, use_eap_tls]
        .into_iter()
        .filter(|enabled| *enabled)
        .count()
        != 1
    {
        return Err(INVALID_REASON_IKEV2_AUTHENTICATION_METHOD_INVALID);
    }
    if use_password && (username.is_empty() || username.len() > 256 || password.is_empty()) {
        return Err(INVALID_REASON_IKEV2_CREDENTIALS_INCOMPLETE);
    }
    if use_certificate && !(client_certificate && client_key) {
        return Err(INVALID_REASON_IKEV2_CLIENT_CERTIFICATE_INCOMPLETE);
    }
    if let Some(eap_tls) = &settings.eap_tls {
        let (certificate, key) = ikev2_certificate_pair(&eap_tls.certificates)?;
        if !(certificate && key) {
            return Err(INVALID_REASON_IKEV2_EAP_TLS_INCOMPLETE);
        }
    }
    Ok(settings)
}

fn ikev2_certificate_pair(
    settings: &Ikev2CertificateSettings,
) -> Result<(bool, bool), &'static str> {
    let present = |inline: Option<&OneOrMany<String>>, path: Option<&str>| {
        let path = path.is_some_and(|path| !path.is_empty());
        let (has_inline, has_material) = match inline {
            Some(OneOrMany::One(value)) => (true, !value.trim().is_empty()),
            Some(OneOrMany::Many(lines)) => (
                !lines.is_empty(),
                lines.iter().any(|line| !line.trim().is_empty()),
            ),
            None => (false, false),
        };
        if has_inline && path {
            return Err(INVALID_REASON_IKEV2_CERTIFICATE_SOURCE_CONFLICT);
        }
        if has_inline && !has_material {
            return Err(INVALID_REASON_IKEV2_CERTIFICATE_EMPTY);
        }
        Ok(has_material || path)
    };
    present(
        settings.certificate.as_ref(),
        settings.certificate_path.as_deref(),
    )?;
    Ok((
        present(
            settings.client_certificate.as_ref(),
            settings.client_certificate_path.as_deref(),
        )?,
        present(
            settings.client_key.as_ref(),
            settings.client_key_path.as_deref(),
        )?,
    ))
}

/// Main core and temporary speed-test core use the same userspace projection.
pub fn build_ikev2_endpoint(
    server: &ServerConfig,
    tag: &str,
    domain_resolver: Option<&DomainResolver>,
    detour_tag: Option<&str>,
) -> Result<Endpoint, &'static str> {
    let settings = checked_ikev2_client(server)?;
    let serde_json::Value::Object(mut extra) =
        serde_json::to_value(settings).map_err(|_| INVALID_REASON_IKEV2_SETTINGS_INVALID)?
    else {
        return Err(INVALID_REASON_IKEV2_SETTINGS_INVALID);
    };
    strip_vpn_interface_fields(&mut extra);
    for key in [
        "type",
        "tag",
        "server",
        "server_port",
        "detour",
        "bind_interface",
        "domain_resolver",
        "on_demand",
    ] {
        extra.remove(key);
    }
    extra.insert("server".into(), server.address.clone().into());
    extra.insert("server_port".into(), server.port.into());
    Ok(Endpoint {
        type_field: crate::builder::outbound::protocol_str(Protocol::Ikev2Client),
        tag: tag.to_owned(),
        domain_resolver: domain_resolver.cloned(),
        detour: detour_tag.map(str::to_owned),
        on_demand: server.on_demand,
        extra,
        ..Default::default()
    })
}

/// MASQUE 节点 `path` 非法（非空且不以 `/` 开头）的 reason token。
pub const INVALID_REASON_MASQUE_PATH: &str = "masque-path-invalid";
/// MASQUE 节点 `version` 不在内核接受的 0–3 之内的 reason token。
pub const INVALID_REASON_MASQUE_VERSION: &str = "masque-version-invalid";

const INVALID_REASON_MASQUE_ADDRESS_INVALID: &str = "masque-address-invalid";
const INVALID_REASON_MASQUE_PROTOCOL_INVALID: &str = "masque-protocol-invalid";
const INVALID_REASON_MASQUE_HTTP2_CONNECT_MODE_INVALID: &str = "masque-http2-connect-mode-invalid";
const INVALID_REASON_MASQUE_BOOLEAN_OPTION_INVALID: &str = "masque-boolean-option-invalid";

/// Reject options that would fail Core's option decode or endpoint constructor.
pub fn validate_masque_client(server: &ServerConfig) -> Result<(), &'static str> {
    let Some(settings) = server.masque_client_settings.as_deref() else {
        return Ok(());
    };
    if settings
        .path
        .as_deref()
        .is_some_and(|path| !path.is_empty() && !path.starts_with('/'))
    {
        return Err(INVALID_REASON_MASQUE_PATH);
    }
    if settings.version.is_some_and(|version| version > 3) {
        return Err(INVALID_REASON_MASQUE_VERSION);
    }
    let extra = &settings.extra;
    let present = |key| extra.get(key).filter(|value| !value.is_null());
    if let Some(address) = present("address") {
        let valid = |value: &serde_json::Value| {
            value.as_str().is_some_and(|prefix| {
                prefix == prefix.trim()
                    && prefix.split_once('/').is_some_and(|(_, mask)| {
                        // Go netip.ParsePrefix 允许 /0，但拒绝 /00、/024 等前导零。
                        mask == "0" || !mask.starts_with('0')
                    })
                    && crate::user_config::is_valid_ip_cidr(prefix)
            })
        };
        if !address
            .as_array()
            .map_or_else(|| valid(address), |items| items.iter().all(valid))
        {
            return Err(INVALID_REASON_MASQUE_ADDRESS_INVALID);
        }
    }
    if present("protocol").is_some_and(|value| {
        !value.as_str().is_some_and(|protocol| {
            protocol
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^`_|~".contains(&b))
        })
    }) {
        return Err(INVALID_REASON_MASQUE_PROTOCOL_INVALID);
    }
    if present("http2_connect_mode")
        .is_some_and(|value| !matches!(value.as_str(), Some("" | "extended" | "plain")))
    {
        return Err(INVALID_REASON_MASQUE_HTTP2_CONNECT_MODE_INVALID);
    }
    if ["capsule_include_context_id", "disable_version_fallback"]
        .into_iter()
        .any(|key| present(key).is_some_and(|value| !value.is_boolean()))
    {
        return Err(INVALID_REASON_MASQUE_BOOLEAN_OPTION_INVALID);
    }
    Ok(())
}

/// 生成侧恒不下发、透传袋里出现也剥掉的键。
///
/// - `system` / `name`：与其它组网客户端共用用户态约束。
/// - `advertise_routes`：不从透传参数隐式发布子网。
/// - 其余是生成侧自己写的键（顶层字段 / endpoint 具名字段）：袋里再留一份会与具名值重复或打架。
const MASQUE_STRIPPED_KEYS: &[&str] = &[
    "advertise_routes",
    "type",
    "tag",
    "server",
    "server_port",
    "username",
    "password",
    "tls",
    "detour",
    "domain_resolver",
];

/// HTTP/2 调优键（sing-box `option/http.go` 的 HTTP2Options，以 v1.15.0-alpha.7 为准）。
/// `version: 1` 下出现即 decode 失败、整核起不来（随包核实测）。
const MASQUE_H2_KEYS: &[&str] = &[
    "idle_timeout",
    "keep_alive_period",
    "stream_receive_window",
    "connection_receive_window",
    "max_concurrent_streams",
];
/// QUIC 独有键（QUICOptions 在 HTTP2Options 之上多出的两个）。`version: 1/2` 下出现即 decode 失败。
const MASQUE_QUIC_ONLY_KEYS: &[&str] = &["initial_packet_size", "disable_path_mtu_discovery"];

/// 该版本下内核不认、必须剥掉的调优键。缺省 / 0 / 3 同时接受两组（schema 把两者铺平）。
fn masque_incompatible_keys(version: Option<u32>) -> Vec<&'static str> {
    match version {
        Some(1) => [MASQUE_H2_KEYS, MASQUE_QUIC_ONLY_KEYS].concat(),
        Some(2) => MASQUE_QUIC_ONLY_KEYS.to_vec(),
        _ => Vec::new(),
    }
}

/// MASQUE 客户端 endpoint 构造。主核发射腿、测速临时核、`selected_server_precludes_selector_fallback`
/// 共用本函数：剔节点的判据只有这一份，三处不会漂移。
///
/// 失败即关闭：`Err(reason token)` 表示该节点会让**整份配置**起不来（内核 initialize/decode 失败），
/// 调用方须剔除并上报，而不是下发。版本与调优键不兼容**不剔节点**，只剥键并经 `log` 记 Warn ——
/// 用户切版本是合法操作，残留的调优键不该让节点消失。
///
/// 缺 `masqueClientSettings` 按缺省处理：必需内容都在顶层，空设置本来就是完整节点。
pub fn build_masque_endpoint(
    server: &ServerConfig,
    tag: &str,
    domain_resolver: Option<&DomainResolver>,
    detour_tag: Option<&str>,
    log: fn(crate::user_config::log_level::LogLevel, &str),
) -> Result<Endpoint, &'static str> {
    validate_masque_client(server)?;
    let settings = server.masque_client_settings.as_deref();
    let version = settings.and_then(|s| s.version);
    // 设置结构的 serde 名即内核键名 ⇒ 序列化结果 = 建模键 ∪ 透传袋，顺序固定为
    // 「袋 → 剥禁止键与不兼容键 → 具名字段覆盖」（同 Tor 腿）。
    let mut extra = match serde_json::to_value(settings) {
        Ok(serde_json::Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    };
    strip_vpn_interface_fields(&mut extra);
    extra.retain(|key, _| {
        !MASQUE_STRIPPED_KEYS
            .iter()
            .any(|k| key.eq_ignore_ascii_case(k))
    });
    let dropped: Vec<&str> = masque_incompatible_keys(version)
        .into_iter()
        .filter(|k| extra.remove(*k).is_some())
        .collect();
    if !dropped.is_empty() {
        log(
            crate::user_config::log_level::LogLevel::Warn,
            &format!(
                "节点「{tag}」：已忽略与 HTTP/{} 不兼容的键 {}（内核在该版本下不认，下发会让整核起不来）",
                version.unwrap_or_default(),
                dropped.join(", ")
            ),
        );
    }

    extra.insert("server".into(), server.address.clone().into());
    extra.insert("server_port".into(), server.port.into());
    for (key, value) in [
        ("username", &server.username),
        ("password", &server.password),
    ] {
        if let Some(v) = value.as_deref().filter(|v| !v.is_empty()) {
            extra.insert(key.into(), v.into());
        }
    }
    // TLS 恒开：v3 缺 TLS 整核失败；h1/h2 明文虽合法，但 Basic 凭据会明文过线，没有产品场景。
    // 只取 SNI / insecure / 两种 pin；ALPN 由 version 决定，uTLS/ECH/分片本期不下发。
    let tls = server.tls_settings.as_ref();
    let tls = crate::singbox::outbound::OutboundTls {
        enabled: true,
        server_name: Some(
            tls.and_then(|t| t.server_name.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| server.address.clone()),
        ),
        insecure: Some(tls.and_then(|t| t.allow_insecure).unwrap_or(false)),
        alpn: None,
        engine: None,
        spoof: None,
        spoof_method: None,
        utls: None,
        reality: None,
        ech: None,
        fragment: None,
        certificate_sha256: crate::user_config::tls_pin::cert_pins_for_kernel(
            tls.and_then(|t| t.certificate_sha256.as_deref()),
        )?,
        certificate_public_key_sha256: crate::user_config::tls_pin::cert_pins_for_kernel(
            tls.and_then(|t| t.certificate_public_key_sha256.as_deref()),
        )?,
    };
    if let Ok(v) = serde_json::to_value(tls) {
        extra.insert("tls".into(), v);
    }

    Ok(Endpoint {
        type_field: crate::builder::outbound::protocol_str(Protocol::MasqueClient),
        tag: tag.to_owned(),
        domain_resolver: domain_resolver.cloned(),
        detour: detour_tag.map(String::from),
        extra,
        ..Default::default()
    })
}

/// WireGuard endpoint 构造。上游 `buildWireGuardEndpoint`。
/// domain_resolver + platform + tailscale_state_dir（路径）注入。
///
/// `domain_resolver` **纯透传**（#335）：本函数不构造也不给默认值，调用方用
/// [`get_node_dial_domain_resolver`](crate::builder::helpers::get_node_dial_domain_resolver) 备好。
/// 类型是 [`DomainResolver`] 而非 `&str`，新增 call site 塞裸 tag 会编译失败而非静默回落未修形态。
/// `None` 仍表示「不下发」（IP 直拨节点、以及 `endpoint_routes` 的可构造性预检）。
///
/// `detour_tag` = 前置代理的 **outbound tag**（已由调用方经 id→tag 映射解析 + 排除 endpoint 目标，
/// 见 `builder/outbounds.rs#resolve_detour_tag`；本函数不做解析，也不接受 server id）。
/// 这是对 上游的**有意偏离**（上游的 WG 表单与 `SingBoxEndpoint` 都没有 detour），
/// 语义实测与「前置代理必须支持 UDP 转发」这条硬约束见 `singbox/endpoint.rs` 的 `Endpoint::detour`。
pub fn build_wireguard_endpoint(
    server: &ServerConfig,
    tag: &str,
    domain_resolver: Option<&DomainResolver>,
    detour_tag: Option<&str>,
) -> Result<Endpoint, String> {
    let s = server
        .wireguard_settings
        .as_ref()
        .ok_or("WireGuard 配置缺失 wireguardSettings")?;
    let private_key = s.private_key.clone().ok_or("WireGuard 缺少 privateKey")?;
    let peer_public_key = s
        .peer_public_key
        .clone()
        .ok_or("WireGuard 缺少 peerPublicKey")?;
    if s.local_address.is_empty() {
        return Err("WireGuard 缺少 localAddress".into());
    }

    let allowed_ips = wireguard_peer_allowed_ips(server)
        .ok_or_else(|| "WireGuard 节点关闭了外网访问，且未指定可路由的网段".to_string())?;

    // 域名 server 才需 domain_resolver（IP 直拨无需）。
    let needs_resolver = domain_resolver.is_some() && !is_ip_literal(&server.address);

    let mut ep = Endpoint {
        type_field: "wireguard".into(),
        tag: tag.to_string(),
        domain_resolver: None,
        detour: detour_tag.map(String::from),
        // 线格式占位：按需连接的**策略**由 `builder::outbounds::apply_on_demand` 在 push 前统一注入，
        // 不在各 endpoint 构造器里各读一次 `server.on_demand`（四条腿各读一次 = 四个可遗漏点）。
        on_demand: None,
        extra: serde_json::Map::new(),
        system: Some(false),
        mtu: None,
        address: None,
        private_key: None,
        listen_port: None,
        peers: None,
        udp_timeout: None,
        workers: None,
        auth_key: None,
        state_directory: None,
        control_url: None,
        hostname: None,
        exit_node: None,
        exit_node_allow_lan_access: None,
        accept_routes: None,
        ephemeral: None,
        advertise_routes: None,
        system_interface: None,
        system_interface_name: None,
        name: None,
        advertise_tags: None,
        ssh_server: None,
        relay_server_port: None,
        taildrop_directory: None,
    };

    if needs_resolver {
        ep.domain_resolver = domain_resolver.cloned();
    }
    let default_mtu = if crate::warp::is_warp_server(server) {
        crate::warp::WARP_MTU
    } else {
        1408
    };
    ep.mtu = Some(s.mtu.filter(|mtu| *mtu > 0).unwrap_or(default_mtu));
    ep.workers = s.workers.filter(|workers| *workers > 0);
    ep.address = Some(s.local_address.clone());
    ep.private_key = Some(private_key);
    let mut peer = WireGuardPeer {
        address: server.address.clone(),
        port: server.port,
        public_key: peer_public_key,
        pre_shared_key: s.pre_shared_key.clone(),
        allowed_ips,
        // 缺省按 Polaris 既有策略回落 25 秒；显式 0 遵循 WireGuard 语义关闭保活。
        persistent_keepalive_interval: Some(s.persistent_keepalive.unwrap_or(25)),
        reserved: None,
    };
    if s.reserved.len() == 3 {
        peer.reserved = Some(s.reserved.clone());
    }
    ep.peers = Some(vec![peer]);

    Ok(ep)
}

/// Tailscale endpoint 构造。上游 `buildTailscaleEndpoint`。
/// state_dir 注入（生产 = UserData/tailscale/`<id>`，对拍 = 固定假路径）。
///
/// `detour_tag` 同 [`build_wireguard_endpoint`]：已解析好的 outbound tag，本函数不做解析。
/// 对 上游的有意偏离；TS 侧经前置代理的是**控制面 / DERP 的 TCP 拨号**（异于 WG 的 UDP），
/// 实测见 `singbox/endpoint.rs` 的 `Endpoint::detour`。
pub fn build_tailscale_endpoint(
    server: &ServerConfig,
    tag: &str,
    state_dir: &str,
    platform: &str,
    domain_resolver: &DomainResolver,
    detour_tag: Option<&str>,
) -> Endpoint {
    // 只读，故借而不拷（与 `builder/outbound.rs` 的 snell 那处同型、同修法）。
    // 此前写的是 `.clone().unwrap_or_default()` —— 装箱后 Some/None **两支各多一次堆分配**
    // （`Box::clone` 先 alloc 再深拷；`Box::<T>::default()` 也 alloc），而 `ts` 在本函数里
    // 全程只读（10 个字段访问点，零写入）。调用点 `builder/outbounds.rs` 在每节点循环里。
    let fallback;
    let ts = match server.tailscale_settings.as_deref() {
        Some(ts) => ts,
        None => {
            fallback = crate::user_config::server_config::TailscaleSettings::default();
            &fallback
        }
    };
    let mut ep = Endpoint {
        type_field: "tailscale".into(),
        tag: tag.to_string(),
        domain_resolver: Some(domain_resolver.clone()),
        detour: detour_tag.map(String::from),
        // 线格式占位：按需连接的**策略**由 `builder::outbounds::apply_on_demand` 在 push 前统一注入，
        // 不在各 endpoint 构造器里各读一次 `server.on_demand`（四条腿各读一次 = 四个可遗漏点）。
        on_demand: None,
        extra: serde_json::Map::new(),
        system: None,
        mtu: None,
        address: None,
        private_key: None,
        listen_port: None,
        peers: None,
        udp_timeout: None,
        workers: None,
        auth_key: ts
            .auth_key
            .as_ref()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        state_directory: Some(state_dir.to_string()),
        control_url: ts
            .control_url
            .as_ref()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        hostname: ts
            .hostname
            .as_ref()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        exit_node: None,
        exit_node_allow_lan_access: None,
        accept_routes: None,
        ephemeral: None,
        advertise_routes: None,
        system_interface: None,
        system_interface_name: None,
        name: None,
        advertise_tags: None,
        ssh_server: None,
        relay_server_port: None,
        // 恒填绝对路径，绝不留给内核默认值 —— 默认是相对的 `Taildrop`，按核进程 CWD 解析后
        // 无条件 mkdir。为什么这是硬约束（含 Windows helper 那条 CWD 腿）见
        // [`crate::singbox::Endpoint::taildrop_directory`]。
        // 落在 state_dir 之下而不是与之并列：state_dir 已按节点 id 分好、随节点删除一起清理，
        // 收件目录跟着走即天然隔离；同时它是 state_dir 的**子目录**，peer 送来的文件名不可能
        // 撞上 `tailscaled.state` 这类密钥文件。
        taildrop_directory: Some(
            std::path::Path::new(state_dir)
                .join(TAILDROP_SUBDIR)
                .to_string_lossy()
                .into_owned(),
        ),
    };

    // exit_node 仅承载全隧道时下发。
    if mesh_node_carries_full_tunnel(server) {
        if let Some(en) = &ts.exit_node {
            let en = en.trim();
            if !en.is_empty() {
                ep.exit_node = Some(en.to_string());
                ep.exit_node_allow_lan_access = if ts.exit_node_allow_lan_access == Some(true) {
                    Some(true)
                } else {
                    None
                };
            }
        }
    }
    ep.accept_routes = if ts.accept_routes == Some(true) {
        Some(true)
    } else {
        None
    };
    ep.ephemeral = if ts.ephemeral == Some(true) {
        Some(true)
    } else {
        None
    };
    let adv: Vec<String> = ts
        .advertise_routes
        .iter()
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty())
        .collect();
    if !adv.is_empty() {
        ep.advertise_routes = Some(adv);
    }
    let adv_tags: Vec<String> = ts
        .advertise_tags
        .iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    if !adv_tags.is_empty() {
        ep.advertise_tags = Some(adv_tags);
    }
    // Windows 内核的受管目录拒收开了 SSH 的 Tailscale endpoint（整份配置失败），故不发射。
    ep.ssh_server = if ts.ssh_server == Some(true) && platform != "win32" {
        Some(true)
    } else {
        None
    };
    if let Some(p) = ts.relay_server_port {
        if p > 0 {
            ep.relay_server_port = Some(p);
        }
    }
    // `0` = 内核语义里的「自动选端口」（= 不设）。与 relay_server_port 同一口径：不把等价于默认值的
    // 显式 0 写进配置，免得日后上游改默认时磁盘上躺着一份冻结的旧默认。
    if let Some(p) = ts.listen_port {
        if p > 0 {
            ep.listen_port = Some(p);
        }
    }
    ep
}

#[cfg(test)]
mod tests;
