//! **α 批：进程内经本机回环入站出网的端口与凭据门**（2026-09-25）。
//!
//! # 门一：端口对拍（「status 暴露给消费方的口，在该平台生成的配置里确有监听」）
//!
//! 缺陷形态（A2）：Android 不发射 `mixed-in`，但 `ProxyStatus.mixed_port` 无条件等于配置的端口，
//! 解锁检测 / 出口 IP / 测速回退 / warm RTT 四条腿连向一个没人监听的口 —— 全超时、全程无报错。
//! 本门逐平台（轴从 `Platform::ALL` 派生）走**生产同一组函数**：生成侧 `build_inbounds`、
//! 状态侧 [`exposed_mixed_port`]、凭据侧 [`loopback_auth_for`]、消费侧 [`select_local_http_proxy`]，
//! 断言消费方拿到的每一个口都在生成出来的入站里真有监听，且凭据与该入站要求的**逐字相等**。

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
