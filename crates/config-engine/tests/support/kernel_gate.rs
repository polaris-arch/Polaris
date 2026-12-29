//! `sing-box check` 回归门的共用底座。
//!
//! 这里故意只放「如何造同一批 fixture、如何找核、如何调用 check、如何判夹具凭据棘轮」：
//! 出站面门与完整配置门的**射程**不同，绝不能在此把后者削回前者的 surface。

//! # 为什么整模块 `allow(dead_code, unused_imports)`
//!
//! `tests/support/` 是**菜单**，不是库：Cargo 把它编进每一个 `tests/*.rs` 集成测试二进制，
//! 而每个门只点自己要的那几样。于是「本二进制没用到某个 helper」是这个模块的常态，
//! 不是缺陷信号 —— 加一个新门就会让其余没用到的项在 `-D warnings` 下全体转红
//! （CI 跑的正是 `cargo clippy --workspace --all-targets -- -D warnings`）。
//!
//! 代价如实记：真正废弃的 helper 不会再被 lint 抓到，只能靠改动时人眼看。
//! 换成逐项 `#[allow]` 并不更强 —— 那样每加一个门仍要去补一轮 attribute，
//! 漏补的表现同样是 CI 红，而不是「发现了死代码」。
#![allow(dead_code, unused_imports)]

use std::collections::BTreeMap;
use std::path::Path;

use polaris_config_engine::builder::GenerateConfigDeps;
use polaris_config_engine::user_config::app_config::UserConfig;
use polaris_config_engine::user_config::builtin_geo_rulesets::is_valid_srs_file;
use polaris_config_engine::user_config::LogLevel;
use serde::Deserialize;
use tempfile::TempDir;

pub use super::core_locator::{core_or_skip, repo_root};

#[derive(Debug, Deserialize)]
struct SnapshotFixture {
    cases: Vec<SnapshotCase>,
}

#[derive(Debug, Deserialize)]
pub struct SnapshotCase {
    pub name: String,
    #[serde(default = "default_platform")]
    pub platform: String,
    pub input: UserConfig,
}

pub fn default_platform() -> String {
    "win32".to_string()
}

/// `sing-box --disable-color check -c <path>` → `(rc==0, 诊断原文)`。
pub fn check(core: &Path, config_path: &Path) -> (bool, String) {
    let out = super::core_locator::command_for_core(core)
        .arg("--disable-color")
        .arg("check")
        .arg("-c")
        .arg(config_path)
        .output()
        .unwrap_or_else(|e| panic!("跑 {} 失败: {e}", core.display()));
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let diag = if stderr.is_empty() { stdout } else { stderr };
    (out.status.success(), diag)
}

pub fn load_cases() -> Vec<SnapshotCase> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/config-snapshot.json");
    let raw = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("fixtures/config-snapshot.json 读不到: {e}"));
    let mut fixture: SnapshotFixture =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("fixture 解析失败: {e}"));
    assert_eq!(
        fixture.cases.len(),
        37,
        "完整 fixture 数量漂移：本真核门要求恰好 37 个生成配置"
    );
    // The frozen golden snapshot carries base64("privkey") / base64("pubkey").
    // alpha11 validates the peer's 32-byte key during initialize. Only these
    // live-kernel inputs use the existing mesh runtime test keys; the golden
    // file, generated shape, four credential artifacts and 33-success ratchet
    // remain unchanged. Both outbound and full-config gates share this loader.
    let mut replaced = 0;
    for case in &mut fixture.cases {
        if case.name != "WireGuard endpoint（mesh）" {
            continue;
        }
        assert_eq!(
            case.input.servers.len(),
            1,
            "WireGuard fixture shape drifted"
        );
        let settings = case.input.servers[0]
            .wireguard_settings
            .as_deref_mut()
            .expect("WireGuard fixture lost settings");
        assert_eq!(settings.private_key.as_deref(), Some("cHJpdmtleQ=="));
        assert_eq!(settings.peer_public_key.as_deref(), Some("cHVia2V5"));
        settings.private_key = Some(LIVE_FIXTURE_WG_PRIVATE.to_owned());
        settings.peer_public_key = Some(LIVE_FIXTURE_WG_PEER_PUBLIC.to_owned());
        replaced += 1;
    }
    assert_eq!(replaced, 1, "WireGuard fixture must occur exactly once");
    fixture.cases
}

// Public test-only values also used by mesh_inbound_runtime; never real secrets.
const LIVE_FIXTURE_WG_PRIVATE: &str = "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=";
const LIVE_FIXTURE_WG_PEER_PUBLIC: &str = "WGmv9FBUlzLLqu1eXfmzCm2jHLDldCutWtShp2jxpns=";

#[test]
fn live_kernel_fixture_changes_only_two_wireguard_placeholder_credentials() {
    let raw = polaris_source_probe::crate_file!("fixtures/config-snapshot.json");
    let original: SnapshotFixture = serde_json::from_str(&raw).expect("frozen snapshot parses");
    let live = load_cases();
    assert_eq!(original.cases.len(), live.len());
    let mut changed = 0;
    for (before, after) in original.cases.into_iter().zip(live) {
        assert_eq!(before.name, after.name);
        assert_eq!(before.platform, after.platform);
        let mut expected = serde_json::to_value(before.input).expect("snapshot serializes");
        if before.name == "WireGuard endpoint（mesh）" {
            expected["servers"][0]["wireguardSettings"]["privateKey"] =
                LIVE_FIXTURE_WG_PRIVATE.into();
            expected["servers"][0]["wireguardSettings"]["peerPublicKey"] =
                LIVE_FIXTURE_WG_PEER_PUBLIC.into();
            changed += 1;
        }
        assert_eq!(serde_json::to_value(after.input).unwrap(), expected);
    }
    assert_eq!(changed, 1);
}

fn scenario_deps(name: &str) -> (Option<u16>, Option<u16>, Option<u16>, Option<String>) {
    match name {
        "probe 端口注入" => (Some(21001), Some(21002), None, None),
        "DNS lanResolverForDns 注入" => (None, None, None, Some("192.168.1.1".to_string())),
        "update-in 端口注入（smart）" | "update-in 端口注入（direct）" => {
            (None, None, Some(21003), None)
        }
        _ => (None, None, None, None),
    }
}

/// 出站面门的冻结依赖：保留其原有「所有 SRS 视为已落盘」的隔离语义。
#[allow(dead_code)] // 另一条 integration test 单独编译，本模块在那一侧只供完整配置门使用。
pub fn outbound_deps(case: &SnapshotCase) -> GenerateConfigDeps {
    let (probe_direct_port, probe_proxy_port, update_in_port, lan_resolver_for_dns) =
        scenario_deps(&case.name);
    let mut deps = outbound_deps_for(&case.platform);
    deps.probe_direct_port = probe_direct_port;
    deps.probe_proxy_port = probe_proxy_port;
    deps.update_in_port = update_in_port;
    deps.lan_resolver_for_dns = lan_resolver_for_dns;
    deps
}

#[allow(dead_code)] // 见上；出站门的手造场景复用此冻结依赖。
pub fn outbound_deps_for(platform: &str) -> GenerateConfigDeps {
    GenerateConfigDeps {
        neighbor_dns_fallback: false,
        proxy_dns_by_route: false,
        encrypted_dns_fallback: false,
        linux_resolved_external: false,
        platform: platform.into(),
        arch: "x86_64".into(),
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
        log_file_path: Some("/fake/userData/singbox.log".into()),
        runtime_rules_dir: "/fake/userData/rules".into(),
        rule_resources_path: "/fake/userData/rule-resource".into(),
        custom_rules_dir: "/fake/userData/custom-rules".into(),
        tailscale_state_dir_prefix: "/fake/userData/tailscale".into(),
        // A-0a：tailnet rule-set 目录。夹具里这个目录**不存在** ⇒ 块 0c 的存在性检查
        // 恒假 ⇒ 走 inline 降级腿 ⇒ 产出与本字段出现之前逐字节相同（金样不动）。
        tailnet_rules_dir: "/fake/userData/tailnet-rules".into(),
        // 无运行期观测（本批生产侧同样恒空）。
        observed_tailnet_addresses: Default::default(),
        is_valid_srs_fn: |_| true,
        own_lan_cidrs: vec![],
        log: |_, _| {},
        on_degraded: || {},
        netenv_dhcp_suppressed: false,
        network_canary_port: None,
    }
}

/// 完整配置门的运行时依赖：规则集一定来自仓内真实 `resources/data`，所有可写路径收进 `TempDir`。
#[allow(dead_code)] // 另一条 integration test 单独编译，本模块在那一侧只供出站门使用。
pub fn full_config_deps(case: &SnapshotCase, temp: &TempDir) -> GenerateConfigDeps {
    let (probe_direct_port, probe_proxy_port, update_in_port, lan_resolver_for_dns) =
        scenario_deps(&case.name);
    let root = repo_root();
    let data = root.join("resources/data");
    assert!(
        data.is_dir(),
        "真实 resources/data 不存在：{}",
        data.display()
    );
    let tmp = temp.path();
    GenerateConfigDeps {
        neighbor_dns_fallback: false,
        proxy_dns_by_route: false,
        encrypted_dns_fallback: false,
        linux_resolved_external: false,
        platform: case.platform.clone(),
        arch: "x86_64".into(),
        node_dns_decoy_override: None,
        probe_direct_port,
        probe_proxy_port,
        update_in_port,
        subscription_update_in_port: None,
        loopback_auth: None,
        probe_pool_ports: vec![],
        lan_resolver_for_dns,

        has_cronet: true,
        cronet_copy_failed: false,
        // 生产 generate_deps 以随包 1.14 恒有 services schema 为前提，恒注入 management API；
        // 本门须同样带上 services，不能把该完整面静默削掉。
        has_management_api: true,
        privacy_mode: false,
        log_level: LogLevel::Info,
        disable_log_file: false,
        // package.yml 在本门之后才 Fetch dashboard，故这里不能伪造本地目录；dashboard path/None
        // 两分支由 explicit_http_client_gate 覆盖。本门仍覆盖 services 的完整配置形状。
        dashboard_serve_dir: None,
        // 生产由端口分配器注入；check 不绑定，仅需非零来覆盖 services.listen_port 下发。
        tailscale_api_port: 19090,
        cache_path: tmp.join("cache.db").display().to_string(),
        log_file_path: Some(tmp.join("singbox.log").display().to_string()),
        runtime_rules_dir: data.display().to_string(),
        rule_resources_path: data.display().to_string(),
        custom_rules_dir: tmp.join("custom-rules").display().to_string(),
        tailscale_state_dir_prefix: tmp.join("tailscale").display().to_string(),
        // A-0a：tailnet rule-set 目录。夹具里这个目录**不存在** ⇒ 块 0c 的存在性检查
        // 恒假 ⇒ 走 inline 降级腿 ⇒ 产出与本字段出现之前逐字节相同（金样不动）。
        tailnet_rules_dir: tmp.join("tailnet-rules").display().to_string(),
        // 无运行期观测（本批生产侧同样恒空）。
        observed_tailnet_addresses: Default::default(),
        is_valid_srs_fn: real_srs,
        own_lan_cidrs: vec![],
        log: |_, _| {},
        on_degraded: || {},
        netenv_dhcp_suppressed: false,
        network_canary_port: None,
    }
}

#[allow(dead_code)] // 仅由完整配置门的函数指针使用。
fn real_srs(path: &str) -> bool {
    is_valid_srs_file(Path::new(path))
}

/// 允许的 initialize 凭据 artifact。每项精确匹配随包 `check` 的完整 FATAL 消息。
#[derive(Clone, Copy)]
pub struct FixtureCredentialArtifact {
    pub name: &'static str,
    pub message: &'static str,
}

pub const FIXTURE_CREDENTIAL_ARTIFACTS: &[FixtureCredentialArtifact] = &[
    FixtureCredentialArtifact {
        name: "多协议 outbound",
        message: "initialize outbound[1]: invalid uuid: uuid: incorrect UUID length",
    },
    FixtureCredentialArtifact {
        name: "vless reality + shadowsocks shadow-tls",
        message: "initialize outbound[0]: invalid public_key",
    },
    FixtureCredentialArtifact {
        name: "抗封增强（ECH+TLS fragment+multiplex）",
        message: "initialize outbound[0]: invalid ECH configs pem",
    },
    FixtureCredentialArtifact {
        name: "ssh outbound",
        message: "initialize outbound[0]: parse private key: ssh: no key found",
    },
];

/// Core's text logger pads elapsed seconds to a minimum of four digits.
pub fn core_fatal_message(diagnostic: &str) -> Option<&str> {
    let (seconds, message) = diagnostic.strip_prefix("FATAL[")?.split_once("] ")?;
    let valid_width = seconds.len() == 4 || (seconds.len() > 4 && !seconds.starts_with('0'));
    (valid_width && seconds.bytes().all(|byte| byte.is_ascii_digit())).then_some(message)
}

pub fn is_decode_stage(diag: &str) -> bool {
    diag.contains("decode config at")
}

#[derive(Default)]
pub struct FixtureRatchet {
    pub checked: usize,
    pub accepted: usize,
    decode_failures: Vec<String>,
    unlisted_init_failures: Vec<String>,
    artifacts_seen: BTreeMap<&'static str, usize>,
}

impl FixtureRatchet {
    pub fn record(&mut self, name: &str, ok: bool, diag: &str) {
        self.checked += 1;
        if ok {
            self.accepted += 1;
            return;
        }
        if is_decode_stage(diag) {
            self.decode_failures.push(format!("  · {name} → {diag}"));
            return;
        }
        let message = core_fatal_message(diag);
        match FIXTURE_CREDENTIAL_ARTIFACTS
            .iter()
            .find(|artifact| artifact.name == name && message == Some(artifact.message))
        {
            Some(artifact) => *self.artifacts_seen.entry(artifact.name).or_default() += 1,
            None => self
                .unlisted_init_failures
                .push(format!("  · {name} → {diag}")),
        }
    }

    pub fn assert_exact(self, gate: &str) {
        assert_eq!(
            FIXTURE_CREDENTIAL_ARTIFACTS.len(),
            4,
            "{gate}：凭据 artifact 白名单必须精确为 4 项；新增豁免须先证明是不可由 builder 决定的 fixture 凭据"
        );
        assert_eq!(self.checked, 37, "{gate} 未逐一 check 37 个 fixture");
        assert!(
            self.decode_failures.is_empty(),
            "{gate}：随包核在 decode 阶段拒绝了配置；这是 builder 形状错误，零容忍：\n{}",
            self.decode_failures.join("\n")
        );
        assert!(
            self.unlisted_init_failures.is_empty(),
            "{gate}：随包核在 initialize 阶段拒绝了未登记配置：\n{}",
            self.unlisted_init_failures.join("\n")
        );
        assert_eq!(
            self.accepted, 33,
            "{gate}：成功数必须精确为 33（四项夹具凭据 artifact 外不得有失败）"
        );
        for artifact in FIXTURE_CREDENTIAL_ARTIFACTS {
            assert_eq!(
                self.artifacts_seen
                    .get(artifact.name)
                    .copied()
                    .unwrap_or_default(),
                1,
                "{gate}：凭据 artifact {:?} 必须精确触发一次；失效就删棘轮，重复则不是单一夹具 artifact",
                artifact.name,
            );
        }
    }
}
