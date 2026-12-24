//! 生命周期 owner：起停重启三入口（`start` / `stop` / `restart`）与它们的内部腿、世代 bump 与
//! 「可被世代变更中断的等待」原语、`LifecycleGate` 收尾（`finish_lifecycle`）、去抖重启排程、
//! 错误终态（致命 / 非致命）与状态读投影，以及 `event:proxyLifecycle` 载荷与在飞起核计数守卫。
//!
//! **`start_inner` 不在本模块**：它按 §A 归 `startup.rs`（B9），当前仍在 façade；`start` 以
//! `self.start_inner(..)` 调用它，façade 的私有方法对本后代模块天然可见，B9 搬走时本模块零改动。

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

#[cfg(any(target_os = "android", test))]
pub(super) const NATIVE_RECONNECT_MARKER: &str = "native-reconnect-required";

#[cfg(any(target_os = "android", test))]
pub(super) fn native_reconnect_required(config_dir: &std::path::Path) -> bool {
    config_dir.join(NATIVE_RECONNECT_MARKER).is_file()
}

use serde_json::Value;
use tokio::sync::{MutexGuard, Notify};

#[cfg(any(target_os = "linux", target_os = "macos"))]
use polaris_config_engine::builder::system_interfaces::endpoint_requests_system_interface;
use polaris_config_engine::builder::InvalidNode;
use polaris_config_engine::user_config::app_config::UserConfig;
use polaris_config_engine::user_config::ProxyModeType;
// LifecycleEndResult 未在 crate root 再导出（其兄弟类型 LifecycleGate/LifecycleKind 有）→ 走模块路径。
use polaris_core_supervisor::lifecycle_gate::LifecycleEndResult;
use polaris_core_supervisor::{LifecycleGate, LifecycleKind};
use polaris_stats_engine::DiagnosticCounters;
use polaris_switch_engine::DebouncedOutcome;

use super::route_replan::RuntimeBindingState;
use super::system_takeover::should_clear_system_proxy_between_restart;
use super::{ProxyRuntime, ProxyStatus, StartError};
use crate::runtime::config::{LegacyStartLease, SavedCommitError};

type DebouncedRestartClaim = (Value, u64, Option<LegacyStartLease>);

enum RestartAdmission<'a> {
    Claimed(DebouncedRestartClaim, Option<MutexGuard<'a, ()>>),
    RuntimeBusy,
    Obsolete,
}

/// Public status failure is not a partial status or an owned Stop capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProxyStatusReadError {
    Saved(SavedCommitError),
    StatusUnavailable,
}

impl ProxyStatusReadError {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Saved(SavedCommitError::WriterBusy) => "PROXY_STATUS_WRITER_BUSY",
            Self::Saved(SavedCommitError::CacheBusy) => "PROXY_STATUS_CACHE_BUSY",
            Self::Saved(SavedCommitError::WriterPoisoned) => "PROXY_STATUS_WRITER_POISONED",
            Self::Saved(SavedCommitError::CachePoisoned) => "PROXY_STATUS_CACHE_POISONED",
            Self::Saved(SavedCommitError::Cold) => "PROXY_STATUS_CACHE_COLD",
            Self::StatusUnavailable => "PROXY_STATUS_UNAVAILABLE",
        }
    }
}

impl std::fmt::Display for ProxyStatusReadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

fn gateway_start_preflight(config: &Value) -> Result<(), StartError> {
    super::lan_gateway::check_user_config(config, super::platform_tag()).map_err(
        |error| match error {
            super::lan_gateway::UserPreflightError::InvalidConfig => {
                StartError::from("配置解析失败（UserConfig）".to_owned())
            }
            super::lan_gateway::UserPreflightError::Gateway(code) => {
                StartError::coded(code.to_owned(), code)
            }
        },
    )
}

pub(super) enum StartLeg {
    Finished(Result<Box<ProxyStatus>, StartError>, Option<u64>),
    Superseded,
}

/// Restart must conditionally claim after its stop leg; explicit stop already owns a token
/// before its first await. The two paths share one teardown body without double-bumping.
pub(super) enum StopClaim<'a> {
    Request(Option<u64>),
    AlreadyClaimed(u64),
    #[allow(dead_code, reason = "reserved for the state-gated stop path")]
    AlreadyClaimedUnderGate(u64, &'a MutexGuard<'a, ()>),
}

// Retain either form of the state gate through every await in the shared teardown body.
// The borrowed variant is the proof that a caller already owns the gate; its Drop-bound
// lifetime prevents that borrow from ending after the initial generation check.
enum StopStateGate<'a> {
    Acquired(MutexGuard<'a, ()>),
    Borrowed(&'a MutexGuard<'a, ()>),
}

impl StopStateGate<'_> {
    fn guard(&self) -> &MutexGuard<'_, ()> {
        match self {
            Self::Acquired(guard) => guard,
            Self::Borrowed(guard) => guard,
        }
    }
}

impl Drop for StopStateGate<'_> {
    fn drop(&mut self) {
        match self {
            Self::Acquired(guard) => {
                let _ = &**guard;
            }
            Self::Borrowed(guard) => {
                let _ = &***guard;
            }
        }
    }
}

pub(super) enum RestartLeg {
    Finished(Result<Box<ProxyStatus>, StartError>, Option<u64>),
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedStopContext {
    pub selected_server_id: Option<String>,
    pub selection_intent_generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedCoreStopRequest {
    pub expected_main_generation: u64,
    pub expected_selected_server_id: Option<String>,
    pub expected_selection_intent_generation: u64,
}

/// Only internal Linux maintenance retains these existing async gates through
/// its privileged body. Public owned Stop drops this boundary before returning.
/// A later Start may claim a generation, but cannot physically launch under the
/// held state gate. This is local App synchronization, not daemon ownership.
pub(crate) struct ExpectedStopBoundary<'a> {
    result: ExpectedCoreStopResult,
    _switch: tokio::sync::MutexGuard<'a, ()>,
    _state_gate: tokio::sync::MutexGuard<'a, ()>,
}
impl ExpectedStopBoundary<'_> {
    pub(crate) fn outcome(&self) -> ExpectedCoreStopResult {
        self.result.clone()
    }
}

/// Minted by the saved-writer/selection comparison; contains no external publication.
pub(super) struct OwnedStopClaim {
    pub(super) generation: u64,
    coex: Option<super::coex_observer::ClaimPublication>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ExpectedCoreStopResult {
    Stopped {
        #[serde(rename = "expectedMainGeneration")]
        expected_main_generation: u64,
        #[serde(rename = "stopMainGeneration")]
        stop_main_generation: u64,
    },
    Changed,
}

/// `event:proxyLifecycle` 的载荷：**这一次核起停尝试的真实结局**。
///
/// # 三个 phase 的判据（都是可诚实断言的控制流位置，不猜）
///
/// - `ready` —— [`ProxyRuntime::start`] 成功收口（核已就绪、系统接管腿已落定、起核在飞计数已归还）。
/// - `stopped` —— [`ProxyRuntime::stop_inner`] 拆除腿（`startup_snapshot` 已清）。
/// - `failed` —— [`ProxyRuntime::start`] 包装的 `Err` 腿（**全部**起核入口的唯一汇流点）。
///
/// # 为什么载荷里**没有** pid / 起始时刻
///
/// 那两个的单一真值是 [`ProxyStatus`]（`proxy:getStatus`）。塞进事件载荷等于再造一份镜像，
/// 而这类镜像的失效方式恰恰是**静默**的（同 `ProxyErrorEmitter::privacy_mode` 头注那段因果）。
/// 故本载荷只带「结局」这一位判据，pid / 已运行时长由订阅方照既有范式回拉一次
/// （`App.tsx` 收到即 `refreshProxyStatus()`，与它对 `proxyStarted` 的做法逐字一致）。
/// 代价是每次跃迁多一次**本机** IPC。
///
/// `error_code` / `message` 仅 `failed` 腿非空，且与 [`ProxyRuntime::set_error`] 落的码**同源**
/// （都取自 [`StartError`]）—— 同一次失败对 `event:proxyError` 与本通道必须是同一个分类。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyLifecycleEvent {
    pub phase: &'static str,
    pub kind: &'static str,
    pub main_generation: u64,
    pub terminal: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apply_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[cfg(test)]
pub(super) type TestRestartAfterClaim = Arc<dyn Fn(u64) + Send + Sync>;

#[derive(Clone, Copy)]
pub(super) struct LifecycleAttribution {
    kind: &'static str,
    apply_id: Option<u64>,
    restore_applied: bool,
}
impl LifecycleAttribution {
    const START: Self = Self {
        kind: "start",
        apply_id: None,
        restore_applied: false,
    };
    pub(super) const STOP: Self = Self {
        kind: "stop",
        apply_id: None,
        restore_applied: false,
    };
    pub(super) const fn restart(apply_id: Option<u64>) -> Self {
        Self {
            kind: "restart",
            apply_id,
            restore_applied: false,
        }
    }

    fn debounced_restart(apply_id: Option<u64>) -> Self {
        Self {
            restore_applied: apply_id.is_none(),
            ..Self::restart(apply_id)
        }
    }
}

impl ProxyLifecycleEvent {
    pub(super) fn attributed(mut self, attribution: LifecycleAttribution, generation: u64) -> Self {
        self.kind = attribution.kind;
        self.main_generation = generation;
        self.terminal = self.phase != "stopped" || attribution.kind != "restart";
        self.apply_id = attribution.apply_id;
        self
    }

    /// 核已就绪（无失败信息）。
    pub(super) fn ready() -> Self {
        Self {
            phase: "ready",
            kind: "unknown",
            main_generation: 0,
            terminal: true,
            apply_id: None,
            error_code: None,
            message: None,
        }
    }

    /// 核已停（无失败信息）。
    pub(super) fn stopped() -> Self {
        Self {
            phase: "stopped",
            kind: "unknown",
            main_generation: 0,
            terminal: true,
            apply_id: None,
            error_code: None,
            message: None,
        }
    }

    /// 本次起核失败，带上可诚实断言的分类与用户可见文案。
    pub(super) fn failed(err: &StartError) -> Self {
        Self {
            phase: "failed",
            kind: "unknown",
            main_generation: 0,
            terminal: true,
            apply_id: None,
            error_code: err.code.map(str::to_string),
            message: Some(err.message.clone()),
        }
    }
}

/// 在飞起核计数守卫：`start` 的任一出口（Ok / Err / `?` 早退 / panic 展开）都归还计数，
/// 杜绝「计数卡死 → `ProxyStatus::starting` 永久为真 → 连接按钮永远显示成取消」。
struct InflightGuard<'a> {
    count: &'a AtomicU32,
    emitter: Option<&'a dyn super::ProxyErrorEmitter>,
}

impl<'a> InflightGuard<'a> {
    fn begin(count: &'a AtomicU32, emitter: Option<&'a dyn super::ProxyErrorEmitter>) -> Self {
        let guard = Self { count, emitter };
        if count.fetch_add(1, Ordering::SeqCst) == 0 {
            guard.publish_status_invalidation();
        }
        guard
    }

    fn publish_status_invalidation(&self) {
        super::android_bridge::publish_status_invalidation();
        if let Some(emitter) = self.emitter {
            emitter.emit_proxy_start_status_changed();
        }
    }
}

impl Drop for InflightGuard<'_> {
    fn drop(&mut self) {
        if self.count.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.publish_status_invalidation();
        }
    }
}

/// **可被「世代变更」中断的等待** —— 起核腿一切阻塞点的唯一等待原语。
///
/// 返回 `true` = 本腿已被接管（用户点了停止 / 更新的 start 抢占），调用方应立即走让位腿；
/// `false` = 睡满 `dur` 且本腿仍当权。
///
/// # 为什么不能只在迭代边界判世代（本函数存在的全部理由）
///
/// 让位检查点（spawn 前持锁判 / 就绪门 `is_superseded` / Dead·Timeout 世代复查 / 就绪后复查）本身是
/// 齐的，但它们**只在两次等待之间执行**。真机事故里起核连续 FATAL、每轮在退避 sleep 上停 2s/4s，
/// 用户此时点停止：`stop` 确实 bump 了世代，可在飞的起核腿还躺在 `tokio::time::sleep` 里 —— 取消
/// 要静默等本轮睡满才生效。「后端理论上可取消」与「点了立刻停」之间差的就是这一层：**等待本身必须
/// 可中断**，而不是等待结束后才发现该走了。
///
/// # 边沿不丢（`notify_waiters` 无 permit 的正确用法）
///
/// [`Notify::notify_waiters`] 只唤醒**此刻已注册**的等待者、不留 permit。故顺序必须是
/// 「`enable()` 注册 → 复查世代 → select」：
/// - 注册**之后**的 bump → 由 `notified` 分支捕获；
/// - 注册**之前**的 bump → 由复查捕获（世代是单调递增的持久事实，不像信号会过期）。
///
/// 两侧夹住，任何时刻的 bump 都至少被一条腿看见。把复查删掉、或挪到 `enable()` 之前，都会开出一个
/// 「信号已发但没人在听、世代却已变」的漏判窗口 —— 那正是回归成「等睡满」的形态。
///
/// 唤醒后仍以 `gate.generation()` 复判（**信号只是提醒，世代才是判据**）：即便将来出现无关唤醒，
/// 也只会退化成「多醒一次继续睡」，不会误判让位。
pub(super) async fn sleep_unless_superseded_on(
    gate: &LifecycleGate,
    gen_changed: &Notify,
    my_gen: u64,
    dur: Duration,
) -> bool {
    let notified = gen_changed.notified();
    tokio::pin!(notified);
    // 先注册（`enable()` 只登记兴趣、不等待），**再**复查世代。两步顺序不可颠倒，也不可只留一步：
    // 少了 `enable()` 就漏掉复查之后的 bump；少了复查就漏掉注册之前的 bump（信号已丢、世代还在）。
    // 刻意**不**在此之前再加一道「快速路径」复查：那会把这一道遮住，让删掉它的变异测不出来
    // （实测如此）—— 一道说得清、测得到的门，胜过两道互相掩护的门。
    notified.as_mut().enable();
    if gate.generation() != my_gen {
        return true;
    }
    tokio::select! {
        () = tokio::time::sleep(dur) => {}
        () = notified => {}
    }
    gate.generation() != my_gen
}

/// 当前 epoch 毫秒（喂崩溃自愈状态机的冷却/退避时间轴）。
pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// 当前进程内的单调毫秒刻度。只用于持续时间、冷却和退避；展示/持久化时间戳继续走 [`now_ms`]。
///
/// `Instant` 不受系统时间、NTP 或用户手动校时影响。刻度从本进程第一次调用起算，因此消费它的状态机
/// 必须以 `Option` 表示“尚未记录”，不能再把 0 同时当哨兵与合法刻度。
pub(super) fn monotonic_now_ms() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    EPOCH
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

impl ProxyRuntime {
    fn admit_direct_slot(&self) -> Result<(), StartError> {
        if cfg!(target_os = "android") {
            return self.admit_android_global_custody();
        }
        let slot = self
            .child
            .lock()
            .map_err(StartError::direct_slot_poisoned)?;
        if slot.is_empty()
            && !slot.has_helper_start()
            && !self.core_via_helper.load(Ordering::SeqCst)
        {
            Ok(())
        } else {
            Err(StartError::direct_slot_occupied())
        }
    }

    fn admit_helper_slot(&self) -> Result<(), StartError> {
        let slot = self
            .child
            .lock()
            .map_err(StartError::direct_slot_poisoned)?;
        if slot.is_empty() && !slot.has_helper_start() {
            Ok(())
        } else {
            Err(StartError::direct_slot_occupied())
        }
    }

    pub(super) fn admit_android_global_custody(&self) -> Result<(), StartError> {
        let custody = self
            .android_main_token
            .lock()
            .map_err(StartError::android_global_custody_poisoned)?;
        if custody.is_none() {
            Ok(())
        } else {
            Err(StartError::android_global_custody_occupied())
        }
    }

    /// Explicit Android admission and generation publication share one
    /// custody critical section. A concurrent older Start cannot book between
    /// the empty check and this claim, and a newer Start cannot claim after an
    /// older attempt has booked its physical request.
    #[cfg(test)]
    pub(super) fn claim_android_global_start_generation(&self) -> Result<u64, StartError> {
        self.claim_android_global_start_generation_expected(None)
            .map(|generation| generation.expect("unconditional Android start claim"))
    }

    fn claim_android_global_start_generation_expected(
        &self,
        expected: Option<u64>,
    ) -> Result<Option<u64>, StartError> {
        let mut crash = self.crash_lock();
        let closing = self
            .desktop_shutdown
            .lock()
            .map_err(|_| StartError::from("proxy shutdown admission poisoned".to_owned()))?;
        if *closing {
            return Err(StartError::from("proxy is shutting down".to_owned()));
        }
        let custody = self
            .android_main_token
            .lock()
            .map_err(StartError::android_global_custody_poisoned)?;
        if custody.is_some() {
            return Err(StartError::android_global_custody_occupied());
        }
        let Some(generation) = self.claim_generation(expected, LifecycleKind::Start) else {
            return Ok(None);
        };
        crash.reset_user_aborted();
        Ok(Some(generation))
    }

    /// Transitional desktop fence. No managed claim is accepted by this API;
    /// the shared coordinator must provide one before that path can open.
    pub(super) fn lease_legacy_start(&self) -> Result<Option<LegacyStartLease>, StartError> {
        #[cfg(not(target_os = "android"))]
        {
            self.config
                .lease_legacy_start()
                .map(Some)
                .map_err(|error| StartError {
                    message: format!("旧启动路径已被多 TS 受管状态阻断: {error}"),
                    code: None,
                    admission_denied: true,
                })
        }
        #[cfg(target_os = "android")]
        {
            Ok(None)
        }
    }

    pub(super) fn admit_legacy_start(&self) -> Result<(), StartError> {
        drop(self.lease_legacy_start()?);
        Ok(())
    }

    /// 当前状态快照（上游 `proxy:getStatus`）。
    ///
    /// `uptime` 在此**现算**（`now - start_time`，秒）而非读存储值：存储的 uptime 写于起核那一刻，
    /// 读可能在几小时后 → 存了必假。见 [`ProxyStatus`] 文档。
    pub fn status(&self) -> ProxyStatus {
        let generation = self.gate.generation();
        let mut snap = self.status.read().map(|g| g.clone()).unwrap_or_default();
        self.project_status_memory(&mut snap, generation);
        self.project_status_platform(&mut snap);
        snap
    }

    /// Shared read-time fields; no publication lock is acquired here because
    /// internal callers may already own it. Never attach a native observation
    /// from a newer incarnation to the captured main generation.
    pub(super) fn project_status_memory(&self, snap: &mut ProxyStatus, generation: u64) {
        snap.builtin_rule_tags = self
            .builtin_rule_repairs
            .read()
            .map(|tags| tags.clone())
            .unwrap_or_default();
        snap.main_generation = generation;
        // The tray, process rules and tunnel diagnostics also read plain status.
        // All consumers need the mode of the ready Core, including while edits wait.
        if snap.running {
            snap.actual_server_id = self.native_actual_server_id_memory(generation);
            snap.applied_proxy_mode_type = self.snapshot_proxy_mode_type();
            if self.gate.generation() != generation
                || !self.status.read().is_ok_and(|status| status.running)
            {
                snap.actual_server_id = None;
                snap.applied_proxy_mode_type = None;
            }
        }
        snap.uptime = snap
            .start_time
            .map(|t0| now_ms().saturating_sub(t0) / 1_000);
        snap.starting = self.start_inflight.load(Ordering::SeqCst) > 0;
    }

    /// Platform observations remain outside saved-config/intent/publication guards.
    fn project_status_platform(&self, snap: &mut ProxyStatus) {
        #[cfg(target_os = "android")]
        {
            snap.reconnect_required = native_reconnect_required(self.config.dir());
            // Native revoke/stop is observed through the existing mobile bridge.
            // Project unavailable as disconnected, without claiming cleanup or
            // releasing custody; the normal explicit Stop still owns teardown.
            if snap.running && !super::android_bridge::core_started() {
                snap.running = false;
                snap.start_time = None;
                snap.uptime = None;
            }
            snap.tailnet_reconnect_required =
                snap.running && self.tailnet_reconnect_required(snap.main_generation);
        }
        #[cfg(target_os = "ios")]
        {
            let observed_running = polaris_ios_services::observed_running();
            if snap.running && observed_running == Some(false) {
                // NE liveness is enough to update display; original stop custody is unchanged.
                snap.running = false;
                snap.start_time = None;
                snap.uptime = None;
            }
            snap.tailnet_reconnect_required = snap.running
                && observed_running == Some(true)
                && self.tailnet_reconnect_required(snap.main_generation);
        }
        if !snap.running {
            snap.actual_server_id = None;
            snap.applied_proxy_mode_type = None;
        }
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            snap.mesh_route_source_revision = self.mesh_route_source_revision(snap);
        }
    }

    /// Actual ready-core snapshot, updated only after startup succeeds; saved/pending configuration is separate.
    pub(crate) fn running_config_snapshot(&self) -> Option<Value> {
        self.startup_snapshot.read().ok().and_then(|g| g.clone())
    }

    /// Current applied R, including successful in-core selector changes after initial startup.
    pub(crate) fn current_config_snapshot(&self) -> Option<Value> {
        self.current_config.read().ok().and_then(|g| g.clone())
    }

    /// 当前**运行核快照**里的接管模式；与磁盘 `config.current()` 刻意分离。
    ///
    /// 结构性切换会先把磁盘期望值改成新模式，再去抖重启旧核。系统代理活态若读磁盘值，就会在
    /// “新配置=systemProxy、旧运行核仍=TUN”窗口里去查 OS 代理并误判未生效。旧核唯一可信真值是
    /// `startup_snapshot`：它只在新核真正就绪时换代、停核时清空。`current_config`
    /// 也保留已应用的运行态，但某些非结构性热切会更新它；模式仍以起核快照为准。
    ///
    /// # 名字里的 `effective`：返回的是**本平台生效值**，不是快照里那个裸值
    ///
    /// 快照里存的是用户配置字段，而它在 Android 上的缺省值是 `systemProxy`（成因见
    /// [`ProxyModeType::effective_on`]）。调用方问的都是「**运行核实际在做哪种接管**」，
    /// 而不是「盘上写着哪一档」—— 后者在那个平台上恒是一句与现实无关的话。
    ///
    /// 系统代理状态和桌面测速都使用这条运行时判据。
    #[cfg(any(desktop, test))]
    pub(crate) fn running_effective_proxy_mode_type(&self) -> Option<ProxyModeType> {
        if !self.core_running() {
            return None;
        }
        self.snapshot_proxy_mode_type()
    }

    fn snapshot_proxy_mode_type(&self) -> Option<ProxyModeType> {
        self.startup_snapshot.read().ok().and_then(|snapshot| {
            let config = snapshot.as_ref()?;
            let mode: ProxyModeType = config
                .get("proxyModeType")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .ok()?
                .unwrap_or_default();
            Some(mode.effective_on(self.helper.platform()))
        })
    }

    /// 诊断两轴计数快照（喂给 `diagnostic_export` 报告，维度7 #11）。
    ///
    /// - **慢起轴** `last_start_ready_retries`：本运行时在就绪门累计（`wait_ready` 的
    ///   begin_start → on_retry→record_retry → finish_start）。
    /// - **核崩轴** `restart_count`：从 [`CrashRecoveryMachine`](polaris_core_supervisor::CrashRecoveryMachine) **读时投影**（单一真值，不在本地并行记）。
    ///
    /// 两轴各自单一来源、在此合并成一份快照——这也是它俩「不撞车」的收口点：慢起来自 `diagnostics`，
    /// 核崩来自 `crash_recovery`，永不互相写入。
    #[must_use]
    pub fn diagnostic_counters(&self) -> DiagnosticCounters {
        let mut snap = *self.diag_lock();
        snap.restart_count = self.crash_lock().restart_count();
        snap
    }

    /// 核是否运行（`singboxProcess || singboxPid` 等价，上游 :1736）。
    pub(crate) fn core_running(&self) -> bool {
        let ready = self.status.read().map(|g| g.running).unwrap_or(false);
        #[cfg(target_os = "android")]
        {
            ready && super::android_bridge::core_started()
        }
        #[cfg(not(target_os = "android"))]
        {
            ready
        }
    }

    /// iOS keeps Ready custody until an explicit Stop, but a provider that NE
    /// observes as not running (e.g. a jetsam kill) cannot take a hot apply.
    /// Every write/apply entry then saves for the next Start only; custody and
    /// the deferred-deletion journal still wait for the confirmed Stop or Start.
    pub(crate) fn provider_exited(&self) -> bool {
        #[cfg(target_os = "ios")]
        {
            polaris_ios_services::observed_running() == Some(false)
        }
        #[cfg(all(test, not(target_os = "ios")))]
        {
            self.test_provider_exited.load(Ordering::SeqCst)
        }
        #[cfg(not(any(test, target_os = "ios")))]
        {
            false
        }
    }

    pub(crate) fn tailscale_writer_alive(&self) -> bool {
        // Native Unavailable is not a close/custody proof. Keep the original
        // conservative writer bit until the existing explicit teardown clears it.
        #[cfg(target_os = "android")]
        if self.status.read().map(|g| g.running).unwrap_or(true) {
            return true;
        }
        #[cfg(target_os = "ios")]
        if polaris_ios_services::observed_running() == Some(true)
            || self.ios_ready_session.read().map_or(true, |slot| {
                slot.as_ref().is_some_and(|owner| {
                    matches!(&owner.origin, super::IosMainOrigin::Observed(_))
                        && !owner.allows_successor()
                })
            })
        {
            return true;
        }
        self.core_running()
            || self.core_via_helper.load(Ordering::SeqCst)
            || self.pid.lock().ok().is_some_and(|pid| pid.is_some())
    }

    /// 测试和非起停诊断用的世代失效通道；生产起停走 `claim_generation`。
    ///
    /// 世代仍是唯一真值（`gate` 持有），此处把「世代变了」的消息同点发出去。
    /// 世代变更和通知必须同点发生，否则正在退避的起核腿会睡满才发现让位。
    #[allow(
        dead_code,
        reason = "lifecycle takeover tests use this direct invalidation path"
    )]
    pub(super) fn bump_generation(&self) -> u64 {
        let g = self.gate.bump_generation();
        self.revoke_tailnet_before_generation(g);
        self.coex.invalidate_generation(g);
        self.gen_changed.notify_waiters();
        g
    }

    pub(super) fn claim_generation(
        &self,
        expected: Option<u64>,
        kind: LifecycleKind,
    ) -> Option<u64> {
        let generation = self.gate.claim_generation(expected, kind);
        if let Some(generation) = generation {
            self.revoke_tailnet_before_generation(generation);
            self.coex.claim(generation, kind == LifecycleKind::Start);
            self.gen_changed.notify_waiters();
        }
        generation
    }

    /// [`sleep_unless_superseded_on`] 的实例侧入口（本运行时的 gate + 取消信号）。
    pub(super) async fn sleep_unless_superseded(&self, my_gen: u64, dur: Duration) -> bool {
        sleep_unless_superseded_on(&self.gate, &self.gen_changed, my_gen, dur).await
    }

    /// Close Start admission for a confirmed idle last-window exit. The
    /// existing Android birth lock prevents a pending Start from booking across the fence.
    #[cfg(target_os = "android")]
    pub(crate) fn fence_android_idle_exit(&self) -> bool {
        let mut crash = self.crash_lock();
        let Ok(mut closing) = self.desktop_shutdown.lock() else {
            return false;
        };
        let Ok(custody) = self.android_main_token.lock() else {
            return false;
        };
        if *closing || custody.is_some() || !self.android_core_idle_without_custody() {
            return false;
        }
        *closing = true;
        self.claim_generation(None, LifecycleKind::Stop)
            .expect("unconditional Android idle exit fence");
        crash.mark_user_aborted();
        true
    }

    #[cfg(target_os = "android")]
    fn android_core_idle_without_custody(&self) -> bool {
        self.start_inflight.load(Ordering::SeqCst) == 0
            && self.status.read().is_ok_and(|status| !status.running)
            && super::android_bridge::no_running_core_for_exit()
    }

    /// During committed idle exit the Activity has already detached. Skip
    /// its unavailable native Stop transport only for the checked empty owner.
    #[cfg(target_os = "android")]
    pub(super) fn android_idle_exit_confirmed(&self) -> Result<bool, String> {
        let closing = self
            .desktop_shutdown
            .lock()
            .map_err(|_| "proxy shutdown admission poisoned")?;
        if !*closing {
            return Ok(false);
        }
        let custody = self
            .android_main_token
            .lock()
            .map_err(|_| "Android global custody poisoned")?;
        if custody.is_none() {
            Ok(true)
        } else {
            Err("Android idle exit retains a possible main writer".into())
        }
    }

    /// Permanently fence this desktop runtime's new writer admission before any exit wait.
    #[cfg(any(desktop, test))]
    pub(crate) fn begin_shutdown(&self) -> Result<(), String> {
        let mut crash = self.crash_lock();
        let mut closing = self
            .desktop_shutdown
            .lock()
            .map_err(|_| "proxy shutdown admission poisoned".to_owned())?;
        if !*closing {
            *closing = true;
            self.claim_generation(None, LifecycleKind::Stop)
                .expect("unconditional exit fence");
            crash.mark_user_aborted();
        }
        Ok(())
    }

    /// Drain only this runtime's owned writers. Unknown custody remains retryable.
    /// Ordinary stop's superseded Ok(None) never authorizes process exit.
    #[cfg(any(desktop, test))]
    pub(crate) async fn shutdown_for_exit(self: &Arc<Self>) -> Result<(), String> {
        self.begin_shutdown()?;
        let generation = {
            let mut crash = self.crash_lock();
            let closing = self
                .desktop_shutdown
                .lock()
                .map_err(|_| "proxy shutdown admission poisoned".to_owned())?;
            if !*closing {
                return Err("proxy shutdown admission is open".into());
            }
            let generation = self
                .claim_generation(None, LifecycleKind::Stop)
                .expect("unconditional exit drain");
            crash.mark_user_aborted();
            generation
        };
        let state_gate = self.mesh.tailscale_state_gate().await;
        let drained = self.stop_inner_under_gate(generation, &state_gate).await?;
        if drained != Some(generation) {
            return Err("proxy exit drain was superseded".into());
        }
        {
            let closing = self
                .desktop_shutdown
                .lock()
                .map_err(|_| "proxy shutdown admission poisoned".to_owned())?;
            let slot = self
                .child
                .lock()
                .map_err(|_| "proxy Child custody poisoned at exit".to_owned())?;
            let pid = self
                .pid
                .lock()
                .map_err(|_| "proxy PID bookkeeping poisoned at exit".to_owned())?;
            if !*closing
                || !slot.is_empty()
                || slot.has_helper_start()
                || pid.is_some()
                || self.start_inflight.load(Ordering::SeqCst) != 0
            {
                return Err("proxy exit drain retains an owned or in-flight writer".into());
            }
            self.mesh
                .assert_tailscale_main_claims_drained(&state_gate)?;
        }
        self.restore_system_takeover_confirmed().await
    }

    /// 启动 sing-box（上游 `proxy:start`）。
    ///
    /// 语义对齐 上游 ProxyManager.start：
    /// 1. 世代 +1 + `begin`（单飞守卫；本腿被更新的 start/stop 接管即让位）
    /// 2. 解析端口（config-engine `proxy_ports` + core-supervisor `PortAllocator`）
    /// 3. 生成 sing-box config（config-engine）→ 写盘
    /// 4. spawn sing-box 进程（core-supervisor `TokioSpawner`）+ stdout/stderr 接日志 sink
    /// 5. 就绪门（core-supervisor `wait_for_core_ready`：TCP 可连管理 API）
    /// 6. 置状态 + 记启动快照
    ///
    /// **边界**：系统代理 enable / TUN / helper 提权起核**不在本批次**——见模块级声明。
    pub async fn start(self: &Arc<Self>, config: Value) -> Result<ProxyStatus, StartError> {
        gateway_start_preflight(&config)?;
        self.wait_start_completion(self.explicit_start_completion(config)?)
            .await
    }

    #[cfg(target_os = "ios")]
    pub(crate) async fn start_ios_legacy_recovery(
        self: &Arc<Self>,
        config: Value,
    ) -> Result<ProxyStatus, StartError> {
        gateway_start_preflight(&config)?;
        self.wait_start_completion(self.ios_legacy_recovery_start_completion(config)?)
            .await
    }

    pub(crate) async fn start_automatic(
        self: &Arc<Self>,
        config: Value,
        admission: super::prerequisite::StartupAdmission,
    ) -> Result<ProxyStatus, StartError> {
        gateway_start_preflight(&config)?;
        let start = async {
            self.wait_start_completion(self.startup_start_completion(config, admission)?)
                .await
        };
        if crate::runtime::helper::uses_trusted_release_registration(self.helper.platform()) {
            super::startup::with_helper_gate_suppressed(start).await
        } else {
            start.await
        }
    }

    async fn wait_start_completion(
        &self,
        mut completion: tokio::sync::watch::Receiver<super::prerequisite::NormalStartCompletion>,
    ) -> Result<ProxyStatus, StartError> {
        loop {
            let state = completion.borrow_and_update().clone();
            match state {
                super::prerequisite::NormalStartCompletion::Finished(result, _) => {
                    return result.map(|status| *status)
                }
                super::prerequisite::NormalStartCompletion::Superseded => return Ok(self.status()),
                _ => {}
            }
            if completion.changed().await.is_err() {
                return Err(StartError::from("normal Start completion lost".to_owned()));
            }
        }
    }

    /// 重启的起核腿必须持有刚完成的 stop 世代；普通显式 start 不受此限制。
    #[cfg(test)]
    pub(super) async fn start_guarded(
        self: &Arc<Self>,
        config: Value,
        expected_generation: Option<u64>,
    ) -> StartLeg {
        self.start_guarded_attributed(config, expected_generation, LifecycleAttribution::START)
            .await
    }

    async fn start_guarded_attributed(
        self: &Arc<Self>,
        config: Value,
        expected_generation: Option<u64>,
        attribution: LifecycleAttribution,
    ) -> StartLeg {
        if expected_generation.is_some_and(|generation| self.gate.generation() != generation) {
            return StartLeg::Superseded;
        }
        if let Err(error) = gateway_start_preflight(&config) {
            return StartLeg::Finished(Err(error), None);
        }
        let (mut receiver, claim) =
            match self.guarded_start_completion(&config, expected_generation) {
                Ok(completion) => completion,
                Err(leg) => return *leg,
            };
        if let Some(claim) = claim {
            let leg = self
                .start_guarded_with_attribution(
                    config,
                    expected_generation,
                    Some(&claim),
                    attribution,
                )
                .await;
            claim.finish_dispatch();
            self.prune_normal_producers();
            claim.completion.send_replace(match &leg {
                StartLeg::Finished(result, generation) => {
                    super::prerequisite::NormalStartCompletion::Finished(
                        result.clone(),
                        *generation,
                    )
                }
                StartLeg::Superseded => super::prerequisite::NormalStartCompletion::Superseded,
            });
            return leg;
        }
        loop {
            let state = receiver.borrow_and_update().clone();
            match state {
                super::prerequisite::NormalStartCompletion::Finished(result, generation) => {
                    return StartLeg::Finished(result, generation)
                }
                super::prerequisite::NormalStartCompletion::Superseded => {
                    return StartLeg::Superseded
                }
                _ => {}
            }
            if receiver.changed().await.is_err() {
                return StartLeg::Finished(
                    Err(StartError::from("normal Start completion lost".to_owned())),
                    None,
                );
            }
        }
    }

    pub(super) async fn start_guarded_with_completion(
        self: &Arc<Self>,
        config: Value,
        expected_generation: Option<u64>,
        completion: Option<&super::prerequisite::NormalStartClaim>,
    ) -> StartLeg {
        self.start_guarded_with_attribution(
            config,
            expected_generation,
            completion,
            LifecycleAttribution::START,
        )
        .await
    }

    async fn start_guarded_with_attribution(
        self: &Arc<Self>,
        config: Value,
        expected_generation: Option<u64>,
        completion: Option<&super::prerequisite::NormalStartClaim>,
        attribution: LifecycleAttribution,
    ) -> StartLeg {
        if expected_generation.is_some_and(|generation| self.gate.generation() != generation) {
            return StartLeg::Superseded;
        }
        if let Err(error) = gateway_start_preflight(&config) {
            return StartLeg::Finished(Err(error), None);
        }
        #[cfg(target_os = "android")]
        if self
            .desktop_shutdown
            .lock()
            .map_or(true, |closing| *closing)
        {
            return StartLeg::Finished(
                Err(StartError::from("proxy is shutting down".to_owned())),
                None,
            );
        }
        if !cfg!(target_os = "android") {
            match self.desktop_shutdown.lock() {
                Ok(closing) if *closing || self.system_proxy.session_query_active() => {
                    return StartLeg::Finished(
                        Err(StartError::from("proxy is shutting down".to_owned())),
                        None,
                    )
                }
                Err(_) => {
                    return StartLeg::Finished(
                        Err(StartError::from(
                            "proxy shutdown admission poisoned".to_owned(),
                        )),
                        None,
                    )
                }
                _ => {}
            }
        }
        // A reaped exact helper birth may start another helper birth in this
        // runtime. The helper route stays until a Stop receipt confirms that
        // birth exited; before that it forbids a direct/no-owner transition.
        // Invalid configs receive their normal later error unless an unretired
        // helper makes the conservative direct admission fail first.
        let via_helper = serde_json::from_value::<UserConfig>(config.clone())
            .ok()
            .is_some_and(|parsed| {
                super::startup::should_start_via_helper(
                    parsed.proxy_mode_type,
                    self.helper.platform(),
                )
            });
        // Reject legacy requests before claiming a generation or sweeping old
        // processes. Claiming first would retire the live core's crash monitor
        // even though this request is not allowed to start a replacement.
        let _legacy_lease = match self.lease_legacy_start() {
            Ok(lease) => lease,
            Err(error) => return StartLeg::Finished(Err(error), None),
        };
        // A deferred DNS watcher that observes this Start claim must already
        // be able to wait for the attempt, including its early returns.
        #[cfg(target_os = "macos")]
        let _network_settle = self.network_settle.begin("proxy-start");
        // The current producer token, direct admission, generation claim and Starting
        // publication are one synchronous section. A later pending producer wins before
        // any spawn, while a Stop that claimed first cannot be undone by queued dispatch.
        let (explicit_generation, requested_generation) = {
            let _normal_claim_guard = {
                let guard = match self.normal_start.lock() {
                    Ok(guard) => guard,
                    Err(_) => {
                        return StartLeg::Finished(
                            Err(StartError::from(
                                "normal Start completion poisoned".to_owned(),
                            )),
                            None,
                        )
                    }
                };
                if completion.is_some_and(|claim| {
                    !claim.owns(guard.as_ref()) || self.gate.generation() != claim.expected
                }) {
                    return StartLeg::Superseded;
                }
                guard
            };
            // Explicit starts take ownership before their first await. This preserves the order of
            // two start requests (the later one wins), and lets a later stop supersede an earlier
            // start while it waits for the TS gate. Keep abort reset and claim under the same short
            // crash lock used by the explicit stop entry; no mutex is held across await.
            let explicit_generation = if expected_generation.is_none() {
                if cfg!(target_os = "android") {
                    match self.claim_android_global_start_generation_expected(
                        completion.map(|claim| claim.expected),
                    ) {
                        Ok(Some(generation)) => Some(generation),
                        Ok(None) => return StartLeg::Superseded,
                        Err(error) => return StartLeg::Finished(Err(error), None),
                    }
                } else {
                    let mut crash = self.crash_lock();
                    let closing = match self.desktop_shutdown.lock() {
                        Ok(closing) => closing,
                        Err(_) => {
                            return StartLeg::Finished(
                                Err(StartError::from(
                                    "proxy shutdown admission poisoned".to_owned(),
                                )),
                                None,
                            )
                        }
                    };
                    if *closing || self.system_proxy.session_query_active() {
                        return StartLeg::Finished(
                            Err(StartError::from("proxy is shutting down".to_owned())),
                            None,
                        );
                    }
                    // Keep crash→admission→Child lock order (also used by recovery). The Child
                    // guard spans admission and publication: an older start either
                    // installs first and we reject, or sees our new generation before
                    // it can install. No await occurs while either lock is held.
                    let direct_slot = match self.child.lock() {
                        Ok(slot) => slot,
                        Err(error) => {
                            return StartLeg::Finished(
                                Err(StartError::direct_slot_poisoned(error)),
                                None,
                            );
                        }
                    };
                    if !direct_slot.is_empty()
                        || direct_slot.has_helper_start()
                        || (self.core_via_helper.load(Ordering::SeqCst) && !via_helper)
                    {
                        return StartLeg::Finished(Err(StartError::direct_slot_occupied()), None);
                    }
                    let claim_generation = || {
                        self.claim_generation(
                            completion.map(|claim| claim.expected),
                            LifecycleKind::Start,
                        )
                    };
                    let generation = match completion {
                        Some(claim) => claim.while_active(claim_generation).flatten(),
                        None => claim_generation(),
                    };
                    let Some(generation) = generation else {
                        return StartLeg::Superseded;
                    };
                    crash.reset_user_aborted();
                    drop(direct_slot);
                    Some(generation)
                }
            } else {
                let admission = if via_helper {
                    self.admit_helper_slot()
                } else {
                    self.admit_direct_slot()
                };
                if let Err(error) = admission {
                    return StartLeg::Finished(Err(error), None);
                }
                None
            };
            let requested_generation = expected_generation.or(explicit_generation).unwrap();
            if let Some(claim) = completion {
                claim.admitted(requested_generation);
                claim.completion.send_replace(
                    super::prerequisite::NormalStartCompletion::Starting(requested_generation),
                );
            }
            (explicit_generation, requested_generation)
        };
        let t_start_request = std::time::Instant::now();
        // TUN 起核时，selector 校正先接棒，再归还本 guard；后台任务须等出口校正完。
        let coex_attempt =
            super::coex_observer::StartAttempt::new(Arc::clone(&self.coex), requested_generation);
        #[cfg(not(target_os = "macos"))]
        let _network_settle = self.network_settle.begin("proxy-start");
        // 起核在飞标记（`ProxyStatus::starting` 的源）：**置于所有早退腿之前**，覆盖整条起核腿——
        // stale 清扫本身就能停数秒（真机事故里正是它撞上杀不动的 root 孤儿），那段时间用户看到的是
        // 「转圈但 running:false」，托盘若据 running 决策就会在此叠第二次 start。Guard 的 Drop 保证
        // 下面 `?` 早退（清扫 → ROOT_ORPHAN_BLOCKED）也归还计数。
        let inflight = InflightGuard::begin(
            &self.start_inflight,
            self.error_emitter.get().map(Arc::as_ref),
        );
        // Freeze transient-login ownership before stale-process scanning. Without this gate a
        // transient child could be spawned before its PID is registered while the sweep scans it,
        // then be mistaken for an orphan at the exclusion check.
        // The gate remains held through final-config reservation and primary spawn; the supervisor
        // close path does not reacquire it.
        let _tailscale_gate = self.mesh.tailscale_state_gate().await;
        // A guarded restart may have waited here while a newer stop/start took ownership. Do not
        // run even the stale sweep for that obsolete request; claim_generation checks again after
        // the sweep because stop can still supersede us during its awaits.
        if self.gate.generation() != requested_generation {
            return StartLeg::Superseded;
        }
        if let Err(error) = self
            .normal_start
            .lock()
            .map_err(|_| "Main admission poisoned".to_owned())
        {
            return StartLeg::Finished(Err(StartError::from(error)), None);
        }
        // Another start can install a Child while this request awaits the TS
        // gate. Recheck custody before stale sweeping, deferred deletion, or
        // start_inner's config preflight. The gate stays held through spawn.
        let admission = if via_helper {
            self.admit_helper_slot()
        } else {
            self.admit_direct_slot()
        };
        if let Err(error) = admission {
            return StartLeg::Finished(Err(error), None);
        }
        // **每次** start 都清扫孤儿核（对齐 上游 :700），只杀「本 app 二进制起的」核——见
        // `cleanup_stale_cores`。孤儿不只来自上个会话崩溃，也来自本会话中途失败的起核尝试，
        // 故不能只清一次（见 `stale_sweep_disabled` 字段文档：那个门闩正是本次事故的放大器）。
        // 清不掉的 root 孤儿会独占 cache.db 致任何模式都起不来 → 阻断起核并落 ROOT_ORPHAN_BLOCKED，
        // 不放行到 start_inner 去撞一串无从归因的 `initialize cache-file: timeout`（T3）。
        // On Android, opening the App never authorizes a global Stop or deletion
        // of files still used by a system VPN. Native Start arbitrates the race.
        let passive_android =
            cfg!(target_os = "android") && completion.is_some_and(|claim| claim.startup);
        let t_stale_sweep = std::time::Instant::now();
        let mut skip_deferred_cleanup = false;
        #[cfg(target_os = "ios")]
        if let Some(claim) = completion.filter(|claim| claim.ios_legacy_recovery) {
            let preparation = self
                .prepare_ios_legacy_recovery(&_tailscale_gate, requested_generation)
                .await;
            if self.gate.generation() != requested_generation {
                return StartLeg::Superseded;
            }
            match preparation {
                Ok(Some(digest)) => {
                    if let Err(error) = claim.retain_legacy_recovery_digest(digest) {
                        return StartLeg::Finished(Err(error), None);
                    }
                    skip_deferred_cleanup = true;
                }
                Ok(None) => {}
                Err(error) => return StartLeg::Finished(Err(error), None),
            }
        }
        if !skip_deferred_cleanup
            && !passive_android
            && !self.stale_sweep_disabled.load(Ordering::SeqCst)
        {
            match self.cleanup_stale_cores(&_tailscale_gate).await {
                Ok(skip) => skip_deferred_cleanup = skip,
                Err(error) => {
                    log::info!(
                        "代理启动请求耗时：孤儿核清扫失败于{}ms，端到端={}ms",
                        t_stale_sweep.elapsed().as_millis(),
                        t_start_request.elapsed().as_millis()
                    );
                    return StartLeg::Finished(Err(error), None);
                }
            }
        }
        let stale_sweep_ms = t_stale_sweep.elapsed().as_millis();
        log::info!("代理启动请求耗时：孤儿核清扫={stale_sweep_ms}ms");
        // 保存阶段只落期望配置与删除意图；真正的文件/state/远端注销必须等旧核已经不存在。
        // 冷启动与 restart 的 start 腿都在这里汇流。重复 start 若仍有运行核则跳过，绝不碰活会话资产。
        // 清扫可能 await 很久；重启腿必须在这之后同锁比较并认领世代，不能凭清扫前的一次裸检查。
        // Restart claims the stop generation only after cleanup, with an atomic recheck. An
        // explicit start already claimed at entry; both paths reject any intervening owner.
        let my_gen = if let Some(generation) = explicit_generation {
            if self.gate.generation() != generation {
                return StartLeg::Superseded;
            }
            generation
        } else {
            let _normal_claim_guard = {
                let guard = match self.normal_start.lock() {
                    Ok(guard) => guard,
                    Err(_) => {
                        return StartLeg::Finished(
                            Err(StartError::from(
                                "normal Start completion poisoned".to_owned(),
                            )),
                            None,
                        )
                    }
                };
                if completion.is_some_and(|claim| !claim.owns(guard.as_ref())) {
                    return StartLeg::Superseded;
                }
                guard
            };
            let _crash = self.crash_lock();
            let closing = match self.desktop_shutdown.lock() {
                Ok(closing) => closing,
                Err(_) => {
                    return StartLeg::Finished(
                        Err(StartError::from(
                            "proxy shutdown admission poisoned".to_owned(),
                        )),
                        None,
                    )
                }
            };
            if *closing || self.system_proxy.session_query_active() {
                return StartLeg::Finished(
                    Err(StartError::from("proxy is shutting down".to_owned())),
                    None,
                );
            }
            let Some(generation) =
                self.claim_generation(Some(requested_generation), LifecycleKind::Start)
            else {
                return StartLeg::Superseded;
            };
            if let Some(claim) = completion {
                claim.admitted(generation);
                claim.completion.send_replace(
                    super::prerequisite::NormalStartCompletion::Starting(generation),
                );
            }
            generation
        };
        coex_attempt.generation.set(my_gen);
        // Android keeps the cleanup journal for a confirmed Stop or Apply.
        // A passive start can race a system VPN still using the old sources.
        if !skip_deferred_cleanup
            && !cfg!(target_os = "android")
            && !attribution.restore_applied
            && !self.core_running()
        {
            self.process_deferred_config_deletions_under_gate(&_tailscale_gate);
        }
        self.gate.begin();
        let t_start_inner = std::time::Instant::now();
        let mut android_preparation = None;
        let r = Box::pin(self.start_inner(
            config,
            my_gen,
            &_tailscale_gate,
            passive_android,
            &mut android_preparation,
            attribution.restore_applied,
        ))
        .await;
        if let Some(preparation) = android_preparation {
            preparation.release().await;
        }
        let start_inner_ms = t_start_inner.elapsed().as_millis();
        let t_terminal_settle = std::time::Instant::now();
        // end 恒执行（成功/失败/让位三路），否则 depth 永不归零 → 后续 apply 全被误判 deferred。
        self.finish_lifecycle(LifecycleKind::Start);
        // 维度7 #8：本想启动/重启却失败 → 清「仍指向我们死端口的系统代理」，防旧会话残留全网断。
        // 挂在 public `start` 包装（**而非 command 层**）→ 覆盖全部入口（IPC/托盘/自动连接）+ restart 的
        // start 腿（`restart` 内部直调 `self.start`）——后者正是本不变式的主场景（重启失败→死端口→全网断）。
        // 挂 command 层会漏掉 restart 腿 = §K7「门开在别处却当全域门」。
        // Admission can fail after async preflight while an older core still
        // owns these surfaces. Preserve that session; without a live core,
        // ordinary failure cleanup still restores owned system-proxy state.
        if !(r.as_ref().is_err_and(|error| error.admission_denied) && self.core_running()) {
            self.maybe_clear_system_proxy_on_start_failure(&r, my_gen)
                .await;
        }
        // **成功生命周期的唯一广播点**：必须等 `start_inner` 的整条接管事务（含 Windows 系统代理写入）
        // 返回，再先归还 `starting` 在飞计数，最后才告诉 UI ready。这样事件订阅方回拉到的是
        // `running:true + starting:false` 的完整终态，不会在旧 TUN 核 / 注册表写入中的半成品上探活。
        //
        // `start_inner` 的让位腿也会 `Ok(self.status())`，甚至可能读到接管方的 running 核；故成功不能只看
        // `r.is_ok()`，还要本世代仍当权。世代已变就由接管方自己的 ready/failed 收口，本腿保持沉默。
        drop(inflight);
        if r.as_ref().is_ok_and(|status| status.running) {
            self.publish_committed_ready_main(my_gen, |publication| {
                // 与 stopped 腿同一配对纪律：差集与生命周期描述同一次终态跃迁，必须相邻发布。
                self.push_pending_changes_under_publication(publication);
                self.push_lifecycle(&ProxyLifecycleEvent::ready().attributed(attribution, my_gen));
                self.coex_committed_ready(my_gen);
            });
        }
        // Explicit Start failures converge here. Restart delegates failure publication to
        // restart_with_apply, which also owns dispatch/admission/teardown errors and the Apply ID.
        //
        // **它补的是 `event:proxyError` 盖不住的那一类**：`set_error` 头注明列「config 生成 / 写盘 /
        // spawn 失败」不经它，理由是「有 command 在 await，调用方已拿到真错」—— 而**去抖重启这条路
        // 上没有任何人在 await**（`schedule_restart` 的回调只 `log::error!`）。那一类失败此前对 UI
        // 是全静默的：条停在「应用中…」直到 12s 兜底轮询。
        //
        // **不加世代守卫**：系统代理清理是破坏性动作，误做会伤到接管方；
        // 发一条事件不破坏任何东西，而接管方随后自己的 ready/failed
        // 会后发覆盖。漏发才是更坏的失效（条永远停在转圈），故取「宁可多发一条可被覆盖的」。
        if let Err(e) = &r {
            self.coex.fail_start(my_gen);
            if attribution.kind != "restart" {
                self.push_lifecycle(
                    &ProxyLifecycleEvent::failed(e).attributed(attribution, my_gen),
                );
            }
        }
        let terminal_settle_ms = t_terminal_settle.elapsed().as_millis();
        log::info!(
            "代理启动请求耗时：端到端={}ms（孤儿核清扫={stale_sweep_ms}ms \
             起核事务={start_inner_ms}ms 终态收口={terminal_settle_ms}ms，结果={}）",
            t_start_request.elapsed().as_millis(),
            if r.is_ok() { "ok" } else { "error" }
        );
        StartLeg::Finished(r.map(Box::new), Some(my_gen))
    }

    /// 停止 sing-box（上游 `proxy:stop`）——**主动停止终态**：停核 ＋ 清系统代理（维度7 #8 对称面）。
    ///
    /// = 系统代理收口 ＋ [`stop_inner`](Self::stop_inner)（停核 + 清状态/快照）。
    ///
    /// **为什么主动停止必须清系统代理**：系统代理若由我们设置且仍指向刚被杀的本地端口，停核后它就指向
    /// 一个死端口 → 用户全网断连、需手动改回。这是 start 失败腿
    /// （[`maybe_clear_system_proxy_on_start_failure`](Self::maybe_clear_system_proxy_on_start_failure)）的
    /// **对称面**：那条守「起核失败别留死端口」，这条守「主动停核别留死端口」。
    ///
    /// **guard 复用同一 marker 门控**：`clear_system_proxy` → `ensure_cleared` 门控 1「无 marker 即 no-op」
    /// —— 系统代理非我方设置（或已清）绝不动手，不误清用户自配的第三方代理。清理失败只记日志、不 panic、
    /// 不阻断停止（`stop` 恒返回 `Ok`）。
    ///
    /// **只挂主动停止腿，不把清理塞进 restart 共用的 stop 腿**：`restart` = stop→start 是瞬态停核；
    /// `SystemProxy → SystemProxy` 清了会在重建前留下「无系统代理」窗口（对齐上游
    /// `ensureSystemProxyCleared` 首行 `if (this.stopping) return`）。但 `SystemProxy → Tun/Manual` 必须清旧
    /// 代理，故 [`restart_inner`](Self::restart_inner) 在 stop 腿完成后按新旧模式选择性调用本收口点。
    /// restart 若在 start 腿失败留下死端口，仍由上面的 start 失败腿收口。故 [`restart`](Self::restart)
    /// 调 [`stop_inner`](Self::stop_inner) 而非本方法。
    /// **换代即让位**：`stop_inner` 返 `None` 表示本腿在停核期间已被更新的 start/stop 接管
    /// （见该方法的换代守卫）。此时系统代理**属接管方**——清它就是把新会话刚设好的代理抹掉、
    /// 用户全网走直连。故这条收口也一并让位，由接管方自己的终态负责。
    pub async fn stop(self: &Arc<Self>) -> Result<(), String> {
        self.stop_with_confirmation(false).await
    }

    /// An owned action may stop only the run captured before its confirmation.
    /// Serialize with selector changes and acquire state custody before atomically
    /// comparing D/intent/main generation and claiming Stop. Retain custody through cleanup.
    pub async fn stop_expected(
        self: &Arc<Self>,
        expected: ExpectedCoreStopRequest,
    ) -> Result<ExpectedCoreStopResult, String> {
        self.stop_expected_inner(expected, false)
            .await
            .map(|boundary| boundary.outcome())
    }

    /// Internal Linux maintenance synchronizes the real initial App generation
    /// through the same selector/state/claim boundary. Generation zero is never
    /// a wire token, old-helper ownership proof or global release receipt. The
    /// caller's fixed native dispatcher must separately prove its journal,
    /// responsible-user baseline and actual service/network closure.
    #[cfg(any(desktop, test))]
    pub(crate) async fn stop_expected_for_linux_helper_maintenance(
        self: &Arc<Self>,
        expected: ExpectedCoreStopRequest,
    ) -> Result<ExpectedStopBoundary<'_>, String> {
        #[cfg(target_os = "linux")]
        {
            let allow_initial_local = expected.expected_main_generation == 0;
            self.stop_expected_inner(expected, allow_initial_local)
                .await
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = expected;
            Err("initial helper maintenance synchronization requires Linux".into())
        }
    }

    async fn stop_expected_inner(
        self: &Arc<Self>,
        expected: ExpectedCoreStopRequest,
        allow_initial_local: bool,
    ) -> Result<ExpectedStopBoundary<'_>, String> {
        if (expected.expected_main_generation == 0 && !allow_initial_local)
            || expected.expected_main_generation > 9_007_199_254_740_991
            || expected.expected_selection_intent_generation > 9_007_199_254_740_991
        {
            return Err("invalid expected stop context".into());
        }
        // Same serialization as selector PUT/commit. New selection writers may
        // publish D while we wait; they cannot apply a new R selection while this
        // operation owns switch_serial. Claim only after the state gate is held.
        let _switch = self.switch_serial.lock().await;
        let state_gate = self.mesh.tailscale_state_gate().await;
        let Some(claim) = self.claim_owned_stop_memory(&expected)? else {
            return Ok(ExpectedStopBoundary {
                result: ExpectedCoreStopResult::Changed,
                _switch,
                _state_gate: state_gate,
            });
        };
        let generation = claim.generation;
        self.publish_owned_stop_claim(claim);
        if self.gate.generation() != generation {
            return Ok(ExpectedStopBoundary {
                result: ExpectedCoreStopResult::Changed,
                _switch,
                _state_gate: state_gate,
            });
        }
        #[cfg(target_os = "ios")]
        polaris_ios_services::revoke_pending_start_through(
            expected.expected_main_generation,
            generation,
        )
        .await?;
        if self.gate.generation() != generation {
            return Ok(ExpectedStopBoundary {
                result: ExpectedCoreStopResult::Changed,
                _switch,
                _state_gate: state_gate,
            });
        }
        if self.stop_inner_under_gate(generation, &state_gate).await? != Some(generation) {
            return Ok(ExpectedStopBoundary {
                result: ExpectedCoreStopResult::Changed,
                _switch,
                _state_gate: state_gate,
            });
        }
        if self.gate.generation() != generation {
            return Ok(ExpectedStopBoundary {
                result: ExpectedCoreStopResult::Changed,
                _switch,
                _state_gate: state_gate,
            });
        }
        self.restore_system_takeover_confirmed().await?;
        let still_selected = self
            .config
            .try_with_saved_commit(|current| {
                self.selector_reconcile.with_intent_claim(|intent| {
                    intent == expected.expected_selection_intent_generation
                        && current.get("selectedServerId").and_then(Value::as_str)
                            == expected.expected_selected_server_id.as_deref()
                        && self.gate.generation() == generation
                })
            })
            .map_err(|error| error.to_string())?;
        if !still_selected {
            return Ok(ExpectedStopBoundary {
                result: ExpectedCoreStopResult::Changed,
                _switch,
                _state_gate: state_gate,
            });
        }
        self.process_deferred_config_deletions_under_gate(&state_gate);
        Ok(ExpectedStopBoundary {
            result: ExpectedCoreStopResult::Stopped {
                expected_main_generation: expected.expected_main_generation,
                stop_main_generation: generation,
            },
            _switch,
            _state_gate: state_gate,
        })
    }

    /// Caller owns switch_serial and the TS state gate. The writer callback only
    /// compares/commits memory; even the coex invalidation is prepared without a sink.
    pub(super) fn claim_owned_stop_memory(
        &self,
        expected: &ExpectedCoreStopRequest,
    ) -> Result<Option<OwnedStopClaim>, String> {
        self.config
            .try_with_saved_commit(|current| {
                self.selector_reconcile.with_intent_claim(|intent| {
                    if intent != expected.expected_selection_intent_generation
                        || current.get("selectedServerId").and_then(Value::as_str)
                            != expected.expected_selected_server_id.as_deref()
                    {
                        return None;
                    }
                    // writer/cache -> intent -> crash -> gate publication/generation.
                    // The raw gate claim and observer preparation have no external sink.
                    let mut crash = self.crash_lock();
                    let generation = self.gate.claim_generation(
                        Some(expected.expected_main_generation),
                        LifecycleKind::Stop,
                    )?;
                    let coex = self.coex.prepare_claim(generation, false);
                    crash.mark_user_aborted();
                    Some(OwnedStopClaim { generation, coex })
                })
            })
            .map_err(|error| error.to_string())
    }

    /// No saved-writer/cache/intent/crash guard survives into this method.
    /// Generation publication excludes a newer lifecycle owner while the sink runs;
    /// the observer token additionally rejects a newer same-generation invalidation.
    pub(super) fn publish_owned_stop_claim(&self, claim: OwnedStopClaim) -> bool {
        self.gen_changed.notify_waiters();
        let _publication = self.gate.lock_generation_publication();
        if self.gate.generation() != claim.generation {
            return false;
        }
        claim
            .coex
            .is_some_and(|publication| self.coex.publish_claim(publication))
    }

    /// Warm, nonblocking writer/cache -> selector-intent snapshot. Refuse while a
    /// real configuration writer is active or cache is unavailable: cache.read alone
    /// can pair old D with the intent already registered by an unpublished writer.
    /// The fence callback only reads memory; platform observations run after it.
    pub(crate) fn status_with_owned_stop_context(
        &self,
    ) -> Result<ProxyStatus, ProxyStatusReadError> {
        let mut status = self
            .config
            .try_with_saved_commit_classified(|config| {
                self.selector_reconcile.with_intent_claim(|intent| {
                    // Same config -> intent -> publication order as owned Stop.
                    // The native groups and main generation are captured together;
                    // no awaited read or event callback runs under these guards.
                    let _publication = self.gate.lock_generation_publication();
                    let generation = self.gate.generation();
                    let mut status = self
                        .status
                        .read()
                        .map_err(|_| ProxyStatusReadError::StatusUnavailable)?
                        .clone();
                    self.project_status_memory(&mut status, generation);
                    status.lifecycle_busy = self.core_lifecycle_busy();
                    status.owned_stop_context = Some(OwnedStopContext {
                        selected_server_id: config
                            .get("selectedServerId")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        selection_intent_generation: intent,
                    });
                    Ok::<_, ProxyStatusReadError>(status)
                })
            })
            .map_err(ProxyStatusReadError::Saved)??;
        self.project_status_platform(&mut status);
        Ok(status)
    }

    #[cfg(any(windows, test))]
    pub(crate) async fn stop_for_session_cancel(self: &Arc<Self>) -> Result<(), String> {
        self.stop_with_confirmation(true).await
    }

    async fn stop_with_confirmation(self: &Arc<Self>, require_commit: bool) -> Result<(), String> {
        // Stop claims before its first await, paired with explicit start's claim/reset under
        // the same short lock. A newer start can then supersede this stop without its late
        // teardown touching the new session. Pass the owned token through: no second bump.
        let generation = {
            let mut crash = self.crash_lock();
            let generation = self
                .claim_generation(None, LifecycleKind::Stop)
                .expect("unconditional stop claim");
            crash.mark_user_aborted();
            generation
        };
        // Revoke the captured previous Start before waiting for its TS gate. Never discover
        // a current replacement request after an await; late Stop must not revoke a successor.
        #[cfg(target_os = "ios")]
        let pending_revoke = polaris_ios_services::revoke_pending_start_through(
            generation.wrapping_sub(1),
            generation,
        )
        .await;
        // 维度7 #8 对称收口（见方法文档）：先撤系统代理再停核，系统代理不再指向正在关闭的端口。
        // 世代已在入口认领，换代即让位；marker 门控幂等，失败只记日志不阻断停止。
        self.clear_system_proxy_if_current(generation).await;
        let committed = self
            .stop_inner(StopClaim::AlreadyClaimed(generation))
            .await?;
        if require_commit && committed != Some(generation) {
            return Err("session-cancel proxy stop was superseded; completion unconfirmed".into());
        }
        if committed.is_some() {
            // Stop 完成后旧核已不存在，已保存删除的保护对象随之消失：此刻就是与 Apply/冷启动同级的
            // 安全提交点。只消费后端 journal，**绝不**触碰渲染端尚未保存的 staged 条目。
            self.process_deferred_config_deletions().await;
        }
        #[cfg(target_os = "ios")]
        pending_revoke?;
        Ok(())
    }

    /// The account action uses the original Stop dispatcher but must observe
    /// an actual commit. Ordinary Stop's superseded Ok(None) is insufficient.
    #[cfg(any(target_os = "ios", target_os = "android"))]
    pub(crate) async fn stop_for_tailscale_action(
        self: &Arc<Self>,
        expected: u64,
        attempt: &crate::runtime::tailscale_login_core::Attempt,
    ) -> Result<u64, String> {
        let generation = {
            let mut crash = self.crash_lock();
            let generation = attempt
                .while_active(|| self.claim_generation(Some(expected), LifecycleKind::Stop))
                .flatten()
                .ok_or("mainCoreChanged")?;
            crash.mark_user_aborted();
            generation
        };
        #[cfg(target_os = "ios")]
        polaris_ios_services::revoke_pending_start_through(expected, generation).await?;
        if self
            .stop_inner(StopClaim::AlreadyClaimed(generation))
            .await?
            != Some(generation)
        {
            return Err("mainCoreChanged".into());
        }
        self.process_deferred_config_deletions().await;
        self.clear_system_proxy_if_current(generation).await;
        if self.core_generation() != generation || attempt.cancelled() {
            return Err("mainCoreChanged".into());
        }
        Ok(generation)
    }

    #[cfg(target_os = "ios")]
    pub(super) fn claim_cancelled_normal_start(
        &self,
        claim: &super::prerequisite::NormalStartClaim,
    ) -> Option<(u64, u64)> {
        let current = self.normal_start.lock().ok()?;
        let original = self.core_generation();
        if !claim.owns(current.as_ref()) || !claim.has_generation(original) {
            return None;
        }
        let mut crash = self.crash_lock();
        let stopped = self.claim_generation(Some(original), LifecycleKind::Stop)?;
        crash.mark_user_aborted();
        Some((original, stopped))
    }

    /// Enter the shared stop teardown while the caller still holds the Tailscale state gate.
    /// Its generation was claimed before entry; this leg neither reclaims nor reacquires.
    pub(super) async fn stop_inner_under_gate<'a>(
        self: &Arc<Self>,
        preclaimed_generation: u64,
        state_guard: &'a MutexGuard<'a, ()>,
    ) -> Result<Option<u64>, String> {
        self.stop_inner(StopClaim::AlreadyClaimedUnderGate(
            preclaimed_generation,
            state_guard,
        ))
        .await
    }

    /// 停核主体（**不含系统代理收口**）：世代 +1 → kill → 清状态/快照 → `end(Stop)` 丢弃 pending。
    ///
    /// 1. 世代 +1（接管在飞的 start：其就绪门即刻让位）
    /// 2. kill 进程（core-supervisor `ProcessKiller`：SIGTERM → 宽限 → SIGKILL）
    /// 3. 清状态 + 快照；`end(Stop)` 丢弃全部 pending（停止优先）
    ///
    /// **[`restart`](Self::restart) 复用本腿**；本腿自身不碰系统代理。restart 会在它返回 `Some(generation)` 后按
    /// 新旧模式选择性收口（同为 systemProxy 则保留，离开 systemProxy 才清），见
    /// [`restart_inner`](Self::restart_inner)。
    ///
    /// # 返回值
    ///
    /// - `Ok(Some(generation))` = 本腿跑完拆除且仍当权；token 可供重启起核腿条件认领。
    /// - `Ok(None)` = 入场前或中途已被更新的 start/stop 接管，余下步骤整段让位。
    /// - `Err` = helper 停核没有得到确定回执；保留运行态与 pid，禁止广播假的 stopped、禁止重启叠核。
    ///
    /// # 换代守卫：超预算残 stop 的**晚落地换代毒性**
    ///
    /// 本腿的每一个 await 都可能挂到分钟级：`kill_core` 的 SIGTERM→5s 宽限→SIGKILL / 经 helper 停核的
    /// 阻塞 IPC（`spawn_blocking` 可被饥饿）、`restore_system_dns_best_effort` 的两次系统 exec
    /// （macOS 上 `networksetup` 卡死有实证）。而 `commands::helper::helper_uninstall` 的看门狗收停是
    /// **有预算**的（`WATCHDOG_JOIN_BUDGET`）：超预算后命令直接返回，那次 `proxy.stop()` 变成**残任务**
    /// 继续挂着。用户此时完全可能重装 helper 并起一个新核 —— 残 stop 随后醒来，后半段每一步都在改
    /// **当前会话**的共享态：`status = default` 抹掉新核的 running 态、`restore_system_dns` 把
    /// 新核接管的 DNS 还原掉。
    ///
    /// 判据用**本腿自己 bump 出来的世代**（`bump_generation` 返回值）：全仓只有 `start` / `stop` 两个
    /// 入口 bump 世代 ⇒ 「世代变了」⟺「有更新的 start 或 stop 接管了」，两种情况都该让位（接管方是
    /// start ⇒ 不许碰它的态；接管方是 stop ⇒ 该做的它自己会做）。
    ///
    /// 检查点摆在**每个 await 之后**（不多不少）：同步语句之间不存在别的任务插入的可能，唯一能发生
    /// 换代的位置就是 await 让出执行权的那些点。`ts_exit_recover_once_order_is_reapply_reassert_refresh`
    /// 同款范式；本腿的配对扫描见 `stop_teardown_guard`。
    ///
    /// 让位路径**照样 `finish_lifecycle(Stop)`**：`gate.begin()` 与 `end()` 必须配对，漏掉即
    /// `LifecycleGate` depth 永久 >0 ⇒ 此后每一次 switch_mode / 去抖重启都只置 pending 不执行
    /// （`commands::helper::join_watchdog_cooperatively` 文档里记的那条最重后果）。
    pub(super) async fn stop_inner(
        self: &Arc<Self>,
        claim: StopClaim<'_>,
    ) -> Result<Option<u64>, String> {
        self.stop_inner_attributed(claim, LifecycleAttribution::STOP)
            .await
    }

    async fn stop_inner_attributed(
        self: &Arc<Self>,
        claim: StopClaim<'_>,
        attribution: LifecycleAttribution,
    ) -> Result<Option<u64>, String> {
        // Restart claims here; an explicit user stop already claimed at its entry before await.
        let my_gen = match &claim {
            StopClaim::Request(expected) => {
                let Some(generation) = self.claim_generation(*expected, LifecycleKind::Stop) else {
                    return Ok(None);
                };
                generation
            }
            StopClaim::AlreadyClaimed(generation)
            | StopClaim::AlreadyClaimedUnderGate(generation, _) => *generation,
        };
        self.gate.begin();
        let _tailscale_gate = match &claim {
            StopClaim::AlreadyClaimedUnderGate(_, guard) => StopStateGate::Borrowed(guard),
            _ => StopStateGate::Acquired(self.mesh.tailscale_state_gate().await),
        };
        if self.stop_superseded(my_gen, "tailscale_state_gate") {
            self.finish_lifecycle(LifecycleKind::Stop);
            return Ok(None);
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let legacy_mesh_pid = {
            let pid = self.status().pid;
            (pid != 0
                && self.runtime_config_baseline.read().is_ok_and(|baseline| {
                    baseline.as_ref().is_some_and(|baseline| {
                        baseline
                            .generated
                            .endpoints
                            .iter()
                            .flatten()
                            .any(|endpoint| {
                                endpoint.type_field == "tailscale"
                                    && endpoint_requests_system_interface(endpoint)
                            })
                    })
                }))
            .then_some(pid)
        };
        let kill_result = self
            .kill_core_and_release_main(_tailscale_gate.guard())
            .await;
        // 请求在飞期间若已被新 start/stop 接管，结果属于旧腿，不能覆盖接管方终态。
        if self.stop_superseded(my_gen, "kill_core") {
            self.finish_lifecycle(LifecycleKind::Stop);
            return Ok(None);
        }
        if let Err(error) = kill_result {
            // helper 停核结果不明时保留 running/pid/core_via_helper：清成 stopped 会让仍在跑的
            // SYSTEM/root 核失联成孤儿。命令层收到 Err 后也不会广播假的 proxyStopped。
            self.finish_lifecycle(LifecycleKind::Stop);
            return Err(error);
        }
        // An older Core may have owned scoped Tailscale routes. Stop owns the
        // original retirement evidence and retries readback without touching routes.
        #[cfg(any(target_os = "linux", target_os = "macos", test))]
        let mesh_cleanup_confirmed = {
            let mut retirement = self.legacy_mesh_exit_retirement.lock().await;
            if self.stop_superseded(my_gen, "legacy_mesh_exit_retirement") {
                self.finish_lifecycle(LifecycleKind::Stop);
                return Ok(None);
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(pid) = legacy_mesh_pid {
                *retirement = Some(pid);
            }
            let confirmed = match *retirement {
                #[cfg(target_os = "linux")]
                Some(_) => crate::runtime::mesh::verify_linux_exit_route_absent().await,
                #[cfg(target_os = "macos")]
                Some(pid) => crate::runtime::mesh::verify_macos_utun_retired(pid).await,
                _ => true,
            };
            if self.stop_superseded(my_gen, "legacy_mesh_exit_readback") {
                self.finish_lifecycle(LifecycleKind::Stop);
                return Ok(None);
            }
            if confirmed {
                *retirement = None;
            }
            confirmed
        };
        #[cfg(not(any(target_os = "linux", target_os = "macos", test)))]
        let mesh_cleanup_confirmed = true;
        // R2：停核 → 复位 TS 出口无效直判的翻转对账缓存（新会话首帧须能重新触发 none→blocked，
        // 对齐 上游 会话起点 `lastTsExitBlock = null`）。
        self.reset_ts_exit_block_state();
        // A3：停核 → STATUS 流不再 live → 清 TS 状态末帧缓存（陈旧 live 数据不再供 tailscale_get_status）。
        // relay 任务本身由世代守卫（`stop_inner` 已 bump 世代）自行退场；此处只清缓存。
        self.mesh.clear_ts_status();
        // OpenConnect/OpenVPN challengeID 只在本核会话有效；停核必须与 TS 同刻清掉末帧。
        self.mesh.clear_vpn_status();
        // A4：停核 → 复位登录期出口让位内存态 + 撤 UI（若在让位中）。不切 selector（核已停）。
        self.reset_login_fallback_state();

        // 停核 → 停通用网络 watcher。先于还原 DNS：避免 watcher 在
        // 还原窗口里看到链路事件又重灌（幂等无害，但停在前更干净）。
        self.stop_network_watcher();
        // 核停 ⇒ 没有运行核可问：网络场景命中态回到未知（探测任务随会话代退场）。
        self.disarm_network_canary();
        if let Ok(mut state) = self.runtime_binding_state.lock() {
            *state = RuntimeBindingState::default();
        }
        // C7：停核 → 严格确认系统 DNS 还原（无 marker → 惰性；未确认则保留恢复债）。
        // 对齐 上游 `stopSystemDns`（restoreDns）。放在刷缓存之前：先把系统解析器还原，再清缓存里的旧记录。
        let dns_cleanup_confirmed = self.restore_system_dns_checked().await;
        if self.stop_superseded(my_gen, "restore_system_dns") {
            self.finish_lifecycle(LifecycleKind::Stop);
            return Ok(None);
        }
        // The process has definitely retired. Even on a cleanup-debt error,
        // expected Stop/restart/exit must retire its dead system-proxy endpoint.
        // Do not run this on kill failure or after a successor owns the generation.
        if !mesh_cleanup_confirmed || !dns_cleanup_confirmed {
            self.clear_system_proxy_under_gate_if_current(my_gen, _tailscale_gate.guard())
                .await;
            if self.stop_superseded(my_gen, "cleanup_debt_system_proxy") {
                self.finish_lifecycle(LifecycleKind::Stop);
                return Ok(None);
            }
        }
        // C7：停核尾刷 OS DNS 缓存（fire-and-forget，对齐 上游 `flushOsDnsCacheBestEffort('stop')`）。
        self.flush_os_dns_cache_best_effort(None);
        let retired = {
            let _publication = self.gate.lock_generation_publication();
            if self.gate.generation() == my_gen {
                if let Ok(mut status) = self.status.write() {
                    *status = ProxyStatus::default();
                }
                if let Ok(mut startup) = self.startup_snapshot.write() {
                    *startup = None;
                }
                if let Ok(mut selector) = self.switch_snapshot.write() {
                    *selector = None;
                }
                if !attribution.restore_applied {
                    self.restart_deferred.store(false, Ordering::SeqCst);
                }
                true
            } else {
                false
            }
        };
        if !retired {
            self.finish_lifecycle(LifecycleKind::Stop);
            return Ok(None);
        }
        self.spawn_deferred_dns_watcher(my_gen);
        // 核停（出口隧道下线）→ 失效解锁缓存：清缓存 + 广播 `{running:false}`，让渲染端复位 idle（不再 serve
        // 停核前的陈旧解锁快照）。`unlock_get` 的停核短路是自证腿，此处显式失效并广播使 UI 即时复位、不等下次挂载。
        self.invalidate_unlock_cache(false, false);
        // 核停（出口隧道下线）→ 重探出口 IP：代理出口已消失，直连出口是新的真值。无收敛可等（出口是
        // 确定性消失，不是切换）⇒ 零延迟直接探。
        {
            let _publication = self.gate.lock_generation_publication();
            if self.gate.generation() == my_gen {
                self.schedule_exit_ip_refresh(false);
            }
        }
        self.clear_runtime_config_baseline();
        if let Ok(mut ready) = self.ready_main.write() {
            *ready = None;
        }
        // Keep the original iOS Ready identity and scoped Stop receipt in
        // custody. Clearing presentation state cannot certify writer disposal.
        if let Ok(mut route) = self.mesh_route_run.write() {
            *route = None;
        }
        // 分母侧刚被清空 ⇒ 同上刻推一次（与起核就绪腿严格对偶）。停核由命令层发 `proxyStopped`，
        // 前端确有 pull 兜底；但**重启内嵌的这次停核不经命令层**，只靠那条 pull 就是漏的一半。
        // `push_lifecycle(stopped)` 同上必须相邻：核停了就谈不上「正在应用」，条该离开转圈态。
        self.push_pending_changes();
        self.push_lifecycle(&ProxyLifecycleEvent::stopped().attributed(attribution, my_gen));
        // A restart's stop leg may await while a newer Apply queues its own full snapshot.
        // Only the terminal Stop outcome discards pending work; clearing here loses that Apply.
        self.finish_lifecycle(LifecycleKind::Stop);
        match (mesh_cleanup_confirmed, dns_cleanup_confirmed) {
            (true, true) => Ok(Some(my_gen)),
            (false, true) => Err("Core stopped; mesh exit route cleanup remains unconfirmed and retryable".into()),
            (true, false) => Err("Core stopped; system DNS cleanup remains unconfirmed and retryable".into()),
            (false, false) => Err("Core stopped; mesh exit route and system DNS cleanup remain unconfirmed and retryable".into()),
        }
    }

    /// 停核拆除腿的换代让位判据（见 [`stop_inner`](Self::stop_inner) 的换代守卫段）。
    ///
    /// `at` = 刚跨过的那个 await 名，只进日志 —— 真机上「残 stop 在哪一步被换代拦下」是这条腿唯一
    /// 可观测的痕迹（没有它，表现只是「什么都没发生」）。
    pub(super) fn stop_superseded(&self, my_gen: u64, at: &str) -> bool {
        let cur = self.gate.generation();
        if cur == my_gen {
            return false;
        }
        log::warn!(
            "停核腿在 {at} 之后发现已被接管（世代 {my_gen}→{cur}）→ 余下拆除整段让位：\
             此刻的 running 态 / 系统 DNS 都属**新会话**，动它们等于让新核静默失效"
        );
        true
    }

    /// 重启（上游 `proxy:restart`，:1499-1508）。**外层 begin/finish 包住内嵌 stop+start，全程 depth≥1**。
    ///
    /// 上游 `restart` = `beginLifecycleOp()` / try{ stop; start } / finally `endLifecycleOp('restart')`。
    /// 内嵌 [`stop_inner`](Self::stop_inner)/[`start`](Self::start) 各自 begin/end 把 depth 抬到 2 再落回 1
    /// （:1519-1521 重入语义）——**封死「stop→start 空窗内 depth 归 0」**，否则去抖 timer / 并发 `switch_mode`
    /// 会钻进空窗并发起第二条重启，且内层 `stop_inner` 的 [`finish_lifecycle`](Self::finish_lifecycle)`(Stop)`
    /// 在 depth 0 命中 `Stopped` 终态分支 → **静默丢弃**窗口内暂存的 switch/force-restart（本不变式的 drifted 缺陷）。
    ///
    /// 用 `stop_inner` 而非 [`stop`](Self::stop)：重启是瞬态停核，`SystemProxy → SystemProxy` 紧接着会在
    /// 同一 mixed port 重建，主动清会制造「无系统代理」窗口。跨模式 `SystemProxy → Tun/Manual` 则必须在
    /// 停核腿仍当权时清掉旧 marker/OS 代理，否则新模式不会再走 enable 腿、残留会永久存在。该分流由
    /// [`should_clear_system_proxy_between_restart`] 单点判定。restart 若在 start 腿失败留死端口，仍由
    /// `maybe_clear_system_proxy_on_start_failure` 统一收口——见 [`stop`](Self::stop) 文档。
    #[allow(
        dead_code,
        reason = "status-shaped restart remains covered by lifecycle tests"
    )]
    pub async fn restart(self: &Arc<Self>, config: Value) -> Result<ProxyStatus, StartError> {
        self.restart_guarded(config, None).await
    }

    #[allow(
        dead_code,
        reason = "status-shaped guarded restart remains covered by lifecycle tests"
    )]
    pub(super) async fn restart_guarded(
        self: &Arc<Self>,
        config: Value,
        expected_generation: Option<u64>,
    ) -> Result<ProxyStatus, StartError> {
        match self
            .restart_guarded_outcome(config, expected_generation)
            .await
        {
            RestartLeg::Finished(result, _) => result.map(|status| *status),
            RestartLeg::Superseded => Ok(self.status()),
        }
    }

    /// Preserve a superseded receipt for crash recovery. Ordinary restart
    /// keeps its historical status-shaped response through `restart_guarded`.
    pub(super) async fn restart_guarded_outcome(
        self: &Arc<Self>,
        config: Value,
        expected_generation: Option<u64>,
    ) -> RestartLeg {
        if expected_generation.is_some_and(|generation| self.gate.generation() != generation) {
            return RestartLeg::Superseded;
        }
        if let Err(error) = gateway_start_preflight(&config) {
            return RestartLeg::Finished(Err(error), None);
        }
        if !cfg!(target_os = "android") {
            match self.desktop_shutdown.lock() {
                Ok(closing) if *closing || self.system_proxy.session_query_active() => {
                    return RestartLeg::Finished(
                        Err(StartError::from("proxy is shutting down".to_owned())),
                        None,
                    )
                }
                Err(_) => {
                    return RestartLeg::Finished(
                        Err(StartError::from(
                            "proxy shutdown admission poisoned".to_owned(),
                        )),
                        None,
                    )
                }
                _ => {}
            }
        }
        if expected_generation.is_some_and(|expected| self.gate.generation() != expected) {
            return RestartLeg::Superseded;
        }
        let legacy_lease = match self.lease_legacy_start() {
            Ok(lease) => lease,
            Err(error) => {
                // A newer Start may claim while the persistent admission read
                // runs. Its marker failure is not an old recovery failure.
                if expected_generation.is_some_and(|expected| self.gate.generation() != expected) {
                    return RestartLeg::Superseded;
                }
                return RestartLeg::Finished(Err(error), None);
            }
        };
        self.gate.begin(); // restart 外层 begin（上游 beginLifecycleOp，:1500）→ depth≥1 不变式起点。
        let result = self
            .restart_with_claim(config, StopClaim::Request(expected_generation))
            .await;
        drop(legacy_lease);
        result
    }

    /// The debounced timer already claimed both the stop generation and outer lifecycle depth
    /// under the gate lock. Do not claim a second generation or begin a second outer scope.
    async fn restart_claimed(
        self: &Arc<Self>,
        config: Value,
        claimed_generation: u64,
        legacy_lease: Option<LegacyStartLease>,
        apply_id: Option<u64>,
    ) -> Result<ProxyStatus, StartError> {
        let result = match self
            .restart_with_attribution(
                config,
                StopClaim::AlreadyClaimed(claimed_generation),
                LifecycleAttribution::debounced_restart(apply_id),
            )
            .await
        {
            RestartLeg::Finished(result, _) => result.map(|status| *status),
            RestartLeg::Superseded => Ok(self.status()),
        };
        drop(legacy_lease);
        result
    }

    async fn restart_with_claim(
        self: &Arc<Self>,
        config: Value,
        claim: StopClaim<'_>,
    ) -> RestartLeg {
        self.restart_with_attribution(config, claim, LifecycleAttribution::restart(None))
            .await
    }

    async fn restart_with_attribution(
        self: &Arc<Self>,
        config: Value,
        claim: StopClaim<'_>,
        attribution: LifecycleAttribution,
    ) -> RestartLeg {
        let claimed = match &claim {
            StopClaim::AlreadyClaimed(generation)
            | StopClaim::AlreadyClaimedUnderGate(generation, _) => Some(*generation),
            StopClaim::Request(_) => None,
        };
        let leg = match self.restart_dispatch(claimed) {
            Ok(producer) => {
                let leg = self.restart_inner(config, claim, attribution).await;
                producer.finish_dispatch();
                self.prune_normal_producers();
                leg
            }
            Err(error) => RestartLeg::Finished(Err(error), claimed),
        };
        // The restart owner is the single failure publication point: dispatch,
        // admission, teardown and start errors all converge here exactly once.
        // A superseded generation is not this operation's failure.
        let leg = match leg {
            RestartLeg::Finished(_, Some(generation)) if self.gate.generation() != generation => {
                RestartLeg::Superseded
            }
            RestartLeg::Finished(Err(error), Some(generation)) => {
                if self.publish_owned_restart_failure(&error, attribution, generation) {
                    RestartLeg::Finished(Err(error), Some(generation))
                } else {
                    RestartLeg::Superseded
                }
            }
            leg => leg,
        };
        // finish 恒执行。最新 owner 若为 Stop，旧 restart 归零时须按停止终态丢弃 pending；
        // 若为新显式 Start，则保留其 pending 排空。判定与 end 在 gate 同一把锁内。
        match leg {
            RestartLeg::Finished(result, Some(generation)) => {
                self.apply_lifecycle_end(
                    self.gate.end_restart_after(Some(generation)),
                    LifecycleKind::Restart,
                );
                RestartLeg::Finished(result, Some(generation))
            }
            RestartLeg::Finished(result, None) => {
                self.finish_lifecycle(LifecycleKind::Restart);
                RestartLeg::Finished(result, None)
            }
            RestartLeg::Superseded => {
                self.apply_lifecycle_end(self.gate.end_restart_after(None), LifecycleKind::Restart);
                RestartLeg::Superseded
            }
        }
    }

    fn publish_owned_restart_failure(
        &self,
        error: &StartError,
        attribution: LifecycleAttribution,
        generation: u64,
    ) -> bool {
        let _publication = self.gate.lock_generation_publication();
        if self.gate.generation() != generation {
            return false;
        }
        self.push_lifecycle(
            &ProxyLifecycleEvent::failed(error).attributed(attribution, generation),
        );
        true
    }

    /// [`restart`](Self::restart) 内层：瞬态停核 + 重建。外层 begin/finish 由 `restart` 持有（depth≥1 不变式）。
    async fn restart_inner(
        self: &Arc<Self>,
        config: Value,
        claim: StopClaim<'_>,
        attribution: LifecycleAttribution,
    ) -> RestartLeg {
        #[cfg(target_os = "ios")]
        let _background = polaris_ios_services::background_time().await;
        if let Err(error) = gateway_start_preflight(&config) {
            let generation = match &claim {
                StopClaim::AlreadyClaimed(generation)
                | StopClaim::AlreadyClaimedUnderGate(generation, _) => Some(*generation),
                StopClaim::Request(_) => None,
            };
            return RestartLeg::Finished(Err(error), generation);
        }
        let already_claimed = match &claim {
            StopClaim::AlreadyClaimed(generation)
            | StopClaim::AlreadyClaimedUnderGate(generation, _) => Some(*generation),
            StopClaim::Request(_) => None,
        };
        // A marker can be published while an already claimed timer is waiting
        // to execute. Recheck before stop_inner so rejection keeps the old core.
        if let Err(error) = self.admit_legacy_start() {
            if matches!(&claim, StopClaim::Request(Some(expected)) if self.gate.generation() != *expected)
            {
                return RestartLeg::Superseded;
            }
            let generation = match &claim {
                StopClaim::AlreadyClaimed(generation)
                | StopClaim::AlreadyClaimedUnderGate(generation, _) => Some(*generation),
                StopClaim::Request(_) => None,
            };
            return RestartLeg::Finished(Err(error), generation);
        }
        // A restart checked before exit admission closed must not claim a later Stop
        // generation. Publish its claim under the same crash→admission locks as exit.
        let claim = if cfg!(target_os = "android") {
            claim
        } else {
            let _starts = match self.normal_start.lock() {
                Ok(starts) => starts,
                Err(_) => {
                    return RestartLeg::Finished(
                        Err(StartError::from("Main admission poisoned".to_owned())),
                        already_claimed,
                    )
                }
            };
            let _crash = self.crash_lock();
            let closing = match self.desktop_shutdown.lock() {
                Ok(closing) => closing,
                Err(_) => {
                    return RestartLeg::Finished(
                        Err(StartError::from(
                            "proxy shutdown admission poisoned".to_owned(),
                        )),
                        already_claimed,
                    )
                }
            };
            let owned = match &claim {
                StopClaim::AlreadyClaimed(generation)
                | StopClaim::AlreadyClaimedUnderGate(generation, _) => Some(*generation),
                StopClaim::Request(_) => None,
            };
            if *closing || self.system_proxy.session_query_active() {
                return RestartLeg::Finished(
                    Err(StartError::from("proxy is shutting down".to_owned())),
                    owned,
                );
            }
            match claim {
                StopClaim::Request(expected) => {
                    let Some(generation) = self.claim_generation(expected, LifecycleKind::Stop)
                    else {
                        return RestartLeg::Superseded;
                    };
                    StopClaim::AlreadyClaimed(generation)
                }
                claimed => claimed,
            }
        };
        // 旧接管模式以就绪时的 startup_snapshot 为准，须在 stop_inner 清快照之前取。
        // The timer has already captured the authorized restart input.
        let old_mode = self
            .startup_snapshot
            .read()
            .ok()
            .and_then(|g| g.clone())
            .and_then(|v| serde_json::from_value::<UserConfig>(v).ok())
            .map(|cfg| cfg.proxy_mode_type);
        let new_mode = serde_json::from_value::<UserConfig>(config.clone())
            .ok()
            .map(|cfg| cfg.proxy_mode_type);
        let retiring_tun_interface = self
            .runtime_binding_state
            .lock()
            .ok()
            .and_then(|state| state.managed_tun_interface.clone());
        // `stop_inner(Request(Some(g)))` only returns Err after its exact
        // conditional claim succeeded; that claim advances precisely to g+1.
        // Preserve this owned generation on an error without reading a later
        // caller's current gate generation.
        let claimed_stop_on_error = match &claim {
            StopClaim::Request(Some(expected)) => Some(expected.wrapping_add(1)),
            StopClaim::AlreadyClaimed(generation)
            | StopClaim::AlreadyClaimedUnderGate(generation, _) => Some(*generation),
            StopClaim::Request(None) => None,
        };
        let stop_generation = match self.stop_inner_attributed(claim, attribution).await {
            Ok(Some(generation)) => generation,
            Ok(None) => return RestartLeg::Superseded,
            Err(error) => {
                return RestartLeg::Finished(Err(StartError::from(error)), claimed_stop_on_error)
            }
        };
        // 两处接管方式判据都取**本平台生效值**（[`ProxyModeType::effective_on`]）：Android 上
        // 新旧两侧恒 `Tun` ⇒ 「离开 systemProxy」永不成立（那里没有系统代理可收）、
        // 「TUN→TUN」恒成立（下面那条等待随即被 `retiring_tun_interface == None` 挡掉，
        // 因为 `managed_tun_interface_for_network_watcher` 的 Android 臂诚实地没有名字可给）。
        let platform = self.helper.platform();
        if should_clear_system_proxy_between_restart(old_mode, new_mode, platform) {
            log::info!("重启跨模式离开 systemProxy → 起新核前清理旧会话系统代理");
            self.clear_system_proxy_if_current(stop_generation).await;
        }
        if old_mode.is_some_and(|mode| mode.effective_on(platform).is_tun())
            && new_mode.is_some_and(|mode| mode.effective_on(platform).is_tun())
        {
            self.wait_for_retiring_tun_route(retiring_tun_interface.as_ref())
                .await;
        }
        match self
            .start_guarded_attributed(config, Some(stop_generation), attribution)
            .await
        {
            StartLeg::Superseded => RestartLeg::Superseded,
            StartLeg::Finished(result, generation) => {
                let owned = generation.unwrap_or(stop_generation);
                if self.gate.generation() != owned {
                    RestartLeg::Superseded
                } else {
                    RestartLeg::Finished(result, Some(owned))
                }
            }
        }
    }

    /// 短暂借出诊断计数器（慢起轴更新同步、绝不跨 await 持锁）。
    pub(super) fn diag_lock(&self) -> std::sync::MutexGuard<'_, DiagnosticCounters> {
        self.diagnostics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// lifecycle 收尾：`end` + 按返回的排空/丢弃指令动作（**语义全在 core-supervisor，本处只执行**）。
    pub(super) fn finish_lifecycle(self: &Arc<Self>, kind: LifecycleKind) {
        self.apply_lifecycle_end(self.gate.end(kind), kind);
    }

    fn apply_lifecycle_end(self: &Arc<Self>, result: LifecycleEndResult, kind: LifecycleKind) {
        match result {
            LifecycleEndResult::StillBusy(depth) => {
                log::debug!("lifecycle end（{kind:?}）：depth={depth} 仍在飞，pending 留给最外层");
                return;
            }
            LifecycleEndResult::Stopped(discard) => {
                // 停止终态：丢弃全部 pending（停止优先，不得停后又被拉起）。
                if discard.discarded_restart
                    || discard.discarded_force_restart_id.is_some()
                    || discard.discarded_switch_id.is_some()
                {
                    log::info!(
                        "停止终态丢弃 pending：restart={} force={:?} switch={:?}",
                        discard.discarded_restart,
                        discard.discarded_force_restart_id,
                        discard.discarded_switch_id
                    );
                }
                if let Ok(mut g) = self.pending_force_restart.write() {
                    *g = None;
                }
                // 停止终态同样丢弃暂存的 switch（停止优先：不得停后又被 switch 拉起）。
                if let Ok(mut g) = self.pending_switch.write() {
                    *g = None;
                }
            }
            LifecycleEndResult::Drained(drain) => {
                if drain.schedule_restart {
                    log::info!("depth 归零 → 排空一次尾随重启");
                    self.schedule_restart_for_generation(drain.generation);
                }
                // 排空暂存的 switchMode（上游 :1540 `void this.switchMode(pendingSwitch)`）。
                // depth 已归零 → 重放时不会再落回 Pending 腿，可正常判热切/重启。
                if let Some(id) = drain.replay_switch_id {
                    if let Some(pending) = self.take_pending_switch(Some(id)) {
                        log::info!("depth 归零 → 重放最新配置/节点选择意图");
                        let me = Arc::clone(self);
                        tokio::spawn(async move {
                            pending.replay(&me).await;
                        });
                    }
                }
            }
        }
        // Stop and nested Restart can emit their lifecycle result before the gate drains.
        // Re-read outstanding repairs at this boundary. Start has its own post-gate event.
        if kind != LifecycleKind::Start {
            let tags = self
                .builtin_rule_repairs
                .read()
                .map(|tags| tags.clone())
                .unwrap_or_default();
            if !tags.is_empty() {
                self.emit_builtin_rule_repair_status(&tags);
            }
        }
    }

    /// 已在 gate 锁内认领过的尾随重启沿用该世代，Stop 即使插在认领与 timer 注册之间，
    /// restart_guarded 也只会让旧请求退场，不能错误读取停止后的新世代。
    pub(super) fn schedule_restart_for_generation(self: &Arc<Self>, scheduled_generation: u64) {
        let runtime = Arc::downgrade(self);
        // handle 不持有：drop 不取消 task（task 自查 gate 决策，过期自行 Superseded）。
        let _handle = self.debounced.schedule_with_ticket_for_generation(
            self.core_running(),
            scheduled_generation,
            move |outcome, ticket| match outcome {
                DebouncedOutcome::Proceed(force_id) => {
                    tokio::spawn(Self::run_debounced_restart(
                        runtime,
                        force_id,
                        scheduled_generation,
                        ticket,
                    ));
                }
                other => log::info!("去抖重启未执行：{other:?}"),
            },
        );
    }

    async fn run_debounced_restart(
        runtime: Weak<Self>,
        force_id: Option<u64>,
        generation: u64,
        ticket: u64,
    ) {
        let Some(owner) = runtime.upgrade() else {
            return;
        };
        let mut events = owner.runtime_apply_events.subscribe();
        let generation_changed = Arc::clone(&owner.gen_changed);
        let debounced = owner.debounced.clone();
        drop(owner);
        loop {
            let changed = generation_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let Some(owner) = runtime.upgrade() else {
                return;
            };
            match owner
                .await_debounced_restart(force_id, generation, ticket)
                .await
            {
                RestartAdmission::Claimed((config, claimed, lease), _rule_publication) => {
                    #[cfg(test)]
                    {
                        let hook = owner.test_restart_after_claim.lock().unwrap().clone();
                        if let Some(hook) = hook {
                            hook(claimed);
                        }
                    }
                    if let Err(error) = owner
                        .restart_claimed(config, claimed, lease, force_id)
                        .await
                    {
                        log::error!("去抖重启失败: {error}");
                    }
                    return;
                }
                RestartAdmission::Obsolete => return,
                RestartAdmission::RuntimeBusy => {}
            }
            // Recheck through the same timer ticket when its original blocker settles.
            drop(owner);
            tokio::select! {
                () = debounced.wait_for_ticket_invalidation(ticket) => return,
                () = &mut changed => {},
                result = events.changed() => if result.is_err() { return },
            }
        }
    }

    async fn await_debounced_restart(
        &self,
        force_id: Option<u64>,
        generation: u64,
        ticket: u64,
    ) -> RestartAdmission<'_> {
        tokio::select! {
            biased;
            () = self.debounced.wait_for_ticket_invalidation(ticket) => RestartAdmission::Obsolete,
            () = self.wait_for_main_generation_change(generation) => RestartAdmission::Obsolete,
            claim = async {
                let rule_publication = if force_id.is_none() {
                    Some(self.config.lock_builtin_rule_publication().await)
                } else {
                    None
                };

                // A saved writer can start independently of switch_serial.
                // Release it before sleeping so the writer's next switch can run.
                let mut retry = Duration::from_millis(20);
                loop {
                    let claim = {
                        let _switch = if force_id.is_none() {
                            Some(self.switch_serial.lock().await)
                        } else {
                            None
                        };
                        if force_id.is_none()
                            && self.core_running()
                            && !self.network_offline()
                            && self.network_recovery_waits_for_runtime()
                        {
                            return RestartAdmission::RuntimeBusy;
                        }
                        self.claim_debounced_restart(force_id, generation, ticket)
                    };
                    match claim {
                        Ok(Some(claim)) => return RestartAdmission::Claimed(claim, rule_publication),
                        Ok(None) => return RestartAdmission::Obsolete,
                        Err(SavedCommitError::WriterBusy | SavedCommitError::CacheBusy) => {}
                        Err(error) => {
                            log::warn!("Debounced restart could not read saved state: {error:?}");
                            return RestartAdmission::Obsolete;
                        }
                    }
                    tokio::time::sleep(retry).await;
                    retry = (retry * 2).min(Duration::from_millis(500));
                }
            } => claim,
        }
    }

    pub(super) async fn wait_for_main_generation_change(&self, generation: u64) {
        // Same-generation API handoffs also notify this signal.
        loop {
            let changed = self.gen_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.gate.generation() != generation {
                return;
            }
            changed.await;
        }
    }

    /// Lock order: desktop admission → selector intent → force snapshot → lifecycle gate.
    /// The selector mutex also
    /// serializes a new selection's publication, so a selected-only restart cannot claim stale
    /// intent and then stop the core after a newer selection has taken ownership.
    pub(super) fn claim_debounced_restart(
        &self,
        force_id: Option<u64>,
        scheduled_generation: u64,
        ticket: u64,
    ) -> Result<Option<DebouncedRestartClaim>, SavedCommitError> {
        let Ok(mut starts) = self.normal_start.lock() else {
            return Ok(None);
        };
        if polaris_core_supervisor::config_gate::assert_check_producer_registration().is_err() {
            return Ok(None);
        }
        // Keep exit admission and the generation claim indivisible. A late timer must
        // never supersede the shutdown generation, even if it passed an earlier check.
        let _admission = if cfg!(target_os = "android") {
            None
        } else {
            let Ok(closing) = self.desktop_shutdown.lock() else {
                return Ok(None);
            };
            if *closing || self.system_proxy.session_query_active() {
                return Ok(None);
            }
            Some(closing)
        };
        // Claim only after saved-state admission so a refusal leaves the active monitor intact.
        self.config
            .try_with_saved_restart_commit(|desired, legacy_lease| {
                self.selector_reconcile.with_intent_claim(|current_intent| {
                    let mut pending = self
                        .pending_force_restart
                        .write()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if !self.debounced.is_current_ticket(ticket)
                        || self.gate.generation() != scheduled_generation
                    {
                        return None;
                    }
                    let snapshot = match (force_id, pending.as_ref()) {
                        (Some(want), Some((id, value, source))) if want == *id => {
                            if let super::ForceRestartSource::Confirmed { saved_revision, .. } =
                                source
                            {
                                if value != desired
                                    || *saved_revision != self.config.saved_revision()
                                {
                                    *pending = None;
                                    self.gate.clear_force_restart();
                                    return None;
                                }
                            }
                            if let super::ForceRestartSource::Selected { intent_generation }
                            | super::ForceRestartSource::Confirmed {
                                intent_generation, ..
                            } = source
                            {
                                if *intent_generation != current_intent {
                                    *pending = None;
                                    if self.gate.pending().force_restart_id == Some(want) {
                                        self.gate.clear_force_restart();
                                    }
                                    return None;
                                }
                            }
                            value.clone()
                        }
                        (None, None) => self.network_recovery_config(desired)?,
                        // A newer Apply replaced the snapshot after the timer decided, or a force
                        // snapshot appeared after a plain timer decided. Leave the new owner intact.
                        _ => return None,
                    };
                    // Reject the exact selected snapshot before claiming a generation or
                    // stopping the existing child; final generation checks again at Start.
                    if let Err(error) = gateway_start_preflight(&snapshot) {
                        if force_id.is_some() {
                            *pending = None;
                            self.gate.clear_force_restart();
                        }
                        self.publish_owned_restart_failure(
                            &error,
                            LifecycleAttribution::restart(force_id),
                            scheduled_generation,
                        );
                        return None;
                    }
                    let generation =
                        self.debounced
                            .try_claim_restart(ticket, scheduled_generation, force_id)?;
                    // This successful claim precedes the AlreadyClaimed stop leg and every cleanup await.
                    self.coex.claim(generation, false);
                    starts.book_restart(
                        Arc::clone(&self.stop_domain),
                        scheduled_generation,
                        Some(generation),
                    );
                    self.gen_changed.notify_waiters();
                    if force_id.is_some() {
                        *pending = None;
                    }
                    Some((snapshot, generation, legacy_lease))
                })
            })
    }

    fn network_recovery_config(&self, desired: &Value) -> Option<Value> {
        if !self.core_running() {
            log::debug!("Network recovery held: no active Core");
            return None;
        }
        if self.network_offline() {
            log::debug!("Network recovery held: default route is unavailable");
            return None;
        }
        #[cfg(desktop)]
        if self
            .runtime_binding_state
            .lock()
            .is_ok_and(|state| !state.explicit_unavailable.is_empty())
        {
            log::debug!("Network recovery held: a required interface is unavailable");
            return None;
        }
        if self.has_uncommitted_rule_content() {
            log::info!("Network recovery held: rule content is uncommitted");
            return None;
        }
        let dns_pending = match self.network_recovery_dns_pending() {
            Ok(pending) => pending,
            Err(reason) => {
                log::info!("Network recovery held: {reason}");
                return None;
            }
        };
        let Some(applied) = self.current_config_snapshot() else {
            log::info!("Network recovery held: no accepted configuration snapshot");
            return None;
        };
        // Downloaded resources keep their versioned paths and the deletion
        // journal survives this restart. Built-in geo updates replace a shared
        // path under the saved writer fence and advance its metadata.
        if applied.get("builtinGeoMeta") != desired.get("builtinGeoMeta") {
            log::info!("Network recovery held: a saved built-in geo update is unapplied");
            return None;
        }
        if dns_pending {
            log::info!("Network recovery proceeding with separate DNS reconciliation pending");
        }
        Some(applied)
    }

    /// 置错误态（起核失败）。
    /// 进入错误终态：落状态（`running=false` + error + errorCode）→ 广播 `event:proxyError`。
    ///
    /// **为什么发射点收口在这里而不是各失败腿**：`set_error` 是「运行时进入错误态」的唯一状态跃迁点，
    /// 挂在这里 ⇒ 新增失败腿只要照常 `set_error` 就自动有事件，**没有哪条腿能悄悄错掉**（挂在各腿上
    /// 则漏一个就退回本 bug：`EVENT_PROXY_ERROR` 定义了却全仓零 emit）。
    ///
    /// **不覆盖的腿及理由**：
    /// - **用户主动 `stop`**：不是错误，是达成了用户意图的终态 → 走 `event:proxyStopped`，此处不发。
    /// - **被更新的 start/stop 接管（让位腿）**：本腿没失败，只是不再是当权者；接管方会自己收口
    ///   （发错误会让 UI 为一次正常的接管报警）。让位腿本就返 `Ok(status)`、不经 `set_error`。
    /// - **config 生成 / 写盘 / spawn 失败**：有 command 在 await（`ApiResponse::err` → 前端 throw），
    ///   调用方已拿到真错。这些腿此前也不经 `set_error`，本次不扩面（要扩得连状态一起落，属另一议题）。
    ///
    /// 事件发不出（emitter 未接线 / 无窗口）绝不打断状态落值 —— 诊断通道不该反噬它诊断的东西。
    pub(super) fn set_error(&self, msg: &str, error_code: &str) {
        let _publication = self.gate.lock_generation_publication();
        self.revoke_tailnet_context();
        if let Ok(mut route) = self.mesh_route_run.write() {
            *route = None;
        }
        log::error!("{msg}");
        if let Ok(mut g) = self.status.write() {
            *g = ProxyStatus {
                error: Some(msg.to_string()),
                error_code: Some(error_code.to_string()),
                ..ProxyStatus::default()
            };
        }
        self.publish_proxy_error(msg, error_code);
    }

    pub(super) fn publish_proxy_error(&self, msg: &str, error_code: &str) {
        #[cfg(mobile)]
        if self.notify_native_service(super::NativeServiceEvent::ProxyError(error_code.into())) {
            return;
        }
        match self.error_emitter.get() {
            Some(e) => e.emit_proxy_error(msg, error_code),
            // 未接线：单测 / setup 前的极早期失败。状态已落，只是没有渲染端可推。
            None => log::debug!("proxy error emitter 未接线 → 跳过 event:proxyError（状态已落）"),
        }
    }

    /// 置**非终态**告警（核仍在运行，但有用户必须知道的降级）→ 落 error/errorCode + 广播 `event:proxyError`。
    ///
    /// **与 [`set_error`](Self::set_error) 的分工（别混用）**：
    /// - `set_error` = 「运行时进入错误终态」→ 整个 `ProxyStatus` 重置为 `default()`（`running=false`、
    ///   `pid=0`、端口清零）。用于起核失败 / 核崩了。
    /// - 本方法 = 「核在跑，但流量的安全属性被降级了」→ **只写 error 两字段，保留 `running/pid/端口/startTime`**。
    ///
    /// **为什么必须分开**：A1 启用失败与出口不一致时核**确实在运行**。若复用 `set_error`，UI 会显示
    /// 「未运行」而进程还活着 = 虚报，且抹掉 `pid`/`clashApiPort` 会让停核、管理 API、统计全部失联 ——
    /// 用一个诊断通道换掉运行态真值，比它诊断的问题更糟。这正是 `DESIGN-REVIEW(a1-enable-failure-surface)`
    /// 留的口子：要「冒给用户」，但不许把活核标成死核。
    ///
    /// 状态未落值（锁中毒）或事件发不出（emitter 未接线）都**不打断调用方** —— 诊断通道不该反噬被诊断者。
    ///
    /// **消费端**：`App.tsx` 的 `api.proxy.onError` 订阅按错误码白名单放行，当前已含
    /// `SYSTEM_PROXY_FAILED` / `EXIT_MISMATCH` / `RULE_RESOURCES_MISSING`（本方法发的三个码）。
    /// 新增码时**必须同步前端白名单**，否则后端这半条链（落状态 + 发事件 + 单测锁死）齐备、
    /// 用户端仍是静默丢弃——那正是本方法早先的状态。
    pub(super) fn set_nonfatal_error(&self, msg: &str, error_code: &str) {
        log::error!("{msg}");
        if let Ok(mut g) = self.status.write() {
            // 只覆盖错误两轴，其余字段（running/pid/mixed_port/clash_api_port/start_time…）原样保留。
            g.error = Some(msg.to_string());
            g.error_code = Some(error_code.to_string());
        }
        self.publish_proxy_error(msg, error_code);
    }

    /// 只清本事务曾落下的非终态码，不能把并发产生的其它、更晚告警一并抹掉。
    pub(super) fn clear_nonfatal_error_if(&self, error_code: &str) {
        if let Ok(mut status) = self.status.write() {
            if status.error_code.as_deref() == Some(error_code) {
                status.error = None;
                status.error_code = None;
            }
        }
    }

    pub(crate) fn require_builtin_rule_repair(&self, tags: Vec<String>) {
        if tags.is_empty() {
            return;
        }
        let Ok(mut pending) = self.builtin_rule_repairs.write() else {
            return;
        };
        let mut current = pending.clone();
        current.extend(tags);
        current.sort_unstable();
        current.dedup();
        if *pending == current {
            return;
        }
        *pending = current.clone();
        drop(pending);
        self.emit_builtin_rule_repair_status(&current);
    }

    fn emit_builtin_rule_repair_status(&self, tags: &[String]) {
        if self.notify_native_service(super::NativeServiceEvent::BuiltinRuleDamageChanged) {
            return;
        }
        if let Some(emitter) = self.error_emitter.get() {
            let message = if tags.is_empty() {
                String::new()
            } else {
                format!("请先修复内置规则资源：{}", tags.join("、"))
            };
            emitter.emit_builtin_rule_repair_required(&message, tags, self.core_running());
        }
    }

    pub(crate) fn confirm_builtin_rule_repair(&self, repaired: &[String]) {
        self.retain_builtin_rule_repairs(|tag| !repaired.contains(tag));
    }

    pub(crate) fn builtin_rule_damage_matches(&self, expected: &[String]) -> bool {
        self.builtin_rule_repairs
            .read()
            .is_ok_and(|current| current.as_slice() == expected)
    }

    pub(super) fn retain_builtin_rule_repairs(&self, keep: impl FnMut(&String) -> bool) {
        let Ok(mut pending) = self.builtin_rule_repairs.write() else {
            return;
        };
        let previous_len = pending.len();
        pending.retain(keep);
        if pending.len() != previous_len {
            let current = pending.clone();
            drop(pending);
            self.emit_builtin_rule_repair_status(&current);
        }
    }

    /// 发布当前会话的非法节点快照，空列表清除节点页的旧标记。
    pub(super) fn publish_invalid_nodes(&self, generation: u64, nodes: &[InvalidNode]) {
        if self
            .gate
            .with_current_generation(generation, |_| {
                if let Ok(mut snapshot) = self.invalid_nodes.write() {
                    *snapshot = Some((generation, Arc::from(nodes)));
                }
            })
            .is_none()
        {
            return;
        }
        if !nodes.is_empty() {
            log::info!(
                "启动 gate 剔除 {} 个非法节点: {}",
                nodes.len(),
                nodes
                    .iter()
                    .map(|n| n.tag.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }

    pub(crate) fn invalid_nodes_for_generation(
        &self,
        generation: u64,
    ) -> Option<Arc<[InvalidNode]>> {
        self.gate
            .with_current_generation(generation, |_| {
                let snapshot = self.invalid_nodes.read().ok()?;
                let (published_generation, nodes) = snapshot.as_ref()?;
                (*published_generation == generation).then(|| Arc::clone(nodes))
            })
            .flatten()
    }

    /// 当前落盘配置的 `selectedServerId`（空串 / 缺失 → `None`）。
    ///
    /// **持读锁直接取 `&str`，不 clone 整份 `Value`**：唯一调用方 [`Self::apply_ts_status_frame`] 由
    /// TS STATUS relay 每秒量级调用，且每帧调**两次**（换缓存前后各取一次做边沿判定）。`g.clone()`
    /// 会深拷贝整份 `UserConfig` JSON（含 200 节点级别的 `servers` 数组）—— 语义无误，但那是常驻开销。
    pub(super) fn selected_server_id(&self) -> Option<String> {
        let guard = self.current_config.read().ok()?;
        guard
            .as_ref()?
            .get("selectedServerId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    /// 后台网络任务在发请求前等待当前起核和 TUN selector 校正结束。
    pub(crate) async fn wait_for_network_settled(&self) {
        self.network_settle.wait().await;
    }

    /// Wait, at most `limit`, for the running core's startup selector reassert. A forced-proxy
    /// refresh that wins `switch_serial` first finds the generation uncalibrated and backs off.
    /// Holds no lock while waiting.
    pub(crate) async fn wait_for_selector_reasserted(&self, limit: Duration) {
        let generation = self.gate.generation();
        let status = self.status();
        if !status.running
            || status.main_generation != generation
            || self.selector_reconcile.is_calibrated(generation)
        {
            return;
        }
        let _ = tokio::time::timeout(limit, async {
            tokio::select! {
                () = self.wait_for_main_generation_change(generation) => {}
                () = self.selector_reconcile.wait_reasserted(generation) => {}
            }
        })
        .await;
    }

    pub(crate) fn network_settle_pending(&self) -> u32 {
        self.network_settle.pending()
    }

    /// **runtime 生命周期结局 PUSH**（`event:proxyLifecycle`）。
    ///
    /// # 与 [`push_pending_changes`](Self::push_pending_changes) 的配对纪律
    ///
    /// `ready` / `stopped` 两个 phase **必须与 `push_pending_changes()` 严格同处、同条件**
    /// （紧邻的两行）：它们描述的是同一次跃迁的两个投影 —— 分开放就会出现「差集清了但态没翻」
    /// 或反过来。由 `lifecycle_push_is_paired_with_the_diff_push` 钉住相邻性。
    ///
    /// `failed` **刻意不在这一对里**，因为它**不改变差集的分母**：重启的停核腿早已把
    /// `startup_snapshot` 清空并推过一次空差集，起核失败只是「它没回来」这一条追加信息。
    /// 故它挂在 [`start`](Self::start) 包装的 `Err` 腿 —— 那是全部起核入口（IPC / 托盘 /
    /// 启动自动连接 / `restart` 的 start 腿）的**唯一**汇流点，同
    /// `maybe_clear_system_proxy_on_start_failure` 挂在那里的理由（挂命令层会漏掉 restart 腿）。
    ///
    /// emitter 未接线（单测 / setup 前极早期）→ 静默跳过，绝不打断调用腿（同 `push_pending_changes`）。
    pub(super) fn push_lifecycle(&self, event: &ProxyLifecycleEvent) {
        self.runtime_apply_events
            .send_modify(|observed| observed.publish_lifecycle(event));
        self.notify_native_service(super::NativeServiceEvent::Lifecycle(event.clone()));
        if let Some(emitter) = self.error_emitter.get() {
            emitter.emit_lifecycle(event);
        }
    }

    /// **§15.11**：当前生命周期世代（测速编排的**让位判据**之一）。
    ///
    /// = 上游 `SpeedTestService.getCoreGeneration()`。`start`/`stop`/`restart`/`regen` 均先
    /// [`bump_generation`](Self::bump_generation) 再动核 ⇒ 「核被换掉/停掉」⟺「世代已变」。
    ///
    /// 测速侧据此判「本轮测的还是不是当初那个核」：世代变了则在飞结果量的是**别的核**，必须丢弃而非记账。
    /// 单独用它**不够** —— 自发崩溃不 bump 世代（见 [`status`](Self::status) 的 `running`），故让位判据是
    /// 「世代跃迁 **或** 核已不在运行」两条腿的**析取**，缺一条就会把崩溃窗口的在飞失败误记成真实超时。
    pub fn core_generation(&self) -> u64 {
        self.gate.generation()
    }

    /// 数据流只在起停事务外建流/收帧。`status.running` 要等停核桥确认才清，
    /// 停核途中它仍为 true；单看该位会把拆核尾帧当成运行期统计能力故障。
    pub(crate) fn core_lifecycle_busy(&self) -> bool {
        self.gate.is_busy()
    }

    /// Commit a completed connection snapshot at the same boundary as Core claims.
    pub(crate) fn with_idle_core_generation<T>(
        &self,
        generation: u64,
        commit: impl FnOnce() -> T,
    ) -> Option<T> {
        self.gate
            .with_current_generation(generation, |live| (!live.is_busy()).then(commit))
            .flatten()
    }
}
