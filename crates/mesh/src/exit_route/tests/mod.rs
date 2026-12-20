use super::*;
use polaris_config_engine::user_config::proxy_mode::{ProxyMode, ProxyModeType};
use polaris_config_engine::user_config::server_config::{ServerConfig, TailscaleSettings};
use std::sync::{Arc, Mutex};

/// 记录型 op mock：记录 run_route 调用 + 返回可配置 utun/iface。
type RouteLog = Vec<(String, String, Vec<String>)>; // (op, iface, cidrs)
type EndpointLookup = (String, Option<u32>);
#[derive(Default, Clone)]
struct MockOp {
    routes: Arc<Mutex<RouteLog>>,
    utuns: Arc<Mutex<Option<HashSet<String>>>>,
    tailnet_iface: Arc<Mutex<Option<String>>>,
    route_ok: Arc<Mutex<bool>>,
    route_ack: Arc<Mutex<Option<bool>>>,
    macos_routes: Arc<Mutex<Vec<String>>>,
    last_endpoint: Arc<Mutex<Option<EndpointLookup>>>,
    socket: Arc<Mutex<Option<MacosUtunSocket>>>,
    /// 模拟 macOS 轮询：反查期间跑 N 轮，每轮先查 `cancelled()`；被取消即返 None。
    /// `poll_rounds` = 剩余轮数（0 = 不轮询，立即返 `tailnet_iface`）。
    poll_rounds: Arc<Mutex<u32>>,
    /// 真实跑过的轮数（断言「取消后一个周期内退出」）。
    polls_done: Arc<Mutex<u32>>,
    /// 每轮轮询中执行的钩子（测试用它在指定轮次触发 cancel）。
    #[allow(clippy::type_complexity)]
    on_poll: Arc<Mutex<Option<Box<dyn Fn(u32) + Send>>>>,
    /// 反查**成功返回之前**执行的钩子（测试用它复现「find 返回 Some 后才被取消」这个安全点）。
    #[allow(clippy::type_complexity)]
    on_found: Arc<Mutex<Option<Box<dyn Fn() + Send>>>>,
    /// `run_route` 执行期间的钩子（收到 op="add"|"del"）。用它复现**锁内**那段真实 await
    /// （`clear_inner` 的 `route del`）期间发生的取消 —— 那正是 `apply` 二次快照会吞掉的窗口。
    #[allow(clippy::type_complexity)]
    on_route: Arc<Mutex<Option<Box<dyn Fn(&str) + Send>>>>,
}

#[async_trait]
impl ExitRouteOp for MockOp {
    async fn run_route(
        &self,
        op: &str,
        iface: &str,
        socket: Option<MacosUtunSocket>,
        cidrs: &[String],
    ) -> bool {
        if socket.is_some() && *self.socket.lock().unwrap() != socket {
            return true;
        }
        if let Some(hook) = self.on_route.lock().unwrap().as_ref() {
            hook(op);
        }
        self.routes
            .lock()
            .unwrap()
            .push((op.to_string(), iface.to_string(), cidrs.to_vec()));
        let ok = *self.route_ok.lock().unwrap();
        if ok {
            let mut present = self.macos_routes.lock().unwrap();
            if op == "add" {
                present.extend_from_slice(cidrs);
            } else {
                present.retain(|cidr| !cidrs.contains(cidr));
            }
        }
        self.route_ack.lock().unwrap().unwrap_or(ok)
    }
    async fn macos_scoped_routes(
        &self,
        iface: &str,
        socket: MacosUtunSocket,
        cidrs: &[String],
    ) -> Option<MacosScopedRoutes> {
        if !self.utuns.lock().unwrap().as_ref()?.contains(iface)
            || *self.socket.lock().unwrap() != Some(socket)
        {
            return Some(MacosScopedRoutes::Retired);
        }
        let present = self.macos_routes.lock().unwrap();
        Some(MacosScopedRoutes::Present(
            cidrs
                .iter()
                .filter(|cidr| present.contains(cidr))
                .cloned()
                .collect(),
        ))
    }
    async fn find_tailnet_iface(
        &self,
        server_id: &str,
        core_pid: Option<u32>,
        cancelled: &(dyn Fn() -> bool + Send + Sync),
    ) -> Option<(String, MacosUtunSocket)> {
        *self.last_endpoint.lock().unwrap() = Some((server_id.to_owned(), core_pid));
        // 契约实现：每个轮询点先查取消判据（真实现见 runtime/mesh.rs `poll_for_tailnet_iface`）。
        let rounds = *self.poll_rounds.lock().unwrap();
        for r in 0..rounds {
            *self.polls_done.lock().unwrap() += 1;
            if let Some(hook) = self.on_poll.lock().unwrap().as_ref() {
                hook(r); // 模拟本轮期间外部发生取消（停核腿在锁外调 cancel）
            }
            if cancelled() {
                return None;
            }
        }
        let found = self.tailnet_iface.lock().unwrap().clone();
        if found.is_some() {
            if let Some(hook) = self.on_found.lock().unwrap().as_ref() {
                hook();
            }
        }
        found.zip(*self.socket.lock().unwrap())
    }
}

fn ts_system_exit_server(exit_node: Option<&str>) -> ServerConfig {
    let ts = TailscaleSettings {
        reverse_mesh: Some(true), // system_interface
        exit_node: exit_node.map(|n| n.to_string()),
        ..Default::default()
    };
    ServerConfig {
        id: "ts1".into(),
        name: "ts".into(),
        protocol: Protocol::Tailscale,
        tailscale_settings: Some(Box::new(ts)),
        ..Default::default()
    }
}

fn config_with(server: ServerConfig) -> UserConfig {
    UserConfig {
        selected_server_id: Some(server.id.clone()),
        proxy_mode_type: ProxyModeType::Tun,
        servers: vec![server],
        ..Default::default()
    }
}

// ── plan_mesh_exit_route ──────────────────────────────────────

#[test]
fn plan_none_when_no_ts() {
    let cfg = UserConfig::default();
    assert!(plan_mesh_exit_route(&cfg, false).is_none());
}

#[test]
fn plan_none_when_ts_not_system() {
    let mut s = ts_system_exit_server(Some("100.64.0.1"));
    s.tailscale_settings.as_mut().unwrap().reverse_mesh = Some(false);
    let cfg = config_with(s);
    assert!(plan_mesh_exit_route(&cfg, false).is_none());
}

#[test]
fn plan_none_when_no_exit_node() {
    let cfg = config_with(ts_system_exit_server(None));
    assert!(plan_mesh_exit_route(&cfg, false).is_none());
}

#[test]
fn plan_some_when_system_exit_node_v4_only() {
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let plan = plan_mesh_exit_route(&cfg, false).unwrap();
    assert_eq!(plan.server_id, "ts1");
    assert_eq!(plan.iface, TS_SYSTEM_INTERFACE_NAME);
    assert_eq!(plan.cidrs, vec!["0.0.0.0/0"]);
}

#[test]
fn plan_includes_v6_when_enabled() {
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let plan = plan_mesh_exit_route(&cfg, true).unwrap();
    assert_eq!(plan.cidrs, vec!["0.0.0.0/0", "::/0"]);
}

/// System（reverseMesh）内核接口的平台支持面：**只有 mac / linux 支持**。
///
/// # 两半各带正对照（缺一就没有牙）
///
/// - **禁的那半**：Win / Android / Other 必须 false。只写这半会被「谓词整个坏掉、全平台都
///   false」骗过 —— 那种情形下 mac/linux 用户的 System 出口会静默降级成 gVisor，没有任何东西会红。
/// - **准的那半**：Mac/Linux 必须**仍然** true。这是每一轮收紧兜底时的桌面零回归判据。
#[test]
fn plan_only_follows_exact_selected_tailscale_node() {
    let mut first = ts_system_exit_server(Some("100.64.0.1"));
    first.id = "ts-first".into();
    first.tailscale_settings.as_mut().unwrap().reverse_mesh = Some(false);
    let mut second = ts_system_exit_server(Some("100.64.0.2"));
    second.id = "ts-selected".into();
    let mut cfg = config_with(second);
    cfg.servers.insert(0, first);
    assert_eq!(
        plan_mesh_exit_route(&cfg, false).unwrap().server_id,
        "ts-selected"
    );
    cfg.selected_server_id = Some("ts-first".into());
    assert!(plan_mesh_exit_route(&cfg, false).is_none());
    cfg.selected_server_id = None;
    assert!(plan_mesh_exit_route(&cfg, false).is_none());
}

#[test]
fn plan_yields_when_tailscale_is_not_selected_or_traffic_is_not_tun() {
    let mut cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    cfg.servers.push(ServerConfig {
        id: "vless".into(),
        protocol: Protocol::Vless,
        ..Default::default()
    });
    cfg.selected_server_id = Some("vless".into());
    assert!(plan_mesh_exit_route(&cfg, false).is_none());
    cfg.selected_server_id = Some("ts1".into());
    cfg.proxy_mode = ProxyMode::Direct;
    assert!(plan_mesh_exit_route(&cfg, false).is_none());
    cfg.proxy_mode = ProxyMode::Smart;
    for mode in [ProxyModeType::Manual, ProxyModeType::SystemProxy] {
        cfg.proxy_mode_type = mode;
        assert!(plan_mesh_exit_route(&cfg, false).is_none());
    }
}

#[test]
fn mesh_system_supported_is_mac_and_linux_only() {
    // 禁：Windows（tsnet 自装 exit 0/0 抢直连）、Android（无 CAP_NET_ADMIN，
    // 唯一的 tun fd 由 VpnService 授予且已被主 TUN 占用 → 建不出第二张内核接口）。
    assert!(!mesh_system_supported_on_platform(Platform::Win));
    assert!(!mesh_system_supported_on_platform(Platform::Android));
    // `Other` = 未知平台（2026-09-05 由 true 改 false）。这一行就是钉住那个决定的判据：
    // 它答 true 时，「本仓没为这个平台答过题」会被读成「答案是支持」，而这条路在 Android 上
    // 导致过整个内核起不来（`system: true` ⇒ 核去开一张开不出来的内核 TUN ⇒ 起核 FATAL）。
    // 完整的代价不对称论证见 `mesh_system_supported_on_platform` 的函数文档。
    assert!(
        !mesh_system_supported_on_platform(Platform::Other),
        "未知平台不得默认「支持 System 内核接口」：那是一项特权能力（要求应用能创建网络接口），\
         本仓从未在该平台上验证过。判错成 false 只是退 gVisor（功能在），判错成 true 是起核 FATAL。"
    );
    // 正对照：两个仍支持的平台逐值不变。
    assert!(mesh_system_supported_on_platform(Platform::Mac));
    assert!(mesh_system_supported_on_platform(Platform::Linux));

    // 全变体穷举：支持集合就是这两个，多一个少一个都红。
    let supported: Vec<Platform> = Platform::ALL
        .iter()
        .copied()
        .filter(|p| mesh_system_supported_on_platform(*p))
        .collect();
    assert_eq!(
        supported,
        vec![Platform::Mac, Platform::Linux],
        "System 支持面变了。它同时决定三件事：config 生成侧的 `system_interface_available`\
         （endpoint 降不降级成 gVisor）、起核重试预算（10×3s vs 2 次指数）、以及出口路由\
         状态机的三个入口是否早退。改它前先确认那三处都想要新答案。"
    );
}

/// config-engine 按平台串（`std::env::consts::OS` / `process.platform`）答同一个问题，两份逐名同答。
#[test]
fn mesh_system_support_agrees_with_the_platform_string_form() {
    use polaris_config_engine::builder::endpoint_routes::mesh_system_supported_on_platform as by_str;
    for name in [
        "darwin", "macos", "win32", "windows", "linux", "android", "ios", "freebsd", "",
    ] {
        assert_eq!(
            mesh_system_supported_on_platform(Platform::parse(name)),
            by_str(name),
            "{name}"
        );
        assert_eq!(by_str(name), by_str(&name.to_ascii_uppercase()), "{name}");
    }
}

#[test]
fn platform_parse_maps_known() {
    assert_eq!(Platform::parse("darwin"), Platform::Mac);
    assert_eq!(Platform::parse("linux"), Platform::Linux);
    assert_eq!(Platform::parse("win32"), Platform::Win);
    assert_eq!(Platform::parse("android"), Platform::Android);
    assert_eq!(Platform::parse("freebsd"), Platform::Other);
}

// ── reconcile / clear / reassert / reset ──────────────────────

/// 测试侧的**生产同形**驱动：凭据在调用之前（生产是在拿锁之前）快照，再作为参数传进状态机。
///
/// 直接 `mgr.reconcile(cfg, v6, mgr.cancel_handle().token())` 写在每个用例里也行，但那样很容易被
/// 后人「顺手」改成状态机内部取 —— 而那正是本轮修掉的洞。收成一处，取值时机只有一个地方能改。
async fn reconcile_now<O: ExitRouteOp, L: ExitRouteLog>(
    mgr: &mut MeshExitRouteManager<O, L>,
    cfg: &UserConfig,
    enable_ipv6: bool,
) -> ReconcileOutcome {
    let token = mgr.cancel_handle().token();
    mgr.reconcile(cfg, enable_ipv6, token).await
}

/// [`reconcile_now`] 的 reassert 版（同样先快照凭据）。
async fn reassert_now<O: ExitRouteOp, L: ExitRouteLog>(
    mgr: &mut MeshExitRouteManager<O, L>,
    cfg: &UserConfig,
    enable_ipv6: bool,
) -> ReconcileOutcome {
    let token = mgr.cancel_handle().token();
    mgr.reassert(cfg, enable_ipv6, token).await
}

fn mock_with_iface(iface: &str) -> MockOp {
    let op = MockOp::default();
    *op.route_ok.lock().unwrap() = true;
    *op.tailnet_iface.lock().unwrap() = Some(iface.to_string());
    *op.utuns.lock().unwrap() = Some(HashSet::from([iface.to_string()]));
    *op.socket.lock().unwrap() = Some(MacosUtunSocket {
        pid: 42,
        generation: 16,
    });
    op
}

#[tokio::test]
async fn reconcile_linux_installs_route_when_plan_present() {
    let op = mock_with_iface("polaris-ts");
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);
    let out = reconcile_now(&mut mgr, &cfg, false).await;
    assert!(out.changed);
    let installed = mgr.installed().unwrap();
    assert_eq!(installed.iface, "polaris-ts");
    assert_eq!(installed.server_id, "ts1");
    assert_eq!(installed.cidrs, vec!["0.0.0.0/0"]);
    let routes = op.routes.lock().unwrap();
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].0, "add");
    assert_eq!(routes[0].1, "polaris-ts");
}

#[tokio::test]
async fn windows_reconcile_does_not_touch_routes() {
    let op = mock_with_iface("polaris-ts");
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Win);
    let out = reconcile_now(&mut mgr, &cfg, false).await;
    assert!(!out.changed);
    assert!(out.confirmed);
    assert!(out.installed.is_none());
    assert!(op.routes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn switching_selected_tailscale_replaces_same_cidr_route() {
    let op = mock_with_iface("polaris-ts");
    let first = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut second_server = ts_system_exit_server(Some("100.64.0.2"));
    second_server.id = "ts2".into();
    let second = config_with(second_server);
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);
    reconcile_now(&mut mgr, &first, false).await;
    op.routes.lock().unwrap().clear();
    let out = reconcile_now(&mut mgr, &second, false).await;
    assert!(out.changed);
    assert_eq!(mgr.installed().unwrap().server_id, "ts2");
    let operations: Vec<_> = op
        .routes
        .lock()
        .unwrap()
        .iter()
        .map(|route| route.0.clone())
        .collect();
    assert_eq!(operations, ["del", "add"]);
}

#[tokio::test]
async fn reassert_clears_route_after_selection_loses_system_exit() {
    let op = mock_with_iface("polaris-ts");
    let active = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut inactive = active.clone();
    inactive.proxy_mode = ProxyMode::Direct;
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);
    reconcile_now(&mut mgr, &active, false).await;
    op.routes.lock().unwrap().clear();
    let out = reassert_now(&mut mgr, &inactive, false).await;
    assert!(out.changed);
    assert!(mgr.installed().is_none());
    assert_eq!(op.routes.lock().unwrap()[0].0, "del");
}

#[tokio::test]
async fn reconcile_skips_iface_not_found() {
    let op = MockOp::default();
    *op.route_ok.lock().unwrap() = true;
    *op.tailnet_iface.lock().unwrap() = None; // 反查失败
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Mac);
    let out = reconcile_now(&mut mgr, &cfg, false).await;
    // changed=true（先清了旧 None→no-op，尝试装但 iface 找不到→未装）；installed 仍 None。
    assert!(mgr.installed().is_none());
    // 装未发生（run_route 未被调）。
    let routes = op.routes.lock().unwrap();
    assert!(routes.is_empty());
    let _ = out;
}

#[tokio::test]
async fn reconcile_no_change_when_already_installed_same_plan() {
    let op = mock_with_iface("polaris-ts");
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);
    reconcile_now(&mut mgr, &cfg, false).await;
    op.routes.lock().unwrap().clear();
    // 再次对账同配置 → 无变更（不重发 add）。
    let out = reconcile_now(&mut mgr, &cfg, false).await;
    assert!(!out.changed);
    assert!(op.routes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn reconcile_clears_when_plan_becomes_none() {
    let op = mock_with_iface("polaris-ts");
    let cfg_with = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);
    reconcile_now(&mut mgr, &cfg_with, false).await;
    assert!(mgr.installed().is_some());
    // 切到无 exit_node 配置 → 计划 None → 清。
    let cfg_without = config_with(ts_system_exit_server(None));
    let out = reconcile_now(&mut mgr, &cfg_without, false).await;
    assert!(out.changed);
    assert!(mgr.installed().is_none());
    let routes = op.routes.lock().unwrap();
    assert!(routes.iter().any(|r| r.0 == "del"));
}

#[tokio::test]
async fn reconcile_toggle_ipv6_replaces_route() {
    let op = mock_with_iface("polaris-ts");
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);
    reconcile_now(&mut mgr, &cfg, false).await; // v4 only
                                                // 开 v6 → cidrs 变 → 清+装。
    let out = reconcile_now(&mut mgr, &cfg, true).await;
    assert!(out.changed);
    let installed = mgr.installed().unwrap();
    assert_eq!(installed.cidrs, vec!["0.0.0.0/0", "::/0"]);
}

#[tokio::test]
async fn clear_on_windows_is_noop() {
    let op = mock_with_iface("polaris-ts");
    // 先在 Linux 装一条，再切平台 clear（模拟）——直接验 clear 在 Windows no-op：
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Win);
    // Windows 下手动塞一个 installed（模拟跨平台状态），clear 应 no-op。
    mgr.installed = Some(InstalledRoute {
        server_id: "ts1".into(),
        iface: "polaris-ts".into(),
        cidrs: vec!["0.0.0.0/0".into()],
        macos_socket: None,
    });
    mgr.clear().await;
    // Windows clear 不发 route del、不清 installed（reconcile 入口已 no-op，clear 同款）。
    assert!(op.routes.lock().unwrap().is_empty());
    assert!(mgr.installed.is_some());
}

#[tokio::test]
async fn clear_linux_deletes_and_resets_installed() {
    let op = mock_with_iface("polaris-ts");
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);
    reconcile_now(&mut mgr, &cfg, false).await;
    mgr.clear().await;
    assert!(mgr.installed().is_none());
    assert!(op.routes.lock().unwrap().iter().any(|r| r.0 == "del"));
}

#[tokio::test]
async fn macos_partial_install_keeps_cleanup_custody_until_both_families_confirm() {
    let op = mock_with_iface("utun9");
    *op.utuns.lock().unwrap() = Some(HashSet::from(["utun9".into()]));
    *op.route_ok.lock().unwrap() = false;
    *op.route_ack.lock().unwrap() = Some(true);
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Mac);

    // A best-effort batch wrote IPv4 but failed before writing IPv6.
    let present = op.macos_routes.clone();
    *op.on_route.lock().unwrap() = Some(Box::new(move |op| {
        if op == "add" {
            present.lock().unwrap().push("0.0.0.0/0".into());
        }
    }));
    let failed_add = reconcile_now(&mut mgr, &cfg, true).await;
    assert!(!failed_add.confirmed);
    assert!(failed_add.installed.is_none());
    assert!(mgr.has_route_custody());
    *op.on_route.lock().unwrap() = None;

    let withdrawn = UserConfig::default();
    let failed_delete = reconcile_now(&mut mgr, &withdrawn, true).await;
    assert!(!failed_delete.confirmed);
    assert!(mgr.has_route_custody());
    *op.route_ok.lock().unwrap() = true;
    *op.route_ack.lock().unwrap() = Some(false);
    assert!(reconcile_now(&mut mgr, &withdrawn, true).await.confirmed);
    assert!(!mgr.has_route_custody());
    *op.route_ack.lock().unwrap() = Some(true);
    assert!(reconcile_now(&mut mgr, &cfg, true).await.confirmed);
    assert!(mgr.has_route_custody());
    let routes = op.routes.lock().unwrap();
    assert_eq!(
        routes
            .iter()
            .map(|route| (route.0.as_str(), route.2[0].as_str()))
            .collect::<Vec<_>>(),
        [
            ("add", "0.0.0.0/0"),
            ("add", "::/0"),
            ("del", "0.0.0.0/0"),
            ("del", "0.0.0.0/0"),
            ("add", "0.0.0.0/0"),
            ("add", "::/0"),
        ]
    );
}

#[tokio::test]
async fn macos_scoped_exit_leaves_preexisting_route_and_repairs_only_missing_family() {
    let op = mock_with_iface("utun9");
    *op.utuns.lock().unwrap() = Some(HashSet::from(["utun9".into()]));
    op.macos_routes.lock().unwrap().push("0.0.0.0/0".into());
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Mac);
    assert!(!reconcile_now(&mut mgr, &cfg, true).await.confirmed);
    assert!(!mgr.has_route_custody());
    assert!(mgr.clear().await);
    assert!(op.routes.lock().unwrap().is_empty());

    op.macos_routes.lock().unwrap().clear();
    assert!(reconcile_now(&mut mgr, &cfg, true).await.confirmed);
    op.routes.lock().unwrap().clear();
    op.macos_routes
        .lock()
        .unwrap()
        .retain(|cidr| cidr != "::/0");
    assert!(reassert_now(&mut mgr, &cfg, true).await.confirmed);
    assert_eq!(
        op.routes.lock().unwrap().as_slice(),
        &[("add".into(), "utun9".into(), vec!["::/0".into()])]
    );
}

#[tokio::test]
async fn macos_unacknowledged_writes_wait_for_readback_without_replay() {
    let op = mock_with_iface("utun9");
    *op.route_ok.lock().unwrap() = false;
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Mac);
    assert!(!reconcile_now(&mut mgr, &cfg, true).await.confirmed);
    assert!(!reconcile_now(&mut mgr, &cfg, true).await.confirmed);
    assert_eq!(
        op.routes.lock().unwrap().len(),
        1,
        "do not replay or dispatch another family"
    );

    // The old Helper writes IPv4 after the original wait. Cleanup observes the
    // write, but its own delete acknowledgement can also go missing.
    op.macos_routes.lock().unwrap().push("0.0.0.0/0".into());
    let withdrawn = UserConfig::default();
    assert!(!reconcile_now(&mut mgr, &withdrawn, true).await.confirmed);
    assert!(!reconcile_now(&mut mgr, &withdrawn, true).await.confirmed);
    assert_eq!(
        op.routes.lock().unwrap().len(),
        2,
        "do not replay a queued deletion"
    );
    op.macos_routes.lock().unwrap().clear();
    assert!(reconcile_now(&mut mgr, &withdrawn, true).await.confirmed);
    let routes = op.routes.lock().unwrap();
    assert_eq!(routes[0].2, ["0.0.0.0/0"]);
    assert_eq!(routes[1].2, ["0.0.0.0/0"]);
    assert!(!mgr.has_route_custody());
}

#[tokio::test]
async fn clear_macos_skips_delete_when_iface_gone() {
    // macOS BUG2 防误删：装在 utun9，停核后 utun9 消失 → 跳过 route delete。
    let op = mock_with_iface("utun9");
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Mac);
    reconcile_now(&mut mgr, &cfg, false).await;
    assert_eq!(mgr.installed().unwrap().iface, "utun9");
    op.routes.lock().unwrap().clear();
    // 模拟停核：utun9 消失。
    *op.utuns.lock().unwrap() = Some(HashSet::new());
    assert!(mgr.clear().await);
    assert!(mgr.installed().is_none());
    // 未发 route del（接口已消失→跳过）。
    assert!(op.routes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn clear_macos_deletes_when_iface_still_present() {
    let op = mock_with_iface("utun9");
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Mac);
    reconcile_now(&mut mgr, &cfg, false).await;
    op.routes.lock().unwrap().clear();
    let present = op.utuns.lock().unwrap().take();
    assert!(!mgr.clear().await);
    assert!(op.routes.lock().unwrap().is_empty());
    // 枚举恢复后，仍能按原 utun 删除。
    *op.utuns.lock().unwrap() = present;
    assert!(mgr.clear().await);
    assert!(mgr.installed().is_none());
    assert!(op.routes.lock().unwrap().iter().any(|r| r.0 == "del"));
}

#[tokio::test]
async fn reassert_reinstalls_when_installed_empty() {
    let op = mock_with_iface("polaris-ts");
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);
    // 从未装成（installed=None）→ reassert 触发 reconcile 补装。
    let out = reassert_now(&mut mgr, &cfg, false).await;
    assert!(out.changed);
    assert!(mgr.installed().is_some());
}

#[tokio::test]
async fn reassert_no_op_when_installed_intact() {
    let op = mock_with_iface("polaris-ts");
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);
    reconcile_now(&mut mgr, &cfg, false).await;
    op.routes.lock().unwrap().clear();
    // installed 仍在、平台 Linux（不查 utun）→ reassert no-op。
    let out = reassert_now(&mut mgr, &cfg, false).await;
    assert!(!out.changed);
    assert!(op.routes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn reassert_macos_reinstalls_when_iface_disappeared() {
    let op = mock_with_iface("utun9");
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Mac);
    reconcile_now(&mut mgr, &cfg, false).await;
    op.routes.lock().unwrap().clear();
    *op.utuns.lock().unwrap() = None;
    let unconfirmed = reassert_now(&mut mgr, &cfg, false).await;
    assert!(!unconfirmed.changed);
    assert!(!unconfirmed.confirmed);
    assert_eq!(mgr.installed().unwrap().iface, "utun9");
    assert!(op.routes.lock().unwrap().is_empty());
    // The old interface and its scoped route disappear before the replacement.
    *op.utuns.lock().unwrap() = Some(HashSet::from(["utun10".into()]));
    *op.tailnet_iface.lock().unwrap() = Some("utun10".into());
    op.macos_routes.lock().unwrap().clear();
    let out = reassert_now(&mut mgr, &cfg, false).await;
    assert!(out.changed);
    assert!(out.confirmed);
    assert_eq!(mgr.installed().unwrap().iface, "utun10");
}

#[tokio::test]
async fn reset_state_clears_installed_without_route_del() {
    let op = mock_with_iface("polaris-ts");
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);
    reconcile_now(&mut mgr, &cfg, false).await;
    op.routes.lock().unwrap().clear();
    // resetState：同步复位，不发 route del（崩溃路径：内核接口随进程消失，路由已自动失效）。
    mgr.reset_state();
    assert!(mgr.installed().is_none());
    assert!(op.routes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn macos_retries_selected_endpoint_and_leaves_reused_interface_alone() {
    let op = mock_with_iface("utun9");
    *op.route_ok.lock().unwrap() = false;
    *op.route_ack.lock().unwrap() = Some(true); // Helper completed without writing.
    op.macos_routes.lock().unwrap().clear();
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Mac);
    mgr.set_macos_core_pid(Some(42));
    assert!(!reconcile_now(&mut mgr, &cfg, true).await.confirmed);
    assert_eq!(
        *op.last_endpoint.lock().unwrap(),
        Some(("ts1".into(), Some(42)))
    );

    // Retry installs only the missing family after kernel readback.
    op.macos_routes.lock().unwrap().push("0.0.0.0/0".into());
    op.routes.lock().unwrap().clear();
    *op.route_ok.lock().unwrap() = true;
    assert!(reconcile_now(&mut mgr, &cfg, true).await.confirmed);
    assert_eq!(
        op.routes.lock().unwrap().as_slice(),
        &[("add".into(), "utun9".into(), vec!["::/0".into()])]
    );

    // XNU reused utun9 for another socket. Its similarly named routes belong to it.
    *op.socket.lock().unwrap() = Some(MacosUtunSocket {
        pid: 57,
        generation: 21,
    });
    op.routes.lock().unwrap().clear();
    assert!(mgr.clear().await);
    assert!(op.routes.lock().unwrap().is_empty());
    assert_eq!(
        op.macos_routes.lock().unwrap().as_slice(),
        ["0.0.0.0/0", "::/0"]
    );
    assert!(!mgr.has_route_custody());
}

// ── 取消令牌（MED：点停止最长卡 18s）──────────────────────────────

/// 世代计数的三条语义：初始未取消 / cancel 后旧凭据失效 / 新凭据自复位（不被上一次取消误伤）。
///
/// **变异锁**：把 `is_cancelled` 写成恒 `false` → 第二条断言转红；把 `token()` 写成恒 0 →
/// 第三条（自复位）转红，因为新凭据仍与旧世代相等。
#[test]
fn cancel_token_is_generational_and_self_resetting() {
    let c = ExitRouteCancel::default();
    let t0 = c.token();
    assert!(!c.is_cancelled(t0), "未取消时凭据必须有效");
    c.cancel();
    assert!(c.is_cancelled(t0), "cancel 后旧凭据必须失效");
    let t1 = c.token();
    assert!(
        !c.is_cancelled(t1),
        "新一轮作业须重新取到有效凭据（一次性 AtomicBool 会把后续所有作业一起打死）"
    );
    c.cancel();
    assert!(c.is_cancelled(t1));
}

fn polling_mock(iface: &str, rounds: u32) -> MockOp {
    let op = mock_with_iface(iface);
    *op.poll_rounds.lock().unwrap() = rounds;
    op
}

/// **MED 核心断言**：反查轮询期间被取消 → 在**一个轮询周期内**退出，不跑满预算。
///
/// 真机形态：macOS 12×1.5s≈18s 的 utun 反查持着管理器独占锁，停核腿的 `clear` 排在后面 ⇒
/// 点停止最长卡 18s。此处用 12 轮 mock 轮询等价复现，断言第 1 轮就收手。
///
/// **变异实跑**（两条都验过转红）：① 删掉 `MockOp::find_tailnet_iface` 里的
/// `if cancelled() { return None }`（= 实现方不守契约）→ `polls_done` 变 12 → 转红；
/// ② 让 `apply` 传下去的判据与真实令牌脱钩（`&cancelled` → `&|| false`）→ 同样跑满 12 轮转红。
///
/// **本条够不着、由下面两条补上的那一维**：本用例的取消发生在**反查已经开始之后**，故无论凭据
/// 在哪一行快照（只要早于 find）都成立 —— 它证明不了「凭据必须早于**排队**」。真正的判据是后者：
/// 见 [`cancel_before_the_call_must_not_be_swallowed`] 与
/// [`cancel_during_clear_inner_must_not_be_swallowed`]。
#[tokio::test]
async fn cancel_during_iface_poll_exits_within_one_round() {
    let op = polling_mock("utun9", 12);
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Mac);
    let cancel = mgr.cancel_handle();
    // 第 0 轮轮询期间「用户点了停止」：停核腿在锁外 cancel()。
    *op.on_poll.lock().unwrap() = Some(Box::new(move |r| {
        if r == 0 {
            cancel.cancel();
        }
    }));
    reconcile_now(&mut mgr, &cfg, false).await;
    assert_eq!(
        *op.polls_done.lock().unwrap(),
        1,
        "取消后必须在一个轮询周期内退出（跑满 12 轮 = 点停止卡 18s 的原样复现）"
    );
    // 状态自洽：一条路由都没下发，installed 保持 None ⇒ 后续 clear 是纯 no-op，无泄漏。
    assert!(mgr.installed().is_none(), "取消后不得留下半装状态");
    assert!(
        op.routes.lock().unwrap().is_empty(),
        "取消后不得发出任何 route 命令"
    );
}

/// 取消**恰好落在反查返回之后、`run_route(\"add\")` 之前**：也必须收手，且 `installed` 保持 None。
///
/// 这是「状态自洽」的第二个安全点 —— 装了再让 clear 删是多一对无谓的 OS 手术，而对着正在拆的
/// 会话装路由本身就是错的意图。
///
/// **变异锁**：删掉 `apply` 里 `find` 之后那道 `is_cancelled` 早退 → `routes` 出现一条 add → 转红。
#[tokio::test]
async fn cancel_between_find_and_route_add_skips_install() {
    let op = mock_with_iface("utun9"); // 不轮询：find 立刻返回
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Mac);
    let cancel = mgr.cancel_handle();
    // 反查成功返回 Some 的那一瞬间取消（= 停核腿刚好在此刻抢到 cancel）。
    *op.on_found.lock().unwrap() = Some(Box::new(move || cancel.cancel()));
    reconcile_now(&mut mgr, &cfg, false).await;
    assert!(mgr.installed().is_none(), "取消后不得标记 installed");
    assert!(
        op.routes.lock().unwrap().is_empty(),
        "取消后不得发出 route add"
    );
}

/// 🔴 **拿锁前 cancel → 拿到锁后必让位**（凭据「早于排队」这一维的直测）。
///
/// 生产形态：`MeshRuntime::exit_route_reconcile` 在**排队等锁之前**快照凭据，取消随后发生
/// （停核腿在锁外 `cancel()`），本轮醒来后必须整轮让位。此处以「先取凭据、再取消、再带着这份
/// 凭据驱动状态机」等价复现（包装层锁外那道判定不在本 crate 内，故直接把陈旧凭据喂进来）。
///
/// **变异实跑**：把 `apply` 改回自己 `let token = self.cancel.token();`（= 二次快照）→ 取消被吞、
/// 路由照装 → 两条断言转红。这正是上一批自陈「快照位置可挪动」那条逃逸的真实风险。
#[tokio::test]
async fn cancel_before_the_call_must_not_be_swallowed() {
    let op = mock_with_iface("polaris-ts"); // Linux 形态：find 立刻返逻辑名，无轮询窗口
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);

    let token = mgr.cancel_handle().token(); // ① 排队之前快照
    mgr.cancel_handle().cancel(); // ② 排队期间用户点了停止
    mgr.reconcile(&cfg, false, token).await; // ③ 拿到锁才轮到本轮跑

    assert!(
        mgr.installed().is_none(),
        "拿锁前已被取消 → 不得标记 installed（否则停核后内存态与 OS 态各说各话）"
    );
    assert!(
        op.routes.lock().unwrap().is_empty(),
        "拿锁前已被取消 → 一条 route 命令都不得下发：Linux 下 find 即返，\
         这里装的就是**给一个已经停了的核**装出口路由"
    );
}

/// 🔴 **锁内 `clear_inner` 期间的取消也不得被吞**（reviewer 报的那个真实窗口）。
///
/// 形态：包装层的锁外判定已经过了（那一刻确实没被取消），随后 `reconcile_once` → `clear_inner`
/// 对**已装**路由发 `route del`（真实 await）；就在这段时间里用户点了停止。若 `apply` 自己
/// 二次快照凭据，它读到的是**取消之后**的世代 ⇒ 判据恒为「未取消」⇒ macOS 下停核仍要等满
/// 18s 轮询、Linux 下直接给已停的核重装路由。
///
/// **变异实跑**：`apply` 改回二次快照 → 第二条断言看到 `("add", …)` → 转红。
#[tokio::test]
async fn cancel_during_clear_inner_must_not_be_swallowed() {
    let op = mock_with_iface("polaris-ts");
    let cfg_v4 = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);
    // 先装上 v4（让下一轮的 reconcile_once 必须先 clear_inner → 真的发一次 route del）。
    reconcile_now(&mut mgr, &cfg_v4, false).await;
    assert!(mgr.installed().is_some(), "前置：第一轮须装成");
    op.routes.lock().unwrap().clear();

    // 第二轮：目标变成 v4+v6 ⇒ 先 del 再 add。取消恰好落在那次 del 里。
    let cancel = mgr.cancel_handle();
    *op.on_route.lock().unwrap() = Some(Box::new(move |o| {
        if o == "del" {
            cancel.cancel();
        }
    }));
    let token = mgr.cancel_handle().token(); // 包装层拿锁前快照（此刻确实未被取消）
    mgr.reconcile(&cfg_v4, true, token).await;

    let routes = op.routes.lock().unwrap().clone();
    assert_eq!(
        routes.iter().filter(|(o, ..)| o == "del").count(),
        1,
        "旧路由该删还是要删（取消绝不留 OS 半态）"
    );
    assert!(
        !routes.iter().any(|(o, ..)| o == "add"),
        "清理期间发生的取消必须被本轮认出来 —— 二次快照会把它整个吞掉，于是给一个正在拆的会话装上路由"
    );
    assert!(
        mgr.installed().is_none(),
        "让位后 installed 保持 None，状态自洽"
    );
}

/// 取消是**自复位**的：被打断的那一轮之后，下一轮对账必须能正常装上路由。
///
/// 反面即「一次点停止就永久废掉出口路由托管」——用一次性 `AtomicBool` 当令牌正会掉进这个坑。
///
/// **变异锁**：把 `ExitRouteCancel::token()` 改成恒返 0（即凭据不再跟随世代）→ 第二轮的
/// `is_cancelled` 恒 true → `installed` 仍为 None → 转红。
#[tokio::test]
async fn cancelled_round_does_not_poison_the_next_one() {
    let op = polling_mock("utun9", 12);
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Mac);
    let cancel = mgr.cancel_handle();
    *op.on_poll.lock().unwrap() = Some(Box::new(move |r| {
        if r == 0 {
            cancel.cancel();
        }
    }));
    reconcile_now(&mut mgr, &cfg, false).await;
    assert!(mgr.installed().is_none(), "第一轮被取消 → 未装");
    // 第二轮：不再取消（钩子清空），须正常装上。
    *op.on_poll.lock().unwrap() = None;
    *op.polls_done.lock().unwrap() = 0;
    let out2 = reconcile_now(&mut mgr, &cfg, false).await;
    assert!(out2.changed, "新一轮对账须恢复正常（世代已自复位）");
    assert!(mgr.installed().is_some());
    assert_eq!(
        *op.polls_done.lock().unwrap(),
        12,
        "未取消时轮询跑满预算（反证上一轮的提前退出确由取消引起，而非轮询自己坏了）"
    );
}

#[tokio::test]
async fn latest_wins_pending_overrides_inflight() {
    // 模拟 latest-wins：在 reconcile 内部 drain 会取最后 pending。
    // 由于单线程 await，这里直接验：连续两次 reconcile（第二次在第一次返回后）→ 取后者。
    let op = mock_with_iface("polaris-ts");
    let cfg_v4 = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);
    reconcile_now(&mut mgr, &cfg_v4, false).await;
    reconcile_now(&mut mgr, &cfg_v4, true).await; // v6
    assert_eq!(mgr.installed().unwrap().cidrs, vec!["0.0.0.0/0", "::/0"]);
}

#[test]
fn native_auto_candidate_needs_route_without_saved_default() {
    use polaris_config_engine::user_config::auto_select::{AutoSelectTarget, SelectionIntent};
    let mut cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    cfg.selected_server_id = None;
    cfg.auto_select_enabled = true;
    cfg.selection_intent = Some(SelectionIntent {
        mode: "auto".into(),
        target: AutoSelectTarget::Global,
    });
    assert_eq!(plan_mesh_exit_route(&cfg, false).unwrap().server_id, "ts1");
    cfg.servers.clear(); // runtime projection excludes a pruned/non-emitted member
    assert!(plan_mesh_exit_route(&cfg, false).is_none());
}

#[test]
fn disabled_auto_uses_only_pinned_member_not_old_saved_default() {
    use polaris_config_engine::user_config::auto_select::{
        AutoSelectPin, AutoSelectTarget, SelectionIntent,
    };
    let mut cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    cfg.selection_intent = Some(SelectionIntent {
        mode: "auto".into(),
        target: AutoSelectTarget::Global,
    });
    assert!(plan_mesh_exit_route(&cfg, false).is_none());
    cfg.auto_select_pins.push(AutoSelectPin {
        target: AutoSelectTarget::Global,
        server_id: "ts1".into(),
    });
    assert!(plan_mesh_exit_route(&cfg, false).is_some());
    cfg.auto_select_pins[0].server_id = "other".into();
    assert!(plan_mesh_exit_route(&cfg, false).is_none());
}

#[test]
fn independent_rule_needs_route_and_disabled_rule_releases_it() {
    let mut cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    cfg.selected_server_id = Some("direct".into());
    let rule: polaris_config_engine::user_config::rule::AppRule =
        serde_json::from_value(serde_json::json!({
            "appId":"route", "enabled":true, "action":"proxy", "targetServerId":"ts1"
        }))
        .unwrap();
    cfg.app_rules.push(rule);
    assert!(plan_mesh_exit_route(&cfg, false).is_some());
    cfg.app_routing_enabled = Some(false);
    assert!(plan_mesh_exit_route(&cfg, false).is_none());
}

#[test]
fn duplicate_system_demand_never_chooses_arbitrary_first_node() {
    use polaris_config_engine::user_config::auto_select::{AutoSelectTarget, SelectionIntent};
    let mut cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut second = cfg.servers[0].clone();
    second.id = "ts2".into();
    cfg.servers.push(second);
    cfg.auto_select_enabled = true;
    cfg.selection_intent = Some(SelectionIntent {
        mode: "auto".into(),
        target: AutoSelectTarget::Global,
    });
    assert!(plan_mesh_exit_route(&cfg, false).is_none());
}

#[tokio::test]
async fn native_auto_pin_same_leaf_keeps_route_then_pruned_graph_clears() {
    use polaris_config_engine::user_config::auto_select::{
        AutoSelectPin, AutoSelectTarget, SelectionIntent,
    };
    let op = mock_with_iface("polaris-ts");
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);
    let mut cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    cfg.selected_server_id = None;
    cfg.auto_select_enabled = true;
    cfg.selection_intent = Some(SelectionIntent {
        mode: "auto".into(),
        target: AutoSelectTarget::Global,
    });
    reconcile_now(&mut mgr, &cfg, false).await;
    assert!(mgr.installed().is_some());
    op.routes.lock().unwrap().clear();
    cfg.auto_select_enabled = false;
    cfg.auto_select_pins.push(AutoSelectPin {
        target: AutoSelectTarget::Global,
        server_id: "ts1".into(),
    });
    reconcile_now(&mut mgr, &cfg, false).await;
    assert!(op.routes.lock().unwrap().is_empty());
    cfg.servers.clear();
    reconcile_now(&mut mgr, &cfg, false).await;
    assert!(mgr.installed().is_none());
    assert_eq!(op.routes.lock().unwrap()[0].0, "del");
}

#[tokio::test]
async fn failed_native_candidate_route_does_not_publish_installed_state() {
    use polaris_config_engine::user_config::auto_select::{AutoSelectTarget, SelectionIntent};
    let op = mock_with_iface("polaris-ts");
    *op.route_ok.lock().unwrap() = false;
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);
    let mut cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    cfg.selected_server_id = None;
    cfg.auto_select_enabled = true;
    cfg.selection_intent = Some(SelectionIntent {
        mode: "auto".into(),
        target: AutoSelectTarget::Global,
    });
    reconcile_now(&mut mgr, &cfg, false).await;
    assert!(mgr.installed().is_none());
    cfg.selection_intent = None; // rollback to prior manual/direct runtime graph
    reconcile_now(&mut mgr, &cfg, false).await;
    assert!(mgr.installed().is_none());
}

#[tokio::test]
async fn failed_delete_retains_cleanup_custody_without_claiming_installed() {
    let op = mock_with_iface("polaris-ts");
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);
    reconcile_now(&mut mgr, &cfg, false).await;
    *op.route_ok.lock().unwrap() = false;
    mgr.clear().await;
    assert!(
        mgr.installed().is_none(),
        "partial deletion is not installed proof"
    );
    assert!(mgr.cleanup_pending.is_some());
    mgr.reset_state();
    assert!(
        mgr.cleanup_pending.is_some(),
        "crash reset must not erase delete debt"
    );
    let adds_before = op
        .routes
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.0 == "add")
        .count();
    reconcile_now(&mut mgr, &cfg, false).await;
    assert_eq!(
        op.routes
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.0 == "add")
            .count(),
        adds_before,
        "must not install over an unretired owner"
    );
    *op.route_ok.lock().unwrap() = true;
    mgr.clear().await;
    assert!(mgr.cleanup_pending.is_none());
    let calls = op.routes.lock().unwrap().len();
    mgr.clear().await;
    assert_eq!(
        op.routes.lock().unwrap().len(),
        calls,
        "confirmed deletion is not repeated"
    );
}

#[tokio::test]
async fn crash_reset_converts_installed_owner_to_retryable_cleanup() {
    let op = mock_with_iface("polaris-ts");
    let cfg = config_with(ts_system_exit_server(Some("100.64.0.1")));
    let mut mgr = MeshExitRouteManager::new(op.clone(), NoopExitRouteLog, Platform::Linux);
    reconcile_now(&mut mgr, &cfg, false).await;
    assert!(mgr.installed().is_some());
    mgr.reset_state();
    assert!(mgr.installed().is_none());
    assert!(mgr.cleanup_pending.is_some());
    *op.route_ok.lock().unwrap() = false;
    assert!(!mgr.clear().await);
    assert!(mgr.cleanup_pending.is_some());
    *op.route_ok.lock().unwrap() = true;
    assert!(mgr.clear().await);
    assert!(mgr.cleanup_pending.is_none());
}
