//! 出口路由托管（System 模式 TS exit_node 的出网路由）。
//!
//! 1:1 移植自 上游 `src/main/services/mesh-exit-route-manager.ts` + `src/shared/mesh-exit-route.ts`。
//!
//! 背景（真机实证）：sing-box 的 tailscale system_interface 只往内核接口装 tailnet/accept 子网路由，**不为
//! exit_node 装出口 0/0 路由** → 绑接口 dialer 拨公网 `network unreachable`。手动补一条 ifscope default（0/0）
//! 即通。本管理器在「选中的全局出口 = TS System + 承载全隧道」时，于其内核接口装单条 ifscope default；
//! 停核/切节点/切模式时清理。决策见 [`plan_mesh_exit_route`]（纯函数）。
//!
//! 平台：
//! - macOS：内核 utun 名动态 → 反查接口名 → helper(root) `route -ifscope`；
//! - Linux：固定名 polaris-ts，由受管 Core 通过独立表和 oif 规则装拆；
//! - Windows：禁 System，本管理器 no-op。
//!
//! ## 纯逻辑边界
//! 本 crate 不触碰宿主网络/进程：平台路由 add/del、utun 列表查询、helper 调用全经 [`ExitRouteOp`] trait
//! 注入（应用层实现；测试 mock）。状态机的对账/重申/最新生效语义是纯逻辑。

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use polaris_config_engine::builder::endpoint_routes::{
    mesh_node_carries_full_tunnel, mesh_uses_system_interface, TS_SYSTEM_INTERFACE_NAME,
};
use polaris_config_engine::user_config::app_config::UserConfig;
use polaris_config_engine::user_config::proxy_mode::{ProxyMode, ProxyModeType};
use polaris_config_engine::user_config::server_config::Protocol;
use polaris_helper_proto::Platform;

/// 出口默认路由：单条 ifscope `default`（0/0），装在 System 内核接口上、作用域限定该接口。
/// 上游 `EXIT_DEFAULT_V4` / `EXIT_DEFAULT_V6`。
pub const EXIT_DEFAULT_V4: &[&str] = &["0.0.0.0/0"];
pub const EXIT_DEFAULT_V6: &[&str] = &["::/0"];

/// 出口路由计划。上游 `MeshExitRoutePlan`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeshExitRoutePlan {
    /// 选中节点身份；同一逻辑接口切换节点也必须重新对账。
    pub server_id: String,
    /// 内核接口名（逻辑名 polaris-ts）。
    pub iface: String,
    /// 要装的出口路由（按 enable_ipv6 含/不含 v6）。
    pub cidrs: Vec<String>,
}

/// System 模式是否在该平台支持（Windows / Android 禁）。上游 `meshSystemSupportedOnPlatform`。
///
/// # 为什么 Android 也禁（2026-09-04 K10，本次审计判为「静默失效且要紧」）
///
/// `system_interface`（reverseMesh）的含义是**让核再建一张内核 TUN**，把组网节点挂到真接口上。
/// Android 上这件事做不到，且失败形态是起核 FATAL 而不是降级：
///
/// - 应用进程没有 `CAP_NET_ADMIN`；能拿到的唯一 tun fd 由 `VpnService.establish()` 授予、**只有
///   一个**，已经被主 TUN 占用。第二张内核接口没有任何来源。
/// - 与 Windows 那条禁令是**同一句话的另一半**：Windows 禁是因为 tsnet 自装的 exit 0/0 会抢直连，
///   Android 禁是因为压根建不出接口。两者的下游处置相同 —— `system_interface_available == false`
///   ⇒ `build_outbounds` 把该 endpoint 降级成 `system: Some(false)`（gVisor 用户态栈），核起得来。
///
/// 修在这里（而不是在 `run_route` 那一层挡）的理由：本谓词是**取材口**，`MeshExitRouteManager` 的
/// reconcile / reassert / clear 三个入口都读它；在末端挡只能拦住 OS 手术那一半，config 生成侧
/// （`system_interface_available`）与起核重试预算（`resolve_start_retry_budget` 的 10×3s）那两半
/// 拦不住 —— 那正是「门在但没牙」。
///
/// **穷举 `match` 而非 `!=`**：新增平台变体时编译器在此强制做一次决定。
///
/// # 为什么 [`Platform::Other`] 从 `true` 改成 `false`（2026-09-05）
///
/// `Other` 的语义是**「本仓没有为这个平台答过题」**（见该变体的定义）。让它答 `true`，就是把
/// 「没答过题」读成「答案是支持」—— 那正是 K6b 那条阻断级缺陷的形状本身：桌面写代码时的一个
/// 默认值，在新平台上恰好不成立，而且不报错。Android 曾经就落在 `Other` 上，靠的正是这条 `true`
/// 去申请一张它永远建不出来的内核 TUN。
///
/// 这里的「保守」有具体判据，不是口号：本谓词答 `true` 授予的是一项**特权能力** —— 让核再建一张
/// 内核 TUN（`system_interface`）。它要求本平台允许应用创建网络接口（Linux 的 `CAP_NET_ADMIN`、
/// macOS 的 utun + root helper）。这件事在一个**本仓从未构建过**的平台上成不成立，没有任何人
/// 验证过；而「未验证」的默认值只能是「没有」。
///
/// 决定性的一条是**代价不对称**：
///
/// | 判错方向 | 后果 |
/// |---|---|
/// | 该 `true` 判成 `false` | 组网出口退 gVisor 用户态栈（`system: Some(false)`）：核起得来、功能在，只少一层内核栈优化 —— 与 Windows 今天的处境逐字相同 |
/// | 该 `false` 判成 `true` | 核拿 `system: true` 去开一张开不出来的接口，失败形态是**起核 FATAL 而不是降级**（Android 真机实证）；且上层会照着「支持」去跑出口路由 OS 手术（`runtime/mesh.rs::run_route`） |
///
/// 一侧是少一层优化，另一侧是整个内核起不来。在没有证据的那一格上只能选前者。
///
/// **净效果不是「关掉了一个平台」**：下一个变体接进来时，编译器仍旧在这里强制它显式答题（穷举
/// `match`）；改的只是它**在答题之前**继承到哪一侧 —— 现在继承的是安全的那一侧。
///
/// `Other` 只由 `Platform::current()` 在受支持的 macOS、Windows、Android、Linux 和 iOS 之外产生。
pub fn mesh_system_supported_on_platform(platform: Platform) -> bool {
    match platform {
        Platform::Mac | Platform::Linux => true,
        // iOS 写成**独立臂**（2026-09-06）：答案与 Win/Android/Other 同为 false，但理由与三者
        // 都不同，而这一格的代价不对称表（见上文）要求「判 false 的依据」逐平台可查。
        //
        // iOS 的依据是**唯一 tun fd 已被占用且没有第二个来源**：应用进程能拿到的网络接口只有
        // `NEPacketTunnelProvider` 在扩展沙箱内授予的那一个 fd，它已经是主 TUN；iOS 不向第三方
        // 应用开放创建 utun/内核接口的路子（无 `SYSPROTO_CONTROL` 等价的可用面，也无
        // CAP_NET_ADMIN 等价物）。⇒ 「让核再建一张内核 TUN」这项特权能力在 iOS 上无来源。
        //
        // 与 Android 的差别在**约束的位置**：Android 是应用进程无权建接口（VpnService 之外没有
        // 第二个 fd 来源）；iOS 是**扩展进程**里同样没有第二个来源，而主 app 进程连第一个都拿不到
        // ——核根本不在那个进程里。与 Win 的差别更远：Win 是 tsnet 抢直连，不是接口建不出来。
        //
        // **本仓今天构不出 iOS 产物**，故这条 false 是「按物理事实写下的答案」而非实测结论；
        // 但它落在代价不对称表的安全侧（判错成 false 只退 gVisor，判错成 true 是起核 FATAL），
        // 与 `Other` 同侧不同因。
        Platform::Ios => false,
        // 三者同答 false，理由**不同**但方向同一：Win/Android 是「知道做不到」（tsnet 抢直连 /
        // 建不出第二张接口），`Other` 是「没验证过能不能」—— 见上文的代价不对称表。
        Platform::Win | Platform::Android | Platform::Other => false,
    }
}

/// 出口托管决策（纯函数）：实际生成的默认、规则或原生自动组是否需要唯一 TS System 出口路由。
///
/// 调用者须按实际 emitted ID 过滤 servers；仅 TUN 模式、System 全隧道且 exit_node 非空需要。
/// - direct / manual / systemProxy、没有实际 TS 需求、userspace 或无 exit_node 时不托管；
/// - WG/WARP 由 sing-box 按 allowed_ips 自装 → 本函数只管 TS。
///
/// 上游 `planMeshExitRoute`。`enable_ipv6` 控制是否含 v6 默认路由。
pub fn plan_mesh_exit_route(config: &UserConfig, enable_ipv6: bool) -> Option<MeshExitRoutePlan> {
    if config.proxy_mode == ProxyMode::Direct || config.proxy_mode_type != ProxyModeType::Tun {
        return None;
    }
    // Runtime must pass the actual emitted server projection, never an uncommitted
    // desired graph. Native URLTest needs the same scoped route as a selected leaf.
    let mut required: HashSet<String> = config
        .effective_selected_server_id()
        .map(str::to_owned)
        .into_iter()
        .collect();
    if config.proxy_mode == ProxyMode::Smart {
        for rule in config.effective_traffic_rules() {
            if rule.enabled
                && rule.route_action()
                    == Some(polaris_config_engine::user_config::RuleAction::Proxy)
            {
                required.extend(rule.route_target_server_id().map(str::to_owned));
            }
        }
        if config.app_routing_enabled != Some(false) {
            for rule in &config.app_rules {
                if rule.enabled
                    && rule.action == polaris_config_engine::user_config::RuleAction::Proxy
                {
                    required.extend(rule.target_server_id.clone());
                }
            }
        }
    }
    use polaris_config_engine::user_config::auto_select;
    // These are precisely the native groups generated by the shared model. Even a
    // rule currently gated by mode may own a running URLTest until graph reload.
    for target in auto_select::referenced_targets(config) {
        if config.auto_select_enabled {
            required.extend(auto_select::eligible_members(config, &target));
        } else {
            required.extend(auto_select::pin(config, &target).map(str::to_owned));
        }
    }
    // Include physical detour dependencies without looping on malformed imports.
    let mut pending: Vec<String> = required.iter().cloned().collect();
    while let Some(id) = pending.pop() {
        if let Some(parent) = config
            .servers
            .iter()
            .find(|s| s.id == id)
            .and_then(|s| s.detour.as_ref())
        {
            if required.insert(parent.clone()) {
                pending.push(parent.clone());
            }
        }
    }
    let mut candidates = config.servers.iter().filter(|s| {
        required.contains(&s.id)
            && s.protocol == Protocol::Tailscale
            && mesh_uses_system_interface(s)
            && mesh_node_carries_full_tunnel(s)
            && s.tailscale_settings
                .as_ref()
                .and_then(|t| t.exit_node.as_deref())
                .is_some_and(|exit| !exit.trim().is_empty())
    });
    let ts = candidates.next()?;
    // The generator rejects duplicate System interfaces. Never choose an arbitrary
    // first route if an invalid graph reaches this defensive boundary.
    if candidates.next().is_some() {
        return None;
    }
    let mut cidrs: Vec<String> = EXIT_DEFAULT_V4.iter().map(|s| s.to_string()).collect();
    if enable_ipv6 {
        cidrs.extend(EXIT_DEFAULT_V6.iter().map(|s| s.to_string()));
    }
    Some(MeshExitRoutePlan {
        server_id: ts.id.clone(),
        iface: TS_SYSTEM_INTERFACE_NAME.to_string(),
        cidrs,
    })
}

/// 已装路由的内存态。上游 `InstalledRoute`。iface = 实际装路由的接口名（macOS=反查到的 utunN）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledRoute {
    pub server_id: String,
    pub iface: String,
    pub cidrs: Vec<String>,
    macos_socket: Option<MacosUtunSocket>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacosUtunSocket {
    pub pid: u32,
    pub generation: u64,
}

pub enum MacosScopedRoutes {
    Present(Vec<String>),
    Retired,
}

/// Only one unacknowledged legacy request can be outstanding.
enum MacosRoutePending {
    Add(String),
    Delete(String),
}

impl MacosRoutePending {
    fn observed(&self, routes: &[String]) -> bool {
        match self {
            Self::Add(cidr) => routes.contains(cidr),
            Self::Delete(cidr) => !routes.contains(cidr),
        }
    }
}

/// 在飞出口路由作业的**取消令牌**（世代计数器）。
///
/// # 为什么需要它（点停止最长卡 18s 的根因）
///
/// [`ExitRouteOp::find_tailnet_iface`] 在 macOS 下要等 sing-box 建出 TS utun，实现方以
/// 12×1.5s≈18s 轮询等待；而这条轮询跑在**持有 `MeshExitRouteManager` 独占锁**的
/// `MeshExitRouteManager::apply` 里。停核腿的 [`clear`](MeshExitRouteManager::clear)、崩溃腿的
/// [`reset_state`](MeshExitRouteManager::reset_state)、新一轮起核的
/// 后续对账也排在同一个锁后面 ⇒
/// **用户点「停止」最长要等 18s**。世代守卫解决不了这一条：它挡的是「已被接管的旧腿再**开启**一轮」，
/// 而合法当权的那条腿一样会把停核堵住 —— 轮询本身不可中断才是根因。
///
/// # 语义
///
/// [`cancel`](Self::cancel) 只把世代 +1（无阻塞、可在锁外调用）；任何以旧世代凭据
/// （[`token`](Self::token)）跑着的作业在下一个检查点看到世代已变即收手。世代计数**自复位**：
/// 下一次作业重新 `token()` 快照到新值，不会被上一次的取消误伤（这正是不用一次性 `AtomicBool` 的理由）。
///
/// # 取消后的状态自洽（本类型的核心契约）
///
/// 取消只在**两个安全点**生效，故绝不会留半态：
/// - `find_tailnet_iface` 的轮询点之间（此时一条路由都还没下发 → `installed` 保持 `None`）；
/// - `find` 返回之后、`run_route("add")` 之前（同上）。
///
/// `run_route` 发出后等待回执，保证后续 `clear` 能按本轮结果处理。
#[derive(Debug, Default)]
pub struct ExitRouteCancel {
    epoch: AtomicU64,
}

impl ExitRouteCancel {
    /// 请求取消当前在飞作业（世代 +1）。幂等、无阻塞、可在持锁方之外调用。
    pub fn cancel(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }

    /// 快照当前世代 = 本轮作业的凭据。**须在排队等锁之前取**，这样「排队期间发生的取消」也算数。
    ///
    /// # 正确判据是「早于排队」而非「早于反查」
    ///
    /// 凭据一旦在**拿到锁之后**才快照，取消信号就有一个被整段吞掉的窗口：作业已经在锁内跑（
    /// `MeshExitRouteManager::reconcile_once` → `clear_inner` 在 `installed=Some` 时有真实 await：
    /// socket readback / `run_route("del")`），期间发生的 `cancel()` 会被随后那次快照读成「取消之后的世代」
    /// ⇒ [`is_cancelled`](Self::is_cancelled) 恒假 ⇒ 停核照样等满 macOS 18s 轮询（原 bug 原样复现），
    /// Linux 下更会给一个**已经停了的核**装上出口路由。故凭据由调用方（持锁方外层）快照后**作为参数
    /// 一路传到 `MeshExitRouteManager::apply`**，管理器内部不得二次快照。
    #[must_use]
    pub fn token(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// 凭据是否已失效（= 快照之后发生过至少一次 [`cancel`](Self::cancel)）。
    #[must_use]
    pub fn is_cancelled(&self, token: u64) -> bool {
        self.epoch.load(Ordering::SeqCst) != token
    }
}

/// 平台出口路由操作契约（取代 Polaris 的 `execFile('ifconfig'/'ip')` + `IPrivilegedHelper.routeAdd/Del`）。
///
/// 实现方负责：
/// - macOS：`route add/del -ifscope <iface> -net <cidr>` 经 helper(root)；
/// - `find_tailnet_iface`：macOS 通过当前 Core 的 socket 和选中端点自有地址确认 utun。
///
/// 全部永不 panic（Polaris 一致：catch→忽略/日志）。本 crate 消费 bool / Option。
#[async_trait]
pub trait ExitRouteOp: Send + Sync {
    /// 装/删路由。macOS 返回请求是否已结束，实际路由由系统读回。op="add"|"del"。
    async fn run_route(
        &self,
        op: &str,
        iface: &str,
        socket: Option<MacosUtunSocket>,
        cidrs: &[String],
    ) -> bool;

    /// Read routes bound to this socket's interface, or confirm that the interface was retired.
    async fn macos_scoped_routes(
        &self,
        iface: &str,
        socket: MacosUtunSocket,
        cidrs: &[String],
    ) -> Option<MacosScopedRoutes>;

    /// Resolve the selected endpoint through the current Core's native socket and self addresses.
    /// Implementations must check cancellation before every poll.
    async fn find_tailnet_iface(
        &self,
        server_id: &str,
        core_pid: Option<u32>,
        cancelled: &(dyn Fn() -> bool + Send + Sync),
    ) -> Option<(String, MacosUtunSocket)>;
}

/// 日志契约（取代 上游 `LogFn`）。level: "info"|"warn"|"error"。
pub trait ExitRouteLog: Send + Sync {
    fn log(&self, level: &str, message: &str);
}

/// 空实现日志。
pub struct NoopExitRouteLog;
impl ExitRouteLog for NoopExitRouteLog {
    fn log(&self, _level: &str, _message: &str) {}
}

/// 出口路由管理器（状态机）。上游 `MeshExitRouteManager`。
///
/// latest-wins 对账：调用期间（macOS apply 轮询接口可达 18s）若被再次调用（如热切换），记最新目标，
/// 当前轮结束后续跑——避免「轮询中切节点 → 第二次调用被丢 → 路由停在旧选中」。
pub struct MeshExitRouteManager<O, L> {
    op: O,
    log: L,
    platform: Platform,
    installed: Option<InstalledRoute>,
    // Failed deletion custody, not evidence that the route remains installed.
    cleanup_pending: Option<InstalledRoute>,
    macos_pending: Option<MacosRoutePending>,
    reconciling: bool,
    pending: Option<(bool, Option<MeshExitRoutePlan>)>, // (enable_ipv6, plan)
    macos_core_pid: Option<u32>,
    /// 在飞作业取消令牌（见 [`ExitRouteCancel`]）。管理器自持一份，调用方经
    /// [`cancel_handle`](Self::cancel_handle) 取同一个 `Arc` —— 它必须在**锁外**可达，
    /// 否则「让持锁的 18s 轮询提前收手」这件事本身就得先拿到那把锁。
    cancel: Arc<ExitRouteCancel>,
}

/// 出口路由的对账回执。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileOutcome {
    /// 本次对账后已装路由（None=未装/已清）。
    pub installed: Option<InstalledRoute>,
    /// 是否做了变更（装/清）。
    pub changed: bool,
    /// 本次目标态已确认，或平台不适用。
    pub confirmed: bool,
}

impl<O, L> MeshExitRouteManager<O, L>
where
    O: ExitRouteOp,
    L: ExitRouteLog,
{
    /// 新建。platform 由调用方注入（Polaris 读 process.platform）。
    pub fn new(op: O, log: L, platform: Platform) -> Self {
        Self {
            op,
            log,
            platform,
            installed: None,
            cleanup_pending: None,
            macos_pending: None,
            reconciling: false,
            pending: None,
            macos_core_pid: None,
            cancel: Arc::new(ExitRouteCancel::default()),
        }
    }

    /// 取消令牌句柄（**锁外**持有）。调用方在停核 / 崩溃复位 / 新起核前先 `cancel()`，
    /// 在飞的 macOS 反查轮询即在一个周期内收手，排队者立刻拿到锁。见 [`ExitRouteCancel`]。
    #[must_use]
    pub fn cancel_handle(&self) -> Arc<ExitRouteCancel> {
        Arc::clone(&self.cancel)
    }

    /// 当前已装路由（内存态，便于测试/观测）。
    pub fn installed(&self) -> Option<&InstalledRoute> {
        self.installed.as_ref()
    }

    pub fn has_route_custody(&self) -> bool {
        self.installed.is_some() || self.cleanup_pending.is_some()
    }

    pub fn set_macos_core_pid(&mut self, pid: Option<u32>) {
        self.macos_core_pid = pid;
    }

    /// 对齐到目标态：起核就绪 / 切节点 / 切模式后调用（fire-and-forget，绝不抛）。
    /// latest-wins：在飞期间被再次调用则记最新目标，当前轮结束后续跑。
    /// 上游 `reconcile`。
    ///
    /// `token` = 调用方在**排队等锁之前**快照的取消凭据（见 [`ExitRouteCancel::token`]）：本方法把它
    /// 一路带到 `apply`，那里不得再自己 `cancel.token()` —— 二次快照会把「本轮已在锁内
    /// 跑、期间发生的 cancel」整段吞掉。
    pub async fn reconcile(
        &mut self,
        config: &UserConfig,
        enable_ipv6: bool,
        token: u64,
    ) -> ReconcileOutcome {
        let plan = plan_mesh_exit_route(config, enable_ipv6);
        self.pending = Some((enable_ipv6, plan));
        if self.reconciling {
            // 在飞 → 已记 pending；由在飞那轮 drain。返回当前态（本次未直接变更）。
            return ReconcileOutcome {
                installed: self.installed.clone(),
                changed: false,
                confirmed: false,
            };
        }
        self.reconciling = true;
        let mut changed = false;
        let mut last_installed = self.installed.clone();
        let mut confirmed = false;
        // drain pending：latest-wins 续跑。
        //
        // 取消判据**不放在这里**：本方法持 `&mut self`（生产侧还外套一把 tokio Mutex），drain 期间
        // 没有第二个调用者能写 `pending` ⇒ 这个循环今天恒只跑一轮，加在这里的守卫是**永不可达**的
        // 死分支（门要能被看见）。真正需要判取消的两处都是可达且已覆盖的：
        // ① 在飞的 macOS 反查轮询（见 [`Self::apply`]）；
        // ② 「排队等锁期间被取消」—— 那要在**拿锁之前**快照凭据，只有锁的持有方（应用层的
        //    `MeshRuntime::exit_route_*` 包装）够得着，故守在那一层。
        while let Some((_, pending_plan)) = self.pending.take() {
            let outcome = self.reconcile_once(pending_plan, token).await;
            if outcome.changed {
                changed = true;
            }
            last_installed = outcome.installed;
            confirmed = outcome.confirmed;
        }
        self.reconciling = false;
        ReconcileOutcome {
            installed: last_installed,
            changed,
            confirmed,
        }
    }

    /// 单次对账（核心纯逻辑决策 + trait 副作用）。上游 `reconcileOnce`。
    ///
    /// `token` 原样透传给 [`apply`](Self::apply)：本方法体内的 `clear_inner` 有真实 await
    /// （socket readback / `run_route("del")`），那段时间正是取消最容易发生的窗口，凭据必须是**进这段
    /// 之前**的那一份。
    async fn reconcile_once(
        &mut self,
        plan: Option<MeshExitRoutePlan>,
        token: u64,
    ) -> ReconcileOutcome {
        if !mesh_system_supported_on_platform(self.platform) {
            return ReconcileOutcome {
                installed: self.installed.clone(),
                changed: false,
                confirmed: true,
            };
        }
        if let Some((owner, plan)) = self.cleanup_pending.clone().zip(plan.as_ref()) {
            if owner.server_id == plan.server_id && owner.cidrs == plan.cidrs {
                if let Some(socket) = owner.macos_socket {
                    match self
                        .op
                        .macos_scoped_routes(&owner.iface, socket, &owner.cidrs)
                        .await
                    {
                        Some(MacosScopedRoutes::Present(present)) => {
                            match self.find_macos_owner(plan, token).await {
                                Some((iface, actual))
                                    if iface == owner.iface && actual == socket =>
                                {
                                    let confirmed = self.macos_request_completed(&present)
                                        && self.write_macos_missing(owner, &present, token).await;
                                    return ReconcileOutcome {
                                        installed: self.installed.clone(),
                                        changed: confirmed,
                                        confirmed,
                                    };
                                }
                                Some(_) => {}
                                None => {
                                    return ReconcileOutcome {
                                        installed: None,
                                        changed: false,
                                        confirmed: false,
                                    };
                                }
                            }
                        }
                        None => {
                            return ReconcileOutcome {
                                installed: None,
                                changed: false,
                                confirmed: false,
                            };
                        }
                        Some(MacosScopedRoutes::Retired) => {}
                    }
                }
            }
        }
        // macOS 接口名动态（plan 为逻辑名、installed 为 utunN），故比较节点身份与 CIDR。
        let same_plan = match (plan.as_ref(), self.installed.as_ref()) {
            (None, None) => true,
            (Some(plan), Some(installed)) => {
                plan.server_id == installed.server_id && plan.cidrs == installed.cidrs
            }
            _ => false,
        };
        if same_plan && self.cleanup_pending.is_none() {
            // 无变更。
            return ReconcileOutcome {
                installed: self.installed.clone(),
                changed: false,
                confirmed: true,
            };
        }
        // 先清旧。
        if !self.clear_inner().await {
            return ReconcileOutcome {
                installed: self.installed.clone(),
                changed: false,
                confirmed: false,
            };
        }
        // 再装新。
        let confirmed = match plan {
            Some(plan) => {
                self.apply(&plan, token).await;
                self.installed.is_some()
            }
            None => true,
        };
        ReconcileOutcome {
            installed: self.installed.clone(),
            changed: true,
            confirmed,
        }
    }

    /// 出口路由重申（TS 出口 re-advertise 恢复腿调用，R3）。已确认的路由保持原状：
    /// ① installed 为空——resolveIface 18s 轮询超时过 → 路由从未装成 → 重新 reconcile 补装；
    /// ② macOS installed.iface 已消失（接口换名/停了 → 其 ifscope 路由随接口自动失效，内存 installed 残留）
    ///   → 复位 installed 后 reconcile 重装。
    /// ③ 选中节点/模式/CIDR 已变 → 清旧并按新计划对账。
    /// ④ macOS 接口仍在 → 读回各地址族，只补装缺失的路由。上游 `reassert`。
    ///
    /// `token` 语义同 [`reconcile`](Self::reconcile)（调用方拿锁前快照，一路带到 `apply`）。
    pub async fn reassert(
        &mut self,
        config: &UserConfig,
        enable_ipv6: bool,
        token: u64,
    ) -> ReconcileOutcome {
        if !mesh_system_supported_on_platform(self.platform) {
            return ReconcileOutcome {
                installed: self.installed.clone(),
                changed: false,
                confirmed: true,
            };
        }
        let plan = plan_mesh_exit_route(config, enable_ipv6);
        if self.cleanup_pending.is_some() {
            return self.reconcile(config, enable_ipv6, token).await;
        }
        // 重申也可能撞上切节点/切模式后的旧安装态；身份或 CIDR 变了须先清旧再对账。
        match (plan.as_ref(), self.installed.as_ref()) {
            (None, None) => {
                return ReconcileOutcome {
                    installed: None,
                    changed: false,
                    confirmed: true,
                }
            }
            (Some(plan), Some(installed))
                if plan.server_id == installed.server_id && plan.cidrs == installed.cidrs => {}
            _ => return self.reconcile(config, enable_ipv6, token).await,
        }
        if let (Some(cur), Some(plan)) = (self.installed.clone(), plan.as_ref()) {
            if let Some(socket) = cur.macos_socket {
                match self
                    .op
                    .macos_scoped_routes(&cur.iface, socket, &cur.cidrs)
                    .await
                {
                    Some(MacosScopedRoutes::Retired) => {
                        self.installed = None;
                        return self.reconcile(config, enable_ipv6, token).await;
                    }
                    Some(MacosScopedRoutes::Present(present)) => {
                        match self.find_macos_owner(plan, token).await {
                            Some((iface, actual)) if iface == cur.iface && actual == socket => {}
                            Some(_) => {
                                self.reset_state();
                                return self.reconcile(config, enable_ipv6, token).await;
                            }
                            None => {
                                return ReconcileOutcome {
                                    installed: self.installed.clone(),
                                    changed: false,
                                    confirmed: false,
                                };
                            }
                        }
                        if present.len() != cur.cidrs.len() {
                            let confirmed = self.write_macos_missing(cur, &present, token).await;
                            return ReconcileOutcome {
                                installed: self.installed.clone(),
                                changed: true,
                                confirmed,
                            };
                        }
                    }
                    None => {
                        return ReconcileOutcome {
                            installed: self.installed.clone(),
                            changed: false,
                            confirmed: false,
                        };
                    }
                }
            }
        }
        // 其余情形不动。
        ReconcileOutcome {
            installed: self.installed.clone(),
            changed: false,
            confirmed: true,
        }
    }

    /// 停核 / teardown：清理已装的出口路由。上游 `clear`。
    pub async fn clear(&mut self) -> bool {
        if !mesh_system_supported_on_platform(self.platform) {
            return self.installed.is_none() && self.cleanup_pending.is_none();
        }
        self.clear_inner().await
    }

    /// clear 的核心逻辑（含 macOS BUG2 防误删：接口已消失 → 跳过 route delete）。
    async fn clear_inner(&mut self) -> bool {
        self.reset_state();
        let Some(cur) = self.cleanup_pending.as_ref().cloned() else {
            return true;
        };
        let remaining = if let Some(socket) = cur.macos_socket {
            match self
                .op
                .macos_scoped_routes(&cur.iface, socket, &cur.cidrs)
                .await
            {
                None => return false,
                Some(MacosScopedRoutes::Retired) => Some(Vec::new()),
                Some(MacosScopedRoutes::Present(present)) => {
                    if !self.macos_request_completed(&present) {
                        return false;
                    }
                    for cidr in &present {
                        if !self
                            .op
                            .run_route("del", &cur.iface, Some(socket), std::slice::from_ref(cidr))
                            .await
                        {
                            self.macos_pending = Some(MacosRoutePending::Delete(cidr.clone()));
                            break;
                        }
                    }
                    if present.is_empty() {
                        Some(present)
                    } else {
                        match self
                            .op
                            .macos_scoped_routes(&cur.iface, socket, &cur.cidrs)
                            .await
                        {
                            Some(MacosScopedRoutes::Retired) => Some(Vec::new()),
                            Some(MacosScopedRoutes::Present(remaining)) => {
                                self.macos_request_completed(&remaining);
                                Some(remaining)
                            }
                            None => None,
                        }
                    }
                }
            }
        } else {
            self.op
                .run_route("del", &cur.iface, None, &cur.cidrs)
                .await
                .then(Vec::new)
        };
        let cleared = remaining.as_ref().is_some_and(Vec::is_empty);
        if cleared {
            self.log.log(
                "info",
                &format!("出口路由已清理: {} {}", cur.iface, cur.cidrs.join(",")),
            );
            self.cleanup_pending = None;
            self.macos_pending = None;
        } else {
            self.log
                .log("warn", &format!("出口路由清理未确认: {}", cur.iface));
            if let Some(remaining) = remaining.filter(|_| cur.macos_socket.is_none()) {
                self.cleanup_pending.as_mut().expect("cleanup owner").cidrs = remaining;
            }
        }
        cleared
    }

    /// 拆除前将已装路由移交给可重试的清理状态。崩溃 / giveUp 也走这一步。
    /// 不再把进程消失视为清理证明；移交为待核清理，后续 clear/reconcile 验证并重试。
    pub fn reset_state(&mut self) {
        // Process/interface disappearance does not prove policy rules were removed.
        if let Some(installed) = self.installed.take() {
            debug_assert!(self.cleanup_pending.is_none());
            self.cleanup_pending = Some(installed);
        }
    }

    async fn find_macos_owner(
        &self,
        plan: &MeshExitRoutePlan,
        token: u64,
    ) -> Option<(String, MacosUtunSocket)> {
        self.op
            .find_tailnet_iface(&plan.server_id, self.macos_core_pid, &|| {
                self.cancel.is_cancelled(token)
            })
            .await
    }

    /// 装路由（apply）。上游 `apply`。
    ///
    /// **取消的两个安全点**都在这里（见 [`ExitRouteCancel`]「取消后的状态自洽」）：反查轮询点之间、
    /// 以及反查返回后 `run_route("add")` 之前。两处收手时 `installed` 都还是 `None` ⇒ 无半态、无泄漏。
    ///
    /// # 凭据只收、不取（本方法**绝不** `self.cancel.token()`）
    ///
    /// `token` 由调用方在**排队等锁之前**快照并一路传下来。曾经这里自己快照过一次，那是个真洞：
    /// 包装层的凭据判定在锁外（`runtime/mesh.rs` 的 `exit_route_reconcile`），
    /// 两点之间隔着 `reconcile_once` → `clear_inner` 的真实 await（socket readback / `run_route("del")`），
    /// 期间发生的 `cancel()` 会被这里的二次快照读成「取消之后的世代」⇒ 整个取消被吞：macOS 下停核仍
    /// 卡满 18s 轮询（原 bug 原样复现），Linux 下 `find` 即返 ⇒ 给一个已经停了的核装上出口路由。
    /// 判据是「凭据早于**排队**」，不是「凭据早于**反查**」。
    async fn apply(&mut self, plan: &MeshExitRoutePlan, token: u64) {
        let cancel = Arc::clone(&self.cancel);
        let cancelled = move || cancel.is_cancelled(token);
        let (iface, macos_socket) = if self.platform == Platform::Mac {
            let Some((iface, socket)) = self.find_macos_owner(plan, token).await else {
                if !cancelled() {
                    self.log
                        .log("warn", "出口路由托管:无法确认当前 Core 的 TS 内核接口");
                }
                return;
            };
            (iface, Some(socket))
        } else {
            (plan.iface.clone(), None)
        };
        // 反查刚好赶在取消之前返回 → 这条路由属于一个正在拆的会话，装了也只是等着被 clear 删掉
        //（而 clear 已经在锁上排队）。在此收手：installed 保持 None，状态自洽。
        if self.cancel.is_cancelled(token) {
            self.log.log(
                "info",
                &format!("出口路由托管:反查得 {iface} 后被取消 → 放弃装路由"),
            );
            return;
        }
        let route = InstalledRoute {
            server_id: plan.server_id.clone(),
            iface: iface.clone(),
            cidrs: plan.cidrs.clone(),
            macos_socket,
        };
        let confirmed = if let Some(socket) = macos_socket {
            match self
                .op
                .macos_scoped_routes(&iface, socket, &plan.cidrs)
                .await
            {
                // Pre-existing scoped routes grant no delete authority.
                Some(MacosScopedRoutes::Present(present)) if present.is_empty() => {
                    self.write_macos_missing(route, &present, token).await
                }
                _ => false,
            }
        } else if self.op.run_route("add", &iface, None, &plan.cidrs).await {
            self.installed = Some(route);
            true
        } else {
            false
        };
        if confirmed {
            self.log.log(
                "info",
                &format!(
                    "出口路由已装: {} {}(System TS exit 出网)",
                    iface,
                    plan.cidrs.join(",")
                ),
            );
        } else {
            self.log.log(
                "warn",
                &format!("出口路由安装未确认: {} {}", iface, plan.cidrs.join(",")),
            );
        }
    }

    fn macos_request_completed(&mut self, present: &[String]) -> bool {
        if self
            .macos_pending
            .as_ref()
            .is_some_and(|pending| pending.observed(present))
        {
            self.macos_pending = None;
        }
        self.macos_pending.is_none()
    }

    async fn write_macos_missing(
        &mut self,
        route: InstalledRoute,
        present: &[String],
        token: u64,
    ) -> bool {
        let socket = route.macos_socket.expect("macOS route socket");
        for cidr in route.cidrs.iter().filter(|cidr| !present.contains(cidr)) {
            if self.cancel.is_cancelled(token) {
                break;
            }
            if !self
                .op
                .run_route(
                    "add",
                    &route.iface,
                    Some(socket),
                    std::slice::from_ref(cidr),
                )
                .await
            {
                self.macos_pending = Some(MacosRoutePending::Add(cidr.clone()));
                break;
            }
        }
        self.installed = None;
        match self
            .op
            .macos_scoped_routes(&route.iface, socket, &route.cidrs)
            .await
        {
            Some(MacosScopedRoutes::Present(observed)) if observed.len() == route.cidrs.len() => {
                self.macos_pending = None;
                self.cleanup_pending = None;
                self.installed = Some(route);
                true
            }
            Some(MacosScopedRoutes::Retired) => {
                self.macos_pending = None;
                self.cleanup_pending = None;
                false
            }
            observed => {
                if let Some(MacosScopedRoutes::Present(observed)) = observed {
                    self.macos_request_completed(&observed);
                }
                self.cleanup_pending = Some(route);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests;
