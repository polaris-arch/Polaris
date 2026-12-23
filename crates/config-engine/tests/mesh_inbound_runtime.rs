//! 用户态 WG/MASQUE endpoint 的真实入站门。MASQUE 外层 H3 使用 IPv4 回环，
//! 内层分别验证 IPv4 和 IPv6；探针与服务只绑定回环，不创建 TUN/System 接口。
//! 本机 POLARIS_NO_KERNEL_RUN=1 跳过；打包 CI 用随包核执行。

mod support;

#[path = "mesh_inbound_runtime/diagnostics.rs"]
mod diagnostics;

#[path = "mesh_inbound_runtime/failure.rs"]
mod failure;

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use polaris_config_engine::builder::generate_sing_box_config;
use polaris_config_engine::user_config::app_config::UserConfig;
use serde_json::{json, Value};
use support::core_locator::command_for_core;
use support::kernel_gate::{check, core_or_skip, full_config_deps, SnapshotCase};
use support::kernel_run::{kernel_run_or_skip, with_run};
use tempfile::TempDir;

const A_IP: &str = "10.77.0.1";
const B_IP: &str = "10.77.0.2";
const A_IP6: &str = "fd77::1";
const B_IP6: &str = "fd77::2";
const A_PRIVATE: &str = "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=";
const A_PUBLIC: &str = "B6N8vBQgk8i3VdwbEOhstCY3StFqqFPtC9/AsrhtHHw=";
const B_PRIVATE: &str = "ISIjJCUmJygpKissLS4vMDEyMzQ1Njc4OTo7PD0+P0A=";
const B_PUBLIC: &str = "WGmv9FBUlzLLqu1eXfmzCm2jHLDldCutWtShp2jxpns=";
const DNS_NAME: &str = "warm.mesh.polaris.invalid";

// All socket allocation in this test binary shares the startup handoff lock.
// Hold it only for allocation/connect setup or release -> child startup, never
// for probe I/O, peer handshakes, or server_assigned. Other processes remain outside
// this coordination: the core accepts port numbers, not inherited sockets.
static PORT_HANDOFF: Mutex<()> = Mutex::new(());

fn lock_port_handoff(lock: &Mutex<()>) -> std::sync::MutexGuard<'_, ()> {
    lock.lock()
        .expect("port handoff panicked while holding the allocation lock")
}
fn port_handoff() -> std::sync::MutexGuard<'static, ()> {
    lock_port_handoff(&PORT_HANDOFF)
}
fn bind_tcp(address: impl std::net::ToSocketAddrs) -> std::io::Result<TcpListener> {
    let _guard = port_handoff();
    TcpListener::bind(address)
}
fn bind_udp(address: impl std::net::ToSocketAddrs) -> std::io::Result<UdpSocket> {
    let _guard = port_handoff();
    UdpSocket::bind(address)
}
fn connect_tcp(address: SocketAddr) -> std::io::Result<TcpStream> {
    connect_tcp_timeout(&address, Duration::from_millis(600))
}
fn connect_tcp_timeout(address: &SocketAddr, timeout: Duration) -> std::io::Result<TcpStream> {
    let _guard = port_handoff();
    TcpStream::connect_timeout(address, timeout)
}
fn handoff_with<T>(lock: &Mutex<()>, reservations: impl Sized, start: impl FnOnce() -> T) -> T {
    let _guard = lock_port_handoff(lock);
    drop(reservations);
    start()
}
fn handoff<T>(reservations: impl Sized, start: impl FnOnce() -> T) -> T {
    handoff_with(&PORT_HANDOFF, reservations, start)
}

// Observe ownership release without claiming the OS cannot immediately reuse a
// closed socket. Drop the actual resource before publishing the receipt.
struct DropReceipt<T>(Option<T>, Arc<AtomicBool>);
impl<T> Drop for DropReceipt<T> {
    fn drop(&mut self) {
        drop(self.0.take());
        self.1.store(true, Ordering::Release);
    }
}

#[test]
fn port_handoff_blocks_competing_allocation_until_child_owns_sockets() {
    let lock = Arc::new(Mutex::new(()));
    let released = Arc::new(AtomicBool::new(false));
    let ready = Arc::new(AtomicBool::new(false));
    // Negative control: an allocator that bypasses the lock can enter the
    // post-drop/pre-ready gap. No freed OS port is assumed to remain available.
    handoff_with(&lock, DropReceipt(Some(()), released.clone()), || {
        assert!(released.load(Ordering::Acquire));
        let ready = ready.clone();
        let observed_ready = thread::spawn(move || ready.load(Ordering::Acquire))
            .join()
            .unwrap();
        assert!(!observed_ready);
    });

    released.store(false, Ordering::Release);
    let competitor = handoff_with(&lock, DropReceipt(Some(()), released.clone()), || {
        assert!(released.load(Ordering::Acquire));
        let (attempted, observed) = std::sync::mpsc::channel();
        let competing_lock = lock.clone();
        let competing_ready = ready.clone();
        let competitor = thread::spawn(move || {
            assert!(matches!(
                competing_lock.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ));
            attempted.send(()).unwrap();
            let _guard = lock_port_handoff(&competing_lock);
            assert!(competing_ready.load(Ordering::Acquire));
        });
        observed.recv_timeout(Duration::from_secs(5)).unwrap();
        // Model the child-ready receipt before the allocation gate opens.
        ready.store(true, Ordering::Release);
        competitor
    });
    competitor.join().unwrap();
    assert!(!lock.is_poisoned());
}

// Spawn this test executable to exercise real child exit and timeout cleanup
// without a bundled core, shell, network, or platform-specific command.
#[test]
fn startup_receipt_child_fixture() {
    match std::env::var("POLARIS_MESH_STARTUP_TEST").as_deref() {
        Ok("ready") => {
            eprintln!("INFO[0000] sing-box started (0.01s)");
            thread::sleep(Duration::from_secs(30));
        }
        Ok("wg-bind-conflict") => {
            eprintln!("ERROR[0000] endpoint/wireguard[WG-A]: unable to update bind: listen udp4 :61548: bind: address already in use");
            eprintln!("INFO[0000] sing-box started (0.01s)");
            thread::sleep(Duration::from_secs(30));
        }
        Ok("timeout") => thread::sleep(Duration::from_secs(30)),
        _ => {}
    }
}

#[test]
fn startup_handoff_releases_lock_on_ready_exit_timeout_and_spawn_error() {
    let lock = Mutex::new(());
    for mode in ["ready", "exit", "timeout"] {
        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("startup.stderr");
        let result = handoff_with(&lock, (), || {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "startup_receipt_child_fixture", "--nocapture"])
                .env("POLARIS_MESH_STARTUP_TEST", mode)
                .stdout(Stdio::null())
                .stderr(std::fs::File::create(&log).unwrap())
                .spawn()
                .unwrap();
            finish_startup(Running { child, log }, Duration::from_secs(2))
        });
        assert_eq!(result.is_ok(), mode == "ready");
        if let Err(error) = &result {
            assert!(error.contains(if mode == "exit" {
                "core exited"
            } else {
                "deadline exceeded"
            }));
        }
        drop(result); // successful fixture is also killed/reaped
        assert!(!lock.is_poisoned());
        // This control owns its mutex; unrelated test panics cannot poison it.
        drop(lock_port_handoff(&lock));
    }
    let missing = tempfile::tempdir().unwrap().path().join("missing-core");
    let result = handoff_with(&lock, (), || std::process::Command::new(missing).spawn());
    assert!(result.is_err());
    assert!(!lock.is_poisoned());
    drop(lock_port_handoff(&lock));
}

// Match the direct inbounds' IPv4 loopback bind. Keep sockets alive through
// config validation; a bare port number is not a reservation across parallel
// fixtures (in particular while MASQUE waits for A before starting B).
#[derive(Default)]
struct InboundPortReservations {
    tcp: Vec<TcpListener>,
    udp: Vec<UdpSocket>,
}
impl InboundPortReservations {
    fn tcp(&mut self) -> u16 {
        let socket = bind_tcp("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        self.tcp.push(socket);
        port
    }
    fn udp(&mut self) -> u16 {
        let socket = bind_udp("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        self.udp.push(socket);
        port
    }
}

#[test]
fn inbound_port_reservations_isolate_fixtures_and_keep_waiting_peer_bound() {
    let mut a = InboundPortReservations::default();
    let mut b = InboundPortReservations::default();
    let a_tcp = a.tcp();
    let a_udp = a.udp();
    let b_tcp = [b.tcp(), b.tcp()];
    let b_udp = [b.udp(), b.udp()];
    assert_ne!(b_tcp[0], b_tcp[1]);
    assert_ne!(b_udp[0], b_udp[1]);
    for port in b_tcp {
        assert_ne!(a_tcp, port);
        assert_eq!(
            bind_tcp(local(port)).unwrap_err().kind(),
            std::io::ErrorKind::AddrInUse
        );
    }
    for port in b_udp {
        assert_ne!(a_udp, port);
        assert_eq!(
            bind_udp(local(port)).unwrap_err().kind(),
            std::io::ErrorKind::AddrInUse
        );
    }
    // Simulate A's handoff while B waits for its session address. A concurrent
    // fixture may allocate listeners, but cannot take B's pending inbounds.
    drop(a);
    let other = thread::spawn(move || {
        let tcp = Listener::tcp_on(false);
        let udp = Listener::udp(false);
        assert!(!b_tcp.contains(&tcp.port));
        assert!(!b_udp.contains(&udp.port));
    });
    other.join().unwrap();
    for port in b_tcp {
        assert_eq!(
            bind_tcp(local(port)).unwrap_err().kind(),
            std::io::ErrorKind::AddrInUse
        );
    }
    for port in b_udp {
        assert_eq!(
            bind_udp(local(port)).unwrap_err().kind(),
            std::io::ErrorKind::AddrInUse
        );
    }
    // Observe actual lease destruction, not reacquisition of its old numbers:
    // another process or the OS may allocate them immediately after close.
    let released = Arc::new(AtomicBool::new(false));
    let lock = Mutex::new(());
    handoff_with(&lock, DropReceipt(Some(b), released.clone()), || {
        assert!(released.load(Ordering::Acquire));
    });
}

fn free_udp_port() -> u16 {
    bind_udp("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct WireguardPortReservation {
    ipv4: UdpSocket,
    _ipv6: UdpSocket,
}
impl WireguardPortReservation {
    fn port(&self) -> u16 {
        self.ipv4.local_addr().unwrap().port()
    }
}

fn bind_ipv6_only_udp(port: u16) -> std::io::Result<UdpSocket> {
    let _guard = port_handoff();
    bind_ipv6_only_udp_unlocked(port)
}
fn bind_ipv6_only_udp_unlocked(port: u16) -> std::io::Result<UdpSocket> {
    let socket = socket2::Socket::new(
        socket2::Domain::IPV6,
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    )?;
    socket.set_only_v6(true)?;
    socket.bind(&SocketAddr::from(([0u16; 8], port)).into())?;
    Ok(socket.into())
}

fn reserve_wireguard_port(excluded: &[u16]) -> WireguardPortReservation {
    // The pinned StdNetBind opens udp4 and udp6 wildcard sockets on the SAME
    // port. An IPv6-only lease cannot exclude an existing IPv4 socket.
    // No SO_REUSE* options: both families stay owned until startup handoff.
    let _guard = port_handoff();
    let mut rejected = Vec::new();
    for _ in 0..64 {
        let ipv4 = UdpSocket::bind("0.0.0.0:0").expect("reserve WireGuard IPv4 wildcard port");
        let port = ipv4.local_addr().unwrap().port();
        if excluded.contains(&port) {
            rejected.push(ipv4);
            continue;
        }
        match bind_ipv6_only_udp_unlocked(port) {
            Ok(ipv6) => return WireguardPortReservation { ipv4, _ipv6: ipv6 },
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => rejected.push(ipv4),
            Err(error) => panic!("reserve WireGuard IPv6 wildcard port: {error}"),
        }
    }
    panic!("no distinct dual-family WireGuard port within 64 reservations");
}

#[test]
fn wireguard_port_reservations_exclude_live_listeners_and_keep_peers_distinct() {
    let ipv6 = bind_udp("[::1]:0").unwrap();
    let ipv4 = bind_udp("127.0.0.1:0").unwrap();
    let excluded = [
        ipv6.local_addr().unwrap().port(),
        ipv4.local_addr().unwrap().port(),
    ];
    let a = reserve_wireguard_port(&excluded);
    let b = reserve_wireguard_port(&excluded);
    let a_port = a.port();
    let b_port = b.port();
    assert!(!excluded.contains(&a_port) && !excluded.contains(&b_port));
    assert_ne!(a_port, b_port);
    // Match WireGuard's wildcard bind. Windows permits a same-user specific
    // loopback bind while a default wildcard socket is held; this is not an
    // SO_EXCLUSIVEADDRUSE lease over every address.
    #[cfg(windows)]
    {
        let a_loopback = bind_udp(("::1", a_port)).unwrap();
        let b_loopback = bind_udp(("::1", b_port)).unwrap();
        assert_eq!(a_loopback.local_addr().unwrap().port(), a_port);
        assert_eq!(b_loopback.local_addr().unwrap().port(), b_port);
    }
    for port in [a_port, b_port] {
        let error = bind_udp(("0.0.0.0", port)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
        let error = bind_ipv6_only_udp(port).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
    }
}
#[test]
fn wireguard_lease_covers_ipv4_even_when_ipv6_on_that_port_is_available() {
    let occupied = bind_udp("0.0.0.0:0").unwrap();
    let port = occupied.local_addr().unwrap().port();
    let ipv6_only = bind_ipv6_only_udp(port).unwrap();
    // This was the old false assurance: the IPv6 socket succeeds while udp4
    // cannot bind. The dual-family allocator must choose a different port.
    assert_eq!(
        bind_udp(("0.0.0.0", port)).unwrap_err().kind(),
        std::io::ErrorKind::AddrInUse
    );
    let lease = reserve_wireguard_port(&[]);
    assert_ne!(lease.port(), port);
    assert_eq!(ipv6_only.local_addr().unwrap().port(), port);
}

#[test]
fn wireguard_bind_retry_requires_exact_endpoint_port_and_error_and_is_bounded() {
    let exact = "ERROR[0000] endpoint/wireguard[WG-A]: unable to update bind: listen udp4 :61548: bind: address already in use";
    assert!(wireguard_bind_conflict(exact, "WG-A", 61548));
    assert!(wireguard_bind_conflict(
        &exact.replace("udp4 :61548", "udp6 [::]:61548"),
        "WG-A",
        61548
    ));
    for other in [
        exact.replace("WG-A", "WG-B"),
        exact.replace(":61548:", ":61549:"),
        exact.replace("address already in use", "permission denied"),
        exact.replace("unable to update bind", "outbound connection failed"),
        "probe read timed out; sing-box started (0.01s)".into(),
    ] {
        assert!(!wireguard_bind_conflict(&other, "WG-A", 61548), "{other}");
    }
    let conflict = StartupFailure::WireguardBindConflict {
        tag: "WG-A".into(),
        port: 61548,
        pid: 1,
        log: exact.into(),
    };
    assert!(retry_wireguard_startup(&conflict, 0));
    assert!(retry_wireguard_startup(&conflict, 1));
    assert!(!retry_wireguard_startup(&conflict, 2));
    for message in [
        "spawn failed",
        "startup timeout",
        "read timeout",
        "routing rejected",
    ] {
        assert!(!retry_wireguard_startup(
            &StartupFailure::Other(message.into()),
            0
        ));
    }
}

#[test]
fn wireguard_bind_failure_cannot_become_a_successful_start_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let log = temp.path().join("startup.stderr");
    let lock = Mutex::new(());
    let result = handoff_with(&lock, (), || {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "startup_receipt_child_fixture", "--nocapture"])
            .env("POLARIS_MESH_STARTUP_TEST", "wg-bind-conflict")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        finish_startup_checked(
            Running { child, log },
            Duration::from_secs(2),
            Some(("WG-A", 61548)),
        )
    });
    assert!(matches!(
        result,
        Err(StartupFailure::WireguardBindConflict { port: 61548, .. })
    ));
    assert!(!lock.is_poisoned());
    drop(lock_port_handoff(&lock));
}

fn local(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

#[derive(Default)]
struct ListenerDiagnostics {
    replies: AtomicUsize,
    errors: AtomicUsize,
    // Keep one error, not an unbounded event log across policy cases.
    last_error: Mutex<Option<String>>,
}
impl ListenerDiagnostics {
    fn record(&self, stage: &str, error: std::io::Error) {
        let mut last = self.last_error.lock().unwrap();
        *last = Some(format!("{stage}: {error}"));
        self.errors.fetch_add(1, Ordering::Release);
    }
}

struct Listener {
    port: u16,
    address: SocketAddr,
    diagnostics: Arc<ListenerDiagnostics>,
    hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl Listener {
    fn denied_tcp(allowed_udp: &Self) -> Self {
        // The "both" policy also allows TCP on the UDP service's port. Keep
        // any collision bound while the OS assigns a different TCP port.
        let ipv6 = allowed_udp.address.is_ipv6();
        let listener = Self::tcp_on(ipv6);
        if listener.port == allowed_udp.port {
            Self::tcp_on(ipv6)
        } else {
            listener
        }
    }

    fn tcp_on(ipv6: bool) -> Self {
        let socket = bind_tcp(if ipv6 { "[::1]:0" } else { "127.0.0.1:0" }).unwrap();
        socket.set_nonblocking(true).unwrap();
        let address = socket.local_addr().unwrap();
        let port = address.port();
        let diagnostics = Arc::new(ListenerDiagnostics::default());
        let worker_diagnostics = diagnostics.clone();
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (hits_clone, stop_clone) = (hits.clone(), stop.clone());
        let worker = thread::spawn(move || {
            while !stop_clone.load(Ordering::Relaxed) {
                match socket.accept() {
                    Ok((mut stream, _)) => {
                        hits_clone.fetch_add(1, Ordering::Relaxed);
                        // BSD/Winsock may inherit nonblocking mode from the listener.
                        // Only accept polls; every accepted connection uses bounded blocking I/O.
                        if let Err(error) = stream.set_nonblocking(false) {
                            worker_diagnostics.record("tcp set_nonblocking(false)", error);
                            continue;
                        }
                        if let Err(error) =
                            stream.set_read_timeout(Some(Duration::from_millis(500)))
                        {
                            worker_diagnostics.record("tcp set_read_timeout", error);
                            continue;
                        }
                        if let Err(error) =
                            stream.set_write_timeout(Some(Duration::from_millis(500)))
                        {
                            worker_diagnostics.record("tcp set_write_timeout", error);
                            continue;
                        }
                        let mut byte = [0u8; 1];
                        match stream.read_exact(&mut byte) {
                            Ok(()) => match stream.write_all(&byte) {
                                Ok(()) => {
                                    worker_diagnostics.replies.fetch_add(1, Ordering::Relaxed);
                                }
                                Err(error) => worker_diagnostics.record("tcp write", error),
                            },
                            Err(error) => worker_diagnostics.record("tcp read", error),
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => {
                        worker_diagnostics.record("tcp accept", error);
                        break;
                    }
                }
            }
        });
        Self {
            port,
            address,
            diagnostics,
            hits,
            stop,
            worker: Some(worker),
        }
    }
    fn udp(dns: bool) -> Self {
        Self::udp_on(dns, false)
    }
    fn udp_on(dns: bool, ipv6: bool) -> Self {
        let socket = bind_udp(if ipv6 { "[::1]:0" } else { "127.0.0.1:0" }).unwrap();
        Self::from_udp_socket(socket, dns)
    }
    fn masque_udp_echo(ipv6: bool) -> Self {
        let host = if ipv6 { "::1" } else { "127.0.0.1" };
        // MASQUE's userspace stack allocates outbound UDP ports in 32768..=60999.
        // Keep the echo service outside that range so an outbound socket on the
        // same tunnel address cannot consume the inbound service probe.
        let socket = (30000..30100)
            .find_map(|port| bind_udp((host, port)).ok())
            .expect("available MASQUE UDP echo port below the tunnel's ephemeral range");
        Self::from_udp_socket(socket, false)
    }
    fn from_udp_socket(socket: UdpSocket, dns: bool) -> Self {
        socket
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let address = socket.local_addr().unwrap();
        let port = address.port();
        let diagnostics = Arc::new(ListenerDiagnostics::default());
        let worker_diagnostics = diagnostics.clone();
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (hits_clone, stop_clone) = (hits.clone(), stop.clone());
        let worker = thread::spawn(move || {
            let mut buf = [0u8; 1500];
            while !stop_clone.load(Ordering::Relaxed) {
                match socket.recv_from(&mut buf) {
                    Ok((n, peer)) => {
                        hits_clone.fetch_add(1, Ordering::Relaxed);
                        let response = if dns {
                            dns_answer(&buf[..n])
                        } else {
                            buf[..n].to_vec()
                        };
                        match socket.send_to(&response, peer) {
                            Ok(_) => {
                                worker_diagnostics.replies.fetch_add(1, Ordering::Relaxed);
                            }
                            Err(error) => worker_diagnostics.record("udp send", error),
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    Err(error) => {
                        worker_diagnostics.record("udp recv", error);
                        break;
                    }
                }
            }
        });
        Self {
            port,
            address,
            diagnostics,
            hits,
            stop,
            worker: Some(worker),
        }
    }
    fn count(&self) -> usize {
        self.hits.load(Ordering::Relaxed)
    }
    fn diagnostic(&self) -> String {
        format!(
            "address={} accepted={} replies={} worker_finished={} last_error={:?}",
            self.address,
            self.count(),
            self.diagnostics.replies.load(Ordering::Relaxed),
            self.worker.as_ref().is_none_or(JoinHandle::is_finished),
            self.diagnostics.last_error.lock().unwrap()
        )
    }
    fn snapshot(&self) -> Value {
        let last = self.diagnostics.last_error.lock().unwrap();
        json!({"address":self.address,"accepted":self.count(),
            "replies":self.diagnostics.replies.load(Ordering::Relaxed),
            "errorSequence":self.diagnostics.errors.load(Ordering::Acquire),
            "last_error":last.clone(),"worker_finished":self.worker.as_ref().is_none_or(JoinHandle::is_finished),
            "scope":"concurrent counters observed at this point; last_error is not a causal verdict"})
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn dns_query() -> Vec<u8> {
    let mut packet = vec![0x4d, 0x49, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in DNS_NAME.split('.') {
        packet.push(label.len() as u8);
        packet.extend_from_slice(label.as_bytes());
    }
    packet.extend_from_slice(&[0, 0, 1, 0, 1]);
    packet
}
fn dns_answer(query: &[u8]) -> Vec<u8> {
    if query.len() < 12 {
        return Vec::new();
    }
    let mut answer = query.to_vec();
    answer[2..4].copy_from_slice(&[0x81, 0x80]);
    answer[6..8].copy_from_slice(&[0, 1]);
    answer.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 127, 0, 0, 7]);
    answer
}
fn dns_answers(packet: &[u8]) -> u16 {
    if packet.len() < 12 {
        0
    } else {
        u16::from_be_bytes([packet[6], packet[7]])
    }
}

fn policy_cases(
    source: &str,
    wrong_source: &str,
    wide_target: &str,
    tcp_port: u16,
    udp_port: u16,
) -> [(&'static str, Option<Value>, bool); 6] {
    let ports = [tcp_port.to_string(), udp_port.to_string()];
    [
        ("legacy", None, true),
        (
            "allow",
            Some(json!({"mode":"allowlist","rules":[{
                "sourceCidrs":[source],"network":"both","ports":ports,"target":"local"
            }]})),
            true,
        ),
        (
            "wrong-source",
            Some(json!({"mode":"allowlist","rules":[{
                "sourceCidrs":[wrong_source],"network":"both","ports":ports,"target":"local"
            }]})),
            false,
        ),
        (
            "wide-target-excludes-loopback",
            Some(json!({"mode":"allowlist","rules":[{
                "sourceCidrs":[source],"network":"both","ports":ports,
                "target":"forward","targetCidrs":[wide_target]
            }]})),
            false,
        ),
        (
            "empty-allowlist",
            Some(json!({"mode":"allowlist","rules":[]})),
            false,
        ),
        ("block", Some(json!({"mode":"block"})), false),
    ]
}

fn wg_config(own_a: bool, ipv6: bool, peer_port: u16, policy: Option<Value>) -> UserConfig {
    let (id, name, own_ip, peer_ip, private, peer_public) = if own_a {
        (
            "wg-a",
            "WG-A",
            if ipv6 { A_IP6 } else { A_IP },
            if ipv6 { B_IP6 } else { B_IP },
            A_PRIVATE,
            B_PUBLIC,
        )
    } else {
        (
            "wg-b",
            "WG-B",
            if ipv6 { B_IP6 } else { B_IP },
            if ipv6 { A_IP6 } else { A_IP },
            B_PRIVATE,
            A_PUBLIC,
        )
    };
    let host_prefix = if ipv6 { 128 } else { 32 };
    let mut server = json!({
        "id":id, "name":name, "protocol":"wireguard", "address":"127.0.0.1", "port":peer_port,
        "wireguardSettings":{"privateKey":private,"peerPublicKey":peer_public,
            "localAddress":[format!("{own_ip}/{host_prefix}")], "allowedIPs":[format!("{peer_ip}/{host_prefix}")],
            "allowInternet":false}
    });
    if let Some(policy) = policy {
        server["meshInboundPolicy"] = policy;
    }
    serde_json::from_value(json!({
        "servers":[server], "selectedServerId":id,
        "proxyMode":"smart", "proxyModeType":"systemProxy"
    }))
    .unwrap()
}

#[derive(Clone, Copy)]
struct Probe {
    tag: &'static str,
    listen: u16,
    target: &'static str,
    port: u16,
    udp: bool,
}
fn runtime_config(
    input: UserConfig,
    temp: &TempDir,
    own_port: Option<u16>,
    probes: &[Probe],
    dns_ports: Option<(u16, u16)>,
) -> Value {
    let case = SnapshotCase {
        name: "mesh-inbound-runtime".into(),
        platform: match std::env::consts::OS {
            "macos" => "darwin",
            "windows" => "win32",
            _ => "linux",
        }
        .into(),
        input,
    };
    let deps = full_config_deps(&case, temp);
    let has_policy = case.input.servers[0].mesh_inbound_policy.is_some();
    let built = generate_sing_box_config(&case.input, &BTreeMap::new(), &deps).unwrap();
    let mut value = serde_json::to_value(built).unwrap();
    // 测试专用 WG 监听端口，peer 固定拨回环；产品 ServerConfig 不暴露 WG listen_port。
    // StdNetBind 的传输 socket 不保证只绑定回环，不能把它当作系统接口隔离证明。
    // 只在已生成 endpoint 上注入，不修改产品 policy/route/DNS 生成路径。
    if let Some(port) = own_port {
        value["endpoints"][0]["listen_port"] = json!(port);
    }
    let endpoint = value["endpoints"][0]["tag"].as_str().unwrap().to_owned();
    if has_policy {
        assert_eq!(value["route"]["rules"][0]["inbound"], json!([endpoint]));
        assert_eq!(value["dns"]["rules"][0]["inbound"], json!([endpoint]));
        assert_eq!(value["dns"]["rules"][0]["action"], "reject");
    }
    // 失败时完整打印双核 stderr，保留入站选择与路由路径证据；成功时日志留在临时目录。
    // Fixture-only trace exposes existing stack send/resend error messages.
    // Probe observations below add monotonic windows without packet/key dumps.
    value["log"] = json!({"level":"trace", "timestamp":false});
    value["inbounds"] = Value::Array(
        probes
            .iter()
            .map(|p| {
                json!({
                    "type":"direct", "tag":p.tag, "network":if p.udp {"udp"} else {"tcp"},
                    "listen":"127.0.0.1", "listen_port":p.listen,
                    "override_address":p.target, "override_port":p.port
                })
            })
            .collect(),
    );
    value.as_object_mut().unwrap().remove("services");
    let route = value["route"]["rules"].as_array_mut().unwrap();
    for probe in probes.iter().rev() {
        route.insert(
            0,
            if probe.tag == "warm-dns" {
                json!({"inbound":[probe.tag],"action":"hijack-dns"})
            } else {
                json!({"inbound":[probe.tag],"action":"route","outbound":endpoint})
            },
        );
    }
    if let Some((port, echo_port)) = dns_ports {
        if !has_policy {
            // The query must arrive at a listener, not be answered from Core's
            // warm DNS cache. Redirect only the destination port to our echo
            // socket so the test never contacts a real system resolver.
            let service = route
                .iter_mut()
                .find(|r| {
                    r["inbound"] == json!([endpoint])
                        && r["port"] == json!([53])
                        && r["outbound"] == "direct"
                })
                .expect("missing local service rule");
            service["override_port"] = json!(echo_port);
        }
        value["dns"]["servers"].as_array_mut().unwrap().push(json!({
            "tag":"mesh-test-upstream","type":"udp","server":"127.0.0.1","server_port":port,
            "detour":"direct"
        }));
        let mut test_rules = Vec::new();
        if has_policy {
            test_rules.push(value["dns"]["rules"][0].clone());
        }
        test_rules.push(json!({
            "domain":[DNS_NAME], "action":"route", "server":"mesh-test-upstream"
        }));
        value["dns"]["rules"] = Value::Array(test_rules);
    }
    value
}

fn write_config(temp: &TempDir, value: &Value) -> PathBuf {
    let path = temp.path().join("mesh.json");
    std::fs::write(&path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
    path
}
struct Running {
    child: Child,
    log: PathBuf,
}
impl Running {
    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
    fn assert_alive(&mut self) {
        assert!(
            self.child.try_wait().unwrap().is_none(),
            "core exited: {}",
            self.log()
        );
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
#[derive(Debug)]
enum StartupFailure {
    WireguardBindConflict {
        tag: String,
        port: u16,
        pid: u32,
        log: String,
    },
    Other(String),
}
impl std::fmt::Display for StartupFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WireguardBindConflict {
                tag,
                port,
                pid,
                log,
            } => write!(
                f,
                "WG startup bind collision tag={tag} port={port} pid={pid}; stderr={log}"
            ),
            Self::Other(message) => f.write_str(message),
        }
    }
}
const WG_STARTUP_ATTEMPTS: usize = 3; // initial allocation plus at most two re-selections
fn retry_wireguard_startup(error: &StartupFailure, attempt: usize) -> bool {
    matches!(error, StartupFailure::WireguardBindConflict { .. })
        && attempt + 1 < WG_STARTUP_ATTEMPTS
}
fn wireguard_bind_conflict(log: &str, tag: &str, port: u16) -> bool {
    let endpoint = format!("endpoint/wireguard[{tag}]: unable to update bind: ");
    let ipv4 = format!("listen udp4 :{port}: bind: address already in use");
    let ipv6 = format!("listen udp6 [::]:{port}: bind: address already in use");
    log.lines().any(|line| {
        line.split_once(&endpoint)
            .is_some_and(|(_, error)| error == ipv4 || error == ipv6)
    })
}
fn run(core: &Path, config: &Path, temp: &TempDir, reservations: impl Sized) -> Running {
    try_run(core, config, temp, reservations, None)
        .unwrap_or_else(|error| panic!("mesh core startup failed: {error}"))
}
fn try_run(
    core: &Path,
    config: &Path,
    temp: &TempDir,
    reservations: impl Sized,
    wireguard: Option<(&str, u16)>,
) -> Result<Running, StartupFailure> {
    let (ok, diag) = check(core, config);
    assert!(ok, "mesh config rejected by bundled core: {diag}");
    let log = temp.path().join("core.stderr");
    let mut command = command_for_core(core);
    command.arg("--disable-color");
    let mut command = with_run(command);
    command
        .arg("-c")
        .arg(config)
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&log).unwrap());
    // Validate and prepare before taking the lock. Release it only after the
    // child's completed Start receipt, or after killing/reaping a failed child.
    // Unwrap outside the lock so ordinary startup failure does not poison it.
    handoff(reservations, || {
        let child = command
            .spawn()
            .map_err(|error| StartupFailure::Other(format!("spawn core: {error}")))?;
        finish_startup_checked(Running { child, log }, Duration::from_secs(10), wireguard)
    })
}
// In the bundled core (577d4b9), Box.Start emits this only after all Start,
// PostStart and Started stages succeeded. Direct listeners bind synchronously;
// MASQUE's client.Start launches its session goroutine without waiting for an
// address. This is service startup readiness, not tunnel/peer readiness.
fn finish_startup(running: Running, timeout: Duration) -> Result<Running, String> {
    finish_startup_checked(running, timeout, None).map_err(|error| error.to_string())
}
fn finish_startup_checked(
    mut running: Running,
    timeout: Duration,
    wireguard: Option<(&str, u16)>,
) -> Result<Running, StartupFailure> {
    let until = Instant::now() + timeout;
    loop {
        let log = running.log();
        // WireGuard may log BindUpdate failure yet Box.Start still emits "started".
        // Reject that exact endpoint/port failure before considering readiness.
        if let Some((tag, port)) = wireguard {
            if wireguard_bind_conflict(&log, tag, port) {
                return Err(StartupFailure::WireguardBindConflict {
                    tag: tag.to_owned(),
                    port,
                    pid: running.child.id(),
                    log,
                });
            }
        }
        let exited = running.child.try_wait().map_err(|error| {
            StartupFailure::Other(format!("inspect child startup: {error}; stderr={log}"))
        })?;
        if let Some(status) = exited {
            return Err(StartupFailure::Other(format!(
                "core exited before startup: {status}; stderr={log}"
            )));
        }
        if log.lines().any(|line| line.contains("sing-box started (")) {
            return Ok(running);
        }
        if Instant::now() >= until {
            return Err(StartupFailure::Other(format!(
                "core startup deadline exceeded; stderr={log}"
            )));
        }
        thread::sleep(Duration::from_millis(10));
    }
    // On every error, Running::drop kills and waits before handoff unlocks.
}

fn tcp_probe(port: u16) -> Result<(), String> {
    diagnostics::probe_stages(port, Instant::now()).0
}
fn tcp(port: u16) -> bool {
    tcp_probe(port).is_ok()
}
fn eventually_tcp(port: u16) -> Result<(), String> {
    let mut last_error = "no probe attempt completed".to_string();
    if eventually(|| match tcp_probe(port) {
        Ok(()) => true,
        Err(error) => {
            last_error = error;
            false
        }
    }) {
        Ok(())
    } else {
        Err(last_error)
    }
}
fn udp(port: u16, packet: &[u8]) -> Option<Vec<u8>> {
    let socket = bind_udp("127.0.0.1:0").ok()?;
    socket
        .set_read_timeout(Some(Duration::from_millis(600)))
        .ok()?;
    socket.send_to(packet, local(port)).ok()?;
    let mut buf = [0u8; 1500];
    let (n, _) = socket.recv_from(&mut buf).ok()?;
    Some(buf[..n].to_vec())
}
fn eventually(mut predicate: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        if predicate() {
            return true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
fn userspace_wireguard_ingress_enforces_real_tcp_udp_and_cached_dns() {
    if !kernel_run_or_skip("mesh userspace inbound TCP/UDP/DNS runtime") {
        return;
    }
    let Some(core) = core_or_skip("mesh userspace inbound TCP/UDP/DNS runtime") else {
        return;
    };
    for ipv6 in [false, true] {
        wireguard_family(&core, ipv6);
    }
}

fn wireguard_family(core: &Path, ipv6: bool) {
    let (a_ip, b_ip, peer_cidr, wrong_source, wide_target) = if ipv6 {
        (A_IP6, B_IP6, "fd77::2/128", "fd77::99/128", "::/0")
    } else {
        (A_IP, B_IP, "10.77.0.2/32", "10.77.0.99/32", "0.0.0.0/0")
    };
    let family = if ipv6 { "IPv6" } else { "IPv4" };
    let a_tcp = Listener::tcp_on(ipv6);
    let a_udp = Listener::udp_on(false, ipv6);
    let a_denied_tcp = Listener::denied_tcp(&a_udp);
    let b_tcp = Listener::tcp_on(ipv6);
    let b_udp = Listener::udp_on(false, ipv6);
    let upstream = Listener::udp(true);
    let listeners = [
        ("a_tcp", &a_tcp),
        ("a_denied_tcp", &a_denied_tcp),
        ("a_udp", &a_udp),
        ("b_tcp", &b_tcp),
        ("b_udp", &b_udp),
        ("dns_upstream", &upstream),
    ];
    for (label, policy, should_allow) in
        policy_cases(peer_cidr, wrong_source, wide_target, a_tcp.port, a_udp.port)
    {
        // Only a confirmed pre-probe WG bind conflict can reselect ports.
        // Once either forwarding assertion begins there is no retry path.
        for startup_attempt in 0..WG_STARTUP_ATTEMPTS {
            // Fresh leases each policy: prior cores are killed and reaped on drop,
            // and their released ports must not be assumed free for the next run.
            let mut a_ports = InboundPortReservations::default();
            let mut b_ports = InboundPortReservations::default();
            let a_out_tcp = a_ports.tcp();
            let a_out_udp = a_ports.udp();
            let a_warm_dns = a_ports.udp();
            let b_in_tcp = b_ports.tcp();
            let b_in_denied_tcp = b_ports.tcp();
            let b_in_udp = b_ports.udp();
            let b_in_dns = b_ports.udp();
            let a_probes = [
                Probe {
                    tag: "a-to-b-tcp",
                    listen: a_out_tcp,
                    target: b_ip,
                    port: b_tcp.port,
                    udp: false,
                },
                Probe {
                    tag: "a-to-b-udp",
                    listen: a_out_udp,
                    target: b_ip,
                    port: b_udp.port,
                    udp: true,
                },
                Probe {
                    tag: "warm-dns",
                    listen: a_warm_dns,
                    target: "127.0.0.1",
                    port: a_warm_dns,
                    udp: true,
                },
            ];
            let b_probes = [
                Probe {
                    tag: "b-to-a-tcp",
                    listen: b_in_tcp,
                    target: a_ip,
                    port: a_tcp.port,
                    udp: false,
                },
                Probe {
                    tag: "b-to-a-denied",
                    listen: b_in_denied_tcp,
                    target: a_ip,
                    port: a_denied_tcp.port,
                    udp: false,
                },
                Probe {
                    tag: "b-to-a-udp",
                    listen: b_in_udp,
                    target: a_ip,
                    port: a_udp.port,
                    udp: true,
                },
                Probe {
                    tag: "b-to-a-dns",
                    listen: b_in_dns,
                    target: a_ip,
                    port: 53,
                    udp: true,
                },
            ];
            // Allocate after all live echo/DNS listeners. Their IPv6 ports must not
            // be reused by the wildcard WireGuard endpoints (original CI collision).
            // Each attempt gets fresh leases; only a pre-probe bind collision can reselect.
            let excluded = [
                a_udp.port,
                b_udp.port,
                upstream.port,
                a_out_udp,
                a_warm_dns,
                b_in_udp,
                b_in_dns,
            ];
            let a_lease = reserve_wireguard_port(&excluded);
            let b_lease = reserve_wireguard_port(&excluded);
            let a_wg = a_lease.port();
            let b_wg = b_lease.port();
            let policy_baseline = diagnostics::listener_snapshots(&listeners);
            let has_policy = policy.is_some();
            // 每轮独立路径与双核，避免旧 UDP flow、peer 状态和磁盘 DNS cache 跨策略轮次复用。
            let a_temp = tempfile::tempdir().unwrap();
            let b_temp = tempfile::tempdir().unwrap();
            let b = runtime_config(
                wg_config(false, ipv6, a_wg, None),
                &b_temp,
                Some(b_wg),
                &b_probes,
                None,
            );
            let b_path = write_config(&b_temp, &b);
            let mut b_core = match try_run(
                core,
                &b_path,
                &b_temp,
                (b_ports, b_lease),
                Some(("WG-B", b_wg)),
            ) {
                Ok(running) => running,
                Err(error) => {
                    eprintln!("WG_STARTUP_ATTEMPT family={family} policy={label} attempt={} aPort={a_wg} bPort={b_wg} error={error}", startup_attempt + 1);
                    if retry_wireguard_startup(&error, startup_attempt) {
                        continue;
                    }
                    panic!("WG startup failed: {error}");
                }
            };
            let a = runtime_config(
                wg_config(true, ipv6, b_wg, policy.clone()),
                &a_temp,
                Some(a_wg),
                &a_probes,
                Some((upstream.port, a_udp.port)),
            );
            let a_path = write_config(&a_temp, &a);
            let mut a_core = match try_run(
                core,
                &a_path,
                &a_temp,
                (a_ports, a_lease),
                Some(("WG-A", a_wg)),
            ) {
                Ok(running) => running,
                Err(error) => {
                    eprintln!("WG_STARTUP_ATTEMPT family={family} policy={label} attempt={} aPort={a_wg} bPort={b_wg} bPid={} bLog={} error={error}", startup_attempt + 1, b_core.child.id(), b_core.log());
                    if retry_wireguard_startup(&error, startup_attempt) {
                        continue;
                    }
                    panic!("WG startup failed: {error}");
                }
            };
            // 正向 A→B 先成功，证明两核隧道及回包通，且 B 学到了 A 的 peer 地址。
            let (forward_tcp, listener_observations) = diagnostics::observe_forward_tcp_with_logs(
                a_out_tcp,
                &listeners,
                &policy_baseline,
                &[("a", &a_core.log), ("b", &b_core.log)],
            );
            // Retain the same bounded metadata for successful cases, so a later
            // failure can be compared with actual observations, not regenerated data.
            eprintln!(
                "WG_FORWARD_OBSERVATION={}",
                json!({"family":family,"policy":label,"observation":listener_observations})
            );
            if let Err(error) = &forward_tcp {
                failure::capture(
                    failure::Context {
                        phase: "forward-before-ingress",
                        family,
                        policy: label,
                        error,
                        core,
                        a: &a,
                        b: &b,
                        listener_observations: &listener_observations,
                    },
                    &mut a_core,
                    &mut b_core,
                );
            }
            assert!(
            forward_tcp.is_ok(),
            "{family}/{label}: A→B TCP unavailable: A={} / B={}; probe={forward_tcp:?}; listener={}",
            a_core.log(),
            b_core.log(),
            listener_observations
        );
            assert!(
                eventually(|| udp(a_out_udp, &[0x48]) == Some(vec![0x48])),
                "{family}/{label}: A→B UDP unavailable: A={} / B={}",
                a_core.log(),
                b_core.log()
            );
            assert!(
                b_tcp.count() > 0 && b_udp.count() > 0,
                "{family}/{label}: forward probes missed live services"
            );
            let before_tcp = a_tcp.count();
            let before_udp = a_udp.count();
            if should_allow {
                assert!(
                    eventually(|| tcp(b_in_tcp)),
                    "allowed B→A TCP failed: {}",
                    a_core.log()
                );
                assert!(
                    eventually(|| udp(b_in_udp, &[0x55]) == Some(vec![0x55])),
                    "allowed B→A UDP failed: {}",
                    a_core.log()
                );
                assert!(a_tcp.count() > before_tcp && a_udp.count() > before_udp);
                if has_policy {
                    let denied_before = a_denied_tcp.count();
                    assert!(
                        !tcp(b_in_denied_tcp),
                        "wrong port unexpectedly reached live TCP service"
                    );
                    thread::sleep(Duration::from_millis(150));
                    assert_eq!(
                        a_denied_tcp.count(),
                        denied_before,
                        "wrong port listener was contacted"
                    );
                }
                // 同一本地允许入口连续查询；第二次仍成功但不再访问上游，证明确实已有热缓存。
                let upstream_before_warm = upstream.count();
                assert!(
                    eventually(
                        || udp(a_warm_dns, &dns_query()).is_some_and(|p| dns_answers(&p) > 0)
                    ),
                    "local warm DNS query did not reach test upstream: {}",
                    a_core.log()
                );
                let upstream_before = upstream.count();
                assert!(
                    upstream_before > upstream_before_warm,
                    "warm DNS query did not reach live upstream"
                );
                assert!(
                    udp(a_warm_dns, &dns_query()).is_some_and(|p| dns_answers(&p) > 0),
                    "second local DNS query did not return cached answer"
                );
                thread::sleep(Duration::from_millis(150));
                assert_eq!(
                    upstream.count(),
                    upstream_before,
                    "second local DNS query missed cache"
                );
                let protected = udp(b_in_dns, &dns_query());
                if has_policy {
                    assert!(
                        protected.as_deref().is_none_or(|p| dns_answers(p) == 0),
                        "protected endpoint returned cached DNS answer"
                    );
                } else {
                    assert!(
                        protected == Some(dns_query()),
                        "endpoint did not deliver port 53 to the test service: {}",
                        a_core.log()
                    );
                }
                thread::sleep(Duration::from_millis(150));
                assert_eq!(
                    upstream.count(),
                    upstream_before,
                    "protected DNS query reached upstream"
                );
            } else {
                assert!(!tcp(b_in_tcp), "{label}: denied TCP returned service echo");
                assert_ne!(
                    udp(b_in_udp, &[0x55]),
                    Some(vec![0x55]),
                    "{label}: denied UDP returned service echo"
                );
                thread::sleep(Duration::from_millis(150));
                assert_eq!(
                    a_tcp.count(),
                    before_tcp,
                    "{label}: TCP listener was contacted"
                );
                assert_eq!(
                    a_udp.count(),
                    before_udp,
                    "{label}: UDP listener was contacted"
                );
            }
            let before_forward_tcp = b_tcp.count();
            let before_forward_udp = b_udp.count();
            let (forward_tcp, listener_observations) =
                diagnostics::observe_forward_tcp(a_out_tcp, &listeners, &policy_baseline);
            if let Err(error) = &forward_tcp {
                failure::capture(
                    failure::Context {
                        phase: "forward-after-ingress",
                        family,
                        policy: label,
                        error,
                        core,
                        a: &a,
                        b: &b,
                        listener_observations: &listener_observations,
                    },
                    &mut a_core,
                    &mut b_core,
                );
            }
            assert!(
            forward_tcp.is_ok(),
            "{family}/{label}: A→B TCP died after ingress checks: A={} / B={}; probe={forward_tcp:?}; listener={}",
            a_core.log(),
            b_core.log(),
            listener_observations
        );
            assert!(
                eventually(|| udp(a_out_udp, &[0x49]) == Some(vec![0x49])),
                "{family}/{label}: A→B UDP died after ingress checks: A={} / B={}",
                a_core.log(),
                b_core.log()
            );
            assert!(
                b_tcp.count() > before_forward_tcp && b_udp.count() > before_forward_udp,
                "{family}/{label}: post-check forward probes missed live services"
            );
            a_core.assert_alive();
            b_core.assert_alive();
            eprintln!("mesh runtime passed: WG {family}/{label}");
            drop(a_core);
            drop(b_core);
            break;
        }
    }
}

const MASQUE_SERVER_IP: &str = "10.78.0.1";
const MASQUE_A_IP: &str = "10.78.0.2";
const MASQUE_B_IP: &str = "10.78.0.3";
const MASQUE_SERVER_IP6: &str = "fd78::1";
const MASQUE_A_IP6: &str = "fd78::2";
const MASQUE_B_IP6: &str = "fd78::3";

fn masque_client_config(
    own_a: bool,
    ipv6: bool,
    server_port: u16,
    policy: Option<Value>,
) -> UserConfig {
    let (id, username) = if own_a {
        ("mq-a", "mesh-a")
    } else {
        ("mq-b", "mesh-b")
    };
    let mesh_route = if ipv6 { "fd78::/125" } else { "10.78.0.0/29" };
    let mut server = json!({
        "id":id, "name":id, "protocol":"masque-client", "address":"127.0.0.1",
        "port":server_port, "username":username, "password":"fixture-only-password",
        "meshRoutes":[mesh_route],
        "tlsSettings":{"serverName":"localhost","allowInsecure":true},
        "masqueClientSettings":{"version":3,"disable_version_fallback":true}
    });
    if let Some(policy) = policy {
        server["meshInboundPolicy"] = policy;
    }
    serde_json::from_value(json!({
        "servers":[server], "selectedServerId":id,
        "proxyMode":"smart", "proxyModeType":"systemProxy"
    }))
    .unwrap()
}

fn masque_server_config(server_port: u16, ipv6: bool) -> Value {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mesh-masque");
    let pool = if ipv6 {
        format!("{MASQUE_SERVER_IP6}/125")
    } else {
        format!("{MASQUE_SERVER_IP}/29")
    };
    json!({
        "log":{"level":"info","output":"stderr","timestamp":false},
        "inbounds":[], "outbounds":[{"type":"direct","tag":"direct"}],
        "endpoints":[{
            "type":"masque-server", "tag":"mesh-server", "listen":"127.0.0.1",
            "listen_port":server_port, "address":[pool],
            "version":[3],
            "users":[
                {"username":"mesh-a","password":"fixture-only-password"},
                {"username":"mesh-b","password":"fixture-only-password"}
            ],
            "tls":{"enabled":true,
                "certificate_path":fixture.join("cert.pem.fixture"),
                "key_path":fixture.join("key.pem.fixture")}
        }],
        "route":{"final":"direct"}
    })
}

fn server_assigned(log: &str, user: &str, ip: &str) -> bool {
    log.lines().any(|line| {
        line.contains(&format!("[{user}] inbound tunnel from "))
            && line
                .split_once(" assigned ")
                .is_some_and(|(_, addresses)| addresses.split_whitespace().any(|token| token == ip))
    })
}

#[test]
fn userspace_mesh_ipv6_and_masque_configs_check_with_bundled_core() {
    let dual_stack_log = "[mesh-a] inbound tunnel from 127.0.0.1 assigned 10.78.0.2 fd78::2";
    assert!(server_assigned(dual_stack_log, "mesh-a", "fd78::2"));
    assert!(!server_assigned(dual_stack_log, "mesh-b", "fd78::2"));
    assert!(!server_assigned(dual_stack_log, "mesh-a", "fd78::20"));
    let Some(core) = core_or_skip("mesh IPv6/MASQUE config check") else {
        return;
    };
    for (name, config) in [
        (
            "WG IPv6",
            wg_config(true, true, free_udp_port(), Some(json!({"mode":"block"}))),
        ),
        (
            "MASQUE H3 IPv4",
            masque_client_config(true, false, free_udp_port(), Some(json!({"mode":"block"}))),
        ),
        (
            "MASQUE H3 IPv6",
            masque_client_config(true, true, free_udp_port(), Some(json!({"mode":"block"}))),
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let value = runtime_config(config, &temp, None, &[], None);
        let path = write_config(&temp, &value);
        let (ok, diag) = check(&core, &path);
        assert!(ok, "{name} generated config rejected: {diag}");
    }
    for ipv6 in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let path = write_config(&temp, &masque_server_config(free_udp_port(), ipv6));
        let (ok, diag) = check(&core, &path);
        assert!(
            ok,
            "MASQUE loopback server IPv6={ipv6} config rejected: {diag}"
        );
    }
}

#[test]
fn userspace_masque_h3_ingress_enforces_real_tcp_udp_and_cached_dns() {
    if !kernel_run_or_skip("mesh MASQUE H3 IPv4/IPv6 inbound TCP/UDP/DNS runtime") {
        return;
    }
    let Some(core) = core_or_skip("mesh MASQUE H3 IPv4/IPv6 inbound TCP/UDP/DNS runtime") else {
        return;
    };
    for ipv6 in [false, true] {
        masque_family(&core, ipv6);
    }
}

fn masque_family(core: &Path, ipv6: bool) {
    let (a_ip, b_ip, source, wrong_source, wide_target) = if ipv6 {
        (
            MASQUE_A_IP6,
            MASQUE_B_IP6,
            "fd78::3/128",
            "fd78::2/128",
            "::/0",
        )
    } else {
        (
            MASQUE_A_IP,
            MASQUE_B_IP,
            "10.78.0.3/32",
            "10.78.0.2/32",
            "0.0.0.0/0",
        )
    };
    let family = if ipv6 { "IPv6" } else { "IPv4" };
    let a_tcp = Listener::tcp_on(ipv6);
    let a_udp = Listener::masque_udp_echo(ipv6);
    let a_denied_tcp = Listener::denied_tcp(&a_udp);
    let b_tcp = Listener::tcp_on(ipv6);
    let b_udp = Listener::masque_udp_echo(ipv6);
    let upstream = Listener::udp(true);
    for (label, policy, should_allow) in
        policy_cases(source, wrong_source, wide_target, a_tcp.port, a_udp.port)
    {
        // Fresh leases each policy: prior cores are killed and reaped on drop,
        // and their released ports must not be assumed free for the next run.
        let mut a_ports = InboundPortReservations::default();
        let mut b_ports = InboundPortReservations::default();
        let a_out_tcp = a_ports.tcp();
        let a_out_udp = a_ports.udp();
        let a_warm_dns = a_ports.udp();
        let b_in_tcp = b_ports.tcp();
        let b_in_denied_tcp = b_ports.tcp();
        let b_in_udp = b_ports.udp();
        let b_in_dns = b_ports.udp();
        let a_probes = [
            Probe {
                tag: "a-to-b-tcp",
                listen: a_out_tcp,
                target: b_ip,
                port: b_tcp.port,
                udp: false,
            },
            Probe {
                tag: "a-to-b-udp",
                listen: a_out_udp,
                target: b_ip,
                port: b_udp.port,
                udp: true,
            },
            Probe {
                tag: "warm-dns",
                listen: a_warm_dns,
                target: "127.0.0.1",
                port: a_warm_dns,
                udp: true,
            },
        ];
        let b_probes = [
            Probe {
                tag: "b-to-a-tcp",
                listen: b_in_tcp,
                target: a_ip,
                port: a_tcp.port,
                udp: false,
            },
            Probe {
                tag: "b-to-a-denied",
                listen: b_in_denied_tcp,
                target: a_ip,
                port: a_denied_tcp.port,
                udp: false,
            },
            Probe {
                tag: "b-to-a-udp",
                listen: b_in_udp,
                target: a_ip,
                port: a_udp.port,
                udp: true,
            },
            Probe {
                tag: "b-to-a-dns",
                listen: b_in_dns,
                target: a_ip,
                port: 53,
                udp: true,
            },
        ];
        let has_policy = policy.is_some();
        // 每轮独立 server 地址池。固定顺序仅用于此夹具，必须观测当轮实际分配；
        // MASQUE 没有按设备身份持久租约，不能从这里推导重连地址稳定。
        let server_temp = tempfile::tempdir().unwrap();
        let a_temp = tempfile::tempdir().unwrap();
        let b_temp = tempfile::tempdir().unwrap();
        let mut server_ports = InboundPortReservations::default();
        let server_port = server_ports.udp();
        let mut server = masque_server_config(server_port, ipv6);
        if ipv6 {
            server["log"]["level"] = json!("debug");
        }
        let server_path = write_config(&server_temp, &server);
        let mut server_core = run(core, &server_path, &server_temp, server_ports);
        let mut a = runtime_config(
            masque_client_config(true, ipv6, server_port, policy),
            &a_temp,
            None,
            &a_probes,
            Some((upstream.port, a_udp.port)),
        );
        if ipv6 {
            a["log"]["level"] = json!("debug");
        }
        assert_eq!(a["endpoints"][0]["version"], 3);
        assert_eq!(a["endpoints"][0]["disable_version_fallback"], true);
        let a_path = write_config(&a_temp, &a);
        let mut a_core = run(core, &a_path, &a_temp, a_ports);
        assert!(
            eventually(|| server_assigned(&server_core.log(), "mesh-a", a_ip)),
            "{family}/{label}: A was not assigned the expected in-session address: {} / {}",
            server_core.log(),
            a_core.log()
        );
        let mut b = runtime_config(
            masque_client_config(false, ipv6, server_port, None),
            &b_temp,
            None,
            &b_probes,
            None,
        );
        if ipv6 {
            b["log"]["level"] = json!("debug");
        }
        assert_eq!(b["endpoints"][0]["version"], 3);
        assert_eq!(b["endpoints"][0]["disable_version_fallback"], true);
        let b_path = write_config(&b_temp, &b);
        let mut b_core = run(core, &b_path, &b_temp, b_ports);
        assert!(
            eventually(|| server_assigned(&server_core.log(), "mesh-b", b_ip)),
            "{family}/{label}: B was not assigned the expected in-session address: {} / {}",
            server_core.log(),
            b_core.log()
        );
        // A→B 正向 TCP/UDP 每轮都成功；它们的回包同时证明 A 策略没有切断已建流。
        let forward_tcp = eventually_tcp(a_out_tcp);
        assert!(
            forward_tcp.is_ok(),
            "{family}/{label}: A→B TCP unavailable: {} / {} / {}; probe={forward_tcp:?}; listener={}",
            server_core.log(),
            a_core.log(),
            b_core.log(),
            b_tcp.diagnostic()
        );
        assert!(
            eventually(|| udp(a_out_udp, &[0x48]) == Some(vec![0x48])),
            "{family}/{label}: A→B UDP unavailable: {} / {} / {}",
            server_core.log(),
            a_core.log(),
            b_core.log()
        );
        assert!(
            b_tcp.count() > 0 && b_udp.count() > 0,
            "{family}/{label}: forward MASQUE probes missed live services"
        );
        let before_tcp = a_tcp.count();
        let before_udp = a_udp.count();
        if should_allow {
            assert!(
                eventually(|| tcp(b_in_tcp)),
                "{family}/{label}: B→A TCP unavailable: {}",
                a_core.log()
            );
            assert!(
                eventually(|| udp(b_in_udp, &[0x55]) == Some(vec![0x55])),
                "{family}/{label}: B→A UDP unavailable: {}",
                a_core.log()
            );
            assert!(a_tcp.count() > before_tcp && a_udp.count() > before_udp);
            if has_policy {
                let denied_before = a_denied_tcp.count();
                assert!(
                    !tcp(b_in_denied_tcp),
                    "{family}/{label}: wrong TCP port returned service echo"
                );
                thread::sleep(Duration::from_millis(150));
                assert_eq!(
                    a_denied_tcp.count(),
                    denied_before,
                    "{family}/{label}: wrong TCP port reached listener"
                );
            }
            let upstream_before_warm = upstream.count();
            assert!(
                eventually(|| udp(a_warm_dns, &dns_query()).is_some_and(|p| dns_answers(&p) > 0)),
                "{family}/{label}: local DNS warmup failed: {}",
                a_core.log()
            );
            let upstream_before = upstream.count();
            assert!(
                upstream_before > upstream_before_warm,
                "{family}/{label}: warm DNS missed real upstream"
            );
            assert!(udp(a_warm_dns, &dns_query()).is_some_and(|p| dns_answers(&p) > 0));
            thread::sleep(Duration::from_millis(150));
            assert_eq!(
                upstream.count(),
                upstream_before,
                "{family}/{label}: second local DNS query missed cache"
            );
            let protected = udp(b_in_dns, &dns_query());
            if has_policy {
                assert!(
                    protected.as_deref().is_none_or(|p| dns_answers(p) == 0),
                    "{family}/{label}: protected endpoint returned cached DNS answer"
                );
            } else {
                assert!(
                    protected == Some(dns_query()),
                    "MASQUE endpoint did not deliver port 53 to the test service: {}",
                    a_core.log()
                );
            }
            thread::sleep(Duration::from_millis(150));
            assert_eq!(
                upstream.count(),
                upstream_before,
                "{family}/{label}: protected DNS query reached upstream"
            );
        } else {
            assert!(
                !tcp(b_in_tcp),
                "{family}/{label}: denied TCP returned service echo"
            );
            assert_ne!(
                udp(b_in_udp, &[0x55]),
                Some(vec![0x55]),
                "{family}/{label}: denied UDP returned service echo"
            );
            thread::sleep(Duration::from_millis(150));
            assert_eq!(
                a_tcp.count(),
                before_tcp,
                "{family}/{label}: denied TCP contacted listener"
            );
            assert_eq!(
                a_udp.count(),
                before_udp,
                "{family}/{label}: denied UDP contacted listener"
            );
        }
        let before_forward_tcp = b_tcp.count();
        let before_forward_udp = b_udp.count();
        let forward_tcp = eventually_tcp(a_out_tcp);
        assert!(
            forward_tcp.is_ok(),
            "{family}/{label}: A→B TCP died after MASQUE ingress checks: {} / {}; probe={forward_tcp:?}; listener={}",
            server_core.log(),
            a_core.log(),
            b_tcp.diagnostic()
        );
        assert!(
            eventually(|| udp(a_out_udp, &[0x49]) == Some(vec![0x49])),
            "{family}/{label}: A→B UDP died after MASQUE ingress checks: {} / {} / {}; listener(before={before_forward_udp}): {}",
            server_core.log(),
            a_core.log(),
            b_core.log(),
            b_udp.diagnostic()
        );
        assert!(
            b_tcp.count() > before_forward_tcp && b_udp.count() > before_forward_udp,
            "{family}/{label}: post-check MASQUE probes missed live services"
        );
        a_core.assert_alive();
        b_core.assert_alive();
        server_core.assert_alive();
        eprintln!("mesh runtime passed: MASQUE H3/{family}/{label}, A={a_ip}, B={b_ip}");
    }
}
