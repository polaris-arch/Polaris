//! 连接事件与状态订阅的传输层。
//!
//! `runtime/stats` 的其余部分（活动连接表、已结束历史环、四条 emit 闸门、签名去重、订阅门、
//! 五条渲染层事件）共用同一套处理。各平台选择以下订阅来源：
//!
//! | 当前宿主已持有运行态 | iOS 冷宿主 | Android |
//! |---|---|---|
//! | 管理 API gRPC，连接事件流和自动重连的状态流 | NE 会话确认后在已捕获的管理连接上开只读 RPC | libbox `CommandClient`（同进程 unix socket），经 Kotlin 开流和长轮询 |
//! | `daemon::ConnectionEvents` / `daemon::Status` | 同一套 daemon 帧，事件携带确认代次 | 逐字段同形的 JSON（见 `BridgeConnection` 的头注） |
//!
//! 各来源最后交给 `relay.rs` 同一套逻辑类型：`SingBoxConnectionEvents` 和 `SingBoxStatus`。
//!
//! # 🔴 Android 的数据面**不经过管理 API**
//!
//! libbox 的命令服务跑在**本进程内**，用的是 app 私有目录下的 unix socket：没有端口、没有
//! `clashApiSecret`、没有任何回环 TCP 监听。故本模块的 Android 腿一次都不读
//! `ProxyStatus::clash_api_port`，也一次都不读 `clashApiSecret`（`read_clash_secret` 整个函数
//! 是 `cfg(not(android))` 的）。
//!
//! 这是 handoff §4 U1 那条未决裁定（「Android 上管理 API 仍开在共享 loopback、`has_management_api`
//! 无平台门控」）**收口时的一块拼图**：连接列表与流量统计曾是「管理 API 在 Android 上还有谁在用」
//! 的答案之一，现在不是了。**本批不动 `has_management_api`、不关管理 API** —— 那是产品裁定，
//! 且就绪门的 TCP 探测、测速回退、订阅更新等仍挂在它上面。这里只登记：数据面这一条依赖没了。
//!
//! # Android 原生桥的取帧归属
//!
//! Rust 的 pump 通过 NativeActivity 的 JNI 命令打开、轮询、关闭流，串行等待每次回执。
//! Kotlin 的 `MAX_WAIT_MS` 为 900 ms，空批让 pump 复查订阅状态。连接流在 relay 消费前一帧后，
//! 才把确认游标带进下一次轮询。relay 通过 [`tokio::sync::mpsc::Receiver`] 可取消地接收帧。

use polaris_stats_engine::SingBoxConnectionEvents;
#[cfg(any(not(target_os = "ios"), test))]
use polaris_stats_engine::{SingBoxStatus, StatsAggregator, TrafficStats};

#[cfg(not(target_os = "android"))]
use crate::runtime::proxy::runtime_config::api_handoff::{relay_cancelled, ApiRelayBorrow};
#[cfg(target_os = "ios")]
use crate::runtime::proxy::ColdIosMeasurement;
use crate::runtime::proxy::{ProxyRuntime, ProxyStatus};
#[cfg(target_os = "ios")]
use std::sync::Arc;

#[cfg(target_os = "ios")]
use polaris_ios_services::{IosTrafficHistory, IosTrafficHistoryCursor, IosTrafficHistoryOwner};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use polaris_singbox_grpc::{daemon, ReconnectConfig, ReconnectingStream};
#[cfg(not(target_os = "android"))]
use polaris_singbox_grpc::{ConnectionEventFrame, ConnectionEventFrames, SingBoxApiClient};

use crate::runtime::config::ConfigManager;

// ══════════════════════════════════════════════════════════════════════════════
// 通道契约：Kotlin 订阅的 libbox 通道 ⇄ 前端消费的五条 topic
//
// 这两组常量是**给人和给门看的声明**，不是运行期开关：Kotlin 侧的
// `StatsBridge.statsStream` / `connectionsStream` 各自 `addCommand` 哪个通道，与这里逐字对拍
// （`scripts/check-android-bridge.mjs` 的 A6）。摘掉 Kotlin 侧任意一个 `addCommand`，
// 门会红在**那一条通道所供的 topic 上**，而不是笼统地说「桥不一致」。
// ══════════════════════════════════════════════════════════════════════════════

/// `stats` topic 在 Android 上的供数通道（Kotlin：`options.addCommand(Libbox.CommandStatus)`）。
#[cfg(test)]
pub(super) const STATS_LIBBOX_COMMAND: &str = "CommandStatus";

/// 四条连接需求在 Android 上的供数通道（Kotlin：`options.addCommand(Libbox.CommandConnections)`）。
#[cfg(test)]
pub(super) const CONNECTIONS_LIBBOX_COMMAND: &str = "CommandConnections";

/// 五类统计订阅与 libbox 供数通道的对应关系。
///
/// **少一条 = 某个屏在 Android 上没有数据源**，而那件事今天没有任何编译期证据：
/// 五条 topic 的 emit 都在共享的 relay 里，Android 侧只要少订一个 libbox 通道，
/// 对应的屏就安静地一直空着。故把对应关系写成声明，由契约门 A6 双向对拍。
#[cfg(test)]
pub(super) const TOPIC_SOURCE: &[(&str, &str)] = &[
    ("stats", STATS_LIBBOX_COMMAND),
    ("aggregate", CONNECTIONS_LIBBOX_COMMAND),
    ("topology", CONNECTIONS_LIBBOX_COMMAND),
    ("detail", CONNECTIONS_LIBBOX_COMMAND),
    ("closed", CONNECTIONS_LIBBOX_COMMAND),
];

// ══════════════════════════════════════════════════════════════════════════════
// 平台无关的判据面（三条谓词）
// ══════════════════════════════════════════════════════════════════════════════

/// 核是否处在「可以建数据流」的状态。
///
/// 桌面还要求管理口已知（`clash_api_port != 0`）—— 那是 gRPC 的落点。
/// Android 上没有这个落点：libbox 命令服务随内核一起在本进程内起来，核在即可订。
pub(super) fn stream_ready(status: &ProxyStatus) -> bool {
    #[cfg(not(target_os = "android"))]
    {
        status.running && status.clash_api_port != 0
    }
    #[cfg(target_os = "android")]
    {
        status.running
    }
}

/// 建流那一刻的「流身份」。桌面 = 管理口端口号；Android 无此概念，恒 0（**只用于日志**，
/// 不参与任何判据，见 [`stream_still_valid`]）。
pub(super) fn stream_port(status: &ProxyStatus) -> u16 {
    #[cfg(not(target_os = "android"))]
    {
        status.clash_api_port
    }
    #[cfg(target_os = "android")]
    {
        let _ = status;
        0
    }
}

/// 已建的流是否仍指向同一个核。
///
/// 桌面：换核 / 重启动态口会换管理口，端口一变即断流重来（`ReconnectingStream` 自己发现不了）。
/// Android：核在进程内，换核必然经过一次停核（`VpnBridge.finishStop` 清 `CORE_STARTED`），
/// 故只看 `running`；而 libbox 那一侧真断了会经 `disconnected()` 把流标成 closed → `recv` 返 None。
pub(super) fn stream_still_valid(status: &ProxyStatus, port: u16) -> bool {
    #[cfg(not(target_os = "android"))]
    {
        status.running && status.clash_api_port == port
    }
    #[cfg(target_os = "android")]
    {
        let _ = port;
        status.running
    }
}

/// 一条已订阅数据流是否仍属于当前运行核。`running` 在停核桥回执前仍为 true，
/// 因而还须核对起停世代与生命周期事务；旧流的关闭尾帧不能进入聚合或缺能力告警。
pub(super) fn stream_session_current(
    status: &ProxyStatus,
    port: u16,
    stream_generation: u64,
    current_generation: u64,
    lifecycle_busy: bool,
) -> bool {
    stream_generation == current_generation && !lifecycle_busy && stream_still_valid(status, port)
}

/// The cold iOS host retains a verified read-only transport alongside the ordinary status.
#[cfg_attr(target_os = "ios", derive(Clone))]
pub(super) struct StreamTarget {
    pub(super) port: u16,
    pub(super) generation: u64,
    #[cfg(target_os = "ios")]
    observed: Option<Arc<ColdIosMeasurement>>,
}

impl StreamTarget {
    pub(super) fn new(proxy: &ProxyRuntime, status: &ProxyStatus) -> Option<Self> {
        let _ = proxy;
        let generation = status.main_generation;
        if stream_ready(status) {
            return Some(Self {
                port: stream_port(status),
                generation,
                #[cfg(target_os = "ios")]
                observed: None,
            });
        }
        #[cfg(target_os = "ios")]
        if let Some(observed) = proxy.ios_observed_read(generation) {
            return Some(Self {
                port: observed.api_port(),
                generation,
                observed: Some(observed),
            });
        }
        None
    }

    pub(super) fn is_current(&self, proxy: &ProxyRuntime) -> bool {
        #[cfg(target_os = "ios")]
        if let Some(observed) = &self.observed {
            return observed.is_current(proxy);
        }
        stream_session_current(
            &proxy.status(),
            self.port,
            self.generation,
            proxy.core_generation(),
            proxy.core_lifecycle_busy(),
        )
    }

    pub(super) fn observed_epoch(&self) -> Option<&str> {
        #[cfg(target_os = "ios")]
        if let Some(observed) = &self.observed {
            return Some(observed.epoch());
        }
        None
    }

    #[cfg(target_os = "ios")]
    pub(super) fn with_ios_traffic_history_owner<T>(
        &self,
        proxy: &ProxyRuntime,
        read: impl FnOnce(IosTrafficHistoryOwner) -> T,
    ) -> Option<T> {
        proxy.with_ios_traffic_history_owner(self.generation, self.observed.as_deref(), read)
    }

    pub(super) fn commit_snapshot<T>(
        &self,
        proxy: &ProxyRuntime,
        apply: impl FnOnce() -> T,
    ) -> Option<T> {
        #[cfg(target_os = "ios")]
        if let Some(observed) = &self.observed {
            return observed.with_current(proxy, apply);
        }
        proxy.with_idle_core_generation(self.generation, apply)
    }
}

/// 建流日志里的流标识（桌面 `port=NNNN`；Android 上没有端口这回事，别印一个假的 0）。
pub(super) fn stream_label(port: u16) -> String {
    #[cfg(not(target_os = "android"))]
    {
        format!("port={port}")
    }
    #[cfg(target_os = "android")]
    {
        let _ = port;
        "libbox 命令通道".to_string()
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// 桌面腿：daemon gRPC
// ══════════════════════════════════════════════════════════════════════════════

/// 管理 API 的 secret。取法的单点在 [`current_clash_api_secret`]，这里只委托。
///
/// **整个函数 `cfg(not(android))`**：Android 的数据面不经过管理 API，也就没有 secret 可读。
/// 留一个跨平台版本，等于给「Android 也在读管理 API」留了一处看起来无害的接线。
///
/// [`current_clash_api_secret`]: crate::runtime::management_api::current_clash_api_secret
#[cfg(not(target_os = "android"))]
async fn read_management_client(
    proxy: &ProxyRuntime,
    port: u16,
) -> Result<SingBoxApiClient, polaris_singbox_grpc::ClientError> {
    proxy.current_management_client(port).await
}

/// 连接事件长驻流（平台各自的传输，同一种帧）。
pub(super) struct ConnectionsStream {
    #[cfg(not(target_os = "android"))]
    inner: ConnectionEventFrames,
    #[cfg(target_os = "android")]
    inner: android::Pump<ConnectionFrame>,
    #[cfg(not(target_os = "android"))]
    api_borrow: Option<ApiRelayBorrow>,
}

pub(super) enum ConnectionFrame {
    Events(SingBoxConnectionEvents),
    SnapshotPart(SingBoxConnectionEvents),
    SnapshotComplete,
    #[cfg(any(target_os = "android", test))]
    SnapshotTooLarge,
}

pub(super) enum ConnectionStreamFailure {
    #[cfg(not(target_os = "android"))]
    Retry,
    SnapshotTooLarge,
}

#[cfg(not(target_os = "android"))]
impl From<polaris_singbox_grpc::ClientError> for ConnectionStreamFailure {
    fn from(error: polaris_singbox_grpc::ClientError) -> Self {
        if error.is_connection_snapshot_too_large() {
            Self::SnapshotTooLarge
        } else {
            Self::Retry
        }
    }
}

#[cfg(any(target_os = "android", test))]
impl ConnectionFrame {
    fn from_native(snapshot_state: i32, events: SingBoxConnectionEvents) -> Option<Self> {
        match snapshot_state {
            0 if !events.reset => Some(Self::Events(events)),
            1 if events.reset || !events.events.is_empty() => Some(Self::SnapshotPart(events)),
            2 if !events.reset && events.events.is_empty() => Some(Self::SnapshotComplete),
            3 if !events.reset && events.events.is_empty() => Some(Self::SnapshotTooLarge),
            _ => None,
        }
    }
}

/// Android timestamps observation before Kotlin queueing. The gRPC transport
/// timestamps receipt on a process-local clock that survives relay restarts.
#[cfg(any(not(target_os = "ios"), test))]
pub(super) struct StatusFrame {
    pub(super) status: SingBoxStatus,
    pub(super) observed_at_ms: u64,
    pub(super) reset: bool,
    pub(super) encrypted_dns_state: i32,
}

#[derive(Clone, serde::Serialize)]
#[serde(untagged)]
#[cfg(any(not(target_os = "ios"), test))]
pub(super) enum StatsEvent {
    Snapshot(TrafficStats),
    Timed {
        #[serde(flatten)]
        stats: TrafficStats,
        #[serde(rename = "trafficSample")]
        traffic_sample: Option<TrafficSample>,
    },
}

#[cfg(any(desktop, target_os = "android"))]
impl StatsEvent {
    /// Internal to the native status lease. The Web JSON still receives the same
    /// totals and reprime flag; only a true rollback invalidates native history.
    pub(super) fn counter_rebase(&self) -> Option<(u64, u64)> {
        match self {
            Self::Timed {
                traffic_sample: Some(sample),
                ..
            } if sample.counters_rebased => Some((sample.generation, sample.monotonic_ms)),
            _ => None,
        }
    }

    pub(super) fn breaks_rate_series(&self) -> bool {
        match self {
            Self::Timed {
                traffic_sample: Some(sample),
                ..
            } => sample.reprime,
            Self::Timed {
                traffic_sample: None,
                ..
            }
            | Self::Snapshot(_) => true,
        }
    }
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg(any(not(target_os = "ios"), test))]
pub(super) struct TrafficSample {
    monotonic_ms: u64,
    generation: u64,
    reprime: bool,
    #[cfg(any(desktop, target_os = "android"))]
    #[serde(skip)]
    counters_rebased: bool,
}

#[cfg(any(desktop, target_os = "android"))]
impl TrafficSample {
    pub(super) fn native_timing(&self) -> (u64, u64, bool) {
        (self.generation, self.monotonic_ms, self.reprime)
    }
}

/// The observed rate for one running native source, shared by both UI hosts.
#[cfg(any(desktop, target_os = "android"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeRateObservation {
    Unmeasured,
    Timed {
        generation: u64,
        observed_at_ms: u64,
        measured: Option<(u64, u64)>,
        active_connections: Option<u32>,
        #[cfg(target_os = "android")]
        traffic_totals: Option<(u64, u64)>,
        boundary_before: bool,
        clear_history: bool,
    },
}

#[cfg(any(desktop, target_os = "android"))]
impl NativeRateObservation {
    pub(crate) fn from_timing(
        timing: Option<(u64, u64, bool)>,
        stats: &TrafficStats,
        boundary_before: bool,
        counter_rebase: Option<(u64, u64)>,
    ) -> Self {
        if let Some((generation, observed_at_ms, reprime)) = timing {
            return Self::Timed {
                generation,
                observed_at_ms,
                measured: (!reprime).then_some((stats.upload_speed, stats.download_speed)),
                active_connections: Some(stats.active_connections),
                #[cfg(target_os = "android")]
                traffic_totals: Some((stats.total_upload, stats.total_download)),
                boundary_before,
                clear_history: counter_rebase
                    .is_some_and(|(owner, at)| owner == generation && at <= observed_at_ms),
            };
        }
        if let Some((generation, observed_at_ms)) = counter_rebase {
            // The latest unavailable frame cannot revive a rate or erase a
            // genuine rollback it replaced in the same-generation mailbox.
            return Self::Timed {
                generation,
                observed_at_ms,
                measured: None,
                active_connections: None,
                #[cfg(target_os = "android")]
                traffic_totals: None,
                boundary_before: true,
                clear_history: true,
            };
        }
        Self::Unmeasured
    }
}

/// Convert the existing validated transport receipt at the renderer boundary.
/// The stats relay still owns its only cursor and all publication checks.
#[cfg(target_os = "ios")]
pub(super) fn project_ios_traffic_read(
    generation: u64,
    history: IosTrafficHistory,
    cursor: Option<&IosTrafficHistoryCursor>,
) -> (
    polaris_stats_engine::ios_traffic_presentation::IosTrafficChartUpdate,
    IosTrafficHistoryCursor,
) {
    use polaris_stats_engine::ios_traffic_presentation::{
        IosTrafficChartPoint, IosTrafficChartUpdate,
    };

    let (update, sequence) = IosTrafficChartUpdate::project(
        generation,
        history.source_epoch,
        history.now_monotonic_ms,
        history
            .samples
            .into_iter()
            .map(|sample| IosTrafficChartPoint {
                sequence: sample.sequence,
                monotonic_ms: sample.monotonic_ms,
                observed_at_ms: sample.observed_at_ms,
                total_upload: sample.total_upload,
                total_download: sample.total_download,
                active_connections: sample.active_connections,
                reprime: sample.reprime,
            })
            .collect(),
        cursor.map(|cursor| (cursor.source_epoch.as_str(), cursor.sequence)),
    );
    let next = IosTrafficHistoryCursor {
        source_epoch: update.traffic_history.source_epoch.clone(),
        sequence,
    };
    (update, next)
}

#[cfg(any(not(target_os = "ios"), test))]
impl StatusFrame {
    pub(super) fn apply(
        self,
        meter: &mut StatsAggregator,
        generation: u64,
        reprime: bool,
    ) -> StatsEvent {
        if self.reset {
            meter.reset();
        }
        let counters_rebased = meter.on_status(&self.status, self.observed_at_ms);
        let stats = meter.snapshot();
        if !self.status.traffic_available {
            return StatsEvent::Snapshot(stats);
        }
        StatsEvent::Timed {
            stats,
            traffic_sample: Some(TrafficSample {
                monotonic_ms: self.observed_at_ms,
                generation,
                // A counter regression on the same generation is a
                // baseline receipt, not a measured low/zero-rate point.
                reprime: reprime || counters_rebased,
                #[cfg(any(desktop, target_os = "android"))]
                counters_rebased,
            }),
        }
    }
}

/// Status 长驻流（同上）。
#[cfg(not(target_os = "ios"))]
pub(super) struct StatusStream {
    #[cfg(not(target_os = "android"))]
    inner: ReconnectingStream<daemon::Status>,
    #[cfg(target_os = "android")]
    inner: android::Pump<StatusFrame>,
    #[cfg(not(target_os = "android"))]
    api_borrow: Option<ApiRelayBorrow>,
}

impl ConnectionsStream {
    /// A transport end needs backoff. A retired epoch can immediately yield to its replacement.
    pub(super) async fn recv(
        &mut self,
    ) -> Result<Option<ConnectionFrame>, ConnectionStreamFailure> {
        #[cfg(not(target_os = "android"))]
        {
            let frame = tokio::select! {
                biased;
                _ = relay_cancelled(&self.api_borrow) => return Ok(None),
                frame = self.inner.message() => frame,
            };
            match frame {
                Ok(Some(ConnectionEventFrame::Events(events))) => Ok(Some(
                    ConnectionFrame::Events(super::relay::daemon_events_to_engine(&events)),
                )),
                Ok(Some(ConnectionEventFrame::SnapshotPart(events))) => Ok(Some(
                    ConnectionFrame::SnapshotPart(super::relay::daemon_events_to_engine(&events)),
                )),
                Ok(Some(ConnectionEventFrame::SnapshotComplete)) => {
                    Ok(Some(ConnectionFrame::SnapshotComplete))
                }
                Ok(None) => Err(ConnectionStreamFailure::Retry),
                Err(e) => {
                    log::debug!("连接流：管理 API 订阅结束 {e}");
                    Err(e.into())
                }
            }
        }
        #[cfg(target_os = "android")]
        {
            match self.inner.recv().await {
                Some(ConnectionFrame::SnapshotTooLarge) => {
                    Err(ConnectionStreamFailure::SnapshotTooLarge)
                }
                frame => Ok(frame),
            }
        }
    }
}

#[cfg(not(target_os = "ios"))]
impl StatusStream {
    /// 下一帧；`None` 的语义同 [`ConnectionsStream::recv`]。
    pub(super) async fn recv(&mut self) -> Option<StatusFrame> {
        #[cfg(not(target_os = "android"))]
        {
            let (st, reset) = tokio::select! {
                biased;
                _ = relay_cancelled(&self.api_borrow) => None,
                frame = self.inner.recv_with_reset() => frame,
            }?;
            Some(StatusFrame {
                status: super::relay::daemon_status_to_engine(&st),
                observed_at_ms: crate::runtime::proxy::mono_now_ms(),
                reset,
                encrypted_dns_state: st.encrypted_dns_state,
            })
        }
        #[cfg(target_os = "android")]
        {
            self.inner.recv().await
        }
    }
}

/// A retired or unavailable local owner yields no stream.
pub(super) async fn subscribe_connections(
    _config: &ConfigManager,
    proxy: &ProxyRuntime,
    target: &StreamTarget,
) -> Result<Option<ConnectionsStream>, ConnectionStreamFailure> {
    #[cfg(target_os = "ios")]
    if let Some(observed) = &target.observed {
        return observed
            .open_connection_event_frames(super::CONNECTIONS_STREAM_INTERVAL_NS)
            .await
            .map(|inner| {
                Some(ConnectionsStream {
                    inner,
                    api_borrow: None,
                })
            })
            .map_err(Into::into);
    }
    #[cfg(not(target_os = "android"))]
    {
        let api_borrow = proxy.runtime_api_relay_borrow();
        if api_borrow.as_ref().is_some_and(|b| b.is_closed()) {
            return Ok(None);
        }
        let opened = tokio::select! {
            biased;
            _ = relay_cancelled(&api_borrow) => return Ok(None),
            opened = async {
                let client = read_management_client(proxy, target.port).await?;
                client.open_connection_event_frames(super::CONNECTIONS_STREAM_INTERVAL_NS).await
            } => opened,
        };
        match opened {
            Ok(inner) => Ok(Some(ConnectionsStream { inner, api_borrow })),
            Err(e) => {
                log::debug!("连接流：管理 API 建流失败 {e}");
                Err(e.into())
            }
        }
    }
    #[cfg(target_os = "android")]
    {
        let _ = (_config, proxy, target);
        Ok(android::open_connections()
            .await
            .map(|inner| ConnectionsStream { inner }))
    }
}

/// 订阅 Status 流。`None` 的语义同 [`subscribe_connections`]。
#[cfg(not(target_os = "ios"))]
pub(super) async fn subscribe_status(
    _config: &ConfigManager,
    proxy: &ProxyRuntime,
    target: &StreamTarget,
) -> Option<StatusStream> {
    #[cfg(not(target_os = "android"))]
    {
        let api_borrow = proxy.runtime_api_relay_borrow();
        if api_borrow.as_ref().is_some_and(|b| b.is_closed()) {
            return None;
        }
        let client = match tokio::select! {_ = relay_cancelled(&api_borrow)=>return None, c=read_management_client(proxy,target.port)=>c}
        {
            Ok(c) => c,
            Err(e) => {
                log::debug!("Status 流：管理 API 连接失败 {e}");
                return None;
            }
        };
        Some(StatusStream {
            api_borrow,
            inner: client
                .subscribe_status(super::STATS_STREAM_INTERVAL_NS, ReconnectConfig::default()),
        })
    }
    #[cfg(target_os = "android")]
    {
        let _ = (_config, proxy, target);
        android::open_status()
            .await
            .map(|inner| StatusStream { inner })
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// Android 通过 JNI 桥接 libbox CommandClient。
// ══════════════════════════════════════════════════════════════════════════════

/// Keep the entire native handshake alive when its relay is aborted. The guard is
/// transferred to the pump, so an old close cannot tear down a newer subscription.
#[cfg(any(target_os = "android", test))]
async fn detached_open<T, F, Fut>(lock: &'static tokio::sync::Mutex<()>, open: F) -> Option<T>
where
    T: Send + 'static,
    F: FnOnce(tokio::sync::MutexGuard<'static, ()>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Option<T>> + Send + 'static,
{
    let (ready, result) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let guard = lock.lock().await;
        if ready.is_closed() {
            return;
        }
        // Once native work begins, await every callback even if the caller leaves.
        let stream = open(guard).await;
        // Failed delivery drops the pump, triggering its normal cooperative close.
        let _ = ready.send(stream);
    });
    result.await.ok().flatten()
}

#[cfg(target_os = "android")]
mod android {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use polaris_stats_engine::{
        ConnectionEventType, SingBoxConnection, SingBoxConnectionEvent, SingBoxConnectionEvents,
        SingBoxProcessInfo, SingBoxStatus,
    };
    use tokio::sync::{mpsc, Mutex, MutexGuard};

    static CONNECTION_STREAM_LOCK: Mutex<()> = Mutex::const_new(());
    static STATUS_STREAM_LOCK: Mutex<()> = Mutex::const_new(());

    use crate::runtime::proxy::android_bridge;

    /// 帧队列深度。Kotlin 侧一帧一秒、这边即取即喂，常态深度 0–1；给 64 是让一次积压
    /// （relay 正忙于一次大聚合）不至于把 pump 卡在 `send` 上。
    const CHANNEL_DEPTH: usize = 64;

    /// 「建流成功但一帧都没来」多久算异常（单条流生命周期内）。
    const SILENT_STREAM_WARN: Duration = Duration::from_secs(5);

    /// 连续多少条**空手而归**的流生命周期算异常（跨代累计）。
    ///
    /// 单代 5s 的判据在一种真实工况下会漏报：内核处在起停循环时，每条流活不到 5 秒就被
    /// `BoxService.closeAll()` 收掉（本轮实测就是这样）。而「一直没数据」恰恰是那种时候最该喊的。
    /// 故再加一条跨代计数：连续 5 条流一帧未收 ⇒ 喊。两条判据的失效面互补，缺一条都留窗口。
    const SILENT_STREAK_WARN: u32 = 5;

    /// 心跳日志的间隔（帧数）。1s 一帧 ⇒ 半分钟一行。
    const HEARTBEAT_EVERY: u64 = 30;

    /// 一条 pump 的可观测性记账。
    ///
    /// # 🔴 它守的是本条链路上**唯一**不可见的失效形态
    ///
    /// 「订阅根本没接上」与「此刻真的零连接、零流量」在界面上逐像素相同：空列表 + 0 B/s +
    /// 零报错。日志里默认也一样 —— 都是「什么都没发生」。而这两件事的下一步动作完全相反。
    ///
    /// 判据取「建流后 [`SILENT_STREAM_WARN`] 内一帧都没有」：libbox 两条通道都在订阅当刻推首帧
    /// （Status 每 tick 必推；Connections 首帧是 `reset=true` 全量表，**表空也推**），
    /// 故「一帧都没有」不可能是「没有数据」。反向对照同样在这里：真的零连接时，首帧照到，
    /// 心跳照走，只是内容是 0 —— 两种形态在日志里长得不一样。
    struct PumpLog {
        name: &'static str,
        since: Instant,
        frames: u64,
        warned: bool,
        /// 该条流所属通道的**跨代**空手计数（见 [`SILENT_STREAK_WARN`]）。
        streak: &'static AtomicU32,
    }

    impl PumpLog {
        fn new(name: &'static str, streak: &'static AtomicU32) -> Self {
            Self {
                name,
                since: Instant::now(),
                frames: 0,
                warned: false,
                streak,
            }
        }

        /// 记一批帧。首帧与每 [`HEARTBEAT_EVERY`] 帧各报一次内容摘要。
        fn note(&mut self, count: usize, detail: impl FnOnce() -> String) {
            if count == 0 {
                return;
            }
            let before = self.frames;
            self.frames += count as u64;
            if before == 0 {
                // 跨代计数在**拿到第一帧那一刻**就归零，不等 [`Self::retire`]：pump 有一条
                // 「消费方已走 ⇒ 直接 return」的早退路径不经过 retire，把归零押在退场上，
                // 那条路径会让一次**成功**的生命周期在计数里留下一笔账。
                self.streak.store(0, Ordering::SeqCst);
                log::info!("{}：libbox 首帧已到（{}）", self.name, detail());
            } else if before / HEARTBEAT_EVERY != self.frames / HEARTBEAT_EVERY {
                log::debug!("{}：已收 {} 帧（{}）", self.name, self.frames, detail());
            }
        }

        /// 静默自曝（见结构体文档）。每条流最多喊一次。
        fn check_silence(&mut self) {
            if self.frames > 0 || self.warned || self.since.elapsed() < SILENT_STREAM_WARN {
                return;
            }
            self.warned = true;
            log::warn!(
                "{}：建流已 {}s，libbox 一帧都没推过来。这**不是**「当前没有数据」——\
                 空表也会有首帧 —— 而是订阅面没接上（Kotlin 侧 addCommand 缺失，或回调没把帧落进缓冲）。\
                 本流供数的界面会一直空着且不报任何错。",
                self.name,
                self.since.elapsed().as_secs()
            );
        }

        /// 本条流退场时结账跨代计数（见 [`SILENT_STREAK_WARN`]）。
        fn retire(&self) {
            if self.frames > 0 {
                self.streak.store(0, Ordering::SeqCst);
                return;
            }
            note_empty_generation(self.name, self.streak);
        }
    }

    /// 一次「建流之后一帧都没拿到」的结账（含**建流即作废**那条路）。
    ///
    /// 🔴 建流失败也必须计数，这是本轮实测补上的：摘掉 Kotlin 侧 `addCommand` 之后，握手取帧会
    /// 一直等到 900ms 封顶，而内核起停循环里那 900ms 内往往正好被 `closeAll()` 收流 ⇒ 每次都走
    /// 「建流即作废」早退、pump 根本没起来 ⇒ 只在 pump 里记账的话，**订阅没接上这件事一次都不会
    /// 被喊出来**。判据要盖住的是「本流从没拿到过数据」，而不是「pump 跑过但空手」。
    fn note_empty_generation(name: &str, streak: &'static AtomicU32) {
        let n = streak.fetch_add(1, Ordering::SeqCst) + 1;
        if n == SILENT_STREAK_WARN {
            log::warn!(
                "{name}：连续 {n} 次建流都没拿到任何帧。两种成因都会让本流供数的界面一直空着\
                 且不报任何错：① 订阅面没接上（Kotlin 侧 addCommand 缺失，或回调没把帧落进缓冲）；\
                 ② 内核根本没稳定运行过（起停循环）。注意这**不是**「当前没有数据」—— 空表也会有首帧。"
            );
        }
    }

    /// 两条通道各自的跨代空手计数（`retire` 结账）。
    static CONNECTIONS_EMPTY_STREAK: AtomicU32 = AtomicU32::new(0);
    static STATUS_EMPTY_STREAK: AtomicU32 = AtomicU32::new(0);

    /// 一条流的 Rust 半边：pump 任务 + 帧通道。
    ///
    /// `Drop` 只翻停止位 —— pump 会在**当前这次桥往返走完之后**退出并调 `*Close`。
    /// 不在 `Drop` 里 abort：abort 会丢弃在飞的桥 future，而丢弃它正是那条 panic 路径（见模块文档）。
    pub(super) struct Pump<T> {
        rx: mpsc::Receiver<T>,
        stop: Arc<AtomicBool>,
    }

    impl<T> Pump<T> {
        pub(super) async fn recv(&mut self) -> Option<T> {
            self.rx.recv().await
        }
    }

    impl<T> Drop for Pump<T> {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
        }
    }

    /// 桥的取帧请求。`after` 的语义（以及它为什么是承重的）见 Kotlin 侧 `PollArgs`。
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct PollArgs {
        after: u64,
    }

    /// 一次取帧的回包（两条流同形，只有 `frames` 的元素类型不同）。
    ///
    /// 两个具体化别名（[`ConnectionsBatch`] / [`StatusBatch`]）不是装饰：契约门的 A1 正则
    /// 只认 `run_mobile_plugin_async::<[^>]*>(`，调用点写成 `::<Batch<BridgeStatus>>` 会因为
    /// 内层的 `>` 匹配不上而漏掉那条命令。漏掉的失效方式是**响亮**的（A5 FLOOR 立刻转红，
    /// 本批实测过一次），但没有理由把它留给下一个人。
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Batch<T> {
        /// 本批最后一帧的序号；空批时原样回传请求里的 `after`。
        seq: u64,
        /// 真 = 这条流已废（对端断开 / Kotlin 侧缓冲溢出），调用方须重订阅。
        #[serde(default)]
        closed: bool,
        /// 作废的因由；`org.json` 的 `put(key, null)` 会删键，故这里必须能缺席。
        #[serde(default)]
        reason: Option<String>,
        /// **刻意不带 `serde(default)`**：Kotlin 侧每次回包都放 `frames`（空批就是空数组），
        /// 给它一个默认空 vec 会把「Kotlin 侧回包结构变了」静默兑成「这一批没有帧」。
        /// 另外 `#[serde(default)]` 在泛型字段上会给 `T` 加一条 `Default` 约束（实测编译期报错），
        /// 而帧类型本就不该有「默认帧」这种东西。
        frames: Vec<T>,
    }

    /// 连接流的回包（A1 正则要一个不含嵌套泛型的具体类型名，见 [`Batch`] 的头注）。
    type ConnectionsBatch = Batch<BridgeConnectionEvents>;

    /// Status 流的回包（同上）。
    type StatusBatch = Batch<BridgeStatus>;

    /// libbox Status fields and required prequeue callback observation metadata.
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct BridgeStatus {
        // Required bridge metadata: never substitute Rust batch-drain time.
        observed_at_ms: u64,
        memory: u64,
        goroutines: i32,
        connections_in: i32,
        connections_out: i32,
        traffic_available: bool,
        uplink: i64,
        downlink: i64,
        uplink_total: i64,
        downlink_total: i64,
        #[serde(default)]
        encrypted_dns_state: i32,
    }

    /// libbox `ConnectionEvents` 帧。
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct BridgeConnectionEvents {
        reset: bool,
        events: Vec<BridgeConnectionEvent>,
        snapshot_state: i32,
    }

    /// libbox `ConnectionEvent`。`kind` 取 libbox 的 `ConnectionEventNew/Update/Closed`（0/1/2），
    /// 与 proto `enum ConnectionEventType` 同值。
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct BridgeConnectionEvent {
        kind: i32,
        id: String,
        connection: Option<BridgeConnection>,
        uplink_delta: i64,
        downlink_delta: i64,
        closed_at: i64,
    }

    /// libbox `Connection` 的**桌面同款子集**。
    ///
    /// 🔴 字段集与 `relay.rs::daemon_conn_to_engine` 逐字一致，一个不多一个不少
    /// （契约门 A9 双向对拍，A8 再对拍 Kotlin 编码器那一侧）。桌面那段明写「刻意不加字段：
    /// 这里映射哪些字段决定了 aggregate / detail 的输出」—— 在 Android 上多映一个，就是让同一个
    /// 界面在两个平台显示不同的东西。
    ///
    /// **无一字段带 `serde(default)`**：Kotlin 少发一个键 ⇒ 反序列化当场报错、整条流转红，
    /// 而不是安静地填一个看起来对的零。
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct BridgeConnection {
        id: String,
        inbound: String,
        inbound_type: String,
        network: String,
        source: String,
        destination: String,
        domain: String,
        created_at: i64,
        closed_at: i64,
        uplink_total: i64,
        downlink_total: i64,
        rule: String,
        chain_list: Vec<String>,
        process_info: BridgeProcessInfo,
    }

    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct BridgeProcessInfo {
        process_path: String,
    }

    impl From<BridgeStatus> for super::StatusFrame {
        fn from(s: BridgeStatus) -> Self {
            super::StatusFrame {
                observed_at_ms: s.observed_at_ms,
                reset: false, // outer subscription resets the meter before the first frame
                encrypted_dns_state: s.encrypted_dns_state,
                status: SingBoxStatus {
                    memory: s.memory,
                    goroutines: s.goroutines,
                    connections_in: s.connections_in,
                    connections_out: s.connections_out,
                    traffic_available: s.traffic_available,
                    uplink: s.uplink,
                    downlink: s.downlink,
                    uplink_total: s.uplink_total,
                    downlink_total: s.downlink_total,
                },
            }
        }
    }

    impl From<BridgeConnection> for SingBoxConnection {
        fn from(c: BridgeConnection) -> Self {
            SingBoxConnection {
                id: c.id,
                inbound: c.inbound,
                inbound_type: c.inbound_type,
                network: c.network,
                source: c.source,
                destination: c.destination,
                domain: c.domain,
                created_at: c.created_at,
                closed_at: c.closed_at,
                uplink_total: c.uplink_total,
                downlink_total: c.downlink_total,
                rule: c.rule,
                chain_list: c.chain_list,
                process_info: SingBoxProcessInfo {
                    process_path: c.process_info.process_path,
                    ..Default::default()
                },
                ..Default::default()
            }
        }
    }

    impl From<BridgeConnectionEvents> for SingBoxConnectionEvents {
        fn from(ev: BridgeConnectionEvents) -> Self {
            SingBoxConnectionEvents {
                reset: ev.reset,
                events: ev
                    .events
                    .into_iter()
                    .map(|e| SingBoxConnectionEvent {
                        // 未知值兜底成 `New`，与 `relay.rs::daemon_events_to_engine` 同一条理由
                        // （当 NEW 处理最多多一条连接，当 CLOSED 处理会误删一条活连接）。
                        kind: match e.kind {
                            1 => ConnectionEventType::Update,
                            2 => ConnectionEventType::Closed,
                            _ => ConnectionEventType::New,
                        },
                        id: e.id,
                        connection: e.connection.map(Into::into),
                        uplink_delta: e.uplink_delta,
                        downlink_delta: e.downlink_delta,
                        closed_at: e.closed_at,
                    })
                    .collect(),
            }
        }
    }

    /// 收连接流。
    ///
    /// 两条腿各一个函数而不是「一个函数 + 命令名参数」：后者要么把命令名做成变量（契约门 A1 的
    /// 正则只认字面量，那一条命令会从对拍面里消失），要么在函数里按串 `match` 再选字面量 ——
    /// 而 `match` 的兜底臂会让一个拼错的串**静默去收另一条流**。两个三行函数没有这个失效面。
    async fn close_connections_stream(plugin: &'static android_bridge::AndroidPluginTransport) {
        if let Err(e) = plugin
            .run_mobile_plugin_async::<()>("connectionsClose", ())
            .await
        {
            log::debug!("连接流：收流失败 {e}");
        }
    }

    /// 收 Status 流（理由同 [`close_connections_stream`]）。
    async fn close_status_stream(plugin: &'static android_bridge::AndroidPluginTransport) {
        if let Err(e) = plugin.run_mobile_plugin_async::<()>("statsClose", ()).await {
            log::debug!("Status 流：收流失败 {e}");
        }
    }

    /// 心跳/首帧日志里的连接帧摘要。
    fn describe_connections(frames: &[BridgeConnectionEvents]) -> String {
        let last = frames.last();
        format!(
            "reset={} 本帧事件数={}",
            last.map(|f| f.reset).unwrap_or(false),
            last.map(|f| f.events.len()).unwrap_or(0),
        )
    }

    /// 心跳/首帧日志里的 Status 帧摘要。
    fn describe_status(frames: &[BridgeStatus]) -> String {
        let last = frames.last();
        format!(
            "活连接={} 累计上行={} 累计下行={} trafficAvailable={}",
            last.map(|f| f.connections_in).unwrap_or(0),
            last.map(|f| f.uplink_total).unwrap_or(0),
            last.map(|f| f.downlink_total).unwrap_or(0),
            last.map(|f| f.traffic_available).unwrap_or(false),
        )
    }

    pub(super) async fn open_connections() -> Option<Pump<super::ConnectionFrame>> {
        super::detached_open(&CONNECTION_STREAM_LOCK, open_connections_inner).await
    }

    async fn open_connections_inner(
        guard: MutexGuard<'static, ()>,
    ) -> Option<Pump<super::ConnectionFrame>> {
        let plugin = android_bridge::plugin()?;
        if let Err(e) = plugin
            .run_mobile_plugin_async::<()>("connectionsOpen", ())
            .await
        {
            log::debug!("连接流：libbox 命令通道建流失败 {e}");
            return None;
        }
        // 🔴 建流握手：`*Open` 之后**立刻**取一次帧，作废就当建流失败。
        //
        // Android 上 `stream_ready` 只能问桥的记账位（`CORE_STARTED` 是「起核回执」不是存活探测，
        // 射程见 `android_bridge`），而内核可能正在重启 —— 那一刻 libbox 的 `SubscribeConnections`
        // 会被内核的 `waitForStarted` 以 `os.ErrInvalid`（文案就是 "invalid argument"）拒收。
        // 没有这次握手，relay 会「建流成功 → 秒死 → 立刻重建」忙转：实测约 1000 次/秒，
        // 且每一次都经 Android 主线程 dispatch。返 `None` 让调用方退避一拍（同桌面「管理 API
        // 连不上」那条腿），是唯一不引入第二套重试状态机的收法。
        let first = match plugin
            .run_mobile_plugin_async::<ConnectionsBatch>("connectionsPoll", PollArgs { after: 0 })
            .await
        {
            Ok(b) => b,
            Err(e) => {
                log::debug!("连接流：建流握手取帧失败 {e}");
                close_connections_stream(plugin).await;
                return None;
            }
        };
        if first.closed && first.frames.is_empty() {
            log::debug!(
                "连接流：建流即作废（{}）—— 内核多半正在重启，退避一拍重试",
                first.reason.as_deref().unwrap_or("无因由")
            );
            note_empty_generation("连接流", &CONNECTIONS_EMPTY_STREAK);
            close_connections_stream(plugin).await;
            return None;
        }
        let (tx, rx) = mpsc::channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let task_stop = stop.clone();
        tokio::spawn(async move {
            let _stream_guard = guard;
            let mut pump = PumpLog::new("连接流", &CONNECTIONS_EMPTY_STREAK);
            let mut batch = first;
            loop {
                pump.note(batch.frames.len(), || describe_connections(&batch.frames));
                pump.check_silence();
                let after = batch.seq;
                let mut frames = batch.frames.into_iter();
                if let Some(frame) = frames.next() {
                    let state = frame.snapshot_state;
                    let Some(frame) = super::ConnectionFrame::from_native(state, frame.into())
                    else {
                        log::warn!("连接流：无效快照分片 {state}");
                        break;
                    };
                    if frames.next().is_some() {
                        log::warn!("连接流：桥回包含多个帧");
                        break;
                    }
                    if tx.send(frame).await.is_err() {
                        break;
                    }
                }
                if batch.closed {
                    if let Some(reason) = batch.reason {
                        log::debug!("连接流：libbox 命令通道已作废（{reason}）");
                    }
                    break;
                }
                // ACK only after the previous frame has left the single-slot receiver.
                let Ok(available) = tx.reserve().await else {
                    break;
                };
                if task_stop.load(Ordering::SeqCst) {
                    break;
                }
                // 等这一批结算后再发下一次轮询，保留游标确认顺序。
                batch = match plugin
                    .run_mobile_plugin_async::<ConnectionsBatch>(
                        "connectionsPoll",
                        PollArgs { after },
                    )
                    .await
                {
                    Ok(b) => b,
                    Err(e) => {
                        log::warn!("连接流：桥取帧失败 {e}");
                        break;
                    }
                };
                drop(available);
            }
            pump.retire();
            // 收流。这一条同样一路 await 到底。
            close_connections_stream(plugin).await;
        });
        Some(Pump { rx, stop })
    }

    pub(super) async fn open_status() -> Option<Pump<super::StatusFrame>> {
        super::detached_open(&STATUS_STREAM_LOCK, open_status_inner).await
    }

    async fn open_status_inner(guard: MutexGuard<'static, ()>) -> Option<Pump<super::StatusFrame>> {
        let plugin = android_bridge::plugin()?;
        if let Err(e) = plugin.run_mobile_plugin_async::<()>("statsOpen", ()).await {
            log::debug!("Status 流：libbox 命令通道建流失败 {e}");
            return None;
        }
        // 建流握手，理由与连接流那条逐字相同（见 `open_connections`）。
        let first = match plugin
            .run_mobile_plugin_async::<StatusBatch>("statsPoll", PollArgs { after: 0 })
            .await
        {
            Ok(b) => b,
            Err(e) => {
                log::debug!("Status 流：建流握手取帧失败 {e}");
                close_status_stream(plugin).await;
                return None;
            }
        };
        if first.closed {
            log::debug!(
                "Status 流：建流即作废（{}）—— 内核多半正在重启，退避一拍重试",
                first.reason.as_deref().unwrap_or("无因由")
            );
            note_empty_generation("Status 流", &STATUS_EMPTY_STREAK);
            close_status_stream(plugin).await;
            return None;
        }
        let (tx, rx) = mpsc::channel(CHANNEL_DEPTH);
        let stop = Arc::new(AtomicBool::new(false));
        let task_stop = stop.clone();
        tokio::spawn(async move {
            let _stream_guard = guard;
            let mut after = first.seq;
            let mut pump = PumpLog::new("Status 流", &STATUS_EMPTY_STREAK);
            pump.note(first.frames.len(), || describe_status(&first.frames));
            for frame in first.frames {
                if tx.send(frame.into()).await.is_err() {
                    close_status_stream(plugin).await;
                    return;
                }
            }
            loop {
                if task_stop.load(Ordering::SeqCst) {
                    break;
                }
                let batch = match plugin
                    .run_mobile_plugin_async::<StatusBatch>("statsPoll", PollArgs { after })
                    .await
                {
                    Ok(b) => b,
                    Err(e) => {
                        log::warn!("Status 流：桥取帧失败 {e}");
                        break;
                    }
                };
                after = batch.seq;
                pump.note(batch.frames.len(), || describe_status(&batch.frames));
                pump.check_silence();
                let mut disconnected = batch.closed;
                for frame in batch.frames {
                    if tx.send(frame.into()).await.is_err() {
                        disconnected = true;
                        break;
                    }
                }
                if disconnected {
                    if let Some(reason) = batch.reason {
                        log::debug!("Status 流：libbox 命令通道已作废（{reason}）");
                    }
                    break;
                }
            }
            pump.retire();
            close_status_stream(plugin).await;
        });
        Some(Pump { rx, stop })
    }

    #[cfg(test)]
    mod tests;
}

#[cfg(test)]
mod tests;
