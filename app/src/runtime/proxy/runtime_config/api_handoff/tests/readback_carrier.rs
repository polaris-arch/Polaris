//! Exercise the production captured channel and readback opening, not a pending
//! stand-in. This peer speaks the existing protobuf/tonic loopback protocol.
use super::*;
use crate::commands::speedtest::StreamWitness;
use futures::StreamExt;
use polaris_singbox_grpc::tonic::{self, codegen::http, Request, Response, Status};
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

struct PeerState {
    old_bearers: AtomicUsize,
    opening: Notify,
    opening_gate: tokio::sync::Semaphore,
    stream_dropped: Notify,
    sockets: Mutex<Vec<std::net::TcpStream>>,
}
impl Default for PeerState {
    fn default() -> Self {
        Self {
            old_bearers: AtomicUsize::new(0),
            opening: Notify::new(),
            opening_gate: tokio::sync::Semaphore::new(0),
            stream_dropped: Notify::new(),
            sockets: Mutex::new(Vec::new()),
        }
    }
}

struct StreamExit(Arc<PeerState>);
impl Drop for StreamExit {
    fn drop(&mut self) {
        self.0.stream_dropped.notify_one();
    }
}

#[derive(Clone)]
struct EventService(Arc<PeerState>);
impl tonic::server::ServerStreamingService<daemon::SubscribeConnectionsRequest> for EventService {
    type Response = daemon::ConnectionEvents;
    type ResponseStream =
        std::pin::Pin<Box<dyn futures::Stream<Item = Result<Self::Response, Status>> + Send>>;
    type Future = tonic::codegen::BoxFuture<Response<Self::ResponseStream>, Status>;
    fn call(&mut self, _: Request<daemon::SubscribeConnectionsRequest>) -> Self::Future {
        let state = self.0.clone();
        Box::pin(async move {
            state.opening.notify_one();
            let permit = state
                .opening_gate
                .acquire()
                .await
                .map_err(|_| Status::cancelled("peer stopped"))?;
            permit.forget();
            let (send, receive) = tokio::sync::mpsc::channel(1);
            send.send(Ok(daemon::ConnectionEvents::default()))
                .await
                .unwrap();
            // Retain the producer so the next real HTTP/2 body read waits for
            // cancellation, rather than returning a synthetic pending future.
            let exit = StreamExit(state);
            let stream = futures::stream::unfold(
                (send, receive, exit),
                |(send, mut receive, exit)| async move {
                    receive
                        .recv()
                        .await
                        .map(|frame| (frame, (send, receive, exit)))
                },
            );
            Ok(Response::new(Box::pin(stream) as Self::ResponseStream))
        })
    }
}

struct GroupService;
impl tonic::server::ServerStreamingService<()> for GroupService {
    type Response = daemon::Groups;
    type ResponseStream =
        std::pin::Pin<Box<dyn futures::Stream<Item = Result<Self::Response, Status>> + Send>>;
    type Future = tonic::codegen::BoxFuture<Response<Self::ResponseStream>, Status>;
    fn call(&mut self, _: Request<()>) -> Self::Future {
        let frame = daemon::Groups {
            group: vec![daemon::Group {
                tag: "proxy-selector".into(),
                selected: "emitted-node".into(),
                items: vec![daemon::GroupItem {
                    tag: "emitted-node".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
        };
        let stream = futures::stream::iter([Ok(frame)]).chain(futures::stream::pending());
        Box::pin(async move { Ok(Response::new(Box::pin(stream) as Self::ResponseStream)) })
    }
}

#[derive(Clone)]
struct Peer {
    runtime: daemon::runtime_config_service_server::RuntimeConfigServiceServer<ReadyApiFixture>,
    state: Arc<PeerState>,
}
impl tonic::codegen::Service<http::Request<tonic::body::Body>> for Peer {
    type Response = http::Response<tonic::body::Body>;
    type Error = std::convert::Infallible;
    type Future = tonic::codegen::BoxFuture<Self::Response, Self::Error>;
    fn poll_ready(
        &mut self,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        std::task::Poll::Ready(Ok(()))
    }
    fn call(&mut self, request: http::Request<tonic::body::Body>) -> Self::Future {
        if request
            .headers()
            .get("authorization")
            .is_some_and(|h| h == "Bearer old")
        {
            self.state.old_bearers.fetch_add(1, Ordering::SeqCst);
        }
        if request
            .uri()
            .path()
            .starts_with("/daemon.RuntimeConfigService/")
        {
            return self.runtime.call(request);
        }
        match request.uri().path() {
            "/daemon.StartedService/SubscribeConnections" => {
                let state = self.state.clone();
                Box::pin(async move {
                    let mut grpc = tonic::server::Grpc::new(tonic_prost::ProstCodec::default());
                    Ok(grpc.server_streaming(EventService(state), request).await)
                })
            }
            "/daemon.StartedService/SubscribeGroups" => Box::pin(async move {
                let mut grpc = tonic::server::Grpc::new(tonic_prost::ProstCodec::default());
                Ok(grpc.server_streaming(GroupService, request).await)
            }),
            _ => Box::pin(async { Ok(Status::unimplemented("unused").into_http()) }),
        }
    }
}

struct RunningPeer {
    port: u16,
    state: Arc<PeerState>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<Result<(), tonic::transport::Error>>>,
}
impl RunningPeer {
    async fn start(port: u16) -> Self {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "owned loopback peer bind failed pid={} requested_port={port}: {error}",
                    std::process::id()
                )
            });
        let port = listener.local_addr().unwrap().port();
        eprintln!(
            "READBACK_PEER phase=bound pid={} port={port}",
            std::process::id()
        );
        let state = Arc::new(PeerState::default());
        let incoming_state = state.clone();
        let incoming = futures::stream::unfold(listener, move |listener| {
            let state = incoming_state.clone();
            async move {
                let next = listener.accept().await.and_then(|(stream, _)| {
                    let raw = stream.into_std()?;
                    state.sockets.lock().unwrap().push(raw.try_clone()?);
                    tokio::net::TcpStream::from_std(raw)
                });
                Some((next, listener))
            }
        });
        let service = Peer {
            runtime: daemon::runtime_config_service_server::RuntimeConfigServiceServer::new(
                ReadyApiFixture {
                    caps: Arc::new(super::super::super::tests::paired_capabilities().into()),
                },
            ),
            state: state.clone(),
        };
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            tonic::transport::Server::builder()
                .serve_with_incoming_shutdown(service, incoming, async {
                    let _ = stopped.await;
                })
                .await
        });
        Self {
            port,
            state,
            stop: Some(stop),
            task: Some(task),
        }
    }
    fn cut_connections(&self) {
        for socket in self.state.sockets.lock().unwrap().iter() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
    fn shutdown(&mut self) {
        self.state.opening_gate.close();
        self.cut_connections();
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
    async fn join(mut self) {
        self.shutdown();
        let mut task = self.task.take().unwrap();
        match tokio::time::timeout(Duration::from_secs(5), &mut task).await {
            Ok(result) => result.unwrap().unwrap(),
            Err(_) => {
                task.abort();
                let _ = task.await;
                panic!("owned loopback peer did not join");
            }
        }
        eprintln!(
            "READBACK_PEER phase=joined pid={} port={} accepted_sockets={}",
            std::process::id(),
            self.port,
            self.state.sockets.lock().unwrap().len()
        );
    }
}
impl Drop for RunningPeer {
    fn drop(&mut self) {
        self.shutdown();
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

async fn bound_runtime(
    peer: &RunningPeer,
    install_close_callback: bool,
) -> (
    Arc<ProxyRuntime>,
    Arc<ApiRelayEpoch>,
    crate::test_support::TestDir,
) {
    let (rt, _, directory) =
        ProxyRuntime::ready_api_commit_fixture_for_test(peer.port, "old".into());
    let saved = rt.config.current().unwrap();
    let typed: UserConfig = serde_json::from_value(saved.clone()).unwrap();
    let deps = rt.generate_deps(peer.port, 0, 0, None, &[], &saved);
    let generated =
        polaris_config_engine::builder::generate_sing_box_config(&typed, &BTreeMap::new(), &deps)
            .unwrap();
    let caps = super::super::super::tests::paired_capabilities();
    rt.capture_runtime_config_baseline(
        rt.core_generation(),
        deps,
        generated,
        typed,
        observe_runtime_pairing(&caps).unwrap(),
    );
    let control = Arc::new(
        SingBoxApiClient::connect_captured(Endpoint::new("127.0.0.1", peer.port), "old")
            .await
            .unwrap(),
    );
    control.get_runtime_capabilities().await.unwrap();
    assert!(control.captured_transport_live());
    if install_close_callback {
        rt.bind_runtime_api_control(rt.core_generation(), control);
    } else {
        // Model the interval after physical EOF and before the owner's epoch
        // invalidation callback has run. Capture itself still observes EOF.
        rt.runtime_config_baseline
            .write()
            .unwrap()
            .as_mut()
            .unwrap()
            .control = Some(control);
    }
    let epoch = rt
        .runtime_config_baseline
        .read()
        .unwrap()
        .as_ref()
        .unwrap()
        .api_epoch
        .clone();
    (rt, epoch, directory)
}

#[tokio::test]
async fn startup_does_not_publish_running_after_authenticated_carrier_closes() {
    let peer = RunningPeer::start(0).await;
    let (rt, epoch, _directory) = bound_runtime(&peer, true).await;
    let new_status = rt.status();
    assert!(new_status.running);
    *rt.status.write().unwrap() = Default::default();

    let mut wrong_port = new_status.clone();
    wrong_port.clash_api_port = 0;
    assert_eq!(
        rt.publish_startup_running(&wrong_port, || || panic!(
            "published with a mismatched port"
        )),
        Err("endpoint port mismatch")
    );
    assert!(!rt.status().running);
    let mut snapshots_published = false;
    rt.publish_startup_running(&new_status, || || snapshots_published = true)
        .unwrap();
    assert!(rt.status().running && snapshots_published);
    *rt.status.write().unwrap() = Default::default();
    peer.join().await;
    tokio::time::timeout(Duration::from_secs(5), epoch.cancelled())
        .await
        .unwrap();

    let result =
        rt.publish_startup_running(&new_status, || || panic!("published with a closed carrier"));
    assert!(!rt.status().running, "the authenticated carrier has closed");
    assert_eq!(result, Err("captured transport closed"));
    let error = rt
        .current_management_client(new_status.clash_api_port)
        .await
        .err()
        .expect("ordinary callers must fail closed too");
    let polaris_singbox_grpc::ClientError::Status(status) = error else {
        panic!("expected a local admission error: {error}");
    };
    assert_eq!(status.code(), tonic::Code::FailedPrecondition);
    assert_eq!(
        status.message(),
        "management endpoint/epoch changed: captured transport closed"
    );
}

#[tokio::test]
async fn startup_does_not_publish_running_after_epoch_invalidates_during_preparation() {
    let peer = RunningPeer::start(0).await;
    let (rt, epoch, _directory) = bound_runtime(&peer, true).await;
    let new_status = rt.status();
    *rt.status.write().unwrap() = Default::default();

    rt.restart_deferred.store(true, Ordering::SeqCst);
    let mut snapshots_published = false;
    let result = rt.publish_startup_running(&new_status, || {
        epoch.invalidate();
        || {
            snapshots_published = true;
            rt.restart_deferred.store(false, Ordering::SeqCst);
        }
    });
    assert!(
        !rt.status().running,
        "the bound epoch closed during publication preparation"
    );
    assert_eq!(result, Err("epoch closed"));
    assert!(!snapshots_published);
    assert!(rt.restart_deferred.load(Ordering::SeqCst));
    peer.join().await;
}

#[tokio::test]
async fn readback_joins_real_captured_opening_and_stream_without_a_cached_borrow_cycle() {
    for opening in [true, false] {
        let peer = RunningPeer::start(0).await;
        let (rt, epoch, _directory) = bound_runtime(&peer, true).await;
        let verified = rt
            .runtime_config_baseline
            .write()
            .unwrap()
            .as_mut()
            .unwrap()
            .control
            .take();
        assert!(
            rt.readback_binding(None).is_none(),
            "missing verified control has no tuple fallback"
        );
        rt.runtime_config_baseline
            .write()
            .unwrap()
            .as_mut()
            .unwrap()
            .control = verified;
        let idle_binding = rt.readback_binding(None).unwrap();
        assert_eq!(epoch.state.lock().unwrap().1, 0);
        assert_eq!(
            peer.state.sockets.lock().unwrap().len(),
            1,
            "bootstrap RPC verified one physical carrier"
        );
        if !opening {
            peer.state.opening_gate.add_permits(1);
        }
        let binding = rt.readback_binding(None).unwrap();
        let body_polled = Arc::new(Notify::new());
        let body_seen = body_polled.clone();
        let witness = StreamWitness::spawn_in_api_epoch(
            async move {
                let frames = binding.open_events(0).await?;
                Ok::<_, polaris_singbox_grpc::ClientError>(Box::pin(frames.filter_map(move |_| {
                    body_seen.notify_one();
                    std::future::ready(None)
                })))
            },
            Some(epoch.clone()),
        );
        tokio::time::timeout(Duration::from_secs(5), peer.state.opening.notified())
            .await
            .unwrap();
        assert_eq!(
            peer.state.sockets.lock().unwrap().len(),
            1,
            "readback must reuse that verified carrier, not trust a second first dial"
        );
        assert_eq!(
            epoch.state.lock().unwrap().1,
            1,
            "actual opening retains its client borrower"
        );
        if !opening {
            // The opening completed and the actual response body was polled.
            tokio::time::timeout(Duration::from_secs(5), body_polled.notified())
                .await
                .unwrap();
        }
        tokio::time::timeout(Duration::from_secs(5), epoch.seal_and_join())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(epoch.state.lock().unwrap().1, 0);
        assert!(
            epoch.tasks.lock().unwrap().is_empty(),
            "actual witness JoinHandle must have completed"
        );
        assert!(idle_binding.open_events(0).await.is_err());
        if !opening {
            tokio::time::timeout(Duration::from_secs(5), peer.state.stream_dropped.notified())
                .await
                .unwrap();
        }
        drop(witness);
        rt.clear_runtime_config_baseline();
        peer.join().await;
    }
}

#[tokio::test]
async fn delayed_readback_cannot_send_old_bearer_to_a_reoccupied_port_even_before_epoch_invalidation(
) {
    // Create the fixture only after exec: a parallel worker's pre-exec child
    // must not retain this listener while the fixture requires native rebind.
    // The historical bind failure had no holder PID evidence; this does not
    // claim which process or TCP state held that particular port.
    if crate::test_support::ran_in_isolated_worker(
        module_path!(),
        "delayed_readback_cannot_send_old_bearer_to_a_reoccupied_port_even_before_epoch_invalidation",
    ) {
        return;
    }
    let peer = RunningPeer::start(0).await;
    let port = peer.port;
    let (rt, epoch, _directory) = bound_runtime(&peer, false).await;
    let binding = rt.readback_binding(None).unwrap();
    let control = binding.control.as_ref().unwrap().clone();
    let (release, delayed) = tokio::sync::oneshot::channel();
    let (entered, polled) = tokio::sync::oneshot::channel();
    let (result, received) = tokio::sync::oneshot::channel();
    let task = epoch
        .spawn_owned(async move {
            entered.send(()).unwrap();
            delayed.await.unwrap();
            let answer = binding.open_events(0).await;
            result.send(answer.is_err()).unwrap();
        })
        .unwrap();
    polled.await.unwrap();
    peer.join().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while control.captured_transport_live() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        !epoch.is_closed(),
        "owner callback deliberately delayed, not a sealed-epoch-only test"
    );
    assert!(
        rt.readback_binding(None).is_none(),
        "dead original control must refuse new admission"
    );
    eprintln!(
        "READBACK_PEER phase=carrier-closed-before-rebind pid={} port={port} epoch_closed={}",
        std::process::id(),
        epoch.is_closed()
    );
    let replacement = RunningPeer::start(port).await;
    release.send(()).unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(5), received)
        .await
        .unwrap()
        .unwrap());
    task.join().await.unwrap();
    epoch.seal_and_join().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(replacement.state.old_bearers.load(Ordering::SeqCst), 0);
    assert!(
        replacement.state.sockets.lock().unwrap().is_empty(),
        "no replacement TCP connection, not merely a rejected RPC"
    );
    rt.clear_runtime_config_baseline();
    replacement.join().await;
}

/// A connected App whose control connection was reclaimed while it was suspended.
async fn suspended_runtime() -> (
    RunningPeer,
    Arc<ProxyRuntime>,
    ObservedRuntimeApi<&'static str>,
    crate::test_support::TestDir,
) {
    let peer = RunningPeer::start(0).await;
    let (rt, epoch, directory) = bound_runtime(&peer, true).await;
    let active = super::super::super::tests::paired_capabilities()
        .active
        .unwrap();
    let observed = ObservedRuntimeApi {
        session: "original",
        port: peer.port,
        incarnation: active.incarnation.clone(),
    };
    rt.runtime_config_baseline
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .observed_active = Some(active);
    assert_eq!(rt.disconnected_runtime_api(), None);
    peer.cut_connections();
    tokio::time::timeout(Duration::from_secs(5), epoch.cancelled())
        .await
        .unwrap();
    assert!(rt.managed_api_call(peer.port).is_err());
    assert_eq!(rt.disconnected_runtime_api(), Some(rt.core_generation()));
    (peer, rt, observed, directory)
}

fn api_epoch(rt: &ProxyRuntime) -> Arc<ApiRelayEpoch> {
    let baseline = rt.runtime_config_baseline.read().unwrap();
    baseline.as_ref().unwrap().api_epoch.clone()
}

#[tokio::test]
async fn closed_control_channel_recovers_for_the_same_session() {
    let (peer, rt, observed, _directory) = suspended_runtime().await;
    let generation = rt.core_generation();
    let core = rt.ready_main.read().unwrap().clone().unwrap();
    {
        let mut baseline = rt.runtime_config_baseline.write().unwrap();
        let b = baseline.as_mut().unwrap();
        b.api_saved_projection = Some(ApiSavedProjection {
            owner: Arc::downgrade(&core),
            original: core.saved_digest.clone(),
            current: core.saved_digest.clone(),
            active: b.observed_active.clone().unwrap(),
            epoch: b.api_epoch.clone(),
            endpoint: b.management.clone().unwrap(),
            targets: core.targets.clone(),
        });
    }
    rt.reconnect_runtime_api(generation, "original", async { Some(observed) })
        .await
        .expect("the attested session reconnects");

    assert_eq!(rt.core_generation(), generation);
    assert!(Arc::ptr_eq(
        &core,
        rt.ready_main.read().unwrap().as_ref().unwrap()
    ));
    assert_eq!(rt.disconnected_runtime_api(), None);
    assert!(rt
        .api_view_for_ready_ticket(&core, &core.saved_digest)
        .is_some());
    rt.runtime_management_client(generation).await.unwrap();
    let client = rt.current_management_client(peer.port).await.unwrap();
    client.get_runtime_capabilities().await.unwrap();
    // The node display reads this stream; it must return without a later call.
    tokio::time::timeout(Duration::from_secs(5), async {
        while rt.native_actual_server_id().as_deref() != Some("taildrop-node") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the group relay is attached again");
    drop(client);
    rt.clear_runtime_config_baseline();
    peer.join().await;
}

#[tokio::test]
async fn closed_control_channel_never_dials_an_unattested_session() {
    let (peer, rt, original, _directory) = suspended_runtime().await;
    let generation = rt.core_generation();
    let epoch = api_epoch(&rt);
    let dials = peer.state.sockets.lock().unwrap().len();
    let bearers = peer.state.old_bearers.load(Ordering::SeqCst);
    let (port, incarnation) = (original.port, original.incarnation);
    for (session, port, incarnation) in [
        ("successor", port, incarnation.clone()),
        ("original", port, "other-core".into()),
        ("original", port.wrapping_add(1), incarnation),
    ] {
        let observed = ObservedRuntimeApi {
            session,
            port,
            incarnation,
        };
        assert!(rt
            .reconnect_runtime_api(generation, "original", async { Some(observed) })
            .await
            .is_none());
    }
    assert!(rt
        .reconnect_runtime_api(generation, "original", async { None })
        .await
        .is_none());
    assert!(Arc::ptr_eq(&epoch, &api_epoch(&rt)) && epoch.is_closed());
    assert_eq!(peer.state.sockets.lock().unwrap().len(), dials);
    assert_eq!(peer.state.old_bearers.load(Ordering::SeqCst), bearers);
    rt.clear_runtime_config_baseline();
    peer.join().await;
}

#[tokio::test]
async fn closed_control_channel_yields_to_stop_and_api_handoff() {
    for winner in ["stop", "successor", "handoff", "unconfirmed handoff"] {
        let (peer, rt, observed, _directory) = suspended_runtime().await;
        let generation = rt.core_generation();
        let closed = api_epoch(&rt);
        let serial = rt.switch_serial.lock().await;
        let bearers = peer.state.old_bearers.load(Ordering::SeqCst);
        let reconnect = tokio::spawn({
            let rt = rt.clone();
            async move {
                rt.reconnect_runtime_api(generation, "original", async { Some(observed) })
                    .await
            }
        });
        // The new channel is proven, but an apply still owns the publication.
        tokio::time::timeout(Duration::from_secs(5), async {
            while peer.state.old_bearers.load(Ordering::SeqCst) == bearers {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let mut expected = closed.clone();
        match winner {
            "stop" => rt.gate.begin(),
            "successor" => {
                rt.gate.bump_generation();
            }
            "handoff" => {
                expected = Arc::default();
                rt.runtime_config_baseline
                    .write()
                    .unwrap()
                    .as_mut()
                    .unwrap()
                    .api_epoch = expected.clone();
            }
            _ => {
                let saved = rt.config.current().unwrap();
                let mut pending = super::super::super::tests::ts_pending_raw_fixture(&rt, saved);
                let baseline = rt.runtime_config_baseline.read().unwrap().clone().unwrap();
                pending.api_handoff = Some(Arc::new(ApiChannelHandoff::new(
                    baseline.control.unwrap(),
                    baseline.management.unwrap(),
                    closed.clone(),
                    None,
                )));
                rt.runtime_config_apply.lock().unwrap().pending = Some(pending);
            }
        }
        drop(serial);
        assert!(reconnect.await.unwrap().is_none(), "{winner}");
        assert!(Arc::ptr_eq(&expected, &api_epoch(&rt)), "{winner}");
        rt.clear_runtime_config_baseline();
        peer.join().await;
    }
}
