//! Shared Wi-Fi SSID conditions for user traffic and DNS rules.
//! Invalid scene references suppress the entire rule. The built-in DHCP DNS
//! resolver is an independent DNS action.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use polaris_helper_proto::Platform;
use serde::Serialize;

use crate::builder::dns::follow_route_default_server_id;
use crate::singbox::{DnsRule, DnsServer, RouteRule, SingBoxConfig};
use crate::user_config::app_config::UserConfig;
use crate::user_config::network_profile::{
    is_valid_wifi_ssid, NetworkProfile, BUILTIN_NETENV_DHCP_ID,
};
use crate::user_config::rule::{Rule, RuleAction};
use crate::user_config::{DnsPolicyAction, DnsServerGroup};

/// 系统 DNS transport（type local，DNS builder 恒生成）。
pub const LOCAL_DNS_TAG: &str = "dns-local";

/// 场景专用的 dhcp transport。**不复用 `dns-lan`**（spec §4.3 / D9）：`dns-lan` 一旦存在会改写所有
/// `.lan/.arpa`/captive 的解析路径，那是另一项行为变化。
pub const NETENV_DNS_TAG: &str = "dns-netenv";

/// 本仓会生成、且内核支持环境项的 DNS transport 类型（上游全集还包括
/// resolved/tailscale/openvpn/openconnect，本仓不作为环境源开放）。
pub const ENV_CONDITION_TRANSPORT_TYPES: &[&str] = &["local", "dhcp"];

/// 引用的场景不存在、已停用或没有有效的 Wi-Fi SSID。
pub const PRUNE_PROFILE_REF_INVALID: &str = "NETWORK_PROFILE_REF_INVALID";
/// 当前平台或模式不具备内置 DHCP DNS 解析器所需的权限。
pub const PRUNE_PROBE_UNAVAILABLE: &str = "NETWORK_PROFILE_PROBE_UNAVAILABLE";
/// 环境项引用的 DNS server 未生成。
pub const PRUNE_REF_MISSING: &str = "NETWORK_ENV_REF_MISSING";
/// 环境项引用的 DNS server 类型不支持环境项。
pub const PRUNE_REF_UNSUPPORTED_TYPE: &str = "NETWORK_ENV_REF_UNSUPPORTED_TYPE";
/// 本次起核因 `missing monitor for auto DHCP` 失败后，运行时剔除 dhcp transport 重试（spec R4）：
/// 引用内置 `builtin-netenv-dhcp` 的 DNS 规则本次不生成。
pub const PRUNE_DHCP_MONITOR_MISSING: &str = "NETWORK_PROFILE_DHCP_MONITOR_MISSING";
/// 生成配置和查询内置 DHCP DNS 解析器可用性共用的本机输入。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeFacts {
    pub platform: Platform,
    pub tun: bool,
    /// 本次会话 dhcp transport 已被运行时剔除（spec R4：起核报 `missing monitor for auto DHCP`）。
    pub dhcp_suppressed: bool,
}

impl ProbeFacts {
    /// dhcp transport（`dns-netenv`）本机本次不可用的原因；`None` = 可用。
    ///
    /// 对应内置解析器 `builtin-netenv-dhcp`。
    #[must_use]
    pub fn dhcp_unavailable(&self) -> Option<ProbeReason> {
        if !dhcp_privileged(self.platform, self.tun) {
            Some(ProbeReason::DhcpNeedsPrivilege)
        } else if self.dhcp_suppressed {
            Some(ProbeReason::DhcpMonitorMissing)
        } else {
            None
        }
    }
}

/// 内置解析器 `builtin-netenv-dhcp`（D5）在本机本次是否可用：IPC `network_profile_builtin_dhcp_status`
/// 的返回体（JSON camelCase）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BuiltinDhcpStatus {
    pub available: bool,
    pub reason: Option<ProbeReason>,
}

/// 内置解析器可用性：与生成侧 B（[`NetworkEnv::dns_action_skip`]）同一个判据
/// [`ProbeFacts::dhcp_unavailable`]，不另写一份。
#[must_use]
pub fn builtin_dhcp_status(facts: &ProbeFacts) -> BuiltinDhcpStatus {
    let reason = facts.dhcp_unavailable();
    BuiltinDhcpStatus {
        available: reason.is_none(),
        reason,
    }
}

/// Wi-Fi 场景无效或内置 DHCP DNS 解析器不可用的原因。IPC 按 camelCase 序列化，
/// 规则剔除报告使用 [`Self::report_code`] 的原因码。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ProbeReason {
    /// The scene is disabled or has no valid Wi-Fi SSID.
    ProfileInvalid,
    /// 当前平台或模式缺少 DHCP 绑定 UDP 68 所需的权限。
    DhcpNeedsPrivilege,
    /// 本次起核报 `missing monitor for auto DHCP`，运行时已剔除 dhcp transport（spec R4）。
    DhcpMonitorMissing,
}

impl ProbeReason {
    /// 生成报告 / 非致命信号里的原因码。
    #[must_use]
    pub fn report_code(self) -> &'static str {
        match self {
            ProbeReason::ProfileInvalid => PRUNE_PROFILE_REF_INVALID,
            ProbeReason::DhcpNeedsPrivilege => PRUNE_PROBE_UNAVAILABLE,
            ProbeReason::DhcpMonitorMissing => PRUNE_DHCP_MONITOR_MISSING,
        }
    }
}

/// dhcp 需要绑 UDP 68：Windows 普通用户 / SYSTEM 都能绑（N0 207 实测）；macOS 非特权可绑 <1024；
/// Linux 只有 TUN（helper 给了 CAP_NET_BIND_SERVICE/RAW）才行。未知平台按 Linux 保守处理。
///
/// 写成穷举 `match`（而不是 `matches!(..) || tun`）：加平台变体时编译器逼着答题，不会静默落进某一侧。
/// - **Android → 恒 false**：核是应用进程内的 libbox，应用沙箱没有 CAP_NET_BIND_SERVICE；
///   `VpnService` 给的是一个 tun fd，**不附带任何 capability** —— 与 Linux 桌面「TUN 腿由 helper
///   提权」不是一回事，故不能沿用 `|| tun`（沿用的话生效值恒 TUN ⇒ 判成可用 ⇒ 核绑 68 拿 EACCES，
///   且按上面 Linux 的实测是失败粘滞）。
/// - **iOS → 恒 false**（fail-closed，**未经真机核验**）：NE 扩展同为沙箱进程；是否可绑 <1024 未实测，
///   先按不可用处理，宁可置灰也不让核在起核后粘滞失败。
fn dhcp_privileged(platform: Platform, tun: bool) -> bool {
    match platform {
        Platform::Win | Platform::Mac => true,
        Platform::Linux | Platform::Other => tun,
        Platform::Android | Platform::Ios => false,
    }
}

/// Source reported by the network profile status IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ProbeSourceKind {
    Wifi,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedProbe {
    pub profile_id: String,
    pub probe_source: ProbeSourceKind,
    pub available: bool,
    pub reason: Option<ProbeReason>,
    /// Supplied by the running Core. None means the current association is unknown.
    pub matched: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wifi_permission_granted: Option<bool>,
}

impl ResolvedProbe {
    pub fn set_wifi_permission(&mut self, granted: Option<bool>) {
        self.wifi_permission_granted = granted;
        if granted != Some(true) {
            self.matched = None;
        }
    }
}

pub fn has_effective_ssids(profile: &NetworkProfile) -> bool {
    profile.enabled
        && profile
            .criteria
            .ssids
            .iter()
            .any(|ssid| is_valid_wifi_ssid(ssid))
}

pub fn resolved_probe(profile: &NetworkProfile) -> ResolvedProbe {
    let available = has_effective_ssids(profile);
    ResolvedProbe {
        profile_id: profile.id.clone(),
        probe_source: ProbeSourceKind::Wifi,
        available,
        reason: (!available).then_some(ProbeReason::ProfileInvalid),
        matched: None,
        wifi_permission_granted: None,
    }
}

/// Canonical form for comparisons and generated matchers. SSID values are opaque.
pub fn effective_ssids(profile: &NetworkProfile) -> Vec<String> {
    if !profile.enabled {
        return Vec::new();
    }
    profile
        .criteria
        .ssids
        .iter()
        .filter(|ssid| is_valid_wifi_ssid(ssid))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .cloned()
        .collect()
}

pub fn apply_ssids_to_route_fields(
    fields: &mut BTreeMap<String, serde_json::Value>,
    ssids: &[String],
) {
    let ssids = serde_json::json!(ssids);
    if fields.get("type").and_then(serde_json::Value::as_str) != Some("logical") {
        fields.insert("wifi_ssid".into(), ssids);
        return;
    }
    let action = fields.remove("action");
    let inner = std::mem::take(fields);
    if let Some(action) = action {
        fields.insert("action".into(), action);
    }
    fields.insert("type".into(), "logical".into());
    fields.insert("mode".into(), "and".into());
    fields.insert(
        "rules".into(),
        serde_json::json!([inner, {"wifi_ssid": ssids}]),
    );
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleEnv<'a> {
    Unconditional,
    Ssids(&'a [String]),
    Skip(&'static str),
}

#[derive(Debug, Clone, Default)]
pub struct NetworkEnv {
    profiles: BTreeMap<String, Vec<String>>,
    dhcp_unavailable: Option<&'static str>,
}

impl NetworkEnv {
    pub fn new(profiles: &[NetworkProfile], facts: &ProbeFacts) -> Self {
        Self {
            profiles: Self::profile_matchers(profiles),
            dhcp_unavailable: facts.dhcp_unavailable().map(ProbeReason::report_code),
        }
    }

    pub(super) fn profile_matchers(profiles: &[NetworkProfile]) -> BTreeMap<String, Vec<String>> {
        let mut resolved = BTreeMap::new();
        for profile in profiles {
            if !profile.id.trim().is_empty() {
                resolved
                    .entry(profile.id.clone())
                    .or_insert_with(|| effective_ssids(profile));
            }
        }
        resolved.retain(|_, ssids| !ssids.is_empty());
        resolved
    }

    pub fn for_rule(&self, rule: &Rule) -> RuleEnv<'_> {
        let Some(profile_id) = rule.network_profile_id.as_deref() else {
            return RuleEnv::Unconditional;
        };
        match self.profiles.get(profile_id) {
            Some(ssids) => RuleEnv::Ssids(ssids),
            _ => RuleEnv::Skip(PRUNE_PROFILE_REF_INVALID),
        }
    }

    /// An unavailable explicit DHCP action does not fall back to another resolver.
    pub fn dns_action_skip(&self, rule: &Rule, config: &UserConfig) -> Option<&'static str> {
        self.dhcp_unavailable
            .filter(|_| dns_rule_uses_netenv(rule, config))
    }
}

/// 环境项引用不合格的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvRefError {
    Missing,
    UnsupportedType,
}

impl EnvRefError {
    #[must_use]
    pub fn reason(self) -> &'static str {
        match self {
            EnvRefError::Missing => PRUNE_REF_MISSING,
            EnvRefError::UnsupportedType => PRUNE_REF_UNSUPPORTED_TYPE,
        }
    }
}

/// 唯一判据：某 tag 能否被 `dns_server_address` / `dns_search_domain` 引用。
pub fn env_condition_ref_ok(servers: &[DnsServer], tag: &str) -> Result<(), EnvRefError> {
    let server = servers
        .iter()
        .find(|s| s.tag == tag)
        .ok_or(EnvRefError::Missing)?;
    match server.type_field.as_deref() {
        Some(kind) if ENV_CONDITION_TRANSPORT_TYPES.contains(&kind) => Ok(()),
        _ => Err(EnvRefError::UnsupportedType),
    }
}

/// A rule omitted from the generated graph and the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrunedEnvRule {
    #[serde(rename = "ruleId", skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    pub reason: &'static str,
}

/// DNS builder 会处理的用户 DNS 规则（与 `builder::dns` 用户规则块的入口过滤同口径）。
#[must_use]
pub fn dns_rule_is_candidate(rule: &Rule) -> bool {
    rule.enabled && rule.effects.is_some() && rule.dns_effect().is_some()
}

fn action_refs_server(
    action: &DnsPolicyAction,
    route_action: Option<RuleAction>,
    config: &UserConfig,
    id: &str,
) -> bool {
    let groups: &[DnsServerGroup] = &config.dns_server_groups;
    match action {
        DnsPolicyAction::Server { server_id } => server_id == id,
        DnsPolicyAction::FollowRouteDefault => {
            follow_route_default_server_id(route_action, config.dns_defaults.as_ref()) == id
        }
        DnsPolicyAction::HostsFirst {
            hosts_server_id,
            fallback,
        } => hosts_server_id == id || action_refs_server(fallback, route_action, config, id),
        DnsPolicyAction::Group { group_id } => groups
            .iter()
            .filter(|g| g.id == *group_id && g.enabled)
            .any(|g| {
                g.members.iter().any(|m| m == id) || g.fallback_server_id.as_deref() == Some(id)
            }),
        _ => false,
    }
}

/// DNS 规则的动作是否用到内置 [`BUILTIN_NETENV_DHCP_ID`]（`dns-netenv`）。
#[must_use]
pub fn dns_rule_uses_netenv(rule: &Rule, config: &UserConfig) -> bool {
    rule.dns_effect()
        .and_then(|effect| effect.action)
        .is_some_and(|action| {
            action_refs_server(&action, rule.route_action(), config, BUILTIN_NETENV_DHCP_ID)
        })
}

/// Default policy participates in the same dependency traversal as explicit rules.
pub fn default_dns_uses_netenv(config: &UserConfig) -> bool {
    config.config_schema_version.unwrap_or(0) >= 2
        && config.dns_defaults.as_ref().is_some_and(|defaults| {
            defaults.unmatched_action.as_ref().is_some_and(|action| {
                action_refs_server(action, None, config, BUILTIN_NETENV_DHCP_ID)
                    || (matches!(action, DnsPolicyAction::FakeIp)
                        && defaults
                            .real_query_fallback_action
                            .as_ref()
                            .is_some_and(|fallback| {
                                fallback.is_valid_real_query_fallback()
                                    && action_refs_server(
                                        fallback,
                                        None,
                                        config,
                                        BUILTIN_NETENV_DHCP_ID,
                                    )
                            }))
            })
        })
}

/// Emit the DHCP transport only for a reachable DNS action that explicitly needs it.
pub fn netenv_required(config: &UserConfig, env: &NetworkEnv) -> bool {
    env.dhcp_unavailable.is_none()
        && (default_dns_uses_netenv(config)
            || config.effective_dns_rules().iter().any(|rule| {
                dns_rule_is_candidate(rule)
                    && !matches!(env.for_rule(rule), RuleEnv::Skip(_))
                    && dns_rule_uses_netenv(rule, config)
            }))
}

/// builder 阶段按 [`NetworkEnv::for_rule`] 剔除的规则（与两个 builder 同一判据、同一输入重放，
/// 只为出报告；不参与生成）。
#[must_use]
pub fn builder_skipped_rules(config: &UserConfig, env: &NetworkEnv) -> Vec<PrunedEnvRule> {
    let traffic = config
        .ordered_traffic_rules()
        .into_iter()
        .filter(|r| crate::builder::route::traffic_rule_is_built(r, config));
    let dns = config
        .ordered_dns_rules()
        .into_iter()
        .filter(|r| dns_rule_is_candidate(r));
    let mut out: Vec<PrunedEnvRule> = Vec::new();
    let mut push = |rule: &Rule, reason: &'static str| {
        let entry = PrunedEnvRule {
            rule_id: Some(rule.id.clone()),
            reason,
        };
        if !out.contains(&entry) {
            out.push(entry);
        }
    };
    // 与 DNS builder 用户规则块同序判定：场景处置先于动作处置（场景已剔除就不再看动作）。
    for (rule, is_dns) in traffic.map(|r| (r, false)).chain(dns.map(|r| (r, true))) {
        if let RuleEnv::Skip(reason) = env.for_rule(rule) {
            push(rule, reason);
        } else if is_dns {
            if let Some(reason) = env.dns_action_skip(rule, config) {
                push(rule, reason);
            }
        }
    }
    out
}

fn env_tags<'a>(
    address: Option<&'a BTreeMap<String, Vec<String>>>,
    search: Option<&'a BTreeMap<String, Vec<String>>>,
) -> impl Iterator<Item = &'a String> {
    address.into_iter().chain(search).flat_map(BTreeMap::keys)
}

fn first_bad_ref<'a>(
    servers: &[DnsServer],
    mut tags: impl Iterator<Item = &'a String>,
) -> Option<EnvRefError> {
    tags.find_map(|tag| env_condition_ref_ok(servers, tag).err())
}

fn route_rule_bad_ref(servers: &[DnsServer], rule: &RouteRule) -> Option<EnvRefError> {
    first_bad_ref(
        servers,
        env_tags(
            rule.dns_server_address.as_ref(),
            rule.dns_search_domain.as_ref(),
        ),
    )
    .or_else(|| {
        rule.rules
            .iter()
            .flatten()
            .find_map(|sub| route_rule_bad_ref(servers, sub))
    })
}

fn dns_rule_bad_ref(servers: &[DnsServer], rule: &DnsRule) -> Option<EnvRefError> {
    first_bad_ref(
        servers,
        env_tags(
            rule.dns_server_address.as_ref(),
            rule.dns_search_domain.as_ref(),
        ),
    )
    .or_else(|| {
        rule.rules
            .iter()
            .flatten()
            .find_map(|child| dns_rule_bad_ref(servers, child))
    })
}

/// 生成末尾的后置剪枝（第二道防线）：遍历 `route.rules`（递归进 logical）与 `dns.rules`，任何环境项
/// 引用不合格 ⇒ 剔除**整条顶层规则**。看的是最终 JSON，与哪条 builder 路径产出无关，兜住将来新增的规则腿。
pub fn prune_invalid_env_condition_refs(cfg: &mut SingBoxConfig) -> Vec<PrunedEnvRule> {
    let servers: Vec<DnsServer> = cfg
        .dns
        .as_ref()
        .map(|dns| dns.servers.clone())
        .unwrap_or_default();
    let mut pruned = Vec::new();
    let mut record = |err: EnvRefError| {
        pruned.push(PrunedEnvRule {
            rule_id: None,
            reason: err.reason(),
        });
    };
    if let Some(route) = cfg.route.as_mut() {
        route
            .rules
            .retain(|rule| match route_rule_bad_ref(&servers, rule) {
                Some(err) => {
                    record(err);
                    false
                }
                None => true,
            });
    }
    if let Some(rules) = cfg.dns.as_mut().and_then(|dns| dns.rules.as_mut()) {
        let before = rules.len();
        rules.retain(|rule| match dns_rule_bad_ref(&servers, rule) {
            Some(err) => {
                record(err);
                false
            }
            None => true,
        });
        if rules.len() < before {
            crate::builder::dns::retain_bound_responds(rules);
        }
    }
    pruned
}

/// canary 探针的回环入站 tag（spec §6.3 方案 2）。
pub const NETWORK_CANARY_INBOUND_TAG: &str = "np-probe-in";
/// canary 域名后缀：RFC 6761 保留的 `.invalid`，与任何真实查询不相交。
pub const NETWORK_CANARY_SUFFIX: &str = "np-canary.polaris.invalid";

/// 一个场景的 canary：查询 `domain`，内核按该场景的环境项亲自求值（命中 ⇒ A 127.0.0.1，否则 NXDOMAIN）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkCanary {
    pub profile_id: String,
    pub domain: String,
    pub ssids: Vec<String>,
}

/// 本次生成实际写进配置的 canary：回环端口 + 每个场景一项。`None`（见 [`apply_network_canaries`]）
/// = 本次没有 canary 入站与规则。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkCanaryPlan {
    pub port: u16,
    pub canaries: Vec<NetworkCanary>,
}

impl NetworkCanaryPlan {
    /// Reconstruct the ordinal map from the complete, authenticated profile source.
    pub fn for_profiles(profiles: &[NetworkProfile], port: u16) -> Option<Self> {
        Self::from_matchers(&NetworkEnv::profile_matchers(profiles), port)
    }

    fn from_matchers(matchers: &BTreeMap<String, Vec<String>>, port: u16) -> Option<Self> {
        if port == 0 || matchers.is_empty() {
            return None;
        }
        let canaries = matchers
            .iter()
            .enumerate()
            .map(|(index, (profile_id, ssids))| NetworkCanary {
                profile_id: profile_id.clone(),
                domain: format!("p{index}.{NETWORK_CANARY_SUFFIX}"),
                ssids: ssids.clone(),
            })
            .collect();
        Some(Self { port, canaries })
    }
}

impl NetworkEnv {
    pub(super) fn has_canary_candidates(&self) -> bool {
        self.canary_candidates().next().is_some()
    }

    fn canary_candidates(&self) -> impl Iterator<Item = (&String, &[String])> {
        self.profiles
            .iter()
            .map(|(id, ssids)| (id, ssids.as_slice()))
    }
}

/// Query the running Core's Wi-Fi matcher over a dedicated loopback DNS inbound.
pub fn apply_network_canaries(
    cfg: &mut SingBoxConfig,
    env: &NetworkEnv,
    port: Option<u16>,
) -> Option<NetworkCanaryPlan> {
    let plan = NetworkCanaryPlan::from_matchers(&env.profiles, port?)?;
    let inbound = || {
        Some(crate::singbox::OneOrMany::Many(vec![
            NETWORK_CANARY_INBOUND_TAG.to_string(),
        ]))
    };
    let mut rules: Vec<DnsRule> = Vec::new();
    for canary in &plan.canaries {
        let base = DnsRule {
            domain: Some(vec![canary.domain.clone()]),
            query_type: Some(vec!["A".into()]),
            inbound: inbound(),
            action: Some("predefined".into()),
            ..Default::default()
        };
        rules.push(DnsRule {
            wifi_ssid: Some(canary.ssids.clone()),
            rcode: Some("NOERROR".into()),
            answer: Some(vec![format!("{}. IN A 127.0.0.1", canary.domain)]),
            ..base.clone()
        });
        rules.push(DnsRule {
            // Older cores have no proof that the association snapshot is complete.
            rcode: Some("SERVFAIL".into()),
            ..base
        });
    }
    // 🔴 入站级兜底：本入站上**一切非 canary 查询**一律 REFUSED，不许落进后面的通用 `dns.rules`。
    //
    // 为什么必须有：路由侧 `{inbound: [np-probe-in]} → hijack-dns` 已把这个口的每个 UDP 包钉给 DNS 路由
    // （不是 DNS 报文的包解析失败即丢，不会到任何出站）；但 DNS 路由里只有 canary 域名那几条带了
    // `inbound` 限定，别的域名会一路落到通用规则与 `dns.final`，而那些 server 的 detour 可能是代理。
    // 回环 `direct` 入站没有 `users` 认证字段 —— Android 的回环全设备共享（`inbounds.rs` mixed-in
    // 那段），被 `exclude_package` 排出隧道的应用把这里当 DNS 服务器用，就能经代理解析任意域名
    // （= 借道，且可当 DNS 隧道外带数据）。这条兜底让这个口只剩「问 canary、得 A/NXDOMAIN」一种用法。
    //
    // [选 A：DNS 规则钉死，全平台同一条] 口保留，命中态在 Android 上仍是真值；桌面回环本是机器级信任
    //   边界，多一条只收紧不放宽，不另长平台分支（第二条腿会让既有门失去牙）。
    // [不选 B：Android 不发该入站、命中态恒 null] 功能在手机上整块变「未知」，而洞用 A 已能完全关上。
    rules.push(DnsRule {
        inbound: inbound(),
        action: Some("predefined".into()),
        rcode: Some("REFUSED".into()),
        ..Default::default()
    });
    if let Some(dns) = cfg.dns.as_mut() {
        let existing = dns.rules.get_or_insert_with(Vec::new);
        existing.splice(0..0, rules);
    }
    cfg.inbounds
        .push(crate::builder::inbounds::udp_direct_loopback(
            NETWORK_CANARY_INBOUND_TAG,
            plan.port,
        ));
    if let Some(route) = cfg.route.as_mut() {
        route.rules.insert(
            0,
            RouteRule {
                inbound: inbound(),
                action: Some("hijack-dns".into()),
                ..Default::default()
            },
        );
    }
    Some(plan)
}

#[cfg(test)]
mod tests;
