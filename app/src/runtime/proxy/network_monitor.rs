//! 通用网络变化 watcher 域：三平台事件源订阅（Windows IP Helper 回调 / macOS `route -n monitor` /
//! Linux `ip monitor`）、去抖合流，以及去抖后那一次网络变化的完整处置。
//!
//! L3：向下调 [`super::route_replan`] 的绑定失效判据与 [`super::platform_contracts`] 的平台探测，
//! 被 façade 的起核/停核腿挂载（依赖方向见设计 §B.4）。

#[cfg(desktop)]
use std::sync::Arc;
use std::time::Duration;

#[cfg(desktop)]
use polaris_config_engine::{
    builder::outbounds::required_bind_interfaces, user_config::app_config::UserConfig,
};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use polaris_helper_proto::Platform;
// 谓词里的 `test` 原子随代码一起走了（那批测试已迁进 `polaris-platform-events`），
// 但**平台原子必须留**：跨 crate 的 `pub` 治的是 `dead_code`，治不了导入侧的 `unused_imports`。
#[cfg(desktop)]
use polaris_platform_events::{debounced_network_change, NetworkChangeImpact};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use polaris_platform_events::{
    monitor_line_impact as network_monitor_line_impact, MacRouteMonitorParser,
};
// `NetworkMonitorUpdate` 只被 `route_network_watcher_once` 消费（macOS/Linux 专有）。
#[cfg(any(target_os = "macos", target_os = "linux"))]
use polaris_platform_events::NetworkMonitorUpdate;
use polaris_platform_events::{RoutePrefix, RuntimeBindingPlan};
use polaris_system_integration::route_probe::{
    is_default_route, is_link_local_or_multicast, RouteEntry,
};

#[cfg(desktop)]
use crate::runtime::route_binding::{needs_runtime_binding_plan, reprobe_unresolved_roots};
use crate::runtime::route_binding::{DEFAULT_ROUTE_PROBE_V4, DEFAULT_ROUTE_PROBE_V6};

#[cfg(desktop)]
use super::code;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use super::platform_contracts::linux_ip_monitor_binary;
#[cfg(desktop)]
use super::route_replan::{
    inferred_binding_replan_needed, interface_fingerprints_differ, required_interfaces_unavailable,
};
use super::{route_replan::InterfaceFingerprint, ProxyRuntime};

/// 通用网络变化 watcher 去抖窗口（合并 burst 链路变化）。沿用既有 `DnsInterfaceWatcher`
/// 默认去抖（`crates/system-integration` `dns_watcher` 单测锚定同值）。
pub(super) const NETWORK_WATCHER_DEBOUNCE_MS: u64 = 1500;
const NETWORK_WATCHER_RESTART_MAX: Duration = Duration::from_secs(30);

pub(super) fn network_watcher_restart_delay(consecutive_failures: u32) -> Duration {
    let shift = consecutive_failures.saturating_sub(1).min(5);
    Duration::from_secs(1u64 << shift).min(NETWORK_WATCHER_RESTART_MAX)
}

// ip -o 将同一条多路径路由的各跳用反斜杠分隔。失效标记只属于该跳。
#[cfg(target_os = "linux")]
pub(super) fn append_linux_routes(
    routes: &mut Vec<RouteEntry>,
    output: &str,
    family: polaris_system_integration::route_probe::IpFamily,
) {
    use polaris_system_integration::route_probe::parse_ip_route_line;
    let live = |s: &str| {
        !s.split_whitespace()
            .any(|w| matches!(w, "linkdown" | "dead"))
    };
    for line in output.lines() {
        let mut parts = line.split('\\');
        let Some(head) = parts.next().filter(|head| live(head)) else {
            continue;
        };
        routes.extend(parse_ip_route_line(head, family));
        for hop in parts.filter(|part| live(part) && part.trim_start().starts_with("nexthop ")) {
            routes.extend(parse_ip_route_line(&format!("{head} {hop}"), family));
        }
    }
}

/// 与绑定规划共用同一份物理路由。默认出口只看系统公开的主路由，
/// 不以 Polaris 自己的 TUN、Linux linkdown 或 Mac 作用域内的备用路由判在线。
#[cfg(desktop)]
fn desktop_routes() -> Option<Vec<RouteEntry>> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use polaris_system_integration::route_probe::IpFamily;
        use polaris_system_integration::{Command, CommandRunner, StdCommandRunner};

        let mut routes = Vec::new();
        for family in [IpFamily::V4, IpFamily::V6] {
            #[cfg(target_os = "macos")]
            let cmd = Command::new(
                "/usr/sbin/netstat",
                [
                    "-rn",
                    "-f",
                    match family {
                        IpFamily::V4 => "inet",
                        IpFamily::V6 => "inet6",
                    },
                ],
            );
            #[cfg(target_os = "linux")]
            let cmd = Command::new(
                linux_ip_monitor_binary(),
                [
                    "-o",
                    match family {
                        IpFamily::V4 => "-4",
                        IpFamily::V6 => "-6",
                    },
                    "route",
                    "show",
                ],
            );
            let output = StdCommandRunner
                .run(&cmd, Duration::from_secs(2))
                .ok()?
                .stdout;
            #[cfg(target_os = "macos")]
            routes.extend(
                polaris_system_integration::route_probe::parse_netstat_routes(&output, family)
                    .ok()?,
            );
            #[cfg(target_os = "linux")]
            append_linux_routes(&mut routes, &output, family);
        }
        // 主表无缺省路由时，策略路由仍可能有真实出口。fibmatch 只读内核选中的
        // 原始路由；不用所有表中的备用默认项或某个目标的 /32 判在线。
        #[cfg(target_os = "linux")]
        if !routes.iter().any(|r| is_default_route(&r.prefix)) {
            for (family, ip) in [
                (IpFamily::V4, DEFAULT_ROUTE_PROBE_V4),
                (IpFamily::V6, DEFAULT_ROUTE_PROBE_V6),
            ] {
                let cmd = Command::new(
                    linux_ip_monitor_binary(),
                    ["-o", "route", "get", "fibmatch", &ip.to_string()],
                );
                if let Ok(reply) = StdCommandRunner.run(&cmd, Duration::from_secs(2)) {
                    append_linux_routes(&mut routes, &reply.stdout, family);
                }
            }
        }
        Some(routes)
    }
    #[cfg(windows)]
    {
        use polaris_system_integration::route_probe::netinfo::WindowsNetInfoSource;
        super::platform_contracts::HelperWindowsNetInfo
            .routes()
            .ok()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    None
}

/// 仅当路由和网卡均已读到时更新状态。读取失败不表示断网。
pub(super) fn usable_routes(
    mut routes: Vec<RouteEntry>,
    interfaces: &InterfaceFingerprint,
    managed_tun: Option<&str>,
) -> Vec<RouteEntry> {
    routes.retain(|route| {
        let default = is_default_route(&route.prefix);
        let v6 = route.prefix.contains(':');
        managed_tun != Some(route.interface.as_str())
            && interfaces
                .get(&route.interface)
                .is_some_and(|(up, addresses)| {
                    // 只有链路本地地址时，保留同链路前缀，不能据此宣告默认出口已恢复。
                    *up && addresses.iter().any(|address| {
                        address.contains(':') == v6
                            && (!default || !is_link_local_or_multicast(address))
                    })
                })
    });
    routes
}

pub(super) fn default_interfaces(routes: &[RouteEntry]) -> [Option<String>; 2] {
    [false, true].map(|v6| {
        routes
            .iter()
            .find(|r| is_default_route(&r.prefix) && r.prefix.contains(':') == v6)
            .map(|r| r.interface.clone())
    })
}

/// 地址就绪过滤会隐藏仍在获取地址的 IPv4 出口。保留物理候选，
/// 避免第一条旧路由遮住另一张正在获取地址的网卡。
#[cfg(any(windows, test))]
pub(super) fn ipv4_recovery_interfaces(
    rows: &[RouteEntry],
    interfaces: &InterfaceFingerprint,
    managed_tun: Option<&str>,
) -> Vec<String> {
    rows.iter()
        .filter(|row| {
            row.prefix == polaris_system_integration::route_probe::DEFAULT_ROUTE_V4
                && managed_tun != Some(row.interface.as_str())
                && interfaces.get(&row.interface).is_some_and(|(up, _)| *up)
        })
        .map(|row| row.interface.clone())
        .collect()
}

/// 断网前有 IPv4 时，IPv6 路由通告可能先于 DHCP 到达。复用读数不全时的
/// 单次复查。没有 IPv4 正在分配的证据时，第二次仍只有 IPv6 也接受。
pub(super) fn needs_route_recheck(routes: Option<&[RouteEntry]>, restoring_ipv4: bool) -> bool {
    routes.is_none_or(|routes| {
        restoring_ipv4 && matches!(default_interfaces(routes), [None, Some(_)])
    })
}

/// 复查路由失败时，新的接口事实只能排除已失效的旧出口，不能推断出新出口。
pub(super) fn recovery_fallback(
    first: Option<Vec<RouteEntry>>,
    latest: &InterfaceFingerprint,
) -> Option<Vec<RouteEntry>> {
    let remaining = usable_routes(first?, latest, None);
    remaining
        .iter()
        .any(|row| is_default_route(&row.prefix))
        .then_some(remaining)
}

/// macOS route(8) may omit the interface even for a prefix update. Use the
/// physical table when available, retaining the original prefixes for logs.
#[cfg(any(target_os = "macos", test))]
pub(super) fn confirm_macos_route_change(
    impact: &mut polaris_platform_events::NetworkChangeImpact,
    refresh: bool,
    routes: &[RouteEntry],
    plan: &RuntimeBindingPlan,
) {
    if refresh || polaris_platform_events::route_replan_needed(impact, plan) {
        impact.route = physical_routes_affect_plan(routes, plan);
        impact.route_unknown = refresh && impact.route;
    }
}

/// Compare physical routes with the bindings after removing our own TUN.
pub(super) fn physical_routes_affect_plan(
    routes: &[RouteEntry],
    plan: &RuntimeBindingPlan,
) -> bool {
    if plan.probe_ips.is_empty() {
        return false;
    }
    let prefixes = routes
        .iter()
        .filter_map(|row| {
            let prefix = RoutePrefix::parse(&row.prefix)?;
            Some((prefix, row.interface.as_str()))
        })
        .collect::<Vec<_>>();
    // 各平台的同长前缀已按优先级排列。与起核时比较同一族的默认探测目的。
    let best = |ip| {
        prefixes
            .iter()
            .filter(|(prefix, _)| prefix.contains(ip))
            .min_by_key(|(prefix, _)| std::cmp::Reverse(prefix.prefix_len()))
            .map(|(_, name)| *name)
    };
    let v4 = best(DEFAULT_ROUTE_PROBE_V4);
    let v6 = best(DEFAULT_ROUTE_PROBE_V6);
    plan.probe_ips.iter().any(|(id, ip)| {
        let default = if ip.is_ipv4() { v4 } else { v6 };
        let selected = best(*ip).filter(|name| Some(*name) != default);
        selected != plan.bindings.get(id).map(String::as_str)
    })
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn spawn_route_monitor() -> Result<(tokio::process::Child, &'static str), String> {
    use std::process::Stdio;

    let (program, args): (&str, &[&str]) = if cfg!(target_os = "linux") {
        (
            linux_ip_monitor_binary(),
            &["monitor", "link", "address", "route", "netconf", "label"],
        )
    } else {
        ("route", &["-n", "monitor"])
    };
    let child = tokio::process::Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("起 `{program} {}` 失败：{error}", args.join(" ")))?;
    Ok((child, program))
}

#[cfg(desktop)]
impl ProxyRuntime {
    async fn observe_default_route(
        &self,
        generation: u64,
        interfaces: &mut Option<InterfaceFingerprint>,
        managed_tun: Option<&str>,
        restoring_ipv4: bool,
    ) -> Option<Vec<RouteEntry>> {
        let read = async || {
            tokio::task::spawn_blocking(desktop_routes)
                .await
                .ok()
                .flatten()
        };
        let first = match interfaces.as_ref() {
            Some(snapshot) => read()
                .await
                .map(|rows| usable_routes(rows, snapshot, managed_tun)),
            None => None,
        };
        if !needs_route_recheck(first.as_deref(), restoring_ipv4) {
            return first;
        }
        tokio::time::sleep(Duration::from_millis(NETWORK_WATCHER_DEBOUNCE_MS)).await;
        if self.gate.generation() != generation {
            return None;
        }
        // 恢复通知可能只有一次。复查失败时保留仍然可用的首次读数。
        #[cfg(not(windows))]
        let next = self.observe_network_interfaces().await;
        #[cfg(windows)]
        let (next, tentative) = {
            let Ok((rows, tentative)) =
                tokio::task::spawn_blocking(crate::commands::system::windows_network_interfaces)
                    .await
            else {
                return first;
            };
            let next = super::route_replan::observed_interface_fingerprint(
                Ok(rows),
                polaris_helper_proto::Platform::Win,
            );
            (next, tentative)
        };
        let Some(snapshot) = next.as_ref() else {
            return first;
        };
        let Some(rows) = read().await else {
            return recovery_fallback(first, snapshot);
        };
        #[cfg(windows)]
        let mut ipv4_exits = ipv4_recovery_interfaces(&rows, snapshot, managed_tun);
        let routes = usable_routes(rows, snapshot, managed_tun);
        *interfaces = next;
        #[cfg(windows)]
        if restoring_ipv4 && !tentative.is_empty() {
            // IPv4 路由未发布时只查当前上线的接口，不能因旧租约或
            // 另一张闲置网卡开着 DHCP 就阻止纯 IPv6 恢复。
            if let [None, Some(ipv6_exit)] = default_interfaces(&routes) {
                if ipv4_exits.is_empty() {
                    ipv4_exits.push(ipv6_exit);
                }
                if ipv4_exits.iter().any(|name| tentative.contains(name)) {
                    return None;
                }
            }
        }
        Some(routes)
    }

    // 事件源重建时不能用新快照覆盖旧出口。监听间隙可能已换网。
    fn has_network_baseline(&self) -> bool {
        self.network_offline()
            || self
                .runtime_binding_state
                .lock()
                .is_ok_and(|state| state.default_interfaces.is_some())
    }

    async fn prime_network_availability(&self, generation: u64, managed_tun: Option<&str>) {
        let mut interfaces = self.observe_network_interfaces().await;
        if let Some(routes) = self
            .observe_default_route(generation, &mut interfaces, managed_tun, false)
            .await
        {
            let defaults = default_interfaces(&routes);
            if defaults == [None, None] {
                self.update_network_availability(generation, false);
            } else if let Ok(mut state) = self.runtime_binding_state.lock() {
                if self.gate.generation() == generation {
                    state.default_interfaces = Some(defaults);
                }
            }
        }
    }
}

impl ProxyRuntime {
    pub(super) fn update_network_availability(&self, generation: u64, available: bool) {
        let Ok(mut status) = self.status.write() else {
            return;
        };
        let offline = !available;
        if self.gate.generation() != generation
            || !status.running
            || status.network_offline == offline
        {
            return;
        }
        status.network_offline = offline;
        drop(status);
        #[cfg(desktop)]
        self.notify_native_service(super::NativeServiceEvent::NetworkAvailability {
            generation,
            available,
        });
    }

    pub(super) fn finish_network_observation(
        &self,
        generation: u64,
        recovered: bool,
        dns: Result<bool, String>,
    ) {
        if recovered {
            self.update_network_availability(generation, true);
        }
        match dns {
            Ok(false) => {}
            Ok(true) => self.publish_dns_reconcile_failure(generation, None),
            Err(reason) => self.publish_dns_reconcile_failure(generation, Some(&reason)),
        }
    }
}

#[cfg(desktop)]
impl ProxyRuntime {
    /// 起通用网络变化 watcher。三平台均在核就绪后启动；已在跑则先停旧再起新（幂等）。
    ///
    /// **Android / iOS 不起**：移动端的网络变化由原生侧（Android `DefaultNetworkMonitor`）直接喂给进程内
    /// libbox，没有推到 Rust 的腿（数据面桥是「Rust 拉」，见 `StatsBridge.kt` 头注），故
    /// [`Self::handle_network_change`] 在那里不会被调。依赖它的网络场景命中态在 Android 上**只靠 canary
    /// 周期探测**翻转（上界 = `network_canary::CANARY_PROBE_INTERVAL` + 一次查询超时），不会先被置为「未知」；
    /// 该兜底由 `network_canary/tests` 的 `periodic_probe_alone_flips_match_within_one_interval` 钉住。
    pub(super) fn spawn_network_watcher(
        self: &Arc<Self>,
        generation: u64,
        managed_tun_interface: Option<String>,
    ) {
        // The existing task handle and its receipt token are installed under one custody lock.
        // A poisoned slot must never create an unowned additional monitor.
        if let Ok(mut slot) = self.network_watcher.lock() {
            let Some(token) = self.coex.begin_watcher(generation) else {
                return;
            };
            if let Some(old) = slot.take() {
                old.abort();
            }
            let this = Arc::clone(self);
            let task = tokio::spawn(async move {
                this.network_watcher_loop(generation, token, managed_tun_interface)
                    .await
            });
            *slot = Some(task);
        } else {
            self.coex.watcher_unavailable();
        }
    }

    /// 一次去抖后的网络变化：DNS 重灌先走独立门控，再处理绑定状态与出口恢复。
    /// 显式绑定失效 fail-closed（保留当前核、告警、不改默认出口）；推断绑定失效或路由变化则重启
    /// TUN，在接口撤销后重新读取真实物理路由；宿主转发变化只热应用 TUN，不重启。
    pub(super) async fn handle_network_change(
        self: &Arc<Self>,
        mut impact: NetworkChangeImpact,
        generation: u64,
    ) {
        if self.gate.generation() != generation {
            return;
        }
        self.revoke_protected_physical_root();
        // Wake the Wi-Fi probe before DNS reconciliation or a possible Core restart.
        self.invalidate_network_canary(&impact);
        let previous = self
            .runtime_binding_state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default();
        let mut observed = self.observe_network_interfaces().await;
        let was_offline = self.network_offline();
        let restoring_ipv4 =
            was_offline && matches!(previous.default_interfaces, Some([Some(_), _]));
        let managed_tun = previous
            .managed_tun_interface
            .as_ref()
            .and_then(|id| id.alias());
        let routes = self
            .observe_default_route(generation, &mut observed, managed_tun, restoring_ipv4)
            .await;
        if self.gate.generation() != generation {
            return;
        }
        let defaults = routes.as_deref().map(default_interfaces);
        let offline = defaults
            .as_ref()
            .map_or(was_offline, |d| d == &[None, None]);
        let changed_exit = defaults
            .as_ref()
            .zip(previous.default_interfaces.as_ref())
            .is_some_and(|(new, old)| new != old);
        if offline {
            self.update_network_availability(generation, false);
        }
        // 网络代次只在接口事实变了（或读不到、无从比较）时进一格：此刻在飞的测速结果量的是哪张网已经
        // 说不清，由测速侧据此作废。Windows 的接口参数 / 路由寿命刷新这类通知不改变接口事实，
        // 无条件进位会把整轮在飞测速误判为「网络发生变化」。判定在 DNS 对账之前、基线随即写回，
        // 下面任何早退或长 await 都不会让代次滞后或基线过期。
        if previous
            .interface_fingerprint
            .as_ref()
            .zip(observed.as_ref())
            .is_none_or(|(before, after)| interface_fingerprints_differ(before, after, managed_tun))
            || offline != was_offline
            || changed_exit
        {
            let epoch = self
                .network_epoch
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1;
            log::info!("网络接口事实变化 → 网络代次进至 {epoch}");
        }
        // 保留断网前的绑定依据。等待系统恢复出口，期间不重启、不换节点、不回灌 DNS。
        if offline {
            return;
        }
        if let Some(routes) = &routes {
            let refresh = impact.route_unknown
                || was_offline
                || changed_exit
                || previous.default_interfaces.is_none();
            #[cfg(target_os = "macos")]
            confirm_macos_route_change(&mut impact, refresh, routes, &previous.plan);
            #[cfg(not(target_os = "macos"))]
            if refresh {
                // The Linux main table does not include every policy route.
                impact.route = true;
                impact.route_unknown = physical_routes_affect_plan(routes, &previous.plan);
            }
        }
        if let (Some(fingerprint), Ok(mut state)) =
            (observed.clone(), self.runtime_binding_state.lock())
        {
            state.interface_fingerprint = Some(fingerprint);
            if defaults.is_some() {
                state.default_interfaces = defaults;
            }
        }
        // 先在恢复后的接口重灌 DNS，再通知补更和自动测速，避免第一轮抢在 DNS 之前。
        let dns = self.reconcile_system_dns_best_effort(generation).await;
        if self.gate.generation() != generation {
            return;
        }
        self.finish_network_observation(generation, was_offline, dns);
        let Some(config) = self
            .current_config
            .read()
            .ok()
            .and_then(|config| config.clone())
            .and_then(|config| serde_json::from_value::<UserConfig>(config).ok())
        else {
            self.schedule_network_recovery_refresh();
            return;
        };
        let required = required_bind_interfaces(&config);
        let unavailable = observed
            .as_ref()
            .map(|fingerprint| required_interfaces_unavailable(&required, fingerprint))
            .unwrap_or_else(|| previous.explicit_unavailable.clone());
        let explicit_recovered =
            !previous.explicit_unavailable.is_empty() && unavailable.is_empty();

        if unavailable != previous.explicit_unavailable {
            if unavailable.is_empty() {
                self.clear_nonfatal_error_if(code::OUTBOUND_INTERFACE_UNAVAILABLE);
                log::info!("显式绑定网卡已恢复，准备重启以重新建立受约束连接");
            } else {
                let message = unavailable.diagnostic();
                log::warn!("运行期显式绑定网卡不可用：{message}");
                self.set_nonfatal_error(&message, code::OUTBOUND_INTERFACE_UNAVAILABLE);
            }
        }

        if let Ok(mut state) = self.runtime_binding_state.lock() {
            state.explicit_unavailable = unavailable.clone();
        }

        if !unavailable.is_empty() {
            // 重启的启动前置门也会拒绝同一显式绑定；此时拆掉仍可服务其它节点的旧核只会扩大断流。
            self.schedule_network_recovery_refresh();
            return;
        }

        let replan_needed = |plan: &RuntimeBindingPlan| {
            inferred_binding_replan_needed(
                &impact,
                plan,
                previous.interface_fingerprint.as_ref(),
                observed.as_ref(),
                managed_tun,
            )
        };
        let mut inferred_binding_changed = replan_needed(&previous.plan);
        // 接管方式取**本平台生效值**（[`ProxyModeType::effective_on`]）。路径全称用完整路径而非
        // `use`：本文件的 `Platform` 导入是 cfg(mac|linux) 门控的（见文件头那段），
        // 而本判据在三平台都要跑。Android 上零行为差，且整条 watcher 在那里根本不起
        // （见 `spawn_network_watcher` 的平台早退）。
        let uses_binding_plan = config
            .proxy_mode_type
            .effective_on(polaris_helper_proto::Platform::current())
            .is_tun()
            && needs_runtime_binding_plan(&config);
        // 起核时没解析出的节点借这次网络变化补探：仍没解析出就不动；解析出来的按已知节点判断，
        // 确实要走另一张网卡才重启。
        if uses_binding_plan && !explicit_recovered && !inferred_binding_changed {
            let mut plan = previous.plan.clone();
            let needs_binding = reprobe_unresolved_roots(&mut plan).await;
            if self.gate.generation() != generation {
                return;
            }
            inferred_binding_changed = needs_binding || replan_needed(&plan);
            if let Ok(mut state) = self.runtime_binding_state.lock() {
                // 补探期间配置热应用可能换了计划，旧计划的结果不覆盖它。
                if state.plan == previous.plan {
                    state.plan = plan;
                }
            }
        }
        let inferred_replan = uses_binding_plan && inferred_binding_changed;
        // 已保存 MAC 过滤的 TUN 随宿主转发开关在降级与完整配置间切换。Core 原地替换 tun-in，
        // 所以走规则文件变化同一条「按已接受配置重建再热应用」，不重启。
        if explicit_recovered || inferred_replan {
            // 活 TUN 下查节点目的路由只会命中 Polaris 自己；必须由既有重启编排先撤 TUN，再规划。
            // 重启按当前转发事实重新生成，转发变化随之生效。
            log::info!(
                "网络绑定事实变化：route={} routeUnknown={} routePrefixes={} inferredBindingChanged={} explicitRecovered={} → 调度重启重规划",
                impact.route,
                impact.route_unknown,
                impact.route_prefixes.len(),
                inferred_binding_changed,
                explicit_recovered
            );
            self.schedule_restart_for_generation(generation);
        } else {
            if self.forwarding_recovery_needed(generation, &config) {
                self.schedule_forwarding_reconcile(generation);
            }
            self.schedule_network_recovery_refresh();
        }
    }

    fn forwarding_recovery_needed(&self, generation: u64, config: &UserConfig) -> bool {
        self.runtime_config_baseline.read().is_ok_and(|baseline| {
            baseline.as_ref().is_some_and(|baseline| {
                baseline.generation == generation
                    && super::lan_gateway::forwarding_changed(
                        config,
                        &baseline.generated,
                        super::platform_tag(),
                    )
            })
        })
    }

    pub(super) fn schedule_forwarding_reconcile(self: &Arc<Self>, generation: u64) {
        {
            let Ok(mut state) = self.runtime_binding_state.lock() else {
                return;
            };
            if self.core_generation() != generation || state.forwarding_recovery == Some(generation)
            {
                return;
            }
            state.forwarding_recovery = Some(generation);
        }
        let runtime = Arc::downgrade(self);
        let mut events = self.runtime_apply_events.subscribe();
        let generation_changed = Arc::clone(&self.gen_changed);
        tokio::spawn(async move {
            loop {
                let changed = generation_changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                let Some(owner) = runtime.upgrade() else {
                    return;
                };
                let serial = owner.switch_serial.lock().await;
                let live = owner.gate.try_idle_generation() == Some(generation)
                    && owner.core_running()
                    && !owner.network_offline();
                if !live || !owner.runtime_configuration_unsettled_for_recovery() {
                    if let Ok(mut state) = owner.runtime_binding_state.lock() {
                        state
                            .forwarding_recovery
                            .take_if(|queued| *queued == generation);
                    }
                    // Release the slot before the RPC so a later forwarding change may queue.
                    if live
                        && owner
                            .current_config_snapshot()
                            .and_then(|config| serde_json::from_value(config).ok())
                            .is_some_and(|config| {
                                owner.forwarding_recovery_needed(generation, &config)
                            })
                    {
                        let status = owner
                            .reconcile_forwarding(generation, &serial)
                            .await
                            .map(|result| (result.status, result.reasons));
                        log::info!("宿主转发变化 → TUN 按已接受配置重建并热应用：{status:?}");
                    }
                    return;
                }
                drop(serial);
                drop(owner);
                tokio::select! {
                    () = &mut changed => {},
                    result = events.changed() => if result.is_err() { return },
                }
            }
        });
    }

    /// watcher 主循环：macOS 长驻 `route -n monitor`，Linux 长驻带 label 的 `ip monitor`；逐行分类
    /// 接口/路由影响，去抖窗口（[`NETWORK_WATCHER_DEBOUNCE_MS`]）合并 burst 后统一处理。
    ///
    /// 注：`crates/system-integration::dns_watcher::DnsInterfaceWatcher` 封装同款「行缓冲 + 去抖 + 门控」状态机
    /// 并有离线单测；此处 async 子进程驱动用 `tokio` 原生去抖（`BufReader::lines` 已按行切分 → 无需其行缓冲；
    /// 其借用闭包设计 `!Send`、不宜跨 await 持有于长驻任务）。macOS 分类仍复用该 crate 的纯函数。
    ///
    async fn network_watcher_loop(
        self: Arc<Self>,
        generation: u64,
        token: u64,
        managed_tun_interface: Option<String>,
    ) {
        // 非 TUN 会话起核时不采接口指纹；这里补一份基线，网络代次才能按「事实是否真变」判定。
        if self
            .runtime_binding_state
            .lock()
            .is_ok_and(|state| state.interface_fingerprint.is_none())
        {
            if let Some(fingerprint) = self.observe_network_interfaces().await {
                if let Ok(mut state) = self.runtime_binding_state.lock() {
                    state.interface_fingerprint.get_or_insert(fingerprint);
                }
            }
        }
        let mut consecutive_failures = 0u32;
        loop {
            let started = std::time::Instant::now();
            let error = match self
                .network_watcher_once(generation, token, managed_tun_interface.as_deref())
                .await
            {
                Ok(()) => "事件源意外结束".to_owned(),
                Err(error) => error,
            };
            self.coex.watcher(generation, token, false);
            consecutive_failures = if started.elapsed() >= Duration::from_secs(60) {
                1
            } else {
                consecutive_failures.saturating_add(1)
            };
            let delay = network_watcher_restart_delay(consecutive_failures);
            log::warn!(
                "网络变化 watcher 已退出：{error}；{}ms 后重建（连续失败 {consecutive_failures} 次）",
                delay.as_millis()
            );
            tokio::time::sleep(delay).await;
        }
    }

    async fn network_watcher_once(
        self: &Arc<Self>,
        generation: u64,
        token: u64,
        managed_tun_interface: Option<&str>,
    ) -> Result<(), String> {
        #[cfg(windows)]
        {
            let ignored = self
                .runtime_binding_state
                .lock()
                .map(|state| Arc::clone(&state.watcher_tun_aliases))
                .map_err(|_| "TUN 别名登记状态不可用".to_owned())?;
            let (subscription, mut events) =
                crate::runtime::windows_network_change::subscribe(managed_tun_interface, ignored)
                    .map_err(|error| format!("订阅 Windows 接口/路由变化失败：{error}"))?;
            self.coex.watcher(generation, token, true);
            let debounce = std::time::Duration::from_millis(NETWORK_WATCHER_DEBOUNCE_MS);
            let mut deadline = Some(tokio::time::Instant::now() + debounce);
            let mut initial = true;
            loop {
                let debounce_elapsed = async {
                    match deadline {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending::<()>().await,
                    }
                };
                tokio::select! {
                    event = events.recv() => match event {
                        Some(()) if subscription.should_observe(self.network_offline()) => {
                            self.coex_network_receipt(generation, token);
                            deadline.get_or_insert_with(|| tokio::time::Instant::now() + debounce);
                        },
                        Some(()) => {},
                        None => return Err("Windows IP 接口事件流已关闭".to_owned()),
                    },
                    () = debounce_elapsed => {
                        deadline = None;
                        let pending = subscription.take_pending();
                        if let Some(impact) = debounced_network_change(NetworkChangeImpact {
                            interface: pending.interface || (initial && self.has_network_baseline()),
                            // 仅地址就绪时复查物理路由，不因原接口换了地址就重启绑定。
                            route: pending.route || self.network_offline(),
                            route_prefixes: pending.route_prefixes,
                            route_unknown: pending.route_unknown,
                        }) {
                            self.handle_network_change(impact, generation).await;
                        } else if initial {
                            self.prime_network_availability(generation, managed_tun_interface).await;
                        }
                        initial = false;
                    }
                }
            }
        }

        #[cfg(target_os = "linux")]
        if let Some(ifindex) = managed_tun_interface
            .filter(|name| *name == polaris_helper_proto::linux_dns::TUN_INTERFACE_NAME)
            .and_then(|name| nix::net::if_::if_nametoindex(name).ok())
            .and_then(|index| i32::try_from(index).ok())
        {
            return tokio::select! {
                result = self.route_network_watcher_once(generation, token, managed_tun_interface) => result,
                () = self.watch_linux_resolved_dns(generation, ifindex) => Ok(()),
            };
        }

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        return self
            .route_network_watcher_once(generation, token, managed_tun_interface)
            .await;

        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        {
            let _ = (generation, token, managed_tun_interface);
            Ok(())
        }
    }

    #[cfg(target_os = "linux")]
    async fn watch_linux_resolved_dns(self: &Arc<Self>, generation: u64, ifindex: i32) {
        let mut failures = 0u32;
        loop {
            let started = tokio::time::Instant::now();
            let result = self
                .watch_linux_resolved_dns_once(generation, ifindex)
                .await;
            failures = if started.elapsed() >= Duration::from_secs(60) {
                1
            } else {
                failures.saturating_add(1)
            };
            log::debug!("systemd-resolved DNS watcher ended: {result:?}");
            tokio::time::sleep(network_watcher_restart_delay(failures)).await;
        }
    }

    #[cfg(target_os = "linux")]
    async fn watch_linux_resolved_dns_once(
        self: &Arc<Self>,
        generation: u64,
        ifindex: i32,
    ) -> zbus::Result<()> {
        use futures::StreamExt;
        use zbus::fdo::{Error, PropertiesProxy};
        use zbus::proxy::{CacheProperties, MethodFlags};

        const SERVICE: &str = "org.freedesktop.resolve1";
        const MANAGER: &str = "org.freedesktop.resolve1.Manager";
        type Servers = Vec<(i32, i32, Vec<u8>)>;

        let bus = zbus::Connection::system().await?;
        let properties = PropertiesProxy::builder(&bus)
            .destination(SERVICE)
            .path("/org/freedesktop/resolve1")
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        // Link.DNS itself emits no change signal. Manager.DNS includes the link index
        // and changes both on SetLinkDNS and RevertLink. Subscribe before the first read.
        let mut owners = properties.inner().receive_owner_changed().await?;
        let mut changes = properties
            .receive_properties_changed_with_args(&[(0, MANAGER)])
            .await?;
        let read_servers = || async {
            // TUN can run with system DNS takeover disabled and resolved stopped.
            let result = properties
                .inner()
                .call_with_flags::<_, _, zbus::OwnedVariant>(
                    "Get",
                    MethodFlags::NO_AUTO_START,
                    &(MANAGER, "DNS"),
                )
                .await;
            match result {
                Ok(value) => Ok(value.map(Servers::try_from).transpose()?),
                Err(zbus::Error::FDO(error))
                    if matches!(*error, Error::ServiceUnknown(_) | Error::NameHasNoOwner(_)) =>
                {
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        };
        let mut has_dns = true;
        let mut deadline = None;
        let mut servers = read_servers().await?;
        loop {
            if let Some(servers) = servers {
                update_linux_dns_deadline(&mut has_dns, &mut deadline, ifindex, &servers);
            }
            servers = tokio::select! {
                event = changes.next() => {
                    let Some(event) = event else { return Ok(()); };
                    let args = event.args()?;
                    match args.changed_properties().get("DNS") {
                        Some(value) => Some(value.try_clone()?.downcast::<Servers>()?),
                        None if args.invalidated_properties().contains(&"DNS") => read_servers().await?,
                        None => None,
                    }
                }
                owner = owners.next() => {
                    let Some(owner) = owner else { return Ok(()); };
                    deadline = None;
                    has_dns = true;
                    if owner.is_some() { read_servers().await? } else { None }
                }
                () = async {
                    match deadline {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                } => {
                    deadline = None;
                    if !self.network_offline() {
                        let dns = self.reconcile_system_dns_best_effort(generation).await;
                        self.finish_network_observation(generation, false, dns);
                    }
                    None
                }
            };
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn route_network_watcher_once(
        self: &Arc<Self>,
        generation: u64,
        token: u64,
        managed_tun_interface: Option<&str>,
    ) -> Result<(), String> {
        use tokio::io::{AsyncBufReadExt, BufReader};

        let (mut child, program) = spawn_route_monitor()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("`{program}` 未提供 stdout"))?;
        let mut lines = BufReader::new(stdout).lines();
        self.coex.watcher(generation, token, true);
        let debounce = std::time::Duration::from_millis(NETWORK_WATCHER_DEBOUNCE_MS);
        let mut deadline = Some(tokio::time::Instant::now() + debounce);
        let mut initial = true;
        let mut pending_impact = NetworkChangeImpact::default();
        let mut mac_parser = MacRouteMonitorParser::default();
        loop {
            let debounce_elapsed = async {
                match deadline {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(l)) => {
                        // macOS 的 route monitor 把一条路由拆成事件头、sockaddrs 字段和地址值三行；
                        // 必须聚合后才能取得 DST/NETMASK/IFP。Linux 每行已经是完整 netlink 文本。
                        let update = if cfg!(target_os = "macos") {
                            mac_parser.push_line(&l, managed_tun_interface)
                        } else {
                            let impact = network_monitor_line_impact(
                                Platform::current(),
                                &l,
                                managed_tun_interface,
                            );
                            NetworkMonitorUpdate {
                                observed_event: impact.is_some(),
                                impact,
                            }
                        };
                        if let Some(impact) = update.impact {
                            pending_impact.merge(impact);
                        }
                        if update.observed_event {
                            self.coex_network_receipt(generation, token);
                            deadline.get_or_insert_with(|| tokio::time::Instant::now() + debounce);
                        }
                    }
                    Ok(None) => {
                        let status = child.try_wait().ok().flatten();
                        return Err(format!("`{program}` 输出流 EOF（status={status:?}）"));
                    }
                    Err(error) => return Err(format!("读取 `{program}` 事件流失败：{error}")),
                },
                () = debounce_elapsed => {
                    deadline = None;
                    if cfg!(target_os = "macos") {
                        if let Some(impact) = mac_parser.take_incomplete() {
                            pending_impact.merge(impact);
                        }
                    }
                    let mut impact = std::mem::take(&mut pending_impact);
                    impact.interface |= initial && self.has_network_baseline();
                    if let Some(impact) = debounced_network_change(impact) {
                        self.handle_network_change(impact, generation).await;
                    } else if initial {
                        self.prime_network_availability(generation, managed_tun_interface).await;
                    }
                    #[cfg(target_os = "macos")]
                    if initial {
                        self.reconcile_deferred_dns_after_subscribe(generation).await;
                    }
                    initial = false;
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) fn update_linux_dns_deadline(
    has_dns: &mut bool,
    deadline: &mut Option<tokio::time::Instant>,
    ifindex: i32,
    servers: &[(i32, i32, Vec<u8>)],
) {
    let present = servers.iter().any(|(index, _, _)| *index == ifindex);
    if std::mem::replace(has_dns, present) != present {
        *deadline = (!present).then(|| {
            tokio::time::Instant::now() + Duration::from_millis(NETWORK_WATCHER_DEBOUNCE_MS)
        });
    }
}
