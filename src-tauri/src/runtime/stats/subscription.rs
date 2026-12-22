//! topic 订阅注册与快照：[`StatsRelay`]（`State`-managed 单实例）持每窗口 topic 记账、
//! 两条 relay 的单例槽位，以及两张共享表（活动连接表 / 已结束历史环）。
//!
//! 订阅集的增减即两条流的起停判据：[`should_spawn_poller`] 在 slot 锁下裁决 spawn，
//! `stop_*_stream` 在同一把锁下复查订阅计数。topic 字面量校验（[`parse_topic`]）与
//! 订阅准入（[`accepts_stats_subscription`]）两个纯判定同域。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use tauri::AppHandle;

#[cfg(all(desktop, any(test, feature = "slint-desktop-host")))]
use super::desktop_mailbox::{AttachError, DesktopMailbox, LeaseId};
#[cfg(all(desktop, any(test, feature = "slint-desktop-host")))]
use super::relay::run_stats_stream_for_host;
#[cfg(all(desktop, any(test, feature = "slint-desktop-host")))]
use super::source::StatsEvent;

use polaris_stats_engine::{
    ConnectionsAggregate, ConnectionsClosedSnapshot, ConnectionsClosedUpdate, StatsAggregator,
    SubscriptionToken, Topic,
};

use crate::events::{broadcast, channel::EVENT_CONNECTIONS_CLOSED};
use crate::runtime::config::ConfigManager;
use crate::runtime::proxy::ProxyRuntime;

use super::gate::{StreamGate, StreamGateState};
use super::projection::ClosedHistory;
use super::relay::{
    broadcast_stream_event, now_ms, now_ns, run_connections_stream, run_stats_stream,
    ConnectionStreamTaskContext,
};
use super::source::StreamTarget;
use super::MAIN_WINDOW_LABEL;

/// 一条运行中的后台 relay 任务（单例槽位的内容物）。
///
/// 名字留作 `AggregatePoller` 是历史沿革（最早只有 aggregate 一条，且是轮询）；现在两个使用者
/// 都是长驻流 —— **连接流**（[`run_connections_stream`]）与 **Status 流**（[`run_stats_stream`]），
/// 结构本身与「轮询」无关 —— 只是「停机标志 + 任务句柄」。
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
    detail_generation: u64,
    aggregate_baseline_due: bool,
    detail_baseline_due: bool,
}

/// 连接流任务跨 spawn/abort 存活的唯一归属 owner。
///
/// `current_epoch` 把共享活动表、已结束历史写入与四类事件归到唯一任务；`detail_generation` 则给
/// 每个真正会发出的 reset 数据集分配跨任务单调编号；`aggregate_baseline_due` 是只能由当前任务
/// 消费的订阅边沿。任务局部 [`super::projection::PendingDetailUpdate`] 只保存 owner 注入的当前编号
/// 和该代 sequence，不再自造 generation。
///
/// # 锁序与线性化
///
/// 固定锁序是：连接 slot →（短暂按 subs → registry 撤销或读取 registry，随后释放）→
/// **本锁** → active table → closed history。
/// relay 任务只走本锁 → active → closed；外部 closed snapshot/clear 走本锁 → closed。投影命令只取
/// active，绝不反向再取本锁；subscribe/command 进入 external commit 前也不持 registry 或 slot。
/// 因此 start/retire 能在同一个临界区完成「换 epoch + 清活动表」，旧任务也只能经 [`Self::commit`]
/// 在当前 epoch 下修改共享表或 emit。closed history 按产品契约跨任务保留，start/retire 从不清它。
///
/// emit 闭包也刻意在本锁内同步执行：`broadcast` 只是 Tauri `AppHandle::emit` 的同步序列化/入队，
/// 不跨 `.await`，也不会同步回入 Rust command；持锁到 emit 返回是封住“最后一次 compare 后、真正
/// 发帧前被 retire 插队”的必要线性化边界。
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

    /// 记一笔“新 aggregate 订阅者欠基线”的边沿；请求者不是 relay task，故无需 epoch。
    /// 每次 aggregate 订阅都置，不只 0→1：第二个订阅者同样没有基线；重复置只合并成一笔。
    pub(super) fn request_aggregate_baseline(&self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .aggregate_baseline_due = true;
    }

    /// 当前 task 取走 aggregate 基线边沿。必须先判 epoch 再清标志，stale task 不能偷走新任务的账。
    pub(super) fn consume_aggregate_baseline(&self, epoch: u64) -> Option<bool> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.current_epoch != epoch {
            return None;
        }
        Some(std::mem::take(&mut state.aggregate_baseline_due))
    }

    /// Preserve a successful detail subscription edge even when watch coalesces off/on.
    pub(super) fn request_detail_baseline(&self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .detail_baseline_due = true;
    }

    pub(super) fn consume_detail_baseline(&self, epoch: u64) -> Option<bool> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.current_epoch != epoch {
            return None;
        }
        Some(std::mem::take(&mut state.detail_baseline_due))
    }

    /// 给当前任务分配下一代 detail reset；非当前任务无权推进全局编号。
    pub(super) fn next_detail_generation(&self, epoch: u64) -> Option<u64> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.current_epoch != epoch {
            return None;
        }
        Some(Self::next_nonzero(&mut state.detail_generation))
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
}

impl ActiveConnections {
    pub(super) fn reset(&mut self) {
        self.table.reset();
        self.snapshot_generation = None;
    }

    pub(super) fn project_topology(
        &self,
        query: &str,
        slots: usize,
        generation: u64,
    ) -> Option<ConnectionsAggregate> {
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
    if generation == 0 || !is_current(generation) {
        return Ok(None);
    }
    let Some(aggregate) = project()? else {
        return Ok(None);
    };
    Ok(is_current(generation).then_some(aggregate))
}

/// stats 运行时（`State`-managed，单实例）。
pub struct StatsRelay {
    /// 降流门态（订阅注册表 + 门变更信号）；与两条 relay `Arc` 共享。
    pub(super) gate: Arc<StreamGateState>,
    /// 每窗口订阅记账（key = window label + topic，value = Subscription）。
    /// Polaris 按 webContents.sender 记账；Tauri 按 webview label 记账（窗口关闭时清理）。
    pub(super) subs: Mutex<Vec<(String, Topic, SubscriptionToken)>>,
    /// 连接长驻流 relay（`Some` = 在跑）。**aggregate / detail / closed 共用这一条**
    /// （三者来自同一事件流，见 [`run_connections_stream`]）——
    /// 此前是两个各自轮询的独立槽位。
    pub(super) connections: Mutex<Option<AggregatePoller>>,
    /// 连接流维护的完整活动表。连接导航从中导出有界排名；首页按画布槽位请求主要/最近目标投影，
    /// 搜索同样先过滤再投影，三者共用此表而不复制第二份长驻 host 索引。
    active_connections: Arc<Mutex<ActiveConnections>>,
    /// 已结束连接独立历史环；命令清空与连接流写入共享。
    closed_history: Arc<Mutex<ClosedHistory>>,
    /// 连接任务 epoch + detail generation 的跨任务唯一 owner。
    pub(super) connection_lifecycle: Arc<ConnectionStreamLifecycle>,
    /// stats topic（上下行速率 + 累计 + 连接数）的 `SubscribeStatus` 长驻流 relay（`Some` = 在跑）。
    pub(super) stats_poller: Mutex<Option<AggregatePoller>>,
    #[cfg(all(desktop, any(test, feature = "slint-desktop-host")))]
    desktop_mailbox: Arc<DesktopMailbox<DesktopStatsReceipt>>,
    /// Slot retirement revokes delivery immediately; cancellation of the
    /// asynchronous source may finish later. Serialize both adapters until
    /// the retiring source has actually unwound.
    #[cfg(desktop)]
    status_worker_turn: Arc<tokio::sync::Mutex<()>>,
    // Independent of Status: the successor cannot poll its source until the
    // cancelled connection future drops the preceding source.
    #[cfg(desktop)]
    pub(super) connection_worker_turn: Arc<tokio::sync::Mutex<()>>,
}

#[cfg(all(desktop, any(test, feature = "slint-desktop-host")))]
const DESKTOP_STATS_LABEL: &str = "::desktop-native-status";

/// Keep even a sample-less native receipt tied to the owner that produced it.
/// The compatibility wire continues to carry only the original StatsEvent.
#[cfg(all(desktop, any(test, feature = "slint-desktop-host")))]
struct DesktopStatsReceipt {
    generation: u64,
    event: StatsEvent,
}

#[cfg(all(desktop, feature = "slint-desktop-host"))]
impl DesktopStatsReceipt {
    fn into_current_event(self, current_generation: u64) -> Option<StatsEvent> {
        (self.generation == current_generation).then_some(self.event)
    }
}

/// The UI owns the lease, not the Core process or the status relay registry.
#[cfg(all(desktop, any(test, feature = "slint-desktop-host")))]
pub(crate) struct DesktopStatsLease {
    relay: Arc<StatsRelay>,
    id: LeaseId,
}

#[cfg(all(desktop, any(test, feature = "slint-desktop-host")))]
impl DesktopStatsLease {
    pub(crate) fn set_visible(&self, visible: bool) {
        if self.relay.desktop_mailbox.set_visible(self.id, visible) {
            self.relay.gate.bump();
        }
    }

    #[cfg(feature = "slint-desktop-host")]
    pub(crate) fn set_home_visible(&self, visible: bool) {
        let _ = self.relay.desktop_mailbox.set_home_visible(self.id, visible);
    }

    /// This is the same mailbox drained by the compatibility JSON endpoint.
    /// Return only the observed timing and measured rates, not counters/IDs.
    #[cfg(feature = "slint-desktop-host")]
    pub(crate) fn take_rate_observation(
        &self,
        current_generation: impl FnOnce() -> u64,
    ) -> Option<crate::slint_desktop::SlintRateObservation> {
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
            } => crate::slint_desktop::SlintRateObservation::from_timing(
                traffic_sample
                    .as_ref()
                    .map(|sample| sample.desktop_timing()),
                (stats.upload_speed, stats.download_speed),
                boundary_before,
                counter_rebase,
            ),
            StatsEvent::Snapshot(_) => crate::slint_desktop::SlintRateObservation::from_timing(
                None,
                (0, 0),
                boundary_before,
                counter_rebase,
            ),
        })
    }

    /// Called from the UI event loop; the relay worker only publishes to the bounded mailbox.
    pub(crate) fn take_latest(&self) -> Result<Option<serde_json::Value>, serde_json::Error> {
        self.relay
            .desktop_mailbox
            .take_latest(self.id)
            .map(|receipt| serde_json::to_value(receipt.event))
            .transpose()
    }
}

#[cfg(all(desktop, any(test, feature = "slint-desktop-host")))]
impl Drop for DesktopStatsLease {
    fn drop(&mut self) {
        self.relay.detach_desktop_stats(self.id);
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
            #[cfg(all(desktop, any(test, feature = "slint-desktop-host")))]
            desktop_mailbox: Arc::new(DesktopMailbox::default()),
            #[cfg(desktop)]
            status_worker_turn: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(desktop)]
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
        // The two host adapters cannot own the one Status worker concurrently.
        #[cfg(all(desktop, any(test, feature = "slint-desktop-host")))]
        if topic == Topic::Stats
            && subs.iter().any(|(label, registered, _)| {
                *registered == Topic::Stats
                    && ((label == DESKTOP_STATS_LABEL) != (window_label == DESKTOP_STATS_LABEL))
            })
        {
            return Err("stats relay is owned by another host".into());
        }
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

    /// 订阅某 topic（上游 `stats:subscribe`）。非法 topic 静默忽略（不抛，避免 promise reject 噪音）。
    ///
    /// **非主窗的订阅一律拒绝 + 告警**（见 [`accepts_stats_subscription`]）。
    ///
    /// 订阅任一 topic → 起对应的后台 relay（单例幂等）。
    pub fn subscribe(
        &self,
        app: &AppHandle,
        proxy: Arc<ProxyRuntime>,
        config: Arc<ConfigManager>,
        window_label: &str,
        topic_str: &str,
    ) {
        let Some(topic) = parse_topic(topic_str) else {
            return;
        };
        if !accepts_stats_subscription(window_label) {
            log::warn!(
                "拒绝来自非主窗（label={window_label}）的 stats 订阅（topic={topic_str}）：\
                 降流门的可见性只看主窗，该窗的订阅会在主窗隐藏时被整体 park 掉 = 永远收不到帧。\
                 要给非主窗供数，须先把可见性判据从「主窗可见」改成「任一订阅窗可见」"
            );
            return;
        }
        match self.register_subscription(window_label, topic) {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                log::warn!("{error}");
                return;
            }
        }
        // 新的排名聚合订阅者手上没有任何基线 → 记一笔边沿，由连接流任务在下一轮兑现（见该字段文档）。
        // 必须在 bump 之前置：bump 会立刻唤醒流任务，先 bump 后置就有一轮读不到这笔账。
        if topic == Topic::Connections {
            self.connection_lifecycle.request_aggregate_baseline();
        }
        if topic == Topic::Detail {
            self.connection_lifecycle.request_detail_baseline();
        }
        // 订阅集变了 → 唤醒该 topic 已在跑但正断流待命的 relay（无订阅时停在门上的那条腿）。
        self.gate.bump();
        // 数据面 relay（订阅即起，内部按核起停自适应）：
        // - aggregate（排名聚合）、topology（首页流向信号）、detail（活动）、closed（已结束）→
        //   **同一条**连接长驻流，见 [`run_connections_stream`]）；
        // - stats → `SubscribeStatus` 长驻流（EVENT_STATS_UPDATED，见 [`run_stats_stream`]）。
        // 全部 topic 必须覆盖：漏一条即对应视图永不收帧。
        if topic == Topic::Closed {
            self.emit_closed_snapshot(app, &proxy);
        }
        match topic {
            Topic::Connections | Topic::Topology | Topic::Detail | Topic::Closed => {
                self.ensure_connections_stream(app, proxy, config)
            }
            Topic::Stats => self.ensure_stats_stream(app, proxy, config),
        }
    }

    /// 退订某 topic（上游 `stats:unsubscribe`）。无匹配为 no-op。
    /// 该 topic 的订阅者归零 → 停对应的后台 relay。
    pub fn unsubscribe(&self, window_label: &str, topic_str: &str) {
        let Some(topic) = parse_topic(topic_str) else {
            return;
        };
        self.remove_subscription(window_label, topic);
        if topic == Topic::Stats && self.stats_subscriber_count() == 0 {
            self.stop_stats_stream();
        }
    }

    fn remove_subscription(&self, window_label: &str, topic: Topic) {
        let removed = match topic {
            Topic::Connections | Topic::Topology | Topic::Detail | Topic::Closed => {
                self.revoke_connection_reads(window_label, Some(topic))
            }
            Topic::Stats => self.remove_subscriptions(window_label, Some(topic)),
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
    fn remove_subscriptions(
        &self,
        window_label: &str,
        only_topic: Option<Topic>,
    ) -> Result<bool, String> {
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
        subs.retain(|(label, topic, token)| {
            if label != window_label || only_topic.is_some_and(|only| only != *topic) {
                return true;
            }
            registry.unsubscribe(*topic, *token);
            changed = true;
            false
        });
        Ok(changed)
    }

    /// Revoke Web connection receipts and decide retirement under one slot
    /// guard. A slot-based successor cannot observe a still-running worker
    /// between the old token's removal and its retirement decision.
    fn revoke_connection_reads(
        &self,
        window_label: &str,
        only_topic: Option<Topic>,
    ) -> Result<bool, String> {
        let mut slot = match self.connections.lock() {
            Ok(slot) => slot,
            Err(error) => {
                // Keep clearing receipts even if the worker slot is poisoned.
                log::warn!("连接流 slot lock: {error}");
                return self.remove_subscriptions(window_label, only_topic);
            }
        };
        let changed = self.remove_subscriptions(window_label, only_topic)?;
        self.retire_idle_connection_worker(&mut slot);
        Ok(changed)
    }

    /// 窗口关闭：清该窗口全部订阅（Polaris registry 兜底防泄漏）+ aggregate 归零则停 relay。
    pub fn clear_window(&self, window_label: &str) {
        if let Err(error) = self.revoke_connection_reads(window_label, None) {
            log::warn!("{error}");
            return;
        }
        self.gate.bump();
        if self.stats_subscriber_count() == 0 {
            self.stop_stats_stream();
        }
    }

    /// 建窗成功后的生命周期接线。与 [`Self::mark_main_window_destroying`] 成对，只由主窗所有者调用。
    pub fn mark_main_window_created(&self) {
        self.gate.mark_main_window_created();
    }

    /// 销毁调用前的生命周期接线。它不清订阅；订阅只在 destroy 成功后提交清理，失败时仍可继续使用。
    pub fn mark_main_window_destroying(&self) {
        self.gate.mark_main_window_destroying();
    }

    /// 按窗口实况刷新可见性 → 降流门（Polaris stats-worker 据此门控 connectionsStreamOn）。
    ///
    /// 由 `lib.rs` 的三个显隐写入点调（`WindowEvent::Focused` / 收托盘 `hide()` 后 / 单实例唤起
    /// `show()` 后）—— `Focused` 那处**不取 focused 的值**（失焦 ≠ 隐藏），只把它当「显隐可能刚变」
    /// 的即时触发器，真值一律经 [`probe_main_window_visible`](super::probe_main_window_visible) 回读窗口实况；变了即 bump 门代次 →
    /// 等在门上的 relay 立刻醒（恢复不等兜底周期）。
    ///
    /// 回读经 [`StreamGateState::spawn_visibility_refresh`] 投给主线程执行 —— 本方法在主线程被调用时
    /// 该闭包内联跑完，等价于同步回读；从别的线程调也不会阻塞（见 [`VisibilityCache`](super::gate::VisibilityCache)）。
    /// 托盘那条显隐路径（`tray/window.rs` 的 `hide()` / `show()`）没有写入点，靠 relay 的兜底刷新覆盖。
    pub fn refresh_window_visible(&self, app: &AppHandle) {
        self.gate.spawn_visibility_refresh(app);
    }

    #[cfg(target_os = "ios")]
    pub(crate) fn set_ios_stats_foreground(&self, foreground: bool) {
        self.gate.set_ios_stats_foreground(foreground);
    }

    /// 主窗可见性缓存的**只读**取值（非阻塞：一次原子 load + 顺带投递一次主线程刷新）。
    ///
    /// 降流门之外的第二个消费方：C16 自动轻量模式的后端闲置巡检（`crate::idle_lightweight`）。
    /// 让它读**这一份**缓存而不是自己回读窗口，一是不必再摊一份「非主线程回读会阻塞」的风险，
    /// 二是两处显隐真值恒一致。代价是最多落后一拍（调用方各自的巡检周期）—— 轻量巡检据此在真正
    /// 销毁前还会在主线程上做一次新鲜复核，见其 `enter_lightweight_if_still_hidden`。
    #[must_use]
    pub fn window_visible(&self, app: &AppHandle) -> bool {
        self.gate.cached_window_visible(app)
    }

    /// 在完整活动连接表上先过滤、再按首页实际画布槽位投影；返回载荷只随槽位增长。
    pub fn project_topology(
        &self,
        proxy: &ProxyRuntime,
        query: &str,
        slots: usize,
        generation: u64,
    ) -> Result<Option<ConnectionsAggregate>, String> {
        let project = || match self.active_connections.lock() {
            Ok(active) => Ok(active.project_topology(query, slots, generation)),
            Err(error) => {
                log::warn!("活动连接流向投影 lock: {error}");
                Err(format!("活动连接数据暂不可用：{error}"))
            }
        };
        #[cfg(desktop)]
        {
            // Separate observations: never invert the relay's table -> Core
            // order. Status is read and released before the generation guard.
            read_current_activity(
                generation,
                |generation| {
                    proxy.core_running()
                        && proxy.with_idle_core_generation(generation, || ()).is_some()
                },
                project,
            )
        }
        #[cfg(not(desktop))]
        {
            // iOS observed extension sessions own their distinct admission.
            let _ = proxy;
            project()
        }
    }

    /// 清空历史、构造返回快照并广播 reset；三步与 relay closed delta 共用同一 owner 临界区。
    pub fn clear_closed_history(&self, app: &AppHandle) -> ConnectionsClosedSnapshot {
        self.connection_lifecycle.external_commit(|| {
            let snapshot = match self.closed_history.lock() {
                Ok(mut history) => {
                    history.clear(now_ns());
                    history.snapshot(now_ms())
                }
                Err(error) => {
                    log::warn!("已结束连接历史 lock: {error}");
                    ConnectionsClosedSnapshot {
                        connections: Vec::new(),
                        at: now_ms(),
                    }
                }
            };
            broadcast(
                app,
                EVENT_CONNECTIONS_CLOSED,
                ConnectionsClosedUpdate {
                    reset: true,
                    connections: Vec::new(),
                    removed_ids: Vec::new(),
                    at: snapshot.at,
                },
            );
            snapshot
        })
    }

    /// 新 closed 订阅者的即时 reset；读取 snapshot 与 emit 不允许 relay delta 插入其间。
    fn emit_closed_snapshot(&self, app: &AppHandle, proxy: &ProxyRuntime) {
        self.connection_lifecycle.external_commit(|| {
            let at = now_ms();
            let target = StreamTarget::new(proxy, &proxy.status());
            let epoch = target.as_ref().and_then(StreamTarget::observed_epoch);
            let update = self
                .closed_history
                .lock()
                .map(|history| history.update_snapshot_for_source(at, epoch))
                .unwrap_or(ConnectionsClosedUpdate {
                    reset: true,
                    connections: Vec::new(),
                    removed_ids: Vec::new(),
                    at,
                });
            let event = EVENT_CONNECTIONS_CLOSED;
            if let Some(target) = target {
                broadcast_stream_event(app, proxy, &target, event, update);
            } else {
                broadcast(app, event, update);
            }
        });
    }

    /// 连接流的活跃订阅者数 = **四条需求之和**（aggregate + topology + detail + closed）。
    ///
    /// 求和而非取 max/任一：`== 0` 恰好表达四条需求都没人消费。漏掉 `topology` 会在「只开着首页」
    /// 时把整条连接流停掉，首页拓扑随即冻结且无任何报错。
    pub(super) fn connections_subscriber_count(&self) -> usize {
        self.try_connections_subscriber_count().unwrap_or(0)
    }

    fn try_connections_subscriber_count(&self) -> Result<usize, String> {
        self.gate
            .registry
            .lock()
            .map(|r| {
                r.subscriber_count(Topic::Connections)
                    + r.subscriber_count(Topic::Topology)
                    + r.subscriber_count(Topic::Detail)
                    + r.subscriber_count(Topic::Closed)
            })
            .map_err(|error| format!("stats registry lock: {error}"))
    }

    /// 确保连接长驻流 relay 在跑（单例 + TOCTOU 闸门，见 [`should_spawn_poller`]）。
    fn ensure_connections_stream(
        &self,
        app: &AppHandle,
        proxy: Arc<ProxyRuntime>,
        config: Arc<ConfigManager>,
    ) {
        self.ensure_connection_worker(
            || tauri::async_runtime::handle().inner().clone(),
            |stop, task| {
                run_connections_stream(
                    app.clone(),
                    proxy,
                    config,
                    stop,
                    StreamGate::connections(self.gate.clone()),
                    task,
                )
            },
        );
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
        #[cfg(desktop)]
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

    /// Recheck demand while holding the slot. A same-Web registration can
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

    /// Start one Status stream on the native host's existing executor. Both adapters
    /// share the slot, subscription registry and upstream rate/timing implementation.
    #[cfg(all(desktop, any(test, feature = "slint-desktop-host")))]
    pub(crate) fn attach_desktop_stats(
        self: &Arc<Self>,
        executor: &tokio::runtime::Handle,
        proxy: Arc<ProxyRuntime>,
        config: Arc<ConfigManager>,
    ) -> Result<DesktopStatsLease, String> {
        let mut slot = self
            .stats_poller
            .lock()
            .map_err(|error| error.to_string())?;
        if slot.is_some() {
            return Err("stats worker already attached".into());
        }
        let id = self.desktop_mailbox.attach().map_err(|error| match error {
            AttachError::Busy => "stats viewer already attached".to_string(),
            AttachError::Unavailable => "stats viewer unavailable".to_string(),
        })?;
        match self.register_subscription(DESKTOP_STATS_LABEL, Topic::Stats) {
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
        let worker = run_stats_stream_for_host(
            proxy,
            config,
            stop.clone(),
            StreamGate::desktop_stats(self.gate.clone()),
            move || visible.is_visible(id),
            move |proxy, target, generation, event| {
                if target.is_none_or(|target| target.is_current(proxy))
                    && proxy.core_generation() == generation
                {
                    let is_boundary = event.breaks_rate_series();
                    let counter_rebase = event.counter_rebase();
                    frames.publish_rate(
                        id,
                        DesktopStatsReceipt { generation, event },
                        is_boundary,
                        counter_rebase,
                    );
                }
            },
        );
        let handle = executor.spawn(run_exclusive_worker(
            self.status_worker_turn.clone(),
            worker,
        ));
        *slot = Some(AggregatePoller {
            stop,
            connection_epoch: None,
            handle: handle.abort_handle(),
        });
        Ok(DesktopStatsLease {
            relay: self.clone(),
            id,
        })
    }

    /// Use the slot lock across revocation and removal so a stale drop cannot
    /// stop a new attachment. Removing this view does not stop the Core.
    #[cfg(all(desktop, any(test, feature = "slint-desktop-host")))]
    fn detach_desktop_stats(&self, id: LeaseId) {
        let Ok(mut slot) = self.stats_poller.lock() else {
            return;
        };
        if !self.desktop_mailbox.detach(id) {
            return;
        }
        self.remove_subscription(DESKTOP_STATS_LABEL, Topic::Stats);
        retire_status_worker(&mut slot);
    }

    /// Observable verification of the one Status worker's registered viewers.
    #[cfg(all(desktop, feature = "slint-desktop-host"))]
    pub(crate) fn slint_viewer_count(&self) -> usize {
        self.stats_subscriber_count()
    }

    /// 当前 stats（[`Topic::Stats`]）活跃订阅者数。
    pub(super) fn stats_subscriber_count(&self) -> usize {
        self.try_stats_subscriber_count().unwrap_or(0)
    }

    fn try_stats_subscriber_count(&self) -> Result<usize, String> {
        self.gate
            .registry
            .lock()
            .map(|r| r.subscriber_count(Topic::Stats))
            .map_err(|error| format!("stats registry lock: {error}"))
    }

    /// 确保 stats（Status 流）relay 在跑（单例 + TOCTOU 闸门，见 [`should_spawn_poller`]）。
    fn ensure_stats_stream(
        &self,
        app: &AppHandle,
        proxy: Arc<ProxyRuntime>,
        config: Arc<ConfigManager>,
    ) {
        let mut slot = match self.stats_poller.lock() {
            Ok(g) => g,
            Err(e) => {
                log::warn!("stats relay slot lock: {e}");
                return;
            }
        };
        if !should_spawn_poller(slot.is_some(), self.stats_subscriber_count()) {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let worker = run_stats_stream(
            app.clone(),
            proxy,
            config,
            stop.clone(),
            StreamGate::stats(self.gate.clone()),
        );
        #[cfg(desktop)]
        let worker = run_exclusive_worker(self.status_worker_turn.clone(), worker);
        let handle = tauri::async_runtime::spawn(worker);
        *slot = Some(AggregatePoller {
            stop,
            connection_epoch: None,
            handle: handle.inner().abort_handle(),
        });
        log::debug!("stats relay 已启动");
    }

    /// 停 stats relay（set stop + abort；无则 no-op）。
    ///
    /// TOCTOU 闸门：**slot 锁下**重校订阅计数（与 [`Self::ensure_stats_stream`] 互斥）——同连接流的
    /// liveness gap（订阅计数与 relay slot 两把锁非原子）。取 slot 后、abort 前锁内复查：仍有订阅则不停。
    pub(super) fn stop_stats_stream(&self) {
        let mut slot = match self.stats_poller.lock() {
            Ok(g) => g,
            Err(e) => {
                log::warn!("stats relay slot lock: {e}");
                return;
            }
        };
        // An unreadable registry is not proof that no one owns this worker.
        match self.try_stats_subscriber_count() {
            Ok(0) => {}
            Ok(_) => return,
            Err(error) => {
                log::warn!("{error}");
                return;
            }
        }
        if retire_status_worker(&mut slot) {
            log::debug!("stats relay 已停止");
        }
    }
}

/// Retire the current Status worker once, under the same slot lock as attach.
/// Each host first revokes its own delivery (web subscriptions or exact lease).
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
#[cfg(desktop)]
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

/// 纯判定：该 window label 的 stats 订阅能否被接受。
///
/// **只有主窗**（[`MAIN_WINDOW_LABEL`]）可订阅。降流门的可见性判据只看主窗
/// （[`probe_main_window_visible`](super::probe_main_window_visible)），故任何非主窗的订阅都会在主窗隐藏时被整体 park 掉 ——
/// 「注册了但永远收不到帧」，而且是**静默**的（订阅计数正常、relay 也在跑，只是门永远关着）。
///
/// 当前托盘浮层（独立 label 的 `tray.html`）不订阅任何 topic，故这条闸今天是空跑。
/// 它存在是为了让**将来**给非主窗接订阅的人立刻撞墙并看到日志，而不是上线后表现为
/// 「浮层数据时有时无」——那种缺陷要从可见性门一路倒推回来才找得到。
///
/// **拒绝而不是「接受 + 告警」**：接受等于把一条结构性饿死的订阅登记进注册表，
/// 表现为间歇性缺数据（主窗可见时又好了），比彻底不出数难查得多。
pub(super) fn accepts_stats_subscription(label: &str) -> bool {
    label == MAIN_WINDOW_LABEL
}

/// topic 字面量校验：只接受 stats | aggregate | topology | detail | closed。
///
/// `"topology"` 与 `"aggregate"` **必须映到两个不同的 [`Topic`]**：前者是首页那声「完整活动表变了」，
/// 后者是排名页的 Top-N 聚合载荷。映成同一个就等于把本拆分整个抵消掉（首页在场 ⇒ 聚合永远在算）。
pub(super) fn parse_topic(s: &str) -> Option<Topic> {
    match s {
        "stats" => Some(Topic::Stats),
        "aggregate" => Some(Topic::Connections),
        "topology" => Some(Topic::Topology),
        "detail" => Some(Topic::Detail),
        "closed" => Some(Topic::Closed),
        _ => None,
    }
}
