//! 集成测试：mock gRPC server（h2c tonic transport::Server）验证客户端连接/认证/流/重连。
//!
//! 不触碰宿主网络：mock server 绑定 127.0.0.1 随机端口。客户端经 h2c 连接（明文 HTTP/2）。
//!
//! 覆盖：
//! - SelectOutbound unary（Bearer 认证 + 参数透传）。
//! - SubscribeGroups 首帧一次性读（`first_groups_snapshot`：拿到运行期 `selected` 即退订）。
//! - CloseConnection / CloseAllConnections unary。
//! - SetTailscaleExitNode unary（Bearer 认证 + 参数透传）。
//! - 认证缺失 → Unauthenticated。
//! - SubscribeStatus 流（多帧 + 帧内容）。
//! - SubscribeConnections 流（事件 + reset）。
//! - 流自动重连：server 关连接后客户端 backoff 重连，从新 server 继续收帧。

#![forbid(unsafe_code)]

use polaris_singbox_grpc::ClientError;
use polaris_singbox_grpc::{
    ConnectionEventFrame, ConnectionEventStream, Endpoint, ReconnectConfig, SingBoxApiClient,
    TaildropOutgoingFile, TaildropSendUpdate, UNARY_DEADLINE,
};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::Server;
use tonic::{Request, Response, Status};

use polaris_singbox_grpc::daemon::started_service_server::{StartedService, StartedServiceServer};
use polaris_singbox_grpc::daemon::{
    self, CloseConnectionRequest, Connection, ConnectionEvent, ConnectionEventType,
    ConnectionEvents, Empty, Group, Groups, SelectOutboundRequest, SetTailscaleExitNodeRequest,
    SubscribeConnectionsRequest, SubscribeStatusRequest, TailscaleEndpointStatus,
    TailscaleLogoutRequest, TailscalePeer, TailscaleStatusUpdate, TailscaleUserGroup,
};

const SECRET: &str = "test-secret-123";

/// 退避长到本次测试期内不会发生第二次订阅 —— 用于「只看首连行为」的用例，
/// 免得重连把订阅计数搅成不确定值。
const NO_RECONNECT: Duration = Duration::from_secs(3600);

type FrameScript<T> = Vec<Result<T, Status>>;

/// mock server 状态：记录收到的调用 + 可配置的流行为。
#[derive(Default)]
struct MockState {
    accepted_connections: AtomicU64,
    clash_mode: Arc<std::sync::Mutex<String>>,
    url_test_calls: Arc<std::sync::Mutex<Vec<String>>>,
    select_calls: Arc<std::sync::Mutex<Vec<(String, String)>>>,
    select_graphs: std::sync::Mutex<Vec<String>>,
    close_calls: Arc<std::sync::Mutex<Vec<String>>>,
    close_all_count: Arc<AtomicU64>,
    set_exit_node_calls: Arc<std::sync::Mutex<Vec<(String, String)>>>,
    /// `SubscribeGroups` 首帧回放的 group 快照（测试预置）。
    groups: Arc<std::sync::Mutex<Vec<Group>>>,
    /// `SubscribeGroups` 被订阅的次数（验「一次性读」不留后台订阅）。
    groups_calls: Arc<AtomicU64>,
    /// `GetDefaultLogLevel` 回放的级号（`None` = 复现核未运行时上游报错那一支）。
    default_log_level: Arc<std::sync::Mutex<Option<i32>>>,
    /// `SubscribeLog` 首帧回放的「核侧历史」（对应真核那 3000 行环）。
    log_history: Arc<std::sync::Mutex<Vec<daemon::log::Message>>>,
    close_log_streams: std::sync::atomic::AtomicBool,
    /// `ClearLogs` 被调用的次数（验「清空必须两侧一起清」真的发到了核）。
    clear_logs_count: Arc<AtomicU64>,
    /// `SubscribeTaildropInbox` 每次订阅回放的收件箱快照（测试预置）。
    taildrop_inbox: Arc<std::sync::Mutex<Vec<daemon::TaildropInbox>>>,
    /// `SubscribeTaildropInbox` 收到的 `endpointTag`（验 tag 真的发出去了、重连后仍是同一个）。
    taildrop_subscribe_tags: Arc<std::sync::Mutex<Vec<String>>>,
    /// `MarkTaildropInboxRead` 收到的 tag。
    taildrop_read_calls: Arc<std::sync::Mutex<Vec<String>>>,
    /// `DeleteTaildropFile` 收到的 (tag, name)。
    taildrop_delete_calls: Arc<std::sync::Mutex<Vec<(String, String)>>>,
    /// `CancelTaildropReceiving` 收到的 (tag, senderID, name)。
    taildrop_cancel_calls: Arc<std::sync::Mutex<Vec<(String, String, String)>>>,
    /// `SendTaildropFiles` 收到的完整客户端帧（验 start/chunk/fileDone 顺序与 locator）。
    taildrop_send_messages: Arc<std::sync::Mutex<Vec<daemon::TaildropSendClientMessage>>>,
    taildrop_opening_gate: std::sync::Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    taildrop_opening_entered: tokio::sync::Notify,
    taildrop_opening_canceled: tokio::sync::Notify,
    taildrop_send_workers: std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
    /// `DownloadTaildropFile` 回放的字节（首帧带 size，其后逐块 data）。
    taildrop_download_body: Arc<std::sync::Mutex<Vec<u8>>>,
    taildrop_download_gate: std::sync::Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    taildrop_download_workers: std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
    openconnect_submissions: Arc<std::sync::Mutex<Vec<daemon::OpenConnectAuthResponseSubmission>>>,
    openconnect_cancels: Arc<std::sync::Mutex<Vec<daemon::OpenConnectAuthChallengeCancel>>>,
    openvpn_submissions: Arc<std::sync::Mutex<Vec<daemon::OpenVpnChallengeSubmission>>>,
    openvpn_cancels: Arc<std::sync::Mutex<Vec<daemon::OpenVpnChallengeCancel>>>,
    /// `SubscribeConnections` 逐帧回放的脚本（`None` = 沿用下面按 interval 决定的单帧行为）。
    /// 脚本放完后流保持打开，直到客户端退订；脚本里的 `Err` 即流中途报错。
    connection_script: Arc<std::sync::Mutex<Option<FrameScript<ConnectionEvents>>>>,
    connection_script_ends: std::sync::atomic::AtomicBool,
    connection_open_error: std::sync::Mutex<Option<Status>>,
    /// `SubscribeConnections` 被订阅的次数。
    connection_calls: Arc<AtomicU64>,
    /// 为真时 `SubscribeConnections` 永不应答（核卡死）。
    connection_hang: Arc<std::sync::atomic::AtomicBool>,
    connection_snapshot: std::sync::Mutex<Option<FrameScript<daemon::ConnectionSnapshotChunk>>>,
    status_end_error: std::sync::Mutex<Option<Status>>,
}

struct MockService {
    secret: String,
    state: Arc<MockState>,
    /// 控制流持续推送多少帧后自行结束（模拟 server 端流中断，触发客户端重连）。
    status_frames: Arc<AtomicU64>,
    /// 同 `status_frames`，但作用于 Tailscale STATUS 流（每次连接推这么多帧后 drop tx）。
    ts_status_frames: Arc<AtomicU64>,
}

#[tonic::async_trait]
impl StartedService for MockService {
    async fn get_version(&self, req: Request<Empty>) -> Result<Response<daemon::Version>, Status> {
        check_auth(&req, &self.secret)?;
        Ok(Response::new(daemon::Version {
            version: "mock".into(),
            api_version: 3,
        }))
    }

    async fn get_started_at(
        &self,
        req: Request<Empty>,
    ) -> Result<Response<daemon::StartedAt>, Status> {
        check_auth(&req, &self.secret)?;
        Ok(Response::new(daemon::StartedAt {
            started_at: 1_798_016_520_000,
        }))
    }

    async fn get_deprecated_warnings(
        &self,
        req: Request<Empty>,
    ) -> Result<Response<daemon::DeprecatedWarnings>, Status> {
        check_auth(&req, &self.secret)?;
        Ok(Response::new(daemon::DeprecatedWarnings::default()))
    }

    type SubscribeUSBIPServerStatusStream =
        ReceiverStream<Result<daemon::UsbipServerStatusUpdate, Status>>;

    async fn subscribe_usbip_server_status(
        &self,
        req: Request<Empty>,
    ) -> Result<Response<Self::SubscribeUSBIPServerStatusStream>, Status> {
        check_auth(&req, &self.secret)?;
        Err(Status::unimplemented("USB/IP status fixture"))
    }

    type SubscribeServiceStatusStream = ReceiverStream<Result<daemon::ServiceStatus, Status>>;

    async fn subscribe_service_status(
        &self,
        req: Request<Empty>,
    ) -> Result<Response<Self::SubscribeServiceStatusStream>, Status> {
        check_auth(&req, &self.secret)?;
        Err(Status::unimplemented("remote Dashboard fixture"))
    }

    type SubscribeOutboundsStream = ReceiverStream<Result<daemon::OutboundList, Status>>;
    type StartTailscalePingStream = ReceiverStream<Result<daemon::TailscalePingResponse, Status>>;
    type StartTailscaleSSHSessionStream =
        ReceiverStream<Result<daemon::TailscaleSshServerMessage, Status>>;

    async fn start_tailscale_ssh_session(
        &self,
        req: Request<tonic::Streaming<daemon::TailscaleSshClientMessage>>,
    ) -> Result<Response<Self::StartTailscaleSSHSessionStream>, Status> {
        check_auth(&req, &self.secret)?;
        Err(Status::unimplemented("Tailscale SSH Dashboard fixture"))
    }

    async fn start_tailscale_ping(
        &self,
        req: Request<daemon::TailscalePingRequest>,
    ) -> Result<Response<Self::StartTailscalePingStream>, Status> {
        check_auth(&req, &self.secret)?;
        Err(Status::unimplemented("Tailscale ping Dashboard fixture"))
    }

    type StartNetworkQualityTestStream =
        ReceiverStream<Result<daemon::NetworkQualityTestProgress, Status>>;
    type StartSTUNTestStream = ReceiverStream<Result<daemon::StunTestProgress, Status>>;

    async fn subscribe_outbounds(
        &self,
        req: Request<Empty>,
    ) -> Result<Response<Self::SubscribeOutboundsStream>, Status> {
        check_auth(&req, &self.secret)?;
        Err(Status::unimplemented("outbound measurement fixture"))
    }

    async fn start_network_quality_test(
        &self,
        req: Request<daemon::NetworkQualityTestRequest>,
    ) -> Result<Response<Self::StartNetworkQualityTestStream>, Status> {
        check_auth(&req, &self.secret)?;
        Err(Status::unimplemented("network quality measurement fixture"))
    }

    async fn start_stun_test(
        &self,
        req: Request<daemon::StunTestRequest>,
    ) -> Result<Response<Self::StartSTUNTestStream>, Status> {
        check_auth(&req, &self.secret)?;
        Err(Status::unimplemented("STUN measurement fixture"))
    }

    async fn get_rule_set_status(
        &self,
        req: Request<daemon::RuleSetStatusRequest>,
    ) -> Result<Response<daemon::RuleSetStatusResponse>, Status> {
        check_auth(&req, &self.secret)?;
        if req.get_ref().tags != ["audit-rule"] {
            return Err(Status::invalid_argument("unexpected rule-set tags"));
        }
        Ok(Response::new(daemon::RuleSetStatusResponse {
            instance_started_at_unix_nano: 42,
            rule_sets: vec![],
        }))
    }

    async fn get_clash_mode_status(
        &self,
        req: Request<Empty>,
    ) -> Result<Response<daemon::ClashModeStatus>, Status> {
        check_auth(&req, &self.secret)?;
        Ok(Response::new(daemon::ClashModeStatus {
            mode_list: vec!["normal".into(), "mesh-direct".into()],
            current_mode: self.state.clash_mode.lock().unwrap().clone(),
        }))
    }

    async fn set_clash_mode(
        &self,
        req: Request<daemon::ClashMode>,
    ) -> Result<Response<Empty>, Status> {
        check_auth(&req, &self.secret)?;
        let mode = req.into_inner().mode;
        if mode == "normal" || mode == "mesh-direct" {
            *self.state.clash_mode.lock().unwrap() = mode;
        }
        Ok(Response::new(Empty {}))
    }
    type SubscribeOpenConnectStatusStream =
        ReceiverStream<Result<daemon::OpenConnectStatusUpdate, Status>>;
    async fn subscribe_open_connect_status(
        &self,
        req: Request<Empty>,
    ) -> Result<Response<Self::SubscribeOpenConnectStatusStream>, Status> {
        check_auth(&req, &self.secret)?;
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        tokio::spawn(async move {
            let _ = tx
                .send(Ok(daemon::OpenConnectStatusUpdate {
                    endpoints: vec![daemon::OpenConnectEndpointStatus {
                        endpoint_tag: "oc-node".into(),
                        state: "auth-pending".into(),
                        auth_challenge: Some(daemon::OpenConnectAuthChallenge {
                            id: "oc-challenge".into(),
                            challenge: Some(daemon::open_connect_auth_challenge::Challenge::Form(
                                daemon::OpenConnectAuthForm::default(),
                            )),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }],
                }))
                .await;
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn submit_open_connect_auth_response(
        &self,
        req: Request<daemon::OpenConnectAuthResponseSubmission>,
    ) -> Result<Response<Empty>, Status> {
        check_auth(&req, &self.secret)?;
        self.state
            .openconnect_submissions
            .lock()
            .unwrap()
            .push(req.into_inner());
        Ok(Response::new(Empty {}))
    }

    async fn cancel_open_connect_auth_challenge(
        &self,
        req: Request<daemon::OpenConnectAuthChallengeCancel>,
    ) -> Result<Response<Empty>, Status> {
        check_auth(&req, &self.secret)?;
        self.state
            .openconnect_cancels
            .lock()
            .unwrap()
            .push(req.into_inner());
        Ok(Response::new(Empty {}))
    }

    type SubscribeOpenVPNStatusStream = ReceiverStream<Result<daemon::OpenVpnStatusUpdate, Status>>;
    async fn subscribe_open_vpn_status(
        &self,
        req: Request<Empty>,
    ) -> Result<Response<Self::SubscribeOpenVPNStatusStream>, Status> {
        check_auth(&req, &self.secret)?;
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        tokio::spawn(async move {
            let _ = tx
                .send(Ok(daemon::OpenVpnStatusUpdate {
                    endpoints: vec![daemon::OpenVpnEndpointStatus {
                        endpoint_tag: "ovpn-node".into(),
                        state: "auth-pending".into(),
                        challenge: Some(daemon::OpenVpnChallenge {
                            id: "ovpn-challenge".into(),
                            kind: "credentials".into(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }],
                }))
                .await;
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn submit_open_vpn_challenge_response(
        &self,
        req: Request<daemon::OpenVpnChallengeSubmission>,
    ) -> Result<Response<Empty>, Status> {
        check_auth(&req, &self.secret)?;
        self.state
            .openvpn_submissions
            .lock()
            .unwrap()
            .push(req.into_inner());
        Ok(Response::new(Empty {}))
    }

    async fn cancel_open_vpn_challenge(
        &self,
        req: Request<daemon::OpenVpnChallengeCancel>,
    ) -> Result<Response<Empty>, Status> {
        check_auth(&req, &self.secret)?;
        self.state
            .openvpn_cancels
            .lock()
            .unwrap()
            .push(req.into_inner());
        Ok(Response::new(Empty {}))
    }

    type SubscribeTailscaleStatusStream = ReceiverStream<Result<TailscaleStatusUpdate, Status>>;
    async fn subscribe_tailscale_status(
        &self,
        req: Request<Empty>,
    ) -> Result<Response<Self::SubscribeTailscaleStatusStream>, Status> {
        check_auth(&req, &self.secret)?;
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let frames = self.ts_status_frames.load(Ordering::Relaxed);
        tokio::spawn(async move {
            for i in 0..frames {
                let _ = tx.send(Ok(canned_ts_update(i))).await;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            // 不显式 end——drop tx 让流自然结束（触发客户端重连）。
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }
    async fn tailscale_logout(
        &self,
        _req: Request<TailscaleLogoutRequest>,
    ) -> Result<Response<Empty>, Status> {
        Err(Status::unimplemented("not used in tests"))
    }
    // ── Taildrop（1.14.0-beta.15）────────────────────────────────────────────────────────
    type SubscribeTaildropInboxStream = ReceiverStream<Result<daemon::TaildropInbox, Status>>;
    async fn subscribe_taildrop_inbox(
        &self,
        req: Request<daemon::SubscribeTaildropInboxRequest>,
    ) -> Result<Response<Self::SubscribeTaildropInboxStream>, Status> {
        check_auth(&req, &self.secret)?;
        let tag = req.into_inner().endpoint_tag;
        self.state
            .taildrop_subscribe_tags
            .lock()
            .unwrap()
            .push(tag.clone());
        let frames = self.state.taildrop_inbox.lock().unwrap().clone();
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        tokio::spawn(async move {
            for f in frames {
                let _ = tx.send(Ok(f)).await;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            // drop tx → 流自然结束（触发客户端重连，用来验重连后仍带同一个 tag）。
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn mark_taildrop_inbox_read(
        &self,
        req: Request<daemon::MarkTaildropInboxReadRequest>,
    ) -> Result<Response<Empty>, Status> {
        check_auth(&req, &self.secret)?;
        self.state
            .taildrop_read_calls
            .lock()
            .unwrap()
            .push(req.into_inner().endpoint_tag);
        Ok(Response::new(Empty {}))
    }

    type SendTaildropFilesStream =
        ReceiverStream<Result<daemon::TaildropSendServerMessage, Status>>;
    async fn send_taildrop_files(
        &self,
        req: Request<tonic::Streaming<daemon::TaildropSendClientMessage>>,
    ) -> Result<Response<Self::SendTaildropFilesStream>, Status> {
        check_auth(&req, &self.secret)?;
        let mut input = req.into_inner();
        let seen = self.state.taildrop_send_messages.clone();
        let first = input
            .message()
            .await?
            .ok_or_else(|| Status::invalid_argument("missing Start"))?;
        if !matches!(
            first.message.as_ref(),
            Some(daemon::taildrop_send_client_message::Message::Start(_))
        ) {
            return Err(Status::invalid_argument("expected Start"));
        }
        seen.lock().unwrap().push(first);
        let gate = self.state.taildrop_opening_gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            self.state.taildrop_opening_entered.notify_one();
            tokio::select! {
                permit = gate.acquire() => { permit.map_err(|_| Status::cancelled("opening closed"))?.forget(); },
                _ = input.message() => {
                    self.state.taildrop_opening_canceled.notify_one();
                    return Err(Status::cancelled("opening request canceled"));
                }
            }
        }
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        let worker = tokio::spawn(async move {
            let mut file_index = 0i32;
            let mut sent_bytes = 0i64;
            let mut received_bytes = 0i64;
            while let Ok(Some(frame)) = input.message().await {
                seen.lock().unwrap().push(frame.clone());
                match frame.message {
                    Some(daemon::taildrop_send_client_message::Message::Start(_)) => {}
                    Some(daemon::taildrop_send_client_message::Message::Chunk(chunk)) => {
                        sent_bytes += chunk.data.len() as i64;
                        received_bytes += chunk.data.len() as i64;
                        let _ = tx
                            .send(Ok(daemon::TaildropSendServerMessage {
                                message: Some(
                                    daemon::taildrop_send_server_message::Message::ReceivedBytes(
                                        received_bytes,
                                    ),
                                ),
                            }))
                            .await;
                        let _ = tx
                            .send(Ok(daemon::TaildropSendServerMessage {
                                message: Some(
                                    daemon::taildrop_send_server_message::Message::Progress(
                                        daemon::TaildropSendProgress {
                                            file_index,
                                            sent_bytes,
                                            file_completed: false,
                                        },
                                    ),
                                ),
                            }))
                            .await;
                    }
                    Some(daemon::taildrop_send_client_message::Message::FileDone(_)) => {
                        let _ = tx
                            .send(Ok(daemon::TaildropSendServerMessage {
                                message: Some(
                                    daemon::taildrop_send_server_message::Message::Progress(
                                        daemon::TaildropSendProgress {
                                            file_index,
                                            sent_bytes,
                                            file_completed: true,
                                        },
                                    ),
                                ),
                            }))
                            .await;
                        file_index += 1;
                        sent_bytes = 0;
                    }
                    None => {}
                }
            }
        });
        self.state
            .taildrop_send_workers
            .lock()
            .unwrap()
            .push(worker);
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    type DownloadTaildropFileStream =
        ReceiverStream<Result<daemon::DownloadTaildropFileChunk, Status>>;
    async fn download_taildrop_file(
        &self,
        req: Request<daemon::DownloadTaildropFileRequest>,
    ) -> Result<Response<Self::DownloadTaildropFileStream>, Status> {
        check_auth(&req, &self.secret)?;
        let body = self.state.taildrop_download_body.lock().unwrap().clone();
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let gate = self.state.taildrop_download_gate.lock().unwrap().clone();
        let worker = tokio::spawn(async move {
            // 复现真核形状：**首帧只带 size**（总字节，data 空），其后逐块 data。
            let _ = tx
                .send(Ok(daemon::DownloadTaildropFileChunk {
                    size: body.len() as i64,
                    data: Vec::new(),
                }))
                .await;
            if let Some(gate) = gate {
                tokio::select! {
                    permit = gate.acquire() => { if let Ok(permit) = permit { permit.forget(); } },
                    _ = tx.closed() => return,
                }
            }
            for chunk in body.chunks(4) {
                let _ = tx
                    .send(Ok(daemon::DownloadTaildropFileChunk {
                        size: 0,
                        data: chunk.to_vec(),
                    }))
                    .await;
            }
        });
        self.state
            .taildrop_download_workers
            .lock()
            .unwrap()
            .push(worker);
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn delete_taildrop_file(
        &self,
        req: Request<daemon::DeleteTaildropFileRequest>,
    ) -> Result<Response<Empty>, Status> {
        check_auth(&req, &self.secret)?;
        let r = req.into_inner();
        self.state
            .taildrop_delete_calls
            .lock()
            .unwrap()
            .push((r.endpoint_tag, r.name));
        Ok(Response::new(Empty {}))
    }

    async fn cancel_taildrop_receiving(
        &self,
        req: Request<daemon::CancelTaildropReceivingRequest>,
    ) -> Result<Response<Empty>, Status> {
        check_auth(&req, &self.secret)?;
        let r = req.into_inner();
        self.state.taildrop_cancel_calls.lock().unwrap().push((
            r.endpoint_tag,
            r.sender_id,
            r.name,
        ));
        Ok(Response::new(Empty {}))
    }

    async fn set_tailscale_exit_node(
        &self,
        req: Request<SetTailscaleExitNodeRequest>,
    ) -> Result<Response<Empty>, Status> {
        check_auth(&req, &self.secret)?;
        let r = req.into_inner();
        self.state
            .set_exit_node_calls
            .lock()
            .unwrap()
            .push((r.endpoint_tag, r.stable_id));
        Ok(Response::new(Empty {}))
    }

    type SubscribeStatusStream = ReceiverStream<Result<daemon::Status, Status>>;
    async fn subscribe_status(
        &self,
        req: Request<SubscribeStatusRequest>,
    ) -> Result<Response<Self::SubscribeStatusStream>, Status> {
        check_auth(&req, &self.secret)?;
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let frames = self.status_frames.load(Ordering::Relaxed);
        let memory_base = req.get_ref().interval; // 复用 interval 字段当 memory 种子，区分调用
        let end_error = self.state.status_end_error.lock().unwrap().take();
        tokio::spawn(async move {
            for i in 0..frames {
                let _ = tx
                    .send(Ok(daemon::Status {
                        // `memory` 是 uint64（对齐真核 descriptor），而 interval 种子是 int64 → 显式转。
                        memory: memory_base as u64 + i,
                        uplink: (i * 100) as i64,
                        downlink: (i * 200) as i64,
                        goroutines: 42,
                        ..Default::default()
                    }))
                    .await;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            if let Some(error) = end_error {
                let _ = tx.send(Err(error)).await;
            }
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    type SubscribeConnectionsStream = ReceiverStream<Result<ConnectionEvents, Status>>;
    async fn subscribe_connections(
        &self,
        req: Request<SubscribeConnectionsRequest>,
    ) -> Result<Response<Self::SubscribeConnectionsStream>, Status> {
        check_auth(&req, &self.secret)?;
        self.state.connection_calls.fetch_add(1, Ordering::Relaxed);
        if let Some(error) = self.state.connection_open_error.lock().unwrap().clone() {
            return Err(error);
        }
        if self.state.connection_hang.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        if let Some(script) = self.state.connection_script.lock().unwrap().clone() {
            if script.iter().any(|frame| {
                frame
                    .as_ref()
                    .is_ok_and(|frame| frame.snapshot_complete.is_some())
            }) && !req.get_ref().batch_frames
            {
                return Err(Status::failed_precondition(
                    "client did not opt in to framing",
                ));
            }
            let ends = self.state.connection_script_ends.load(Ordering::Relaxed);
            tokio::spawn(async move {
                for frame in script {
                    let failed = frame.is_err();
                    if tx.send(frame).await.is_err() || failed {
                        return;
                    }
                }
                // 真核的流不会自己结束：等客户端退订。
                if !ends {
                    tx.closed().await;
                }
            });
            return Ok(Response::new(ReceiverStream::new(rx)));
        }
        let reset = req.get_ref().interval != 0; // interval!=0 → 首帧带 reset
        tokio::spawn(async move {
            if reset {
                let _ = tx
                    .send(Ok(ConnectionEvents {
                        events: vec![ConnectionEvent {
                            r#type: ConnectionEventType::New as i32,
                            id: "conn-1".into(),
                            connection: Some(Connection {
                                id: "conn-1".into(),
                                destination: "example.com:443".into(),
                                ..Default::default()
                            }),
                            ..Default::default()
                        }],
                        reset: true,
                        snapshot_complete: None,
                    }))
                    .await;
            }
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    type StreamConnectionSnapshotStream =
        tokio_stream::Iter<std::vec::IntoIter<Result<daemon::ConnectionSnapshotChunk, Status>>>;
    async fn stream_connection_snapshot(
        &self,
        req: Request<Empty>,
    ) -> Result<Response<Self::StreamConnectionSnapshotStream>, Status> {
        check_auth(&req, &self.secret)?;
        let script = self
            .state
            .connection_snapshot
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| Status::unimplemented("legacy started service"))?;
        Ok(Response::new(tokio_stream::iter(script)))
    }

    type SubscribeGroupsStream = ReceiverStream<Result<Groups, Status>>;
    /// 模拟服务端「进入等待前先发一帧当前快照」的语义：首帧即 group 全量，随后**不再发**（drop tx）。
    /// 客户端 `first_groups_snapshot` 必须只取这一帧就退订，而不是等第二帧（等 = 3s 超时）。
    async fn subscribe_groups(
        &self,
        req: Request<Empty>,
    ) -> Result<Response<Self::SubscribeGroupsStream>, Status> {
        check_auth(&req, &self.secret)?;
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let groups = self.state.groups.lock().unwrap().clone();
        self.state.groups_calls.fetch_add(1, Ordering::Relaxed);
        tokio::spawn(async move {
            let _ = tx.send(Ok(Groups { group: groups })).await;
            // 后续帧要等 urlTest/status 观察者被触发；此处保持沉默即可模拟「首帧之后长时间无更新」。
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn url_test(
        &self,
        req: Request<daemon::UrlTestRequest>,
    ) -> Result<Response<Empty>, Status> {
        check_auth(&req, &self.secret)?;
        self.state
            .url_test_calls
            .lock()
            .unwrap()
            .push(req.into_inner().outbound_tag);
        // Acceptance does not manufacture a SubscribeGroups measurement.
        Ok(Response::new(Empty {}))
    }

    async fn select_outbound(
        &self,
        req: Request<SelectOutboundRequest>,
    ) -> Result<Response<Empty>, Status> {
        check_auth(&req, &self.secret)?;
        let graphs = req.metadata().get_all("x-polaris-probe-graph");
        let mut graphs = graphs.iter();
        if let Some(graph) = graphs.next() {
            assert!(graphs.next().is_none());
            let graph = graph.to_str().unwrap();
            self.state
                .select_graphs
                .lock()
                .unwrap()
                .push(graph.to_owned());
            if graph != format!("{}/2", "a".repeat(64)) {
                return Err(Status::failed_precondition("active graph changed"));
            }
            if req.get_ref().outbound_tag == "unavailable" {
                return Err(Status::unavailable("selector response uncertain"));
            }
        }
        let r = req.into_inner();
        self.state
            .select_calls
            .lock()
            .unwrap()
            .push((r.group_tag, r.outbound_tag));
        Ok(Response::new(Empty {}))
    }

    async fn set_group_expand(
        &self,
        request: Request<daemon::SetGroupExpandRequest>,
    ) -> Result<Response<Empty>, Status> {
        check_auth(&request, &self.secret)?;
        let request = request.into_inner();
        let mut groups = self.state.groups.lock().unwrap();
        let group = groups
            .iter_mut()
            .find(|group| group.tag == request.group_tag)
            .ok_or_else(|| Status::not_found("unknown group"))?;
        group.is_expand = request.is_expand;
        Ok(Response::new(Empty {}))
    }

    async fn close_connection(
        &self,
        req: Request<CloseConnectionRequest>,
    ) -> Result<Response<Empty>, Status> {
        check_auth(&req, &self.secret)?;
        self.state
            .close_calls
            .lock()
            .unwrap()
            .push(req.into_inner().id);
        Ok(Response::new(Empty {}))
    }

    async fn close_all_connections(&self, req: Request<Empty>) -> Result<Response<Empty>, Status> {
        check_auth(&req, &self.secret)?;
        self.state.close_all_count.fetch_add(1, Ordering::Relaxed);
        Ok(Response::new(Empty {}))
    }

    type SubscribeLogStream = ReceiverStream<Result<daemon::Log, Status>>;
    /// 复现真核 `SubscribeLog` 的两段语义：**首帧 `reset=true` + 历史全量**，随后逐条增量。
    /// 增量那两条刻意跨级别（TRACE / ERROR），用来证明本流与 `log.level` 无关（客户端自己筛）。
    async fn subscribe_log(
        &self,
        req: Request<Empty>,
    ) -> Result<Response<Self::SubscribeLogStream>, Status> {
        check_auth(&req, &self.secret)?;
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let history = self.state.log_history.lock().unwrap().clone();
        let close = self.state.close_log_streams.load(Ordering::Relaxed);
        tokio::spawn(async move {
            let _ = tx
                .send(Ok(daemon::Log {
                    messages: history,
                    reset: true,
                }))
                .await;
            for (level, msg) in [
                (daemon::LogLevel::Trace, "trace: dns exchange"),
                (daemon::LogLevel::Error, "error: dial failed"),
            ] {
                let _ = tx
                    .send(Ok(daemon::Log {
                        messages: vec![daemon::log::Message {
                            level: level as i32,
                            message: msg.into(),
                        }],
                        reset: false,
                    }))
                    .await;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            if !close {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn clear_logs(&self, req: Request<Empty>) -> Result<Response<Empty>, Status> {
        check_auth(&req, &self.secret)?;
        self.state.clear_logs_count.fetch_add(1, Ordering::Relaxed);
        self.state.log_history.lock().unwrap().clear();
        Ok(Response::new(Empty {}))
    }

    /// 回放 `default_log_level`：`None` 复现**核未运行**那一支 —— 上游此时不返空值而是
    /// `os.ErrInvalid`（gRPC 侧一个错误 Status），客户端必须原样往上报错，不得回落成某个级别。
    async fn get_default_log_level(
        &self,
        req: Request<Empty>,
    ) -> Result<Response<daemon::DefaultLogLevel>, Status> {
        check_auth(&req, &self.secret)?;
        match *self.state.default_log_level.lock().unwrap() {
            Some(level) => Ok(Response::new(daemon::DefaultLogLevel { level })),
            None => Err(Status::failed_precondition("invalid argument")),
        }
    }
}

/// 校验 Bearer。secret 空则放行（免认证）；否则要求 `authorization: Bearer <secret>`。
fn check_auth<R>(req: &Request<R>, secret: &str) -> Result<(), Status> {
    if secret.is_empty() {
        return Ok(());
    }
    let v = req
        .metadata()
        .get("authorization")
        .ok_or_else(|| Status::unauthenticated("missing authorization"))?;
    let expected = format!("Bearer {secret}");
    if v != expected.as_str() {
        return Err(Status::unauthenticated("bad secret"));
    }
    Ok(())
}

/// 起一条 h2c mock server，返回 (addr, 共享 state)。server 随返回的 handle drop 而停。
async fn spawn_server(
    secret: &str,
    status_frames: u64,
) -> (SocketAddr, Arc<MockState>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = Arc::new(MockState::default());
    let svc = MockService {
        secret: secret.to_string(),
        state: state.clone(),
        status_frames: Arc::new(AtomicU64::new(status_frames)),
        ts_status_frames: Arc::new(AtomicU64::new(0)),
    };
    let incoming_state = state.clone();
    let incoming = tokio_stream::StreamExt::map(
        tokio_stream::wrappers::TcpListenerStream::new(listener),
        move |connection| {
            if connection.is_ok() {
                incoming_state
                    .accepted_connections
                    .fetch_add(1, Ordering::Relaxed);
            }
            connection
        },
    );
    let handle = tokio::spawn(async move {
        let _ = Server::builder()
            .serve_with_incoming(StartedServiceServer::new(svc), incoming)
            .await;
    });
    (addr, state, handle)
}

/// 单端点 mock TS 状态帧：tag="ts-node"，backendState=Running，self IP + 1 个「可当出口」的 peer。
/// `seed` 掺进 self host 以区分不同帧/重连轮次。
fn canned_ts_update(seed: u64) -> TailscaleStatusUpdate {
    TailscaleStatusUpdate {
        endpoints: vec![TailscaleEndpointStatus {
            endpoint_tag: "ts-node".into(),
            backend_state: "Running".into(),
            auth_url: String::new(),
            self_: Some(TailscalePeer {
                host_name: format!("self-{seed}"),
                tailscale_i_ps: vec!["100.64.0.1".into()],
                online: true,
                expired: false,
                ..Default::default()
            }),
            user_groups: vec![TailscaleUserGroup {
                peers: vec![TailscalePeer {
                    host_name: "exit-peer".into(),
                    tailscale_i_ps: vec!["100.64.0.2".into()],
                    online: true,
                    exit_node_option: true,
                    stable_id: "peer-stable-1".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            exit_node: None,
            // 其余字段（stateText / networkName / magicDNSSuffix / keyAuth）本 mock 不摆弄：
            // 它们是 1.14 beta 期真核新增的，本文件只覆盖 STATUS relay 关心的那几格。
            ..Default::default()
        }],
    }
}

/// 起一条只配置 TS 状态帧数的 mock server（其它 unary/流按默认，本处只覆盖 TS STATUS 路径）。
/// 返回 (addr, handle)。server 随 handle drop 而停。
async fn spawn_ts_server(
    secret: &str,
    ts_status_frames: u64,
) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let svc = MockService {
        secret: secret.to_string(),
        state: Arc::new(MockState::default()),
        status_frames: Arc::new(AtomicU64::new(0)),
        ts_status_frames: Arc::new(AtomicU64::new(ts_status_frames)),
    };
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let handle = tokio::spawn(async move {
        let _ = Server::builder()
            .serve_with_incoming(StartedServiceServer::new(svc), incoming)
            .await;
    });
    (addr, handle)
}

#[tokio::test]
async fn select_outbound_succeeds_with_bearer_auth() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .expect("connect");

    client
        .select_outbound("🇯🇵-selector", "jp-tokyo-01")
        .await
        .expect("select_outbound ok");

    let calls = state.select_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "🇯🇵-selector");
    assert_eq!(calls[0].1, "jp-tokyo-01");
    assert!(state.select_graphs.lock().unwrap().is_empty());
}

#[tokio::test]
async fn group_expand_updates_only_the_requested_group_and_is_read_back() {
    let (address, state, _server) = spawn_server(SECRET, 0).await;
    *state.groups.lock().unwrap() = ["First", "Second"]
        .into_iter()
        .map(|tag| Group {
            tag: tag.into(),
            ..Group::default()
        })
        .collect();
    let endpoint = Endpoint::new("127.0.0.1", address.port());
    let client = SingBoxApiClient::connect(endpoint.clone(), SECRET)
        .await
        .unwrap();
    let unauthorized = SingBoxApiClient::connect(endpoint, "").await.unwrap();
    assert!(matches!(
        unauthorized.set_group_expanded("First".into(), true).await,
        Err(ClientError::Status(status)) if status.code() == tonic::Code::Unauthenticated
    ));

    client
        .set_group_expanded("First".into(), true)
        .await
        .unwrap();
    let expanded = client.first_groups_snapshot().await.unwrap();
    assert!(expanded[0].is_expand);
    assert!(!expanded[1].is_expand);
    client
        .set_group_expanded("Second".into(), true)
        .await
        .unwrap();
    client
        .set_group_expanded("First".into(), false)
        .await
        .unwrap();
    let expanded = client.first_groups_snapshot().await.unwrap();
    assert!(!expanded[0].is_expand);
    assert!(expanded[1].is_expand);
}

#[tokio::test]
async fn select_outbound_on_probe_graph_distinguishes_stale_and_unavailable() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let stale = format!("{}/1", "a".repeat(64));
    let active = format!("{}/2", "a".repeat(64));
    assert!(!client
        .select_outbound_on_probe_graph("proxy-selector", "old-graph-target", &stale)
        .await
        .unwrap());
    assert!(matches!(client
        .select_outbound_on_probe_graph("proxy-selector", "unavailable", &active)
        .await, Err(ClientError::Status(status)) if status.code() == tonic::Code::Unavailable));
    assert!(client
        .select_outbound_on_probe_graph("proxy-selector", "target", &active)
        .await
        .unwrap());
    assert_eq!(
        *state.select_graphs.lock().unwrap(),
        [stale, active.clone(), active]
    );
    assert_eq!(
        *state.select_calls.lock().unwrap(),
        [("proxy-selector".to_string(), "target".to_string())]
    );
}

#[tokio::test]
async fn clash_mode_roundtrip_exposes_silent_invalid_mode_noop() {
    let (addr, _state, _h) = spawn_server(SECRET, 0).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    client.set_clash_mode("normal").await.unwrap();
    assert_eq!(
        client.get_clash_mode_status().await.unwrap().current_mode,
        "normal"
    );
    client.set_clash_mode("missing").await.unwrap();
    let after = client.get_clash_mode_status().await.unwrap();
    assert_eq!(after.current_mode, "normal");
    assert_eq!(after.mode_list, ["normal", "mesh-direct"]);
}

/// **首帧一次性读**：`SubscribeGroups` 是 server-stream，但服务端先发一帧当前快照，
/// 故 `first_groups_snapshot` 必须拿到首帧就返回，**不得等到第二帧**（mock 首帧后沉默 30s，
/// 等第二帧就会撞 3s `SnapshotTimeout`）。
///
/// 读回的 `selected` 是**运行期**选择，这是「selector 与生成产物分叉」唯一能被观测到的地方。
///
/// **变异锁**：把 `first_groups_snapshot` 里的 `stream.message().await?` 改成连取两帧
/// （`let _ = stream.message().await?;` 再取一次）→ 撞 SnapshotTimeout → 转红。
#[tokio::test]
async fn first_groups_snapshot_reads_runtime_selection_from_first_frame() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    *state.groups.lock().unwrap() = vec![
        Group {
            tag: "proxy-selector".into(),
            r#type: "selector".into(),
            selectable: true,
            // 真机血证的形态：config 生成的 default 是 Hk01，运行期却停在上一轮的 Tailscale。
            selected: "Tailscale".into(),
            ..Default::default()
        },
        Group {
            tag: "rule-sel-r1".into(),
            r#type: "selector".into(),
            selectable: true,
            selected: "Hk01".into(),
            ..Default::default()
        },
    ];
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .expect("connect");

    let got = client
        .first_groups_snapshot()
        .await
        .expect("first_groups_snapshot ok");

    assert_eq!(got.len(), 2, "首帧应带回全部 group，实得 {got:?}");
    assert_eq!(got[0].tag, "proxy-selector");
    assert_eq!(
        got[0].selected, "Tailscale",
        "必须读回运行期选择（而不是生成产物的 default）"
    );
    assert_eq!(got[1].selected, "Hk01");
    assert_eq!(
        state.groups_calls.load(Ordering::Relaxed),
        1,
        "一次性读只订阅一次"
    );
}

/// 认证同样对读侧生效：secret 不对 → Unauthenticated，**不得**退化成「读到空快照」。
/// 空快照与「读不到」在上层是两种处置（前者不告警、后者也不告警但日志不同），
/// 若认证失败被压成空快照，上层就会把「没权限读」误当成「核确实没有 group」。
///
/// **变异锁**：把建流那次 `c.subscribe_groups(req).await?` 的错误吞掉（`let Ok(resp) = ... else
/// { return Ok(Vec::new()) }`）→ 被拒退化成空快照 → 转红。
///
/// **本条抓不到两件事，别误当它把守了**：① 「客户端漏发 Bearer」——客户端这里本就不带 secret，
/// 删 `with_auth` 对它零影响，那条由上一个用例（带 secret 的正向读）把守；② 吞掉
/// `stream.message()` 的错误——认证是在**建流**那一步被拒的，首帧读根本没跑到。
#[tokio::test]
async fn first_groups_snapshot_unauthenticated_without_secret() {
    let (addr, _state, _h) = spawn_server(SECRET, 0).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), "")
        .await
        .expect("connect");

    let err = client
        .first_groups_snapshot()
        .await
        .expect_err("should be unauthenticated");
    match err {
        polaris_singbox_grpc::ClientError::Status(s) => {
            assert_eq!(s.code(), tonic::Code::Unauthenticated, "err={s}");
        }
        other => panic!("expected Status error, got {other:?}"),
    }
}

#[tokio::test]
async fn select_outbound_unauthenticated_without_secret() {
    // server 要求 secret，客户端给空 → Unauthenticated。
    let (addr, _state, _h) = spawn_server(SECRET, 0).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), "")
        .await
        .expect("connect");

    let err = client
        .select_outbound("g", "m")
        .await
        .expect_err("should be unauthenticated");
    // Unauthenticated (code 16) 的 Display 形如 "Unauthenticated: ..." 或含认证描述；用 code 判定最稳。
    match err {
        polaris_singbox_grpc::ClientError::Status(s) => {
            assert_eq!(s.code(), tonic::Code::Unauthenticated, "err={s}");
        }
        other => panic!("expected Status error, got {other:?}"),
    }
}

#[tokio::test]
async fn set_tailscale_exit_node_succeeds_with_bearer_auth() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .expect("connect");

    client
        .set_tailscale_exit_node("ts-node", "peer-stable-1")
        .await
        .expect("set_tailscale_exit_node ok");

    let calls = state.set_exit_node_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "ts-node");
    assert_eq!(calls[0].1, "peer-stable-1");
}

#[tokio::test]
async fn set_tailscale_exit_node_unauthenticated_without_secret() {
    let (addr, _state, _h) = spawn_server(SECRET, 0).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), "")
        .await
        .expect("connect");

    let err = client
        .set_tailscale_exit_node("ts-node", "peer-stable-1")
        .await
        .expect_err("should be unauthenticated");
    match err {
        polaris_singbox_grpc::ClientError::Status(s) => {
            assert_eq!(s.code(), tonic::Code::Unauthenticated, "err={s}");
        }
        other => panic!("expected Status error, got {other:?}"),
    }
}

#[tokio::test]
async fn close_connection_and_close_all() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();

    client.close_connection("conn-xyz").await.unwrap();
    client.close_all_connections().await.unwrap();

    let closed = state.close_calls.lock().unwrap();
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0], "conn-xyz");
    assert_eq!(state.close_all_count.load(Ordering::Relaxed), 1);
}

/// **读回核在跑的真实级别**：`WARN`（4→不，序号 3）必须原样回来，不得被压成别的级别。
///
/// 用 `WARN` 而不是默认的 `INFO` 做样本是有意的：隐私锁下生成侧正是把 info 抬成 warn，
/// 「核跑 warn / 盘上写 info」就是这条 rpc 要揭穿的那个分叉。若客户端把响应丢了直接回默认值，
/// 拿到的会是 `PANIC`（prost 枚举 default = 0），断言即红。
#[tokio::test]
async fn default_log_level_reads_the_level_the_core_is_running() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    *state.default_log_level.lock().unwrap() = Some(daemon::LogLevel::Warn as i32);
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .expect("connect");

    assert_eq!(
        client.default_log_level().await.expect("读回级别"),
        daemon::LogLevel::Warn
    );
}

/// **核未运行 → 必须报错，不得回落成某个具体级别**。
///
/// 上游在核未 STARTING/STARTED 时返 `os.ErrInvalid`。这条腿一旦被谁「兜底」成
/// `unwrap_or(LogLevel::Info)`，日志页就会在核没跑的时候信誓旦旦地显示 INFO —— 那正是这处自证
/// 本要揭穿的那句谎，只是换了个地方说。
///
/// **变异锁**：把 `default_log_level` 的 `?` 换成 `unwrap_or(daemon::LogLevel::Info)` → 转红。
#[tokio::test]
async fn default_log_level_errors_when_core_not_running() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    *state.default_log_level.lock().unwrap() = None; // 复现 os.ErrInvalid 那一支
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .expect("connect");

    assert!(
        client.default_log_level().await.is_err(),
        "核未运行时必须报错，绝不回落成某个级别"
    );
}

/// 核回了本仓枚举里没有的序号（上游扩了 `LogLevel`）→ 必须报错，**不得静默变成 PANIC**。
///
/// prost 的 `i32 → enum` 在未知值上回落 default(=0=PANIC)，那会把「上游加了新级别」伪装成
/// 「核正跑在 panic 级」——一个看起来完全正常、实际全错的显示。
#[tokio::test]
async fn default_log_level_rejects_unknown_level_number() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    *state.default_log_level.lock().unwrap() = Some(99);
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .expect("connect");

    assert!(
        client.default_log_level().await.is_err(),
        "不认识的级号必须报错而不是猜成 PANIC"
    );
}

#[tokio::test]
async fn unary_deadline_is_two_seconds() {
    // UNARY_DEADLINE 常量对齐 Polaris UNARY_DEADLINE_MS=2000。
    assert_eq!(UNARY_DEADLINE, Duration::from_millis(2000));
}

#[tokio::test]
async fn subscribe_status_delivers_frames() {
    // server 推 3 帧后结束流。interval 字段当 memory 种子 = 1000。
    let (addr, _state, _h) = spawn_server(SECRET, 3).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();

    // 用极短 backoff 让重连快；但本测试只验证首批 3 帧。
    let cfg = ReconnectConfig::with_backoff(Duration::from_millis(20));
    let mut stream = client.subscribe_status(1000, cfg);
    use tokio_stream::StreamExt;

    let mut mems = Vec::new();
    for _ in 0..3 {
        let s = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("frame in time")
            .expect("frame present");
        mems.push(s.memory);
    }
    assert_eq!(mems, vec![1000, 1001, 1002]);
}

#[tokio::test]
async fn captured_observation_streams_share_the_authenticated_connection() {
    let (addr, state, _server) = spawn_server(SECRET, 3).await;
    state.close_log_streams.store(true, Ordering::Relaxed);
    let client =
        SingBoxApiClient::connect_captured(Endpoint::new("127.0.0.1", addr.port()), SECRET)
            .await
            .unwrap();
    assert!(client.open_status_stream(1000).await.is_err());
    assert!(client.open_log_stream().await.is_err());
    client.first_groups_snapshot().await.unwrap();

    let mut status = client.open_status_stream(1000).await.unwrap();
    let mut log = client.open_log_stream().await.unwrap();
    assert_eq!(status.message().await.unwrap().unwrap().memory, 1000);
    assert!(log.message().await.unwrap().unwrap().reset);
    tokio::time::timeout(Duration::from_secs(2), async {
        while log.message().await.unwrap().is_some() {}
    })
    .await
    .unwrap();
    let mut reopened = client.open_log_stream().await.unwrap();
    assert!(reopened.message().await.unwrap().unwrap().reset);
    assert_eq!(state.accepted_connections.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn captured_observation_cannot_redial_after_its_connection_drops() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = SingBoxApiClient::connect_captured(
        Endpoint::new("127.0.0.1", listener.local_addr().unwrap().port()),
        SECRET,
    )
    .await
    .unwrap();
    let bootstrap = {
        let client = client.clone();
        tokio::spawn(async move { client.first_groups_snapshot().await })
    };
    let (old_socket, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
        .await
        .unwrap()
        .unwrap();
    drop(old_socket);
    assert!(bootstrap.await.unwrap().is_err());
    assert!(client.open_status_stream(1000).await.is_err());
    assert!(client.open_log_stream().await.is_err());
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn subscribe_connections_delivers_reset_event() {
    let (addr, _state, _h) = spawn_server(SECRET, 0).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    // interval != 0 → server 发 reset 帧。
    let cfg = ReconnectConfig::with_backoff(Duration::from_millis(20));
    let mut stream = client.subscribe_connections(1, cfg);
    use tokio_stream::StreamExt;

    let ev = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .unwrap()
        .unwrap();
    assert!(ev.reset, "first frame should be reset");
    assert_eq!(ev.events.len(), 1);
    assert_eq!(ev.events[0].id, "conn-1");
    assert_eq!(ev.events[0].r#type, ConnectionEventType::New as i32);
}

#[tokio::test]
async fn stream_auto_reconnects_after_server_drop() {
    // Same live session: the first subscription fails after two frames.
    let (addr_a, state, _h_a) = spawn_server(SECRET, 2).await;
    *state.status_end_error.lock().unwrap() =
        Some(Status::unknown("stream ended without a status"));
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr_a.port()), SECRET)
        .await
        .unwrap();

    // 极短 backoff 加速重连。
    let cfg = ReconnectConfig::with_backoff(Duration::from_millis(30));
    let mut stream = client.subscribe_status(5000, cfg);
    use tokio_stream::StreamExt;

    // 收首批 2 帧。
    for _ in 0..2 {
        let _ = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap();
    }

    // The same target accepts a new subscription and sends its first frame again.
    let frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("reconnect frame within timeout")
        .expect("frame present after reconnect");
    assert_eq!(frame.memory, 5000, "reconnected subscription starts fresh");
}

#[tokio::test]
async fn endpoint_target_ipv6_bracketing() {
    // Endpoint 不暴露 target()，但经客户端连接间接验证：IPv6 host 不会 panic/hang（连接到 ::1 未监听 → transport err）。
    // 此测试仅校验 target 构造不 panic（连接失败为预期——::1:1 无 server）。
    let res = SingBoxApiClient::connect(Endpoint::new("::1", 1), "").await;
    // lazy channel：connect 不立即失败，但首 RPC 才报错。这里仅断言不 panic。
    // 若 connect 实现为 lazy（h2c 是 lazy），返回 Ok。
    let _ = res;
}

#[tokio::test]
async fn lazy_old_h2c_request_cannot_reach_new_core_on_fresh_port() {
    // Keep the old address reserved while binding the replacement so the
    // endpoint identities are deterministically different. The client is a real
    // tonic lazy Channel: its connector has not run before the new core starts.
    let old_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let old_port = old_listener.local_addr().unwrap().port();
    let old_client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", old_port), SECRET)
        .await
        .unwrap();
    let old_call = tokio::spawn(async move { old_client.set_clash_mode("mesh-direct").await });
    // The real tonic connector has established TCP and queued the h2/RPC work,
    // but this old endpoint deliberately never serves HTTP/2.
    let (old_socket, _) = tokio::time::timeout(Duration::from_secs(2), old_listener.accept())
        .await
        .expect("old lazy connector reached TCP barrier")
        .unwrap();
    let (new_addr, new_state, _server) = spawn_server(SECRET, 0).await;
    assert_ne!(old_port, new_addr.port());
    drop(old_socket);
    drop(old_listener);

    assert!(old_call.await.unwrap().is_err());
    assert!(new_state.clash_mode.lock().unwrap().is_empty());
    let new_client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", new_addr.port()), SECRET)
        .await
        .unwrap();
    new_client.set_clash_mode("normal").await.unwrap();
    assert_eq!(*new_state.clash_mode.lock().unwrap(), "normal");
}

#[tokio::test]
async fn subscribe_tailscale_status_delivers_frames() {
    // server 每次连接推 2 帧全量端点快照。断言首帧真到达且字段解码正确（endpointTag/backendState/self IP）。
    let (addr, _h) = spawn_ts_server(SECRET, 2).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let cfg = ReconnectConfig::with_backoff(Duration::from_millis(20));
    let mut stream = client.subscribe_tailscale_status(cfg);
    use tokio_stream::StreamExt;

    let frame = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("frame in time")
        .expect("frame present");
    assert_eq!(frame.endpoints.len(), 1);
    assert_eq!(frame.endpoints[0].endpoint_tag, "ts-node");
    assert_eq!(frame.endpoints[0].backend_state, "Running");
    let self_ = frame.endpoints[0].self_.as_ref().expect("self present");
    assert_eq!(self_.tailscale_i_ps, vec!["100.64.0.1".to_string()]);
    assert_eq!(
        frame.endpoints[0].user_groups[0].peers[0].host_name,
        "exit-peer"
    );
}

#[tokio::test]
async fn first_captured_tailscale_snapshot_requires_authenticated_capture_and_live_frame() {
    let (addr, _server) = spawn_ts_server(SECRET, 1).await;
    let endpoint = Endpoint::new("127.0.0.1", addr.port());
    let plain = SingBoxApiClient::connect(endpoint.clone(), SECRET)
        .await
        .unwrap();
    assert!(plain.first_captured_tailscale_snapshot().await.is_err());

    let unauthorized = SingBoxApiClient::connect_captured(endpoint.clone(), "incorrect")
        .await
        .unwrap();
    assert!(matches!(
        unauthorized.first_captured_tailscale_snapshot().await,
        Err(ClientError::Status(status)) if status.code() == tonic::Code::Unauthenticated
    ));

    let client = SingBoxApiClient::connect_captured(endpoint, SECRET)
        .await
        .unwrap();
    let frame = client.first_captured_tailscale_snapshot().await.unwrap();
    assert_eq!(frame.endpoints[0].endpoint_tag, "ts-node");

    let (addr, _empty_server) = spawn_ts_server(SECRET, 0).await;
    let client =
        SingBoxApiClient::connect_captured(Endpoint::new("127.0.0.1", addr.port()), SECRET)
            .await
            .unwrap();
    assert!(matches!(
        client.first_captured_tailscale_snapshot().await,
        Err(ClientError::Status(status)) if status.code() == tonic::Code::Unavailable
    ));
}

#[tokio::test]
async fn tailscale_status_stream_auto_reconnects_after_server_drop() {
    // 每次连接推 1 帧后 drop tx（流结束）→ 客户端 backoff 重连 → server 仍存活 → 再收一帧。
    // 打断 `TailscaleStatusReconnect::open` / 复用的重连状态机任一 → 重连帧收不到 → 转红。
    let (addr, _h) = spawn_ts_server(SECRET, 1).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let cfg = ReconnectConfig::with_backoff(Duration::from_millis(30));
    let mut stream = client.subscribe_tailscale_status(cfg);
    use tokio_stream::StreamExt;

    // 首帧（首次连接）。
    let _ = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .unwrap()
        .unwrap();
    // 原流结束 → 重连后继续收帧（每次连接固定推 1 帧）。
    let frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("reconnect frame within timeout")
        .expect("frame present after reconnect");
    assert_eq!(frame.endpoints[0].endpoint_tag, "ts-node");
}

#[tokio::test]
async fn native_vpn_status_and_challenge_rpcs_roundtrip() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let cfg = ReconnectConfig::with_backoff(NO_RECONNECT);

    let mut oc_stream = client.subscribe_openconnect_status(cfg);
    let oc = tokio::time::timeout(Duration::from_secs(2), oc_stream.recv())
        .await
        .expect("OpenConnect status in time")
        .expect("OpenConnect status frame");
    assert_eq!(oc.endpoints[0].endpoint_tag, "oc-node");
    assert_eq!(
        oc.endpoints[0]
            .auth_challenge
            .as_ref()
            .expect("challenge")
            .id,
        "oc-challenge"
    );

    let mut values = std::collections::HashMap::new();
    values.insert("username".to_string(), "alice".to_string());
    client
        .submit_openconnect_auth_response(daemon::OpenConnectAuthResponseSubmission {
            endpoint_tag: "oc-node".into(),
            challenge_id: "oc-challenge".into(),
            response: Some(
                daemon::open_connect_auth_response_submission::Response::Form(
                    daemon::OpenConnectAuthFormResponse { values },
                ),
            ),
        })
        .await
        .unwrap();
    client
        .cancel_openconnect_auth_challenge(daemon::OpenConnectAuthChallengeCancel {
            endpoint_tag: "oc-node".into(),
            challenge_id: "oc-challenge".into(),
        })
        .await
        .unwrap();

    let mut ovpn_stream = client.subscribe_openvpn_status(cfg);
    let ovpn = tokio::time::timeout(Duration::from_secs(2), ovpn_stream.recv())
        .await
        .expect("OpenVPN status in time")
        .expect("OpenVPN status frame");
    assert_eq!(ovpn.endpoints[0].endpoint_tag, "ovpn-node");
    assert_eq!(
        ovpn.endpoints[0].challenge.as_ref().unwrap().kind,
        "credentials"
    );
    client
        .submit_openvpn_challenge_response(daemon::OpenVpnChallengeSubmission {
            endpoint_tag: "ovpn-node".into(),
            challenge_id: "ovpn-challenge".into(),
            username: "alice".into(),
            password: "password".into(),
            secret: "otp".into(),
        })
        .await
        .unwrap();
    client
        .cancel_openvpn_challenge(daemon::OpenVpnChallengeCancel {
            endpoint_tag: "ovpn-node".into(),
            challenge_id: "ovpn-challenge".into(),
        })
        .await
        .unwrap();

    assert_eq!(state.openconnect_submissions.lock().unwrap().len(), 1);
    assert_eq!(state.openconnect_cancels.lock().unwrap().len(), 1);
    assert_eq!(state.openvpn_submissions.lock().unwrap().len(), 1);
    assert_eq!(state.openvpn_cancels.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn no_auth_when_secret_empty() {
    // server secret 空 = 免认证；客户端 secret 空 → 调用应成功。
    let (addr, state, _h) = spawn_server("", 0).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), "")
        .await
        .unwrap();
    client.select_outbound("g", "m").await.unwrap();
    assert_eq!(state.select_calls.lock().unwrap().len(), 1);
}

/// `SubscribeLog` 的两段语义都必须到位：**首帧 `reset=true` 且带核侧历史**，其后是增量帧。
///
/// 这两件事分别对应两类真实故障：首帧的 `reset` 标志若丢了，重连时那 3000 行历史会被当增量整屏重放；
/// 首帧的 `messages` 若没解出来，起核到订阅之间那一段日志就永久看不到（TUN/helper 腿没有 stderr 管道，
/// 那段**只有**这一条路）。
///
/// 增量那两帧刻意跨级别（TRACE / ERROR）：本流不受核 `log.level` 约束，级别筛在客户端 ——
/// 这正是 `diagnosticCapture`（改核配置 + 重启核换 debug）被撤掉的依据。
#[tokio::test]
async fn subscribe_log_delivers_reset_history_then_increments() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    *state.log_history.lock().unwrap() = vec![
        daemon::log::Message {
            level: daemon::LogLevel::Info as i32,
            message: "router: loaded".into(),
        },
        daemon::log::Message {
            level: daemon::LogLevel::Debug as i32,
            message: "dns: cache hit".into(),
        },
    ];
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let mut stream =
        client.subscribe_logs(ReconnectConfig::with_backoff(Duration::from_millis(20)));
    use tokio_stream::StreamExt;

    let first = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("首帧应及时到达")
        .expect("首帧存在");
    assert!(first.reset, "订阅首帧必须带 reset=true（历史帧标志）");
    assert_eq!(
        first
            .messages
            .iter()
            .map(|m| m.message.as_str())
            .collect::<Vec<_>>(),
        vec!["router: loaded", "dns: cache hit"],
        "首帧必须带回核侧历史"
    );
    assert_eq!(
        first.messages[1].level,
        daemon::LogLevel::Debug as i32,
        "级别是结构化枚举，不是待猜的行内字符串"
    );

    let mut seen: Vec<(i32, String)> = Vec::new();
    for _ in 0..2 {
        let f = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("增量帧应及时到达")
            .expect("增量帧存在");
        assert!(!f.reset, "增量帧不得带 reset");
        for m in f.messages {
            seen.push((m.level, m.message));
        }
    }
    assert_eq!(
        seen,
        vec![
            (daemon::LogLevel::Trace as i32, "trace: dns exchange".into()),
            (daemon::LogLevel::Error as i32, "error: dial failed".into()),
        ],
        "本流恒是全级别（含 trace），核的 log.level 管不着它"
    );
}

/// `ClearLogs` 必须真的发到核：只清本地环的话，下一次重订阅会把核那 3000 行历史整份带回来
/// （用户看到「清了又自己长回来」）。
///
/// **变异锁**：把 `clear_logs` 里的 `c.clear_logs(req).await?` 换成直接 `Ok(())` → 计数为 0 → 转红。
#[tokio::test]
async fn clear_logs_reaches_the_core() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    *state.log_history.lock().unwrap() = vec![daemon::log::Message {
        level: daemon::LogLevel::Info as i32,
        message: "stale".into(),
    }];
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();

    client.clear_logs().await.expect("clear_logs ok");
    assert_eq!(state.clear_logs_count.load(Ordering::Relaxed), 1);
    assert!(
        state.log_history.lock().unwrap().is_empty(),
        "核侧历史应已清空（否则重订阅还会把它带回来）"
    );
}

// ── Taildrop 收件侧（1.14.0-beta.15）─────────────────────────────────────────────────────

/// 预置一帧收件箱：1 个已落盘文件 + 1 个接收中文件。
fn canned_inbox(tag: &str) -> daemon::TaildropInbox {
    daemon::TaildropInbox {
        endpoint_tag: tag.to_string(),
        files: vec![daemon::TaildropFile {
            name: "report.pdf".into(),
            size: 2048,
            sender_name: "laptop".into(),
            modified_at: 1_760_000_000,
        }],
        receiving: vec![daemon::TaildropReceivingFile {
            name: "movie.mkv".into(),
            size: 1000,
            received_bytes: 250,
            sender_id: "nodekey:abc".into(),
            sender_name: "phone".into(),
        }],
    }
}

/// Taildrop 发送是**双向流**：start 元数据、各文件 chunk/fileDone 的顺序和服务端进度解码缺一不可。
/// 本测试同时并发驱动两端；若客户端退化成「先把请求全写完再读响应」，把 mock 的响应量放大后会因
/// HTTP/2 背压卡死，因此公开 API 也刻意拆成 input/output 两半。
#[tokio::test]
async fn taildrop_send_streams_multiple_files_and_decodes_progress() {
    let (addr, state, shutdown, server) = spawn_owned_taildrop_server().await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), async {
        let session = client
            .start_taildrop_send(
                "ts-node",
                "nodeid:peer-1",
                vec![
                    TaildropOutgoingFile {
                        name: "a.txt".into(),
                        size: 3,
                    },
                    TaildropOutgoingFile {
                        name: "b.bin".into(),
                        size: 2,
                    },
                ],
            )
            .await
            .unwrap();
        let (input, mut output) = session.into_parts();

        let send = async move {
            input.send_chunk(b"abc".to_vec()).await.unwrap();
            input.finish_file().await.unwrap();
            input.send_chunk(vec![7, 8]).await.unwrap();
            input.finish_file().await.unwrap();
            // drop(input) = 正常请求 EOF；核据此收尾并关闭响应流。
            drop(input);
        };
        let receive = async move {
            let mut updates = Vec::new();
            while let Some(update) = output.next_update().await.unwrap() {
                updates.push(update);
            }
            updates
        };
        let ((), updates) = tokio::join!(send, receive);
        updates
    })
    .await;
    drop(client);
    finish_owned_taildrop_server(shutdown, server, &state).await;
    let updates = result.expect("opening 与双向发送应在原两秒预算内结束");

    let seen = state.taildrop_send_messages.lock().unwrap().clone();
    assert_eq!(seen.len(), 5, "start + 每文件 chunk/fileDone");
    let Some(daemon::taildrop_send_client_message::Message::Start(start)) =
        seen[0].message.as_ref()
    else {
        panic!("首帧必须是 start");
    };
    assert_eq!(start.endpoint_tag, "ts-node");
    assert_eq!(start.peer_stable_id, "nodeid:peer-1");
    assert_eq!(
        start
            .files
            .iter()
            .map(|f| (f.name.as_str(), f.size))
            .collect::<Vec<_>>(),
        vec![("a.txt", 3), ("b.bin", 2)]
    );
    assert!(matches!(
        seen[1].message,
        Some(daemon::taildrop_send_client_message::Message::Chunk(ref c)) if c.data == b"abc"
    ));
    assert!(matches!(
        seen[2].message,
        Some(daemon::taildrop_send_client_message::Message::FileDone(_))
    ));
    assert!(updates.contains(&TaildropSendUpdate::ReceivedBytes(3)));
    assert!(updates.contains(&TaildropSendUpdate::Progress {
        file_index: 0,
        sent_bytes: 3,
        file_completed: true,
    }));
    assert!(updates.contains(&TaildropSendUpdate::Progress {
        file_index: 1,
        sent_bytes: 2,
        file_completed: true,
    }));
}

#[tokio::test]
async fn taildrop_inbox_stream_delivers_frames_and_sends_the_endpoint_tag() {
    // 打断 `TaildropInboxReconnect::open` 里的 `endpoint_tag` 透传 → tag 断言转红；
    // 打断字段映射（比如把 size/modifiedAt 接反）→ 下面逐字段断言转红。
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    *state.taildrop_inbox.lock().unwrap() = vec![canned_inbox("ts-node")];
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let mut stream =
        client.subscribe_taildrop_inbox("ts-node", ReconnectConfig::with_backoff(NO_RECONNECT));
    use tokio_stream::StreamExt;
    let frame = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("frame in time")
        .expect("frame present");

    assert_eq!(frame.endpoint_tag, "ts-node");
    assert_eq!(frame.files.len(), 1);
    assert_eq!(frame.files[0].name, "report.pdf");
    assert_eq!(frame.files[0].size, 2048);
    assert_eq!(frame.files[0].sender_name, "laptop");
    assert_eq!(frame.receiving.len(), 1);
    assert_eq!(frame.receiving[0].received_bytes, 250);
    assert_eq!(frame.receiving[0].sender_id, "nodekey:abc");
    assert_eq!(
        state.taildrop_subscribe_tags.lock().unwrap().as_slice(),
        ["ts-node"],
        "请求里必须带 endpointTag —— 不带就订到别的端点上去了"
    );
}

#[tokio::test]
async fn taildrop_inbox_stream_resubscribes_with_the_same_tag() {
    // 每次连接推 1 帧后 drop tx → 客户端退避重连。重连必须**重发同一个 tag**：
    // 若把 tag 做成「重连时重新解析」，核重启后这条流会静默订到别处，而流本身照常「活着」。
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    *state.taildrop_inbox.lock().unwrap() = vec![canned_inbox("ts-node")];
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let mut stream = client.subscribe_taildrop_inbox(
        "ts-node",
        ReconnectConfig::with_backoff(Duration::from_millis(20)),
    );
    use tokio_stream::StreamExt;
    for _ in 0..2 {
        tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("frame in time")
            .expect("frame present");
    }
    let tags = state.taildrop_subscribe_tags.lock().unwrap().clone();
    assert!(
        tags.len() >= 2,
        "应至少订阅两次（首连 + 重连），实得 {tags:?}"
    );
    assert!(
        tags.iter().all(|t| t == "ts-node"),
        "重连必须重发同一个 tag，实得 {tags:?}"
    );
}

#[tokio::test]
async fn taildrop_mutations_reach_the_core_with_their_locator_keys() {
    // 取消用的是 senderID + name **两个键**：只发 name 时，两个发件人同时发同名文件就会取消错对象。
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    client.mark_taildrop_inbox_read("ts-node").await.unwrap();
    client
        .delete_taildrop_file("ts-node", "report.pdf")
        .await
        .unwrap();
    client
        .cancel_taildrop_receiving("ts-node", "nodekey:abc", "movie.mkv")
        .await
        .unwrap();

    assert_eq!(
        state.taildrop_read_calls.lock().unwrap().as_slice(),
        ["ts-node"]
    );
    assert_eq!(
        state.taildrop_delete_calls.lock().unwrap().as_slice(),
        [("ts-node".to_string(), "report.pdf".to_string())]
    );
    assert_eq!(
        state.taildrop_cancel_calls.lock().unwrap().as_slice(),
        [(
            "ts-node".to_string(),
            "nodekey:abc".to_string(),
            "movie.mkv".to_string()
        )]
    );
}

#[tokio::test]
async fn taildrop_download_yields_a_size_header_then_the_body() {
    // 真核形状：首帧只带 size（总字节、data 空），其后逐块 data。调用方据首帧算进度，
    // 据后续块拼字节 —— 把首帧当数据块拼进去会在文件头部多出 0 字节/错位。
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    let body: Vec<u8> = (0u8..=32).collect();
    *state.taildrop_download_body.lock().unwrap() = body.clone();
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let mut stream = client
        .download_taildrop_file("ts-node", "report.pdf")
        .await
        .unwrap();

    let head = stream.message().await.unwrap().expect("首帧");
    assert_eq!(head.size, body.len() as i64, "首帧带总字节数");
    assert!(head.data.is_empty(), "首帧不带数据");
    let mut got = Vec::new();
    while let Some(chunk) = stream.message().await.unwrap() {
        got.extend_from_slice(&chunk.data);
    }
    assert_eq!(got, body, "逐块拼回的字节必须与源逐字节相同");
}

#[tokio::test]
async fn taildrop_inbox_snapshot_reads_the_first_frame_and_leaves_no_subscription() {
    // 一次性读的两条断言：① 拿到的是首帧内容；② 只订阅了一次（drop 即关流，不留后台订阅）。
    // 打断 `first_taildrop_inbox_snapshot` 里的 drop 语义 / 改成常驻订阅 → 第二条转红。
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    *state.taildrop_inbox.lock().unwrap() = vec![canned_inbox("ts-node")];
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();

    let inbox = client
        .first_taildrop_inbox_snapshot("ts-node")
        .await
        .unwrap();
    assert_eq!(inbox.files.len(), 1);
    assert_eq!(inbox.files[0].name, "report.pdf");
    assert_eq!(inbox.receiving.len(), 1);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        state.taildrop_subscribe_tags.lock().unwrap().len(),
        1,
        "一次性读不得留下后台订阅（重订阅会让计数继续涨）"
    );
}

#[tokio::test]
async fn taildrop_inbox_snapshot_is_empty_not_an_error_for_an_unknown_tag() {
    // 核对未知 tag 发的是一帧**空**收件箱然后挂住（started_service_taildrop.go:90-97），
    // 不是错误。这条钉住「空 ≠ tag 正确」这个判据边界：调用方不得据空结果推断 tag 有效。
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    *state.taildrop_inbox.lock().unwrap() = vec![daemon::TaildropInbox::default()];
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();

    let inbox = client
        .first_taildrop_inbox_snapshot("no-such-endpoint")
        .await
        .unwrap();
    assert!(inbox.files.is_empty());
    assert!(inbox.receiving.is_empty());
    assert_eq!(inbox.endpoint_tag, "", "空帧不带 tag");
}

// ══════════════════════════════════════════════════════════════════════════════
//  单会话 Connection 事件流（`connection_events_at` / `connection_events_once`）。
// ══════════════════════════════════════════════════════════════════════════════

fn scripted_conn(id: &str, inbound: &str, source: &str, closed_at: i64) -> ConnectionEvent {
    ConnectionEvent {
        r#type: ConnectionEventType::New as i32,
        id: id.into(),
        connection: Some(Connection {
            id: id.into(),
            inbound: inbound.into(),
            source: source.into(),
            outbound: "leaf".into(),
            closed_at,
            ..Default::default()
        }),
        ..Default::default()
    }
}

async fn events_at(addr: SocketAddr, secret: &str) -> Result<ConnectionEventStream, ClientError> {
    SingBoxApiClient::connection_events_at(
        Endpoint::new("127.0.0.1", addr.port()),
        secret,
        60_000_000_000,
    )
    .await
}

/// 首帧（全量，含已关闭的存量）、其后的新增帧、带连接体的关闭帧都按序原样到达；脚本放完后流
/// 保持打开，不自己结束。
#[tokio::test]
async fn connection_events_at_delivers_first_frame_new_events_and_close_frames() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    *state.connection_script.lock().unwrap() = Some(vec![
        Ok(ConnectionEvents {
            events: vec![
                scripted_conn("live", "probe-in-0", "127.0.0.1:40001", 0),
                scripted_conn(
                    "history",
                    "probe-in-0",
                    "127.0.0.1:40002",
                    1_700_000_000_000,
                ),
            ],
            reset: true,
            snapshot_complete: None,
        }),
        Ok(ConnectionEvents {
            events: vec![scripted_conn("fresh", "probe-in-1", "127.0.0.1:40003", 0)],
            reset: false,
            snapshot_complete: None,
        }),
        // 真核的关闭事件带完整的连接体，且体上的 `closedAt` 与事件的相同
        // （`daemon/started_service.go` 的 `applyConnectionEvent`）。
        Ok(ConnectionEvents {
            events: vec![ConnectionEvent {
                r#type: ConnectionEventType::Closed as i32,
                closed_at: 1_700_000_000_500,
                ..scripted_conn("live", "probe-in-0", "127.0.0.1:40001", 1_700_000_000_500)
            }],
            reset: false,
            snapshot_complete: None,
        }),
    ]);
    let mut stream = events_at(addr, SECRET).await.expect("建流");

    let first = stream.message().await.unwrap().expect("首帧");
    assert!(first.reset);
    assert_eq!(
        first
            .events
            .iter()
            .map(|event| {
                let conn = event.connection.as_ref().unwrap();
                (conn.id.as_str(), conn.source.as_str(), conn.closed_at)
            })
            .collect::<Vec<_>>(),
        vec![
            ("live", "127.0.0.1:40001", 0),
            ("history", "127.0.0.1:40002", 1_700_000_000_000)
        ]
    );
    let second = stream.message().await.unwrap().expect("新增帧");
    assert!(!second.reset);
    assert_eq!(
        second.events[0].connection.as_ref().unwrap().inbound,
        "probe-in-1"
    );
    let third = stream.message().await.unwrap().expect("关闭帧");
    assert_eq!(third.events[0].r#type, ConnectionEventType::Closed as i32);
    assert_eq!(third.events[0].closed_at, 1_700_000_000_500);
    let closed = third.events[0].connection.as_ref().expect("关闭帧带连接体");
    assert_eq!(
        (
            closed.inbound.as_str(),
            closed.source.as_str(),
            closed.closed_at
        ),
        ("probe-in-0", "127.0.0.1:40001", 1_700_000_000_500)
    );

    assert!(
        tokio::time::timeout(Duration::from_millis(200), stream.message())
            .await
            .is_err(),
        "没有新事件时流保持打开，不自己结束"
    );
    assert_eq!(state.connection_calls.load(Ordering::Relaxed), 1);
}

/// 流中途报错：错误的状态码与消息原样交给调用方，之后流结束；**不重连**（订阅次数恒为 1）。
#[tokio::test]
async fn connection_events_at_surfaces_a_mid_stream_error_and_never_reconnects() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    *state.connection_script.lock().unwrap() = Some(vec![
        Ok(ConnectionEvents {
            events: vec![scripted_conn("live", "probe-in-0", "127.0.0.1:40001", 0)],
            reset: true,
            snapshot_complete: None,
        }),
        Err(Status::unavailable("core is restarting")),
    ]);
    let mut stream = events_at(addr, SECRET).await.expect("建流");
    assert!(stream.message().await.unwrap().is_some());
    let error = stream.message().await.expect_err("第二帧是错误");
    assert_eq!(error.code(), tonic::Code::Unavailable);
    assert_eq!(error.message(), "core is restarting");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        state.connection_calls.load(Ordering::Relaxed),
        1,
        "单会话流断了就是断了"
    );
}

#[tokio::test]
async fn connection_events_commit_one_complete_reset_then_deliver_deltas_in_order() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    let mut expected_ids = Vec::new();
    let rule = "r".repeat(64 * 1024);
    let mut script = Vec::new();
    for part in 0..8 {
        let events = (0..10)
            .map(|index| {
                let id = format!("{part}-{index}");
                let mut event = scripted_conn(&id, "mixed-in", "127.0.0.1:1", 0);
                event.connection.as_mut().unwrap().rule = rule.clone();
                expected_ids.push(id);
                event
            })
            .collect();
        script.push(Ok(ConnectionEvents {
            events,
            reset: part == 0,
            snapshot_complete: Some(false),
        }));
    }
    script.push(Ok(ConnectionEvents {
        snapshot_complete: Some(true),
        ..Default::default()
    }));
    script.push(Ok(ConnectionEvents {
        events: vec![scripted_conn("delta", "mixed-in", "127.0.0.1:1", 0)],
        ..Default::default()
    }));
    *state.connection_script.lock().unwrap() = Some(script);

    let mut once = events_at(addr, SECRET).await.unwrap();
    let reset = once.message().await.unwrap().unwrap();
    assert!(reset.reset);
    assert!(reset.snapshot_complete.is_none());
    assert!(prost::Message::encoded_len(&reset) > 4 * 1024 * 1024);
    assert_eq!(
        reset
            .events
            .into_iter()
            .map(|event| event.id)
            .collect::<Vec<_>>(),
        expected_ids
    );
    let delta = once.message().await.unwrap().unwrap();
    assert!(!delta.reset);
    assert_eq!(delta.events[0].id, "delta");

    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let snapshot = client.first_connection_snapshot().await.unwrap();
    assert_eq!(
        snapshot.into_iter().map(|conn| conn.id).collect::<Vec<_>>(),
        expected_ids
    );
}

#[tokio::test]
async fn reconnecting_connection_events_discard_unfinished_snapshots() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    let incomplete = ConnectionEvents {
        events: vec![scripted_conn("stale", "mixed-in", "127.0.0.1:1", 0)],
        reset: true,
        snapshot_complete: Some(false),
    };
    state.connection_script_ends.store(true, Ordering::Relaxed);
    *state.connection_script.lock().unwrap() = Some(vec![Ok(incomplete)]);

    let mut once = events_at(addr, SECRET).await.unwrap();
    assert_eq!(
        once.message().await.unwrap_err().code(),
        tonic::Code::DataLoss
    );
    assert!(once.message().await.unwrap().is_none());

    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let prior_calls = state.connection_calls.load(Ordering::Relaxed);
    let mut framed = client.open_connection_event_frames(1).await.unwrap();
    assert!(matches!(
        framed.message().await.unwrap(),
        Some(ConnectionEventFrame::SnapshotPart(part))
            if part.reset && part.events[0].id == "stale"
    ));
    assert!(matches!(
        framed.message().await,
        Err(ClientError::Status(status)) if status.code() == tonic::Code::DataLoss
    ));
    assert!(framed.message().await.unwrap().is_none());
    assert_eq!(
        state.connection_calls.load(Ordering::Relaxed),
        prior_calls + 1
    );

    let before_reconnect = state.connection_calls.load(Ordering::Relaxed);
    let mut continuous =
        client.subscribe_connections(1, ReconnectConfig::with_backoff(Duration::from_millis(10)));
    assert!(
        tokio::time::timeout(Duration::from_millis(150), continuous.recv())
            .await
            .is_err()
    );
    assert!(state.connection_calls.load(Ordering::Relaxed) >= before_reconnect + 2);

    // The replacement is an empty snapshot, which must still publish one reset.
    *state.connection_script.lock().unwrap() = Some(vec![
        Ok(ConnectionEvents {
            reset: true,
            snapshot_complete: Some(false),
            ..Default::default()
        }),
        Ok(ConnectionEvents {
            snapshot_complete: Some(true),
            ..Default::default()
        }),
    ]);
    let reset = tokio::time::timeout(Duration::from_secs(3), continuous.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(reset.reset);
    assert!(reset.events.is_empty());
    let mut framed = client.open_connection_event_frames(1).await.unwrap();
    assert!(matches!(
        framed.message().await.unwrap(),
        Some(ConnectionEventFrame::SnapshotPart(part)) if part.reset && part.events.is_empty()
    ));
    assert!(matches!(
        framed.message().await.unwrap(),
        Some(ConnectionEventFrame::SnapshotComplete)
    ));
}

#[tokio::test]
async fn connection_event_frames_retain_and_obey_captured_epoch() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    *state.connection_script.lock().unwrap() = Some(vec![Ok(ConnectionEvents {
        reset: true,
        snapshot_complete: Some(false),
        ..Default::default()
    })]);
    let (lease, close, retained) = epoch_lease();
    let client =
        SingBoxApiClient::connect_captured(Endpoint::new("127.0.0.1", addr.port()), SECRET)
            .await
            .unwrap()
            .retain_lifetime(lease);
    let mut framed = client.open_connection_event_frames(1).await.unwrap();
    drop(client);
    assert_eq!(retained.load(Ordering::SeqCst), 1);
    assert!(matches!(
        framed.message().await.unwrap(),
        Some(ConnectionEventFrame::SnapshotPart(_))
    ));
    close.send(true).unwrap();
    assert!(matches!(
        framed.message().await,
        Err(ClientError::Status(status)) if status.code() == tonic::Code::Cancelled
    ));
    assert!(framed.message().await.unwrap().is_none());
    drop(framed);
    assert_eq!(retained.load(Ordering::SeqCst), 0);
}

/// 订阅迟迟不应答（核卡死）：建流在兜底时限到期时报超时，不无限挂起。
#[tokio::test]
async fn connection_events_at_times_out_when_the_subscription_never_answers() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    state.connection_hang.store(true, Ordering::Relaxed);
    let started = std::time::Instant::now();
    let error = events_at(addr, SECRET).await.expect_err("应超时");
    assert!(
        matches!(error, polaris_singbox_grpc::ClientError::SnapshotTimeout),
        "{error}"
    );
    let waited = started.elapsed();
    assert!(
        waited >= polaris_singbox_grpc::SNAPSHOT_TIMEOUT
            && waited < polaris_singbox_grpc::SNAPSHOT_TIMEOUT + Duration::from_secs(2),
        "等了 {waited:?}"
    );
}

/// secret 不对：建流即被拒，不产出流。端口上没有服务端：同样是建流失败。
#[tokio::test]
async fn connection_events_at_fails_on_a_wrong_secret_or_a_dead_port() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    let error = events_at(addr, "wrong").await.expect_err("secret 不对");
    assert!(
        matches!(
            &error,
            polaris_singbox_grpc::ClientError::Status(status)
                if status.code() == tonic::Code::Unauthenticated
        ),
        "{error}"
    );
    assert_eq!(state.connection_calls.load(Ordering::Relaxed), 0);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead = listener.local_addr().unwrap();
    drop(listener);
    assert!(events_at(dead, SECRET).await.is_err(), "端口上没有服务端");
}

/// Both one-shot snapshots and streaming reads accept a bounded frame above 4 MiB.
#[tokio::test]
async fn connection_events_at_decodes_a_first_frame_beyond_the_default_limit() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    let rule = "r".repeat(1024);
    let events: Vec<ConnectionEvent> = (0..6000)
        .map(|n| {
            let mut event = scripted_conn(&format!("c{n}"), "mixed-in", "127.0.0.1:1", 0);
            event.connection.as_mut().unwrap().rule = rule.clone();
            event
        })
        .collect();
    *state.connection_script.lock().unwrap() = Some(vec![Ok(ConnectionEvents {
        events,
        reset: true,
        snapshot_complete: None,
    })]);

    let mut stream = events_at(addr, SECRET).await.expect("建流");
    let first = stream
        .message()
        .await
        .expect("大首帧必须解得开")
        .expect("首帧");
    assert_eq!(first.events.len(), 6000);

    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let encoded = prost::Message::encoded_len(&first);
    assert!(encoded > 4 * 1024 * 1024 && encoded < 64 * 1024 * 1024);
    let snapshot = client
        .first_connection_snapshot()
        .await
        .expect("bounded large snapshot");
    assert_eq!(snapshot.len(), 6000);
    let (live, complete) = client
        .live_connection_snapshot()
        .await
        .expect("legacy fallback must handle the same bounded frame");
    assert!(!complete);
    assert_eq!(live.len(), 6000);

    let mut framed = client.open_connection_event_frames(1).await.unwrap();
    assert!(matches!(
        framed.message().await.unwrap(),
        Some(ConnectionEventFrame::Events(frame)) if frame.reset && frame.events.len() == 6000
    ));
    drop(framed);

    // The same payload is legal for an old daemon but an oversized opted-in frame.
    *state.connection_script.lock().unwrap() = Some(vec![
        Ok(ConnectionEvents {
            snapshot_complete: Some(false),
            ..first.clone()
        }),
        Ok(ConnectionEvents {
            snapshot_complete: Some(true),
            ..Default::default()
        }),
    ]);
    let mut framed = client.open_connection_event_frames(1).await.unwrap();
    assert!(framed
        .message()
        .await
        .unwrap_err()
        .is_connection_snapshot_too_large());
    assert!(framed.message().await.unwrap().is_none());
    let mut aggregate = events_at(addr, SECRET).await.unwrap();
    assert_eq!(
        aggregate.message().await.unwrap().unwrap().events.len(),
        6000
    );

    // Replay the same large reset after a forced disconnect. Every open must
    // install the shared limit, including the second (reconnected) client.
    *state.connection_script.lock().unwrap() =
        Some(vec![Ok(first), Err(Status::unavailable("force reconnect"))]);
    let before = state.connection_calls.load(Ordering::Relaxed);
    let mut reconnecting =
        client.subscribe_connections(1, ReconnectConfig::with_backoff(Duration::from_millis(20)));
    use tokio_stream::StreamExt;
    for _ in 0..2 {
        let reset = tokio::time::timeout(Duration::from_secs(5), reconnecting.next())
            .await
            .expect("bounded large reset must arrive")
            .expect("reset frame");
        assert!(reset.reset);
        assert_eq!(reset.events.len(), 6000);
    }
    assert!(state.connection_calls.load(Ordering::Relaxed) >= before + 2);
}

#[tokio::test]
async fn live_connection_snapshot_only_returns_complete_authenticated_data() {
    use daemon::{ConnectionSnapshotChunk, ConnectionSnapshotEntry};

    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let wrong_secret = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), "wrong")
        .await
        .unwrap();
    assert!(matches!(
        wrong_secret.live_connection_snapshot().await,
        Err(ClientError::Status(status)) if status.code() == tonic::Code::Unauthenticated
    ));
    let frame = |id: &str| ConnectionSnapshotChunk {
        entries: vec![ConnectionSnapshotEntry {
            id: id.into(),
            chain_list: vec!["selector".into(), "old-member".into()],
        }],
        complete: false,
    };
    let complete = ConnectionSnapshotChunk {
        entries: Vec::new(),
        complete: true,
    };
    *state.connection_snapshot.lock().unwrap() =
        Some(vec![Ok(frame("1")), Ok(frame("2")), Ok(complete.clone())]);
    let (entries, verified) = client.live_connection_snapshot().await.unwrap();
    assert!(verified);
    assert_eq!(
        entries,
        [frame("1").entries[0].clone(), frame("2").entries[0].clone()]
    );

    for (script, code) in [
        (vec![Ok(frame("1"))], tonic::Code::DataLoss),
        (
            vec![Ok(frame("1")), Err(Status::unimplemented("midstream"))],
            tonic::Code::Unimplemented,
        ),
        (
            vec![
                Ok(frame("1")),
                Ok(complete),
                Err(Status::unavailable("bad trailer")),
            ],
            tonic::Code::Unavailable,
        ),
    ] {
        *state.connection_snapshot.lock().unwrap() = Some(script);
        let error = client.live_connection_snapshot().await.unwrap_err();
        assert!(matches!(error, ClientError::Status(status) if status.code() == code));
    }
    assert_eq!(state.connection_calls.load(Ordering::Relaxed), 0);

    *state.connection_snapshot.lock().unwrap() =
        Some(vec![Err(Status::unimplemented("unknown RPC in trailers"))]);
    let (legacy, verified) = client.live_connection_snapshot().await.unwrap();
    assert!(!verified);
    assert_eq!(legacy.len(), 1);
    assert_eq!(legacy[0].id, "conn-1");
    assert_eq!(state.connection_calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn rule_set_status_preserves_auth_and_requested_tags() {
    let (addr, _state, _handle) = spawn_server(SECRET, 0).await;
    let endpoint = Endpoint::new("127.0.0.1", addr.port());
    let client = SingBoxApiClient::connect(endpoint, SECRET).await.unwrap();
    let response = client
        .get_rule_set_status(vec!["audit-rule".into()])
        .await
        .unwrap();
    assert_eq!(response.instance_started_at_unix_nano, 42);
    assert!(response.rule_sets.is_empty());
    assert!(client
        .get_rule_set_status(vec!["wrong-tag".into()])
        .await
        .is_err());
    let bad = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), "wrong-secret")
        .await
        .unwrap();
    assert!(bad
        .get_rule_set_status(vec!["audit-rule".into()])
        .await
        .is_err());
}

#[tokio::test]
async fn malformed_secret_is_rejected_at_client_admission_without_echoing_it() {
    for secret in [
        "private-prefix\nprivate-suffix",
        "private-prefix\rprivate-suffix",
        "private-prefix\0private-suffix",
    ] {
        let result = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", 1), secret).await;
        let error = match result {
            Ok(_) => panic!("malformed metadata was admitted"),
            Err(error) => error,
        };
        assert!(
            matches!(&error, polaris_singbox_grpc::ClientError::Status(status)
            if status.code() == tonic::Code::InvalidArgument)
        );
        let diagnostic = format!("{error:?} {error}");
        assert!(!diagnostic.contains("private-prefix"));
        assert!(!diagnostic.contains("private-suffix"));
    }
    assert!(SingBoxApiClient::connect(Endpoint::new("127.0.0.1", 1), "")
        .await
        .is_ok());
    assert!(
        SingBoxApiClient::connect(Endpoint::new("127.0.0.1", 1), SECRET)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn connection_events_still_reject_frames_above_the_shared_bound() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    let mut oversized = scripted_conn("too-large", "mixed-in", "127.0.0.1:1", 0);
    oversized.connection.as_mut().unwrap().rule =
        "r".repeat(polaris_singbox_grpc::CONNECTION_EVENTS_MAX_FRAME_BYTES + 1);
    *state.connection_script.lock().unwrap() = Some(vec![Ok(ConnectionEvents {
        events: vec![oversized],
        reset: true,
        snapshot_complete: None,
    })]);
    let mut once = events_at(addr, SECRET).await.unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(5), once.message())
        .await
        .unwrap()
        .is_err());

    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let mut reconnecting =
        client.subscribe_connections(1, ReconnectConfig::with_backoff(NO_RECONNECT));
    use tokio_stream::StreamExt;
    // Decode errors are intentionally hidden by the reconnecting interface;
    // the oversized reset must never be delivered to its consumer.
    assert!(
        tokio::time::timeout(Duration::from_secs(2), reconnecting.next())
            .await
            .is_err()
    );
    assert!(state.connection_calls.load(Ordering::Relaxed) >= 2);
}

#[tokio::test]
async fn connection_event_frames_classify_only_deterministic_size_failures() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let too_large = "connection event exceeds stream frame limit";
    for (status, expected) in [
        (Status::resource_exhausted(too_large), true),
        (
            Status::resource_exhausted("temporary capacity limit"),
            false,
        ),
        (Status::aborted(too_large), false),
    ] {
        *state.connection_open_error.lock().unwrap() = Some(status.clone());
        let error = client
            .open_connection_event_frames(1)
            .await
            .err()
            .expect("stream opener must preserve the gRPC status");
        assert_eq!(error.is_connection_snapshot_too_large(), expected);
        *state.connection_open_error.lock().unwrap() = None;

        *state.connection_script.lock().unwrap() = Some(vec![
            Ok(ConnectionEvents {
                reset: true,
                snapshot_complete: Some(false),
                ..Default::default()
            }),
            Err(status),
        ]);
        let mut stream = client.open_connection_event_frames(1).await.unwrap();
        assert!(matches!(
            stream.message().await.unwrap(),
            Some(ConnectionEventFrame::SnapshotPart(_))
        ));
        let error = stream.message().await.unwrap_err();
        assert_eq!(error.is_connection_snapshot_too_large(), expected);
    }

    // The parts fit individually but the whole snapshot exceeds its wire budget.
    let mut event = scripted_conn("wide", "mixed-in", "127.0.0.1:1", 0);
    event.connection.as_mut().unwrap().rule = "r".repeat(900 * 1024);
    let part = ConnectionEvents {
        events: vec![event],
        snapshot_complete: Some(false),
        ..Default::default()
    };
    let n = polaris_singbox_grpc::CONNECTION_EVENTS_MAX_FRAME_BYTES
        / prost::Message::encoded_len(&part);
    let mut script = vec![Ok(part); n + 1];
    script[0].as_mut().unwrap().reset = true;
    *state.connection_script.lock().unwrap() = Some(script);
    let mut stream = client.open_connection_event_frames(1).await.unwrap();
    for _ in 0..n {
        assert!(matches!(
            stream.message().await.unwrap(),
            Some(ConnectionEventFrame::SnapshotPart(_))
        ));
    }
    assert!(stream
        .message()
        .await
        .unwrap_err()
        .is_connection_snapshot_too_large());
    assert!(stream.message().await.unwrap().is_none());
}

#[tokio::test]
async fn status_reset_marks_first_frame_of_each_transport_subscription() {
    let (addr, _state, _server) = spawn_server(SECRET, 2).await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let mut stream = client.subscribe_status(
        5000,
        ReconnectConfig::with_backoff(Duration::from_millis(1)),
    );
    // The mock closes every two frames, without changing core identity or port.
    for expected_reset in [true, false, true, false, true] {
        let (_, reset) = tokio::time::timeout(Duration::from_secs(5), stream.recv_with_reset())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reset, expected_reset);
    }
}

#[tokio::test]
async fn url_test_preserves_tag_auth_and_acceptance_only_contract() {
    let (addr, state, _h) = spawn_server(SECRET, 0).await;
    let endpoint = Endpoint::new("127.0.0.1", addr.port());
    let client = SingBoxApiClient::connect(endpoint, SECRET).await.unwrap();
    client.url_test("🇯🇵-selector").await.unwrap();
    assert_eq!(
        *state.url_test_calls.lock().unwrap(),
        vec!["🇯🇵-selector".to_string()]
    );
    assert!(
        state.groups.lock().unwrap().is_empty(),
        "acceptance must not fabricate measurements"
    );
    let unauthenticated = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), "")
        .await
        .unwrap();
    match unauthenticated.url_test("unauthorized").await.unwrap_err() {
        polaris_singbox_grpc::ClientError::Status(status) => {
            assert_eq!(status.code(), tonic::Code::Unauthenticated)
        }
        other => panic!("expected authentication failure, got {other:?}"),
    }
    assert_eq!(state.url_test_calls.lock().unwrap().len(), 1);
}

async fn spawn_owned_taildrop_server() -> (
    SocketAddr,
    Arc<MockState>,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = Arc::new(MockState::default());
    let service = MockService {
        secret: SECRET.into(),
        state: state.clone(),
        status_frames: Arc::new(AtomicU64::new(0)),
        ts_status_frames: Arc::new(AtomicU64::new(0)),
    };
    let (shutdown, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        Server::builder()
            .serve_with_incoming_shutdown(
                StartedServiceServer::new(service),
                tokio_stream::wrappers::TcpListenerStream::new(listener),
                async {
                    let _ = stopped.await;
                },
            )
            .await
            .unwrap();
    });
    (addr, state, shutdown, server)
}

async fn finish_owned_taildrop_server(
    shutdown: tokio::sync::oneshot::Sender<()>,
    mut server: tokio::task::JoinHandle<()>,
    state: &MockState,
) {
    let _ = shutdown.send(());
    let joined = tokio::time::timeout(Duration::from_secs(2), &mut server).await;
    let server_ok = match joined {
        Ok(result) => result.is_ok(),
        Err(_) => {
            server.abort();
            let _ = server.await;
            false
        }
    };
    let mut workers = std::mem::take(&mut *state.taildrop_send_workers.lock().unwrap());
    workers.extend(std::mem::take(
        &mut *state.taildrop_download_workers.lock().unwrap(),
    ));
    let mut workers_ok = true;
    for mut worker in workers {
        match tokio::time::timeout(Duration::from_secs(2), &mut worker).await {
            Ok(result) => workers_ok &= result.is_ok(),
            Err(_) => {
                worker.abort();
                let _ = worker.await;
                workers_ok = false;
            }
        }
    }
    assert!(
        server_ok && workers_ok,
        "owned transport and workers must reach terminal join"
    );
}

#[tokio::test]
async fn taildrop_cancel_during_initial_headers_drops_the_real_opening_request() {
    let (addr, state, shutdown, server) = spawn_owned_taildrop_server().await;
    *state.taildrop_opening_gate.lock().unwrap() = Some(Arc::new(tokio::sync::Semaphore::new(0)));
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), async {
        let mut opening = Box::pin(client.start_taildrop_send("ts-node", "peer", vec![TaildropOutgoingFile {name:"same.bin".into(), size:65537}]));
        tokio::select! {
            unexpected = &mut opening => panic!("opening completed before headers were released: {}", unexpected.is_ok()),
            () = state.taildrop_opening_entered.notified() => {}
        }
        assert_eq!(state.taildrop_send_messages.lock().unwrap().len(), 1);
        drop(opening);
        state.taildrop_opening_canceled.notified().await;
        assert!(state.taildrop_send_workers.lock().unwrap().is_empty());
    }).await;
    drop(client);
    finish_owned_taildrop_server(shutdown, server, &state).await;
    result.expect("cancel must join opening without chunks, fake progress or a larger deadline");
}

#[tokio::test]
async fn taildrop_large_multifile_input_remains_bounded_and_acknowledgements_cumulative() {
    let (addr, state, shutdown, server) = spawn_owned_taildrop_server().await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let payloads = [vec![3; 1024 * 1024 + 65537], vec![7; 65539]];
    let result = tokio::time::timeout(Duration::from_secs(2), async {
        let session = client
            .start_taildrop_send(
                "ts-node",
                "peer",
                payloads
                    .iter()
                    .enumerate()
                    .map(|(i, p)| TaildropOutgoingFile {
                        name: format!("{i}.bin"),
                        size: p.len() as i64,
                    })
                    .collect(),
            )
            .await
            .unwrap();
        let (input, mut output) = session.into_parts();
        let send = async {
            for payload in &payloads {
                for chunk in payload.chunks(64 * 1024) {
                    input.send_chunk(chunk.to_vec()).await.unwrap();
                }
                input.finish_file().await.unwrap();
            }
            drop(input);
        };
        let receive = async {
            let mut ack = 0;
            let mut completed = Vec::new();
            while let Some(update) = output.next_update().await.unwrap() {
                match update {
                    TaildropSendUpdate::ReceivedBytes(next) => {
                        assert!(next > ack);
                        ack = next;
                    }
                    TaildropSendUpdate::Progress {
                        file_index,
                        sent_bytes,
                        file_completed: true,
                    } => completed.push((file_index, sent_bytes)),
                    _ => {}
                }
            }
            (ack, completed)
        };
        let ((), summary) = tokio::join!(send, receive);
        summary
    })
    .await;
    drop(client);
    finish_owned_taildrop_server(shutdown, server, &state).await;
    let (ack, completed) =
        result.expect("opening plus bounded duplex transfer uses the original two-second budget");
    assert_eq!(ack, payloads.iter().map(|p| p.len() as i64).sum::<i64>());
    assert_eq!(
        completed,
        vec![(0, payloads[0].len() as i64), (1, payloads[1].len() as i64)]
    );
    let seen = state.taildrop_send_messages.lock().unwrap();
    let mut actual = vec![Vec::new()];
    for message in seen.iter() {
        match &message.message {
            Some(daemon::taildrop_send_client_message::Message::Chunk(chunk)) => {
                assert!(chunk.data.len() <= 64 * 1024);
                actual.last_mut().unwrap().extend_from_slice(&chunk.data);
            }
            Some(daemon::taildrop_send_client_message::Message::FileDone(_)) => {
                actual.push(Vec::new())
            }
            _ => {}
        }
    }
    assert_eq!(&actual[..2], &payloads);
    assert!(actual[2].is_empty());
}

#[tokio::test]
async fn taildrop_drop_during_send_joins_request_worker_without_file_done() {
    let (addr, state, shutdown, server) = spawn_owned_taildrop_server().await;
    let client = SingBoxApiClient::connect(Endpoint::new("127.0.0.1", addr.port()), SECRET)
        .await
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), async {
        let session = client
            .start_taildrop_send(
                "ts-node",
                "peer",
                vec![TaildropOutgoingFile {
                    name: "same.bin".into(),
                    size: 65537,
                }],
            )
            .await
            .unwrap();
        let (input, mut output) = session.into_parts();
        input.send_chunk(vec![9; 17]).await.unwrap();
        assert_eq!(
            output.next_update().await.unwrap(),
            Some(TaildropSendUpdate::ReceivedBytes(17))
        );
        drop(input);
        drop(output);
    })
    .await;
    drop(client);
    finish_owned_taildrop_server(shutdown, server, &state).await;
    result.expect("dropping an active duplex session must join its owned worker");
    let seen = state.taildrop_send_messages.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(matches!(
        seen[0].message,
        Some(daemon::taildrop_send_client_message::Message::Start(_))
    ));
    assert!(
        matches!(&seen[1].message, Some(daemon::taildrop_send_client_message::Message::Chunk(chunk)) if chunk.data == vec![9;17])
    );
    assert!(!seen.iter().any(|frame| matches!(
        frame.message,
        Some(daemon::taildrop_send_client_message::Message::FileDone(_))
    )));
}

struct TestEpochLease {
    closed: tokio::sync::watch::Receiver<bool>,
    retained: Arc<AtomicU64>,
}
impl Drop for TestEpochLease {
    fn drop(&mut self) {
        self.retained.fetch_sub(1, Ordering::SeqCst);
    }
}
impl polaris_singbox_grpc::ApiClientLifetime for TestEpochLease {
    fn cancelled(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        let mut closed = self.closed.clone();
        Box::pin(async move {
            while !*closed.borrow() {
                if closed.changed().await.is_err() {
                    return;
                }
            }
        })
    }
}
fn epoch_lease() -> (
    TestEpochLease,
    tokio::sync::watch::Sender<bool>,
    Arc<AtomicU64>,
) {
    let (close, closed) = tokio::sync::watch::channel(false);
    let retained = Arc::new(AtomicU64::new(1));
    (
        TestEpochLease {
            closed,
            retained: retained.clone(),
        },
        close,
        retained,
    )
}

#[tokio::test]
async fn epoch_cancels_real_download_stall_and_escaped_stream_retains_lease_until_unwound() {
    let (addr, state, shutdown, server) = spawn_owned_taildrop_server().await;
    *state.taildrop_download_body.lock().unwrap() = b"unchanged-file".to_vec();
    *state.taildrop_download_gate.lock().unwrap() = Some(Arc::new(tokio::sync::Semaphore::new(0)));
    let (lease, close, retained) = epoch_lease();
    let client =
        SingBoxApiClient::connect_captured(Endpoint::new("127.0.0.1", addr.port()), SECRET)
            .await
            .unwrap()
            .retain_lifetime(lease);
    let mut stream = client
        .download_taildrop_file("ts-node", "file")
        .await
        .unwrap();
    assert!(stream.message().await.unwrap().unwrap().data.is_empty());
    drop(client);
    assert_eq!(retained.load(Ordering::SeqCst), 1);
    {
        let stalled = stream.message();
        tokio::pin!(stalled);
        assert!(futures_util::poll!(&mut stalled).is_pending());
        close.send(true).unwrap();
        assert!(
            matches!(stalled.await, Err(ClientError::Status(s)) if s.code() == tonic::Code::Cancelled)
        );
    }
    drop(stream);
    assert_eq!(retained.load(Ordering::SeqCst), 0);
    finish_owned_taildrop_server(shutdown, server, &state).await;
}

#[tokio::test]
async fn epoch_cancels_real_taildrop_opening_and_joins_original_handler() {
    let (addr, state, shutdown, server) = spawn_owned_taildrop_server().await;
    *state.taildrop_opening_gate.lock().unwrap() = Some(Arc::new(tokio::sync::Semaphore::new(0)));
    let (lease, close, retained) = epoch_lease();
    let client =
        SingBoxApiClient::connect_captured(Endpoint::new("127.0.0.1", addr.port()), SECRET)
            .await
            .unwrap()
            .retain_lifetime(lease);
    let work =
        tokio::spawn(async move { client.start_taildrop_send("ts-node", "peer", vec![]).await });
    state.taildrop_opening_entered.notified().await;
    close.send(true).unwrap();
    assert!(
        matches!(work.await.unwrap(), Err(ClientError::Status(s)) if s.code() == tonic::Code::Cancelled)
    );
    state.taildrop_opening_canceled.notified().await;
    assert_eq!(retained.load(Ordering::SeqCst), 0);
    finish_owned_taildrop_server(shutdown, server, &state).await;
}

#[tokio::test]
async fn epoch_cancels_both_halves_after_taildrop_session_escapes_client() {
    let (addr, state, shutdown, server) = spawn_owned_taildrop_server().await;
    let (lease, close, retained) = epoch_lease();
    let client =
        SingBoxApiClient::connect_captured(Endpoint::new("127.0.0.1", addr.port()), SECRET)
            .await
            .unwrap()
            .retain_lifetime(lease);
    let (input, mut output) = client
        .start_taildrop_send("ts-node", "peer", vec![])
        .await
        .unwrap()
        .into_parts();
    drop(client);
    assert_eq!(retained.load(Ordering::SeqCst), 1);
    close.send(true).unwrap();
    assert!(
        matches!(input.send_chunk(vec![1]).await, Err(ClientError::Status(s)) if s.code() == tonic::Code::Cancelled)
    );
    assert!(
        matches!(output.next_update().await, Err(ClientError::Status(s)) if s.code() == tonic::Code::Cancelled)
    );
    drop(input);
    assert_eq!(retained.load(Ordering::SeqCst), 1);
    drop(output);
    assert_eq!(retained.load(Ordering::SeqCst), 0);
    finish_owned_taildrop_server(shutdown, server, &state).await;
}
