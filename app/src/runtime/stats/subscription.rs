//! Exactly one native worker for each of the activity census and Status observations.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use super::desktop_mailbox::{AttachError, DesktopMailbox, LeaseId, NativeViewer};
#[cfg(any(desktop, target_os = "android"))]
use super::relay::run_stats_stream_for_host;
#[cfg(any(desktop, target_os = "android"))]
use super::source::StatsEvent;

use polaris_stats_engine::{ConnectionsClosedSnapshot, StatsAggregator, SubscriptionToken, Topic};

use crate::runtime::config::ConfigManager;
#[cfg(not(target_os = "android"))]
use crate::runtime::proxy::runtime_config::api_handoff::ApiRelayEpoch;
use crate::runtime::proxy::ProxyRuntime;

use super::gate::{StreamGate, StreamGateState};
use super::projection::ClosedHistory;
use super::relay::{now_ms, now_ns, ConnectionStreamTaskContext};
use super::source::StreamTarget;

/// 一条运行中的后台 relay 任务（单例槽位的内容物）。
///
/// Worker slot with its cancellation flag and optional census epoch.
pub(super) struct AggregatePoller {
    /// 协作停机标志（relay 每轮外循环 top 检查；退订/窗口关即置 true）。
    pub(super) stop: Arc<AtomicBool>,
    /// 连接流任务的归属 epoch；Status 流不共享连接表，固定为 `None`。
    pub(super) connection_epoch: Option<u64>,
    /// 后台任务句柄（abort 作硬兜底，令 sleep/在飞 gRPC 立即取消）。
    pub(super) handle: tokio::task::AbortHandle,
}

#[derive(Debug, Default)]
struct ConnectionStreamLifecycleState {
    current_epoch: u64,
}

/// An outgoing worker cannot mutate the activity table after its epoch is
/// retired. Commit, clear history and retirement take this lock before tables.
#[derive(Debug, Default)]
pub(super) struct ConnectionStreamLifecycle {
    state: Mutex<ConnectionStreamLifecycleState>,
}

impl ConnectionStreamLifecycle {
    fn next_nonzero(value: &mut u64) -> u64 {
        *value = value.wrapping_add(1).max(1);
        *value
    }

    /// 在 slot 锁内开始新任务；换 epoch 与清活动表是一个线性化动作。
    pub(super) fn start_task(&self, reset_active: impl FnOnce()) -> u64 {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let epoch = Self::next_nonzero(&mut state.current_epoch);
        reset_active();
        epoch
    }

    /// 在 slot 锁内退休当前任务：先使 epoch 失效并清活动表，调用方随后才置 stop + abort。
    pub(super) fn retire(&self, epoch: u64, reset_active: impl FnOnce()) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.current_epoch != epoch {
            return false;
        }
        Self::next_nonzero(&mut state.current_epoch);
        reset_active();
        true
    }

    /// 当前任务共享副作用的唯一提交口：compare 与闭包副作用共处一个临界区。
    pub(super) fn commit<R>(&self, epoch: u64, effect: impl FnOnce() -> R) -> Option<R> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.current_epoch != epoch {
            return None;
        }
        Some(effect())
    }

    /// 非 relay 任务发起的共享副作用（当前只有 closed snapshot/clear）的线性化口。
    /// 调用方不携 task epoch，但仍与 task commit/start/retire 互斥，闭包不得跨 `.await`。
    pub(super) fn external_commit<R>(&self, effect: impl FnOnce() -> R) -> R {
        let _state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        effect()
    }

    #[cfg(test)]
    pub(super) fn is_locked_for_test(&self) -> bool {
        matches!(
            self.state.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        )
    }
}

/// The active table and the Core generation of its completed snapshot share one lock.
#[derive(Default)]
pub(super) struct ActiveConnections {
    pub(super) table: StatsAggregator,
    pub(super) snapshot_generation: Option<u64>,
    snapshot_source: Option<SnapshotSource>,
    snapshot_problem: Option<(SnapshotSource, SnapshotProblem)>,
}

/// A passive witness cannot hold an old management API open during handoff.
#[derive(Clone)]
pub(super) struct SnapshotSource {
    pub(super) generation: u64,
    pub(super) port: u16,
    pub(super) observed_epoch: Option<String>,
    #[cfg(not(target_os = "android"))]
    pub(super) api_epoch: Option<std::sync::Weak<ApiRelayEpoch>>,
}

impl SnapshotSource {
    pub(super) fn capture(proxy: &ProxyRuntime, target: &StreamTarget) -> Self {
        let _ = proxy;
        Self {
            generation: target.generation,
            port: target.port,
            observed_epoch: target.observed_epoch().map(str::to_owned),
            #[cfg(not(target_os = "android"))]
            api_epoch: if target.observed_epoch().is_none() {
                proxy
                    .runtime_api_relay_borrow()
                    .map(|borrow| borrow.display_epoch())
            } else {
                None
            },
        }
    }

    pub(super) fn matches(&self, generation: u64, port: u16, observed_epoch: Option<&str>) -> bool {
        #[cfg(not(target_os = "android"))]
        if self
            .api_epoch
            .as_ref()
            .is_some_and(|epoch| epoch.upgrade().is_none_or(|epoch| epoch.is_closed()))
        {
            return false;
        }
        self.generation == generation
            && self.port == port
            && self.observed_epoch.as_deref() == observed_epoch
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SnapshotProblem {
    TooLarge,
    Unavailable,
}

impl ActiveConnections {
    pub(super) fn reset(&mut self) {
        self.begin_snapshot(None);
        self.snapshot_problem = None;
    }

    pub(super) fn begin_snapshot(&mut self, source: Option<&SnapshotSource>) {
        self.table.reset();
        self.snapshot_generation = None;
        self.snapshot_source = source.cloned();
    }

    pub(super) fn complete_snapshot(&mut self, generation: u64) {
        self.snapshot_generation = Some(generation);
        self.snapshot_problem = None;
    }

    pub(super) fn record_snapshot_problem(
        &mut self,
        source: &SnapshotSource,
        problem: SnapshotProblem,
    ) {
        if self.snapshot_problem(
            source.generation,
            source.port,
            source.observed_epoch.as_deref(),
        ) != Some(problem)
        {
            self.begin_snapshot(None);
            self.snapshot_problem = Some((source.clone(), problem));
        }
    }

    pub(super) fn snapshot_problem(
        &self,
        generation: u64,
        port: u16,
        epoch: Option<&str>,
    ) -> Option<SnapshotProblem> {
        self.snapshot_problem
            .as_ref()
            .filter(|(source, _)| source.matches(generation, port, epoch))
            .map(|(_, problem)| *problem)
    }

    pub(super) fn project<T>(
        &self,
        generation: u64,
        port: u16,
        epoch: Option<&str>,
        project: impl FnOnce(&StatsAggregator) -> T,
    ) -> Result<Option<T>, String> {
        if self.snapshot_problem(generation, port, epoch) == Some(SnapshotProblem::Unavailable) {
            return Err("connection stream unavailable".into());
        }
        Ok((self.snapshot_generation == Some(generation)
            && self
                .snapshot_source
                .as_ref()
                .is_some_and(|source| source.matches(generation, port, epoch)))
        .then(|| project(&self.table)))
    }

    #[cfg(test)]
    pub(super) fn project_topology(
        &self,
        query: &str,
        slots: usize,
        generation: u64,
    ) -> Option<polaris_stats_engine::ConnectionsAggregate> {
        (self.snapshot_generation == Some(generation))
            .then(|| self.table.project_topology(query, now_ms(), slots))
    }
}

/// A completed activity table belongs only to the ready Core that admitted it.
/// Keep this non-transactional read cheap: validate before and after, never
/// lock the Core across the existing table projection.
#[cfg(any(desktop, test))]
pub(super) fn read_current_activity<T, E>(
    generation: u64,
    is_current: impl Fn(u64) -> bool,
    project: impl FnOnce() -> Result<Option<T>, E>,
) -> Result<Option<T>, E> {
    read_current_projection(|| generation != 0 && is_current(generation), project)
}

fn read_current_projection<T, E>(
    is_current: impl Fn() -> bool,
    project: impl FnOnce() -> Result<Option<T>, E>,
) -> Result<Option<T>, E> {
    if !is_current() {
        return Ok(None);
    }
    let projection = project();
    if matches!(projection, Ok(None)) || is_current() {
        projection
    } else {
        Ok(None)
    }
}

#[cfg(desktop)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DashboardCoreStatus {
    pub memory: u64,
    pub goroutines: i32,
    pub inbound_connections: Option<i32>,
    pub outbound_connections: i32,
    pub total_upload: Option<u64>,
    pub total_download: Option<u64>,
}

#[cfg(desktop)]
impl DashboardCoreStatus {
    fn from_frame(frame: &polaris_stats_engine::SingBoxStatus) -> Self {
        let traffic_total = |total: i64| {
            if frame.traffic_available {
                u64::try_from(total).ok()
            } else {
                None
            }
        };
        Self {
            memory: frame.memory,
            goroutines: frame.goroutines,
            inbound_connections: frame.traffic_available.then_some(frame.connections_in),
            outbound_connections: frame.connections_out,
            total_upload: traffic_total(frame.uplink_total),
            total_download: traffic_total(frame.downlink_total),
        }
    }
}

#[cfg(all(test, desktop))]
mod dashboard_status_tests {
    use super::DashboardCoreStatus;
    use polaris_stats_engine::SingBoxStatus;

    #[test]
    fn unavailable_traffic_does_not_replace_live_status_with_zeroes() {
        let frame = SingBoxStatus {
            memory: 8192,
            goroutines: 7,
            connections_out: 3,
            ..Default::default()
        };
        let status = DashboardCoreStatus::from_frame(&frame);
        assert_eq!(
            (
                status.memory,
                status.goroutines,
                status.outbound_connections
            ),
            (8192, 7, 3)
        );
        assert_eq!(
            (
                status.inbound_connections,
                status.total_download,
                status.total_upload
            ),
            (None, None, None)
        );

        let frame = SingBoxStatus {
            traffic_available: true,
            connections_in: 4,
            downlink: 5,
            downlink_total: 300,
            ..frame
        };
        let status = DashboardCoreStatus::from_frame(&frame);
        assert_eq!(
            (
                status.inbound_connections,
                status.total_download,
                status.total_upload
            ),
            (Some(4), Some(300), Some(0)),
        );
    }
}

#[cfg(desktop)]
#[derive(Clone, Copy)]
struct DashboardStatusReceipt {
    worker: LeaseId,
    port: u16,
    generation: u64,
    status: DashboardCoreStatus,
}

/// stats 运行时（`State`-managed，单实例）。
pub struct StatsRelay {
    /// 降流门态（订阅注册表 + 门变更信号）；与两条 relay `Arc` 共享。
    pub(super) gate: Arc<StreamGateState>,
    /// Exact native view demand identifiable by role and topic.
    pub(super) subs: Mutex<Vec<(String, Topic, SubscriptionToken)>>,
    /// The primary window and Dashboard share this worker.
    pub(super) connections: Mutex<Option<AggregatePoller>>,
    /// 连接流维护的完整活动表。连接导航从中导出有界排名；首页按画布槽位请求主要/最近目标投影，
    /// 搜索同样先过滤再投影，三者共用此表而不复制第二份长驻 host 索引。
    active_connections: Arc<Mutex<ActiveConnections>>,
    /// 已结束连接独立历史环；命令清空与连接流写入共享。
    closed_history: Arc<Mutex<ClosedHistory>>,
    /// 连接任务跨重订阅的唯一归属。
    pub(super) connection_lifecycle: Arc<ConnectionStreamLifecycle>,
    /// stats topic（上下行速率 + 累计 + 连接数）的 `SubscribeStatus` 长驻流 relay（`Some` = 在跑）。
    pub(super) stats_poller: Mutex<Option<AggregatePoller>>,
    desktop_mailbox: Arc<DesktopMailbox<NativeStatsReceipt>>,
    #[cfg(desktop)]
    dashboard_status: Arc<Mutex<Option<DashboardStatusReceipt>>>,
    /// Slot retirement revokes delivery immediately; cancellation of the
    /// asynchronous source may finish later. Serialize both adapters until
    /// the retiring source has actually unwound.
    #[cfg(any(desktop, mobile))]
    status_worker_turn: Arc<tokio::sync::Mutex<()>>,
    // Independent of Status: the successor cannot poll its source until the
    // cancelled connection future drops the preceding source.
    #[cfg(any(desktop, mobile))]
    pub(super) connection_worker_turn: Arc<tokio::sync::Mutex<()>>,
}

const NATIVE_STATS_LABEL: &str = "::desktop-native-status";

const NATIVE_ACTIVITY_LABEL: &str = "::desktop-native-activity";
#[cfg(desktop)]
const DESKTOP_DASHBOARD_ACTIVITY_LABEL: &str = "::desktop-dashboard-activity";

/// Demand on the existing sole connection worker. Dropping the page revokes
/// only this demand; the source and its authoritative table stay process-owned.
pub(crate) struct NativeActivityLease {
    relay: Arc<StatsRelay>,
    label: &'static str,
}

impl Drop for NativeActivityLease {
    fn drop(&mut self) {
        self.relay.remove_subscription(self.label, Topic::Topology);
    }
}

/// Keep even a sample-less receipt tied to the Core generation that produced it.
#[cfg(any(desktop, target_os = "android"))]
struct NativeStatsReceipt {
    generation: u64,
    event: StatsEvent,
}

#[cfg(target_os = "ios")]
struct NativeStatsReceipt {
    target: StreamTarget,
    update: polaris_stats_engine::ios_traffic_presentation::IosTrafficChartUpdate,
}

#[cfg(any(desktop, target_os = "android"))]
impl NativeStatsReceipt {
    fn into_current_event(self, current_generation: u64) -> Option<StatsEvent> {
        (self.generation == current_generation).then_some(self.event)
    }
}

/// The UI owns the lease, not the Core process or the status relay registry.
pub(crate) struct NativeStatsLease {
    relay: Arc<StatsRelay>,
    id: LeaseId,
}

impl NativeStatsLease {
    pub(crate) fn set_visible(&self, visible: bool) {
        if self.relay.desktop_mailbox.set_visible(self.id, visible) {
            self.relay.gate.bump();
        }
    }

    #[cfg(desktop)]
    pub(crate) fn other_visible(&self) -> bool {
        self.relay.desktop_mailbox.other_visible(self.id)
    }

    /// Drain the measured rate observation from this window's mailbox.
    #[cfg(desktop)]
    pub(crate) fn take_rate_observation(
        &self,
        current_generation: impl FnOnce() -> u64,
    ) -> Option<super::NativeRateObservation> {
        self.read_latest_rate(current_generation)
    }

    #[cfg(target_os = "android")]
    pub(crate) fn take_rate_observation(
        &self,
        proxy: &ProxyRuntime,
    ) -> Option<super::NativeRateObservation> {
        if proxy.core_lifecycle_busy() {
            return None;
        }
        self.read_latest_rate(|| proxy.core_generation())
    }

    #[cfg(any(desktop, target_os = "android"))]
    fn read_latest_rate(
        &self,
        current_generation: impl FnOnce() -> u64,
    ) -> Option<super::NativeRateObservation> {
        let (receipt, boundary_before, counter_rebase) =
            self.relay.desktop_mailbox.take_latest_rate(self.id)?;
        // Recheck at drain. The producer may have been current when it
        // published and retired before this existing window tick.
        let current = current_generation();
        let event = receipt.into_current_event(current)?;
        let counter_rebase = counter_rebase.filter(|(generation, _)| *generation == current);
        Some(match event {
            StatsEvent::Timed {
                stats,
                traffic_sample,
            } => super::NativeRateObservation::from_timing(
                traffic_sample.as_ref().map(|sample| sample.native_timing()),
                (stats.upload_speed, stats.download_speed),
                boundary_before,
                counter_rebase,
            ),
            StatsEvent::Snapshot(_) => super::NativeRateObservation::from_timing(
                None,
                (0, 0),
                boundary_before,
                counter_rebase,
            ),
        })
    }

    #[cfg(target_os = "ios")]
    pub(crate) fn take_ios_history(
        &self,
        proxy: &ProxyRuntime,
    ) -> Option<polaris_stats_engine::ios_traffic_presentation::IosTrafficChartUpdate> {
        if !*self.relay.gate.ios_stats_foreground.borrow() {
            return None;
        }
        let receipt = self.relay.desktop_mailbox.take_latest(self.id)?;
        receipt.target.is_current(proxy).then_some(receipt.update)
    }
}

impl Drop for NativeStatsLease {
    fn drop(&mut self) {
        self.relay.detach_native_stats(self.id);
    }
}

impl Default for StatsRelay {
    fn default() -> Self {
        Self::new()
    }
}

impl StatsRelay {
    pub fn new() -> Self {
        Self {
            gate: Arc::new(StreamGateState::new()),
            subs: Mutex::new(Vec::new()),
            connections: Mutex::new(None),
            active_connections: Arc::new(Mutex::new(ActiveConnections::default())),
            closed_history: Arc::new(Mutex::new(ClosedHistory::default())),
            connection_lifecycle: Arc::new(ConnectionStreamLifecycle::default()),
            stats_poller: Mutex::new(None),
            desktop_mailbox: Arc::new(DesktopMailbox::default()),
            #[cfg(desktop)]
            dashboard_status: Arc::new(Mutex::new(None)),
            #[cfg(any(desktop, mobile))]
            status_worker_turn: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(any(desktop, mobile))]
            connection_worker_turn: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// 把 `(window, topic)` 作为幂等订阅键登记。renderer 重挂/StrictMode 可重复 invoke，同一窗口同一
    /// topic 不能因此无限追加 token：退订只会发一次，重复项会永久撑开 Vec 与 registry。
    pub(super) fn register_subscription(
        &self,
        window_label: &str,
        topic: Topic,
    ) -> Result<bool, String> {
        // 同时持两把锁完成「查重 + 两侧登记」，否则两个并发 subscribe 都可能先读到不存在再各自插入。
        // 注销使用同一个 subs → registry 锁序；门态读取不会反向取 subs。
        let mut subs = self
            .subs
            .lock()
            .map_err(|error| format!("stats subs lock: {error}"))?;
        if subs
            .iter()
            .any(|(label, registered, _)| label == window_label && *registered == topic)
        {
            return Ok(false);
        }
        let mut registry = self
            .gate
            .registry
            .lock()
            .map_err(|error| format!("stats registry lock: {error}"))?;
        let token = registry.subscribe(topic, window_label.to_string());
        subs.push((window_label.to_string(), topic, token));
        Ok(true)
    }

    pub(super) fn remove_subscription(&self, window_label: &str, topic: Topic) {
        let removed = match topic {
            Topic::Topology => self.revoke_connection_reads(window_label, topic),
            _ => self.remove_subscriptions(window_label, topic),
        };
        match removed {
            Ok(true) => self.gate.bump(),
            Ok(false) => {}
            Err(error) => log::warn!("{error}"),
        }
    }

    /// Registration and revocation both take subs → registry. The two ledgers
    /// always release the exact same token. Neither lock is held while a
    /// caller wakes the gate or commits worker retirement.
    fn remove_subscriptions(&self, window_label: &str, topic: Topic) -> Result<bool, String> {
        let mut subs = self
            .subs
            .lock()
            .map_err(|error| format!("stats subs lock: {error}"))?;
        let mut registry = self
            .gate
            .registry
            .lock()
            .map_err(|error| format!("stats registry lock: {error}"))?;
        let mut changed = false;
        subs.retain(|(label, registered, token)| {
            if label != window_label || *registered != topic {
                return true;
            }
            registry.unsubscribe(*registered, *token);
            changed = true;
            false
        });
        Ok(changed)
    }

    /// Revoke native activity demand and decide retirement under one slot
    /// guard. A slot-based successor cannot observe a still-running worker
    /// between the old token's removal and its retirement decision.
    fn revoke_connection_reads(&self, window_label: &str, topic: Topic) -> Result<bool, String> {
        let mut slot = match self.connections.lock() {
            Ok(slot) => slot,
            Err(error) => {
                // Keep clearing receipts even if the worker slot is poisoned.
                log::warn!("连接流 slot lock: {error}");
                return self.remove_subscriptions(window_label, topic);
            }
        };
        let changed = self.remove_subscriptions(window_label, topic)?;
        self.retire_idle_connection_worker(&mut slot);
        Ok(changed)
    }

    #[cfg(target_os = "ios")]
    pub(crate) fn set_ios_stats_foreground(&self, foreground: bool) {
        self.gate.set_ios_stats_foreground(foreground);
    }

    /// The mobile presenter can read the same completed connection table,
    /// including a cold iOS extension, without gaining action authority.
    #[cfg(mobile)]
    pub(crate) fn project_native_mobile_active<T>(
        &self,
        proxy: &ProxyRuntime,
        generation: u64,
        project: impl FnOnce(&StatsAggregator) -> T,
    ) -> Result<Option<T>, String> {
        let Some(target) = StreamTarget::new(proxy, &proxy.status())
            .filter(|target| target.generation == generation)
        else {
            return Ok(None);
        };
        // An existing Packet Tunnel may be proven by a cold host at host
        // generation zero, so the exact transport witness decides admission.
        read_current_projection(
            || target.is_current(proxy),
            || {
                let active = self
                    .active_connections
                    .lock()
                    .map_err(|error| error.to_string())?;
                active.project(generation, target.port, target.observed_epoch(), project)
            },
        )
    }

    /// Observe the existing Status worker even when the other window has already
    /// drained the rate sample used by the common chart.
    #[cfg(desktop)]
    pub(crate) fn dashboard_core_status(
        &self,
        proxy: &ProxyRuntime,
    ) -> Option<DashboardCoreStatus> {
        let receipt = (*self.dashboard_status.lock().ok()?)?;
        let current = StreamTarget::new(proxy, &proxy.status())?;
        (current.generation == receipt.generation
            && current.port == receipt.port
            && self
                .desktop_mailbox
                .worker_has_visible_viewer(receipt.worker)
            && current.is_current(proxy))
        .then_some(receipt.status)
    }

    /// Borrow one completed generation of the live table. The activity page
    /// reads a bounded slice; Dashboard reads the same table for its overview.
    #[cfg(desktop)]
    pub(crate) fn project_desktop_active<T>(
        &self,
        proxy: &ProxyRuntime,
        generation: u64,
        project: impl FnOnce(&StatsAggregator) -> T,
    ) -> Result<Option<T>, String> {
        let Some(target) = StreamTarget::new(proxy, &proxy.status())
            .filter(|target| target.generation == generation)
        else {
            return Ok(None);
        };
        read_current_activity(
            generation,
            |generation| {
                target.is_current(proxy)
                    && proxy.with_idle_core_generation(generation, || ()).is_some()
            },
            || {
                let active = self
                    .active_connections
                    .lock()
                    .map_err(|error| error.to_string())?;
                active.project(generation, target.port, None, project)
            },
        )
    }

    /// The parked worker's receipt is only valid for the current Core transport.
    pub(crate) fn activity_snapshot_too_large(
        &self,
        proxy: &ProxyRuntime,
        generation: u64,
    ) -> bool {
        let Some(target) = StreamTarget::new(proxy, &proxy.status())
            .filter(|target| target.generation == generation)
        else {
            return false;
        };
        read_current_projection(
            || target.is_current(proxy),
            || {
                self.active_connections.lock().map(|active| {
                    (active.snapshot_problem(generation, target.port, target.observed_epoch())
                        == Some(SnapshotProblem::TooLarge))
                    .then_some(())
                })
            },
        )
        .ok()
        .flatten()
        .is_some()
    }

    /// The desktop history is continuous across Core generations, just as
    /// the compatibility view reads it. The caller projects under this lock.
    #[cfg(desktop)]
    pub(crate) fn project_desktop_closed<T>(
        &self,
        project: impl FnOnce(&[polaris_stats_engine::ClosedConnectionEntry]) -> T,
    ) -> Result<T, String> {
        self.closed_history
            .lock()
            .map(|history| project(&history.entries))
            .map_err(|error| error.to_string())
    }

    #[cfg(mobile)]
    pub(crate) fn project_native_mobile_closed<T>(
        &self,
        proxy: &ProxyRuntime,
        project: impl FnOnce(&[polaris_stats_engine::ClosedConnectionEntry]) -> T,
    ) -> Result<Option<T>, String> {
        let target = StreamTarget::new(proxy, &proxy.status());
        let epoch = target.as_ref().and_then(StreamTarget::observed_epoch);
        read_current_projection(
            || match &target {
                Some(target) => target.is_current(proxy),
                None => StreamTarget::new(proxy, &proxy.status()).is_none(),
            },
            || {
                let history = self
                    .closed_history
                    .lock()
                    .map_err(|error| error.to_string())?;
                let entries = if history.matches_source(epoch) {
                    history.entries.as_slice()
                } else {
                    &[]
                };
                Ok(Some(project(entries)))
            },
        )
    }

    /// 清空历史、构造返回快照并广播 reset；三步与 relay closed delta 共用同一 owner 临界区。
    pub(crate) fn clear_closed_history_for_host(
        &self,
        admit: impl FnOnce() -> bool,
        publish: impl FnOnce(&ConnectionsClosedSnapshot),
    ) -> Result<ConnectionsClosedSnapshot, String> {
        self.connection_lifecycle.external_commit(|| {
            if !admit() {
                return Err("API_VIEW_STALE".into());
            }
            let mut history = self
                .closed_history
                .lock()
                .map_err(|error| error.to_string())?;
            history.clear(now_ns());
            let snapshot = history.snapshot(now_ms());
            drop(history);
            publish(&snapshot);
            Ok(snapshot)
        })
    }

    /// Number of native consumers of the same activity table.
    pub(super) fn connections_subscriber_count(&self) -> usize {
        self.try_connections_subscriber_count().unwrap_or(0)
    }

    fn try_connections_subscriber_count(&self) -> Result<usize, String> {
        self.gate
            .registry
            .lock()
            .map(|registry| registry.subscriber_count(Topic::Topology))
            .map_err(|error| format!("stats registry lock: {error}"))
    }

    #[cfg(desktop)]
    pub(crate) fn attach_desktop_activity(
        self: &Arc<Self>,
        executor: &tokio::runtime::Handle,
        proxy: Arc<ProxyRuntime>,
        config: Arc<ConfigManager>,
    ) -> Result<NativeActivityLease, String> {
        self.attach_native_activity_for(NATIVE_ACTIVITY_LABEL, executor, proxy, config)
    }

    /// The separate dashboard can borrow the same worker while its own
    /// activity view is visible, including while the primary window is hidden.
    #[cfg(desktop)]
    pub(crate) fn attach_desktop_dashboard_activity(
        self: &Arc<Self>,
        executor: &tokio::runtime::Handle,
        proxy: Arc<ProxyRuntime>,
        config: Arc<ConfigManager>,
    ) -> Result<NativeActivityLease, String> {
        self.attach_native_activity_for(DESKTOP_DASHBOARD_ACTIVITY_LABEL, executor, proxy, config)
    }

    #[cfg(mobile)]
    pub(crate) fn attach_native_mobile_activity(
        self: &Arc<Self>,
        executor: &tokio::runtime::Handle,
        proxy: Arc<ProxyRuntime>,
        config: Arc<ConfigManager>,
    ) -> Result<super::NativeMobileActivityLease, String> {
        self.attach_native_activity_for(NATIVE_ACTIVITY_LABEL, executor, proxy, config)
    }

    fn attach_native_activity_for(
        self: &Arc<Self>,
        label: &'static str,
        executor: &tokio::runtime::Handle,
        proxy: Arc<ProxyRuntime>,
        config: Arc<ConfigManager>,
    ) -> Result<NativeActivityLease, String> {
        if !self.register_subscription(label, Topic::Topology)? {
            return Err("desktop activity viewer already attached".into());
        }
        self.gate.bump();
        self.ensure_connection_worker(
            || executor.clone(),
            |stop, task| {
                super::relay::run_desktop_connections_stream(
                    proxy,
                    config,
                    stop,
                    StreamGate::desktop_activity(self.gate.clone()),
                    task,
                )
            },
        );
        Ok(NativeActivityLease {
            relay: self.clone(),
            label,
        })
    }

    /// One launcher for a connection worker after its actual subscriber has
    /// registered. Supplying a process executor is not admission. Nothing is
    /// built or spawned until the existing slot and demand checks pass.
    fn ensure_connection_worker<F>(
        &self,
        executor: impl FnOnce() -> tokio::runtime::Handle,
        build: impl FnOnce(Arc<AtomicBool>, ConnectionStreamTaskContext) -> F,
    ) where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let mut slot = match self.connections.lock() {
            Ok(g) => g,
            Err(e) => {
                log::warn!("连接流 slot lock: {e}");
                return;
            }
        };
        if !should_spawn_poller(slot.is_some(), self.connections_subscriber_count()) {
            return;
        }
        // 仍持 slot 锁；上面的 registry 计数锁已随调用返回释放。此后按文档锁序进入 lifecycle→active。
        let epoch = self.connection_lifecycle.start_task(|| {
            self.active_connections
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .reset();
        });
        let stop = Arc::new(AtomicBool::new(false));
        let worker = build(
            stop.clone(),
            ConnectionStreamTaskContext {
                epoch,
                lifecycle: self.connection_lifecycle.clone(),
                active_connections: self.active_connections.clone(),
                closed_history: self.closed_history.clone(),
            },
        );
        #[cfg(any(desktop, mobile))]
        let worker = run_exclusive_worker(self.connection_worker_turn.clone(), worker);
        let handle = executor().spawn(worker);
        *slot = Some(AggregatePoller {
            stop,
            connection_epoch: Some(epoch),
            handle: handle.abort_handle(),
        });
        log::debug!("连接流 relay 已启动");
    }

    // Used by the focused stop-side admission tests; production revokes and
    // decides retirement in one transaction via revoke_connection_reads.
    #[cfg(test)]
    pub(super) fn stop_connections_stream(&self) {
        let mut slot = self.connections.lock().unwrap();
        self.retire_idle_connection_worker(&mut slot);
    }

    /// Recheck demand while holding the slot. A newly registered viewer can
    /// already rely on this worker; a later starter waits for this slot and
    /// can start a replacement if it was retired.
    fn retire_idle_connection_worker(&self, slot: &mut Option<AggregatePoller>) {
        match self.try_connections_subscriber_count() {
            Ok(0) => {}
            Ok(_) => return, // 并发 subscribe 已重新计数并依赖此 relay → 绝不停。
            Err(error) => {
                log::warn!("{error}");
                return; // A failed count does not prove absent demand.
            }
        }
        if let Some(p) = slot.take() {
            let epoch = p
                .connection_epoch
                .expect("连接流 poller 必须携带 lifecycle epoch");
            // 仍持 slot 锁；registry 计数锁已经释放。严格按 lifecycle→active 先退休并清表，随后才
            // 置协作标志与 abort。旧任务即使正处于无 await 同步区，所有共享副作用也会被 epoch 拒绝。
            self.connection_lifecycle.retire(epoch, || {
                self.active_connections
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .reset();
            });
            p.stop.store(true, Ordering::Relaxed);
            p.handle.abort();
            log::debug!("连接流 relay 已停止");
        }
    }

    /// Register the primary window with the existing native Status worker.
    #[cfg(desktop)]
    pub(crate) fn attach_desktop_stats(
        self: &Arc<Self>,
        executor: &tokio::runtime::Handle,
        proxy: Arc<ProxyRuntime>,
        config: Arc<ConfigManager>,
    ) -> Result<NativeStatsLease, String> {
        self.attach_native_stats_for(NativeViewer::Primary, executor, proxy, config)
    }

    /// Register the independent Dashboard as a viewer of the same model and
    /// once-drained mailbox. There is still exactly one native Status slot.
    #[cfg(desktop)]
    pub(crate) fn attach_desktop_dashboard_stats(
        self: &Arc<Self>,
        executor: &tokio::runtime::Handle,
        proxy: Arc<ProxyRuntime>,
        config: Arc<ConfigManager>,
    ) -> Result<NativeStatsLease, String> {
        self.attach_native_stats_for(NativeViewer::Dashboard, executor, proxy, config)
    }

    #[cfg(mobile)]
    pub(crate) fn attach_native_mobile_stats(
        self: &Arc<Self>,
        executor: &tokio::runtime::Handle,
        proxy: Arc<ProxyRuntime>,
        config: Arc<ConfigManager>,
    ) -> Result<super::NativeMobileStatsLease, String> {
        self.attach_native_stats_for(NativeViewer::Primary, executor, proxy, config)
    }

    fn attach_native_stats_for(
        self: &Arc<Self>,
        viewer: NativeViewer,
        executor: &tokio::runtime::Handle,
        proxy: Arc<ProxyRuntime>,
        config: Arc<ConfigManager>,
    ) -> Result<NativeStatsLease, String> {
        let mut slot = self
            .stats_poller
            .lock()
            .map_err(|error| error.to_string())?;
        let native_worker = self.desktop_mailbox.has_viewers();
        if slot.is_some() && !native_worker {
            return Err("stats worker already attached".into());
        }
        let id = self
            .desktop_mailbox
            .attach(viewer)
            .map_err(|error| match error {
                AttachError::Busy => "stats viewer already attached".to_string(),
                AttachError::Unavailable => "stats viewer unavailable".to_string(),
            })?;
        let lease = || NativeStatsLease {
            relay: self.clone(),
            id,
        };
        if native_worker {
            return Ok(lease());
        }
        match self.register_subscription(NATIVE_STATS_LABEL, Topic::Stats) {
            Ok(true) => {}
            other => {
                self.desktop_mailbox.detach(id);
                return Err(other
                    .err()
                    .unwrap_or_else(|| "stats viewer already registered".into()));
            }
        }
        self.gate.bump();
        let stop = Arc::new(AtomicBool::new(false));
        let visible = self.desktop_mailbox.clone();
        let frames = self.desktop_mailbox.clone();
        #[cfg(desktop)]
        let dashboard_status = self.dashboard_status.clone();
        #[cfg(not(target_os = "ios"))]
        let worker = run_stats_stream_for_host(
            proxy,
            config,
            stop.clone(),
            StreamGate::desktop_stats(self.gate.clone()),
            move || visible.worker_has_visible_viewer(id),
            move |proxy, target, generation, event| {
                if target.is_none_or(|target| target.is_current(proxy))
                    && proxy.core_generation() == generation
                {
                    let is_boundary = event.breaks_rate_series();
                    let counter_rebase = event.counter_rebase();
                    frames.publish_rate(
                        id,
                        NativeStatsReceipt { generation, event },
                        is_boundary,
                        counter_rebase,
                    );
                }
            },
            #[cfg(desktop)]
            move |observed| {
                if let Ok(mut status) = dashboard_status.lock() {
                    *status = observed.map(|(target, frame)| DashboardStatusReceipt {
                        worker: id,
                        port: target.port,
                        generation: target.generation,
                        status: DashboardCoreStatus::from_frame(frame),
                    });
                }
            },
        );
        #[cfg(target_os = "ios")]
        let worker = {
            let _ = config;
            super::relay::run_ios_stats_history_for_host(
                proxy,
                stop.clone(),
                StreamGate::desktop_stats(self.gate.clone()),
                move || visible.worker_has_visible_viewer(id),
                move |target, update| {
                    frames.publish_if_empty(
                        id,
                        NativeStatsReceipt {
                            target: target.clone(),
                            update,
                        },
                    )
                },
            )
        };
        let handle = executor.spawn(run_exclusive_worker(
            self.status_worker_turn.clone(),
            worker,
        ));
        *slot = Some(AggregatePoller {
            stop,
            connection_epoch: None,
            handle: handle.abort_handle(),
        });
        Ok(lease())
    }

    /// Use the slot lock across revocation and removal so a stale drop cannot
    /// stop a new attachment. Removing this view does not stop the Core.
    fn detach_native_stats(&self, id: LeaseId) {
        let Ok(mut slot) = self.stats_poller.lock() else {
            return;
        };
        if !self.desktop_mailbox.detach(id) {
            return;
        }
        if self.desktop_mailbox.has_viewers() {
            self.gate.bump();
            return;
        }
        self.remove_subscription(NATIVE_STATS_LABEL, Topic::Stats);
        retire_status_worker(&mut slot);
    }

    /// 当前 stats（[`Topic::Stats`]）活跃订阅者数。
    #[cfg(test)]
    pub(crate) fn stats_subscriber_count(&self) -> usize {
        self.gate
            .registry
            .lock()
            .expect("stats registry")
            .subscriber_count(Topic::Stats)
    }
}

/// Retire the current Status worker once, under the same slot lock as attach.
/// The final viewer first revokes its exact lease.
/// A successor may queue immediately, but the worker turn still serializes
/// actual upstream use until Rust has unwound the cancelled future.
fn retire_status_worker(slot: &mut MutexGuard<'_, Option<AggregatePoller>>) -> bool {
    let Some(poller) = slot.take() else {
        return false;
    };
    debug_assert!(poller.connection_epoch.is_none());
    poller.stop.store(true, Ordering::Relaxed);
    poller.handle.abort();
    true
}

/// Window detach can abort without blocking its event loop. The replacement
/// worker may be queued immediately, but cannot poll its source
/// until Rust drops the retiring source future.
#[cfg(any(desktop, mobile))]
pub(super) async fn run_exclusive_worker(
    turn: Arc<tokio::sync::Mutex<()>>,
    work: impl std::future::Future<Output = ()> + Send,
) {
    let _guard = turn.lock().await;
    work.await;
}

/// relay spawn 决策（两条流的 `ensure_*` 共用；**须在 slot 锁下**求值）。
///
/// 两个否决条件：
/// - `slot_occupied`：已在跑 → 幂等 no-op（单例）。
/// - `subscriber_count == 0`：**TOCTOU 闸门**，与 `stop_*_poller` 的锁内复查对称。registry 插入与
///   ensure 分属两把锁、中间无守卫，故存在：T1 subscribe 插入（count=1）→ T2 unsubscribe 跑完
///   （count=0；此刻 slot 仍 None → stop 是 no-op）→ T1 才 ensure → 起一条**零订阅者的 relay**。
///   此后无人再触发 stop（退订路径已走完）→ 上游流永久开着 + 无人消费的 emit。
///   前端实况触发器：`ConnectionsScreen` 的订阅 effect 依赖 `[paused]`，暂停切换即快速退订+重订；
///   React StrictMode 的双挂载同理。
pub(super) fn should_spawn_poller(slot_occupied: bool, subscriber_count: usize) -> bool {
    !slot_occupied && subscriber_count > 0
}
