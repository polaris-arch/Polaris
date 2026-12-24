//! 管理 API 生产实现：把 switch-engine 的 [`ManagementApi`] trait 接到真实 gRPC 客户端。
//!
//! # 这是「两扇门之间的缝」（§K7.1）
//!
//! `switch-engine::executor` 定义了 [`ManagementApi`] trait 并**只有 `#[cfg(test)]` 的
//! `MockManagementApi` 实现**；`singbox-grpc::SingBoxApiClient` 有 `select_outbound` 等真方法。
//! 两侧各自有测试，但**没有任何生产代码把它们接起来** —— 热切换 1815 行因此从未被调用过。
//! 本文件就是那条缺失的接线，也因此**必须由真机测试覆盖**（见 `proxy.rs` 的
//! `real_core_hot_switch_keeps_pid`：真核 + 真 gRPC + 真 PUT，不套 mock）。
//!
//! # 为什么适配器在 app 而不在 switch-engine
//!
//! switch-engine 是纯逻辑 crate（`Cargo.toml` 无 gRPC 依赖，移植纪律 #1「gRPC 经 trait 抽象」）。
//! 让它依赖 singbox-grpc 会把 tonic/hyper 拖进决策层、并让其单测需要真 channel。
//! app 的 `runtime/` 是既定的依赖注入点（`app/Cargo.toml`：「纯逻辑/trait crate；
//! app 在 runtime/ 注入真实实现」）——两个 crate 都已在其依赖表内，**无需新增依赖**。

//! # 为什么手写 `Pin<Box<dyn Future>>` 而不用 `#[async_trait]`
//!
//! [`ManagementApi`] 用 `#[async_trait]` 声明，实现方通常也挂同一宏 —— 但那要求 app 新增
//! `async-trait` 依赖，本批**禁止引入新依赖**。`#[async_trait]` 只是把 `async fn` 脱糖成返回
//! `Pin<Box<dyn Future + Send>>` 的普通方法，手写脱糖形态**语义完全等价**且只用 std
//! （简约阶梯：stdlib 能表达就不加依赖）。签名以 `executor.rs` 的 trait 声明为准。

#![forbid(unsafe_code)]

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use polaris_singbox_grpc::{ClientError, SingBoxApiClient};
use serde_json::Value;
use tokio::sync::Notify;

use crate::runtime::config::ConfigManager;

/// 管理 API 的 Bearer secret 在一份配置里的取法（`clashApiSecret`；缺失 → 空串免认证）。
///
/// 从**原始配置 JSON** 里取这个键的唯一一处：运行核的各条管理 API 客户端、统计流、dashboard
/// 连接信息与就绪票据都经这里。各读各的，迟早有一份忘了跟上。
///
/// 另有两处读的是**类型化配置**上的同名字段，取值源不同、不经这里：Tailscale 登录核的快照读
/// 运行核起核时的那份配置（`commands/server.rs`），起核流程确认网格模式时读正在起的那份配置
/// （`runtime/proxy/startup.rs`）。三处都登记在源门 `the_management_secret_has_a_single_reader` 里，
/// 多出第四处即红。
pub(crate) fn clash_api_secret_in(config: &Value) -> String {
    config
        .get("clashApiSecret")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// 当前已提交配置里的管理 API secret（读不到配置 → 空串）。
///
/// 走 `with_current` 投影而不是 `current()`：后者恒 clone 整份用户配置，而这里只要一个字符串。
/// 闭包内只读一个字段、无 I/O、不回调 `ConfigManager`。
pub(crate) fn current_clash_api_secret(config: &ConfigManager) -> String {
    config.with_current(clash_api_secret_in).unwrap_or_default()
}
use polaris_switch_engine::{ConnectionSnapshot, ManagementApi, ManagementError};

/// [`ManagementApi`] 的 gRPC 生产实现。
///
/// `client=None` = 管理 API 未就绪（核未起 / 连接失败）→ 所有调用返
/// [`ManagementError::NotReady`]，executor 据此返回 `ClientNotReady`、上层退回重启兜底。
/// 对齐 上游 `hotSwitchSelector` 在 `client=null` 时返 false 的语义。
pub struct GrpcManagementApi {
    client: Option<SingBoxApiClient>,
}

impl GrpcManagementApi {
    /// 就绪实例（已连上管理 API）。
    pub fn new(client: SingBoxApiClient) -> Self {
        Self {
            client: Some(client),
        }
    }

    /// 未就绪实例（核未起 / 连不上）→ 全部调用 NotReady。
    pub fn not_ready() -> Self {
        Self { client: None }
    }

    /// 取客户端，未就绪 → NotReady。
    fn client(&self) -> Result<&SingBoxApiClient, ManagementError> {
        self.client.as_ref().ok_or(ManagementError::NotReady)
    }

    /// 读回各 group 的**运行期选择**（`SubscribeGroups` 首帧）。
    ///
    /// # 为什么是 inherent 方法而不进 [`ManagementApi`] trait
    ///
    /// 那个 trait 是 **switch-engine 的热切换执行器**的依赖面（PUT + 断连三件套），它的每个方法都
    /// 对应 executor 的一步决策。读回运行期选择不属于热切换决策，属**起核后自证**，消费者是
    /// `runtime/proxy.rs` 而非 executor。塞进 trait 只会逼 switch-engine 的 `MockManagementApi`
    /// 与所有 executor 用例陪跑一个它们永不调用的方法（简约阶梯：不为一个消费者扩公共契约）。
    pub async fn groups_snapshot(&self) -> Result<Vec<GroupSelection>, ManagementError> {
        let groups = self
            .client()?
            .first_groups_snapshot()
            .await
            .map_err(map_err)?;
        Ok(groups
            .into_iter()
            .map(|g| GroupSelection {
                tag: g.tag,
                selected: g.selected,
            })
            .collect())
    }

    /// Preserve native history for the UI; do not invent App-ledger provenance.
    pub async fn native_groups_snapshot(
        &self,
    ) -> Result<Vec<polaris_singbox_grpc::daemon::Group>, ManagementError> {
        self.client()?
            .first_groups_snapshot()
            .await
            .map_err(map_err)
    }

    pub async fn rule_set_status(
        &self,
        tags: Vec<String>,
    ) -> Result<polaris_singbox_grpc::daemon::RuleSetStatusResponse, ManagementError> {
        self.client()?
            .get_rule_set_status(tags)
            .await
            .map_err(map_err)
    }

    pub async fn clash_mode_status(&self) -> Result<ClashModeStatus, ManagementError> {
        let status = self
            .client()?
            .get_clash_mode_status()
            .await
            .map_err(map_err)?;
        Ok(ClashModeStatus {
            mode_list: status.mode_list,
            current_mode: status.current_mode,
        })
    }

    pub async fn set_clash_mode(&self, mode: &str) -> Result<(), ManagementError> {
        let client = self.client()?;
        let _write = SELECTOR_WRITE_FENCE.begin().await;
        client.set_clash_mode(mode).await.map_err(map_err)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClashModeStatus {
    pub mode_list: Vec<String>,
    pub current_mode: String,
}

/// 一个出站 group 的运行期选择（`daemon::Group` 的最小投影）。
///
/// 只留 `tag`/`selected` 两轴：自证要问的就是「这个 group 现在指着谁」。`items`（成员表 + 测速
/// 历史）不投影 —— 那是节点列表 UI 的数据面，混进来会让本类型跟着 sing-box 的 UI 字段一起漂。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupSelection {
    /// group 自身的 outbound tag（如 `proxy-selector` / `rule-sel-r1`）。
    pub tag: String,
    /// 运行期实际选中的成员 tag（服务端 `iGroup.Now()`）。
    pub selected: String,
}

/// 逐条关闭当前活连接，返回成功 / 失败条数和快照是否完整，供连接页的「关闭全部」使用。
/// 旧核的 reset 帧只能提供关闭候选，不能确认全部连接均已覆盖。
///
/// # 为什么不用 `CloseAllConnections`
///
/// sing-box（1.15.0-alpha.7）`daemon/started_service.go:1107` 的 `CloseAllConnections` 除了
/// `trafficManager.CloseAllConnections()`（路由连接）还调了 `connectionManager.CloseAll()`，后者关的是
/// `common/dialer/default.go:427/457` 里**默认拨号器登记的全部 socket** —— 包括节点自身的传输连接
/// （MASQUE 的 QUIC UDP socket、DoH 连接等）。单条 `CloseConnection(id)`（`started_service.go:1090`）
/// 只走 `trafficManager.Connection(id).Close()`，只碰路由连接。
///
/// # 并发
///
/// 单条关闭是一次本机 unary RPC；连接数到几百条时串行会把「关闭全部」拖到秒级。以
/// [`CLOSE_CONCURRENCY`] 为上限并发（`buffer_unordered`，借用 `api` 无需 `'static`），不无界齐射，
/// 免得几百个并发 RPC 同时压到核的 gRPC 服务端。
///
/// # 错误语义
///
/// 快照失败（含 [`ManagementError::SnapshotTimeout`]）原样返回 `Err`，由调用方决定如何可观测；
/// 单条关闭失败计入 [`CloseLiveOutcome::failed`]、不中断其余（与 executor 精准断连同为 best-effort）。
/// 快照与关闭之间新建的连接不在快照里，不会被关。
pub async fn close_live_connections(
    api: &dyn ManagementApi,
    current: impl Fn() -> bool + Sync,
) -> Result<CloseLiveOutcome, ManagementError> {
    use futures::StreamExt;

    if !current() {
        return Err(ManagementError::NotReady);
    }
    let (snapshot, complete) = api.selector_connection_snapshot().await?;
    if !current() {
        return Err(ManagementError::NotReady);
    }
    // 兼容可能包含历史条目的旧快照，与 `select_connections_to_close` 同一判据。
    // 先取出自有 ID，避免跨 await 借用快照元素导致外层 future 不满足 Send。
    let ids: Vec<String> = snapshot
        .into_iter()
        .filter(|c| c.closed_at <= 0)
        .map(|c| c.id)
        .collect();
    let total = ids.len();
    // Stop admitting IDs at the first loss of ownership. Finish the bounded
    // in-flight set and count unattempted entries as unconfirmed.
    let closed = futures::stream::iter(ids.into_iter().take_while(|_| current()))
        .map(|id| close_one(api, id))
        .buffer_unordered(CLOSE_CONCURRENCY)
        .fold(0usize, |n, result| {
            futures::future::ready(n + usize::from(result.is_ok()))
        })
        .await;
    Ok(CloseLiveOutcome {
        closed,
        failed: total - closed,
        complete,
    })
}

/// 关一条；失败逐条 debug（核坏掉时可能几百条同因失败），汇总条数由调用方按 failed 定级。
async fn close_one(api: &dyn ManagementApi, id: String) -> Result<(), ManagementError> {
    let r = api.close_connection(&id).await;
    if let Err(e) = &r {
        log::debug!("逐条关闭连接失败（id={id}）: {e}");
    }
    r
}

/// [`close_live_connections`] 的单条关闭并发上限。
const CLOSE_CONCURRENCY: usize = 16;

/// [`close_live_connections`] 的结果：成功 / 失败关闭条数（幽灵不计入任一侧）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CloseLiveOutcome {
    pub closed: usize,
    pub failed: usize,
    /// The Core explicitly reported a complete live snapshot.
    pub complete: bool,
}

/// gRPC 错误 → trait 错误。
///
/// [`ClientError::SnapshotTimeout`] 单独映射到 [`ManagementError::SnapshotTimeout`]（executor 据此
/// 跳过断连而非误判 PUT 失败）；其余（transport / tonic Status，含 Unauthenticated / DeadlineExceeded）
/// 统一 [`ManagementError::Call`] 并**保留原文**供日志定位。
fn map_err(e: ClientError) -> ManagementError {
    match e {
        ClientError::SnapshotTimeout => ManagementError::SnapshotTimeout,
        other => ManagementError::Call(other.to_string()),
    }
}

impl ManagementApi for GrpcManagementApi {
    fn select_outbound<'a, 'b, 'c, 'async_trait>(
        &'a self,
        selector_tag: &'b str,
        member_tag: &'c str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ManagementError>> + Send + 'async_trait>>
    where
        'a: 'async_trait,
        'b: 'async_trait,
        'c: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let client = self.client()?;
            let _write = SELECTOR_WRITE_FENCE.begin().await;
            let connected = client.captured_transport_live();
            client
                .select_outbound(selector_tag, member_tag)
                .await
                .map_err(|error| {
                    use polaris_singbox_grpc::tonic::Code;
                    if matches!(
                        &error,
                        ClientError::Status(status)
                            if matches!(
                                status.code(),
                                Code::DeadlineExceeded | Code::Cancelled
                            ) || connected && matches!(
                                status.code(),
                                Code::Unavailable | Code::Unknown | Code::Internal
                            )
                    ) {
                        ManagementError::SelectionUnconfirmed(error.to_string())
                    } else {
                        map_err(error)
                    }
                })
        })
    }

    fn close_connection<'a, 'b, 'async_trait>(
        &'a self,
        id: &'b str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ManagementError>> + Send + 'async_trait>>
    where
        'a: 'async_trait,
        'b: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.client()?.close_connection(id).await.map_err(map_err) })
    }

    fn first_connection_snapshot<'a, 'async_trait>(
        &'a self,
    ) -> Pin<
        Box<
            dyn Future<Output = Result<Vec<ConnectionSnapshot>, ManagementError>>
                + Send
                + 'async_trait,
        >,
    >
    where
        'a: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let conns = self
                .client()?
                .first_connection_snapshot()
                .await
                .map_err(map_err)?;
            Ok(conns
                .into_iter()
                .map(|c| ConnectionSnapshot {
                    id: c.id,
                    chains: c.chain_list,
                    closed_at: c.closed_at,
                })
                .collect())
        })
    }

    fn selector_connection_snapshot<'a, 'async_trait>(
        &'a self,
    ) -> Pin<
        Box<
            dyn Future<Output = Result<(Vec<ConnectionSnapshot>, bool), ManagementError>>
                + Send
                + 'async_trait,
        >,
    >
    where
        'a: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let (conns, complete) = self
                .client()?
                .live_connection_snapshot()
                .await
                .map_err(map_err)?;
            let entries = conns
                .into_iter()
                .map(|c| ConnectionSnapshot {
                    id: c.id,
                    chains: c.chain_list,
                    closed_at: 0,
                })
                .collect();
            Ok((entries, complete))
        })
    }
}

/// Process-wide fence over every write that can move the user egress (`proxy-selector`,
/// `rule-sel-*`, native wrappers, clash mode and runtime graph publication).
///
/// A writer enters before its RPC and leaves after it settles, so an unchanged
/// [`SelectorWriteFence::stable_epoch`] proves no such write landed in between. Probe selectors
/// do not pass through here and never revoke a subscription fetch.
pub(crate) static SELECTOR_WRITE_FENCE: SelectorWriteFence = SelectorWriteFence::new();

/// How long a writer waits for forced-proxy subscription fetches to drop before writing anyway.
const FORCED_FETCH_REVOKE_WAIT: std::time::Duration = std::time::Duration::from_millis(200);

pub(crate) struct SelectorWriteFence {
    epoch: AtomicU64,
    in_flight: AtomicU32,
    changed: Notify,
    forced_fetches: AtomicU32,
    fetch_released: Notify,
    last_timeout_log_secs: AtomicU64,
}

impl SelectorWriteFence {
    pub(crate) const fn new() -> Self {
        Self {
            epoch: AtomicU64::new(0),
            in_flight: AtomicU32::new(0),
            changed: Notify::const_new(),
            forced_fetches: AtomicU32::new(0),
            fetch_released: Notify::const_new(),
            last_timeout_log_secs: AtomicU64::new(0),
        }
    }

    /// Announce a write, then give forced-proxy fetches a bounded chance to drop before it lands.
    ///
    /// Revocation only drops futures and atomics, so it never needs a lock the writer may hold.
    pub(crate) async fn begin(&self) -> SelectorWriteGuard<'_> {
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.changed.notify_waiters();
        // Built before waiting: a cancelled writer still leaves the fence.
        let guard = SelectorWriteGuard(self);
        if tokio::time::timeout(FORCED_FETCH_REVOKE_WAIT, self.forced_fetches_released())
            .await
            .is_err()
        {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs());
            let last = self.last_timeout_log_secs.load(Ordering::Relaxed);
            if now.saturating_sub(last) >= 60
                && self
                    .last_timeout_log_secs
                    .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
            {
                log::warn!("出口写入等待强制经代理的订阅拉取撤销超时，照常写入");
            }
        }
        guard
    }

    /// `Some(epoch)` only while no write is in flight and none started during this read.
    pub(crate) fn stable_epoch(&self) -> Option<u64> {
        let before = self.epoch.load(Ordering::SeqCst);
        let idle = self.in_flight.load(Ordering::SeqCst) == 0;
        (idle && self.epoch.load(Ordering::SeqCst) == before).then_some(before)
    }

    /// Resolves once a write has started after `epoch` was observed stable.
    pub(crate) async fn changed_since(&self, epoch: u64) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.stable_epoch() != Some(epoch) {
                return;
            }
            changed.await;
        }
    }

    /// Registers an in-progress forced-proxy fetch that writers wait for in [`Self::begin`].
    pub(crate) fn forced_fetch(&self) -> ForcedFetchLease<'_> {
        self.forced_fetches.fetch_add(1, Ordering::SeqCst);
        ForcedFetchLease(self)
    }

    async fn forced_fetches_released(&self) {
        loop {
            let released = self.fetch_released.notified();
            tokio::pin!(released);
            released.as_mut().enable();
            if self.forced_fetches.load(Ordering::SeqCst) == 0 {
                return;
            }
            released.await;
        }
    }
}

pub(crate) struct SelectorWriteGuard<'a>(&'a SelectorWriteFence);

impl Drop for SelectorWriteGuard<'_> {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) struct ForcedFetchLease<'a>(&'a SelectorWriteFence);

impl Drop for ForcedFetchLease<'_> {
    fn drop(&mut self) {
        self.0.forced_fetches.fetch_sub(1, Ordering::SeqCst);
        self.0.fetch_released.notify_waiters();
    }
}

#[cfg(test)]
mod tests;
