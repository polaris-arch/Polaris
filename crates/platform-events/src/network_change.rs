//! TUN 逐目的绑定的跨平台网络变化归一化。
//!
//! Linux/Windows 能直接取得变化路由的目标前缀；macOS `route -n monitor` 把同一事件拆成
//! 事件头、`sockaddrs` 字段和地址值多行，必须在这里聚合。上层只消费统一 impact。
//!
//! 本模块 2026-08-30 从 `src-tauri/src/runtime/proxy/network_change.rs` 原样下沉（E2②）：
//! 它是纯文本解析，零 tokio、零 C 依赖，留在 src-tauri 就永远进不了跨目标检查。
//! 搬迁**不改任何语义** —— 逐行不变是「搬前搬后行为一致」这条证据的全部基础。

use std::collections::BTreeSet;
use std::net::IpAddr;

use polaris_helper_proto::Platform;

use crate::binding_plan::RuntimeBindingPlan;
use crate::route_prefix::RoutePrefix;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkChangeImpact {
    pub interface: bool,
    pub route: bool,
    pub route_prefixes: BTreeSet<RoutePrefix>,
    /// 事件源确认“路由变了”，但没有提供可判定的目标前缀。未知不能被误当作无关。
    pub route_unknown: bool,
}

impl NetworkChangeImpact {
    pub fn merge(&mut self, other: Self) {
        self.interface |= other.interface;
        self.route |= other.route;
        self.route_prefixes.extend(other.route_prefixes);
        self.route_unknown |= other.route_unknown;
    }
}

#[derive(Debug, Default)]
pub struct MacRouteMonitorParser {
    pending_route: Option<MacPendingRoute>,
}

#[derive(Debug)]
struct MacPendingRoute {
    fields: Vec<String>,
    host_route: bool,
}

#[derive(Debug, Default)]
pub struct NetworkMonitorUpdate {
    pub impact: Option<NetworkChangeImpact>,
    pub observed_event: bool,
}

impl MacRouteMonitorParser {
    pub fn push_line(
        &mut self,
        line: &str,
        managed_tun_interface: Option<&str>,
    ) -> NetworkMonitorUpdate {
        use polaris_system_integration::dns_route_events::{
            classify_route_monitor_line, RouteMonitorEvent,
        };

        match classify_route_monitor_line(line) {
            Some(RouteMonitorEvent::Interface) => {
                let mut impact = self.take_incomplete().unwrap_or_default();
                impact.interface = true;
                return NetworkMonitorUpdate {
                    impact: Some(impact),
                    observed_event: true,
                };
            }
            Some(RouteMonitorEvent::Route) => {
                let previous = self.take_incomplete();
                // 事件头行不含目标地址：`classify_route_monitor_line` 只按**首 token** 判型，而
                // `route -n monitor` 里带地址的只有 `sockaddrs:` 之后的地址值行（首 token 是地址，
                // 判型必然为 None）。两个条件互斥 ⇒ 曾经的「行内直接取前缀」分支在真实输出上永不
                // 触发，已删除（D11：未验证分支不留）。目标一律由下面的 pending 聚合路径取。
                self.pending_route = Some(MacPendingRoute {
                    fields: Vec::new(),
                    host_route: route_monitor_flags_contain(line, "HOST"),
                });
                return NetworkMonitorUpdate {
                    impact: previous,
                    observed_event: true,
                };
            }
            None => {}
        }

        let trimmed = line.trim();
        if trimmed.starts_with("got message of size") {
            return NetworkMonitorUpdate {
                impact: self.take_incomplete(),
                observed_event: false,
            };
        }
        let Some(pending) = self.pending_route.as_mut() else {
            return NetworkMonitorUpdate::default();
        };
        if let Some(fields) = mac_route_sockaddr_fields(trimmed) {
            pending.fields = fields;
            return NetworkMonitorUpdate::default();
        }
        if pending.fields.is_empty() || trimmed.is_empty() {
            return NetworkMonitorUpdate::default();
        }

        let pending = self
            .pending_route
            .take()
            .expect("pending route exists while parsing its address row");
        // AF_LINK、压缩掩码都是变长的，IFP 不在固定的词序号上。
        if let Some(name) = managed_tun_interface.filter(|name| !name.is_empty()) {
            if trimmed.split_whitespace().any(|word| {
                word == name
                    || word
                        .strip_prefix(name)
                        .is_some_and(|tail| tail.starts_with(':'))
            }) {
                return NetworkMonitorUpdate::default();
            }
        }
        let default_route = trimmed.split_whitespace().next() == Some("default");
        let prefix = mac_route_prefix(&pending, trimmed);
        NetworkMonitorUpdate {
            impact: Some(NetworkChangeImpact {
                route: true,
                route_unknown: !default_route && prefix.is_none(),
                route_prefixes: prefix.into_iter().filter(|p| p.prefix_len() != 0).collect(),
                ..Default::default()
            }),
            observed_event: true,
        }
    }

    pub fn take_incomplete(&mut self) -> Option<NetworkChangeImpact> {
        self.pending_route.take().map(|_| NetworkChangeImpact {
            route: true,
            route_unknown: true,
            ..Default::default()
        })
    }
}

fn route_monitor_flags_contain(line: &str, expected: &str) -> bool {
    line.split_once("flags:")
        .map(|(_, flags)| {
            flags
                .split(|character: char| {
                    character == '<'
                        || character == '>'
                        || character == ','
                        || character.is_whitespace()
                })
                .any(|flag| flag == expected)
        })
        .unwrap_or(false)
}

fn mac_route_sockaddr_fields(line: &str) -> Option<Vec<String>> {
    let fields = line.strip_prefix("sockaddrs:")?.trim();
    let fields = fields.strip_prefix('<')?.strip_suffix('>')?;
    Some(
        fields
            .split(',')
            .map(str::trim)
            .filter(|field| !field.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

// route(8) 按 RTA 位序打印 DST、可选的 GATEWAY、NETMASK，再打印 IFP 等。
// AF_LINK 是 "index: <序号> <可空的 link_ntoa>"，不能按空格把字段和值一一配对。
fn mac_route_prefix(pending: &MacPendingRoute, line: &str) -> Option<RoutePrefix> {
    let mut fields = pending.fields.iter().map(String::as_str).peekable();
    let mut words = line.split_whitespace().peekable();
    if fields.next()? != "DST" {
        return None;
    }
    let dest = words.next()?.split('%').next()?;
    if pending.host_route {
        return RoutePrefix::parse(dest);
    }
    let address = dest.parse::<IpAddr>().ok()?;
    if fields.next_if_eq(&"GATEWAY").is_some() && words.next()? == "index:" {
        words.next()?.parse::<u32>().ok()?;
        words.next_if(|word| {
            !matches!(*word, "(0)" | "(255)" | "default") && word.parse::<IpAddr>().is_err()
        });
    }
    if fields.next()? != "NETMASK" {
        return None;
    }
    let mask = match words.next()? {
        "default" => return RoutePrefix::new(address, 0),
        // route(8) 按小端 16 位字打印压缩掩码，尾零省略。地址前的端口和
        // IPv6 flowinfo 在请求中为零，XNU rn_addmask 存入路由表时填为全一。
        family @ ("(0)" | "(255)") => {
            let mut bytes = [0u8; 16];
            let skip = if address.is_ipv4() { 1 } else { 3 };
            let padding = if family == "(255)" { "ffff" } else { "0" };
            for _ in 0..skip {
                if words.next()? != padding {
                    return None;
                }
            }
            let mut pairs = bytes.as_chunks_mut::<2>().0.iter_mut();
            let mut count = 0;
            for word in words {
                let Ok(value) = u16::from_str_radix(word, 16) else {
                    break;
                };
                *pairs.next()? = value.to_le_bytes();
                count += 1;
            }
            if count == 0 {
                return None;
            }
            if address.is_ipv4() {
                IpAddr::from([bytes[0], bytes[1], bytes[2], bytes[3]])
            } else {
                IpAddr::from(bytes)
            }
        }
        other => other.split('%').next()?.parse().ok()?,
    };
    RoutePrefix::from_netmask(address, mask)
}

fn linux_route_monitor_prefix(line: &str) -> (Option<RoutePrefix>, bool) {
    let Some(mut body) = line.trim().strip_prefix("[ROUTE]") else {
        return (None, false);
    };
    body = body.trim();
    if let Some(deleted) = body.strip_prefix("Deleted") {
        body = deleted.trim();
    }
    for token in body.split_whitespace() {
        let token = token.trim_matches(',');
        if token == "default" {
            // 默认出口由 sing-box auto_detect_interface 原生跟随；特殊逐目的绑定不会被 /0 覆盖。
            return (None, false);
        }
        if let Some(prefix) = RoutePrefix::parse(token) {
            return (Some(prefix), false);
        }
        if matches!(token, "dev" | "via" | "table" | "metric") {
            break;
        }
    }
    (None, true)
}

pub fn monitor_line_impact(
    platform: Platform,
    line: &str,
    managed_tun_interface: Option<&str>,
) -> Option<NetworkChangeImpact> {
    if managed_tun_interface
        .filter(|name| !name.trim().is_empty())
        .is_some_and(|name| monitor_line_mentions_interface(line, name))
    {
        return None;
    }
    match platform {
        Platform::Linux => {
            let trimmed = line.trim();
            if trimmed.starts_with("[ROUTE]") {
                let (prefix, route_unknown) = linux_route_monitor_prefix(trimmed);
                let mut impact = NetworkChangeImpact {
                    route: true,
                    route_unknown,
                    ..Default::default()
                };
                if let Some(prefix) = prefix {
                    impact.route_prefixes.insert(prefix);
                }
                Some(impact)
            } else if trimmed.starts_with("[LINK]")
                || trimmed.starts_with("[ADDR]")
                // 转发开关等 sysctl 变化：不是路由事件，只让运行时重读宿主事实。
                || trimmed.starts_with("[NETCONF]")
            {
                Some(NetworkChangeImpact {
                    interface: true,
                    ..Default::default()
                })
            } else if trimmed.is_empty() || line.starts_with(char::is_whitespace) {
                // label 模式会续写 `link/none`、`valid_lft ...` 等缩进行；它们属于上一事件。
                None
            } else {
                // 老 iproute2/未知 label 输出不能静默漏掉网络变化；接口快照仍会做第二层去噪。
                Some(NetworkChangeImpact {
                    interface: true,
                    route: true,
                    route_unknown: true,
                    ..Default::default()
                })
            }
        }
        Platform::Mac => {
            match polaris_system_integration::dns_route_events::classify_route_monitor_line(line) {
                Some(
                    polaris_system_integration::dns_route_events::RouteMonitorEvent::Interface,
                ) => Some(NetworkChangeImpact {
                    interface: true,
                    ..Default::default()
                }),
                Some(polaris_system_integration::dns_route_events::RouteMonitorEvent::Route) => {
                    Some(NetworkChangeImpact {
                        route: true,
                        route_unknown: true,
                        ..Default::default()
                    })
                }
                None => None,
            }
        }
        // Android：**这条腿在本平台上根本不起**（不是「解析不出」，是没有输入）。
        // `runtime/proxy/network_monitor.rs::spawn_network_watcher` 首行
        // `if !cfg!(any(macos, linux, windows)) { return; }` 让 watcher 在 Android 上不 spawn ——
        // 它的输入是 `ip monitor` / `route monitor` 子进程的 stdout，而 Android 上既没有那个子进程
        // 的权限，也不需要它：跟随默认网络由 libbox `DefaultNetworkMonitor`（K2）在系统回调上做。
        // 因此本臂返 None 是「没有事件可解析」的诚实答案，而非静默吞掉了什么。
        Platform::Android => None,
        // iOS：同答 None，**独立成臂**——与 Android 同答不同因。
        //
        // Android 那条的依据是 `spawn_network_watcher` 首行那个 `cfg!(any(macos, linux, windows))`
        // 早退（watcher 不 spawn，所以没有输入）。iOS 上那条 cfg 同样把它排除在外，但更靠前的
        // 事实是：核不在本进程里 —— 它跑在 NE 扩展进程内，而「跟随默认网络」在 iOS 上由系统在
        // 扩展生命周期里处理（路径变化经 `NWPathMonitor` / provider 的 reasserting 面通知核，
        // 不经我们的 stdout 解析腿）。⇒ 本臂返 None 同样是「没有事件可解析」，不是吞掉。
        //
        // **未验证**：iOS 侧的网络变化通知形态未真机取证；但本臂的答案不依赖那件事——只要
        // watcher 不 spawn，就没有行可解析。
        Platform::Ios => None,
        Platform::Win | Platform::Other => None,
    }
}

fn monitor_line_mentions_interface(line: &str, interface: &str) -> bool {
    line.split_whitespace().any(|token| {
        token.trim_matches(|character: char| {
            matches!(character, '[' | ']' | '(' | ')' | ',' | ':' | ';')
        }) == interface
    })
}

/// 这次路由变化是否可能改变某个节点走哪张网卡：只看变化的前缀有没有覆盖已知的探针 IP。
///
/// 未决根有四类：
///
/// | 类 | 来源 | 有 `probe_ips` 吗 |
/// |----|------|------------------|
/// | ① DNS/探针解析失败 | `route_binding.rs` 的 `RouteProbeOutcome::Unresolved` 腿 | **没有** |
/// | ② 有 IP 但 `query_route_interface` 无果（`decision: None`） | `route_binding.rs` 收集腿 | **有** |
/// | ③ 整轮 `PLAN_BUDGET` 超时被 `abort_all` | 任务没回过包 | **没有** |
/// | ④ `retain_available` 因接口消失剔除的绑定 | `RuntimeBindingPlan::retain_available` | **有** |
///
/// ②④ 与已决的根一样按覆盖关系判。①③ 没有 IP，在这里**不构成重算理由**：域名仍解析不出时，重启
/// 也得不到新信息，而订阅里只要有一个长期失效的域名，就会让路由表一动就整核重启。它们由
/// `src-tauri` 的 `reprobe_unresolved_roots` 在网络变化时补探，拿到 IP 后再回到这里按覆盖关系判。
pub fn route_replan_needed(impact: &NetworkChangeImpact, plan: &RuntimeBindingPlan) -> bool {
    if !impact.route {
        return false;
    }
    if impact.route_unknown {
        // 事件源确认「路由变了」却给不出前缀 ⇒ 它可以是**任何**前缀。诚实的答案只有一个：
        // 「存在某个具体前缀会让下面的已知腿判要重算吗」—— 即已知腿的**存在性闭包**，而不是
        // 另起一套更窄的判据。已知腿为真的充要条件是「某个具体前缀覆盖到某个 probe IP」，它可满足
        // **当且仅当** `probe_ips` 非空（取该 IP 的 /32 即可）。
        //
        // 旧判据 `!bindings.is_empty() || !unresolved_roots.is_empty()` 漏掉了全 native 的计划：
        // 同一份计划、同一条物理路由，事件源给出 `198.51.100.0/24` 就重算、给不出前缀就不重算 ——
        // 结论由**事件源的表达能力**决定而不是由事实决定，正是 F6 要治的沉默收窄留在 native 腿上。
        //
        // `bindings` 不必再单列：`route_binding.rs` 的收集腿在 match decision **之前**就
        // `probe_ips.insert`，`retain_available` 只缩 `bindings`、不动 `probe_ips`
        // ⇒ `bindings.keys() ⊆ probe_ips.keys()` 恒成立，写出来只是一段没有输入能证伪的宽度。
        return !plan.probe_ips.is_empty();
    }

    // `/0` 是默认出口本身，由 auto_detect_interface 原生跟随；未决根同样没有写 `bind_interface`、
    // 也在 auto_detect 之下，所以这一条对三类根一视同仁。只有比 /0 更具体、可能覆盖某个节点目标
    // 的路由才会让「原生 / 特殊绑定 / 未决」三种状态互相转换。
    impact
        .route_prefixes
        .iter()
        .filter(|prefix| prefix.prefix_len() > 0)
        .any(|prefix| plan.probe_ips.values().any(|ip| prefix.contains(*ip)))
}

/// 去抖窗到期时，把本窗累计的事实交给 `ProxyRuntime::handle_network_change`（src-tauri 侧，跨 crate 不可达）的**唯一出口**。
///
/// 空 impact 不是一次网络变化：送进去会落到 `else` 腿做一次真实出口探测，并向前端广播一帧
/// pending 置空状态（用户可见「正在检测」闪一下）。F4 把 Windows 回调的唤醒移到锁外之后，读侧的
/// `take_pending()` 可能正落在某次回调 unlock 与 `try_send` 之间 ⇒ 下一轮去抖必然拿到全空 impact，
/// 这条腿从「不可能」变成「微秒级窗口内确定会发生」。
///
/// **为什么返回 `Option` 而不是让两个调用点各写一次 `if`**：mac/Linux 腿本来就有守卫、Windows 腿
/// 没有 —— 「同一个决定在两处各写一遍」正是它们能漂移的原因。收成一个返回 `Option` 的出口后，
/// 想跳过守卫就得显式 `unwrap_or_default()`，删守卫不再是「少写一行」。接线由
/// `every_watcher_debounce_leg_funnels_through_the_empty_impact_guard` 逐平台钉住。
pub fn debounced_network_change(impact: NetworkChangeImpact) -> Option<NetworkChangeImpact> {
    (impact != NetworkChangeImpact::default()).then_some(impact)
}

#[cfg(test)]
mod tests;
