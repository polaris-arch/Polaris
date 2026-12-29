//! sing-box DNS 配置类型（`singbox-config-types.ts:13-84`）。

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// `dns`（`singbox-config-types.ts:70 SingBoxDnsConfig`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DnsConfig {
    pub servers: Vec<DnsServer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules: Option<Vec<DnsRule>>,
    /// sing-box JSON 字段名是 `final`（Rust 关键字）→ 字段名 final_server + serde rename。
    #[serde(skip_serializing_if = "Option::is_none", rename = "final")]
    pub final_server: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strategy: Option<String>,
    /// Restrict client answers for proxied TUN destinations, never node lookups.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_ipv4_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fakeip: Option<FakeIpConfig>,
    /// 关 FakeIP 时注入：用 DNS 解析结果反查域名补路由匹配。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reverse_mapping: Option<bool>,
    /// sing-box 1.14 顶层 dns.optimistic（仅 true 时下发）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub optimistic: Option<bool>,
    /// sing-box 1.14 dns.timeout（Go duration 字符串，如 "5s"；仅 >0 时下发）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<String>,
}

/// A DNS endpoint always bootstraps through explicit transports, never traffic rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BootstrapResolver {
    Tag(String),
    WithFallback {
        server: String,
        bootstrap_fallback: String,
    },
}

impl BootstrapResolver {
    pub(crate) fn servers_mut(&mut self) -> impl Iterator<Item = &mut String> {
        let (first, backup) = match self {
            Self::Tag(server) => (server, None),
            Self::WithFallback {
                server,
                bootstrap_fallback,
            } => (server, Some(bootstrap_fallback)),
        };
        std::iter::once(first).chain(backup)
    }

    pub fn servers(&self) -> impl Iterator<Item = &str> {
        let (first, backup) = match self {
            Self::Tag(server) => (server, None),
            Self::WithFallback {
                server,
                bootstrap_fallback,
            } => (server, Some(bootstrap_fallback.as_str())),
        };
        std::iter::once(first.as_str()).chain(backup)
    }
}

/// `dns.servers[]`（`singbox-config-types.ts:13 SingBoxDnsServer`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DnsServer {
    pub tag: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "type")]
    pub type_field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_port: Option<u16>,
    /// DoH path（string）或 Hosts 文件路径（string|string[]）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<OneOrMany<String>>,
    /// Hosts 内联记录。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub predefined: Option<BTreeMap<String, OneOrMany<String>>>,
    /// Bootstrap resolver tag（sing-box 1.12+，server 为域名时必填）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub domain_resolver: Option<BootstrapResolver>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detour: Option<String>,
    /// Tailscale DNS server（1.14；须引用 tailscale endpoint tag）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accept_search_domain: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accept_default_resolvers: Option<bool>,
    /// neighbor_domain（1.14；LAN 网关，每条须以 '.' 开头，仅 Linux/macOS）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub neighbor_domain: Option<Vec<String>>,
    // Legacy / compat fields
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address_resolver: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inet4_range: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inet6_range: Option<String>,
}

/// `dns.rules[]`（`singbox-config-types.ts:41 SingBoxDnsRule`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DnsRule {
    /// Explicit, isolated native resolver policy. Omitted for ordinary DNS rules.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolver_policy: Option<String>,
    /// Terminal client route only. The Core checks the actual traffic destination.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_server: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_class: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_reject_ip_cidr: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_rcode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disable_optimistic_cache: Option<bool>,
    /// Logical matcher mode, or scoped respond mode (defer/fallback).
    /// Actions belong only to the outer rule; logical children are headless.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules: Option<Vec<DnsRule>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invert: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clash_mode: Option<String>,
    /// `rule_set`：sing-box DNS rule 是 `string | string[]`（OneOrMany）。
    /// Polaris dns-builder 在 region-local geo（单/多 tag）与外化 dns rule_set（数组）两处 emit。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_set: Option<OneOrMany<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query_type: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub domain: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub domain_suffix: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub domain_keyword: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub domain_regex: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_mac_address: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_hostname: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_by: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "type")]
    pub type_field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// inbound 键控 DNS 规则（1.13+；string 或 string[]）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inbound: Option<OneOrMany<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disable_cache: Option<bool>,
    /// 改写应答 TTL（秒）。sing-box `DNSRuleAction.rewrite_ttl`，与 `action` 同层扁平。
    ///
    /// 存在的唯一理由是压 FakeIP 的错配窗口，理由全文见 `builder::dns` 的 `FAKEIP_REWRITE_TTL`。
    /// 本仓实测该字段被固定内核接受（乱写字段名会被 `unknown field` 拒 ⇒ 这道 check 有牙）；
    /// **但「接受」不等于「运行期真的改写了合成应答的 TTL」**，后者属真机项，未验。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rewrite_ttl: Option<u32>,
    /// evaluate 响应 tag。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// 允许后续 evaluate 与待判定 race 并行。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speculative: Option<bool>,
    /// response rule 参与竞速。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub race: Option<bool>,
    /// true 或 evaluate tag。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_response: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_rcode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip_accept_any: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_drop: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rcode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub neighbor_server: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ns: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra: Option<Vec<String>>,
    /// 环境项：当前网络 DNS 服务器地址落在网段内（1.15；`{<transport tag>: [cidr]}`）。
    /// 引用的 tag 在 Start 阶段解析（`check` 拦不住），由 `builder::network_env` 生成侧自校验。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns_server_address: Option<BTreeMap<String, Vec<String>>>,
    /// 环境项：当前网络搜索域精确匹配（1.15；`{<transport tag>: [fqdn]}`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns_search_domain: Option<BTreeMap<String, Vec<String>>>,
    /// SSID of any currently associated Wi-Fi link.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wifi_ssid: Option<Vec<String>>,
}

/// `dns.fakeip`（`singbox-config-types.ts:64`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FakeIpConfig {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inet4_range: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inet6_range: Option<String>,
}

/// sing-box 多处字段是 `string | string[]`（Listable）。序列化时单值出裸 string、多值出数组。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OneOrMany<T> {
    One(T),
    Many(Vec<T>),
}

/// Dial resolver for node outbounds/endpoints: a server tag, explicit server
/// and strategy, or an isolated native rules policy with its own lookup budget.
/// DNS transport bootstrap remains server-only and cannot invoke a policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DomainResolver {
    /// Scoped native node lookup; one budget shared by both address families.
    Rules {
        mode: String,
        policy: String,
        strategy: DomainStrategy,
        timeout: String,
    },
    /// 纯 tag 继承顶层 `dns.strategy`。TUN 节点单独指定双栈策略。
    Tag(String),
    /// 结构化：显式覆盖顶层策略。
    Detailed {
        server: String,
        strategy: DomainStrategy,
    },
}

/// sing-box domain strategy 闭集。
///
/// 刻意用**枚举**而非裸 `String`：`sing-box check` 对 `domain_resolver` 对象内的键名/值**无牙**
/// （上游 实测：写错的 typo 仍 `exit=0`），所以值笔误的唯一拦截点是编译期。四个变体是 sing-box
/// 的完整闭集，用户自定义 outbound 的 raw-JSON 透传（`build_proxy_outbound` 的 Custom 分支）
/// 需要能反序列化任一值，故不裁剪成「只留用得上的那个」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainStrategy {
    PreferIpv4,
    PreferIpv6,
    Ipv4Only,
    Ipv6Only,
}
