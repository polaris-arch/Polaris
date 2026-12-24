//! 配置序列化、落盘清洗与原生节点编辑器必须使用同一套协议名。
//!
//! OpenVPN 客户端曾因 serde 名与落盘白名单不一致而被静默丢弃。
//! 遍历生产侧 ALL_PROTOCOLS，并读取原生节点编辑器实际加载的字段文件。

use polaris_config_engine::user_config::server_config::Protocol;
use polaris_store::validate::ALLOWED_PROTOCOLS;

const ALL_PROTOCOLS: &[Protocol] =
    &polaris_config_engine::user_config::server_config::ALL_PROTOCOLS;

fn repo_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("crates/store 之上应有仓根")
        .to_path_buf()
}

/// 协议的 serde 名（= 落盘 JSON 里那个字符串）。
fn wire(p: Protocol) -> String {
    match serde_json::to_value(p).expect("Protocol 可序列化") {
        serde_json::Value::String(s) => s,
        other => panic!("Protocol 序列化成了非字符串：{other:?}"),
    }
}

/// 🔴 serde 名必须能原样读回来，且全小写。
///
/// 小写这条不是洁癖：sanitize 用 `to_ascii_lowercase()` 之后再比 `ALLOWED_PROTOCOLS`，
/// 一个带大写的 serde 名会**永远匹配不上**，症状同样是「节点静默消失」。
#[test]
fn every_protocol_round_trips_through_its_wire_name() {
    for &p in ALL_PROTOCOLS {
        let w = wire(p);
        assert_eq!(
            w,
            w.to_ascii_lowercase(),
            "{p:?} 的 serde 名 `{w}` 含大写 —— sanitize 小写比对后必然匹配不上"
        );
        let back: Protocol = serde_json::from_str(&format!("\"{w}\""))
            .unwrap_or_else(|e| panic!("{p:?} 的 serde 名 `{w}` 读不回来：{e}"));
        assert_eq!(back, p, "{p:?} ⇄ `{w}` 往返不闭合");
    }
}

/// 🔴 落盘白名单与 serde 名双向一致。
///
/// 正向漏 → 导入侧产出的节点被 sanitize 静默丢掉；
/// 反向多 → 白名单里躺着一条谁也产不出的死条目（放行一个不存在的协议名）。
#[test]
fn allowed_protocols_matches_serde_names_both_ways() {
    let mut dupes = ALLOWED_PROTOCOLS.to_vec();
    dupes.sort_unstable();
    let before = dupes.len();
    dupes.dedup();
    assert_eq!(before, dupes.len(), "ALLOWED_PROTOCOLS 里有重复条目");

    for &p in ALL_PROTOCOLS {
        let w = wire(p);
        assert!(
            ALLOWED_PROTOCOLS.contains(&w.as_str()),
            "{p:?} 的 serde 名 `{w}` 不在 ALLOWED_PROTOCOLS 里 —— \
             该协议的节点会在 sanitize 那条 `continue` 上**静默消失**"
        );
    }
    for entry in ALLOWED_PROTOCOLS {
        assert!(
            serde_json::from_str::<Protocol>(&format!("\"{entry}\"")).is_ok(),
            "ALLOWED_PROTOCOLS 里的 `{entry}` 反序列化不成任何 Protocol —— \
             死条目：它放行的字符串，配置层根本读不了"
        );
    }
}

/// 原生编辑器的表单 ID 必须是已知的落盘协议名。组网节点走各自的专用流程。
#[test]
fn native_node_schema_matches_saved_protocol_names() {
    let path = repo_root().join("app/src/slint_host/node_editor/fields.json");
    let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let schema: Vec<serde_json::Value> =
        serde_json::from_slice(&data).expect("原生节点编辑器的协议表必须是 JSON 数组");
    let mut actual: Vec<_> = schema
        .iter()
        .map(|entry| entry["id"].as_str().expect("原生协议表不能缺少 ID"))
        .collect();
    actual.sort_unstable();

    let mut expected: Vec<_> = ALL_PROTOCOLS
        .iter()
        .copied()
        .filter(|p| !matches!(p, Protocol::Wireguard | Protocol::Tailscale))
        .map(wire)
        .collect();
    expected.sort_unstable();
    assert_eq!(
        actual, expected,
        "原生节点编辑器的协议 ID 必须恰好覆盖可用表单，且不得重复"
    );
}

/// 每个协议归入三档之一，两个判据谓词与该档**逐条对拍**。
///
/// # 为什么需要这道门
///
/// `is_mesh_protocol` 从前叫 `is_endpoint_protocol`：**名字说的是「落 sing-box `endpoints[]`」，
/// 成员集给的却是「组网」**。两者在 openconnect / openvpn-client 上不重合，而消费点是按名字挑
/// 谓词的，于是同一个根因下三处各错各的 —— 临时测速核把它们塞进 `outbounds[]`（整核 FATAL）、
/// detour 指向它们不被丢弃（悬空 tag）、承流播种漏掉它们（该重启时不重启）。
///
/// 拆成两个谓词只治了已知的三处。**加新协议时没有任何东西提醒作者它属哪档**，缝会重新长出来。
/// 故此处穷尽 `match`：新增变体不归档就编译不过。两档的归属都不是自由填空，各有外部验证：
///  - `EndpointLeg` ⇒ 塞进 `outbounds[]` 内核报 `unknown outbound type`
///    （`config-engine/tests/kernel_accepts_outbounds.rs` 的真核门验这条）；
///  - `Mesh` ⇒ `endpoint_forced_route_cidrs` 里有该协议的网段来源分支（下一条门验这条）。
#[test]
fn every_protocol_is_filed_under_exactly_one_routing_class() {
    use polaris_config_engine::user_config::server_config::{is_mesh_protocol, lands_in_endpoints};

    #[derive(Debug, Clone, Copy)]
    enum Class {
        /// 组网：配置期可声明可达网段，且落 `endpoints[]`。
        Mesh,
        /// 仅 endpoint 腿：落 `endpoints[]`，但网段由服务端运行期 push、配置期不可知。
        EndpointLeg,
        /// 普通出站：落 `outbounds[]`。
        Outbound,
    }
    use Protocol::*;

    for &p in ALL_PROTOCOLS {
        let class = match p {
            Wireguard | Tailscale => Class::Mesh,
            Openconnect | OpenvpnClient | MasqueClient | Ikev2Client => Class::EndpointLeg,
            Vless | Vmess | Trojan | Shadowsocks | Hysteria2 | Tuic | Socks | Http | Anytls
            | Naive | Snell | Ssh | Hysteria | Tor | Tailcat | Custom => Class::Outbound,
        };
        let want = match class {
            Class::Mesh => (true, true),
            Class::EndpointLeg => (false, true),
            Class::Outbound => (false, false),
        };
        assert_eq!(
            (is_mesh_protocol(p), lands_in_endpoints(p)),
            want,
            "{p:?} 归档 {class:?}，但 (is_mesh_protocol, lands_in_endpoints) 给的组合对不上"
        );
    }
}

/// 上一条门里 `Mesh` 那一档的外部判据：网段必须来自配置或发现，不凭协议名补默认广段。
///
/// 判据取 `endpoint_forced_route_cidrs` 的实际产出而不是读它的源码分支 —— 后者是复刻，会漂移。
/// 反向也钉：普通出站协议即使填了 `meshRoutes` 也不该产出网段（那个字段只对 endpoint 腿有意义）。
#[test]
fn mesh_protocols_actually_have_a_cidr_source() {
    use polaris_config_engine::builder::endpoint_routes::{
        endpoint_forced_route_cidrs, ObservedTailnetAddresses,
    };

    // 组网能力不等于冷启动已经知道地址：只认配置 CIDR 或实际发现的 host。
    // 未配置、未发现的 TS 等待发现，不凭协议名接管官方广段。
    let no_observation = ObservedTailnetAddresses::new();
    use polaris_config_engine::user_config::server_config::{
        is_mesh_protocol, ServerConfig, TailscaleSettings, WireGuardSettings,
    };

    // WireGuard 的段来自 allowedIPs。
    let wg = ServerConfig {
        id: "wg".into(),
        protocol: Protocol::Wireguard,
        wireguard_settings: Some(Box::new(WireGuardSettings {
            allowed_ips: vec!["10.0.0.0/24".into()],
            ..Default::default()
        })),
        ..Default::default()
    };
    assert!(is_mesh_protocol(Protocol::Wireguard));
    assert_eq!(
        endpoint_forced_route_cidrs(&wg, &no_observation),
        vec!["10.0.0.0/24".to_string()]
    );

    let ts = ServerConfig {
        id: "ts".into(),
        protocol: Protocol::Tailscale,
        ..Default::default()
    };
    assert!(is_mesh_protocol(Protocol::Tailscale));
    assert!(endpoint_forced_route_cidrs(&ts, &no_observation).is_empty());

    // 显式声明可在冷启动使用；全隧道意图仍不能混进具体段。
    let configured = ServerConfig {
        tailscale_settings: Some(Box::new(TailscaleSettings {
            routes: vec!["192.0.2.0/24".into(), "0.0.0.0/0".into(), "::/0".into()],
            ..Default::default()
        })),
        ..ts.clone()
    };
    assert_eq!(
        endpoint_forced_route_cidrs(&configured, &no_observation),
        vec!["192.0.2.0/24".to_string()]
    );

    // 发现只给实际 host 和既有 MagicDNS 窄地址，不扩成整个 CGNAT/ULA 网段。
    let observed = ObservedTailnetAddresses::from([(
        ts.id.clone(),
        vec!["100.86.1.2".into(), "fd7a:115c:a1e0::2".into()],
    )]);
    let mut actual = endpoint_forced_route_cidrs(&ts, &observed);
    actual.sort();
    let mut expected = vec![
        "100.86.1.2/32".to_string(),
        "fd7a:115c:a1e0::2/128".to_string(),
        "100.100.100.100/32".to_string(),
        "fd7a:115c:a1e0::53/128".to_string(),
    ];
    expected.sort();
    assert_eq!(actual, expected);
    let mut configured_and_observed = endpoint_forced_route_cidrs(&configured, &observed);
    configured_and_observed.sort();
    expected.push("192.0.2.0/24".to_string());
    expected.sort();
    assert_eq!(configured_and_observed, expected);
    let invalid = ObservedTailnetAddresses::from([(
        ts.id.clone(),
        vec!["not-an-ip".into(), "999.1.2.3".into()],
    )]);
    assert!(endpoint_forced_route_cidrs(&ts, &invalid).is_empty());
    assert_eq!(
        endpoint_forced_route_cidrs(&configured, &invalid),
        vec!["192.0.2.0/24".to_string()]
    );

    // 反向：普通出站协议没有这套概念。
    let vless = ServerConfig {
        id: "v".into(),
        protocol: Protocol::Vless,
        mesh_routes: vec!["192.0.2.0/24".into()],
        ..Default::default()
    };
    assert!(endpoint_forced_route_cidrs(&vless, &no_observation).is_empty());
}
