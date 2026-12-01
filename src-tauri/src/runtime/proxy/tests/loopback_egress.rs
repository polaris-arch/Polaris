//! **α 批：进程内经本机回环入站出网的两道门**（2026-09-25）。
//!
//! # 门一：端口对拍（「status 暴露给消费方的口，在该平台生成的配置里确有监听」）
//!
//! 缺陷形态（A2）：Android 不发射 `mixed-in`，但 `ProxyStatus.mixed_port` 无条件等于配置的端口，
//! 解锁检测 / 出口 IP / 测速回退 / warm RTT 四条腿连向一个没人监听的口 —— 全超时、全程无报错。
//! 本门逐平台（轴从 `Platform::ALL` 派生）走**生产同一组函数**：生成侧 `build_inbounds`、
//! 状态侧 [`exposed_mixed_port`]、凭据侧 [`loopback_auth_for`]、消费侧 [`select_local_http_proxy`]，
//! 断言消费方拿到的每一个口都在生成出来的入站里真有监听，且凭据与该入站要求的**逐字相等**。
//!
//! # 门二：消费方全覆盖（源码级）
//!
//! 「任何经本机回环入站发请求的 Rust 调用点都经过带凭据的构造路径」。取材面 = `src-tauri/src` 与
//! 全部 `crates/*/src` 的**生产**文件，先剥注释与字符串（[`polaris_source_probe::mask_comments_and_strings`]）
//! 再取。两半：
//!
//! 1. **原语登记**：出站代理/回环连接的原语（`Proxy::all|http|https|custom`、`TcpStream::connect*`）
//!    每一处都必须落在登记表里的某个函数内，且登记为「带凭据」的函数体里必须真有挂凭据的那一步。
//!    新增一处原语 ⇒ 未登记 ⇒ 红（逼作者回答「这条腿打不打本机入站、带不带凭据」）。
//! 2. **调用点**：带凭据构造器的每一个生产调用点，凭据实参都不许是字面 `None`（唯一例外登记在
//!    [`NONE_AUTH_ALLOWED`]，附理由）。

#[cfg(target_os = "linux")]
use std::path::{Path, PathBuf};

use polaris_config_engine::builder::inbounds::{build_inbounds, InboundsDeps};
use polaris_config_engine::user_config::proxy_ports::local_proxy_port;
use polaris_helper_proto::Platform;

use super::super::startup::{exposed_mixed_port, loopback_auth_for};
use super::*;

// ══════════════════════════════ 门一：端口对拍 ══════════════════════════════

/// 平台枚举 → 生成侧吃的平台串。穷举 `match`、无通配：加变体编译不过，平台轴因此从单一枚举派生。
fn node_tag(platform: Platform) -> &'static str {
    match platform {
        Platform::Mac => "darwin",
        Platform::Win => "win32",
        Platform::Linux => "linux",
        Platform::Android => "android",
        Platform::Ios => "ios",
        Platform::Other => "freebsd",
    }
}

/// 一个入站在生成产物里的「监听事实」：类型 + 端口 + 它要求的凭据。
fn listener_on(
    inbounds: &[serde_json::Value],
    port: u16,
) -> Option<(String, Option<serde_json::Value>)> {
    inbounds.iter().find_map(|ib| {
        (ib.get("listen_port").and_then(serde_json::Value::as_u64) == Some(u64::from(port))).then(
            || {
                (
                    ib.get("type")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    ib.get("users").cloned(),
                )
            },
        )
    })
}

fn users_json(
    auth: Option<&polaris_config_engine::singbox::InboundUser>,
) -> Option<serde_json::Value> {
    auth.map(|u| serde_json::json!([{ "username": u.username, "password": u.password }]))
}

#[test]
fn every_platform_exposes_only_ports_that_its_generated_inbounds_listen_on() {
    let config: UserConfig = serde_json::from_value(serde_json::json!({
        "proxyMode": "smart", "proxyModeType": "tun", "mixedPort": 17890,
        "selectedServerId": null, "servers": []
    }))
    .expect("最小配置可解析");
    let configured_mixed = local_proxy_port(&config);
    assert_eq!(configured_mixed, 17890, "夹具前提：配置的 mixed 端口");

    let (probe_proxy, update_in, subscription_in) = (31002u16, 31003u16, 31004u16);
    let mut android_like = 0usize;
    let mut desktop_like = 0usize;
    for platform in Platform::ALL.iter().copied() {
        let tag = node_tag(platform);
        assert_eq!(Platform::parse(tag), platform, "平台轴投影写歪了：{tag}");
        // 生产同一个函数产凭据（Android 上是真随机值；桌面 None）。
        let loopback_auth = loopback_auth_for(platform);
        let deps = InboundsDeps {
            probe_direct_port: None,
            probe_proxy_port: Some(probe_proxy),
            update_in_port: Some(update_in),
            subscription_update_in_port: Some(subscription_in),
            loopback_auth: loopback_auth.clone(),
            probe_pool_ports: vec![31005],
            platform: tag.to_owned(),
            own_lan_cidrs: vec![],
            observed_tailnet_addresses: Default::default(),
            log: |_, _| {},
        };
        let inbounds: Vec<serde_json::Value> = build_inbounds(&config, &deps)
            .iter()
            .map(|ib| serde_json::to_value(ib).unwrap())
            .collect();

        // 状态侧：与起核处同一个函数。
        let status_mixed = exposed_mixed_port(platform, configured_mixed);
        if status_mixed != 0 {
            let (kind, users) = listener_on(&inbounds, status_mixed).unwrap_or_else(|| {
                panic!("[{tag}] status.mixed_port={status_mixed} 没有任何入站监听")
            });
            assert_eq!(
                kind, "mixed",
                "[{tag}] mixed_port 上监听的必须是 mixed 入站"
            );
            assert!(users.is_none(), "[{tag}] mixed 入站不带凭据");
        }

        // 消费侧：与 `ProxyRuntime::local_http_proxy` 同一个纯函数。
        let local =
            select_local_http_proxy(status_mixed, deps.probe_proxy_port, loopback_auth.clone())
                .unwrap_or_else(|| {
                    panic!("[{tag}] 有 probe-proxy-in 时消费方必须拿得到一个本机 http 代理口")
                });
        let (kind, users) = listener_on(&inbounds, local.port)
            .unwrap_or_else(|| panic!("[{tag}] 消费方拿到的口 {} 没有任何入站监听", local.port));
        assert!(
            kind == "http" || kind == "mixed",
            "[{tag}] 消费方按 http 代理用它，入站类型却是 {kind}"
        );
        assert_eq!(
            users,
            users_json(local.auth.as_ref()),
            "[{tag}] 消费方带的凭据与入站要求的不一致（多带/少带都是断链）"
        );

        // socks 两口：消费方用 `ProxyRuntime::loopback_auth`（= 同一份 `loopback_auth`）。
        for port in [update_in, subscription_in] {
            let (kind, users) = listener_on(&inbounds, port)
                .unwrap_or_else(|| panic!("[{tag}] status 暴露的 socks 口 {port} 没有入站监听"));
            assert_eq!(kind, "socks", "[{tag}] {port} 应为 socks 入站");
            assert_eq!(
                users,
                users_json(loopback_auth.as_ref()),
                "[{tag}] {port} 凭据不一致"
            );
        }

        if status_mixed == 0 {
            android_like += 1;
        } else {
            desktop_like += 1;
        }
    }
    // 取材面自检：两种形态都真的跑过（缺一条腿，上面对应分支的断言就一次都没执行）。
    assert!(
        android_like >= 2 && desktop_like >= 3,
        "平台轴覆盖不足：无 mixed {android_like} / 有 mixed {desktop_like}"
    );
}

/// Android 凭据：每次调用都是新值、长度 ≥ 128 bit，且 `Debug` 不泄口令。
#[test]
fn android_loopback_credential_is_fresh_strong_and_redacted() {
    let a = loopback_auth_for(Platform::Android).expect("Android 必须产出凭据");
    let b = loopback_auth_for(Platform::Android).expect("Android 必须产出凭据");
    assert_ne!(a.password, b.password, "每次起核必须重新生成");
    assert!(
        a.password.len() >= 32,
        "口令至少 128 bit（32 位 hex），实得 {} 字符",
        a.password.len()
    );
    assert!(
        a.password.chars().all(|c| c.is_ascii_hexdigit()),
        "口令应为 hex"
    );
    let dbg = format!("{a:?}");
    assert!(!dbg.contains(&a.password), "Debug 泄露口令：{dbg}");
    for desktop in [Platform::Mac, Platform::Win, Platform::Linux] {
        assert!(
            loopback_auth_for(desktop).is_none(),
            "{desktop:?} 不该生成凭据（桌面零认证不变）"
        );
    }
}

/// `ProxyRuntime::local_http_proxy` 经快照取址：Android 形态（mixed=0）走 probe-proxy-in 并带凭据；
/// 桌面形态走 mixed、不带凭据；核未运行 → None。
#[test]
fn runtime_local_http_proxy_follows_the_running_snapshot() {
    let (rt, _dir) = test_runtime();
    let auth = polaris_config_engine::singbox::InboundUser {
        username: "polaris".into(),
        password: "00112233445566778899aabbccddeeff".into(),
    };
    *rt.switch_snapshot.write().unwrap() = Some(super::super::hot_switch::SwitchSnapshot {
        mesh_mode_ready: false,
        dashboard_mode_selector: false,
        probe_proxy_port: Some(31002),
        loopback_auth: Some(auth.clone()),
        ..Default::default()
    });
    assert_eq!(
        rt.local_http_proxy(),
        None,
        "核未运行 → 没有可用的本机代理口"
    );

    // Android 形态：status.mixed_port = 0。
    mark_running(&rt);
    rt.status.write().unwrap().mixed_port = 0;
    assert_eq!(
        rt.local_http_proxy(),
        Some(LocalHttpProxy {
            port: 31002,
            auth: Some(auth.clone()),
            inbound: LocalInbound::ProbeProxy,
        })
    );
    assert_eq!(rt.loopback_auth(), Some(auth));

    // 桌面形态：mixed 在 → 用 mixed、不带凭据（mixed 入站零认证）。
    rt.status.write().unwrap().mixed_port = 7890;
    assert_eq!(
        rt.local_http_proxy(),
        Some(LocalHttpProxy {
            port: 7890,
            auth: None,
            inbound: LocalInbound::Mixed,
        })
    );
}

// ══════════════════════════════ 门二：消费方全覆盖 ══════════════════════════════

/// 出站代理 / 回环连接原语（剥注释与字符串之后的代码面上取）。
#[cfg(target_os = "linux")]
const PRIMITIVES: &[&str] = &[
    "Proxy::all(",
    "Proxy::http(",
    "Proxy::https(",
    "Proxy::custom(",
    "TcpStream::connect(",
    "TcpStream::connect_timeout(",
];

/// 原语登记表：(仓库相对路径, 所在函数名, 该函数若是「带凭据」构造路径则给出函数体里必须出现的
/// 挂凭据标记；`None` = 不打本机代理入站，理由写第四列)。
#[cfg(target_os = "linux")]
const PRIMITIVE_REGISTRY: &[(&str, &str, Option<&str>, &str)] = &[
    (
        "src-tauri/src/native_verification/proxy_carrier.rs",
        "real_core_hot_switch_failure_waits_for_explicit_restart_confirmation",
        None,
        "Exact management API refusal probe: connects only to the retained runtime's API port, sends no proxy request; private purpose is checked separately",
    ),
    (
        "src-tauri/src/runtime/http.rs",
        "loopback_proxy",
        Some("basic_auth("),
        "构造经本机 HTTP/SOCKS 入站的代理，包括固定地址的更新会话",
    ),
    (
        "crates/unlock-transport/src/lib.rs",
        "via_local_proxy",
        Some("basic_auth("),
        "解锁检测 wreq client 经本机 http 入站",
    ),
    (
        "src-tauri/src/runtime/speedtest_tunnel.rs",
        "open_tunnel_with_tls_config",
        Some("connect_request(auth, probe)"),
        "测速 CONNECT 隧道（probe-in-k / probe-proxy-in / mixed / 临时核入站）",
    ),
    (
        "src-tauri/src/runtime/proxy/auto_switch.rs",
        "probe_through_proxy",
        Some("connectivity_probe_request(target_url, auth)"),
        "自动换节点连通性探针（probe-proxy-in）",
    ),
    (
        "src-tauri/src/runtime/speedtest.rs",
        "production",
        None,
        "临时核就绪探测：只 TCP 建连不发任何请求，不经代理出网",
    ),
    (
        "src-tauri/src/runtime/proxy/startup.rs",
        "wait_ready",
        None,
        "管理 API 端口就绪探测（gRPC 管理口，不是代理入站，自带 secret）",
    ),
    (
        "src-tauri/src/runtime/proxy/startup.rs",
        "start_inner",
        None,
        "起核前 Bootstrap DoH 端点 TCP 握手探测：直连 IP 字面量，不经本机代理入站、不发任何请求",
    ),
    (
        "crates/singbox-grpc/src/h2c.rs",
        "connect_h2c",
        None,
        "管理 API gRPC 传输的生产拨号器（带 secret 的管理口，不是代理入站）",
    ),
    (
        "crates/singbox-grpc/src/h2c.rs",
        "connect_captured",
        None,
        "直连已验证 Core 管理口的单 carrier 拨号器；不是代理入站，Bearer 由原管理 client 持有；已捕获后禁止重拨",
    ),
];

// These four sites really DO use the desktop mixed proxy ingress. They are
// not control probes and must never borrow the None/control classification.
#[cfg(target_os = "linux")]
const NATIVE_OWNER: &str = "src-tauri/src/native_verification/proxy_carrier.rs";
#[cfg(target_os = "linux")]
const PRIVATE_NATIVE_PROXY_FUNCTIONS: &[(&str, &str)] = &[
    (
        "src-tauri/src/native_verification/hot_switch.rs",
        "drive_traffic_through_proxy",
    ),
    (NATIVE_OWNER, "controlled_http_request"),
    (NATIVE_OWNER, "real_core_full_lifecycle"),
    (NATIVE_OWNER, "real_core_aggregate_relay_emits_real_frames"),
];

// Rust Reference lex.whitespace: exactly Pattern_White_Space token separators.
#[cfg(target_os = "linux")]
fn rust_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\u{0009}'
            ..='\u{000d}' | ' ' | '\u{0085}' | '\u{200e}' | '\u{200f}' | '\u{2028}' | '\u{2029}'
    )
}
#[cfg(target_os = "linux")]
fn rust_ident_character(ch: char) -> bool {
    !rust_whitespace(ch) && (!ch.is_ascii() || rust_ident_continue(ch as u8))
}
// Conservative Rust identifier bytes, including every UTF8 continuation byte.
// This deliberately does not pretend to validate the Unicode XID tables.
#[cfg(target_os = "linux")]
fn rust_ident_start(byte: u8) -> bool {
    byte == b'_' || byte.is_ascii_alphabetic() || byte >= 0x80
}
#[cfg(target_os = "linux")]
fn rust_ident_continue(byte: u8) -> bool {
    byte.is_ascii_digit() || rust_ident_start(byte)
}
#[cfg(target_os = "linux")]
fn rust_ident_boundary(code: &str, at: usize) -> bool {
    code[..at]
        .chars()
        .next_back()
        .is_none_or(|ch| !rust_ident_character(ch))
}
// Methods/qualified calls are eligible here. A raw identifier denotes the same
// callee, but a Unicode-prefixed different identifier must not donate its suffix.
#[cfg(target_os = "linux")]
fn rust_callee_start(code: &str, at: usize) -> Option<usize> {
    if at >= 2 && &code.as_bytes()[at - 2..at] == b"r#" {
        let start = at - 2;
        return rust_ident_boundary(code, start).then_some(start);
    }
    (rust_ident_boundary(code, at) && (at == 0 || code.as_bytes()[at - 1] != b'#')).then_some(at)
}
#[cfg(target_os = "linux")]
fn rust_fn_definition_name(code: &str, at: usize) -> bool {
    let before = code[..at].trim_end_matches(rust_whitespace);
    let Some(keyword) = before.len().checked_sub(2) else {
        return false;
    };
    before.ends_with("fn")
        && before.len() < at
        && rust_ident_boundary(code, keyword)
        && (keyword == 0 || code.as_bytes()[keyword - 1] != b'#')
}
#[cfg(target_os = "linux")]
fn credentialed_call_start(code: &str, at: usize) -> Option<usize> {
    let start = rust_callee_start(code, at)?;
    (!rust_fn_definition_name(code, start)).then_some(start)
}
// Borrowed slice coordinates are never reconstructed from copied text. Root
// and witness must resolve to the same nonempty actual named owner; unsupported
// or ambiguous ownership cannot stand in for the implicit brace-body root.
#[cfg(target_os = "linux")]
fn named_body_offset(source: &str, body: &str) -> Option<usize> {
    let start = (body.as_ptr() as usize).checked_sub(source.as_ptr() as usize)?;
    let end = start.checked_add(body.len())?;
    (end <= source.len() && body.starts_with('{') && body.ends_with('}')).then_some(start)
}
#[cfg(target_os = "linux")]
fn named_body_witness(source: &str, body: &str, at: usize) -> bool {
    let Some(start) = named_body_offset(source, body) else {
        return false;
    };
    if at >= body.len() {
        return false;
    }
    let bare = polaris_source_probe::mask_comments_and_strings(source);
    let functions = rust_function_spans(&bare);
    let owner = enclosing_fn_with_spans(&bare, start + 1, &functions);
    !owner.is_empty() && enclosing_fn_with_spans(&bare, start + at, &functions) == owner
}
// Registry credential witnesses are complete callee names in the actual body,
// with method/path separators preserved and inert replay masked out.
#[cfg(target_os = "linux")]
fn credential_marker_in_body(source: &str, body: &str, marker: &str) -> bool {
    let code = polaris_source_probe::mask_comments_and_strings(body);
    code.match_indices(marker).any(|(at, _)| {
        credentialed_call_start(&code, at).is_some() && named_body_witness(source, body, at)
    })
}

/// 带凭据构造器（名字, 凭据实参下标）。
#[cfg(target_os = "linux")]
const CREDENTIALED_CALLEES: &[(&str, usize)] = &[
    ("via_local_proxy", 1),
    ("via_local_socks_proxy", 1),
    ("with_local_proxy_url", 2),
    ("loopback_proxy", 2),
    ("build_socks_pinned_client", 3),
    ("measure_via_local_proxy", 1),
    ("measure_inbound", 3),
    ("measure_slot", 3),
    ("open_tunnel", 1),
    ("open_tunnel_with_tls_config", 1),
    ("probe_through_proxy", 1),
    ("probe_proxy_connectivity", 1),
];

/// 允许凭据实参为字面 `None` 的生产调用点：(路径, 折叠空白后的调用原文, 理由)。
#[cfg(target_os = "linux")]
const NONE_AUTH_ALLOWED: &[(&str, &str, &str)] = &[(
    "src-tauri/src/commands/speedtest.rs",
    "measure_via_local_proxy(port, None, &url, ConnectProbe::Foreground, &|_| {})",
    "桌面临时核的专用回环探针入站无需认证。Android 临时核调用携带本轮凭据，iOS 无临时核。",
)];

#[cfg(target_os = "linux")]
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri 在仓库根下")
        .to_path_buf()
}

/// 取材面：`src-tauri/src` + 每个 `crates/*/src` 的生产文件，(仓库相对路径, 净化后全文)。
#[cfg(target_os = "linux")]
fn production_surface() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (rel, src) in crate::test_support::module_files("") {
        out.push((
            format!("src-tauri/src/{rel}"),
            polaris_source_probe::mask_comments_and_strings(&src),
        ));
    }
    let crates = repo_root().join("crates");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&crates)
        .expect("读 crates/")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("src").is_dir())
        .collect();
    dirs.sort();
    for dir in dirs {
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        for (rel, src) in polaris_source_probe::module_files_in(&dir, "") {
            out.push((
                format!("crates/{name}/src/{rel}"),
                polaris_source_probe::mask_comments_and_strings(&src),
            ));
        }
    }
    out
}

// Locate one named function in the existing masked source. Parentheses,
// brackets and const-generic braces are skipped with the existing delimiter;
// an item semicolon or closed containing item cannot donate a later body.
#[cfg(target_os = "linux")]
fn rust_named_header(code: &str, at: usize) -> Option<(&str, usize)> {
    let bytes = code.as_bytes();
    if !code[at..].starts_with("fn")
        || !rust_ident_boundary(code, at)
        || (at > 0 && bytes[at - 1] == b'#')
    {
        return None;
    }
    let mut cursor = at + 2;
    let gap = code[cursor..].chars().next()?;
    if !rust_whitespace(gap) {
        return None;
    }
    while code[cursor..].chars().next().is_some_and(rust_whitespace) {
        cursor += code[cursor..].chars().next()?.len_utf8();
    }
    if code[cursor..].starts_with("r#") {
        cursor += 2;
    }
    let name_start = cursor;
    if !rust_ident_start(*bytes.get(cursor)?) || rust_whitespace(code[cursor..].chars().next()?) {
        return None;
    }
    while let Some(ch) = code[cursor..].chars().next() {
        if !rust_ident_character(ch) {
            break;
        }
        cursor += ch.len_utf8();
    }
    Some((&code[name_start..cursor], cursor))
}
// A function-shaped token inside macro arguments/templates is not evidence of
// an actual declaration. Do not attempt expansion or lend its outer authority.
#[cfg(target_os = "linux")]
fn rust_in_macro_body(code: &str, at: usize) -> bool {
    let mut delimiters = Vec::new();
    for (offset, byte) in code.as_bytes()[..at].iter().enumerate() {
        match byte {
            b'(' | b'[' | b'{' => delimiters.push(offset),
            b')' | b']' | b'}' => {
                delimiters.pop();
            }
            _ => {}
        }
    }
    delimiters.into_iter().any(|open| {
        let before = code[..open].trim_end_matches(rust_whitespace);
        if before.ends_with('!') {
            return true;
        }
        let mut end = before.len();
        while end > 0 && rust_ident_continue(before.as_bytes()[end - 1]) {
            end -= 1;
        }
        before[..end]
            .trim_end_matches(rust_whitespace)
            .ends_with("macro_rules!")
    })
}
#[cfg(target_os = "linux")]
fn rust_named_declaration(
    code: &str,
    at: usize,
) -> Option<(&str, usize, Option<std::ops::Range<usize>>, usize)> {
    let (name, mut cursor) = rust_named_header(code, at)?;
    if rust_in_macro_body(code, at) {
        return None;
    }
    let bytes = code.as_bytes();
    let mut angles = 0usize;
    let parameters;
    loop {
        let ch = code.get(cursor..)?.chars().next()?;
        if rust_whitespace(ch) {
            cursor += ch.len_utf8();
            continue;
        }
        let byte = *bytes.get(cursor)?;
        match byte {
            b'<' => angles += 1,
            b'>' if cursor == 0 || bytes[cursor - 1] != b'-' => {
                angles = angles.checked_sub(1)?;
            }
            b'(' if angles == 0 => {
                parameters = cursor;
                break;
            }
            b'(' | b'[' | b'{' if angles > 0 => {
                cursor = call_args(code, cursor)?.1 + 1;
                continue;
            }
            _ if angles == 0 => return None,
            _ => {}
        }
        cursor += ch.len_utf8();
    }
    cursor = call_args(code, parameters)?.1 + 1;
    let tail = code[cursor..].trim_start_matches(rust_whitespace);
    if !tail.starts_with('{')
        && !tail.starts_with(';')
        && !tail.starts_with("->")
        && !(tail.starts_with("where")
            && tail.as_bytes().get(5).is_none_or(|b| {
                !rust_ident_continue(*b) || tail[5..].chars().next().is_some_and(rust_whitespace)
            }))
    {
        return None;
    }
    angles = 0;
    loop {
        let ch = code.get(cursor..)?.chars().next()?;
        if rust_whitespace(ch) {
            cursor += ch.len_utf8();
            continue;
        }
        match *bytes.get(cursor)? {
            b'(' | b'[' => {
                cursor = call_args(code, cursor)?.1 + 1;
                continue;
            }
            b'<' => angles += 1,
            b'>' if cursor == 0 || bytes[cursor - 1] != b'-' => {
                angles = angles.saturating_sub(1);
            }
            b'{' if angles > 0 => {
                cursor = call_args(code, cursor)?.1 + 1;
                continue;
            }
            b'{' => {
                let end = call_args(code, cursor)?.1 + 1;
                return Some((name, parameters, Some(cursor..end), end));
            }
            b';' if angles == 0 => return Some((name, parameters, None, cursor + 1)),
            b'}' if angles == 0 => return None,
            _ => {}
        }
        cursor += ch.len_utf8();
    }
}
#[cfg(target_os = "linux")]
fn rust_named_function(code: &str, at: usize) -> Option<(&str, usize, std::ops::Range<usize>)> {
    let (name, parameters, body, _) = rust_named_declaration(code, at)?;
    Some((name, parameters, body?))
}
#[cfg(target_os = "linux")]
fn rust_function_spans(code: &str) -> Vec<(usize, &str, std::ops::Range<usize>)> {
    code.match_indices("fn")
        .filter_map(|(at, _)| {
            let (name, _, body) = rust_named_function(code, at)?;
            Some((at, name, body))
        })
        .collect()
}
/// Actual containment, never the nearest previous sibling. Closures within a
/// real function retain its owner. A nested named fn gets a distinct identity;
/// associated functions retain their own name, not the preceding impl method.
#[cfg(target_os = "linux")]
fn enclosing_fn_with_spans(
    code: &str,
    pos: usize,
    functions: &[(usize, &str, std::ops::Range<usize>)],
) -> String {
    let mut owners: Vec<_> = functions
        .iter()
        .filter(|(_, _, body)| body.start < pos && pos < body.end - 1)
        .collect();
    owners.sort_by_key(|(_, _, body)| std::cmp::Reverse(body.end - body.start));
    if owners.is_empty() {
        return String::new();
    }
    // Unsupported named syntax within a containing body must not silently
    // disappear and reopen its known ancestor. A recognized bodyless signature
    // is distinct from an unsupported declaration and never lends a body.
    let innermost = owners.last().unwrap();
    let name = innermost.1;
    let mut same_name = 0usize;
    for (at, _) in code.match_indices("fn") {
        let Some((candidate, _)) = rust_named_header(code, at) else {
            continue;
        };
        same_name += usize::from(candidate == name);
        if at < pos {
            let declaration = functions
                .iter()
                .find(|(start, _, _)| *start == at)
                .map(|(_, name, body)| (*name, 0, Some(body.clone()), body.end))
                .or_else(|| rust_named_declaration(code, at));
            match declaration {
                Some((_, _, Some(body), _)) if pos <= body.start => return String::new(),
                Some((_, _, None, end)) if pos < end => return String::new(),
                None => {
                    let open_ancestor = at < innermost.0
                        && code.as_bytes()[at..innermost.0]
                            .iter()
                            .fold(0isize, |depth, byte| {
                                depth
                                    + match byte {
                                        b'{' => 1,
                                        b'}' => -1,
                                        _ => 0,
                                    }
                            })
                            > 0;
                    if innermost.2.start < at || open_ancestor {
                        return String::new();
                    }
                }
                _ => {}
            }
        }
    }
    if same_name != 1 {
        return String::new();
    }
    owners
        .iter()
        .map(|(_, name, _)| *name)
        .collect::<Vec<_>>()
        .join("::")
}
#[cfg(target_os = "linux")]
fn enclosing_fn(code: &str, pos: usize) -> String {
    let functions = rust_function_spans(code);
    enclosing_fn_with_spans(code, pos, &functions)
}
/// Unique actual named body; signature expressions cannot lend credential markers.
#[cfg(target_os = "linux")]
fn fn_body<'a>(code: &'a str, name: &str) -> Option<&'a str> {
    let declarations: Vec<_> = code
        .match_indices("fn")
        .filter_map(|(at, _)| {
            let (actual, _) = rust_named_header(code, at)?;
            (actual == name).then_some(at)
        })
        .collect();
    if declarations.len() != 1 {
        return None;
    }
    let at = declarations[0];
    let (_, _, body) = rust_named_function(code, at)?;
    Some(&code[body])
}

/// 从 `(` 起取配平的实参表，按顶层逗号切开。
#[cfg(target_os = "linux")]
fn call_args(code: &str, open_paren: usize) -> Option<(Vec<String>, usize)> {
    let mut depth = 0i32;
    let mut args = Vec::new();
    let mut cur = String::new();
    for (i, ch) in code[open_paren..].char_indices() {
        match ch {
            '(' | '[' | '{' => {
                depth += 1;
                if depth > 1 {
                    cur.push(ch);
                }
            }
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    if !cur.trim().is_empty() {
                        args.push(cur.trim().to_string());
                    }
                    return Some((args, open_paren + i));
                }
                cur.push(ch);
            }
            ',' if depth == 1 => {
                args.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn squash(s: &str) -> String {
    s.split(rust_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(target_os = "linux")]
#[test]
fn every_loopback_egress_primitive_is_registered_and_credentialed() {
    let surface = production_surface();
    // 切点自检 ①：取材面不是空的，且真含那两个已知文件。
    assert!(
        surface.len() > 100,
        "取材面塌了：只有 {} 个文件",
        surface.len()
    );
    for must in [
        "src-tauri/src/runtime/http.rs",
        "crates/unlock-transport/src/lib.rs",
    ] {
        assert!(surface.iter().any(|(p, _)| p == must), "取材面缺 {must}");
    }

    let mut found: Vec<(String, String)> = Vec::new();
    let mut unregistered = Vec::new();
    for (path, code) in &surface {
        for prim in PRIMITIVES {
            let mut from = 0;
            while let Some(off) = code[from..].find(prim) {
                let at = from + off;
                from = at + prim.len();
                // `TcpStream::connect(` 是 `TcpStream::connect_timeout(` 的前缀吗？不是（括号在前）。
                let func = enclosing_fn(code, at);
                if PRIMITIVE_REGISTRY
                    .iter()
                    .any(|(p, f, _, _)| p == path && *f == func)
                    || PRIVATE_NATIVE_PROXY_FUNCTIONS.contains(&(path.as_str(), func.as_str()))
                {
                    found.push((path.clone(), func));
                } else {
                    let line = code[..at].lines().count();
                    unregistered.push(format!("{path}:{line} 在 fn {func} 内用了 `{prim}`"));
                }
            }
        }
    }
    assert!(
        unregistered.is_empty(),
        "发现未登记的出站代理/回环连接原语 —— 回答它打不打本机代理入站、带不带凭据后登记进 \
         PRIMITIVE_REGISTRY：\n{}",
        unregistered.join("\n")
    );
    // 防腐烂：每条登记都真的还在（改名/删除后登记必须跟着改）。
    for (path, func, marker, why) in PRIMITIVE_REGISTRY {
        assert!(
            found.iter().any(|(p, f)| p == path && f == func),
            "登记条目已腐烂：{path} fn {func}（{why}）里找不到任何原语"
        );
        if let Some(marker) = marker {
            let code = &surface.iter().find(|(p, _)| p == path).unwrap().1;
            let body =
                fn_body(code, func).unwrap_or_else(|| panic!("{path} 里找不到 fn {func} 的函数体"));
            assert!(
                credential_marker_in_body(code, body, marker),
                "{path} fn {func} 是带凭据构造路径，但函数体里没有挂凭据的 `{marker}`（{why}）"
            );
        }
    }
    for (owner, function) in PRIVATE_NATIVE_PROXY_FUNCTIONS {
        assert!(
            found
                .iter()
                .any(|(path, name)| path == owner && name == function),
            "private native proxy registration must still be present: {function}"
        );
    }
    // 两个「间接」凭据步骤本身也要在：CONNECT 报文与共用的头生成器。
    let tunnel = &surface
        .iter()
        .find(|(p, _)| p == "src-tauri/src/runtime/speedtest_tunnel.rs")
        .unwrap()
        .1;
    assert!(
        fn_body(tunnel, "connect_request").is_some_and(|b| credential_marker_in_body(
            tunnel,
            b,
            "proxy_authorization_line(auth)"
        )),
        "connect_request 必须把凭据写进 CONNECT"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn no_production_call_site_passes_a_literal_none_credential() {
    let surface = production_surface();
    let mut calls = 0usize;
    let mut allowed_hits = vec![0usize; NONE_AUTH_ALLOWED.len()];
    let mut violations = Vec::new();
    for (path, code) in &surface {
        for (callee, auth_idx) in CREDENTIALED_CALLEES {
            let needle = format!("{callee}(");
            let mut from = 0;
            while let Some(off) = code[from..].find(&needle) {
                let at = from + off;
                from = at + needle.len();
                let Some(call_start) = credentialed_call_start(code, at) else {
                    continue; // Includes Unicode/combining prefixes, not : or . qualifiers.
                };
                let Some((args, close)) = call_args(code, at + callee.len()) else {
                    continue;
                };
                calls += 1;
                let auth = args.get(*auth_idx).map(|a| squash(a)).unwrap_or_default();
                assert!(
                    !auth.is_empty(),
                    "{path}: `{callee}` 调用缺凭据实参（实参表 {args:?}）—— 切点写歪了"
                );
                if auth == "None" {
                    let text = squash(&code[call_start..=close]);
                    match NONE_AUTH_ALLOWED
                        .iter()
                        .position(|(p, t, _)| p == path && *t == text)
                    {
                        Some(i) => allowed_hits[i] += 1,
                        None => violations.push(format!("{path}: {text}")),
                    }
                }
            }
        }
    }
    // 切点自检：生产调用点至少这么多（ipinfo / unlock×2 / subscription / icon / 测速 ×5 / 自动换节点 ×2 …）。
    assert!(
        calls >= 12,
        "只扫到 {calls} 个带凭据构造器调用点 —— 取材面或切点塌了"
    );
    assert!(
        violations.is_empty(),
        "以下生产调用点把凭据写死成 `None`（Android 上必然 407 / socks 认证失败）：\n{}",
        violations.join("\n")
    );
    for (i, (path, text, why)) in NONE_AUTH_ALLOWED.iter().enumerate() {
        assert_eq!(
            allowed_hits[i], 1,
            "豁免条目已腐烂或重复：{path} `{text}`（{why}）"
        );
    }
}

/// 自动换节点探针报文：带凭据 ⇒ 有 `Proxy-Authorization`（Android 上漏发 ⇒ 407 ⇒ 每拍「不通」⇒
/// 自动换走一个好节点）；不带 ⇒ 与改动前逐字节相同。牙：删掉报文里的 `{proxy_auth}` → 正面断言转红。
#[cfg(target_os = "linux")]
#[test]
fn connectivity_probe_request_presents_the_loopback_credential() {
    let user = polaris_config_engine::singbox::InboundUser {
        username: "polaris".into(),
        password: "00112233445566778899aabbccddeeff".into(),
    };
    let url = "http://cp.cloudflare.com/generate_204";
    let with = super::super::auto_switch::connectivity_probe_request(url, Some(&user))
        .expect("http 目标可构造");
    let expected_auth = format!(
        "Proxy-Authorization: Basic {}\r\n",
        crate::runtime::mesh::base64_encode(b"polaris:00112233445566778899aabbccddeeff")
    );
    assert!(
        with.contains(&expected_auth),
        "带凭据报文缺 Proxy-Authorization：{with:?}"
    );
    let without = super::super::auto_switch::connectivity_probe_request(url, None).unwrap();
    assert_eq!(
        without,
        "GET http://cp.cloudflare.com/generate_204 HTTP/1.1\r\nHost: cp.cloudflare.com\r\nProxy-Connection: close\r\nConnection: close\r\n\r\n"
    );
    assert_eq!(
        super::super::auto_switch::connectivity_probe_request("https://x/y", None),
        None,
        "非 http:// 目标取不到 Host → None"
    );
}
