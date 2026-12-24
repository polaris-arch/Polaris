//! polaris-singbox-grpc — sing-box 1.14 管理 API（daemon.StartedService）的 tonic gRPC 客户端。
//!
//! 移植自 上游 `src/main/services/singbox-api-client.ts`（722 行）。Polaris 用 @grpc/grpc-js + proto-loader，
//! proto 内嵌在 TS 里；本 crate 把 proto vendored 进 `proto/started_service.proto`，经 build.rs（tonic-prost-build）编译。
//!
//! 暴露面（clash 等价管理方法）：
//! - [`SingBoxApiClient::select_outbound`]：selector group 内热切换出站（`SelectOutbound`）。
//! - [`SingBoxApiClient::first_groups_snapshot`]：读回各 group 的**运行期**选择（`SubscribeGroups` 首帧）。
//! - [`SingBoxApiClient::close_connection`] / [`SingBoxApiClient::close_all_connections`]：关单/全连接。
//! - [`SingBoxApiClient::subscribe_status`]：Status 流（内存/goroutine/上下行速率/累计）→ tokio Stream。
//! - [`SingBoxApiClient::subscribe_connections`]：Connection 事件流（NEW/UPDATE/CLOSED 增量 + reset）→ tokio Stream。
//! - [`SingBoxApiClient::subscribe_tailscale_status`]：Tailscale STATUS 流（全量端点快照：backendState/self/peers）→ tokio Stream。
//! - [`SingBoxApiClient::set_tailscale_exit_node`]：热重设 Tailscale 出口节点（按 stableID，不重启核）。
//! - [`SingBoxApiClient::start_taildrop_send`]：Taildrop 多文件双向流（请求体与服务端进度并发）。
//! - [`SingBoxApiClient::default_log_level`]：读回核**此刻实际**在用的日志级别（`GetDefaultLogLevel`）。
//! - [`SingBoxApiClient::subscribe_logs`] / [`SingBoxApiClient::clear_logs`]：核日志流（结构化级别 +
//!   首帧 reset 带历史）与核侧日志环清空。
//!
//! 通道：sing-box 管理 API 走 **h2c**（HTTP/2 cleartext，非 TLS）——见私有 `h2c` 模块。
//! 认证：per-call metadata 注入 `authorization: Bearer <secret>`（secret 空则免认证）。
//! 重连：流断开后按周期自动重连（对齐 上游 `subscribeStream` 2s 重建策略）——见私有 `reconnect` 模块。
//!
//! # 关于日志流的一处**已订正**记载
//!
//! 本文件此前写着「daemon.StartedService 没有 Log 流，日志订阅属 clash-api 层」。那是错的：
//! 上游 `daemon/started_service.proto` 逐字含 `rpc SubscribeLog(google.protobuf.Empty) returns(stream Log)`
//! 与 `rpc ClearLogs(...)`（v1.14.0-beta.7 实读）。那句记载的代价是本仓一直在**猜**核日志的级别
//! （按行内 `FATAL`/`WARN` 等字符串 token 判），并为了看 debug 去改核配置 + 重启核（旧
//! `diagnosticCapture` 机制）。现已按上游契约接回结构化流，两者一并撤掉。
//!
//! 见 `~/docs/polaris/design/polaris-system-design.md` §B.2（crate 边界）。

#![forbid(unsafe_code)]

pub mod daemon {
    //! prost 编译产物（OUT_DIR/daemon.rs）。消息类型 + `StartedServiceClient`。
    include!(concat!(env!("OUT_DIR"), "/daemon.rs"));
}

mod connection_events;
mod h2c;
mod reconnect;
mod runtime_config;
pub use connection_events::{ConnectionEventFrame, ConnectionEventFrames, ConnectionEventStream};
pub use runtime_config::{
    ApiHandoffMetadata, ExitIpProbeError, RuntimeConfigError, RuntimeStatusEnvelope,
    RUNTIME_CONFIG_MAX_MESSAGE_BYTES,
};

// vendored proto ⇄ 真核 wire 契约对拍器。**同一份文件被多处 `include!`**：
// `build.rs`（release 硬门，对拍随包核）、`tests/` 下的 wire 测试（开发机 + 无核的机制自验）、
// 以及这里（把吃字节的判据作为库 API 再导出）。
//
// 应用执行的内核只从安装包的资源目录解析，没有在线换核、也没有导入自带内核的入口，所以运行期
// 没有「即将换上的另一份内核」需要对拍，本库也不在运行期主动对拍任何内核；随包核的对拍发生在
// 构建期（`build.rs`）。这里保留的 [`proto_wire_check::verdict_for_core_bytes`] 只回答一件事：
// 给定的这份字节，其 wire 形状与 vendored proto 是否一致。它不回答这份内核是否与应用版本配套。
//
// 不做成 `mod`：`build.rs` 不能依赖它正在构建的这个 crate，而各处必须共用同一份判据与符号表。
// 模块里的 `repo_root()` / `bundled_cores()` 依赖 `CARGO_MANIFEST_DIR`（构建期常量），
// 运行期无意义；库 API 只再导出吃字节、不碰路径的那一个。
include!("../proto_wire_check.rs");

pub use proto_wire_check::{verdict_for_core_bytes, WireVerdict};
pub use reconnect::{ReconnectConfig, ReconnectingStream};

/// tonic 再导出。
///
/// [`ClientError::Status`] 内嵌 `tonic::Status`，消费方要区分 Unauthenticated(16) / DeadlineExceeded(4)
/// 等状态码就必须能命名 `tonic::Code` —— 不再导出的话，消费方唯一的出路是自己也依赖 tonic 并
/// 锁死同一版本（版本一漂移，`Status` 就是两个不同的类型）。公开 API 暴露了第三方类型就该连带
/// 再导出该 crate，这是 tonic 生态的通行做法。
pub use tonic;
// The native Dashboard also decodes these same generated messages over gRPC-Web.
pub use prost::Message;

use daemon::started_service_client::StartedServiceClient;
use std::time::Duration;
use tonic::transport::Channel;
use tonic::Request;

pub type StatusFrames = tonic::Streaming<daemon::Status>;
pub type LogFrames = tonic::Streaming<daemon::Log>;

/// unary 调用 deadline：对齐 上游 `UNARY_DEADLINE_MS`（2000ms）。
/// 核启动中（TCP accept 但 StartedService 方法尚未 serve）或 wedged 时 gRPC 永不返回 →
/// UI Close/Close-All 按钮永久 spinner；2s deadline 保证必 settle（DEADLINE_EXCEEDED）。
///
/// 它管的是**整次调用**：从调用方发起，到拿到应答或错误，含 lazy channel 的拨号。两层各管一段：
/// - 请求上的 `grpc-timeout`（`Request::set_timeout`）：tonic 在 channel 就绪**之后**才起算，
///   同时把期限告知服务端；它管不到拨号。
/// - `within_unary_deadline`：从发起起算的本地时钟，把拨号也算在内。
///
/// 拨号本身另以 [`CONNECT_TIMEOUT`] 为限（不分摊本期限：连得上时应答仍有完整的 2s）。
pub const UNARY_DEADLINE: Duration = Duration::from_millis(2000);

/// 单次 TCP 拨号的上限，对经本 crate 的每条 channel 生效（unary、快照、各条流的建流与重连）。
///
/// 端点恒是本机回环，连得上时拨号是亚毫秒级的；到这个时限还没连上，等同于连不上，报
/// `Unavailable`，与对端拒连同一类。取 [`UNARY_DEADLINE`] 的一半：没人监听而系统又迟迟不报拒连时
/// （Windows 对回环拒连要重发 SYN，约 2s 才报回），调用在期限之内就以「连不上」收场，而不是恰好
/// 压在期限上、报成哪一种错误全凭先后。
pub const CONNECT_TIMEOUT: Duration = Duration::from_millis(1000);

/// 连接首帧快照兜底超时：对齐 上游 `closeOldNodeConnectionsAfterHotSwitch` 的
/// `guard = setTimeout(..., 3000)`。首帧不来 → 放弃断连（宁可漏关，不泄漏订阅、不阻断已成功的热切换）。
pub const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(3);

/// 连接首帧订阅的推送间隔（纳秒）。对齐 上游 `subscribeConnections(1_000_000_000, cb)`——
/// 只取首帧（reset 全量），间隔实际不影响结果。
const SNAPSHOT_INTERVAL_NS: i64 = 1_000_000_000;

// Match the daemon's limits for the one-shot ID and outbound chain projection.
const CONNECTION_SNAPSHOT_MAX_FRAME_BYTES: usize = 256 * 1024;
const CONNECTION_SNAPSHOT_MAX_BYTES: usize = 4 * 1024 * 1024;

/// 接收旧核完整帧和暂存新核分批快照共用的字节上限。
pub const CONNECTION_EVENTS_MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

/// sing-box 管理 API 端点描述（host + port）。本地端点 → h2c（明文 HTTP/2）。
#[derive(Clone, Debug)]
pub struct Endpoint {
    host: String,
    port: u16,
}

impl Endpoint {
    /// 新建端点。`host` 为 IP/域名（IPv6 字面量如 `::1` 也接受，`target()` 会自动方括号包裹）。
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
        }
    }
    /// gRPC target 字符串。裸 IPv6 字面量（含 `:` 但不以 `[` 开头）方括号包裹，否则 `::1:9090` 非法。
    /// 对齐 上游 `target()` 判定（含 `:` 即包裹，最宽）。
    fn target(&self) -> String {
        let host = if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        format!("{host}:{}", self.port)
    }
}

/// sing-box 管理 API 的 tonic gRPC 客户端（clash 等价管理方法 + 流订阅）。
///
/// 构造时建立一条 h2c（或 TLS）长连接的 lazy channel；所有 unary/stream 调用复用该 channel。
/// Bearer secret 经 per-call metadata 注入（h2c 下 grpc-js call credentials 不可用，Rust 侧同理——
/// 走 per-request metadata 而非 channel-level creds，对齐 上游 `authMetadata`）。
#[derive(Clone)]
pub struct SingBoxApiClient {
    channel: Channel,
    capture: Option<std::sync::Arc<h2c::CapturedTransport>>,
    _retained_lifetime: Option<std::sync::Arc<dyn ApiClientLifetime>>,
    /// 原始 target（`host:port`，IPv6 已方括号包裹）；流订阅重连用（h2c::connect_h2c 会自加 http://）。
    target: String,
    secret: Option<String>,
    authorization: Option<tonic::metadata::MetadataValue<tonic::metadata::Ascii>>,
}

/// A caller-owned API epoch. Cancellation drops the actual RPC/stream future;
/// the lease remains retained until its client and escaped streams have unwound.
pub trait ApiClientLifetime: Send + Sync {
    fn cancelled(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>>;
}

async fn in_api_lifetime<T>(
    lifetime: &Option<std::sync::Arc<dyn ApiClientLifetime>>,
    call: impl std::future::Future<Output = Result<T, ClientError>>,
) -> Result<T, ClientError> {
    if let Some(lifetime) = lifetime {
        tokio::select! {
            biased;
            _ = lifetime.cancelled() => Err(ClientError::Status(tonic::Status::cancelled("management API epoch sealed"))),
            result = call => result,
        }
    } else {
        call.await
    }
}

/// 把一次 unary 调用收在指定预算内，从发起起算。
///
/// 到期一律报 `DeadlineExceeded`。tonic 自己那只按 `grpc-timeout` 走的本地时钟到期时报的是
/// `Cancelled`，两只时钟取同一个期限、谁先被看见不确定，所以「已到期限的 `Cancelled`」也归到这里
/// —— 调用方看到的到期只有一种说法。
async fn within_unary_deadline<T>(
    deadline: Duration,
    call: impl std::future::Future<Output = Result<T, tonic::Status>>,
) -> Result<T, ClientError> {
    let expired = || {
        ClientError::Status(tonic::Status::deadline_exceeded(format!(
            "no answer from the management API within {deadline:?}"
        )))
    };
    let started = tokio::time::Instant::now();
    match tokio::time::timeout(deadline, call).await {
        Err(_) => Err(expired()),
        Ok(Err(status))
            if status.code() == tonic::Code::Cancelled && started.elapsed() >= deadline =>
        {
            Err(expired())
        }
        Ok(answer) => Ok(answer?),
    }
}

impl SingBoxApiClient {
    /// 连接端点（h2c，明文 HTTP/2）。`secret` 空串 → 免认证；否则 per-call 注入 Bearer。
    pub async fn connect(
        endpoint: Endpoint,
        secret: impl Into<String>,
    ) -> Result<Self, ClientError> {
        Self::connect_inner(endpoint, secret.into(), false).await
    }
    /// Preserve one already trusted control transport. A successful TCP capture
    /// can never be replaced by a later listener occupying the same address.
    pub async fn connect_captured(
        endpoint: Endpoint,
        secret: impl Into<String>,
    ) -> Result<Self, ClientError> {
        Self::connect_inner(endpoint, secret.into(), true).await
    }
    pub fn captured_transport_live(&self) -> bool {
        self.capture.as_ref().is_some_and(|c| c.live())
    }
    pub fn on_captured_transport_closed(&self, callback: std::sync::Arc<dyn Fn() + Send + Sync>) {
        if let Some(c) = &self.capture {
            c.on_closed(callback)
        }
    }
    /// Retain the caller's existing resource lease, not an authentication claim.
    pub fn retain_lifetime(mut self, guard: impl ApiClientLifetime + 'static) -> Self {
        self._retained_lifetime = Some(std::sync::Arc::new(guard));
        self
    }
    async fn connect_inner(
        endpoint: Endpoint,
        secret: String,
        captured: bool,
    ) -> Result<Self, ClientError> {
        let target = endpoint.target();
        let secret = {
            let s = secret;
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        };
        // Reuse reconnect admission and retain only validated metadata for infallible calls.
        // Reject malformed credentials before constructing a channel; never drop auth on error.
        let authorization = reconnect::auth_request(&secret, ())
            .map_err(|_| {
                ClientError::Status(tonic::Status::invalid_argument(
                    "management API secret cannot be encoded as authorization metadata",
                ))
            })?
            .metadata()
            .get("authorization")
            .cloned();
        let (channel, capture) = if captured {
            let (channel, capture) = h2c::connect_captured(&target)?;
            (channel, Some(capture))
        } else {
            (h2c::connect_h2c(&target).await?, None)
        };
        Ok(Self {
            channel,
            capture,
            _retained_lifetime: None,
            target,
            secret,
            authorization,
        })
    }

    async fn unary<T>(
        &self,
        call: impl std::future::Future<Output = Result<T, tonic::Status>>,
    ) -> Result<T, ClientError> {
        self.unary_with_deadline(UNARY_DEADLINE, call).await
    }

    async fn unary_with_deadline<T>(
        &self,
        deadline: Duration,
        call: impl std::future::Future<Output = Result<T, tonic::Status>>,
    ) -> Result<T, ClientError> {
        in_api_lifetime(
            &self._retained_lifetime,
            within_unary_deadline(deadline, call),
        )
        .await
    }

    /// 注入 Bearer metadata 的请求包装。secret 空则原样返回（免认证）。
    fn with_auth<R>(&self, mut req: Request<R>) -> Request<R> {
        if let Some(authorization) = &self.authorization {
            req.metadata_mut()
                .insert("authorization", authorization.clone());
        }
        req
    }

    fn client(&self) -> StartedServiceClient<Channel> {
        // clone()：tonic Channel 是 Arc 内柄，克隆廉价，每次调用建独立 client stub（&mut 自洽）。
        StartedServiceClient::new(self.channel.clone())
    }

    /// clash 等价：在 selector group 内热切换出站。
    /// `selector_tag` = group tag，`member_tag` = 目标出站 tag。
    /// 带 [`UNARY_DEADLINE`] deadline 保证必 settle。
    pub async fn select_outbound(
        &self,
        selector_tag: impl Into<String>,
        member_tag: impl Into<String>,
    ) -> Result<(), ClientError> {
        self.select_outbound_request(selector_tag.into(), member_tag.into(), None)
            .await
    }

    /// Returns false for Core's precondition rejection, which guarantees zero selector mutation.
    /// Use after this Core has advertised support on a trusted status response.
    pub async fn select_outbound_on_probe_graph(
        &self,
        selector_tag: &str,
        member_tag: &str,
        graph: &str,
    ) -> Result<bool, ClientError> {
        let result = self
            .select_outbound_request(selector_tag.into(), member_tag.into(), Some(graph))
            .await;
        match result {
            Ok(()) => Ok(true),
            Err(ClientError::Status(status))
                if status.code() == tonic::Code::FailedPrecondition =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    async fn select_outbound_request(
        &self,
        group_tag: String,
        outbound_tag: String,
        graph: Option<&str>,
    ) -> Result<(), ClientError> {
        let mut c = self.client();
        let mut req = self.with_auth(Request::new(daemon::SelectOutboundRequest {
            group_tag,
            outbound_tag,
        }));
        if let Some(graph) = graph {
            let graph = graph.parse().map_err(|_| {
                tonic::Status::invalid_argument("invalid expected probe graph metadata")
            })?;
            req.metadata_mut().insert("x-polaris-probe-graph", graph);
        }
        req.set_timeout(UNARY_DEADLINE);
        self.unary(c.select_outbound(req)).await?;
        Ok(())
    }

    /// Set Core's persisted presentation preference for this group.
    pub async fn set_group_expanded(
        &self,
        group_tag: String,
        is_expand: bool,
    ) -> Result<(), ClientError> {
        let mut client = self.client();
        let mut request = self.with_auth(Request::new(daemon::SetGroupExpandRequest {
            group_tag,
            is_expand,
        }));
        request.set_timeout(UNARY_DEADLINE);
        self.unary(client.set_group_expand(request)).await?;
        Ok(())
    }

    /// Request an existing native HTTP URLTest. Acceptance is not completion; consume
    /// SubscribeGroups history before reporting a measured result.
    pub async fn url_test(&self, outbound_tag: impl Into<String>) -> Result<(), ClientError> {
        let mut client = self.client();
        let mut request = self.with_auth(Request::new(daemon::UrlTestRequest {
            outbound_tag: outbound_tag.into(),
        }));
        request.set_timeout(UNARY_DEADLINE);
        self.unary(client.url_test(request)).await?;
        Ok(())
    }

    /// Non-reconnecting observation stream so consumers can invalidate their
    /// confirmed state immediately on disconnect rather than displaying stale truth.
    pub async fn open_groups(&self) -> Result<tonic::Streaming<daemon::Groups>, ClientError> {
        let mut client = self.client();
        let request = self.with_auth(Request::new(daemon::Empty {}));
        match in_api_lifetime(&self._retained_lifetime, async {
            Ok(tokio::time::timeout(SNAPSHOT_TIMEOUT, client.subscribe_groups(request)).await)
        })
        .await?
        {
            Ok(stream) => Ok(stream?.into_inner()),
            Err(_) => Err(ClientError::SnapshotTimeout),
        }
    }

    /// Native groups publish changes after measurements/selections. No polling timer.
    pub fn subscribe_groups(&self, cfg: ReconnectConfig) -> ReconnectingStream<daemon::Groups> {
        reconnect::subscribe_groups(self.target.clone(), self.secret.clone(), cfg)
    }

    /// Native dynamic route/DNS policy. The server may silently ignore an invalid mode;
    /// callers must compare a subsequent status read with the requested mode.
    pub async fn set_clash_mode(&self, mode: impl Into<String>) -> Result<(), ClientError> {
        let mut c = self.client();
        let mut req = self.with_auth(Request::new(daemon::ClashMode { mode: mode.into() }));
        req.set_timeout(UNARY_DEADLINE);
        self.unary(c.set_clash_mode(req)).await?;
        Ok(())
    }

    pub async fn get_clash_mode_status(&self) -> Result<daemon::ClashModeStatus, ClientError> {
        let mut c = self.client();
        let mut req = self.with_auth(Request::new(daemon::Empty {}));
        req.set_timeout(UNARY_DEADLINE);
        Ok(self.unary(c.get_clash_mode_status(req)).await?.into_inner())
    }

    /// Read active rule-set state from this authenticated core instance.
    pub async fn get_rule_set_status(
        &self,
        tags: Vec<String>,
    ) -> Result<daemon::RuleSetStatusResponse, ClientError> {
        let mut c = self.client();
        let mut req = self.with_auth(Request::new(daemon::RuleSetStatusRequest { tags }));
        req.set_timeout(UNARY_DEADLINE);
        Ok(self.unary(c.get_rule_set_status(req)).await?.into_inner())
    }

    /// Tailscale：热重设出口节点（不重启核）。按 `endpoint_tag` 定位具体 tailscale 端点，
    /// `stable_id` = 目标出口节点的 `TailscalePeer.stableID`（对齐 proto `SetTailscaleExitNodeRequest`）。
    /// 服务端按 stableID EditPrefs{ExitNodeID}，幂等。带 [`UNARY_DEADLINE`] deadline 保证必 settle。
    pub async fn set_tailscale_exit_node(
        &self,
        endpoint_tag: impl Into<String>,
        stable_id: impl Into<String>,
    ) -> Result<(), ClientError> {
        let mut c = self.client();
        let mut req = self.with_auth(Request::new(daemon::SetTailscaleExitNodeRequest {
            endpoint_tag: endpoint_tag.into(),
            stable_id: stable_id.into(),
        }));
        req.set_timeout(UNARY_DEADLINE);
        self.unary(c.set_tailscale_exit_node(req)).await?;
        Ok(())
    }

    /// OpenConnect：提交当前交互式认证挑战的表单或浏览器结果。
    pub async fn submit_openconnect_auth_response(
        &self,
        submission: daemon::OpenConnectAuthResponseSubmission,
    ) -> Result<(), ClientError> {
        let mut c = self.client();
        let mut req = self.with_auth(Request::new(submission));
        req.set_timeout(UNARY_DEADLINE);
        self.unary(c.submit_open_connect_auth_response(req)).await?;
        Ok(())
    }

    /// OpenConnect：取消当前认证挑战。
    pub async fn cancel_openconnect_auth_challenge(
        &self,
        cancel: daemon::OpenConnectAuthChallengeCancel,
    ) -> Result<(), ClientError> {
        let mut c = self.client();
        let mut req = self.with_auth(Request::new(cancel));
        req.set_timeout(UNARY_DEADLINE);
        self.unary(c.cancel_open_connect_auth_challenge(req))
            .await?;
        Ok(())
    }

    /// OpenVPN：提交当前凭据、动态口令或确认挑战。
    pub async fn submit_openvpn_challenge_response(
        &self,
        submission: daemon::OpenVpnChallengeSubmission,
    ) -> Result<(), ClientError> {
        let mut c = self.client();
        let mut req = self.with_auth(Request::new(submission));
        req.set_timeout(UNARY_DEADLINE);
        self.unary(c.submit_open_vpn_challenge_response(req))
            .await?;
        Ok(())
    }

    /// OpenVPN：取消当前认证挑战。
    pub async fn cancel_openvpn_challenge(
        &self,
        cancel: daemon::OpenVpnChallengeCancel,
    ) -> Result<(), ClientError> {
        let mut c = self.client();
        let mut req = self.with_auth(Request::new(cancel));
        req.set_timeout(UNARY_DEADLINE);
        self.unary(c.cancel_open_vpn_challenge(req)).await?;
        Ok(())
    }

    /// clash 等价：按 id 关闭单条连接。
    pub async fn close_connection(&self, id: impl Into<String>) -> Result<(), ClientError> {
        let mut c = self.client();
        let mut req = self.with_auth(Request::new(daemon::CloseConnectionRequest {
            id: id.into(),
        }));
        req.set_timeout(UNARY_DEADLINE);
        self.unary(c.close_connection(req)).await?;
        Ok(())
    }

    /// clash 等价：关闭全部连接（Empty 请求）。
    ///
    /// ⚠️ 服务端（sing-box `daemon/started_service.go:1107`）除关路由连接外还会
    /// `connectionManager.CloseAll()`，**同时关闭默认拨号器登记的全部 socket（含节点传输，如 MASQUE
    /// QUIC / DoH）**。仅关闭路由连接时，可取快照并逐条调用 [`Self::close_connection`]。
    pub async fn close_all_connections(&self) -> Result<(), ClientError> {
        let mut c = self.client();
        let mut req = self.with_auth(Request::new(daemon::Empty {}));
        req.set_timeout(UNARY_DEADLINE);
        self.unary(c.close_all_connections(req)).await?;
        Ok(())
    }

    /// Report the version of the running service on this authenticated API listener.
    pub async fn get_version(&self) -> Result<daemon::Version, ClientError> {
        let mut client = self.client();
        let mut request = self.with_auth(Request::new(daemon::Empty {}));
        request.set_timeout(UNARY_DEADLINE);
        Ok(self.unary(client.get_version(request)).await?.into_inner())
    }

    /// Report when the running service started, in Unix milliseconds.
    pub async fn get_started_at(&self) -> Result<i64, ClientError> {
        let mut client = self.client();
        let mut request = self.with_auth(Request::new(daemon::Empty {}));
        request.set_timeout(UNARY_DEADLINE);
        Ok(self
            .unary(client.get_started_at(request))
            .await?
            .into_inner()
            .started_at)
    }

    /// Read the running service's configuration deprecation notices.
    pub async fn get_deprecated_warnings(
        &self,
        language: &'static str,
    ) -> Result<daemon::DeprecatedWarnings, ClientError> {
        let mut client = self.client();
        let mut request = self.with_auth(Request::new(daemon::Empty {}));
        request.set_timeout(UNARY_DEADLINE);
        request.metadata_mut().insert(
            "accept-language",
            tonic::metadata::MetadataValue::from_static(language),
        );
        Ok(self
            .unary(client.get_deprecated_warnings(request))
            .await?
            .into_inner())
    }

    /// 读回核**此刻实际**在用的日志级别（`GetDefaultLogLevel` → `logFactory.Level()`）。
    ///
    /// # 它回答的问题，以及为什么 `config.logLevel` 回答不了
    ///
    /// 盘上那个值是「我写下的意图」，与核在跑的级别有两条已实证的分叉：
    /// ① 隐私锁开启时生成侧走 `LogLevel::effective(privacy)` 抬到 ≥warn（核跑 warn，UI 显示 info）；
    /// ② 配置暂存态下改级别是零 IPC 零磁盘写（控件已高亮新级别，核仍按旧级别记录）。
    /// 两条都不是渲染端能自己补偿的 —— 只有把核的值读回来才算自证。
    ///
    /// # 核未运行时**必然**报错，这是设计内的
    ///
    /// 服务端先 RLock 检查 `serviceStatus.Status ∈ {STARTING, STARTED}`，否则返回 `os.ErrInvalid`
    /// （gRPC 侧现形为一个 `Status`）。调用方必须把它呈现成明确的「未知/未运行」态，
    /// **不得回落成某个具体级别** —— 回落出来的那个值一定是「我写下的值」，这处自证就退化成
    /// 它本要揭穿的那句谎。
    ///
    /// 带 [`UNARY_DEADLINE`] deadline 保证必 settle（核 wedged 时不挂死 UI）。
    pub async fn default_log_level(&self) -> Result<daemon::LogLevel, ClientError> {
        let mut c = self.client();
        let mut req = self.with_auth(Request::new(daemon::Empty {}));
        req.set_timeout(UNARY_DEADLINE);
        let resp = self.unary(c.get_default_log_level(req)).await?.into_inner();
        // prost 对未知枚举值回落 default(=PANIC)，那会把「上游加了新级别」伪装成「核在 panic 级」。
        // 故用 try_from 自己判：识别不出就报错，由调用方呈现成「未知」——不猜。
        daemon::LogLevel::try_from(resp.level).map_err(|_| {
            ClientError::Status(tonic::Status::out_of_range(format!(
                "核返回了本仓不认识的日志级别序号 {}（上游 LogLevel 枚举可能已扩），\
                 拒绝猜测——请对着随包核 descriptor 更新 proto/started_service.proto",
                resp.level
            )))
        })
    }

    /// 取连接列表**首帧全量快照**，带 [`SNAPSHOT_TIMEOUT`] 兜底。
    ///
    /// SubscribeConnections 的首帧是 reset 帧（内核当前全量连接），Polaris
    /// `closeOldNodeConnectionsAfterHotSwitch` 正是订阅后取首帧即退订。此处用**一次性**订阅
    /// （非 [`Self::subscribe_connections`] 的自动重连流）：取到首帧即 drop stream → 连接自然关闭。
    ///
    /// 首帧超时（3s）→ [`ClientError::SnapshotTimeout`]（调用方跳过断连，不阻断已成功的 PUT）。
    /// 返回快照含**已关闭的死连接**（内核历史环）——由调用方按 `closedAt` 过滤。
    pub async fn first_connection_snapshot(&self) -> Result<Vec<daemon::Connection>, ClientError> {
        self.within_snapshot_deadline(async {
            Ok(self
                .first_connection_reset()
                .await?
                .map(|ev| ev.events.into_iter().filter_map(|e| e.connection).collect())
                .unwrap_or_default())
        })
        .await
    }

    /// Read the active connection IDs and chains used by selector disconnects.
    /// Only the dedicated RPC confirms completeness. A legacy reset can supply
    /// candidates, but cannot prove that a previously observed ID has gone away.
    pub async fn live_connection_snapshot(
        &self,
    ) -> Result<(Vec<daemon::ConnectionSnapshotEntry>, bool), ClientError> {
        self.within_snapshot_deadline(async {
            let mut client = self
                .client()
                .max_decoding_message_size(CONNECTION_SNAPSHOT_MAX_FRAME_BYTES);
            let mut request = self.with_auth(Request::new(daemon::Empty {}));
            request.set_timeout(SNAPSHOT_TIMEOUT);
            // Older grpc-go h2c servers can report an unknown RPC in trailers
            // after sending headers, so also include the first message read.
            let open = async {
                let mut stream = client
                    .stream_connection_snapshot(request)
                    .await?
                    .into_inner();
                let first = stream.message().await?;
                Ok::<_, tonic::Status>((stream, first))
            };
            let (mut stream, mut next) = match open.await {
                Ok(opened) => opened,
                Err(status) if status.code() == tonic::Code::Unimplemented => {
                    let entries = self
                        .first_connection_reset()
                        .await?
                        .into_iter()
                        .flat_map(|frame| frame.events)
                        .filter_map(|event| event.connection)
                        .filter(|conn| conn.closed_at <= 0)
                        .map(|conn| daemon::ConnectionSnapshotEntry {
                            id: conn.id,
                            chain_list: conn.chain_list,
                        })
                        .collect();
                    return Ok((entries, false));
                }
                Err(status) => return Err(status.into()),
            };

            let mut entries = Vec::new();
            let mut bytes = 0;
            while let Some(chunk) = next {
                if chunk.complete {
                    if chunk.entries.is_empty() && stream.message().await?.is_none() {
                        return Ok((entries, true));
                    }
                    return Err(tonic::Status::data_loss("invalid snapshot completion").into());
                }
                if chunk.entries.is_empty() {
                    return Err(tonic::Status::data_loss("empty snapshot data frame").into());
                }
                bytes += prost::Message::encoded_len(&chunk);
                if bytes > CONNECTION_SNAPSHOT_MAX_BYTES {
                    return Err(tonic::Status::resource_exhausted(
                        "connection snapshot exceeds its byte limit",
                    )
                    .into());
                }
                entries.extend(chunk.entries);
                next = stream.message().await?;
            }
            Err(tonic::Status::data_loss("connection snapshot ended before completion").into())
        })
        .await
    }

    async fn first_connection_reset(
        &self,
    ) -> Result<Option<daemon::ConnectionEvents>, ClientError> {
        let mut c = self
            .client()
            .max_decoding_message_size(CONNECTION_EVENTS_MAX_FRAME_BYTES);
        let req = self.with_auth(Request::new(daemon::SubscribeConnectionsRequest {
            interval: SNAPSHOT_INTERVAL_NS,
            batch_frames: true,
        }));
        let mut stream =
            ConnectionEventStream::new(c.subscribe_connections(req).await?.into_inner());
        Ok(stream.message().await?)
    }

    async fn within_snapshot_deadline<T>(
        &self,
        fut: impl std::future::Future<Output = Result<T, ClientError>>,
    ) -> Result<T, ClientError> {
        // The same deadline covers opening, reading, and any legacy fallback.
        match in_api_lifetime(&self._retained_lifetime, async {
            Ok(tokio::time::timeout(SNAPSHOT_TIMEOUT, fut).await)
        })
        .await?
        {
            Ok(r) => r,
            Err(_) => Err(ClientError::SnapshotTimeout),
        }
    }

    /// 订阅 Connection 事件流的**单会话**版本：不自动重连，流断即结束。
    ///
    /// 给必须绑定在同一个核实例上的读取用：[`Self::subscribe_connections`] 断开后会重建，重建出来的
    /// 流可能已经连到换代后的核。首帧是全量（活动连接加内核保留的已关闭连接），其后的新增与关闭
    /// 即时推送；`interval_ns` 只管流量增量帧的节奏。建流带 [`SNAPSHOT_TIMEOUT`] 兜底。
    ///
    /// 单帧解码上限取 [`CONNECTION_EVENTS_MAX_FRAME_BYTES`]（理由见该常量）。
    pub async fn connection_events_once(
        &self,
        interval_ns: i64,
    ) -> Result<ConnectionEventStream, ClientError> {
        let mut c = self
            .client()
            .max_decoding_message_size(CONNECTION_EVENTS_MAX_FRAME_BYTES);
        let req = self.with_auth(Request::new(daemon::SubscribeConnectionsRequest {
            interval: interval_ns,
            batch_frames: true,
        }));
        match in_api_lifetime(&self._retained_lifetime, async {
            Ok(tokio::time::timeout(SNAPSHOT_TIMEOUT, c.subscribe_connections(req)).await)
        })
        .await?
        {
            Ok(stream) => Ok(ConnectionEventStream::new(stream?.into_inner())),
            Err(_) => Err(ClientError::SnapshotTimeout),
        }
    }

    /// 连到 `endpoint` 并开一条单会话的 Connection 事件流（[`Self::connection_events_once`]）。
    ///
    /// 只用调用方给的端点与 secret，不读任何运行态：流属于调用方指定的那个核，核换代后它自己结束。
    pub async fn connection_events_at(
        endpoint: Endpoint,
        secret: impl Into<String>,
        interval_ns: i64,
    ) -> Result<ConnectionEventStream, ClientError> {
        Self::connect(endpoint, secret)
            .await?
            .connection_events_once(interval_ns)
            .await
    }

    /// 取各出站 group 的**运行期选择**快照（`SubscribeGroups` 首帧），带 [`SNAPSHOT_TIMEOUT`] 兜底。
    ///
    /// # 为什么是「订阅取首帧」而不是一次 unary
    ///
    /// 上游 `daemon.StartedService` **没有** unary 的 group 读方法，只有这条 server-stream。但它的
    /// 服务端实现在进入等待前先发一帧当前快照（见 proto 内注释引的 `started_service.go`），所以
    /// 「订阅 → 取首帧 → drop stream」就是一次完整的一次性读，与 [`Self::first_connection_snapshot`]
    /// 同型。drop 即关流，不留后台订阅。
    ///
    /// 返回的每个 `Group` 里，`selected` 是**核此刻实际指着的成员 tag**——与生成 config 的 `default`
    /// 可能分叉（`cache_file.store_selected` 起核时覆盖），这正是本方法存在的理由。
    ///
    /// 流直接结束（无帧）→ 空快照，**非错误**（核正在停 / 尚无 group）。调用方据「查不到 group」
    /// 与「查到但值不对」分别处置，不得把前者当后者。
    pub async fn first_groups_snapshot(&self) -> Result<Vec<daemon::Group>, ClientError> {
        let mut c = self.client();
        let req = self.with_auth(Request::new(daemon::Empty {}));
        let fut = async move {
            let mut stream = c.subscribe_groups(req).await?.into_inner();
            let first = stream.message().await?;
            Ok::<_, ClientError>(first.map(|g| g.group).unwrap_or_default())
        };
        // deadline 必须裹住「建流 + 首帧」整体：服务端的 `waitForStarted` 会在核尚未 STARTED 时
        // 一直挂着，没有这层超时就是永久挂起（同 `first_connection_snapshot` 的理由）。
        match in_api_lifetime(&self._retained_lifetime, async {
            Ok(tokio::time::timeout(SNAPSHOT_TIMEOUT, fut).await)
        })
        .await?
        {
            Ok(r) => r,
            Err(_) => Err(ClientError::SnapshotTimeout),
        }
    }

    /// Read one admitted outbounds snapshot for the measurement picker.
    /// Dropping the stream after its first frame leaves no background demand.
    pub async fn first_outbounds_snapshot(&self) -> Result<Vec<daemon::GroupItem>, ClientError> {
        let mut client = self.client();
        let request = self.with_auth(Request::new(daemon::Empty {}));
        let first = async move {
            let mut stream = client.subscribe_outbounds(request).await?.into_inner();
            stream
                .message()
                .await?
                .map(|frame| frame.outbounds)
                .ok_or_else(|| {
                    tonic::Status::unavailable("outbounds snapshot is unavailable").into()
                })
        };
        in_api_lifetime(&self._retained_lifetime, async {
            tokio::time::timeout(SNAPSHOT_TIMEOUT, first)
                .await
                .map_err(|_| ClientError::SnapshotTimeout)?
        })
        .await
    }

    /// Ping one explicitly selected peer through the authenticated Tailscale endpoint.
    pub async fn start_tailscale_ping(
        &self,
        request: daemon::TailscalePingRequest,
    ) -> Result<tonic::Streaming<daemon::TailscalePingResponse>, ClientError> {
        let mut client = self.client();
        let request = self.with_auth(Request::new(request));
        in_api_lifetime(&self._retained_lifetime, async {
            Ok(client.start_tailscale_ping(request).await?.into_inner())
        })
        .await
    }

    /// Open one user-requested Core measurement on the captured connection.
    /// The caller bounds the run and drops the stream to cancel it.
    pub async fn start_network_quality_test(
        &self,
        request: daemon::NetworkQualityTestRequest,
    ) -> Result<tonic::Streaming<daemon::NetworkQualityTestProgress>, ClientError> {
        let mut client = self.client();
        let request = self.with_auth(Request::new(request));
        in_api_lifetime(&self._retained_lifetime, async {
            Ok(client
                .start_network_quality_test(request)
                .await?
                .into_inner())
        })
        .await
    }

    /// Open one user-requested Core STUN measurement on the captured connection.
    pub async fn start_stun_test(
        &self,
        request: daemon::StunTestRequest,
    ) -> Result<tonic::Streaming<daemon::StunTestProgress>, ClientError> {
        let mut client = self.client();
        let request = self.with_auth(Request::new(request));
        in_api_lifetime(&self._retained_lifetime, async {
            Ok(client.start_stun_test(request).await?.into_inner())
        })
        .await
    }

    /// clash 等价：订阅 Status 流。`interval_ns` = 推送间隔（纳秒，int64；对齐 Polaris subscribeStatus）。
    /// 返回一个会**自动重连**的 tokio Stream（断开后按 [`ReconnectConfig`] 周期重建）。
    pub fn subscribe_status(
        &self,
        interval_ns: i64,
        cfg: ReconnectConfig,
    ) -> ReconnectingStream<daemon::Status> {
        reconnect::subscribe_status(self.target.clone(), self.secret.clone(), interval_ns, cfg)
    }

    /// Open one status stream on this authenticated, captured connection.
    pub async fn open_status_stream(&self, interval_ns: i64) -> Result<StatusFrames, ClientError> {
        if !self.captured_transport_live() {
            return Err(ClientError::Status(tonic::Status::unavailable(
                "captured API connection is unavailable",
            )));
        }
        let mut client = self.client();
        let request = self.with_auth(Request::new(daemon::SubscribeStatusRequest {
            interval: interval_ns,
        }));
        Ok(self
            .unary(client.subscribe_status(request))
            .await?
            .into_inner())
    }

    /// Subscribe to USB/IP inventory changes on the authenticated Core connection.
    pub async fn open_usbip_status_stream(
        &self,
    ) -> Result<tonic::Streaming<daemon::UsbipServerStatusUpdate>, ClientError> {
        let mut client = self.client();
        let request = self.with_auth(Request::new(daemon::Empty {}));
        self.unary_with_deadline(SNAPSHOT_TIMEOUT, async {
            Ok(client
                .subscribe_usbip_server_status(request)
                .await?
                .into_inner())
        })
        .await
    }

    /// clash 等价：订阅 Connection 事件流（NEW/UPDATE/CLOSED 增量 + reset 全量重置）。
    /// 返回一个会**自动重连**的 tokio Stream。
    pub fn subscribe_connections(
        &self,
        interval_ns: i64,
        cfg: ReconnectConfig,
    ) -> ReconnectingStream<daemon::ConnectionEvents> {
        reconnect::subscribe_connections(self.target.clone(), self.secret.clone(), interval_ns, cfg)
    }

    /// Open one connection event session on this client's authenticated transport.
    /// The caller owns retries and any state staged across snapshot parts.
    pub async fn open_connection_event_frames(
        &self,
        interval_ns: i64,
    ) -> Result<ConnectionEventFrames, ClientError> {
        let mut client = self
            .client()
            .max_decoding_message_size(CONNECTION_EVENTS_MAX_FRAME_BYTES);
        let request = self.with_auth(Request::new(daemon::SubscribeConnectionsRequest {
            interval: interval_ns,
            batch_frames: true,
        }));
        // Bound the wait for headers without imposing a deadline on the stream.
        let stream = in_api_lifetime(
            &self._retained_lifetime,
            within_unary_deadline(UNARY_DEADLINE, client.subscribe_connections(request)),
        )
        .await?;
        Ok(ConnectionEventFrames::new(
            stream.into_inner(),
            self._retained_lifetime.clone(),
        ))
    }

    /// 订阅核日志流（`SubscribeLog`）。返回一个会**自动重连**的 tokio Stream。
    ///
    /// # 帧语义（消费方必须按这个来，否则不是丢行就是重放）
    ///
    /// - **`reset = true`**：本帧之前的内容作废。订阅首帧恒是它，且携带核侧至多 3000 行历史
    ///   （`daemon/attached_service.go` 的 `defaultAttachedLogMaxLines`）；`ClearLogs` 之后也会来一帧，
    ///   那时 `messages` 为空。
    /// - 其余帧是增量（服务端把短时间内的多条合批进 `messages`）。
    ///
    /// # 这是**全级别**流，级别筛在客户端
    ///
    /// 喂它的 `WriteMessage` 走的是 logFactory 的 platform writer 分发，那一段不受 `log.level`
    /// 过滤（见 proto/started_service.proto 里 `SubscribeLog` 的段落）⇒ 核恒把 trace 在内的每一条
    /// 都推过来。要看 debug **不需要**改核配置、更不需要重启核；反过来，消费方不筛就等于把 trace
    /// 洪流原样灌进 UI 与磁盘。
    ///
    /// # 它盖不住起核期
    ///
    /// 核 `StartStateStarted` 之后才 `AttachPlatformWriter` ⇒ 起核期的日志（含 TUN 装地址失败那类
    /// FATAL）结构性不在本流里，只能从核 stderr 捞。别据本流的沉默判断「核没说过话」。
    pub fn subscribe_logs(&self, cfg: ReconnectConfig) -> ReconnectingStream<daemon::Log> {
        reconnect::subscribe_logs(self.target.clone(), self.secret.clone(), cfg)
    }

    /// Read this captured connection's log history and live frames without redialing.
    pub async fn open_log_stream(&self) -> Result<LogFrames, ClientError> {
        if !self.captured_transport_live() {
            return Err(ClientError::Status(tonic::Status::unavailable(
                "captured API connection is unavailable",
            )));
        }
        let mut client = self.client();
        let request = self.with_auth(Request::new(daemon::Empty {}));
        Ok(self
            .unary(client.subscribe_log(request))
            .await?
            .into_inner())
    }

    /// 清空核侧那 3000 行日志环（`ClearLogs`）。带 [`UNARY_DEADLINE`] deadline 保证必 settle。
    ///
    /// 「清空日志」必须两侧一起清：只清本地环形缓冲的话，[`Self::subscribe_logs`] 一旦重订阅，
    /// 核那份历史会整份回来 —— 用户看到的是「清了又自己长回来」。
    pub async fn clear_logs(&self) -> Result<(), ClientError> {
        let mut c = self.client();
        let mut req = self.with_auth(Request::new(daemon::Empty {}));
        req.set_timeout(UNARY_DEADLINE);
        self.unary(c.clear_logs(req)).await?;
        Ok(())
    }

    /// 订阅 Tailscale STATUS 流（`SubscribeTailscaleStatus`）。每帧 = **全量端点快照**
    /// （所有 tailscale endpoint 的 `backendState` / `self`（本节点 IP、key 过期）/ `userGroups`（对端）/
    /// `exitNode`），核按自身节奏推、非增量。返回一个会**自动重连**的 tokio Stream。
    ///
    /// 无 `interval_ns` 入参——请求是 `Empty`（对齐 上游 `subscribeTailscaleStatus`，proto
    /// `SubscribeTailscaleStatus(Empty) returns (stream TailscaleStatusUpdate)`）。消费方 `drop`
    /// 该 stream → 重连 future 被 drop、后台自然停（同 `subscribe_status`）。
    pub fn subscribe_tailscale_status(
        &self,
        cfg: ReconnectConfig,
    ) -> ReconnectingStream<daemon::TailscaleStatusUpdate> {
        reconnect::subscribe_tailscale_status(self.target.clone(), self.secret.clone(), cfg)
    }

    /// Read one live frame on the original captured connection. Never redial
    /// the captured listener's address or treat a stream without a frame as live.
    pub async fn first_captured_tailscale_snapshot(
        &self,
    ) -> Result<daemon::TailscaleStatusUpdate, ClientError> {
        if self.capture.is_none() {
            return Err(tonic::Status::failed_precondition(
                "Tailscale STATUS requires a captured transport",
            )
            .into());
        }
        let mut client = self.client();
        let request = self.with_auth(Request::new(daemon::Empty {}));
        let frame = self
            .unary_with_deadline(SNAPSHOT_TIMEOUT, async {
                let mut stream = client
                    .subscribe_tailscale_status(request)
                    .await?
                    .into_inner();
                stream.message().await?.ok_or_else(|| {
                    tonic::Status::unavailable("Tailscale STATUS ended before its first frame")
                })
            })
            .await?;
        if !self.captured_transport_live() {
            return Err(
                tonic::Status::unavailable("original Tailscale transport is closed").into(),
            );
        }
        Ok(frame)
    }

    /// 订阅 OpenConnect 端点状态。每帧是全部 OpenConnect endpoint 的原生快照。
    pub fn subscribe_openconnect_status(
        &self,
        cfg: ReconnectConfig,
    ) -> ReconnectingStream<daemon::OpenConnectStatusUpdate> {
        reconnect::subscribe_openconnect_status(self.target.clone(), self.secret.clone(), cfg)
    }

    /// 订阅 OpenVPN 端点状态。每帧是全部 OpenVPN endpoint 的原生快照。
    pub fn subscribe_openvpn_status(
        &self,
        cfg: ReconnectConfig,
    ) -> ReconnectingStream<daemon::OpenVpnStatusUpdate> {
        reconnect::subscribe_openvpn_status(self.target.clone(), self.secret.clone(), cfg)
    }

    /// 订阅某个 tailscale endpoint 的 Taildrop 收件箱（`SubscribeTaildropInbox`）。
    /// 每帧 = 该端点收件箱的**全量快照**（已落盘的 `files` + 接收中的 `receiving`），非增量。
    ///
    /// 与 [`Self::subscribe_tailscale_status`] 的区别：那条是 `Empty` 请求、一条流覆盖所有端点；
    /// 本条按 `endpoint_tag` 逐端点订阅，故多个 tailscale 节点要多条流。
    pub fn subscribe_taildrop_inbox(
        &self,
        endpoint_tag: impl Into<String>,
        cfg: ReconnectConfig,
    ) -> ReconnectingStream<daemon::TaildropInbox> {
        reconnect::subscribe_taildrop_inbox(
            self.target.clone(),
            self.secret.clone(),
            endpoint_tag.into(),
            cfg,
        )
    }

    /// 取某端点收件箱的**一次性快照**（`SubscribeTaildropInbox` 首帧），带 [`SNAPSHOT_TIMEOUT`] 兜底。
    ///
    /// # 为什么一次性读是合法的
    ///
    /// 与 [`Self::first_groups_snapshot`] 同型：上游没有 unary 的收件箱读方法，但服务端在**进入等待
    /// 之前**先发一帧当前快照 —— `protocol/tailscale/taildrop.go:978-988` 的循环体是
    /// `for { fn(manager.inbox()); select { ctx.Done() | signal } }`，`fn` 在 select 之前调用
    /// （v1.14.0-beta.15 读源）。故「订阅 → 取首帧 → drop」拿到的就是此刻的完整收件箱。
    ///
    /// # 为什么不常驻订阅
    ///
    /// 收件箱面板的生命周期以分钟计，而未读/待处理/接收中三个**计数**本来就随
    /// `SubscribeTailscaleStatus` 每帧下发（`TailscaleEndpointStatus` f12..f14）——角标不需要这条流。
    /// 为一个短命面板挂一条常驻的、按端点数量翻倍的流，是拿长期开销换一个已经有的东西。
    ///
    /// # 🔴 tag 不存在时**不报错**
    ///
    /// 服务端在解析不到该 `endpoint_tag` 时发的是一帧**空** `TaildropInbox` 然后挂住
    /// （`daemon/started_service_taildrop.go:90-97`）⇒ 本方法返回「空收件箱」，与「真的没有文件」
    /// 逐字节同形。调用方**不得**把空结果当作 tag 正确的证据。
    pub async fn first_taildrop_inbox_snapshot(
        &self,
        endpoint_tag: impl Into<String>,
    ) -> Result<daemon::TaildropInbox, ClientError> {
        let mut c = self.client();
        let req = self.with_auth(Request::new(daemon::SubscribeTaildropInboxRequest {
            endpoint_tag: endpoint_tag.into(),
        }));
        let fut = async move {
            let mut stream = c.subscribe_taildrop_inbox(req).await?.into_inner();
            let first = stream.message().await?;
            Ok::<_, ClientError>(first.unwrap_or_default())
        };
        // deadline 裹住「建流 + 首帧」整体：服务端 `waitForStarted` 在核尚未 STARTED 时会一直挂着。
        match in_api_lifetime(&self._retained_lifetime, async {
            Ok(tokio::time::timeout(SNAPSHOT_TIMEOUT, fut).await)
        })
        .await?
        {
            Ok(r) => r,
            Err(_) => Err(ClientError::SnapshotTimeout),
        }
    }

    /// 把该端点收件箱标记为已读（`MarkTaildropInboxRead`）——清的是 `unreadFileCount`，
    /// **不删文件**（`waitingFileCount` 不变）。带 [`UNARY_DEADLINE`] deadline 保证必 settle。
    pub async fn mark_taildrop_inbox_read(
        &self,
        endpoint_tag: impl Into<String>,
    ) -> Result<(), ClientError> {
        let mut c = self.client();
        let mut req = self.with_auth(Request::new(daemon::MarkTaildropInboxReadRequest {
            endpoint_tag: endpoint_tag.into(),
        }));
        req.set_timeout(UNARY_DEADLINE);
        self.unary(c.mark_taildrop_inbox_read(req)).await?;
        Ok(())
    }

    /// 删除收件箱里的一个文件（`DeleteTaildropFile`）。`name` 取自 `TaildropFile.name`。
    pub async fn delete_taildrop_file(
        &self,
        endpoint_tag: impl Into<String>,
        name: impl Into<String>,
    ) -> Result<(), ClientError> {
        let mut c = self.client();
        let mut req = self.with_auth(Request::new(daemon::DeleteTaildropFileRequest {
            endpoint_tag: endpoint_tag.into(),
            name: name.into(),
        }));
        req.set_timeout(UNARY_DEADLINE);
        self.unary(c.delete_taildrop_file(req)).await?;
        Ok(())
    }

    /// 取消一个**接收中**的文件（`CancelTaildropReceiving`）。
    ///
    /// 定位键是 `sender_id` + `name` 两个一起，取自 `TaildropReceivingFile.{senderID,name}` ——
    /// 只用 name 不够：不同发件人可以同时发同名文件。
    pub async fn cancel_taildrop_receiving(
        &self,
        endpoint_tag: impl Into<String>,
        sender_id: impl Into<String>,
        name: impl Into<String>,
    ) -> Result<(), ClientError> {
        let mut c = self.client();
        let mut req = self.with_auth(Request::new(daemon::CancelTaildropReceivingRequest {
            endpoint_tag: endpoint_tag.into(),
            sender_id: sender_id.into(),
            name: name.into(),
        }));
        req.set_timeout(UNARY_DEADLINE);
        self.unary(c.cancel_taildrop_receiving(req)).await?;
        Ok(())
    }

    /// 取件：把收件箱里的一个文件读出来（`DownloadTaildropFile`，服务端流）。
    ///
    /// **刻意不走 [`ReconnectingStream`]**：那套的语义是「断了就退避重连、永不向消费方报错」，
    /// 对状态流是对的（下一帧是全量快照，补得回来），对**一次性字节流是灾难** —— 重连会从头再来，
    /// 而调用方已经把前半截写进目标文件了，结果是一个悄悄拼错的文件。这里让错误原样冒出来，
    /// 由调用方删掉半成品重试。
    ///
    /// 无 [`UNARY_DEADLINE`]：大文件的传输时长不该被一个为 unary 设的超时砍断。
    pub async fn download_taildrop_file(
        &self,
        endpoint_tag: impl Into<String>,
        name: impl Into<String>,
    ) -> Result<TaildropDownload, ClientError> {
        let mut c = self.client();
        let req = self.with_auth(Request::new(daemon::DownloadTaildropFileRequest {
            endpoint_tag: endpoint_tag.into(),
            name: name.into(),
        }));
        let stream = in_api_lifetime(&self._retained_lifetime, async {
            Ok(c.download_taildrop_file(req).await?.into_inner())
        })
        .await?;
        Ok(TaildropDownload {
            stream,
            lifetime: self._retained_lifetime.clone(),
        })
    }

    /// Open the one Tailscale SSH stream managed by the selected Core endpoint.
    /// The caller selects a peer that supplied host keys through the status API
    /// and drives the returned read and write halves concurrently.
    pub async fn start_tailscale_ssh(
        &self,
        start: daemon::TailscaleSshStart,
        language: &'static str,
    ) -> Result<TailscaleSshSession, ClientError> {
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        tx.send(daemon::TailscaleSshClientMessage {
            message: Some(daemon::tailscale_ssh_client_message::Message::Start(start)),
        })
        .await
        .map_err(|_| ClientError::RequestStreamClosed)?;

        let mut client = self.client();
        let mut request = self.with_auth(Request::new(
            tokio_stream::wrappers::ReceiverStream::new(rx),
        ));
        request.metadata_mut().insert(
            "accept-language",
            tonic::metadata::MetadataValue::from_static(language),
        );
        let stream = in_api_lifetime(&self._retained_lifetime, async {
            Ok(client
                .start_tailscale_ssh_session(request)
                .await?
                .into_inner())
        })
        .await?;
        Ok(TailscaleSshSession {
            writer: TailscaleSshWriter {
                tx,
                lifetime: self._retained_lifetime.clone(),
            },
            reader: TailscaleSshReader {
                stream,
                lifetime: self._retained_lifetime.clone(),
            },
        })
    }

    /// 启动一次 Taildrop 多文件发送。
    ///
    /// 返回值必须拆成 [`TaildropSendInput`] / [`TaildropSendOutput`] **并发驱动**：核会在读取文件块的
    /// 同时回写进度。只写请求而不消费响应，足够大的文件会把 HTTP/2 响应窗口填满，继而让两端互等。
    /// 输入端被 drop 表示全部文件已经发送完；中途 drop 则由核取消这次传输，不做静默重连（重连会从头
    /// 重发，接收端可能得到重复文件）。
    pub async fn start_taildrop_send(
        &self,
        endpoint_tag: impl Into<String>,
        peer_stable_id: impl Into<String>,
        files: Vec<TaildropOutgoingFile>,
    ) -> Result<TaildropSendSession, ClientError> {
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        tx.send(daemon::TaildropSendClientMessage {
            message: Some(daemon::taildrop_send_client_message::Message::Start(
                daemon::TaildropSendStart {
                    endpoint_tag: endpoint_tag.into(),
                    peer_stable_id: peer_stable_id.into(),
                    files: files
                        .into_iter()
                        .map(|f| daemon::TaildropOutgoingFile {
                            name: f.name,
                            size: f.size,
                        })
                        .collect(),
                },
            )),
        })
        .await
        .map_err(|_| ClientError::RequestStreamClosed)?;

        let mut c = self.client();
        let req = self.with_auth(Request::new(tokio_stream::wrappers::ReceiverStream::new(
            rx,
        )));
        let responses = in_api_lifetime(&self._retained_lifetime, async {
            Ok(c.send_taildrop_files(req).await?.into_inner())
        })
        .await?;
        Ok(TaildropSendSession {
            input: TaildropSendInput {
                tx,
                lifetime: self._retained_lifetime.clone(),
            },
            output: TaildropSendOutput {
                responses,
                lifetime: self._retained_lifetime.clone(),
            },
        })
    }
}

/// Taildrop 取件的字节流（[`SingBoxApiClient::download_taildrop_file`] 的返回）。
///
/// 起别名而不是让调用方去裸写 `tonic::Streaming<…>`：**app 不依赖 tonic** —— 传输层封装在本
/// crate 是既定分层，为了写一个类型名就往上层加 tonic 依赖，等于把这层封装打穿。
/// 消费只需 `stream.message().await`（`Streaming` 的固有方法，不必 import 任何 trait）。
pub struct TaildropDownload {
    stream: tonic::Streaming<daemon::DownloadTaildropFileChunk>,
    lifetime: Option<std::sync::Arc<dyn ApiClientLifetime>>,
}
impl std::fmt::Debug for TaildropDownload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaildropDownload").finish_non_exhaustive()
    }
}
impl TaildropDownload {
    pub async fn message(
        &mut self,
    ) -> Result<Option<daemon::DownloadTaildropFileChunk>, ClientError> {
        in_api_lifetime(&self.lifetime, async { Ok(self.stream.message().await?) }).await
    }
}

pub struct TailscaleSshSession {
    writer: TailscaleSshWriter,
    reader: TailscaleSshReader,
}

impl TailscaleSshSession {
    pub fn into_parts(self) -> (TailscaleSshWriter, TailscaleSshReader) {
        (self.writer, self.reader)
    }
}

pub struct TailscaleSshWriter {
    tx: tokio::sync::mpsc::Sender<daemon::TailscaleSshClientMessage>,
    lifetime: Option<std::sync::Arc<dyn ApiClientLifetime>>,
}

impl TailscaleSshWriter {
    pub async fn send(
        &self,
        message: daemon::tailscale_ssh_client_message::Message,
    ) -> Result<(), ClientError> {
        in_api_lifetime(&self.lifetime, async {
            self.tx
                .send(daemon::TailscaleSshClientMessage {
                    message: Some(message),
                })
                .await
                .map_err(|_| ClientError::RequestStreamClosed)
        })
        .await
    }
}

pub struct TailscaleSshReader {
    stream: tonic::Streaming<daemon::TailscaleSshServerMessage>,
    lifetime: Option<std::sync::Arc<dyn ApiClientLifetime>>,
}

impl TailscaleSshReader {
    pub async fn next(&mut self) -> Result<Option<daemon::TailscaleSshServerMessage>, ClientError> {
        in_api_lifetime(&self.lifetime, async { Ok(self.stream.message().await?) }).await
    }
}

/// 一次 Taildrop 发送声明里的文件元数据。文件内容随后按声明顺序写入 [`TaildropSendInput`]。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaildropOutgoingFile {
    pub name: String,
    pub size: i64,
}

/// Taildrop 双向发送会话。调用方应立即 [`Self::into_parts`]，并发驱动输入与输出。
pub struct TaildropSendSession {
    input: TaildropSendInput,
    output: TaildropSendOutput,
}

impl TaildropSendSession {
    #[must_use]
    pub fn into_parts(self) -> (TaildropSendInput, TaildropSendOutput) {
        (self.input, self.output)
    }
}

/// Taildrop 发送请求流。按文件顺序发送若干 chunk，再发送一次 `finish_file`。
pub struct TaildropSendInput {
    tx: tokio::sync::mpsc::Sender<daemon::TaildropSendClientMessage>,
    lifetime: Option<std::sync::Arc<dyn ApiClientLifetime>>,
}

impl TaildropSendInput {
    pub async fn send_chunk(&self, data: Vec<u8>) -> Result<(), ClientError> {
        in_api_lifetime(&self.lifetime, async {
            self.tx
                .send(daemon::TaildropSendClientMessage {
                    message: Some(daemon::taildrop_send_client_message::Message::Chunk(
                        daemon::TaildropFileChunk { data },
                    )),
                })
                .await
                .map_err(|_| ClientError::RequestStreamClosed)
        })
        .await
    }

    pub async fn finish_file(&self) -> Result<(), ClientError> {
        in_api_lifetime(&self.lifetime, async {
            self.tx
                .send(daemon::TaildropSendClientMessage {
                    message: Some(daemon::taildrop_send_client_message::Message::FileDone(
                        daemon::TaildropFileDone {},
                    )),
                })
                .await
                .map_err(|_| ClientError::RequestStreamClosed)
        })
        .await
    }
}

/// 核回传的 Taildrop 发送状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaildropSendUpdate {
    Progress {
        file_index: i32,
        sent_bytes: i64,
        file_completed: bool,
    },
    ReceivedBytes(i64),
}

/// Taildrop 发送响应流。必须与 [`TaildropSendInput`] 并发消费，避免双向流背压互锁。
pub struct TaildropSendOutput {
    responses: tonic::Streaming<daemon::TaildropSendServerMessage>,
    lifetime: Option<std::sync::Arc<dyn ApiClientLifetime>>,
}

impl TaildropSendOutput {
    pub async fn next_update(&mut self) -> Result<Option<TaildropSendUpdate>, ClientError> {
        loop {
            let Some(frame) = in_api_lifetime(&self.lifetime, async {
                Ok(self.responses.message().await?)
            })
            .await?
            else {
                return Ok(None);
            };
            match frame.message {
                Some(daemon::taildrop_send_server_message::Message::Progress(progress)) => {
                    return Ok(Some(TaildropSendUpdate::Progress {
                        file_index: progress.file_index,
                        sent_bytes: progress.sent_bytes,
                        file_completed: progress.file_completed,
                    }));
                }
                Some(daemon::taildrop_send_server_message::Message::ReceivedBytes(bytes)) => {
                    return Ok(Some(TaildropSendUpdate::ReceivedBytes(bytes)));
                }
                None => continue,
            }
        }
    }
}

/// 客户端错误：连接失败 / tonic Status（含 Unauthenticated=16 / DeadlineExceeded=4 /
/// Unavailable=14：拨号被拒或超过 [`CONNECT_TIMEOUT`]）。
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("transport error connecting to sing-box management API: {0}")]
    Transport(#[from] tonic::transport::Error),
    #[error("gRPC status: {0}")]
    Status(#[from] tonic::Status),
    #[error("gRPC request stream closed before the Taildrop transfer completed")]
    RequestStreamClosed,
    /// 连接快照超时（[`SNAPSHOT_TIMEOUT`] 兜底）。调用方据此跳过精准断连。
    #[error("connection snapshot timeout")]
    SnapshotTimeout,
}
