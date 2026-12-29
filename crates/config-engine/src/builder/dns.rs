//! sing-box DNS 配置生成 —— 上游 `singbox-dns-builder.ts` 1:1 移植。
//!
//! 纯函数：只读 config + 注入实例态（lanResolverForDns / log 回调 / 路径 / FS 检查 / 平台），
//! 不持有任何 ProxyManager 引用。原文件 659 行，每行 Rust 严格对应 Polaris TS 语义。
//!
//! config 字节等价由 config-snapshot 网验证（DNS 进阶分支：自定义上游 / nodeResolver 档位 /
//! bypassFakeIP / enableIPv6 / dns-lan / win32 死环 已锁基线）。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use crate::builder::helpers::probe_pool_inbound_tag;
use crate::builder::network_env::{
    netenv_required, NetworkEnv, ProbeFacts, RuleEnv, NETENV_DNS_TAG, PRUNE_PROFILE_REF_INVALID,
};
use crate::singbox::dns::BootstrapResolver;
use crate::singbox::endpoint::Endpoint;
use crate::singbox::DnsConfig;
use crate::singbox::DnsRule;
use crate::singbox::DnsServer;
use crate::singbox::OneOrMany;
use crate::user_config::app_config::UserConfig;
use crate::user_config::cidr::cidr_contains;
use crate::user_config::collections::dedupe;
use crate::user_config::dns_spec::{parse_dns_server_spec, DnsServerType, ParsedDnsServer};
use crate::user_config::fakeip_filter::{
    FAKEIP_FILTER_CAPTIVE_DOMAINS, FAKEIP_FILTER_NTP_STUN_KEYWORDS, FAKEIP_FILTER_NTP_SUFFIXES,
};
use crate::user_config::log_level::LogLevel;
use crate::user_config::neighbor::{
    is_source_device_match_supported, is_valid_neighbor_domain, normalize_neighbor_domain,
};
use crate::user_config::proxy_mode::{ProxyMode, ProxyModeType};
use crate::user_config::region_routing::{effective_region_routing, region_local_geo};
use crate::user_config::rule::{
    resource_file_usable, RuleAction, RuleDnsAnswerMode, RuleDnsResolver, RuleType,
};
use crate::user_config::rules::rule_conditions;
use crate::user_config::tun_config::{FAKEIP_INET4_RANGE, FAKEIP_INET6_RANGE};
use crate::user_config::{
    dns_server_tag, is_valid_bootstrap_dns_resource, DnsPolicyAction, DnsPolicyDefaults,
    DnsRejectMethod, DnsServerGroup, DnsServerGroupMode, DnsServerKind, DnsServerOutbound,
    DnsServerResource, BUILTIN_BOOTSTRAP_DNS_ID, BUILTIN_DOMESTIC_DNS_ID, BUILTIN_REMOTE_DNS_ID,
    DNS_BOOTSTRAP_TAG,
};
use polaris_helper_proto::Platform;

use super::custom_rule_files::{custom_rule_file_base, plan_custom_rule, uses_fake_ip, RulePlan};
use super::endpoint_routes::{TAILNET_MAGICDNS_V4, TAILNET_MAGICDNS_V6};
use super::helpers::{
    effective_custom_rules, get_domestic_resolver_tag, get_node_resolver_tag, is_ipv4_host,
    is_ipv6_host, normalize_dns_suffix, NodeResolverCtx, DOMESTIC_BANK_AND_STOCK_DOMAINS,
};
use crate::user_config::builtin_geo_rulesets::{find_builtin, resolve_builtin_rule_set_ref_meta};

// ───────────────────────── 常量（Polaris 顶部常量 1:1） ─────────────────────────

/// FakeIP 合成应答下发的 TTL（秒）。默认不设时 sing-box 用 `DefaultDNSTTL = 600`。
///
/// # 为什么要压
///
/// sing-box 的 fakeip 计数器持久化有缺陷：异步写者（`experimental/cachefile/fakeip.go`）的闭包只
/// 捕获**本进程首次分配**的快照，之后定时器只重排期不换数据 ⇒ 落盘的恒是首次分配点；而
/// 准确终值只由 `fakeip.Store.Close()` 写。**Windows 上 Polaris 停核走 `TerminateProcess` 硬杀**
/// （`platform/windows/mod.rs` 的 session-0 地雷那节：`GenerateConsoleCtrlEvent` 在服务模式是
/// no-op），`Close()` 基本不执行 ⇒ 重启后计数器回退、而地址→域名映射表完整保留 ⇒ 新域名覆盖旧
/// 地址的映射，**客户端手里那份旧映射还没过期**，于是浏览器拿着 A 的假 IP 连到了 B。
///
/// # 它压的到底是什么（**不是**「错配窗口」，这点曾被写错）
///
/// **服务端那条错映射不会过期**：`experimental/cachefile/fakeip.go` 全文没有任何 TTL / LRU /
/// 逐出机制，`FakeIPStore` 只 `Put`、`FakeIPLoad` 只 `Get`；一条映射一直有效，直到那个地址被
/// 再次分配、或整表 `FakeIPReset`。所以本常量**削不掉错误本身的寿命**。
///
/// 它削的是**客户端相信旧映射的时长**：错配成立的条件是「内核重新发放了地址 X，而此时仍有
/// 客户端相信 X 属于旧域名」。TTL 越短，客户端越早回来复查、越早改信新映射。600 秒意味着最长
/// 十分钟（且 `ipconfig /flushdns` 够不到 Chrome 自有的 HostResolver，用户无法自救）。
///
/// **对不重新解析的流量零收益**：已建立的长连接（WebSocket / HTTP2 keep-alive / IM）不会再发
/// DNS 查询，本常量对它们完全够不到。这是它的天花板，不是实现缺陷。
///
/// # 为什么是这个量级而不是 1 或 60
///
/// fakeip 应答是**本地合成**，重查不产生任何外部往返，成本只有一次 TUN → sing-box 的本地查询；
/// 所以下界不由成本决定，而由「别把客户端解析器打成忙等」决定。5 秒在两侧都留了余量。
///
/// # 射程边界（未验的那一格）
///
/// 两级证据，别混用：
/// - **固定内核接受该字段**：本仓实测，正负对照俱全（见 `singbox/dns.rs` 的 `rewrite_ttl` 文档）。
/// - **下发路径已在源码层走通**：`dns/router.go:318-319`/`:397-399` 对 fakeip 强制
///   `options.DisableCache = true`，而 `dns/client.go:304` 的 `applyResponseOptions` 在
///   `disableCache` 为真时**仍然执行** ⇒ TTL 改写不会被「不进缓存」这条旁路吃掉。
/// - **仍未验**：运行期实际下发的 TTL 是不是 5。要真机 `dig`/`nslookup` 看应答里的 TTL 才算数。
///
/// 这条只削客户端的陈旧信念时长，**不修根因**。根因是「Windows 硬杀 ⇒ `Store.Close()` 不执行 ⇒
/// 计数器回退」。曾试过在 Windows 上关 `store_fakeip` 来「结构性消灭错配」，**已证伪并回退**：
/// 陈旧信念在客户端，清空内核表清不掉它；反而毁掉 `dns/transport/fakeip/store.go:107-118` 里
/// `Create` 的地址复用（命中已有域名即返回原地址、不推进计数器），以及未被重发地址的正确反查。
/// 取证见 `~/docs/polaris/design/polaris-fakeip-347-crosscheck-2026-08-10.md`。
///
/// # 取值 60（2026-08-11 由 5 上调，用户裁定）
///
/// 上调**放宽**了错配暴露窗口（客户端最长 60 秒仍持有旧映射，原为 5 秒），换来的是客户端重查频率
/// 降到 1/12。两侧都不是安全性判断：合成应答是本地生成、重查零外部往返，所以 5 与 60 的差别只在
/// 「本地查询次数」与「陈旧信念时长」之间取舍，不影响碰撞发生率本身（那由内核侧地址复用决定）。
/// **上界仍远低于内核默认的 600s**，方向没变。
const FAKEIP_REWRITE_TTL: u32 = 60;

/// 域名 → `[精确域名, ".域名"(后缀匹配)]`：同时覆盖 exact 与 subdomain（sing-box domain_suffix 语义）。
/// 上游 `withDotPrefix`。
fn with_dot_prefix(d: &str) -> Vec<String> {
    vec![d.to_string(), format!(".{d}")]
}

/// P4b 内部预留 tag：tailscale 按名解析 DNS server 的固定 tag。不与节点 tag 撞车。
/// 上游 `TS_NAME_DNS_TAG`。
const TS_NAME_DNS_TAG: &str = "dns-tailscale";
pub(crate) const NODE_DOMAINS_RULE_SET_TAG: &str = "node-domains";

/// rule1 的节点域名：#57 全量化，遍历【全部】节点的 address + tlsSettings.serverName（过滤 IP 字面量）。
pub(crate) fn node_domains(config: &UserConfig) -> Vec<String> {
    let node_domains_set: std::collections::BTreeSet<String> = config
        .servers
        .iter()
        .flat_map(|s| {
            let mut ds: Vec<String> = Vec::new();
            if !s.address.is_empty() {
                ds.push(s.address.clone());
            }
            if let Some(sn) = s.tls_settings.as_ref().and_then(|t| t.server_name.as_ref()) {
                ds.push(sn.clone());
            }
            ds
        })
        .collect();
    node_domains_set
        .into_iter()
        .filter(|d| !d.is_empty() && !is_ipv4_host(d) && !is_ipv6_host(d))
        .collect()
}

/// 内网与反向解析命名空间；裸后缀同时匹配 apex 和子域名。
const INTERNAL_DNS_SUFFIXES: &[&str] = &["arpa", "lan", "home.arpa", "home", "internal"];

/// 自动选取非公网 LAN DNS 时跳过 Tailscale 的专用地址，避免将 MagicDNS 用作通用兜底。
pub fn is_lan_dns_ip(value: &str) -> bool {
    match value.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            ip.is_private()
                || (ip.octets()[0] == 100
                    && (64..=127).contains(&ip.octets()[1])
                    && !cidr_contains(TAILNET_MAGICDNS_V4, value))
        }
        Ok(std::net::IpAddr::V6(ip)) => {
            ip.is_unique_local() && !cidr_contains(TAILNET_MAGICDNS_V6, value)
        }
        Err(_) => false,
    }
}

#[derive(Default, Clone)]
struct DnsEffectMatcher {
    all_of: Vec<DnsEffectMatcher>,
    domains: Vec<String>,
    suffixes: Vec<String>,
    keywords: Vec<String>,
    regexes: Vec<String>,
    rule_sets: Vec<String>,
}

impl DnsEffectMatcher {
    fn is_empty(&self) -> bool {
        self.all_of.is_empty()
            && self.domains.is_empty()
            && self.suffixes.is_empty()
            && self.keywords.is_empty()
            && self.regexes.is_empty()
            && self.rule_sets.is_empty()
    }
}

fn dns_rule_from_matcher(matcher: DnsEffectMatcher) -> DnsRule {
    if !matcher.all_of.is_empty() {
        return DnsRule {
            type_field: Some("logical".into()),
            mode: Some("and".into()),
            rules: Some(
                matcher
                    .all_of
                    .into_iter()
                    .map(dns_rule_from_matcher)
                    .collect(),
            ),
            ..Default::default()
        };
    }
    DnsRule {
        rule_set: if matcher.rule_sets.is_empty() {
            None
        } else if matcher.rule_sets.len() == 1 {
            Some(OneOrMany::One(matcher.rule_sets[0].clone()))
        } else {
            Some(OneOrMany::Many(matcher.rule_sets))
        },
        domain: (!matcher.domains.is_empty()).then_some(matcher.domains),
        domain_suffix: (!matcher.suffixes.is_empty()).then_some(matcher.suffixes),
        domain_keyword: (!matcher.keywords.is_empty()).then_some(matcher.keywords),
        domain_regex: (!matcher.regexes.is_empty()).then_some(matcher.regexes),
        ..Default::default()
    }
}

fn dns_action_uses_fake_ip(action: &DnsPolicyAction) -> bool {
    match action {
        DnsPolicyAction::FakeIp => true,
        DnsPolicyAction::HostsFirst { fallback, .. } => dns_action_uses_fake_ip(fallback),
        _ => false,
    }
}

/// `followRouteDefault` 动作解出的 DNS 资源 id（按规则的流量去向取默认解析器）。
///
/// 单点：DNS builder 与 `network_env`（判「动作是否用到内置 `builtin-netenv-dhcp`」）共用，
/// 两处各写一份会让「为它生成 dns-netenv」与「规则真正路由到哪」悄悄分叉。
pub(crate) fn follow_route_default_server_id(
    route_action: Option<RuleAction>,
    defaults: Option<&DnsPolicyDefaults>,
) -> &str {
    if route_action == Some(RuleAction::Proxy) {
        defaults
            .map(|value| value.proxy_server_id.as_str())
            .filter(|id| !id.is_empty())
            .unwrap_or("builtin-remote")
    } else {
        defaults
            .map(|value| value.direct_server_id.as_str())
            .filter(|id| !id.is_empty())
            .unwrap_or("builtin-domestic")
    }
}

#[allow(clippy::too_many_arguments)]
fn append_dns_policy_action(
    out: &mut Vec<DnsRule>,
    matcher: DnsEffectMatcher,
    action: &DnsPolicyAction,
    route_action: Option<RuleAction>,
    defaults: Option<&DnsPolicyDefaults>,
    groups: &[DnsServerGroup],
    emitted_server_tags: &BTreeSet<String>,
    enable_fake_ip: bool,
    rule_id: &str,
    log: fn(LogLevel, &str),
) {
    let push_server = |out: &mut Vec<DnsRule>, matcher: DnsEffectMatcher, server_id: &str| {
        let tag = dns_server_tag(server_id);
        if !emitted_server_tags.contains(&tag) {
            log(
                LogLevel::Warn,
                &format!("DNS_SERVER_REF_MISSING:{rule_id}:{server_id}"),
            );
            return;
        }
        let mut rule = dns_rule_from_matcher(matcher);
        rule.action = Some("route".into());
        rule.server = Some(tag);
        out.push(rule);
    };

    match action {
        DnsPolicyAction::Server { server_id } => push_server(out, matcher, server_id),
        DnsPolicyAction::FollowRouteDefault => {
            push_server(
                out,
                matcher,
                follow_route_default_server_id(route_action, defaults),
            );
        }
        DnsPolicyAction::FakeIp => {
            if !enable_fake_ip {
                log(
                    LogLevel::Warn,
                    &format!("DNS_EFFECT_FAKEIP_DISABLED:{rule_id}"),
                );
                return;
            }
            let mut rule = dns_rule_from_matcher(matcher);
            let query_types = Some(vec!["A".into(), "AAAA".into()]);
            if let Some(children) = rule.rules.as_mut() {
                children.push(DnsRule {
                    query_type: query_types,
                    ..Default::default()
                });
            } else {
                rule.query_type = query_types;
            }
            rule.action = Some("route".into());
            rule.server = Some("fakeip".into());
            out.push(rule);
        }
        DnsPolicyAction::HostsFirst {
            hosts_server_id,
            fallback,
        } => {
            let hosts_tag = dns_server_tag(hosts_server_id);
            if !emitted_server_tags.contains(&hosts_tag) {
                log(
                    LogLevel::Warn,
                    &format!("DNS_SERVER_REF_MISSING:{rule_id}:{hosts_server_id}"),
                );
                return;
            }
            let mut hosts_rule = dns_rule_from_matcher(matcher.clone());
            let preferred_by = Some(vec![hosts_tag.clone()]);
            if let Some(children) = hosts_rule.rules.as_mut() {
                children.push(DnsRule {
                    preferred_by,
                    ..Default::default()
                });
            } else {
                hosts_rule.preferred_by = preferred_by;
            }
            hosts_rule.action = Some("route".into());
            hosts_rule.server = Some(hosts_tag);
            out.push(hosts_rule);
            append_dns_policy_action(
                out,
                matcher,
                fallback,
                route_action,
                defaults,
                groups,
                emitted_server_tags,
                enable_fake_ip,
                rule_id,
                log,
            );
        }
        DnsPolicyAction::Reject { method } => {
            let mut rule = dns_rule_from_matcher(matcher);
            rule.action = Some("reject".into());
            rule.method = Some(
                match method {
                    DnsRejectMethod::Default => "default",
                    DnsRejectMethod::Drop => "drop",
                }
                .into(),
            );
            rule.no_drop = (*method == DnsRejectMethod::Default).then_some(true);
            out.push(rule);
        }
        DnsPolicyAction::Predefined {
            rcode,
            answer,
            ns,
            extra,
        } => {
            let mut rule = dns_rule_from_matcher(matcher);
            rule.action = Some("predefined".into());
            rule.rcode = Some(rcode.clone());
            rule.answer = (!answer.is_empty()).then_some(answer.clone());
            rule.ns = (!ns.is_empty()).then_some(ns.clone());
            rule.extra = (!extra.is_empty()).then_some(extra.clone());
            out.push(rule);
        }
        DnsPolicyAction::Group { group_id } => {
            let Some(group) = groups
                .iter()
                .find(|group| group.id == *group_id && group.enabled)
            else {
                log(
                    LogLevel::Warn,
                    &format!("DNS_GROUP_REF_MISSING:{rule_id}:{group_id}"),
                );
                return;
            };
            let members: Vec<_> = group
                .members
                .iter()
                .map(|id| dns_server_tag(id))
                .filter(|tag| emitted_server_tags.contains(tag))
                .collect();
            push_evaluate_chain(
                out,
                &dns_rule_from_matcher(matcher.clone()),
                &members,
                group.mode == DnsServerGroupMode::Race,
                &["NOERROR"],
                "dns-eval-",
            );
            if let Some(fallback) = group.fallback_server_id.as_deref() {
                push_server(out, matcher, fallback);
            }
        }
    }
}

/// DNS Server Group 的 evaluate→respond 链（Fallback / Race）；LAN 回退复用同一形态。
///
/// `base` 携带匹配条件与查询选项。respond 不复制匹配条件（靠 match_response 与本份 evaluate
/// 联动），只继承 resolver_policy 以留在同一作用域；`rcodes` 中每个响应码各发一条 respond，其余
/// 结果落到下一级。tag 按 `out` 的发射位置分配：同一序列只追加（跨规则、OR/环境变体与 fallback），
/// `prefix` 区分互不相干的序列，绝不按可复用的组 ID 分配。
fn push_evaluate_chain(
    out: &mut Vec<DnsRule>,
    base: &DnsRule,
    servers: &[String],
    race: bool,
    rcodes: &[&str],
    prefix: &str,
) {
    for (index, server) in servers.iter().enumerate() {
        let response_tag = format!("{prefix}{}", out.len());
        let mut evaluate = base.clone();
        evaluate.action = Some("evaluate".into());
        evaluate.server = Some(server.clone());
        evaluate.tag = Some(response_tag.clone());
        if race && index > 0 {
            evaluate.speculative = Some(true);
        }
        out.push(evaluate);

        for rcode in rcodes {
            out.push(DnsRule {
                resolver_policy: base.resolver_policy.clone(),
                action: Some("respond".into()),
                match_response: Some(serde_json::Value::String(response_tag.clone())),
                response_rcode: Some((*rcode).into()),
                race: race.then_some(true),
                ..Default::default()
            });
        }
    }
}

/// 剪枝删掉 evaluate 后，match_response 仍指向其 tag 的 respond 会让内核以 `undefined evaluate tag`
/// 整核 FATAL（主规则与 policy 组同校验）；与被剪的 evaluate 一并删除。
pub(crate) fn retain_bound_responds(rules: &mut Vec<DnsRule>) {
    let tags: BTreeSet<String> = rules
        .iter()
        .filter(|rule| rule.action.as_deref() == Some("evaluate"))
        .filter_map(|rule| rule.tag.clone())
        .collect();
    rules.retain(|rule| {
        rule.match_response
            .as_ref()
            .and_then(|tag| tag.as_str())
            .is_none_or(|tag| tags.contains(tag))
    });
}

/// dns-lan 回退链里 dns-domestic 的 evaluate 超时（毫秒）：用户 DNS 超时与 3s 取小，未设为 3s。
/// direct 出站 policy 的总预算按「domestic + dns-lan」各一份计。
pub fn lan_fallback_timeout_ms(config: &UserConfig) -> i64 {
    config
        .dns_config
        .as_ref()
        .and_then(|dns| dns.dns_timeout_ms)
        .filter(|n| n.is_finite() && *n > 0.0)
        .map_or(3000, |n| (n.round() as i64).clamp(1, 3000))
}

/// direct 出站的 resolver policy：dns-domestic 失败时回退 dns-lan（仅 dns-lan 存在时生成）。
pub const DIRECT_LAN_FALLBACK_POLICY: &str = "direct-lan-fallback";

// ───────────────────────── 依赖注入 ─────────────────────────

/// buildDnsConfig 依赖注入（实例态 / 路径 / FS 检查 / 平台）。
///
/// 对齐 上游 `buildDnsConfig` 入参中所有非 config、非 idToTagMap 的运行时态：
/// - `lan_resolver_for_dns`：lanResolverForDns 值（决定是否建 dns-lan）。
/// - `pending_endpoints`：本轮实际发射的 endpoint（tailnet 按名解析 gate 用）。
/// - `log`：日志回调（注入 ProxyManager.logToManager）。
/// - `selected_server_tag`：当前选中节点 tag（dns-remote detour / dns-probe-exit-proxy detour）。
/// - `node_dns_decoy_override`：可选 decoy CIDR 覆盖清单原文。
/// - `probe_pool_ports`：主核测速探测池端口数（K 个 dns-probe-exit-k）。
/// - `probe_proxy_port`：出口伴测 / 出口 IP 探测端口（>0 = 就绪）。
/// - `platform`：运行平台（process.platform；neighbor match + win32 死环判断）。
/// - `custom_rules_dir`：getCustomRulesDir 路径（对拍固定假路径）。
/// - `runtime_rules_dir`：getRuntimeRulesDir 路径（对拍固定假路径）。
/// - `is_valid_srs_fn`：FS 存在性 + SRS 魔数检查（对拍 fixture 注入固定值；兼 .dns.json existsSync）。
#[derive(Debug, Clone)]
pub struct DnsConfigDeps {
    pub neighbor_dns_fallback: bool,
    pub proxy_dns_by_route: bool,
    pub encrypted_dns_fallback: bool,
    pub lan_resolver_for_dns: Option<String>,
    pub pending_endpoints: Vec<Endpoint>,
    pub log: fn(LogLevel, &str),
    pub selected_server_tag: String,
    pub node_dns_decoy_override: Option<String>,
    pub probe_pool_ports: Vec<u16>,
    pub probe_proxy_port: Option<u16>,
    pub platform: String,
    pub custom_rules_dir: String,
    pub runtime_rules_dir: String,
    pub rule_resources_path: String,
    /// 内置 geo 二进制 `.srs` 的存在性 + SRS 魔数检查（builtin rule_set fail-closed）。
    pub is_valid_srs_fn: fn(&str) -> bool,
    /// L3 ext 外化 `<base>.dns.json`（JSON source）存在性检查（`existsSync` 等价）。
    /// **绝不复用 `is_valid_srs_fn`**：JSON 无 SRS 魔数，复用会使「落盘后 DNS ext 分支」100% 不可达。
    /// 生产默认注入 [`crate::builder::custom_rule_files::ext_rule_file_exists`]；对拍 fixture 注入固定值。
    pub exists_fn: fn(&str) -> bool,
    /// 本次会话 dhcp transport 已被运行时剔除（spec R4，见
    /// [`crate::builder::network_env::ProbeFacts::dhcp_suppressed`]）。
    pub netenv_dhcp_suppressed: bool,
}

impl DnsConfigDeps {
    /// 判定内置 DHCP DNS 解析器是否可用的本机输入，与 `generate` 同源。
    fn probe_facts(&self, config: &UserConfig) -> ProbeFacts {
        ProbeFacts {
            platform: Platform::parse(&self.platform),
            // 与 generate 步骤 6 同源：Android/iOS 只走 TUN，即使磁盘仍存 systemProxy 缺省值。
            tun: config
                .proxy_mode_type
                .effective_on(Platform::parse(&self.platform))
                .is_tun(),
            dhcp_suppressed: self.netenv_dhcp_suppressed,
        }
    }
    fn log_warn(&self, msg: &str) {
        (self.log)(LogLevel::Warn, msg);
    }
    fn log_info(&self, msg: &str) {
        (self.log)(LogLevel::Info, msg);
    }
}

/// 默认国内 ParsedDnsServer（上游 `DEFAULT_DOMESTIC`）。doh.pub DoH。
fn default_domestic() -> ParsedDnsServer {
    ParsedDnsServer {
        server_type: DnsServerType::Https,
        server: "doh.pub".to_string(),
        port: 443,
        path: Some("/dns-query".to_string()),
        is_domain: true,
    }
}

/// 默认境外 ParsedDnsServer（上游 `DEFAULT_FOREIGN`）。dns.google DoH。
fn default_foreign() -> ParsedDnsServer {
    ParsedDnsServer {
        server_type: DnsServerType::Https,
        server: "dns.google".to_string(),
        port: 443,
        path: Some("/dns-query".to_string()),
        is_domain: true,
    }
}

/// 取 proxy_mode 小写字符串。上游 `(config.proxyMode || 'smart').toLowerCase()`。
/// ProxyMode 默认 Smart，故恒非空。
fn proxy_mode_str(config: &UserConfig) -> &'static str {
    match config.proxy_mode {
        crate::user_config::ProxyMode::Smart => "smart",
        crate::user_config::ProxyMode::Global => "global",
        crate::user_config::ProxyMode::Direct => "direct",
    }
}

fn fake_ip_enabled(config: &UserConfig) -> bool {
    if config.config_schema_version.unwrap_or(0) < 2 {
        return uses_fake_ip(config.dns_config.as_ref().and_then(|d| d.enable_fake_ip));
    }
    config
        .dns_defaults
        .as_ref()
        .and_then(|defaults| defaults.unmatched_action.as_ref())
        .is_some_and(dns_action_uses_fake_ip)
        || config.effective_dns_rules().iter().any(|rule| {
            rule.dns_effect()
                .and_then(|effect| effect.action)
                .as_ref()
                .is_some_and(dns_action_uses_fake_ip)
        })
}

fn generated_dns_default(
    config: &UserConfig,
    fake_ip_enabled: bool,
) -> Option<(Option<&DnsPolicyAction>, bool)> {
    let action = (config.config_schema_version.unwrap_or(0) >= 2)
        .then(|| config.dns_defaults.as_ref()?.unmatched_action.as_ref())
        .flatten();
    if config.proxy_mode == ProxyMode::Direct && action.is_none() {
        return None;
    }
    let fake_ip_default = action.map_or(fake_ip_enabled, |action| {
        matches!(action, DnsPolicyAction::FakeIp)
    });
    Some((action, fake_ip_default))
}

/// Expected region classifiers, before checking whether their files are present.
pub(super) fn default_region_dns_geo_tags(config: &UserConfig) -> Vec<String> {
    if generated_dns_default(config, fake_ip_enabled(config)).is_some_and(|(_, fake_ip_default)| {
        config.proxy_mode == ProxyMode::Smart || fake_ip_default
    }) {
        let region = effective_region_routing(config.region_routing.as_ref());
        region_local_geo(&region.region).map_or_else(Vec::new, |geo| geo.geosite)
    } else {
        Vec::new()
    }
}

/// 由解析结果构造用户 DNS server（上游 `buildUserDns`）。
/// 域名型 DNS 需 domain_resolver 引导解析；DoH 带 path；remote 走代理 detour。
fn build_user_dns(tag: &str, p: &ParsedDnsServer, detour: Option<&str>) -> DnsServer {
    DnsServer {
        tag: tag.to_string(),
        type_field: Some(p.server_type.kind().as_str().into()),
        server: Some(p.server.clone()),
        server_port: Some(p.port),
        path: p
            .server_type
            .kind()
            .is_doh()
            .then(|| OneOrMany::One(p.path.clone().unwrap_or_else(|| "/dns-query".into()))),
        predefined: None,
        // 域名型 → dns-bootstrap 引导（isDomain）。
        domain_resolver: if p.is_domain {
            Some(BootstrapResolver::Tag(DNS_BOOTSTRAP_TAG.into()))
        } else {
            None
        },
        detour: detour.map(|s| s.to_string()),
        endpoint: None,
        accept_search_domain: None,
        accept_default_resolvers: None,
        neighbor_domain: None,
        address: None,
        address_resolver: None,
        inet4_range: None,
        inet6_range: None,
    }
}

/// 一等 DNS Server 资源 → sing-box transport。坏引用 fail-closed 返回 None，由调用方记录 warn。
fn build_resource_dns(
    resource: &DnsServerResource,
    id_to_tag_map: &BTreeMap<String, String>,
    selected_server_tag: &str,
) -> Option<DnsServer> {
    if !resource.enabled || resource.id.trim().is_empty() {
        return None;
    }
    let tag = dns_server_tag(&resource.id);
    if resource.kind == DnsServerKind::Hosts {
        let predefined = (!resource.predefined.is_empty()).then(|| {
            resource
                .predefined
                .iter()
                .map(|(name, values)| {
                    let value = if values.len() == 1 {
                        OneOrMany::One(values[0].clone())
                    } else {
                        OneOrMany::Many(values.clone())
                    };
                    (name.clone(), value)
                })
                .collect()
        });
        return Some(DnsServer {
            tag,
            type_field: Some("hosts".into()),
            server: None,
            server_port: None,
            path: (!resource.paths.is_empty()).then(|| {
                if resource.paths.len() == 1 {
                    OneOrMany::One(resource.paths[0].clone())
                } else {
                    OneOrMany::Many(resource.paths.clone())
                }
            }),
            predefined,
            domain_resolver: None,
            detour: None,
            endpoint: None,
            accept_search_domain: None,
            accept_default_resolvers: None,
            neighbor_domain: None,
            address: None,
            address_resolver: None,
            inet4_range: None,
            inet6_range: None,
        });
    }
    if resource.kind == DnsServerKind::Local {
        return Some(DnsServer {
            tag,
            type_field: Some("local".into()),
            server: None,
            server_port: None,
            path: None,
            predefined: None,
            domain_resolver: None,
            detour: None,
            endpoint: None,
            accept_search_domain: None,
            accept_default_resolvers: None,
            neighbor_domain: None,
            address: None,
            address_resolver: None,
            inet4_range: None,
            inet6_range: None,
        });
    }

    let endpoint = resource.endpoint.as_ref()?;
    if endpoint.host.trim().is_empty() {
        return None;
    }
    let host = if resource.kind.uses_quic() {
        crate::user_config::ip::strip_brackets(&endpoint.host)
    } else {
        &endpoint.host
    };
    let ip_literal = if resource.kind.uses_quic() {
        host.parse::<std::net::IpAddr>().is_ok()
    } else {
        is_ipv4_host(host) || is_ipv6_host(host)
    };
    let domain_resolver = if ip_literal {
        None
    } else {
        resource
            .bootstrap_server_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .map(dns_server_tag)
    };
    if !ip_literal && domain_resolver.is_none() {
        return None;
    }
    let detour = match &resource.outbound {
        DnsServerOutbound::Direct => {
            if matches!(resource.id.as_str(), "builtin-domestic") {
                None
            } else {
                Some("direct".to_string())
            }
        }
        DnsServerOutbound::CurrentExit => Some(selected_server_tag.to_string()),
        DnsServerOutbound::Node { node_id } => Some(id_to_tag_map.get(node_id)?.clone()),
    };
    Some(DnsServer {
        tag,
        type_field: Some(resource.kind.as_str().into()),
        server: Some(host.to_owned()),
        server_port: endpoint.port.or(resource.kind.default_port()),
        path: resource
            .kind
            .is_doh()
            .then(|| OneOrMany::One(endpoint.path.clone().unwrap_or_else(|| "/dns-query".into()))),
        predefined: None,
        domain_resolver: domain_resolver.map(BootstrapResolver::Tag),
        detour,
        endpoint: None,
        accept_search_domain: None,
        accept_default_resolvers: None,
        neighbor_domain: None,
        address: None,
        address_resolver: None,
        inet4_range: None,
        inet6_range: None,
    })
}

// ───────────────────────── 主函数 ─────────────────────────

/// sing-box DNS 配置生成。上游 `buildDnsConfig`（659 行）1:1 移植。
///
/// 纯函数 + 依赖注入：所有实例态（lanResolverForDns/pendingEndpoints/路径/FS）经 `deps` 传入。
/// 输出 DnsConfig（servers + rules + final + strategy + 可选 reverse_mapping/optimistic/timeout）。
pub fn build_dns_config(
    config: &UserConfig,
    id_to_tag_map: &BTreeMap<String, String>,
    deps: &DnsConfigDeps,
) -> DnsConfig {
    let network_env = NetworkEnv::new(&config.network_profiles, &deps.probe_facts(config));
    let proxy_mode = proxy_mode_str(config);

    // 获取用户 DNS 配置，不存在则使用默认值（上游 `userDnsConfig = config.dnsConfig || {...}`）。
    // 仅读用到的字段；缺省值与 Polaris 内联对象一致。
    let (domestic_dns, foreign_dns, optimistic_cache, dns_timeout_ms, resolve_node_domains_ahead) =
        match &config.dns_config {
            Some(d) => (
                d.domestic_dns.as_deref(),
                d.foreign_dns.as_deref(),
                d.optimistic_cache,
                d.dns_timeout_ms,
                d.resolve_node_domains_ahead,
            ),
            None => (None, None, None, None, None),
        };

    // v2 由默认动作/任一规则动作派生；未迁移配置继续使用 legacy enableFakeIp。
    let enable_fake_ip = fake_ip_enabled(config);

    // Only legacy configs use these text endpoints. Explicit QUIC inputs
    // have already passed validation at the full generator entry.
    let structured_dns = config.config_schema_version.unwrap_or(0) >= 2;
    let domestic = parse_dns_server_spec(domestic_dns).unwrap_or_else(default_domestic);
    let foreign = parse_dns_server_spec(foreign_dns).unwrap_or_else(default_foreign);
    if !structured_dns && domestic_dns.is_some() && parse_dns_server_spec(domestic_dns).is_none() {
        deps.log_warn(&format!(
            "国内 DNS 无法解析，已回退默认 doh.pub: {}",
            domestic_dns.unwrap_or("")
        ));
    }
    if !structured_dns && foreign_dns.is_some() && parse_dns_server_spec(foreign_dns).is_none() {
        deps.log_warn(&format!(
            "境外 DNS 无法解析，已回退默认 dns.google: {}",
            foreign_dns.unwrap_or("")
        ));
    }

    // sing-box 1.13+ 新格式：每个 server 必须有显式 type 字段。
    //
    // 关键架构说明（Polaris 注释保留意图）：
    // - 在 TUN 下，Windows 的系统 DNS (svchost) 发出的解析请求会被 TUN 劫持。如果该系统 DNS 配置为公共 IP，
    //   此时 type: 'local' 就会进入死循环。
    // - Bootstrap 是第三个显式内置资源；运行时不再持有任何隐藏端点。
    let mut dns_servers: Vec<DnsServer> = Vec::new();
    let bootstrap = config
        .dns_servers
        .iter()
        .find(|server| server.id == BUILTIN_BOOTSTRAP_DNS_ID)
        .filter(|server| is_valid_bootstrap_dns_resource(server))
        .and_then(|server| build_resource_dns(server, id_to_tag_map, &deps.selected_server_tag));
    if let Some(bootstrap) = bootstrap {
        dns_servers.push(bootstrap);
    } else {
        deps.log_warn("Bootstrap DNS 配置无效或缺失，依赖域名端点的 DNS Server 将无法生成");
    }
    dns_servers.extend(vec![
        // 节点域名解析器可选档（#57，DNSPod IP-DoH）：1.12.12.12:443。恒加进 servers（未被引用零成本）。
        DnsServer {
            tag: "dns-node".into(),
            type_field: Some("https".into()),
            server: Some("1.12.12.12".into()),
            server_port: Some(443),
            path: Some(OneOrMany::One("/dns-query".into())),
            predefined: None,
            domain_resolver: None,
            detour: None,
            endpoint: None,
            accept_search_domain: None,
            accept_default_resolvers: None,
            neighbor_domain: None,
            address: None,
            address_resolver: None,
            inet4_range: None,
            inet6_range: None,
        },
        // 兼容性和兜底的系统 DNS。
        DnsServer {
            tag: "dns-local".into(),
            type_field: Some("local".into()),
            server: None,
            server_port: None,
            path: None,
            predefined: None,
            domain_resolver: None,
            detour: None,
            endpoint: None,
            accept_search_domain: None,
            accept_default_resolvers: None,
            neighbor_domain: None,
            address: None,
            address_resolver: None,
            inet4_range: None,
            inet6_range: None,
        },
    ]);

    // schema v2+ 以结构化资源为权威；legacy 配置仍以 domesticDns/foreignDns 为权威。
    // `UserConfig` 的 serde 默认会补三个内置资源，不能因此盖掉尚未经 store 迁移的旧字段值。
    let builtin_domestic = structured_dns
        .then(|| {
            config
                .dns_servers
                .iter()
                .find(|server| server.id == BUILTIN_DOMESTIC_DNS_ID)
                .and_then(|server| {
                    build_resource_dns(server, id_to_tag_map, &deps.selected_server_tag)
                })
        })
        .flatten();
    dns_servers
        .push(builtin_domestic.unwrap_or_else(|| build_user_dns("dns-domestic", &domestic, None)));
    let builtin_remote = structured_dns
        .then(|| {
            config
                .dns_servers
                .iter()
                .find(|server| server.id == BUILTIN_REMOTE_DNS_ID)
                .and_then(|server| {
                    build_resource_dns(server, id_to_tag_map, &deps.selected_server_tag)
                })
        })
        .flatten();
    dns_servers.push(builtin_remote.unwrap_or_else(|| {
        build_user_dns("dns-remote", &foreign, Some(&deps.selected_server_tag))
    }));

    let mut emitted_resource_tags: BTreeSet<String> = dns_servers
        .iter()
        .map(|server| server.tag.clone())
        .collect();
    for resource in config.dns_servers.iter().filter(|server| {
        !matches!(
            server.id.as_str(),
            BUILTIN_DOMESTIC_DNS_ID | BUILTIN_REMOTE_DNS_ID | BUILTIN_BOOTSTRAP_DNS_ID
        )
    }) {
        match build_resource_dns(resource, id_to_tag_map, &deps.selected_server_tag) {
            Some(server) if emitted_resource_tags.insert(server.tag.clone()) => {
                dns_servers.push(server);
            }
            Some(_) => deps.log_warn(&format!("DNS Server tag 重复，已跳过: {}", resource.id)),
            None if resource.enabled => deps.log_warn(&format!(
                "DNS Server 配置或引用无效，已跳过: {}",
                resource.id
            )),
            None => {}
        }
    }

    // §15 主核测速探测池 DNS server：K 个 dns-probe-exit-k（223.5.5.5 over DoH:443，detour=probe-selector-k）。
    for (k, _port) in deps.probe_pool_ports.iter().enumerate() {
        dns_servers.push(DnsServer {
            tag: format!("dns-probe-exit-{k}"),
            type_field: Some("https".into()),
            server: Some("223.5.5.5".into()),
            server_port: Some(443),
            path: Some(OneOrMany::One("/dns-query".into())),
            predefined: None,
            domain_resolver: None,
            detour: Some(format!("probe-selector-{k}")),
            endpoint: None,
            accept_search_domain: None,
            accept_default_resolvers: None,
            neighbor_domain: None,
            address: None,
            address_resolver: None,
            inet4_range: None,
            inet6_range: None,
        });
    }

    // V37 出口伴测 / 出口 IP 探测专用出口 DNS（§17.5）：223.5.5.5 over DoH:443，detour=selectedServerTag。
    // 仅 probe-proxy-in 就绪时注入（probeProxyPort > 0）。
    if deps.probe_proxy_port.unwrap_or(0) > 0 {
        dns_servers.push(DnsServer {
            tag: "dns-probe-exit-proxy".into(),
            type_field: Some("https".into()),
            server: Some("223.5.5.5".into()),
            server_port: Some(443),
            path: Some(OneOrMany::One("/dns-query".into())),
            predefined: None,
            domain_resolver: None,
            detour: Some(deps.selected_server_tag.clone()),
            endpoint: None,
            accept_search_domain: None,
            accept_default_resolvers: None,
            neighbor_domain: None,
            address: None,
            address_resolver: None,
            inet4_range: None,
            inet6_range: None,
        });
    }

    // Saved LAN neighbor suffixes only participate while TUN owns takeover.
    let tun = config
        .proxy_mode_type
        .effective_on(Platform::parse(&deps.platform))
        .is_tun();
    if is_source_device_match_supported(&deps.platform) && tun {
        let neighbor_domains: Vec<String> = dedupe(
            config
                .tun_config
                .as_ref()
                .and_then(|t| t.neighbor_domains.as_ref())
                .map(|v| v.as_slice())
                .unwrap_or(&[])
                .iter()
                .filter_map(|d| normalize_neighbor_domain(Some(d)))
                .collect::<Vec<_>>(),
        );
        if !neighbor_domains.is_empty() {
            if let Some(local) = dns_servers.iter_mut().find(|s| s.tag == "dns-local") {
                local.neighbor_domain = Some(neighbor_domains.clone());
                deps.log_info(&format!(
                    "local DNS 邻居解析后缀: {}",
                    neighbor_domains.join(", ")
                ));
            }
        }
    }

    let encrypted_fallback = tun && deps.encrypted_dns_fallback;
    let lan_resolver = deps
        .lan_resolver_for_dns
        .as_deref()
        .filter(|ip| is_lan_dns_ip(ip));
    // Mobile local transports bind a confirmed physical network. Desktops
    // require the DNS captured before the system resolver was redirected.
    let system_resolver = if lan_resolver.is_some() {
        Some("dns-lan")
    } else if encrypted_fallback
        && matches!(
            Platform::parse(&deps.platform),
            Platform::Android | Platform::Ios
        )
    {
        Some("dns-local")
    } else {
        None
    };
    let encrypted = |server: &DnsServer| {
        matches!(
            server.type_field.as_deref(),
            Some("https" | "h3" | "tls" | "quic")
        )
    };
    if let Some(backup) = system_resolver.filter(|_| encrypted_fallback) {
        for server in dns_servers.iter_mut().filter(|s| encrypted(s)) {
            if matches!(&server.domain_resolver, Some(BootstrapResolver::Tag(tag)) if tag == DNS_BOOTSTRAP_TAG)
            {
                server.domain_resolver = Some(BootstrapResolver::WithFallback {
                    server: DNS_BOOTSTRAP_TAG.into(),
                    bootstrap_fallback: backup.into(),
                });
            }
        }
    }
    // A standby pool can serve eligible TUN clients only. A user-selected
    // dial-time real lookup must never be replaced with a synthetic address.
    let overlaps_pool = |cidr: &String| {
        use crate::user_config::cidr::cidrs_overlap;
        cidrs_overlap(cidr, FAKEIP_INET4_RANGE) || cidrs_overlap(cidr, FAKEIP_INET6_RANGE)
    };
    let temporary_fake_ip = encrypted_fallback
        && config.proxy_mode != ProxyMode::Direct
        // A transient failure must not change the user's explicit exclusions.
        && !(config.bypass_lan != Some(false) && config.bypass_lan_list.iter().flatten().any(overlaps_pool))
        && !(deps.platform != "linux" && config.tun_config.as_ref()
            .and_then(|tun| tun.inbound_exclude_cidrs.as_ref())
            .is_some_and(|ranges| ranges.iter().any(overlaps_pool)))
        && !super::route::uses_dns_connection_resolution(config)
        && generated_dns_default(config, enable_fake_ip).is_some_and(|(_, fake)| !fake);
    let fake_ip_server_position = dns_servers.len();
    let fake_ip_server = || DnsServer {
        tag: "fakeip".into(),
        type_field: Some("fakeip".into()),
        server: None,
        server_port: None,
        path: None,
        predefined: None,
        domain_resolver: None,
        detour: None,
        endpoint: None,
        accept_search_domain: None,
        accept_default_resolvers: None,
        neighbor_domain: None,
        address: None,
        address_resolver: None,
        inet4_range: Some(FAKEIP_INET4_RANGE.to_string()),
        inet6_range: (tun || config.enable_ipv6 == Some(true))
            .then(|| FAKEIP_INET6_RANGE.to_string()),
    };
    if enable_fake_ip {
        // Existing mappings and direct destinations must survive a DNS preference change.
        dns_servers.push(fake_ip_server());
    }

    // 使用已核验的接管前地址；不能用 DHCP transport 忽略该地址，也不能退回系统/公网 DNS。
    if lan_resolver.is_some() {
        dns_servers.push(DnsServer {
            tag: "dns-lan".into(),
            type_field: Some("udp".into()),
            server: lan_resolver.map(str::to_string),
            server_port: None,
            path: None,
            predefined: None,
            domain_resolver: None,
            detour: None,
            endpoint: None,
            accept_search_domain: None,
            accept_default_resolvers: None,
            neighbor_domain: None,
            address: None,
            address_resolver: None,
            inet4_range: None,
            inet6_range: None,
        });
    }

    // 网络场景专用 dhcp transport：只在有规则需要时生成（否则一个字节都不变）。
    // 独立 tag，**不复用 dns-lan**（dns-lan 一旦存在会改写 .lan/.arpa/captive 的解析路径，spec D9）。
    // 保留 id 被用户资源占用时（写入校验本应拦住，N2）tag 已存在：不再重复 push（重复 tag 会整核 FATAL），
    // 环境项对那个非 dhcp 的同名 transport 由类型判据剔除。
    if !emitted_resource_tags.contains(NETENV_DNS_TAG) && netenv_required(config, &network_env) {
        dns_servers.push(DnsServer {
            tag: NETENV_DNS_TAG.into(),
            type_field: Some("dhcp".into()),
            server: None,
            server_port: None,
            path: None,
            predefined: None,
            domain_resolver: None,
            detour: None,
            endpoint: None,
            accept_search_domain: None,
            accept_default_resolvers: None,
            neighbor_domain: None,
            address: None,
            address_resolver: None,
            inet4_range: None,
            inet6_range: None,
        });
        emitted_resource_tags.insert(NETENV_DNS_TAG.to_string());
    }

    // Q1 死循环防护（仅 Windows）：Win TUN strict_route(WFP) 把所有 :53 逼进 TUN；type:local 经 svchost → 进 TUN → ∞。
    // winLoopRisk 解耦（T2）：死环源于 Win strict_route(WFP) + type:local 本身 → 改为「Win + TUN」恒判。
    //
    // 接管方式取**本平台生效值**（[`ProxyModeType::effective_on`]）。这一格今天接不接入结果逐字
    // 相同（合取项写死 `platform == "win32"`，而生效值只对 Android 分叉），接上是为了让
    // 「config-engine 里每一处平台相关的 `proxy_mode_type` 判据都读生效值」成为**没有例外的规则**
    // —— 有例外的规则要靠人逐处复核「这个例外今天还成立吗」，而那正是本批修的那类缺陷的成因。
    let win_loop_risk = deps.platform == "win32" && tun;
    // LAN 与 captive 的解析器选择分开，保留 captive 原有公网连通性策略。
    let internal_resolver_tag = if lan_resolver.is_some() {
        "dns-lan"
    } else if win_loop_risk {
        "dns-domestic"
    } else {
        "dns-local"
    };
    // 银行/U盾公网域名解析器：仅 Win 改 dns-domestic 绕死环；其余 dns-local。
    let bank_resolver_tag = if win_loop_risk {
        "dns-domestic"
    } else {
        "dns-local"
    };

    let enable_ipv6 = config.enable_ipv6.unwrap_or(false);
    let scoped = tun && deps.proxy_dns_by_route;
    let mut dns_config = DnsConfig {
        servers: dns_servers,
        rules: None,
        // 默认使用国内 DNS 解析。
        final_server: Some("dns-domestic".to_string()),
        proxy_ipv4_only: (scoped && !enable_ipv6).then_some(true),
        strategy: Some(
            if scoped || enable_ipv6 {
                "prefer_ipv4"
            } else {
                "ipv4_only"
            }
            .to_string(),
        ),
        fakeip: None,
        // 关 FakeIP：补 reverse_mapping；开 FakeIP 时不加。
        reverse_mapping: if enable_fake_ip { None } else { Some(true) },
        // P2b 乐观 DNS 缓存：仅开关 true 时下发。
        optimistic: if optimistic_cache == Some(true) {
            Some(true)
        } else {
            None
        },
        // P2c DNS 查询超时（Go duration 字符串）：仅有效正毫秒时下发 "<n>ms"。
        // Number.isFinite + > 0 防御性校验，避免 emit "0ms"/NaN。
        timeout: dns_timeout_ms
            .filter(|n| n.is_finite() && *n > 0.0)
            .map(|n| format!("{}ms", n.round() as i64)),
    };
    // .local 与链路本地反查直接用组播，不经过可能已被 TUN 接管的系统解析器。
    let mut mdns = dns_config
        .servers
        .iter()
        .find(|s| s.tag == "dns-local")
        .unwrap()
        .clone();
    let neighbor_server =
        (deps.neighbor_dns_fallback && lan_resolver.is_none() && mdns.neighbor_domain.is_some())
            .then(|| "dns-local".into());
    // Single-label names and the built-in LAN suffixes always keep their guard.
    // Match exactly one host label for each additional valid neighbor suffix.
    let mut lan_domain_regex = vec![r"^[^.]+\.?$".into()];
    if neighbor_server.is_some() {
        lan_domain_regex.extend(dedupe(
            mdns.neighbor_domain
                .iter()
                .flatten()
                .filter(|suffix| suffix.as_str() != "." && is_valid_neighbor_domain(Some(suffix)))
                .map(|suffix| suffix.to_ascii_lowercase())
                .filter(|suffix| !INTERNAL_DNS_SUFFIXES.contains(&&suffix[1..]))
                .map(|suffix| format!(r"(?i)^[^.]+{}\.?$", suffix.replace('.', r"\."))),
        ));
    }
    mdns.tag = "dns-mdns".into();
    mdns.type_field = Some("mdns".into());
    mdns.neighbor_domain = None;
    dns_config.servers.push(mdns);
    // Only the existing no-resolver guard gets a pure neighbor lookup. It
    // still returns SERVFAIL for other names and query types.
    let lan_rules = vec![
        DnsRule {
            domain_suffix: Some(
                [
                    "local",
                    "254.169.in-addr.arpa",
                    "8.e.f.ip6.arpa",
                    "9.e.f.ip6.arpa",
                    "a.e.f.ip6.arpa",
                    "b.e.f.ip6.arpa",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
            ),
            server: Some("dns-mdns".into()),
            ..Default::default()
        },
        DnsRule {
            domain_suffix: Some(
                INTERNAL_DNS_SUFFIXES
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
            ),
            // 单标签主机名同样不应离开本地网络。
            domain_regex: Some(lan_domain_regex),
            server: lan_resolver.map(|_| "dns-lan".into()),
            action: lan_resolver.is_none().then(|| "predefined".into()),
            rcode: lan_resolver.is_none().then(|| "SERVFAIL".into()),
            neighbor_server,
            ..Default::default()
        },
    ];

    let mut dns_rules: Vec<DnsRule> = vec![];

    // Bind the exception at its two call sites. A user rule referencing the
    // same resolver is client traffic and must not inherit this fallback.
    let mut infrastructure = |mut rule: DnsRule| {
        if let (Some(system), Some(server)) = (
            system_resolver.filter(|_| encrypted_fallback),
            rule.server.as_ref(),
        ) {
            if dns_config
                .servers
                .iter()
                .any(|s| &s.tag == server && encrypted(s))
            {
                let mut evaluate = rule.clone();
                evaluate.timeout = Some(format!("{}ms", lan_fallback_timeout_ms(config)));
                push_evaluate_chain(
                    &mut dns_rules,
                    &evaluate,
                    std::slice::from_ref(server),
                    false,
                    &["NOERROR", "NXDOMAIN", "REFUSED"],
                    "dns-infra-eval-",
                );
                rule.server = Some(system.into());
            }
        }
        dns_rules.push(rule);
    };

    // ── rule1：代理服务器域名必须用真实 DNS 解析（避免 FakeIP 劫持死循环）。
    // 域名放进 inline rule_set（定义见 generate.rs 的 DNS rule_set 闭合）：订阅换节点只改
    // `route.rule_set`，DNS 段不变，内核据此不重建 DNS 路由及依赖它的出站。
    let node_domains = node_domains(config);
    if !node_domains.is_empty() {
        // 观测：超大订阅下 rule1 域名规模。
        deps.log_info(&format!(
            "DNS rule1 节点域名规则: {} 个域名",
            node_domains.len()
        ));
        let node_resolver_single = config
            .dns_config
            .as_ref()
            .and_then(|d| d.node_resolver_single.as_deref());
        let node_domain_resolver = config
            .dns_config
            .as_ref()
            .and_then(|d| d.node_domain_resolver.as_deref());
        // 取**本平台生效值**（[`ProxyModeType::effective_on`]）：这个串唯一的消费者是
        // `get_node_resolver_tag` 里的 INV-1 —— `node_resolver_single == "system"` 且 ctx=Rule 时，
        // TUN 下必须强制 `dns-node`（IP-DoH）防递归。Android 上隧道恒在，递归风险与 TUN 档一模一样，
        // 但那里的 `proxy_mode_type` 缺省是 `SystemProxy` ⇒ 照裸值判会退回 `dns-local`，
        // 把防递归那条腿在唯一需要它的平台上关掉。
        let proxy_mode_type_str = match config
            .proxy_mode_type
            .effective_on(Platform::parse(&deps.platform))
        {
            ProxyModeType::Tun => "tun",
            ProxyModeType::SystemProxy => "systemProxy",
            ProxyModeType::Manual => "manual",
        };
        infrastructure(DnsRule {
            rule_set: Some(OneOrMany::One(NODE_DOMAINS_RULE_SET_TAG.into())),
            query_type: None,
            domain: None,
            domain_suffix: None,
            domain_keyword: None,
            domain_regex: None,
            source_mac_address: None,
            source_hostname: None,
            preferred_by: None,
            type_field: None,
            action: None,
            server: Some(get_node_resolver_tag(
                resolve_node_domains_ahead,
                node_resolver_single,
                node_domain_resolver,
                proxy_mode_type_str,
                NodeResolverCtx::Rule,
            )),
            inbound: None,
            disable_cache: None,
            rewrite_ttl: None,
            ..Default::default()
        });
    }

    // 只为显式引用 Bootstrap 的域名端点注入规则；不维护供应商域名硬编码清单。
    let bootstrap_domains: Vec<String> = dedupe(
        config
            .dns_servers
            .iter()
            .filter(|server| {
                server.enabled
                    && server.bootstrap_server_id.as_deref() == Some(BUILTIN_BOOTSTRAP_DNS_ID)
            })
            .filter_map(|server| server.endpoint.as_ref())
            .map(|endpoint| endpoint.host.trim())
            .filter(|host| !host.is_empty() && !is_ipv4_host(host) && !is_ipv6_host(host))
            .map(str::to_string)
            .collect::<Vec<_>>(),
    );
    if !bootstrap_domains.is_empty() && emitted_resource_tags.contains(DNS_BOOTSTRAP_TAG) {
        infrastructure(DnsRule {
            rule_set: None,
            query_type: None,
            domain: Some(bootstrap_domains),
            domain_suffix: None,
            domain_keyword: None,
            domain_regex: None,
            source_mac_address: None,
            source_hostname: None,
            preferred_by: None,
            type_field: None,
            action: None,
            server: Some(DNS_BOOTSTRAP_TAG.into()),
            inbound: None,
            disable_cache: None,
            rewrite_ttl: None,
            ..Default::default()
        });
    }

    // 银行公网域名保留原有平台选择。LAN 规则已在节点/Bootstrap 之前阻止泄漏。
    dns_rules.push(DnsRule {
        domain_suffix: Some(
            DOMESTIC_BANK_AND_STOCK_DOMAINS
                .iter()
                .map(|s| s.to_string())
                .collect(),
        ),
        server: Some(bank_resolver_tag.into()),
        ..Default::default()
    });

    // Keep the existing FakeIP routes when FakeIP is configured. A standby
    // pool uses the same exclusions only to decide whether to fall back.
    let mut temporary_fake_ip_exclusions = Vec::new();
    if (enable_fake_ip || temporary_fake_ip) && config.fake_ip_filter != Some(false) {
        let filter_rules = if enable_fake_ip {
            &mut dns_rules
        } else {
            &mut temporary_fake_ip_exclusions
        };
        match &config.fake_ip_filter_list {
            None => {
                // 默认（未编辑）：与历史逐字节一致。captive→internalResolverTag；ntp/stun→dns-domestic。
                filter_rules.push(DnsRule {
                    rule_set: None,
                    query_type: None,
                    domain: Some(
                        FAKEIP_FILTER_CAPTIVE_DOMAINS
                            .iter()
                            .map(|s| s.to_string())
                            .collect(),
                    ),
                    domain_suffix: None,
                    domain_keyword: None,
                    domain_regex: None,
                    source_mac_address: None,
                    source_hostname: None,
                    preferred_by: None,
                    type_field: None,
                    action: None,
                    server: Some(internal_resolver_tag.into()),
                    inbound: None,
                    disable_cache: None,
                    rewrite_ttl: None,
                    ..Default::default()
                });
                filter_rules.push(DnsRule {
                    rule_set: None,
                    query_type: None,
                    domain: None,
                    domain_suffix: Some(
                        FAKEIP_FILTER_NTP_SUFFIXES
                            .iter()
                            .flat_map(|d| with_dot_prefix(d))
                            .collect(),
                    ),
                    // FAKEIP_FILTER_NTP_STUN_KEYWORDS 是裸子串匹配（domain_keyword）。
                    domain_keyword: Some(
                        FAKEIP_FILTER_NTP_STUN_KEYWORDS
                            .iter()
                            .map(|s| s.to_string())
                            .collect(),
                    ),
                    domain_regex: None,
                    source_mac_address: None,
                    source_hostname: None,
                    preferred_by: None,
                    type_field: None,
                    action: None,
                    server: Some("dns-domestic".into()),
                    inbound: None,
                    disable_cache: None,
                    rewrite_ttl: None,
                    ..Default::default()
                });
            }
            Some(fake_ip_filter_list) => {
                // 用户编辑过的清单：内置 captive 域名仍→internalResolverTag；其余→dns-domestic。
                // ntp/stun 关键字（裸子串、非域名清单项）始终兜底保留。
                let captive_set: std::collections::HashSet<&str> =
                    FAKEIP_FILTER_CAPTIVE_DOMAINS.iter().copied().collect();
                // Older saves and imports can contain whitespace or empty editor rows.
                let domains = fake_ip_filter_list
                    .iter()
                    .filter_map(|domain| normalize_dns_suffix(domain));
                let (captive, others): (Vec<_>, Vec<_>) =
                    domains.partition(|domain| captive_set.contains(domain.as_str()));
                if !captive.is_empty() {
                    filter_rules.push(DnsRule {
                        rule_set: None,
                        query_type: None,
                        domain: Some(captive),
                        domain_suffix: None,
                        domain_keyword: None,
                        domain_regex: None,
                        source_mac_address: None,
                        source_hostname: None,
                        preferred_by: None,
                        type_field: None,
                        action: None,
                        server: Some(internal_resolver_tag.into()),
                        inbound: None,
                        disable_cache: None,
                        rewrite_ttl: None,
                        ..Default::default()
                    });
                }
                if !others.is_empty() {
                    filter_rules.push(DnsRule {
                        rule_set: None,
                        query_type: None,
                        domain: None,
                        domain_suffix: Some(
                            others
                                .into_iter()
                                .flat_map(|domain| {
                                    if domain.starts_with('.') {
                                        vec![domain]
                                    } else {
                                        with_dot_prefix(&domain)
                                    }
                                })
                                .collect(),
                        ),
                        domain_keyword: None,
                        domain_regex: None,
                        source_mac_address: None,
                        source_hostname: None,
                        preferred_by: None,
                        type_field: None,
                        action: None,
                        server: Some("dns-domestic".into()),
                        inbound: None,
                        disable_cache: None,
                        rewrite_ttl: None,
                        ..Default::default()
                    });
                }
                filter_rules.push(DnsRule {
                    rule_set: None,
                    query_type: None,
                    domain: None,
                    domain_suffix: None,
                    domain_keyword: Some(
                        FAKEIP_FILTER_NTP_STUN_KEYWORDS
                            .iter()
                            .map(|s| s.to_string())
                            .collect(),
                    ),
                    domain_regex: None,
                    source_mac_address: None,
                    source_hostname: None,
                    preferred_by: None,
                    type_field: None,
                    action: None,
                    server: Some("dns-domestic".into()),
                    inbound: None,
                    disable_cache: None,
                    rewrite_ttl: None,
                    ..Default::default()
                });
            }
        }
    }

    // ── 统一规则的 DNS 解析效果（effects.dns）。
    //
    // DNS 规则拥有独立集合与顺序，单独编译进 dns.rules；不受 smart/global/direct 门控。
    // route builder 会为同一规则生成非终结 resolve（不指定 server），因此 mixed/SOCKS/TUN 的域名
    // 都回到这里选择解析器。存量 bypassFakeIP 继续由下方兼容块处理，编辑保存后迁入本模型。
    let resource_file_valid = |resource_id: &str| {
        config
            .rule_resources
            .iter()
            .find(|resource| resource.id == resource_id)
            .is_some_and(|resource| {
                let path = format!("{}/{}", deps.rule_resources_path, resource.file_name);
                resource_file_usable(std::path::Path::new(&path), resource.format)
            })
    };

    let matcher_for = |condition: &crate::user_config::rule::RuleCondition| {
        let values: Vec<String> = condition
            .values
            .iter()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .collect();
        if values.is_empty() {
            return None;
        }
        let mut matcher = DnsEffectMatcher::default();
        match condition.type_field {
            RuleType::Domain => matcher.domains = values,
            RuleType::DomainSuffix => {
                matcher.suffixes = values
                    .into_iter()
                    .flat_map(|value| {
                        let normalized = value
                            .strip_prefix("*.")
                            .map_or(value.clone(), str::to_string);
                        with_dot_prefix(&normalized)
                    })
                    .collect();
            }
            RuleType::DomainKeyword => matcher.keywords = values,
            RuleType::DomainRegex => matcher.regexes = values,
            RuleType::Geosite => {
                matcher.rule_sets = values
                    .into_iter()
                    .map(|value| format!("geosite-{}", value.to_ascii_lowercase()))
                    .collect();
                if !matcher.rule_sets.iter().all(|tag| {
                    super::route::local_geo_rule_set_source(
                        tag,
                        &config.rule_resources,
                        &deps.runtime_rules_dir,
                        &deps.rule_resources_path,
                        deps.is_valid_srs_fn,
                    )
                    .is_some()
                }) {
                    return None;
                }
            }
            RuleType::RuleSet => {
                for value in values {
                    let Some(resource_id) = value.strip_prefix("res:") else {
                        deps.log_warn(&format!("DNS_EFFECT_RULE_SET_UNSUPPORTED:{value}"));
                        continue;
                    };
                    if let Some((tag, file_name)) = resolve_builtin_rule_set_ref_meta(resource_id) {
                        let runtime_path = format!("{}/{}", deps.runtime_rules_dir, file_name);
                        if (deps.is_valid_srs_fn)(&runtime_path) || resource_file_valid(&tag) {
                            matcher.rule_sets.push(tag);
                        } else {
                            deps.log_warn(&format!("DNS_EFFECT_RULE_SET_MISSING:{value}"));
                            return None;
                        }
                    } else if resource_file_valid(resource_id) {
                        matcher.rule_sets.push(format!("local-rs-{resource_id}"));
                    } else {
                        deps.log_warn(&format!("DNS_EFFECT_RULE_SET_MISSING:{value}"));
                        return None;
                    }
                }
            }
            _ => return None,
        }
        (!matcher.is_empty()).then_some(matcher)
    };

    for rule in config.ordered_dns_rules() {
        if !rule.enabled || rule.effects.is_none() {
            continue;
        }
        let Some(effect) = rule.dns_effect() else {
            continue;
        };
        let ssids = match network_env.for_rule(rule) {
            RuleEnv::Unconditional => None,
            RuleEnv::Ssids(ssids) => Some(ssids),
            RuleEnv::Skip(reason) => {
                deps.log_warn(&format!("{reason}:{}", rule.id));
                continue;
            }
        };
        // 动作用到内置 builtin-netenv-dhcp 而 dhcp transport 本机本次不可用 ⇒ 整条剔除（不退化成别的解析器）。
        if let Some(reason) = network_env.dns_action_skip(rule, config) {
            deps.log_warn(&format!("{reason}:{}", rule.id));
            continue;
        }
        let conditions = rule_conditions(rule);
        if conditions
            .iter()
            .any(|condition| !condition.type_field.supports_dns_effect())
        {
            deps.log_warn(&format!("DNS_EFFECT_MATCH_UNSUPPORTED:{}", rule.id));
            continue;
        }
        let legacy_real_server_id = match effect.resolver {
            RuleDnsResolver::Proxy => "builtin-remote",
            RuleDnsResolver::Direct => "builtin-domestic",
            RuleDnsResolver::Inherit => {
                if rule.route_action() == Some(RuleAction::Proxy) {
                    "builtin-remote"
                } else {
                    "builtin-domestic"
                }
            }
        };
        let action = effect.action.clone().unwrap_or_else(|| {
            if effect.answer_mode == RuleDnsAnswerMode::FakeIp && enable_fake_ip {
                DnsPolicyAction::FakeIp
            } else {
                if effect.answer_mode == RuleDnsAnswerMode::FakeIp {
                    deps.log_warn(&format!("DNS_EFFECT_FAKEIP_DISABLED:{}", rule.id));
                }
                DnsPolicyAction::Server {
                    server_id: legacy_real_server_id.to_string(),
                }
            }
        });
        if effect.answer_mode == RuleDnsAnswerMode::FakeIp
            && matches!(&action, DnsPolicyAction::FakeIp)
            && !enable_fake_ip
        {
            deps.log_warn(&format!("DNS_EFFECT_FAKEIP_DISABLED:{}", rule.id));
            continue;
        }

        let is_and = rule.combine_mode == Some(crate::user_config::rule::CombineMode::And);
        let mut matchers = Vec::new();
        for condition in &conditions {
            match matcher_for(condition) {
                Some(matcher) => matchers.push(matcher),
                None if is_and || condition.depends_on_rule_set_files() => {
                    matchers.clear();
                    break;
                }
                None => {}
            }
        }
        // Core's default DNS domain fields are OR. Keep a child per condition for AND.
        if is_and && matchers.len() > 1 {
            matchers = vec![DnsEffectMatcher {
                all_of: matchers,
                ..Default::default()
            }];
        }
        for matcher in matchers {
            let start = dns_rules.len();
            append_dns_policy_action(
                &mut dns_rules,
                matcher,
                &action,
                rule.route_action(),
                config.dns_defaults.as_ref(),
                &config.dns_server_groups,
                &emitted_resource_tags,
                enable_fake_ip,
                &rule.id,
                deps.log,
            );
            if let Some(ssids) = ssids {
                for emitted in &mut dns_rules[start..] {
                    if emitted.action.as_deref() == Some("respond") {
                        // Bound to its gated evaluate rule by the response tag.
                        continue;
                    }
                    if let Some(children) = emitted.rules.as_mut() {
                        // dns_rule_from_matcher only constructs logical AND. OR
                        // is expressed as independent complete rule sequences.
                        debug_assert_eq!(emitted.mode.as_deref(), Some("and"));
                        children.push(DnsRule {
                            wifi_ssid: Some(ssids.to_vec()),
                            ..Default::default()
                        });
                    } else {
                        emitted.wifi_ssid = Some(ssids.to_vec());
                    }
                }
            }
        }
    }

    // ── 自定义规则中的 bypassFakeIP（仅存量规则兼容；新规则走 effects.dns）。
    // 用户路由仅 smart 生效（effectiveCustomRules）。可外化规则 → 引用其 <base>-dns rule_set。
    let ordered_legacy_rules: Vec<_> = config
        .ordered_traffic_rules()
        .into_iter()
        .cloned()
        .collect();
    let dns_custom_rules = effective_custom_rules(proxy_mode, &ordered_legacy_rules);
    if !dns_custom_rules.is_empty() && (enable_fake_ip || temporary_fake_ip) {
        /// 一个解析器去向下攒到的 bypass 域名（三种匹配形态 + 外化 rule_set tag）。
        #[derive(Default)]
        struct BypassBucket {
            domains: Vec<String>,  // type 'domain'
            suffixes: Vec<String>, // type 'domainSuffix'
            keywords: Vec<String>, // type 'domainKeyword'
            dns_tags: Vec<String>, // 外化规则的 <base>-dns rule_set
        }

        // 按**规则自己的去向**分桶：走代理的域名必须用境外解析器拿真实 IP。
        //
        // # 为什么不能像原来那样一律送 dns-bootstrap
        //
        // `bypassFakeIP` 的语义是「这个域名别用假 IP、给我真实 IP」，用户会打开它的域名，恰恰是
        // 那些**必须绕开境内 DNS 才拿得到正确解析**的域名（否则他也不需要 bypass）。而
        // `dns-bootstrap` 默认 = 223.5.5.5（内置 Bootstrap 资源，见 `builtin_bootstrap_dns_resource`），是**境内**解析器。
        // 于是旧写法把最需要境外解析的域名精准地送进了最可能被污染的那条路 —— 逃生口朝里开。
        //
        // 这条缺陷从 上游 逐字继承（`singbox-dns-builder.ts` 的 bypass 分支同样写死
        // `dns-bootstrap`），由 上游 issue #347 的取证暴露：那位用户唯一可用的规避手段只剩
        // 「全局关 FakeIP」，因为按域名的细粒度逃生口在实现上是坏的。
        //
        // # 去向 → 解析器
        //
        // - `proxy` → `dns-remote`（detour 走当前出口，隧道内解析）
        // - `direct` / `block` → `dns-bootstrap`（保持原样：直连的域名本就该境内解析）
        //
        // 同一域名被两条去向不同的规则同时 bypass 时，**代理桶先 emit** ⇒ sing-box 首命中取
        // 境外解析器。这是刻意的 fail-open：对一个用户明确要求「别给假 IP」的域名，拿到可用的
        // 境外解析结果，比拿到一个可能被污染的境内结果更接近他的意图。
        let mut via_proxy = BypassBucket::default();
        let mut via_direct = BypassBucket::default();
        let mut standby_bypass = BypassBucket::default();
        // Standby can use the inline domains without registering a DNS rule
        // file. Keep the normal external rule when native FakeIP is configured.
        let externalize = enable_fake_ip && proxy_mode != "direct";
        let legacy_dns_rule_sets_registered =
            uses_fake_ip(config.dns_config.as_ref().and_then(|d| d.enable_fake_ip));
        fn add_inline_bypass(bucket: &mut BypassBucket, rule: &crate::user_config::rule::Rule) {
            for cond in rule_conditions(rule) {
                let vals: Vec<String> = cond
                    .values
                    .iter()
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
                    .collect();
                if vals.is_empty() {
                    continue;
                }
                match cond.type_field {
                    RuleType::Domain => bucket.domains.extend(vals),
                    RuleType::DomainSuffix => {
                        bucket.suffixes.extend(vals.into_iter().map(|d| {
                            if let Some(rest) = d.strip_prefix("*.") {
                                rest.to_string()
                            } else {
                                d
                            }
                        }));
                    }
                    RuleType::DomainKeyword => bucket.keywords.extend(vals),
                    _ => {}
                }
            }
        }
        for rule in &dns_custom_rules {
            if !rule.enabled || rule.effects.is_some() || rule.bypass_fakeip != Some(true) {
                continue;
            }
            // 桶是跨规则合并的，带不了逐规则的环境项 ⇒ 挂了场景的旧式 bypass 不进桶（否则在任何网络都
            // 生效）。新规则走 effects.dns，不经这条兼容腿。
            if rule.network_profile_id.is_some() {
                deps.log_warn(&format!("{PRUNE_PROFILE_REF_INVALID}:{}", rule.id));
                continue;
            }
            let bucket = if rule.action == RuleAction::Proxy {
                &mut via_proxy
            } else {
                &mut via_direct
            };
            if externalize {
                let plan = plan_custom_rule(rule);
                // 上游 `if (plan.kind !== 'inline' && plan.dnsRules)`：可外化且 dnsRules 存在。
                let has_dns_rules = match &plan {
                    RulePlan::Ext { dns_rules, .. } | RulePlan::ExtSkip { dns_rules, .. } => {
                        dns_rules.is_some()
                    }
                    RulePlan::Inline => false,
                };
                if has_dns_rules {
                    let base = custom_rule_file_base(&rule.id);
                    let dns_path = format!("{}/{base}.dns.json", deps.custom_rules_dir);
                    // ext JSON source：真存在性检查（existsSync 等价），非 SRS 魔数。
                    if (deps.exists_fn)(&dns_path) {
                        let dns_tag = format!("{base}-dns");
                        if !bucket.dns_tags.contains(&dns_tag) {
                            bucket.dns_tags.push(dns_tag);
                        }
                        if temporary_fake_ip && !legacy_dns_rule_sets_registered {
                            add_inline_bypass(&mut standby_bypass, rule);
                        }
                        continue; // 已外化：域名值走文件，不在此提取。
                    }
                }
            }
            // inline / direct / 文件缺失降级：取所有 domain/domainSuffix/domainKeyword 条件的值并集。
            add_inline_bypass(bucket, rule);
        }

        /// 把一个桶 emit 成至多两条 DNS 规则（inline 域名一条、外化 rule_set 一条），都指向 `server`。
        ///
        /// 桶为空则一条都不出 —— 这保证「没有该去向的 bypass 规则」时生成产物与改动前逐字节相同。
        fn push_bypass_bucket(out: &mut Vec<DnsRule>, bucket: BypassBucket, server: &str) {
            if !bucket.domains.is_empty()
                || !bucket.suffixes.is_empty()
                || !bucket.keywords.is_empty()
            {
                let suffix_flat: Vec<String> = bucket
                    .suffixes
                    .iter()
                    .flat_map(|d| with_dot_prefix(d))
                    .collect();
                out.push(DnsRule {
                    rule_set: None,
                    query_type: None,
                    domain: if bucket.domains.is_empty() {
                        None
                    } else {
                        Some(bucket.domains)
                    },
                    domain_suffix: if suffix_flat.is_empty() {
                        None
                    } else {
                        Some(suffix_flat)
                    },
                    domain_keyword: if bucket.keywords.is_empty() {
                        None
                    } else {
                        Some(bucket.keywords)
                    },
                    domain_regex: None,
                    source_mac_address: None,
                    source_hostname: None,
                    preferred_by: None,
                    type_field: None,
                    action: None,
                    server: Some(server.to_string()),
                    inbound: None,
                    disable_cache: None,
                    rewrite_ttl: None,
                    ..Default::default()
                });
            }
            // 外化规则的域名匹配走 rule_set 引用（与 inline 合并规则相邻，OR 语义等价）。
            // 上游 `rule_set: dnsTags`（单 tag 出裸 string，多 tag 出数组 → OneOrMany）。
            if !bucket.dns_tags.is_empty() {
                let mut tags = bucket.dns_tags;
                out.push(DnsRule {
                    rule_set: Some(if tags.len() == 1 {
                        OneOrMany::One(tags.pop().unwrap())
                    } else {
                        OneOrMany::Many(tags)
                    }),
                    query_type: None,
                    domain: None,
                    domain_suffix: None,
                    domain_keyword: None,
                    domain_regex: None,
                    source_mac_address: None,
                    source_hostname: None,
                    preferred_by: None,
                    type_field: None,
                    action: None,
                    server: Some(server.to_string()),
                    inbound: None,
                    disable_cache: None,
                    rewrite_ttl: None,
                    ..Default::default()
                });
            }
        }

        // 代理桶先 emit（首命中优先，理由见上）。
        let bypass_rules = if enable_fake_ip {
            &mut dns_rules
        } else {
            &mut temporary_fake_ip_exclusions
        };
        push_bypass_bucket(bypass_rules, via_proxy, "dns-remote");
        push_bypass_bucket(bypass_rules, via_direct, "dns-bootstrap");
        push_bypass_bucket(
            &mut temporary_fake_ip_exclusions,
            standby_bypass,
            "dns-remote",
        );
    }

    if crate::builder::network_env::default_dns_uses_netenv(config) {
        if let Some(reason) = deps.probe_facts(config).dhcp_unavailable() {
            deps.log_warn(&format!(
                "DNS_DEFAULT_POLICY_UNAVAILABLE:{}",
                reason.report_code()
            ));
        }
    }

    let defaults_start = dns_rules.len();
    // ── DNS 未命中策略。
    // v2 的默认动作独立于流量代理模式；legacy 配置仍保留 smart/global 的历史派生规则。
    // tailnet / probe 规则稍后从头插入，因此仍然高于这里的用户默认动作。
    if let Some((v2_default_action, fake_ip_default)) =
        generated_dns_default(config, enable_fake_ip)
    {
        let default_is_fake_ip =
            v2_default_action.is_some_and(|action| matches!(action, DnsPolicyAction::FakeIp));
        if fake_ip_default {
            // [Clash-style 全局 FakeIP]：所有 A/AAAA 无脑走 FakeIP。
            dns_rules.push(DnsRule {
                rule_set: None,
                query_type: Some(vec!["A".into(), "AAAA".into()]),
                domain: None,
                domain_suffix: None,
                domain_keyword: None,
                domain_regex: None,
                source_mac_address: None,
                source_hostname: None,
                preferred_by: None,
                type_field: None,
                action: None,
                server: Some("fakeip".into()),
                inbound: None,
                disable_cache: None,
                rewrite_ttl: Some(FAKEIP_REWRITE_TTL),
                ..Default::default()
            });
            // R1（§14.4）：FakeIP 分支补回境内/境外分类的「影子规则」（仅作用于 endpoint dial-time 解析）。
            //
            // # 它们不是死规则 —— 源码级链条（2026-08-10 核对）
            //
            // 首次核于 v1.14.0-beta.7（`3001f038`），抬核到 **v1.14.0-beta.12**（`426c5faf`）后逐条复核：
            // `dns/router.go` 与 `common/dialer/dialer.go` 在两版之间**逐字未变**（`router.go` 只在
            // `ResetNetwork` 少了一行 `ClearCache()`，位置远在下方，本节引用的行号全部不受影响），
            // `protocol/wireguard/endpoint.go` 未变；只有 `protocol/tailscale/endpoint.go` 有位移，
            // 下面已按 beta.12 更新。
            //
            // 这两条排在上面那条 `{query_type:[A,AAAA], server:"fakeip"}` 兜底**之后**，且 matcher 更宽
            // 或相同，看上去恒不可达。实际有第三条路径走到它们，判据是 `dns/router.go:311-314`：
            //
            // ```go
            // isFakeIP := transport.Type() == C.DNSTypeFakeIP
            // if isFakeIP && !allowFakeIP { continue }   // ← continue，不是 return
            // ```
            //
            // fakeip 不可用时**跳过该规则继续往下找**，这两条正是接它的。三条路径分别落到不同终点：
            //
            // | 路径 | `options.Transport` | `allowFakeIP` | 结果 |
            // |---|---|---|---|
            // | 客户端 DNS 查询（`exchangeLegacy`） | nil | **true** | fakeip 兜底命中，本两条不可达 |
            // | dialer 的 dial-time 解析 | **非 nil** | — | `Lookup:1249` 短路，规则链一次都不过 |
            // | **endpoint 内部解析** | nil | **false** | fakeip 被跳过 ⇒ **本两条命中** |
            //
            // 第二行之所以恒非 nil：`common/dialer/dialer.go:77-116` 里 per-outbound 的
            // `domain_resolver.server` 与 `route.default_domain_resolver` 任一非空都会设
            // `dnsQueryOptions.Transport`，而本仓两者都下发（#335 起逐载体给 `domain_resolver`）。
            //
            // 第三行的具体调用点：`protocol/wireguard/endpoint.go:270`（`DialContext`）与 `:287`
            // （`ListenPacketWithDestination`）、`protocol/tailscale/endpoint.go:737`/`:826`，四处都传
            // **裸 `adapter.DNSQueryOptions{}`**。`lookupWithRulesType:1018` 与 legacy 的
            // `matchDNS(..., false, ...):1267` 两条分支都传 `allowFakeIP=false`，行为一致。
            //
            // **FakeIP 恰恰是让这条路径被走到的原因**：开 FakeIP 时 `route/route.go` 的反查把
            // `metadata.Destination` 改回域名，endpoint 收到的就是域名 ⇒ `destination.IsDomain()` 为真
            // ⇒ 触发上面那次 `Lookup`。影子规则与 fakeip 是配套的，不是冗余。
            //
            // 删掉它们的后果：`matchDNS` 走完全部规则后落到 `:354` 的 `r.transport.Default()` = `dns.final`
            // ⇒ WG / Tailscale endpoint 内的域名全部挤到同一个解析器，境内/境外分流在该路径上整个丢失。
            let fakeip_region = effective_region_routing(config.region_routing.as_ref());
            let fakeip_runtime_dir = &deps.runtime_rules_dir;
            // fail-closed：引用 region geo rule_set 前镜像 else 分支——本地 .srs 缺失即跳过。
            let fakeip_local_geo = local_geo_tags(&fakeip_region.region, fakeip_runtime_dir, deps);
            let fakeip_local_resolver = if fakeip_region.reverse {
                "dns-remote".to_string()
            } else {
                get_domestic_resolver_tag(resolve_node_domains_ahead, "dns-domestic")
            };
            let fakeip_fallthrough_resolver = if fakeip_region.reverse {
                "dns-domestic"
            } else {
                "dns-remote"
            };
            // S0 境内内容（geosite-cn 等）→ 境内解析器。
            if !fakeip_local_geo.is_empty() {
                let rule_set = if fakeip_local_geo.len() == 1 {
                    OneOrMany::One(fakeip_local_geo.into_iter().next().unwrap())
                } else {
                    OneOrMany::Many(fakeip_local_geo)
                };
                dns_rules.push(DnsRule {
                    rule_set: Some(rule_set),
                    query_type: Some(vec!["A".into(), "AAAA".into()]),
                    domain: None,
                    domain_suffix: None,
                    domain_keyword: None,
                    domain_regex: None,
                    source_mac_address: None,
                    source_hostname: None,
                    preferred_by: None,
                    type_field: None,
                    action: None,
                    server: Some(fakeip_local_resolver),
                    inbound: None,
                    disable_cache: None,
                    rewrite_ttl: None,
                    ..Default::default()
                });
            }
            // S1 境外（A/AAAA catch-all）→ dns-remote（经当前出口隧道解析）。
            dns_rules.push(DnsRule {
                rule_set: None,
                query_type: Some(vec!["A".into(), "AAAA".into()]),
                domain: None,
                domain_suffix: None,
                domain_keyword: None,
                domain_regex: None,
                source_mac_address: None,
                source_hostname: None,
                preferred_by: None,
                type_field: None,
                action: None,
                server: Some(fakeip_fallthrough_resolver.into()),
                inbound: None,
                disable_cache: None,
                rewrite_ttl: None,
                ..Default::default()
            });
            if default_is_fake_ip {
                // Only non-address questions can reach this action: client A/AAAA
                // terminated at FakeIP; internal allowFakeIP=false A/AAAA terminated
                // at the unconditional real-address shadow rule immediately above.
                // Keep explicit DNS rules and protected LAN/mesh/bootstrap exceptions
                // ahead of this policy, independent of the traffic proxy mode.
                let compatible_fallback = DnsPolicyAction::Server {
                    server_id: BUILTIN_DOMESTIC_DNS_ID.into(),
                };
                let fallback = config
                    .dns_defaults
                    .as_ref()
                    .and_then(|defaults| defaults.real_query_fallback_action.as_ref())
                    .unwrap_or(&compatible_fallback);
                let before = dns_rules.len();
                let real_server = match fallback {
                    DnsPolicyAction::Server { server_id } => {
                        let configured = config
                            .dns_servers
                            .iter()
                            .find(|server| server.id == *server_id);
                        // Builtin generation retains legacy compatibility transports.
                        // An explicitly disabled/Hosts resource must not silently use one.
                        let compatible_missing = config
                            .dns_defaults
                            .as_ref()
                            .is_none_or(|defaults| defaults.real_query_fallback_action.is_none());
                        (configured.is_some_and(|server| {
                            server.enabled && server.kind != DnsServerKind::Hosts
                        }) || (configured.is_none() && compatible_missing)
                            || server_id
                                == crate::user_config::network_profile::BUILTIN_NETENV_DHCP_ID)
                            && dns_config.servers.iter().any(|server| {
                                server.tag == dns_server_tag(server_id)
                                    && server.type_field.as_deref() != Some("hosts")
                            })
                    }
                    _ => true,
                };
                if fallback.is_valid_real_query_fallback() && real_server {
                    append_dns_policy_action(
                        &mut dns_rules,
                        DnsEffectMatcher::default(),
                        fallback,
                        None,
                        config.dns_defaults.as_ref(),
                        &config.dns_server_groups,
                        &emitted_resource_tags,
                        enable_fake_ip,
                        "__real_query_fallback__",
                        deps.log,
                    );
                }
                if dns_rules.len() == before {
                    // A stale/disabled resource or unsupported imported action must
                    // never expose the query through the legacy domestic final.
                    (deps.log)(LogLevel::Warn, "DNS_REAL_QUERY_FALLBACK_INVALID");
                    append_dns_policy_action(
                        &mut dns_rules,
                        DnsEffectMatcher::default(),
                        &DnsPolicyAction::Reject {
                            method: DnsRejectMethod::Default,
                        },
                        None,
                        config.dns_defaults.as_ref(),
                        &config.dns_server_groups,
                        &emitted_resource_tags,
                        enable_fake_ip,
                        "__real_query_fallback__",
                        deps.log,
                    );
                }
            }
        } else {
            // 没开 FakeIP（系统代理模式等）：用 geosite 规则各自拿正确 IP。
            if proxy_mode == "smart" {
                // 地区分流的 DNS 解析器划分，镜像 route 侧 reverse 翻转。
                let region = effective_region_routing(config.region_routing.as_ref());
                let runtime_dir = &deps.runtime_rules_dir;
                // #7 fail-closed：引用 region geo rule_set 前镜像「本地 .srs 缺失即跳过」。
                let local_geo = local_geo_tags(&region.region, runtime_dir, deps);
                // region-local 与其余侧各自的解析器（reverse 翻转）。
                let local_resolver = if region.reverse {
                    "dns-remote".to_string()
                } else {
                    get_domestic_resolver_tag(resolve_node_domains_ahead, "dns-domestic")
                };
                let fallthrough_resolver = if region.reverse {
                    "dns-domestic"
                } else {
                    "dns-remote"
                };
                if !local_geo.is_empty() {
                    let rule_set = if local_geo.len() == 1 {
                        OneOrMany::One(local_geo.into_iter().next().unwrap())
                    } else {
                        OneOrMany::Many(local_geo)
                    };
                    dns_rules.push(DnsRule {
                        rule_set: Some(rule_set),
                        query_type: None,
                        domain: None,
                        domain_suffix: None,
                        domain_keyword: None,
                        domain_regex: None,
                        source_mac_address: None,
                        source_hostname: None,
                        preferred_by: None,
                        type_field: None,
                        action: None,
                        server: Some(local_resolver),
                        inbound: None,
                        disable_cache: None,
                        rewrite_ttl: None,
                        ..Default::default()
                    });
                }
                // 移除 geosite-geolocation-!cn（1.12 dns block 跑 rule_set 会失效/报错），一律 fallthrough。
                if let Some(action) = v2_default_action {
                    append_dns_policy_action(
                        &mut dns_rules,
                        DnsEffectMatcher::default(),
                        action,
                        None,
                        config.dns_defaults.as_ref(),
                        &config.dns_server_groups,
                        &emitted_resource_tags,
                        enable_fake_ip,
                        "__default__",
                        deps.log,
                    );
                } else {
                    dns_rules.push(DnsRule {
                        server: Some(fallthrough_resolver.into()),
                        ..Default::default()
                    });
                }
                // final 兜底解析器同步翻转：反向时未命中任何规则的查询应走 dns-remote（回国节点）。
                // 仅 smart 非-FakeIP + region.enabled + reverse 才翻。
                if region.enabled && region.reverse {
                    dns_config.final_server = Some("dns-remote".to_string());
                }
            } else if let Some(action) = v2_default_action {
                append_dns_policy_action(
                    &mut dns_rules,
                    DnsEffectMatcher::default(),
                    action,
                    None,
                    config.dns_defaults.as_ref(),
                    &config.dns_server_groups,
                    &emitted_resource_tags,
                    enable_fake_ip,
                    "__default__",
                    deps.log,
                );
            } else {
                dns_rules.push(DnsRule {
                    query_type: Some(vec!["A".into(), "AAAA".into()]),
                    server: Some("dns-remote".into()),
                    ..Default::default()
                });
            }
        }
    }

    if temporary_fake_ip {
        let exclusion = (!temporary_fake_ip_exclusions.is_empty()).then(|| {
            for rule in &mut temporary_fake_ip_exclusions {
                rule.server = None;
            }
            DnsRule {
                type_field: Some("logical".into()),
                mode: Some("or".into()),
                invert: Some(true),
                rules: Some(temporary_fake_ip_exclusions),
                ..Default::default()
            }
        });
        // Only terminal routes may own this fallback. A group's evaluate/respond
        // sequence keeps its selection, and an absent group fallback stays absent.
        let defaults = dns_rules.split_off(defaults_start);
        let mut standby_used = false;
        for rule in defaults {
            if matches!(rule.action.as_deref(), None | Some("route"))
                && rule.server.as_deref().is_some_and(|tag| {
                    // The DNS socket and the client's traffic can take different
                    // paths. Core checks the latter before issuing a synthetic IP.
                    // Leave the built-in direct chain to its system fallback.
                    dns_config.servers.iter().any(|server| {
                        server.tag == tag
                            && encrypted(server)
                            && !(tag == "dns-domestic"
                                && server.detour.as_deref().is_none_or(|via| via == "direct"))
                    })
                })
            {
                standby_used = true;
                let mut matcher = DnsRule {
                    query_type: Some(vec!["A".into(), "AAAA".into()]),
                    rule_set: rule.rule_set.clone(),
                    ..Default::default()
                };
                if let Some(exclusion) = &exclusion {
                    matcher = DnsRule {
                        type_field: Some("logical".into()),
                        mode: Some("and".into()),
                        rules: Some(vec![matcher, exclusion.clone()]),
                        ..Default::default()
                    };
                }
                dns_rules.push(DnsRule {
                    action: rule.action.clone(),
                    server: rule.server.clone(),
                    // Preserve the existing budget on the built-in remote
                    // route and inherit the regular timeout on user transports.
                    timeout: rule.timeout.clone().or_else(|| {
                        (rule.server.as_deref() == Some("dns-remote"))
                            .then(|| format!("{}ms", lan_fallback_timeout_ms(config)))
                    }),
                    fallback_server: Some("fakeip".into()),
                    ..matcher
                });
            }
            dns_rules.push(rule);
        }
        if standby_used && !enable_fake_ip {
            dns_config
                .servers
                .insert(fake_ip_server_position, fake_ip_server());
        }
    }
    // ── P4b tailnet 按名解析：注入 tailscale DNS server + preferred_by 规则。
    // gate 放宽到「resolveByName 开 + 该 TS endpoint 已发射（pendingEndpoints）」。
    let ts_resolve_node = find_ts_resolve_node(config, id_to_tag_map, deps);
    if let Some(ts_node) = ts_resolve_node {
        let ep_tag = id_to_tag_map.get(&ts_node.id).cloned();
        if let Some(ep_tag) = ep_tag {
            let accept_default_resolvers = ts_node
                .tailscale_settings
                .as_ref()
                .and_then(|t| t.accept_default_resolvers);
            dns_config.servers.push(DnsServer {
                tag: TS_NAME_DNS_TAG.into(),
                type_field: Some("tailscale".into()),
                server: None,
                server_port: None,
                path: None,
                predefined: None,
                domain_resolver: None,
                detour: None,
                // tailscale DNS server 必填：引用该 mesh 节点的 endpoint tag（缺失则 sing-box FATAL）。
                endpoint: Some(ep_tag.clone()),
                accept_search_domain: Some(true),
                accept_default_resolvers: if accept_default_resolvers == Some(true) {
                    Some(true)
                } else {
                    None
                },
                neighbor_domain: None,
                address: None,
                address_resolver: None,
                inet4_range: None,
                inet6_range: None,
            });
            // preferred_by 规则须置于全量 catch-all 之前 → unshift 到规则链最前。
            dns_rules.insert(
                0,
                DnsRule {
                    rule_set: None,
                    query_type: None,
                    domain: None,
                    domain_suffix: None,
                    domain_keyword: None,
                    domain_regex: None,
                    source_mac_address: None,
                    source_hostname: None,
                    preferred_by: Some(vec![TS_NAME_DNS_TAG.into()]),
                    type_field: None,
                    action: Some("route".into()),
                    server: Some(TS_NAME_DNS_TAG.into()),
                    inbound: None,
                    disable_cache: None,
                    rewrite_ttl: None,
                    ..Default::default()
                },
            );
            deps.log_info(&format!(
                "Tailscale 按名解析已启用：tailnet 名 → {TS_NAME_DNS_TAG}(endpoint={ep_tag})"
            ));
        } else {
            deps.log_warn("Tailscale 按名解析已开启，但未能定位选中节点的 endpoint tag，已跳过");
        }
    }

    // ── §15 主核测速探测池 DNS 规则（unshift 到 dns.rules 绝对最前，仅匹配探测流量）。
    if !deps.probe_pool_ports.is_empty() {
        let mut probe_rules: Vec<DnsRule> = Vec::new();
        for (k, _port) in deps.probe_pool_ports.iter().enumerate() {
            probe_rules.push(DnsRule {
                rule_set: None,
                query_type: Some(vec!["A".into(), "AAAA".into()]),
                domain: None,
                domain_suffix: None,
                domain_keyword: None,
                domain_regex: None,
                source_mac_address: None,
                source_hostname: None,
                preferred_by: None,
                type_field: None,
                action: Some("route".into()),
                server: Some(format!("dns-probe-exit-{k}")),
                inbound: Some(OneOrMany::Many(vec![probe_pool_inbound_tag(k)])),
                disable_cache: Some(true),
                rewrite_ttl: None,
                ..Default::default()
            });
        }
        for (i, r) in probe_rules.into_iter().enumerate() {
            dns_rules.insert(i, r);
        }
    }

    // ── V37 出口伴测 / 出口 IP 探测 inbound 键控 DNS 规则（unshift 到最前）。
    if deps.probe_proxy_port.unwrap_or(0) > 0 {
        dns_rules.insert(
            0,
            DnsRule {
                rule_set: None,
                query_type: Some(vec!["A".into(), "AAAA".into()]),
                domain: None,
                domain_suffix: None,
                domain_keyword: None,
                domain_regex: None,
                source_mac_address: None,
                source_hostname: None,
                preferred_by: None,
                type_field: None,
                action: Some("route".into()),
                server: Some("dns-probe-exit-proxy".into()),
                inbound: Some(OneOrMany::Many(vec![
                    crate::builder::helpers::PROBE_PROXY_INBOUND_TAG.into(),
                ])),
                disable_cache: Some(true),
                rewrite_ttl: None,
                ..Default::default()
            },
        );
    }

    // Client traffic, endpoint bootstrap and dial-time resolution have
    // different ownership. Only the last two can skip traffic classification.
    if let Some(system) = system_resolver {
        if dns_config.final_server.as_deref() == Some("dns-domestic") {
            dns_rules.push(DnsRule {
                server: Some("dns-domestic".into()),
                ..Default::default()
            });
        }
        let timeout = format!("{}ms", lan_fallback_timeout_ms(config));
        let mut chained = Vec::with_capacity(dns_rules.len() + 8);
        for mut rule in dns_rules {
            let server = rule.server.as_deref().unwrap_or_default();
            let route = matches!(rule.action.as_deref(), None | Some("route"));
            if !route || server != "dns-domestic" {
                chained.push(rule);
                continue;
            }
            if encrypted_fallback {
                if dns_config.servers.iter().any(|s| {
                    s.tag == server
                        && encrypted(s)
                        && s.detour.as_deref().is_none_or(|tag| tag == "direct")
                }) {
                    rule.timeout = Some(timeout.clone());
                    rule.fallback_server = Some(system.into());
                }
            } else {
                let mut evaluate = rule.clone();
                evaluate.timeout = Some(timeout.clone());
                push_evaluate_chain(
                    &mut chained,
                    &evaluate,
                    &[server.into()],
                    false,
                    &["NOERROR", "NXDOMAIN"],
                    "dns-lan-eval-",
                );
                rule.server = Some(system.into());
            }
            chained.push(rule);
        }
        // direct 出站拨号解析（generate 绑定本 policy）：同一回退顺序，按 node_dns 范式关候选缓存；
        // 首部按 node_dns::replace_protections 复制 scoped LAN 保护，内部名不先发给公网 DoH。
        chained.extend(lan_rules.iter().cloned().map(|mut rule| {
            rule.resolver_policy = Some(DIRECT_LAN_FALLBACK_POLICY.into());
            // Without a LAN resolver the private-name guard already answers SERVFAIL.
            rule.action.get_or_insert_with(|| "route".into());
            rule
        }));
        let policy = DnsRule {
            resolver_policy: Some(DIRECT_LAN_FALLBACK_POLICY.into()),
            timeout: Some(timeout),
            disable_cache: Some(true),
            disable_optimistic_cache: Some(true),
            ..Default::default()
        };
        push_evaluate_chain(
            &mut chained,
            &policy,
            &["dns-domestic".into(), system.into()],
            false,
            if encrypted_fallback {
                &["NOERROR", "NXDOMAIN", "REFUSED"]
            } else {
                &["NOERROR", "NXDOMAIN"]
            },
            "dns-lan-eval-",
        );
        chained.push(DnsRule {
            resolver_policy: policy.resolver_policy,
            action: Some("respond".into()),
            mode: Some("fallback".into()),
            fallback_rcode: Some("SERVFAIL".into()),
            ..Default::default()
        });
        dns_rules = chained;
    }

    // 探针也不能把本地名称送到公共 DNS；用户规则之间的相对优先级保持原样。
    dns_rules.splice(0..0, lan_rules);
    dns_config.rules = Some(dns_rules);
    crate::node_dns::append_policy(
        config,
        &deps.platform,
        deps.node_dns_decoy_override.as_deref(),
        system_resolver == Some("dns-local"),
        &mut dns_config,
        deps.log,
    );
    dns_config
}

// ───────────────────────── 辅助函数 ─────────────────────────

/// 计算 region-local geo rule_set tags（fail-closed：本地 .srs 缺失即跳过）。
/// Polaris 两处（fakeip + 非-fakeip）的 `REGION_LOCAL_GEO[region].geosite.filter(tag => isValidSrsFile(...))`
/// 逻辑共用。fileName = findBuiltin(tag)?.fileName ?? `${tag}.srs`；FS 检查经 deps.is_valid_srs_fn 注入。
fn local_geo_tags(region: &str, runtime_dir: &str, deps: &DnsConfigDeps) -> Vec<String> {
    let geo = match region_local_geo(region) {
        Some(g) => g,
        None => return vec![],
    };
    geo.geosite
        .into_iter()
        .filter(|tag| {
            let file_name = find_builtin(tag)
                .map(|b| b.file_name)
                .unwrap_or_else(|| format!("{tag}.srs"));
            let full = format!("{runtime_dir}/{file_name}");
            (deps.is_valid_srs_fn)(&full)
        })
        .collect()
}

/// 定位 tailnet 按名解析目标节点（resolveByName 开 + 该 TS endpoint 已发射）。
/// 上游 `tsResolveNode` IIFE。返回 None = 无候选。
fn find_ts_resolve_node<'a>(
    config: &'a UserConfig,
    id_to_tag_map: &BTreeMap<String, String>,
    deps: &DnsConfigDeps,
) -> Option<&'a crate::user_config::server_config::ServerConfig> {
    use crate::user_config::server_config::Protocol;
    let emitted_tags: std::collections::HashSet<&str> = deps
        .pending_endpoints
        .iter()
        .map(|e| e.tag.as_str())
        .collect();
    let candidates: Vec<&crate::user_config::server_config::ServerConfig> = config
        .servers
        .iter()
        .filter(|s| {
            s.protocol == Protocol::Tailscale
                && s.tailscale_settings
                    .as_ref()
                    .and_then(|t| t.resolve_by_name)
                    == Some(true)
                && id_to_tag_map
                    .get(&s.id)
                    .map(|tag| emitted_tags.contains(tag.as_str()))
                    .unwrap_or(false)
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    // 上游 `candidates.find(s => s.id === selectedServerId) ?? candidates[0]`。
    // 优先选中的 TS（若它在候选中），否则候选列表第一个。
    let selected = config.effective_selected_server_id();
    candidates
        .iter()
        .find(|s| Some(s.id.as_str()) == selected)
        .copied()
        .or_else(|| candidates.first().copied())
}

#[cfg(test)]
mod tests;
