//! Shared connection census and traffic Status workers for native views.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "ios")]
use polaris_ios_services::{read_traffic_history, IosTrafficHistoryCursor};
#[cfg(any(not(target_os = "android"), test))]
use polaris_singbox_grpc::daemon;
#[cfg(desktop)]
use polaris_stats_engine::SingBoxStatus;
#[cfg(any(
    test,
    all(desktop, debug_assertions, feature = "native-production-verification")
))]
use polaris_stats_engine::{
    aggregate_connections_with_topn, aggregate_signature, trim_connection, ConnectionEntry,
    ConnectionsAggregate, CONNECTION_RANKING_LIMIT,
};
#[cfg(not(target_os = "android"))]
use polaris_stats_engine::{ConnectionEventType, SingBoxConnectionEvent, SingBoxConnectionEvents};
#[cfg(any(not(target_os = "android"), test))]
use polaris_stats_engine::{SingBoxConnection, SingBoxProcessInfo};
#[cfg(any(not(target_os = "ios"), test))]
use polaris_stats_engine::{StatsAggregator, TrafficStats};

use crate::runtime::config::ConfigManager;
use crate::runtime::proxy::ProxyRuntime;

use super::gate::StreamGate;
use super::projection::{ClosedHistory, PendingConnectionSnapshot};
use super::source;
#[cfg(not(target_os = "ios"))]
use super::source::StatsEvent;
use super::source::{ConnectionFrame, ConnectionStreamFailure};
use super::subscription::{
    ActiveConnections, ConnectionStreamLifecycle, SnapshotProblem, SnapshotSource,
};
use super::PARK_RECHECK_INTERVAL;

/// gRPC `daemon::Connection` → stats-engine `ConnectionEntry`（复用 [`trim_connection`] 的裁剪，
/// 不另写一份 host/IP 拆分逻辑）。
#[cfg(any(
    test,
    all(desktop, debug_assertions, feature = "native-production-verification")
))]
pub(super) fn daemon_conn_to_entry(c: &daemon::Connection) -> ConnectionEntry {
    trim_connection(&daemon_conn_to_engine(c))
}

/// prost `daemon::Connection` → 纯逻辑层 [`SingBoxConnection`]。
///
/// 长驻流要把整条连接喂进
/// [`polaris_stats_engine::StatsAggregator`]（它按 id 维护连接表、按 delta 累加字节），不能像轮询那样拿到就 trim ——
/// trim 是有损的（丢 `closed_at` / 只留展示字段），trim 完就没法再判幽灵、也没法累加。
///
/// Legacy JSON keeps its established fields. The native dashboard reads
/// additional metadata from the same desktop frame under its privacy grant.
/// The inbound tag also identifies and excludes the App's probe connections.
#[cfg(any(not(target_os = "android"), test))]
fn daemon_conn_to_engine(c: &daemon::Connection) -> SingBoxConnection {
    let process_path = c
        .process_info
        .as_ref()
        .map(|p| p.process_path.clone())
        .unwrap_or_default();
    SingBoxConnection {
        id: c.id.clone(),
        inbound: c.inbound.clone(),
        inbound_type: c.inbound_type.clone(),
        #[cfg(desktop)]
        ip_version: c.ip_version,
        #[cfg(desktop)]
        protocol: c.protocol.clone(),
        #[cfg(desktop)]
        user: c.user.clone(),
        #[cfg(desktop)]
        from_outbound: c.from_outbound.clone(),
        #[cfg(desktop)]
        outbound: c.outbound.clone(),
        #[cfg(desktop)]
        outbound_type: c.outbound_type.clone(),
        network: c.network.clone(),
        source: c.source.clone(),
        destination: c.destination.clone(),
        domain: c.domain.clone(),
        created_at: c.created_at,
        closed_at: c.closed_at,
        uplink_total: c.uplink_total,
        downlink_total: c.downlink_total,
        rule: c.rule.clone(),
        chain_list: c.chain_list.clone(),
        process_info: SingBoxProcessInfo {
            #[cfg(desktop)]
            process_id: c.process_info.as_ref().map_or(0, |info| info.process_id),
            #[cfg(desktop)]
            user_name: c
                .process_info
                .as_ref()
                .map(|info| info.user_name.clone())
                .unwrap_or_default(),
            process_path,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// prost `daemon::ConnectionEvents` 帧 → 纯逻辑层 [`SingBoxConnectionEvents`]。
///
/// `type` 是 proto enum（`NEW=0 / UPDATE=1 / CLOSED=2`），prost 生成成 `i32`。
/// **未知值兜底成 `New`**：proto3 的开放枚举语义 —— 新核加了事件类型而旧客户端不认时，
/// 当 NEW 处理最多是多一条连接（还会被 `closed_at` 幽灵过滤兜一道），当 CLOSED 处理则会
/// **误删一条活连接**。兜底方向选不伤表的那侧。
#[cfg(not(target_os = "android"))]
pub(crate) fn daemon_events_to_engine(ev: &daemon::ConnectionEvents) -> SingBoxConnectionEvents {
    SingBoxConnectionEvents {
        reset: ev.reset,
        events: ev
            .events
            .iter()
            .map(|e| SingBoxConnectionEvent {
                kind: match e.r#type {
                    x if x == daemon::ConnectionEventType::Update as i32 => {
                        ConnectionEventType::Update
                    }
                    x if x == daemon::ConnectionEventType::Closed as i32 => {
                        ConnectionEventType::Closed
                    }
                    _ => ConnectionEventType::New,
                },
                id: e.id.clone(),
                connection: e.connection.as_ref().map(daemon_conn_to_engine),
                uplink_delta: e.uplink_delta,
                downlink_delta: e.downlink_delta,
                closed_at: e.closed_at,
            })
            .collect(),
    }
}

/// 连接快照 → 拓扑聚合（首帧全量含历史环死连接，按 `closed_at>0` 过滤）。
///
/// 单次快照检查使用，正式界面从长驻连接表读取排行。
#[cfg(any(
    test,
    all(desktop, debug_assertions, feature = "native-production-verification")
))]
pub(crate) fn build_aggregate(conns: &[daemon::Connection], at: u64) -> ConnectionsAggregate {
    let entries: Vec<ConnectionEntry> = conns
        .iter()
        .filter(|c| c.closed_at <= 0) // 丢弃历史环死连接（快照含之）
        .map(daemon_conn_to_entry)
        .collect();
    aggregate_connections_with_topn(&entries, at, CONNECTION_RANKING_LIMIT)
}

/// change-driven 去重：聚合内容签名相较上帧变了才返回 `Some(new_sig)`（应 emit）；同签名返回 `None`（去重）。
///
/// issue #227 的核心：载荷与连接总数解耦——连接风暴（大量 UPDATE）但拓扑内容不变时**不推**，
/// 只在 host/outbound 计数或成员真变时推一帧。
#[cfg(any(
    test,
    all(desktop, debug_assertions, feature = "native-production-verification")
))]
pub(crate) fn signature_changed(
    agg: &ConnectionsAggregate,
    last: &Option<String>,
) -> Option<String> {
    let sig = aggregate_signature(agg);
    if last.as_deref() == Some(sig.as_str()) {
        None
    } else {
        Some(sig)
    }
}

#[cfg(any(not(target_os = "ios"), test))]
pub(super) fn offline_stats_frame() -> TrafficStats {
    TrafficStats::zeroed()
}

/// prost `daemon::Status` 帧 → 纯逻辑层 [`SingBoxStatus`]。
///
/// 与 [`daemon_conn_to_engine`] 同型的一段纯映射。字段逐条搬，**不在这里做任何口径加工**
/// （速率推导、可用性判断都在各自该在的层）。
#[cfg(desktop)]
pub(super) fn daemon_status_to_engine(s: &daemon::Status) -> SingBoxStatus {
    SingBoxStatus {
        memory: s.memory,
        goroutines: s.goroutines,
        connections_in: s.connections_in,
        connections_out: s.connections_out,
        traffic_available: s.traffic_available,
        uplink: s.uplink,
        downlink: s.downlink,
        uplink_total: s.uplink_total,
        downlink_total: s.downlink_total,
    }
}

/// 纯判定：`trafficAvailable` 的当前值是否**相对上一次**变了（`None` = 还没见过任何一帧）。
///
/// # 为什么这件事必须有可观测信号
///
/// `SubscribeStatus` 对 `trafficManager == nil` **不做任何前置校验、不返错**：`readStatus()`
/// 只是跳过那三行赋值，于是流照常每秒推帧，`uplinkTotal` / `downlinkTotal` / `connectionsIn`
/// 安静地全是 0。UI 上的表现是「速率恒 0 B/s、累计恒 0、连接数恒 0，且没有任何错误」——
/// 与「用户真的没在传数据」逐像素一致，无从区分，也无从排查。
///
/// 故必须显式判 `trafficAvailable` 并把它喊出来。判据取**变化沿**而非每帧：值一旦稳定下来
/// （生产里它恒为 true——daemon gRPC 走 `needAPIService`，`trafficManager` 必被构造，见 `box.go:245`），
/// 每帧一条日志就是每秒一条噪音，反而把真信号淹掉；而每次建流后基线复位成 `None`，
/// 故每条新流的第一帧必报一次。
#[cfg(any(not(target_os = "ios"), test))]
pub(super) fn traffic_availability_changed(prev: Option<bool>, now: bool) -> bool {
    prev != Some(now)
}

#[cfg(not(target_os = "android"))]
pub(super) async fn wait_for_connection_retry(
    gate: &mut StreamGate,
    visible: &impl Fn() -> bool,
    still_current: impl Fn() -> bool,
) {
    let until =
        tokio::time::Instant::now() + polaris_singbox_grpc::ReconnectConfig::default().backoff;
    while tokio::time::Instant::now() < until && still_current() {
        let next_check = until.min(tokio::time::Instant::now() + PARK_RECHECK_INTERVAL);
        tokio::select! {
            biased;
            () = gate.wait_until(false, visible) => break,
            () = tokio::time::sleep_until(next_check) => {}
        }
    }
}

/// 当前 epoch 毫秒（聚合 `at` 采样时刻；签名比对时被剔除，故不影响去重）。
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 当前 epoch 纳秒。只用作「清空已结束历史」的重放水位及缺失 closedAt 的保守回落。
pub(super) fn now_ns() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_nanos()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// 一条连接任务的共享归属与表引用；捆成一项避免 spawn 边界把同一生命周期拆成散落参数。
pub(super) struct ConnectionStreamTaskContext {
    pub(super) epoch: u64,
    pub(super) lifecycle: Arc<ConnectionStreamLifecycle>,
    pub(super) active_connections: Arc<Mutex<ActiveConnections>>,
    pub(super) closed_history: Arc<Mutex<ClosedHistory>>,
}

pub(super) async fn run_desktop_connections_stream(
    proxy: Arc<ProxyRuntime>,
    config: Arc<ConfigManager>,
    stop: Arc<AtomicBool>,
    gate: StreamGate,
    task: ConnectionStreamTaskContext,
) {
    #[cfg(target_os = "ios")]
    let visible = {
        let state = gate.state.clone();
        move || *state.ios_stats_foreground.borrow()
    };
    #[cfg(not(target_os = "ios"))]
    let visible = || true;
    run_connections_stream_for_host(proxy, config, stop, gate, task, visible).await;
}

async fn run_connections_stream_for_host(
    proxy: Arc<ProxyRuntime>,
    config: Arc<ConfigManager>,
    stop: Arc<AtomicBool>,
    mut gate: StreamGate,
    task: ConnectionStreamTaskContext,
    visible: impl Fn() -> bool + Send + Sync,
) {
    let ConnectionStreamTaskContext {
        epoch: task_epoch,
        lifecycle,
        active_connections,
        closed_history,
    } = task;
    let mut offline = false;
    let mut oversized_at: Option<(u64, SnapshotSource)> = None;

    while !stop.load(Ordering::Relaxed) {
        // ① 降流门：关着就在这里断流待命。
        gate.wait_until(true, &visible).await;

        // 停核桥尚未回执时 status.running 仍为 true；这段时间不可重开命令流。
        if proxy.core_lifecycle_busy() {
            tokio::time::sleep(PARK_RECHECK_INTERVAL).await;
            continue;
        }

        let status = proxy.status();
        let Some(target) = source::StreamTarget::new(&proxy, &status) else {
            if !offline {
                if lifecycle
                    .commit(task_epoch, || {
                        active_connections
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .reset();
                    })
                    .is_none()
                {
                    return;
                }
                offline = true;
            }
            tokio::time::sleep(PARK_RECHECK_INTERVAL).await;
            continue;
        };

        // ③ 按当前的 Core 或原生已确认会话建流，见 [`super::source`]。
        let generation = target.generation;
        let still_current = || target.is_current(&proxy);
        if !still_current() {
            continue;
        }
        #[cfg(not(target_os = "android"))]
        let retry_current = || {
            still_current()
                && (target.observed_epoch().is_some()
                    || !proxy
                        .runtime_api_relay_borrow()
                        .is_some_and(|b| b.is_closed()))
        };
        let subscription_epoch = *gate.state.epoch.borrow();
        let observed_epoch = target.observed_epoch();
        if oversized_at.as_ref().is_some_and(|(epoch, source)| {
            *epoch == subscription_epoch && source.matches(generation, target.port, observed_epoch)
        }) {
            tokio::time::sleep(PARK_RECHECK_INTERVAL).await;
            continue;
        }
        let source = SnapshotSource::capture(&proxy, &target);
        let publish_state = |problem: Option<SnapshotProblem>| {
            lifecycle.commit(task_epoch, || {
                let mut active = active_connections
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(problem) = problem.filter(|_| {
                    still_current() && source.matches(generation, target.port, observed_epoch)
                }) {
                    active.record_snapshot_problem(&source, problem);
                } else {
                    active.reset();
                }
            })
        };
        let open = source::subscribe_connections(&config, &proxy, &target);
        #[cfg(not(target_os = "android"))]
        let opened = tokio::select! {
            biased;
            () = gate.wait_until(false, &visible) => continue,
            opened = open => opened,
        };
        #[cfg(target_os = "android")]
        let opened = open.await;
        let mut stream = match opened {
            Ok(Some(stream)) => stream,
            Err(ConnectionStreamFailure::SnapshotTooLarge) => {
                log::warn!("连接流：快照超过传输大小上限");
                oversized_at = Some((subscription_epoch, source.clone()));
                if publish_state(Some(SnapshotProblem::TooLarge)).is_none() {
                    return;
                }
                continue;
            }
            #[cfg(not(target_os = "android"))]
            Err(ConnectionStreamFailure::Retry) => {
                if publish_state(Some(SnapshotProblem::Unavailable)).is_none() {
                    return;
                }
                wait_for_connection_retry(&mut gate, &visible, retry_current).await;
                continue;
            }
            Ok(None) => {
                // The desktop/iOS management API is being retired. Android
                // instead reports missing transport here when its open fails.
                let problem = cfg!(target_os = "android").then_some(SnapshotProblem::Unavailable);
                if publish_state(problem).is_none() {
                    return;
                }
                tokio::time::sleep(PARK_RECHECK_INTERVAL).await;
                continue;
            }
        };
        if !still_current() || !source.matches(generation, target.port, observed_epoch) {
            continue;
        }
        // 只在建流时读运行核起核快照；NEW 入表冻结名称。磁盘保存/暂存不会改旧连接。
        let named_rules = proxy.running_rule_names();
        // 新流 = 新的一份真相：旧连接表在此刻作废，等首帧 reset 重建。
        if lifecycle
            .commit(task_epoch, || {
                let mut table = active_connections
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                table.begin_snapshot(Some(&source));
                table.table.set_named_rules(named_rules);
                drop(table);
                if let Ok(mut history) = closed_history.lock() {
                    history.set_stream_source(generation, target.observed_epoch());
                }
            })
            .is_none()
        {
            return;
        }
        offline = false;
        let mut pending_snapshot = None;
        let mut awaiting_snapshot = true;
        let mut transport_ended = false;
        let mut size_limited = false;
        log::debug!("连接流已订阅（{}）", source::stream_label(target.port));

        // ④ 流循环。
        loop {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            if !still_current() {
                break;
            }
            tokio::select! {
                frame = stream.recv() => match frame {
                    Ok(Some(frame)) => {
                        if !still_current() {
                            break;
                        }
                        let Some(change) = lifecycle.commit(task_epoch, || {
                            let mut table = active_connections
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            let mut history = closed_history.lock().ok();
                            let frame = match frame {
                                ConnectionFrame::Events(events) if events.reset => {
                                    // A legacy reset is one complete part. Reduce it before
                                    // taking the Core lifecycle lock for the final install.
                                    apply_connection_frame(
                                        ConnectionFrame::SnapshotPart(events),
                                        &mut table,
                                        history.as_deref_mut(),
                                        &mut pending_snapshot,
                                        generation,
                                        awaiting_snapshot,
                                    )?;
                                    ConnectionFrame::SnapshotComplete
                                }
                                frame => frame,
                            };
                            let finishing = matches!(&frame, ConnectionFrame::SnapshotComplete);
                            let apply = || {
                                apply_connection_frame(
                                    frame,
                                    &mut table,
                                    history.as_deref_mut(),
                                    &mut pending_snapshot,
                                    generation,
                                    awaiting_snapshot,
                                )
                            };
                            if finishing {
                                return target.commit_snapshot(&proxy, apply).unwrap_or(Err(()));
                            }
                            apply()
                        }) else {
                            return;
                        };
                        match change {
                            Ok(Some(_)) => awaiting_snapshot = false,
                            Ok(None) => {}
                            Err(()) => {
                                transport_ended = true;
                                break;
                            }
                        }
                    }
                    Ok(None) => {
                        transport_ended = cfg!(target_os = "android");
                        break;
                    }
                    Err(ConnectionStreamFailure::SnapshotTooLarge) => {
                        log::warn!("连接流：快照超过传输大小上限");
                        oversized_at = Some((subscription_epoch, source.clone()));
                        size_limited = true;
                        break;
                    }
                    #[cfg(not(target_os = "android"))]
                    Err(ConnectionStreamFailure::Retry) => {
                        transport_ended = true;
                        break;
                    }
                },
                // 门关（退订 / 主窗隐藏）→ 跳出即 drop 流，整条链路成本归零。
                () = gate.wait_until(false, &visible) => break,
                () = tokio::time::sleep(PARK_RECHECK_INTERVAL) => {}
            }
        }
        drop(stream);
        drop(pending_snapshot);
        // Invalidate the census before opening a different transport or generation.
        let problem = if size_limited {
            Some(SnapshotProblem::TooLarge)
        } else if transport_ended {
            Some(SnapshotProblem::Unavailable)
        } else {
            None
        };
        if publish_state(problem).is_none() {
            return;
        }
        log::debug!("连接流已断开（待重订阅）");
        #[cfg(not(target_os = "android"))]
        if transport_ended {
            wait_for_connection_retry(&mut gate, &visible, retry_current).await;
        }
        #[cfg(target_os = "android")]
        if awaiting_snapshot && !size_limited {
            tokio::time::sleep(PARK_RECHECK_INTERVAL).await;
        }
    }
    log::debug!("连接流 relay 已退出");
}

/// Verify which committed table mutations a native projection may observe.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ActivityPublication {
    SnapshotCompleted,
    TopologyChanged,
    CountersOnly,
    Unchanged,
}

#[cfg(test)]
impl ActivityPublication {
    pub(super) fn from_detail(change: &polaris_stats_engine::ConnectionsDetailChange) -> Self {
        if change.reset {
            Self::SnapshotCompleted
        } else if change.affects_topology() {
            Self::TopologyChanged
        } else if !change.counters.is_empty() {
            Self::CountersOnly
        } else {
            Self::Unchanged
        }
    }

    pub(super) fn affects_topology(self) -> bool {
        matches!(self, Self::SnapshotCompleted | Self::TopologyChanged)
    }
}

pub(super) fn apply_connection_frame(
    frame: ConnectionFrame,
    active: &mut ActiveConnections,
    history: Option<&mut ClosedHistory>,
    pending: &mut Option<PendingConnectionSnapshot>,
    generation: u64,
    awaiting_snapshot: bool,
) -> Result<Option<polaris_stats_engine::ConnectionsDetailChange>, ()> {
    let table = &mut active.table;
    match frame {
        ConnectionFrame::Events(events) => {
            // Legacy resets are normalized above. Deltas require this transport's
            // own completed census.
            if awaiting_snapshot
                || events.reset
                || pending.is_some()
                || active.snapshot_generation != Some(generation)
            {
                return Err(());
            }
            if let Some(history) = history {
                history.apply_events(&events, table);
            }
            Ok(Some(table.on_connection_events(&events, 0)))
        }
        ConnectionFrame::SnapshotPart(events) => {
            if events.reset != pending.is_none() {
                return Err(());
            }
            let snapshot = pending.get_or_insert_with(|| PendingConnectionSnapshot::new(table));
            if !snapshot.append(&events, table, history.as_deref()) {
                return Err(());
            }
            Ok(None)
        }
        ConnectionFrame::SnapshotComplete => {
            let snapshot = pending.take().ok_or(())?;
            let change = snapshot.commit(table, history);
            active.complete_snapshot(generation);
            Ok(Some(change))
        }
        #[cfg(any(target_os = "android", test))]
        ConnectionFrame::SnapshotTooLarge => Err(()),
    }
}

/// One production Status stream; renderers supply visibility and delivery only.
#[cfg(not(target_os = "ios"))]
pub(super) async fn run_stats_stream_for_host(
    proxy: Arc<ProxyRuntime>,
    config: Arc<ConfigManager>,
    stop: Arc<AtomicBool>,
    mut gate: StreamGate,
    visible: impl Fn() -> bool + Send + Sync,
    emit: impl Fn(&ProxyRuntime, Option<&source::StreamTarget>, u64, StatsEvent) + Send + Sync,
    #[cfg(desktop)] observe_dashboard: impl Fn(Option<(&source::StreamTarget, &SingBoxStatus)>)
        + Send
        + Sync,
) {
    let mut meter = StatsAggregator::new();
    // 正在运行但管理口尚不可用时，清零快照没有可用于图表的采样。
    let mut unavailable_running = None;

    while !stop.load(Ordering::Relaxed) {
        // ① 降流门：关着就在这里断流待命。
        gate.wait_until(true, &visible).await;

        // status.running 到停核桥确认后才清；生命周期事务中不重开统计流。
        if proxy.core_lifecycle_busy() {
            tokio::time::sleep(PARK_RECHECK_INTERVAL).await;
            continue;
        }

        // ② 核未运行 → 不碰 gRPC，推一帧清零态（只在进入该态时推一次；核停着重复推相同空帧
        //    只会让渲染端白重渲）。
        let status = proxy.status();
        let Some(target) = source::StreamTarget::new(&proxy, &status) else {
            if unavailable_running != Some(status.running) {
                let stats = offline_stats_frame();
                let event = if status.running {
                    StatsEvent::Snapshot(stats)
                } else {
                    StatsEvent::Timed {
                        stats,
                        traffic_sample: None,
                    }
                };
                emit(&proxy, None, status.main_generation, event);
                unavailable_running = Some(status.running);
            }
            meter.reset(); // 停核 = 旧基线作废（核回来是新的一条生命线，累计从 0 重来）
            tokio::time::sleep(PARK_RECHECK_INTERVAL).await;
            continue;
        };

        // ③ 建流（平台分叉见 [`super::source`]，理由与连接流那条逐字相同）。
        let generation = target.generation;
        let still_current = || target.is_current(&proxy);
        if !still_current() {
            continue;
        }
        let Some(mut stream) = source::subscribe_status(&config, &proxy, &target).await else {
            tokio::time::sleep(PARK_RECHECK_INTERVAL).await;
            continue;
        };
        if !still_current() {
            continue;
        }
        // 新流 = 新的一份真相：速率基线在此刻作废。
        meter.reset();
        unavailable_running = None;
        let mut reprime = true;
        // 上一次见到的 `trafficAvailable`（`None` = 本条流还没见过帧 → 首帧必报一次）。
        // 随流而生、随流而灭：见 [`traffic_availability_changed`]。
        let mut traffic_available: Option<bool> = None;
        log::debug!("Status 流已订阅（{}）", source::stream_label(target.port));

        // ④ 流循环。
        loop {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            if !still_current() {
                break;
            }
            let receive = stream.recv();
            #[cfg(not(target_os = "android"))]
            let receive = async {
                proxy
                    .receive_current_api_frame(generation, receive)
                    .await
                    .flatten()
            };
            tokio::select! {
                frame = receive => match frame {
                    Some(frame) => {
                        let st = &frame.status;
                        if !still_current() {
                            break;
                        }
                        // A resolver result does not require a traffic manager or a rate sample.
                        let _ = target.commit_snapshot(&proxy, || {
                            proxy.observe_encrypted_dns(generation, frame.encrypted_dns_state);
                        });
                        // 显式判 `trafficAvailable`：核没有 trafficManager 时本流照推、字段安静全 0，
                        // 不喊出来就是「0 B/s 且零报错」，与真的没流量无从区分。
                        if traffic_availability_changed(traffic_available, st.traffic_available) {
                            traffic_available = Some(st.traffic_available);
                            if st.traffic_available {
                                log::debug!("Status 流：trafficAvailable=true（流量统计可用）");
                            } else {
                                log::warn!(
                                    "sing-box 报 trafficAvailable=false：核内未构造 trafficManager，\
                                     本流的累计/连接数字段将恒为 0 且**不会报任何错** —— \
                                     状态栏的速率、总流量、连接数三个数字全是假 0，别当成「没在传数据」"
                                );
                            }
                        }
                        let available = st.traffic_available;
                        #[cfg(desktop)]
                        if gate.is_open() {
                            observe_dashboard(Some((&target, st)));
                        }
                        reprime |= frame.reset || !available;
                        let event = frame.apply(&mut meter, generation, reprime);
                        // 门关的一瞬可能正好收到一帧（`wait_until(false, ..)` 那条腿还没被调度到）→
                        // emit 前再看一次订阅门，别把帧推给已经没人看的窗口。
                        if gate.is_open() {
                            emit(&proxy, Some(&target), generation, event);
                            if available {
                                reprime = false;
                            }
                        }
                    }
                    // 世代或 API 已换、或流已终止 → 退出并按当前状态重建。
                    None => break,
                },
                // 门关（退订 / 主窗隐藏）→ 跳出即 drop 流，整条链路成本归零。
                () = gate.wait_until(false, &visible) => break,
                // 兜底唤醒：复核核状态（流自己发现不了核停 / 换端口）。
                () = tokio::time::sleep(PARK_RECHECK_INTERVAL) => {}
            }

            // 核停 / 换端口（换核、重启动态口）→ 断流重来。ReconnectingStream 自己发现不了这两件事。
            if !still_current() {
                break;
            }
        }
        drop(stream);
        #[cfg(desktop)]
        observe_dashboard(None);
        log::debug!("Status 流已断开（待重订阅）");
    }
    log::debug!("stats relay 已退出");
}

#[cfg(target_os = "ios")]
pub(super) async fn run_ios_stats_history_for_host(
    proxy: Arc<ProxyRuntime>,
    stop: Arc<AtomicBool>,
    mut gate: StreamGate,
    visible: impl Fn() -> bool + Send + Sync,
    emit: impl Fn(
            &source::StreamTarget,
            polaris_stats_engine::ios_traffic_presentation::IosTrafficChartUpdate,
        ) -> bool
        + Send
        + Sync,
) {
    let mut foreground = gate.state.ios_stats_foreground.subscribe();
    let mut cursor: Option<IosTrafficHistoryCursor> = None;
    let interval = std::time::Duration::from_nanos(super::STATS_STREAM_INTERVAL_NS as u64);

    while !stop.load(Ordering::Relaxed) {
        if foreground.wait_for(|visible| *visible).await.is_err() {
            return;
        }
        tokio::select! {
            biased;
            _ = foreground.changed() => continue,
            () = gate.wait_until(true, &visible) => {}
        }
        if !*foreground.borrow() || foreground.has_changed().unwrap_or(true) {
            continue;
        }

        let status = proxy.status();
        if let Some(target) = source::StreamTarget::new(&proxy, &status) {
            if let Some(owner) =
                target.with_ios_traffic_history_owner(&proxy, std::convert::identity)
            {
                // Keep at most one request in flight. A scene transition invalidates the reply
                // even if it has already returned to the foreground. The next read uses the same cursor.
                if let Ok(history) = read_traffic_history(&owner, cursor.as_ref()).await {
                    if gate.is_open() {
                        let dns_state = history.encrypted_dns_state;
                        let (update, next) = source::project_ios_traffic_read(
                            target.generation,
                            history,
                            cursor.as_ref(),
                        );
                        let _ = target.with_ios_traffic_history_owner(&proxy, |current| {
                            if current != owner || foreground.has_changed().unwrap_or(true) {
                                return;
                            }
                            proxy.observe_encrypted_dns(target.generation, dns_state);
                            if emit(&target, update) {
                                cursor = Some(next);
                            }
                        });
                    }
                }
            }
        }
        tokio::select! {
            _ = foreground.changed() => {}
            () = tokio::time::sleep(interval) => {}
        }
    }
}
