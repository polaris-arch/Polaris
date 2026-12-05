use super::super::*;
use polaris_helper_proto::{Platform, Request};
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::thread;

/// 起一个单次 accept 的本地 UnixListener，读完整请求帧、回预置响应。
fn spawn_echo_server(
    path: PathBuf,
    response: &'static [u8],
    delay: Duration,
) -> thread::JoinHandle<Vec<u8>> {
    let listener = UnixListener::bind(&path).unwrap();
    thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        // 读到 client shutdown(Write)，确认完整请求后再回响应。
        let mut got = Vec::new();
        conn.read_to_end(&mut got).unwrap();
        // 慢响应用例里 client 可能已因超时先关连接（EPIPE）。
        thread::sleep(delay);
        let _ = conn.write_all(response);
        got
    })
}

#[test]
fn unix_connector_roundtrip_ping() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("helper.sock");
    let server = spawn_echo_server(sock.clone(), b"OK pong uid=0 v9\n", Duration::ZERO);
    // 用 UnixConnector 建 HelperClient，发 ping，验证真连接 + 编帧 + 读响应往返。
    let connector = UnixConnector::new(sock);
    let client = crate::client::HelperClient::new(Box::new(connector), Platform::Mac, "TOK");
    let resp = client.send(&Request::Ping).unwrap();
    assert!(matches!(
        resp,
        polaris_helper_proto::Response::Ok(polaris_helper_proto::response::ResponseKind::Pong(_))
    ));
    // 服务端收到的请求帧 = mac wire "TOK\nping\n"（验证 shutdown 半关闭让服务端读到完整帧 + EOF）。
    let got = server.join().unwrap();
    assert_eq!(got, b"TOK\nping\n");
}

#[test]
fn unix_connector_connect_refused_when_no_socket() {
    // socket 路径不存在 → connect 失败（helper 未装/未跑，对齐 Polaris sock.on('error')）。
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("nonexistent.sock");
    let connector = UnixConnector::new(missing);
    // Box<dyn ConnectionStream> 无 Debug，不能 unwrap_err；用 match 取错误。
    match connector.connect() {
        Err(ClientError::Connect(_)) => {}
        Ok(_) => panic!("expected connect refused"),
        Err(other) => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn unix_connector_exposes_socket_path() {
    let connector = UnixConnector::new("/run/polaris/helper.sock");
    assert_eq!(
        connector.socket_path(),
        Path::new("/run/polaris/helper.sock")
    );
}

#[test]
fn caller_budget_overrides_connector_default_read_timeout() {
    // 复审 High（connector.rs:83）：调用方单请求超时此前在 Unix 生产腿被连接器默认读超时硬顶，
    // install-core(30s) / linux-resolved(45s) / start(15s) 三个预算全部不可达 —— helper 把动作
    // 做完了，app 却已按失败分叉。这里把连接器默认压到 80ms、服务端 400ms 才回，
    // 以 3s 的调用方预算复现同一形态：修复前在 80ms 判失败，修复后应成功。
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("slow.sock");
    let server = spawn_echo_server(
        sock.clone(),
        b"OK pong uid=0 v9\n",
        Duration::from_millis(400),
    );
    let connector = UnixConnector::with_timeout(sock, Duration::from_millis(80));
    let client = crate::client::HelperClient::new(Box::new(connector), Platform::Mac, "TOK");
    let resp = client
        .send_with_timeout(&Request::Ping, Duration::from_secs(3))
        .expect("调用方 3s 预算应盖过连接器 80ms 默认读超时");
    assert!(matches!(
        resp,
        polaris_helper_proto::Response::Ok(polaris_helper_proto::response::ResponseKind::Pong(_))
    ));
    server.join().unwrap();
}

#[test]
fn caller_budget_is_the_real_bound_when_helper_is_slow() {
    // 反向：预算**小于**服务端耗时时，必须在预算处判 Timeout —— 既不是等到连接器默认值（30s），
    // 也不是被吞成普通 IO 错误。与上一条合起来钉住「调用方预算是唯一的界」。
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("stalled.sock");
    let server = spawn_echo_server(
        sock.clone(),
        b"OK pong uid=0 v9\n",
        Duration::from_millis(800),
    );
    let connector = UnixConnector::with_timeout(sock, Duration::from_secs(30));
    let client = crate::client::HelperClient::new(Box::new(connector), Platform::Mac, "TOK");
    let started = Instant::now();
    let err = client
        .send_with_timeout(&Request::Ping, Duration::from_millis(120))
        .unwrap_err();
    let elapsed = started.elapsed();
    assert!(
        matches!(err, ClientError::Timeout),
        "期望 Timeout，实际 {err:?}"
    );
    assert!(
        elapsed < Duration::from_millis(600),
        "调用方 120ms 预算未生效，实耗 {elapsed:?}"
    );
    server.join().unwrap();
}

#[test]
fn buffered_response_survives_peer_close_after_write_shutdown() {
    for shutdown_before_reply in [true, false] {
        let (stream, mut peer) = std::os::unix::net::UnixStream::pair().unwrap();
        if shutdown_before_reply {
            stream.shutdown(std::net::Shutdown::Write).unwrap();
        }
        peer.write_all(b"OK pong uid=0 v9\n").unwrap();
        drop(peer);
        let mut conn = UnixConnStream {
            stream,
            read_timeout: Duration::from_secs(1),
        };
        conn.shutdown().unwrap();
        // A closed peer must not hide the response behind a socket option or
        // half-close error, whichever side completed shutdown first.
        conn.set_read_timeout(Duration::from_millis(200)).unwrap();
        let mut response = Vec::new();
        assert_eq!(
            conn.read_until_timeout(&mut response).unwrap(),
            b"OK pong uid=0 v9\n".len()
        );
        assert_eq!(response, b"OK pong uid=0 v9\n");
    }
}

#[test]
fn closed_peer_without_a_response_reports_eof_not_a_socket_option_error() {
    let (stream, peer) = std::os::unix::net::UnixStream::pair().unwrap();
    stream.shutdown(std::net::Shutdown::Write).unwrap();
    drop(peer);
    let mut conn = UnixConnStream {
        stream,
        read_timeout: Duration::from_secs(1),
    };
    conn.shutdown().unwrap();
    conn.set_read_timeout(Duration::from_millis(200)).unwrap();
    assert_eq!(conn.read_until_timeout(&mut Vec::new()).unwrap(), 0);
}

#[test]
fn zero_read_budget_is_rejected_without_replacing_the_current_budget() {
    let (stream, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut conn = UnixConnStream {
        stream,
        read_timeout: Duration::from_secs(1),
    };
    let error = conn.set_read_timeout(Duration::ZERO).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(conn.read_timeout, Duration::from_secs(1));
}

/// 专属入口存在就走专属；不存在或已失效（无人监听）就回退公共入口。
#[test]
fn per_user_connector_prefers_the_private_endpoint() {
    use polaris_helper_proto::response::ResponseKind;
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("helper.sock");
    let private = polaris_helper_proto::user_endpoint::path(
        &shared,
        &polaris_helper_proto::core_protocol::CallerIdentity::Unix(nix::unistd::getuid().as_raw()),
    );
    // Each server answers with its own protocol number, so the reply names the endpoint used.
    let served_by = |path: &Path, version: &'static [u8]| {
        let _ = std::fs::remove_file(path);
        let server = spawn_echo_server(path.to_path_buf(), version, Duration::ZERO);
        let reply = crate::client::HelperClient::new(
            Box::new(UnixConnector::for_user(&shared)),
            Platform::Linux,
            "",
        )
        .send(&Request::Ping)
        .unwrap();
        server.join().unwrap();
        match reply {
            polaris_helper_proto::Response::Ok(ResponseKind::Pong(pong)) => pong.proto_version,
            other => panic!("{other:?}"),
        }
    };

    assert!(UnixConnector::for_user(&shared).shared_endpoint());
    assert_eq!(served_by(&shared, b"OK pong uid=0 v1\n"), 1);

    std::fs::create_dir_all(private.parent().unwrap()).unwrap();
    // Only the private endpoint listens; the shared socket file is stale.
    assert_eq!(served_by(&private, b"OK pong uid=0 v2\n"), 2);
    assert!(!UnixConnector::for_user(&shared).shared_endpoint());
    assert!(!UnixConnector::new(&shared).shared_endpoint());

    // Now the private socket is the stale one: fall back to the shared endpoint.
    assert_eq!(served_by(&shared, b"OK pong uid=0 v3\n"), 3);
}
