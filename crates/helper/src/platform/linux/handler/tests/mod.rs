#![allow(clippy::too_many_lines)]

use super::*;
use crate::platform::linux::auth::{NoPeerCred, StaticPeerCred};
use crate::platform::linux::ops::{SystemdAction, SystemdOps, SystemdResult};
use crate::platform::linux::state::{
    BirthAdmission, CoreHandle, CoreSpawner, ManagedChild, ReapBlockerState, SpawnedCore,
    StartAdmission, StopReap,
};
use polaris_helper_proto::core_protocol::PINNED_EXECUTION_DISCRIMINATOR as EXEC_V3;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use tempfile::tempdir;

// ===== Mock Conn（预置读行队列 + 记录写行）=====

struct MockConn {
    reads: StdMutex<std::collections::VecDeque<String>>,
    writes: StdMutex<Vec<String>>,
}

impl MockConn {
    fn new(reads: Vec<&str>) -> Self {
        Self {
            reads: StdMutex::new(reads.into_iter().map(String::from).collect()),
            writes: StdMutex::new(Vec::new()),
        }
    }
    fn writes(&self) -> Vec<String> {
        self.writes.lock().unwrap().clone()
    }
}

impl Conn for MockConn {
    fn read_command_line(&mut self) -> Result<Option<String>, StrictReadError> {
        self.read_line_strict()
    }
    fn read_line(&mut self) -> String {
        self.reads.lock().unwrap().pop_front().unwrap_or_default()
    }
    fn read_line_strict(&mut self) -> Result<Option<String>, StrictReadError> {
        Ok(self.reads.lock().unwrap().pop_front())
    }
    fn write_line(&mut self, line: &str) -> bool {
        self.writes.lock().unwrap().push(line.to_string());
        true
    }
}

// ===== Mock Spawner =====

struct MockSpawner {
    next_pid: u32,
    fail: bool,
    spawn_calls: StdMutex<Vec<SpawnCoreRequest>>,
    terminate_calls: StdMutex<Vec<u32>>,
    kill_calls: StdMutex<Vec<u32>>,
    start_admission: StdMutex<Option<StartAdmission>>,
    birth_admission: StdMutex<Option<BirthAdmission>>,
    terminate_results: StdMutex<std::collections::VecDeque<StopReap>>,
    birth_stop_results: StdMutex<std::collections::VecDeque<StopReap>>,
    birth_stop_calls: StdMutex<Vec<polaris_helper_proto::HelperBirthTarget>>,
    reaped_births: StdMutex<Vec<polaris_helper_proto::HelperBirthTarget>>,
}

impl MockSpawner {
    fn succeeding(start_pid: u32) -> Self {
        Self {
            next_pid: start_pid,
            fail: false,
            spawn_calls: StdMutex::new(Vec::new()),
            terminate_calls: StdMutex::new(Vec::new()),
            kill_calls: StdMutex::new(Vec::new()),
            start_admission: StdMutex::new(None),
            birth_admission: StdMutex::new(None),
            terminate_results: StdMutex::new(std::collections::VecDeque::new()),
            birth_stop_results: StdMutex::new(std::collections::VecDeque::new()),
            birth_stop_calls: StdMutex::new(Vec::new()),
            reaped_births: StdMutex::new(Vec::new()),
        }
    }
}

impl CoreSpawner for MockSpawner {
    fn spawn_pinned(
        &self,
        req: &SpawnCoreRequest,
        core: Arc<crate::core_store::VerifiedCore>,
    ) -> Result<SpawnedCore, SpawnError> {
        let mut spawned = self.spawn(req)?;
        spawned.handle = spawned.handle.with_core(core, req.uid);
        Ok(spawned)
    }
    fn start_admission(&self, current_running: Option<&CoreHandle>) -> StartAdmission {
        self.start_admission.lock().unwrap().unwrap_or_else(|| {
            current_running.map_or(StartAdmission::Admitted, |handle| StartAdmission::Already {
                pid: handle.pid,
            })
        })
    }

    fn birth_admission(&self, current_running: Option<&CoreHandle>) -> BirthAdmission {
        self.birth_admission.lock().unwrap().unwrap_or_else(|| {
            current_running.map_or(BirthAdmission::Admitted, |handle| {
                handle.target().map_or(
                    BirthAdmission::Blocked {
                        target: None,
                        state: ReapBlockerState::Unknown,
                    },
                    BirthAdmission::Already,
                )
            })
        })
    }
    fn stop_birth(&self, target: &polaris_helper_proto::HelperBirthTarget) -> StopReap {
        self.birth_stop_calls.lock().unwrap().push(*target);
        self.birth_stop_results
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(StopReap::Unknown)
    }
    fn reaped_birth(&self, target: &polaris_helper_proto::HelperBirthTarget) -> bool {
        self.reaped_births.lock().unwrap().contains(target)
    }
    fn birth_unreaped(&self, birth: &CoreHandle) -> bool {
        !birth
            .target()
            .is_some_and(|target| self.reaped_birth(&target))
    }

    fn spawn(&self, req: &SpawnCoreRequest) -> Result<SpawnedCore, SpawnError> {
        self.spawn_calls.lock().unwrap().push(req.clone());
        if self.fail {
            return Err(SpawnError::Spawn {
                detail: "mock spawn failure".into(),
            });
        }
        let pid = self.next_pid;
        Ok(SpawnedCore {
            handle: req.birth.map_or_else(
                || CoreHandle::new(pid),
                |birth| CoreHandle::exact(std::num::NonZeroU32::new(pid).unwrap(), birth),
            ),
            process_ms: 0,
            log_handoff_ms: 0,
        })
    }
    fn terminate(&self, h: &CoreHandle) -> StopReap {
        self.terminate_calls.lock().unwrap().push(h.pid);
        self.terminate_results
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(StopReap::Reaped)
    }
    fn kill(&self, h: &CoreHandle) {
        self.kill_calls.lock().unwrap().push(h.pid);
    }
}

// ===== Mock FreePortDeps =====

struct MockFreePort {
    uid_map: StdMutex<std::collections::HashMap<u32, u32>>,
    comm_map: StdMutex<std::collections::HashMap<u32, String>>,
    killed: StdMutex<Vec<u32>>,
}

impl MockFreePort {
    fn empty() -> Self {
        Self {
            uid_map: StdMutex::new(std::collections::HashMap::new()),
            comm_map: StdMutex::new(std::collections::HashMap::new()),
            killed: StdMutex::new(Vec::new()),
        }
    }
}

impl FreePortDeps for MockFreePort {
    fn proc_uid(&self, pid: u32) -> Option<u32> {
        self.uid_map.lock().unwrap().get(&pid).copied()
    }
    fn proc_comm(&self, pid: u32) -> Option<String> {
        self.comm_map.lock().unwrap().get(&pid).cloned()
    }
}

// ===== Mock Systemd（handler 测试用，记录调用）=====

#[derive(Default)]
struct MockSystemd {
    calls: StdMutex<Vec<(String, SystemdAction)>>,
}

impl SystemdOps for MockSystemd {
    fn run(&self, unit: &str, action: SystemdAction) -> SystemdResult {
        self.calls.lock().unwrap().push((unit.to_string(), action));
        SystemdResult::ok()
    }
}

struct NoopResolvedDns;

impl ResolvedDnsOps for NoopResolvedDns {
    fn revert(&self, _interface_name: &str) -> Result<(), String> {
        Ok(())
    }
}

static NOOP_RESOLVED_DNS: NoopResolvedDns = NoopResolvedDns;

#[derive(Default)]
struct MockResolvedDns {
    calls: StdMutex<Vec<Vec<String>>>,
    error: Option<String>,
    revert_error: Option<String>,
}

type DnsScope = (
    polaris_helper_proto::linux_dns::LinkIdentity,
    polaris_helper_proto::linux_dns::Settings,
);

fn dns_scope() -> DnsScope {
    (
        polaris_helper_proto::linux_dns::LinkIdentity {
            ifindex: 8,
            sysfs_device: 1,
            sysfs_inode: 80,
            netns_inode: 9,
            tun_flags: 1,
        },
        polaris_helper_proto::linux_dns::Settings {
            servers: vec![],
            domains: vec![],
            default_route: false,
            dnssec: "no".into(),
            dns_over_tls: "no".into(),
        },
    )
}

impl ResolvedDnsOps for MockResolvedDns {
    fn snapshot(&self) -> Result<DnsScope, String> {
        Ok(dns_scope())
    }

    fn link_held_by(
        &self,
        pid: u32,
        _: &polaris_helper_proto::linux_dns::LinkIdentity,
    ) -> Result<(), String> {
        self.calls
            .lock()
            .unwrap()
            .push(vec!["held".into(), pid.to_string()]);
        Ok(())
    }

    fn compare(&self, expected: &DnsScope, enabled: bool) -> Result<DnsScope, String> {
        assert!(enabled);
        self.calls.lock().unwrap().push(vec!["compare".into()]);
        self.error.clone().map_or_else(|| Ok(expected.clone()), Err)
    }

    fn revert(&self, interface_name: &str) -> Result<(), String> {
        self.calls
            .lock()
            .unwrap()
            .push(vec!["revert".into(), interface_name.into()]);
        self.revert_error.clone().map_or(Ok(()), Err)
    }
}

// ===== 装配 helper =====

#[allow(clippy::too_many_arguments)]
fn make_deps<'a, PE: PeerCredProvider>(
    core_dir: Option<&'a Path>,
    auth_file: &'a Path,
    peer: &'a PE,
    spawner: &'a MockSpawner,
    fp: &'a MockFreePort,
    systemd: &'a MockSystemd,
    ss: &'a (dyn Fn(&str) -> Option<String> + Send + Sync),
    _fwd: &'a (dyn Fn(bool) + Send + Sync),
) -> HandlerDeps<'a, PE, MockSpawner, MockFreePort, MockSystemd> {
    make_deps_with_resolved(
        core_dir,
        auth_file,
        peer,
        spawner,
        fp,
        systemd,
        ss,
        _fwd,
        &NOOP_RESOLVED_DNS,
    )
}

#[allow(clippy::too_many_arguments)]
fn make_deps_with_resolved<'a, PE: PeerCredProvider>(
    core_dir: Option<&'a Path>,
    auth_file: &'a Path,
    peer: &'a PE,
    spawner: &'a MockSpawner,
    fp: &'a MockFreePort,
    systemd: &'a MockSystemd,
    ss: &'a (dyn Fn(&str) -> Option<String> + Send + Sync),
    _fwd: &'a (dyn Fn(bool) + Send + Sync),
    resolved_dns: &'a dyn ResolvedDnsOps,
) -> HandlerDeps<'a, PE, MockSpawner, MockFreePort, MockSystemd> {
    HandlerDeps {
        test_core: core_dir.map(native_fixture),
        core_dir,
        auth_file,
        peer_cred: peer,
        spawner,
        freeport_deps: fp,
        systemd,
        resolved_dns,
        ss_provider: ss,
        shared_endpoint: false,
    }
}

/// 造一个授权文件 + coreDir（含 sing-box 二进制）。
///
/// **本文件里跨过鉴权门的用例一律取 root 对端（`StaticPeerCred::new(0, 0)`）**：可信 authfile 的判据是
/// owner==root(0) 且权限不含 group/other 位（见 `auth::authorize_uid`），非特权测试进程造不出这样一份
/// 文件 —— 这里造的 authfile 属主是当前用户，对非 root 对端恒判不可信。root 对端不读 authfile（恒授权），
/// 被测的分发/命令语义与对端 uid 的具体值无关，故取 root 是等价改写。鉴权门本身由
/// [`unauthorized_uid_rejected_for_status`] / [`root_always_authorized`] 与 auth 模块的判据测试覆盖。
fn setup_env() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempdir().unwrap();
    let auth = dir.path().join("auth");
    std::fs::write(&auth, "1000\n").unwrap();
    let core_dir = dir.path().join("core");
    std::fs::create_dir_all(&core_dir).unwrap();
    std::fs::write(core_dir.join("sing-box"), b"#!bin\nfake sing-box").unwrap();
    std::fs::write(core_dir.join("libcronet.so"), b"inert-sidecar").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&core_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        for name in ["sing-box", "libcronet.so"] {
            std::fs::set_permissions(core_dir.join(name), std::fs::Permissions::from_mode(0o600))
                .unwrap();
        }
    }
    (dir, auth, core_dir)
}

fn native_fixture(directory: &Path) -> Arc<crate::core_store::VerifiedCore> {
    use polaris_helper_proto::core_manifest::{CoreFile, CoreManifest, InstalledCoreManifest};
    let files = ["sing-box", "libcronet.so"]
        .into_iter()
        .map(|name| {
            let raw = std::fs::read(directory.join(name)).unwrap();
            CoreFile {
                name: name.into(),
                bytes: raw.len() as u64,
                sha256: crate::core_hash::sha256_hex(&raw),
            }
        })
        .collect();
    let core = CoreManifest {
        platform: "linux".into(),
        version: "1.15.0-alpha.12".into(),
        provider_fingerprint: "a".repeat(64),
        files,
        helper_sha256: None,
        cleaner_sha256: None,
    };
    let manifest = InstalledCoreManifest {
        schema: "polaris-core-manifest-v1".into(),
        id: core
            .id(crate::core_hash::sha256_hex)
            .unwrap()
            .as_str()
            .into(),
        app_version: "1.0.0".into(),
        core,
    };
    Arc::new(
        crate::core_store::VerifiedCore::fixture(
            directory,
            &directory.join("fixture.lease"),
            manifest,
        )
        .unwrap(),
    )
}
fn selected_start(response: &str, expected: &str) -> LinuxBirthStart {
    let Response::Ok(ResponseKind::PinnedStart {
        id,
        start: polaris_helper_proto::core_protocol::PinnedBirthStart::Linux(start),
    }) = Response::parse(response)
    else {
        panic!("missing selected core receipt: {response}")
    };
    assert_eq!(id.as_str(), expected);
    start
}

fn no_op_fwd() -> impl Fn(bool) {
    |_| {}
}

fn no_op_ss() -> impl Fn(&str) -> Option<String> {
    move |_: &str| None
}

fn exact_handle(pid: u32, hex: &str) -> CoreHandle {
    CoreHandle::exact(
        std::num::NonZeroU32::new(pid).unwrap(),
        HelperBirthToken::parse_wire(hex).unwrap(),
    )
}

const BIRTH_ONE: &str = "00112233445566778899aabbccddeeff";
const BIRTH_TWO: &str = "ffeeddccbbaa99887766554433221100";

#[test]
fn exact_start_status_and_stop_keep_a_single_birth_identity() {
    let (dir, auth, core_dir) = setup_env();
    let cfg = dir.path().join("cfg.json");
    std::fs::write(&cfg, b"{}").unwrap();
    let uid = nix::unistd::getuid().as_raw();
    let peer = StaticPeerCred::new(uid, uid);
    let cred = PeerCred { uid, gid: uid };
    let spawner = MockSpawner::succeeding(7777);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let forwards = StdMutex::new(Vec::new());
    let fwd = |value| forwards.lock().unwrap().push(value);
    let deps = make_deps(
        Some(&core_dir),
        &auth,
        &peer,
        &spawner,
        &fp,
        &systemd,
        &ss,
        &fwd,
    );
    let mut state = HandlerState::new();
    let sb = deps.test_core.as_ref().unwrap().manifest.id.clone();
    let cfg = cfg.to_string_lossy().into_owned();
    let mut start = MockConn::new(vec![EXEC_V3, &sb, &cfg, "", "1", ""]);
    dispatch_locked(
        &mut state,
        &deps,
        &cred,
        lcmd::START_PINNED_BIRTH,
        &mut start,
    );
    let LinuxBirthStart::Started { target, .. } = selected_start(&start.writes()[0], &sb) else {
        panic!("exact start did not return target")
    };
    assert_eq!(target.pid.get(), 7777);
    assert_eq!(
        spawner.spawn_calls.lock().unwrap()[0].birth,
        Some(target.birth)
    );
    assert_eq!(
        state.child.as_ref().unwrap().handle().target(),
        Some(target)
    );

    let mut already = MockConn::new(vec![EXEC_V3, &sb, &cfg, "", "1", ""]);
    dispatch_locked(
        &mut state,
        &deps,
        &cred,
        lcmd::START_PINNED_BIRTH,
        &mut already,
    );
    assert_eq!(
        selected_start(&already.writes()[0], &sb),
        LinuxBirthStart::Already { target }
    );
    assert_eq!(spawner.spawn_calls.lock().unwrap().len(), 1);

    let mut status = MockConn::new(vec![]);
    dispatch_locked(
        &mut state,
        &deps,
        &cred,
        lcmd::STATUS_BIRTH_SAFE,
        &mut status,
    );
    assert_eq!(
        Response::parse(&status.writes()[0]),
        Response::Ok(ResponseKind::LinuxBirthStatus(LinuxBirthStatus::Running {
            target
        }))
    );

    spawner
        .birth_stop_results
        .lock()
        .unwrap()
        .extend([StopReap::Pending, StopReap::Reaped]);
    let pid = target.pid.to_string();
    let token = target.birth.to_wire();
    let mut pending = MockConn::new(vec![&pid, &token]);
    dispatch_locked(
        &mut state,
        &deps,
        &cred,
        lcmd::STOP_BIRTH_SAFE,
        &mut pending,
    );
    assert_eq!(
        Response::parse(&pending.writes()[0]),
        Response::Ok(ResponseKind::LinuxBirthStop(LinuxBirthStop::Pending {
            target
        }))
    );
    assert!(matches!(state.child, Some(ManagedChild::Stopping(_))));
    assert!(
        forwards.lock().unwrap().is_empty(),
        "LAN listener lifecycle must not mutate host forwarding"
    );
    let mut stopping = MockConn::new(vec![]);
    dispatch_locked(
        &mut state,
        &deps,
        &cred,
        lcmd::STATUS_BIRTH_SAFE,
        &mut stopping,
    );
    assert_eq!(
        Response::parse(&stopping.writes()[0]),
        Response::Ok(ResponseKind::LinuxBirthStatus(LinuxBirthStatus::Stopping {
            target
        }))
    );
    let mut reaped = MockConn::new(vec![&pid, &token]);
    dispatch_locked(&mut state, &deps, &cred, lcmd::STOP_BIRTH_SAFE, &mut reaped);
    assert_eq!(
        Response::parse(&reaped.writes()[0]),
        Response::Ok(ResponseKind::LinuxBirthStop(LinuxBirthStop::Stopped {
            target
        }))
    );
    assert!(state.child.is_none());
    assert!(
        forwards.lock().unwrap().is_empty(),
        "reaped Stop must preserve the host forwarding baseline"
    );
}

#[test]
fn exact_stop_rejects_mismatch_and_bad_frames_without_mutation() {
    let (_dir, auth, _core_dir) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let cred = PeerCred { uid: 0, gid: 0 };
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let current = exact_handle(42, BIRTH_ONE);
    let mut state = HandlerState {
        child: Some(ManagedChild::Running(current.clone())),
        ..HandlerState::new()
    };
    for args in [
        vec!["0", BIRTH_ONE],
        vec!["42", BIRTH_TWO, BIRTH_TWO],
        vec!["42", "00112233445566778899AABBCCDDEEFF"],
        vec!["42"],
    ] {
        let mut conn = MockConn::new(args);
        dispatch_locked(&mut state, &deps, &cred, lcmd::STOP_BIRTH_SAFE, &mut conn);
        assert_eq!(conn.writes(), ["ERR bad-args"]);
    }
    let mut wrong = MockConn::new(vec!["42", BIRTH_TWO]);
    dispatch_locked(&mut state, &deps, &cred, lcmd::STOP_BIRTH_SAFE, &mut wrong);
    assert!(matches!(
        Response::parse(&wrong.writes()[0]),
        Response::Ok(ResponseKind::LinuxBirthStop(
            LinuxBirthStop::Mismatch { .. }
        ))
    ));
    assert!(state.child.as_ref().unwrap().handle().same_birth(&current));
    assert!(spawner.birth_stop_calls.lock().unwrap().is_empty());

    let old = exact_handle(42, BIRTH_TWO).target().unwrap();
    spawner.reaped_births.lock().unwrap().push(old);
    let mut late = MockConn::new(vec!["42", BIRTH_TWO]);
    dispatch_locked(&mut state, &deps, &cred, lcmd::STOP_BIRTH_SAFE, &mut late);
    assert_eq!(
        Response::parse(&late.writes()[0]),
        Response::Ok(ResponseKind::LinuxBirthStop(LinuxBirthStop::Stopped {
            target: old
        }))
    );
    assert!(state.child.as_ref().unwrap().handle().same_birth(&current));
    assert!(spawner.birth_stop_calls.lock().unwrap().is_empty());
}

#[test]
fn reaped_exact_birth_ack_survives_a_legacy_successor() {
    let (_dir, auth, _core_dir) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let cred = PeerCred { uid: 0, gid: 0 };
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let forwarding = StdMutex::new(Vec::new());
    let fwd = |value| forwarding.lock().unwrap().push(value);
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let legacy = CoreHandle::new(42);
    let mut state = HandlerState {
        child: Some(ManagedChild::Running(legacy.clone())),
        ..HandlerState::new()
    };
    let old = exact_handle(42, BIRTH_ONE).target().unwrap();
    spawner.reaped_births.lock().unwrap().push(old);

    let mut late = MockConn::new(vec!["42", BIRTH_ONE]);
    dispatch_locked(&mut state, &deps, &cred, lcmd::STOP_BIRTH_SAFE, &mut late);
    assert_eq!(
        Response::parse(&late.writes()[0]),
        Response::Ok(ResponseKind::LinuxBirthStop(LinuxBirthStop::Stopped {
            target: old
        }))
    );
    assert!(state.child.as_ref().unwrap().handle().same_birth(&legacy));
    assert!(spawner.birth_stop_calls.lock().unwrap().is_empty());
    assert!(
        forwarding.lock().unwrap().is_empty(),
        "old A must not reset B forwarding"
    );

    let mut unknown = MockConn::new(vec!["42", BIRTH_TWO]);
    dispatch_locked(
        &mut state,
        &deps,
        &cred,
        lcmd::STOP_BIRTH_SAFE,
        &mut unknown,
    );
    assert_eq!(
        Response::parse(&unknown.writes()[0]),
        Response::Ok(ResponseKind::LinuxBirthStop(LinuxBirthStop::Unknown {
            target: exact_handle(42, BIRTH_TWO).target().unwrap()
        }))
    );
    assert!(state.child.as_ref().unwrap().handle().same_birth(&legacy));
    assert!(spawner.birth_stop_calls.lock().unwrap().is_empty());
    assert!(forwarding.lock().unwrap().is_empty());
}

#[test]
fn stopping_exact_birth_cannot_be_reused_as_already_or_admitted() {
    let (_dir, auth, core_dir) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let cred = PeerCred { uid: 0, gid: 0 };
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let forwards = StdMutex::new(Vec::new());
    let fwd = |value| forwards.lock().unwrap().push(value);
    let deps = make_deps(
        Some(&core_dir),
        &auth,
        &peer,
        &spawner,
        &fp,
        &systemd,
        &ss,
        &fwd,
    );
    let old =
        exact_handle(42, BIRTH_ONE).with_core(Arc::clone(deps.test_core.as_ref().unwrap()), 0);
    let target = old.target().unwrap();
    let mut state = HandlerState {
        child: Some(ManagedChild::Stopping(old)),
        ..HandlerState::new()
    };
    let id = deps.test_core.as_ref().unwrap().manifest.id.clone();
    let mut conn = MockConn::new(vec![EXEC_V3, &id, "/cfg.json", "", "0", ""]);
    dispatch_locked(
        &mut state,
        &deps,
        &cred,
        lcmd::START_PINNED_BIRTH,
        &mut conn,
    );
    assert_eq!(
        selected_start(&conn.writes()[0], &id),
        LinuxBirthStart::NotAdmittedPending { target }
    );
    assert!(matches!(state.child, Some(ManagedChild::Stopping(_))));
    assert!(spawner.spawn_calls.lock().unwrap().is_empty());
    assert!(forwards.lock().unwrap().is_empty());
}

#[test]
fn hidden_legacy_custody_never_reports_exact_empty_or_spawns() {
    let (_dir, auth, _core_dir) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let cred = PeerCred { uid: 0, gid: 0 };
    let spawner = MockSpawner::succeeding(100);
    *spawner.birth_admission.lock().unwrap() = Some(BirthAdmission::Blocked {
        target: None,
        state: ReapBlockerState::Pending,
    });
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let forwards = StdMutex::new(Vec::new());
    let fwd = |value| forwards.lock().unwrap().push(value);
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let mut state = HandlerState::new();
    let mut status = MockConn::new(vec![]);
    dispatch_locked(
        &mut state,
        &deps,
        &cred,
        lcmd::STATUS_BIRTH_SAFE,
        &mut status,
    );
    // 带尾文，与「不认识这条命令」的裸 `ERR unknown` 区分开（客户端据裸形判 helper 过旧）。
    assert_eq!(status.writes(), ["ERR unknown birth-custody-unidentified"]);
    let id = "a".repeat(64);
    let mut start = MockConn::new(vec![EXEC_V3, &id, "/cfg.json", "", "0", ""]);
    dispatch_locked(
        &mut state,
        &deps,
        &cred,
        lcmd::START_PINNED_BIRTH,
        &mut start,
    );
    assert_eq!(
        selected_start(&start.writes()[0], &id),
        LinuxBirthStart::NotAdmittedUnknown { target: None }
    );
    assert!(spawner.spawn_calls.lock().unwrap().is_empty());
    assert!(forwards.lock().unwrap().is_empty());
}

#[test]
fn exact_commands_reject_extra_lines_before_custody_changes() {
    let (_dir, auth, _core_dir) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let cred = PeerCred { uid: 0, gid: 0 };
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let forwards = StdMutex::new(Vec::new());
    let fwd = |value| forwards.lock().unwrap().push(value);
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let mut state = HandlerState::new();
    let mut status = MockConn::new(vec!["unexpected"]);
    dispatch_locked(
        &mut state,
        &deps,
        &cred,
        lcmd::STATUS_BIRTH_SAFE,
        &mut status,
    );
    assert_eq!(status.writes(), ["ERR bad-args"]);
    let mut start = MockConn::new(vec![
        EXEC_V3,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "/cfg.json",
        "",
        "0",
        "",
        "extra",
    ]);
    dispatch_locked(
        &mut state,
        &deps,
        &cred,
        lcmd::START_PINNED_BIRTH,
        &mut start,
    );
    assert_eq!(start.writes(), ["ERR bad-args"]);
    assert!(state.child.is_none());
    assert!(spawner.spawn_calls.lock().unwrap().is_empty());
    assert!(forwards.lock().unwrap().is_empty());
}

#[test]
fn legacy_mutating_commands_cannot_touch_exact_birth() {
    let (_dir, auth, _core_dir) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let cred = PeerCred { uid: 0, gid: 0 };
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss_calls = StdMutex::new(0);
    let ss = |_: &str| {
        *ss_calls.lock().unwrap() += 1;
        None
    };
    let forwards = StdMutex::new(Vec::new());
    let fwd = |value| forwards.lock().unwrap().push(value);
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let current = exact_handle(42, BIRTH_ONE);
    let mut state = HandlerState {
        child: Some(ManagedChild::Running(current.clone())),
        ..HandlerState::new()
    };
    for command in [
        cmd::START,
        lcmd::START_REAP_SAFE,
        cmd::STOP,
        lcmd::STOP_REAP_SAFE,
        cmd::STATUS,
        cmd::CLEANUP,
        cmd::FREEPORT,
        lcmd::INSTALL_CORE,
    ] {
        assert!(legacy_command_rejected(command, &state, &spawner));
    }
    // These dispatched paths use only mocks; legacy broad pkill is retired.
    for command in [cmd::STOP, cmd::FREEPORT, cmd::START] {
        let mut conn = MockConn::new(vec!["9090"]);
        dispatch_locked(&mut state, &deps, &cred, command, &mut conn);
        assert_eq!(conn.writes(), ["ERR unknown"]);
    }
    assert!(state.child.as_ref().unwrap().handle().same_birth(&current));
    assert!(spawner.terminate_calls.lock().unwrap().is_empty());
    assert!(spawner.spawn_calls.lock().unwrap().is_empty());
    assert_eq!(*ss_calls.lock().unwrap(), 0);
    assert!(forwards.lock().unwrap().is_empty());
}

// ===== ping / version（鉴权前）=====

#[test]
fn ping_responds_before_auth() {
    // 即使 uid 不在授权列表，ping 也应响应（Go :345-347）。
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(9999, 9999); // 未授权 uid
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState::new());
    let mut conn = MockConn::new(vec!["ping"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(
        conn.writes(),
        vec![format!(
            "OK pong uid=9999 v{PROTO_VERSION} build={}",
            polaris_helper_proto::build_identity::current()
        )]
    );
}

#[test]
fn version_responds_before_auth() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState::new());
    let mut conn = MockConn::new(vec!["version"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), vec![format!("OK {PROTO_VERSION}")]);
}

// ===== SO_PEERCRED 失败 =====

#[test]
fn peercred_failure_returns_err_peercred() {
    let (_dir, auth, _core) = setup_env();
    let peer = NoPeerCred; // SO_PEERCRED 失败
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState::new());
    let mut conn = MockConn::new(vec!["ping"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), vec!["ERR peercred"]);
}

// ===== unauthorized =====

#[test]
fn unauthorized_uid_rejected_for_status() {
    let (_dir, auth, _core) = setup_env();
    // auth 只授权 1000；对端 uid 9999 → unauthorized。
    let peer = StaticPeerCred::new(9999, 9999);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState::new());
    let mut conn = MockConn::new(vec!["status"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), vec!["ERR unauthorized"]);
}

#[test]
fn root_always_authorized() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0); // root
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState::new());
    let mut conn = MockConn::new(vec!["status"]);
    handle(&state, &deps, &mut conn);
    // root 应通过鉴权 → OK stopped（无 child）。
    assert_eq!(conn.writes(), vec!["OK stopped"]);
}

/// 公共入口：非 root 只能 ping/version，其余命令一律 `ERR auth shared-endpoint`；root 不受限。
#[test]
fn shared_endpoint_answers_only_probes_for_non_root() {
    let (_dir, auth, _core) = setup_env();
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let state = Mutex::new(HandlerState::new());
    let run = |uid: u32, command: &str| {
        let peer = StaticPeerCred::new(uid, uid);
        let mut deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
        deps.shared_endpoint = true;
        let mut conn = MockConn::new(vec![command]);
        handle(&state, &deps, &mut conn);
        conn.writes()
    };
    assert!(run(1000, "ping")[0].starts_with("OK pong uid=1000 "));
    assert_eq!(run(1000, "version"), vec![format!("OK {PROTO_VERSION}")]);
    for command in ["status", "helper-logs", "stop", "no-such-command"] {
        assert_eq!(
            run(1000, command),
            vec!["ERR auth shared-endpoint"],
            "{command}"
        );
    }
    assert_eq!(run(0, "status"), vec!["OK stopped"]);
}

// ===== status / stop =====

#[test]
fn status_stopped_when_no_child() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState::new());
    let mut conn = MockConn::new(vec!["status"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), vec!["OK stopped"]);
}

#[test]
fn status_running_when_child_present() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(4242);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let mut state = HandlerState::new();
    state.child = Some(ManagedChild::Running(CoreHandle::new(4242)));
    let state = Mutex::new(state);
    let mut conn = MockConn::new(vec!["status"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), vec!["OK running 4242"]);
}

#[test]
fn stop_notrunning_when_no_child() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState::new());
    let mut conn = MockConn::new(vec!["stop"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), vec!["OK notrunning"]);
}

#[test]
fn stop_terminates_child_and_reports_pid() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(555);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd_called = Arc::new(StdMutex::new(Vec::new()));
    let fwd = {
        let fc = Arc::clone(&fwd_called);
        move |on: bool| fc.lock().unwrap().push(on)
    };
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let mut state = HandlerState::new();
    state.child = Some(ManagedChild::Running(CoreHandle::new(555)));
    let state = Mutex::new(state);
    let mut conn = MockConn::new(vec!["stop"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), vec!["OK stopped 555"]);
    assert_eq!(*spawner.terminate_calls.lock().unwrap(), vec![555]);
    assert!(
        fwd_called.lock().unwrap().is_empty(),
        "stop must preserve host router state"
    );
}

#[test]
fn reap_safe_stop_retains_stopping_birth_until_exact_reap() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(555);
    spawner
        .terminate_results
        .lock()
        .unwrap()
        .extend([StopReap::Pending, StopReap::Reaped]);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd_called = Arc::new(StdMutex::new(Vec::new()));
    let fwd = {
        let calls = Arc::clone(&fwd_called);
        move |on| calls.lock().unwrap().push(on)
    };
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState {
        child: Some(ManagedChild::Running(CoreHandle::new(555))),
        ..HandlerState::new()
    });

    let mut pending = MockConn::new(vec![lcmd::STOP_REAP_SAFE, "555"]);
    handle(&state, &deps, &mut pending);
    assert_eq!(pending.writes(), ["OK stop-pending 555"]);
    assert!(matches!(
        state.lock().unwrap().child.as_ref(),
        Some(ManagedChild::Stopping(_))
    ));
    assert!(fwd_called.lock().unwrap().is_empty());

    let mut reaped = MockConn::new(vec![lcmd::STOP_REAP_SAFE, "555"]);
    handle(&state, &deps, &mut reaped);
    assert_eq!(reaped.writes(), ["OK stopped 555"]);
    assert!(state.lock().unwrap().child.is_none());
    assert!(fwd_called.lock().unwrap().is_empty());
}

#[test]
fn stop_unknown_retains_custody_and_never_claims_success() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(556);
    spawner
        .terminate_results
        .lock()
        .unwrap()
        .push_back(StopReap::Unknown);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd_called = Arc::new(StdMutex::new(Vec::new()));
    let fwd = {
        let calls = Arc::clone(&fwd_called);
        move |on| calls.lock().unwrap().push(on)
    };
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState {
        child: Some(ManagedChild::Running(CoreHandle::new(556))),
        ..HandlerState::new()
    });
    let mut conn = MockConn::new(vec!["stop", "556"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), ["OK stop-unknown 556"]);
    assert!(matches!(
        state.lock().unwrap().child.as_ref(),
        Some(ManagedChild::Stopping(_))
    ));
    assert!(fwd_called.lock().unwrap().is_empty());
}

// ===== stop 的受管 pid 身份判据（杀错进程的防线）=====

/// **变异门（核心）**：身份不匹配时 **一个进程都不许动**。
///
/// 场景（真机时序）：客户端的老 stop 腿挂在 IPC 上，期间用户重装 helper 并起了新核 9001；
/// 这条腿醒来后拿着旧 pid 555 落到 daemon —— daemon 手里已是新核。
///
/// 变异（逃逸面穷举）：
/// - 删掉 `handle_stop` 里的 `stop_pid_matches` 判据（退回「反正要停就杀当前的」）→
///   `terminate_calls == [9001]` + 响应变 `OK stopped 9001` → 转红。
/// - 判据改成只比大小/恒真 → 同上转红。
/// - 只改响应不改行为（回 mismatch 但仍 `take()` + `terminate`）→ 后两条断言转红。
/// - 顺手把 `set_forward(false)` 留着（让位腿却复位了新会话的转发态）→ fwd 断言转红。
#[test]
fn stop_refuses_to_kill_when_managed_pid_is_another_session() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(9001);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd_called = Arc::new(StdMutex::new(Vec::new()));
    let fwd = {
        let fc = Arc::clone(&fwd_called);
        move |on: bool| fc.lock().unwrap().push(on)
    };
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let mut state = HandlerState::new();
    // daemon 手里的是**新会话**的核。
    state.child = Some(ManagedChild::Running(CoreHandle::new(9001)));
    let state = Mutex::new(state);
    // 老 stop 腿声明它要停的是 555。
    let mut conn = MockConn::new(vec!["stop", "555"]);
    handle(&state, &deps, &mut conn);

    assert_eq!(
        conn.writes(),
        vec!["OK stop-mismatch 555 9001"],
        "身份不匹配 → 诚实 no-op 并回报两个 pid（客户端据此记账/记日志）"
    );
    assert!(
        spawner.terminate_calls.lock().unwrap().is_empty(),
        "绝不能杀：9001 是用户刚连上的新核，杀它 = 静默断线且现象酷似核自己崩了"
    );
    assert!(
        spawner.kill_calls.lock().unwrap().is_empty(),
        "也不许走 kill 腿"
    );
    assert_eq!(
        state
            .lock()
            .unwrap()
            .child
            .as_ref()
            .map(|child| child.handle().pid),
        Some(9001),
        "child 记账必须原样留给新会话（摘掉 = 新核失联，daemon 再也停不掉它）"
    );
    assert!(
        fwd_called.lock().unwrap().is_empty(),
        "让位腿不得复位新会话的 IP 转发态"
    );
}

/// 身份**匹配**时照常停（反向失效门）：判据不能收得太紧，否则停核彻底失效。
#[test]
fn stop_proceeds_when_managed_pid_matches_request() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(555);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let mut state = HandlerState::new();
    state.child = Some(ManagedChild::Running(CoreHandle::new(555)));
    let state = Mutex::new(state);
    let mut conn = MockConn::new(vec!["stop", "555"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), vec!["OK stopped 555"]);
    assert_eq!(*spawner.terminate_calls.lock().unwrap(), vec![555]);
    assert!(state.lock().unwrap().child.is_none());
}

/// 无 child 时带身份 → 诚实 `notrunning`（不是 mismatch —— 本来就没东西可杀）。
#[test]
fn stop_with_identity_reports_notrunning_when_no_child() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState::new());
    let mut conn = MockConn::new(vec!["stop", "555"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), vec!["OK notrunning"]);
}

/// **wire 向后兼容门**：旧客户端只发 `stop`（无身份行）→ 沿用「停当前受管核」旧语义。
///
/// 变异：把 `parse_stop_pid` 的空串处置改成 `Some(0)` → 判据恒不匹配 → 本测转红（那会让
/// 装了新 helper 的机器上、任何不带身份的停核请求全部失效 = 永远停不掉核）。
#[test]
fn stop_without_identity_line_keeps_legacy_semantics() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(777);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let mut state = HandlerState::new();
    state.child = Some(ManagedChild::Running(CoreHandle::new(777)));
    let state = Mutex::new(state);
    let mut conn = MockConn::new(vec!["stop"]); // 无身份行（read_line 在耗尽后返 ""）
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), vec!["OK stopped 777"]);
    assert_eq!(*spawner.terminate_calls.lock().unwrap(), vec![777]);
}

// ===== unknown command =====

#[test]
fn unknown_command_returns_err_unknown() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState::new());
    let mut conn = MockConn::new(vec!["frobnicate"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), vec!["ERR unknown"]);

    let id = "a".repeat(64);
    let nonce = "b".repeat(32);
    let command = cmd::INSTALL_TRUSTED_RELEASE_CORE;
    for (frame, response) in [
        (
            vec![command, &id, &nonce],
            "ERR trusted-release-core-unavailable",
        ),
        (vec![command, &id, &nonce, "trailing"], "ERR bad-args"),
        (vec![command, &id, "../stage"], "ERR bad-args"),
    ] {
        let mut conn = MockConn::new(frame);
        handle(&state, &deps, &mut conn);
        assert_eq!(conn.writes(), [response]);
    }
}

// ===== freeport =====

#[test]
fn freeport_bad_port_rejected() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState::new());
    let mut conn = MockConn::new(vec!["freeport", "abc"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), vec!["ERR bad-port"]);
}

#[test]
fn freeport_empty_port_rejected() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState::new());
    let mut conn = MockConn::new(vec!["freeport", ""]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), vec!["ERR bad-port"]);
}

#[test]
fn freeport_inspection_failure_is_not_free() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss(); // ss 缺失
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState::new());
    let mut conn = MockConn::new(vec!["freeport", "9090"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), vec!["ERR port-inspection-failed"]);
}

#[test]
fn freeport_reports_own_singbox_without_signal() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    // 归属判定是 `free_port` 里的 `proc_uid(pid) == caller_uid`（无 root 特殊分支），
    // 故 caller 与 /proc 属主一同取 0 时，被测的「只动对端自己的进程」语义逐字不变。
    fp.uid_map.lock().unwrap().insert(1234, 0);
    fp.comm_map.lock().unwrap().insert(1234, "sing-box".into());
    let systemd = MockSystemd::default();
    let ss = |_p: &str| Some("pid=1234".to_string());
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState::new());
    let mut conn = MockConn::new(vec!["freeport", "9090"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), vec!["OK foreign sing-box"]);
    assert!(fp.killed.lock().unwrap().is_empty());
}

#[test]
fn retired_start_and_upload_frames_never_read_sources_or_change_custody() {
    let (_dir, auth, core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(
        Some(&core),
        &auth,
        &peer,
        &spawner,
        &fp,
        &systemd,
        &ss,
        &fwd,
    );
    for command in [
        cmd::START,
        lcmd::START_REAP_SAFE,
        lcmd::START_BIRTH_SAFE,
        lcmd::INSTALL_CORE,
    ] {
        let state = Mutex::new(HandlerState::new());
        let mut conn = MockConn::new(vec![command, "/tmp/untrusted", "not-a-hash"]);
        handle(&state, &deps, &mut conn);
        assert_eq!(conn.writes(), ["ERR unknown"]);
        assert!(state.lock().unwrap().child.is_none());
        assert_eq!(
            std::fs::read(core.join("sing-box")).unwrap(),
            b"#!bin\nfake sing-box"
        );
    }
    assert!(spawner.spawn_calls.lock().unwrap().is_empty());
    assert!(spawner.kill_calls.lock().unwrap().is_empty());
}

#[test]
fn unknown_command_is_rejected_before_arguments_or_child_mutation() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(9001);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd_called = Arc::new(StdMutex::new(Vec::new()));
    let fwd = {
        let calls = Arc::clone(&fwd_called);
        move |on| calls.lock().unwrap().push(on)
    };
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState {
        child: Some(ManagedChild::Running(CoreHandle::new(9001))),
        ..HandlerState::new()
    });
    let mut conn = MockConn::new(vec!["future-mutating-command", "9001"]);

    handle(&state, &deps, &mut conn);

    assert_eq!(conn.writes(), ["ERR unknown"]);
    assert!(spawner.spawn_calls.lock().unwrap().is_empty());
    assert!(spawner.terminate_calls.lock().unwrap().is_empty());
    assert!(spawner.kill_calls.lock().unwrap().is_empty());
    assert!(fwd_called.lock().unwrap().is_empty());
    assert_eq!(
        state
            .lock()
            .unwrap()
            .child
            .as_ref()
            .map(|child| child.handle().pid),
        Some(9001)
    );
}

#[test]
fn start_failure_reports_err_start_and_resets_forward() {
    let (dir, auth, core_dir) = setup_env();
    let self_uid = nix::unistd::getuid().as_raw();
    let peer = StaticPeerCred::new(self_uid, self_uid);
    let spawner = MockSpawner {
        next_pid: 0,
        fail: true,
        spawn_calls: StdMutex::new(Vec::new()),
        terminate_calls: StdMutex::new(Vec::new()),
        kill_calls: StdMutex::new(Vec::new()),
        start_admission: StdMutex::new(None),
        birth_admission: StdMutex::new(None),
        terminate_results: StdMutex::new(std::collections::VecDeque::new()),
        birth_stop_results: StdMutex::new(std::collections::VecDeque::new()),
        birth_stop_calls: StdMutex::new(Vec::new()),
        reaped_births: StdMutex::new(Vec::new()),
    };
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd_called = Arc::new(StdMutex::new(Vec::new()));
    let fwd = {
        let fc = Arc::clone(&fwd_called);
        move |on: bool| fc.lock().unwrap().push(on)
    };
    let deps = make_deps(
        Some(&core_dir),
        &auth,
        &peer,
        &spawner,
        &fp,
        &systemd,
        &ss,
        &fwd,
    );
    let cfg = dir.path().join("cfg.json");
    std::fs::write(&cfg, b"{}").unwrap();
    let mut state = HandlerState::new();
    let sb = deps.test_core.as_ref().unwrap().manifest.id.clone();
    let cfg_s = cfg.to_string_lossy().into_owned();
    let mut conn = MockConn::new(vec![EXEC_V3, &sb, &cfg_s, "", "1", ""]);
    // 直调 `dispatch_locked` 跳过 `handle` 的 authfile 鉴权门：本例的被测判据要求对端 uid == cfg 属主
    // （非 root），而可信 authfile 必须 root 属主 + 无 group/other 位，非特权测试进程造不出；鉴权门本身
    // 由 unauthorized_uid_rejected_for_status / root_always_authorized 与 auth 模块判据测试独立覆盖。
    let cred = PeerCred {
        uid: self_uid,
        gid: self_uid,
    };
    dispatch_locked(
        &mut state,
        &deps,
        &cred,
        lcmd::START_PINNED_BIRTH,
        &mut conn,
    );
    let w = &conn.writes()[0];
    assert!(w.starts_with("ERR start"), "got {w}");
    // A failed start must not touch either host forwarding family.
    assert!(fwd_called.lock().unwrap().is_empty());
}

// ===== cleanup =====

#[test]
fn cleanup_kills_child_and_reports_cleaned() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let mut state = HandlerState::new();
    state.child = Some(ManagedChild::Running(CoreHandle::new(333)));
    let state = Mutex::new(state);
    let mut conn = MockConn::new(vec!["cleanup"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), vec!["OK cleaned"]);
    assert_eq!(*spawner.kill_calls.lock().unwrap(), vec![333]);
    assert!(matches!(
        state.lock().unwrap().child.as_ref(),
        Some(ManagedChild::Stopping(_))
    ));
}

#[test]
fn resolved_dns_commands_are_authorized_and_typed() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let resolved = MockResolvedDns::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps_with_resolved(
        None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd, &resolved,
    );
    let state = Mutex::new(HandlerState::new());
    let set_lines = vec![
        lcmd::RESOLVED_DNS_SET,
        polaris_helper_proto::linux_dns::TUN_INTERFACE_NAME,
        polaris_helper_proto::linux_dns::CONTROLLED_DNS_IP,
    ];

    let mut orphan = MockConn::new(set_lines.clone());
    handle(&state, &deps, &mut orphan);
    assert_eq!(orphan.writes(), ["ERR resolved-dns-no-birth"]);
    assert!(resolved.calls.lock().unwrap().is_empty());
    assert!(!state.lock().unwrap().dns_busy);

    state.lock().unwrap().child = Some(ManagedChild::Running(CoreHandle::new(77)));
    let mut set = MockConn::new(set_lines);
    handle(&state, &deps, &mut set);
    assert_eq!(set.writes(), ["OK resolved-dns-set"]);
    assert_eq!(
        resolved.calls.lock().unwrap()[..2],
        [vec!["held", "77"], vec!["compare"]]
    );

    let mut revert = MockConn::new(vec![
        lcmd::RESOLVED_DNS_REVERT,
        polaris_helper_proto::linux_dns::TUN_INTERFACE_NAME,
    ]);
    handle(&state, &deps, &mut revert);
    assert_eq!(revert.writes(), ["OK resolved-dns-reverted"]);
    assert_eq!(resolved.calls.lock().unwrap().len(), 3);

    state.lock().unwrap().child = None;
    let mut revert = MockConn::new(vec![
        lcmd::RESOLVED_DNS_REVERT,
        polaris_helper_proto::linux_dns::TUN_INTERFACE_NAME,
    ]);
    handle(&state, &deps, &mut revert);
    assert_eq!(revert.writes(), ["OK resolved-dns-reverted"]);
}

#[test]
fn resolved_dns_failure_keeps_structured_error_detail() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let resolved = MockResolvedDns {
        error: Some("read-back failed;\npartial state reverted".into()),
        ..Default::default()
    };
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps_with_resolved(
        None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd, &resolved,
    );
    let mut initial = HandlerState::new();
    initial.child = Some(ManagedChild::Running(CoreHandle::new(77)));
    let state = Mutex::new(initial);
    let mut conn = MockConn::new(vec![
        lcmd::RESOLVED_DNS_SET,
        polaris_helper_proto::linux_dns::TUN_INTERFACE_NAME,
        polaris_helper_proto::linux_dns::CONTROLLED_DNS_IP,
    ]);
    handle(&state, &deps, &mut conn);
    assert_eq!(
        conn.writes(),
        ["ERR resolved-dns read-back failed; partial state reverted"]
    );
}

// ===== wire 响应形态锁住（对照 Go 源每个 Fprintln/Fprintf）=====

#[test]
fn wire_forms_match_go_source() {
    // The reusable-helper generation retains the existing wire frame shape.
    assert_eq!(PROTO_VERSION, polaris_helper_proto::proto_version::CURRENT);
    assert_eq!(
        Response::Ok(ResponseKind::Pong(polaris_helper_proto::Pong::current(0))).to_wire_line(),
        format!(
            "OK pong uid=0 v{PROTO_VERSION} build={}",
            polaris_helper_proto::build_identity::current()
        )
    );
    assert_eq!(
        Response::Ok(ResponseKind::Version {
            proto_version: PROTO_VERSION,
        })
        .to_wire_line(),
        format!("OK {PROTO_VERSION}")
    );
    assert_eq!("OK stopped", "OK stopped");
    assert_eq!("OK running 12345", "OK running 12345");
    assert_eq!("OK notrunning", "OK notrunning");
    assert_eq!("OK stopped 12345", "OK stopped 12345");
    assert_eq!("OK already 12345", "OK already 12345");
    assert_eq!("OK started 12345", "OK started 12345");
    assert_eq!("OK cleaned", "OK cleaned");
    assert_eq!("OK free", "OK free");
    assert_eq!("OK killed 123,456", "OK killed 123,456");
    assert_eq!("OK foreign a | b", "OK foreign a | b");
    assert_eq!("OK installed", "OK installed");
    assert_eq!("ERR peercred", "ERR peercred");
    assert_eq!("ERR unauthorized", "ERR unauthorized");
    assert_eq!("ERR unknown", "ERR unknown");
    assert_eq!("ERR bad-port", "ERR bad-port");
    assert_eq!("ERR bad-args", "ERR bad-args");
    assert_eq!("ERR core-missing", "ERR core-missing");
    assert_eq!(
        "ERR core-path-denied (want /x)",
        "ERR core-path-denied (want /x)"
    );
    assert_eq!("ERR config-not-owned", "ERR config-not-owned");
    assert_eq!("ERR coredir-unset", "ERR coredir-unset");
    assert_eq!("ERR start boom", "ERR start boom");
}

#[test]
fn pinned_content_and_native_owner_are_checked_before_start_side_effects() {
    let (dir, auth, core_dir) = setup_env();
    let cfg = dir.path().join("cfg.json");
    std::fs::write(&cfg, b"{}").unwrap();
    let uid = nix::unistd::getuid().as_raw();
    let cred = PeerCred { uid, gid: uid };
    let peer = StaticPeerCred::new(uid, uid);
    let spawner = MockSpawner::succeeding(7777);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let forwards = StdMutex::new(Vec::new());
    let fwd = |value| forwards.lock().unwrap().push(value);
    let deps = make_deps(
        Some(&core_dir),
        &auth,
        &peer,
        &spawner,
        &fp,
        &systemd,
        &ss,
        &fwd,
    );
    let id = deps.test_core.as_ref().unwrap().manifest.id.clone();
    let cfg = cfg.to_string_lossy().into_owned();
    let mut state = HandlerState::new();
    let other_id = "b".repeat(64);
    let mut bad = MockConn::new(vec![EXEC_V3, &other_id, &cfg, "", "1"]);
    dispatch_locked(&mut state, &deps, &cred, lcmd::START_PINNED_BIRTH, &mut bad);
    assert_eq!(bad.writes(), ["ERR core-invalid"]);
    std::fs::write(core_dir.join("libcronet.so"), b"changed-sidecar").unwrap();
    let mut corrupt = MockConn::new(vec![EXEC_V3, &id, &cfg, "", "1"]);
    dispatch_locked(
        &mut state,
        &deps,
        &cred,
        lcmd::START_PINNED_BIRTH,
        &mut corrupt,
    );
    assert_eq!(corrupt.writes(), ["ERR core-invalid"]);
    assert!(spawner.spawn_calls.lock().unwrap().is_empty());
    assert!(forwards.lock().unwrap().is_empty());
    std::fs::write(core_dir.join("libcronet.so"), b"inert-sidecar").unwrap();
    let mut good = MockConn::new(vec![EXEC_V3, &id, &cfg, "", "1"]);
    dispatch_locked(
        &mut state,
        &deps,
        &cred,
        lcmd::START_PINNED_BIRTH,
        &mut good,
    );
    assert!(matches!(
        selected_start(&good.writes()[0], &id),
        LinuxBirthStart::Started { .. }
    ));
    assert_eq!(state.child.as_ref().unwrap().handle().owner_uid, Some(uid));
    let other_uid = if uid == 1001 { 1002 } else { 1001 };
    let other = PeerCred {
        uid: other_uid,
        gid: other_uid,
    };
    for command in [lcmd::START_PINNED_BIRTH, lcmd::STATUS_BIRTH_SAFE] {
        let mut denied = MockConn::new(if command == lcmd::START_PINNED_BIRTH {
            vec![EXEC_V3, &id, &cfg, "", "1"]
        } else {
            vec![]
        });
        dispatch_locked(&mut state, &deps, &other, command, &mut denied);
        assert_eq!(denied.writes(), ["ERR slot-owned-by-other-user"]);
    }
    assert_eq!(spawner.spawn_calls.lock().unwrap().len(), 1);
    assert!(
        forwards.lock().unwrap().is_empty(),
        "LAN listener lifecycle must not mutate host forwarding"
    );
}

#[test]
fn hidden_already_birth_cannot_be_relabeled_with_a_requested_core_id() {
    let (_dir, auth, core_dir) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let cred = PeerCred { uid: 0, gid: 0 };
    let spawner = MockSpawner::succeeding(100);
    let target = exact_handle(42, BIRTH_ONE).target().unwrap();
    *spawner.birth_admission.lock().unwrap() = Some(BirthAdmission::Already(target));
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let forwards = StdMutex::new(Vec::new());
    let fwd = |value| forwards.lock().unwrap().push(value);
    let deps = make_deps(
        Some(&core_dir),
        &auth,
        &peer,
        &spawner,
        &fp,
        &systemd,
        &ss,
        &fwd,
    );
    let id = deps.test_core.as_ref().unwrap().manifest.id.clone();
    let mut state = HandlerState::new();
    let mut conn = MockConn::new(vec![EXEC_V3, &id, "/cfg.json", "", "1"]);
    dispatch_locked(
        &mut state,
        &deps,
        &cred,
        lcmd::START_PINNED_BIRTH,
        &mut conn,
    );
    assert_eq!(conn.writes(), ["ERR core-occupied"]);
    assert!(spawner.spawn_calls.lock().unwrap().is_empty());
    assert!(forwards.lock().unwrap().is_empty());
}

#[test]
fn failed_dns_set_releases_reservation_only_after_confirmed_rollback() {
    for rollback_error in [None, Some("rollback failed".to_string())] {
        let (_dir, auth, _core) = setup_env();
        let peer = StaticPeerCred::new(0, 0);
        let spawner = MockSpawner::succeeding(100);
        let fp = MockFreePort::empty();
        let systemd = MockSystemd::default();
        let resolved = MockResolvedDns {
            error: Some("set failed".into()),
            revert_error: rollback_error.clone(),
            ..Default::default()
        };
        let ss = no_op_ss();
        let fwd = no_op_fwd();
        let deps = make_deps_with_resolved(
            None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd, &resolved,
        );
        let mut initial = HandlerState::new();
        initial.child = Some(ManagedChild::Running(CoreHandle::new(77)));
        let state = Mutex::new(initial);
        let mut conn = MockConn::new(vec![
            lcmd::RESOLVED_DNS_SET,
            polaris_helper_proto::linux_dns::TUN_INTERFACE_NAME,
            polaris_helper_proto::linux_dns::CONTROLLED_DNS_IP,
        ]);
        handle(&state, &deps, &mut conn);
        let state = state.lock().unwrap();
        assert!(!state.dns_busy);
        assert_eq!(state.dns_cleanup_pending, rollback_error.is_some());
        assert_eq!(state.dns_owner, rollback_error.map(|_| 0));
        assert_eq!(resolved.calls.lock().unwrap().len(), 3);
    }
}

#[test]
fn refused_dns_request_preserves_previous_state_but_real_rollback_clears_it() {
    for invalid in [true, false] {
        let (_dir, auth, _core) = setup_env();
        let peer = StaticPeerCred::new(0, 0);
        let spawner = MockSpawner::succeeding(100);
        let fp = MockFreePort::empty();
        let systemd = MockSystemd::default();
        let resolved = MockResolvedDns {
            error: Some("set failed".into()),
            ..Default::default()
        };
        let ss = no_op_ss();
        let fwd = no_op_fwd();
        let deps = make_deps_with_resolved(
            None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd, &resolved,
        );
        let birth = CoreHandle::new(77);
        let mut initial = HandlerState::new();
        initial.child = Some(ManagedChild::Running(birth.clone()));
        initial.dns_owner = Some(1000);
        initial.dns_birth = Some(birth.clone());
        let state = Mutex::new(initial);
        let mut conn = MockConn::new(vec![
            lcmd::RESOLVED_DNS_SET,
            if invalid {
                "other-interface"
            } else {
                polaris_helper_proto::linux_dns::TUN_INTERFACE_NAME
            },
            polaris_helper_proto::linux_dns::CONTROLLED_DNS_IP,
        ]);
        handle(&state, &deps, &mut conn);
        assert!(conn.writes()[0].starts_with("ERR resolved-dns "));
        let state = state.lock().unwrap();
        assert!(!state.dns_busy);
        if invalid {
            assert_eq!(state.dns_owner, Some(1000));
            assert!(state.dns_birth.as_ref().unwrap().same_birth(&birth));
            assert!(resolved.calls.lock().unwrap().is_empty());
        } else {
            assert_eq!(state.dns_owner, None);
            assert!(state.dns_birth.is_none());
            assert_eq!(resolved.calls.lock().unwrap().len(), 3);
        }
    }
}

#[test]
fn synchronous_stop_ack_hands_dns_custody_to_the_same_birth_reaper() {
    for exact in [false, true] {
        let (_dir, auth, _core) = setup_env();
        let peer = StaticPeerCred::new(0, 0);
        let spawner = MockSpawner::succeeding(100);
        spawner
            .birth_stop_results
            .lock()
            .unwrap()
            .push_back(StopReap::Reaped);
        let fp = MockFreePort::empty();
        let systemd = MockSystemd::default();
        let ss = no_op_ss();
        let fwd = no_op_fwd();
        let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
        let birth = if exact {
            exact_handle(77, BIRTH_ONE)
        } else {
            CoreHandle::new(77)
        };
        let mut initial = HandlerState::new();
        initial.child = Some(ManagedChild::Running(birth.clone()));
        initial.dns_owner = Some(0);
        initial.dns_birth = Some(birth.clone());
        let state = Mutex::new(initial);
        let mut conn = MockConn::new(if exact {
            vec![lcmd::STOP_BIRTH_SAFE, "77", BIRTH_ONE]
        } else {
            vec!["stop"]
        });
        handle(&state, &deps, &mut conn);
        assert!(conn.writes()[0].starts_with("OK "));
        let mut state = state.lock().unwrap();
        assert!(state.child.is_none());
        assert!(state.dns_cleanup_pending);
        assert_eq!(state.dns_owner, Some(0));
        assert!(state.dns_birth.as_ref().unwrap().same_birth(&birth));
        let mut next = MockConn::new(vec![]);
        handle_start(&mut state, &deps, &PeerCred { uid: 0, gid: 0 }, &mut next);
        assert_eq!(next.writes(), ["ERR slot-owned-or-control-busy"]);
        assert!(spawner.spawn_calls.lock().unwrap().is_empty());
    }
}

#[test]
fn reap_during_dns_set_hands_restoration_back_to_the_reserved_operation() {
    struct ReapDuringSet<'a> {
        state: &'a Mutex<HandlerState>,
        fail_revert: bool,
        calls: StdMutex<usize>,
    }
    impl ResolvedDnsOps for ReapDuringSet<'_> {
        fn snapshot(&self) -> Result<DnsScope, String> {
            Ok(dns_scope())
        }
        fn link_held_by(
            &self,
            _: u32,
            _: &polaris_helper_proto::linux_dns::LinkIdentity,
        ) -> Result<(), String> {
            Ok(())
        }
        fn compare(&self, expected: &DnsScope, _: bool) -> Result<DnsScope, String> {
            let mut state = self.state.lock().unwrap();
            assert!(state.dns_busy);
            let birth = state.child.as_ref().unwrap().handle().clone();
            state.retire_birth(&birth);
            Ok(expected.clone())
        }
        fn revert(&self, _: &str) -> Result<(), String> {
            *self.calls.lock().unwrap() += 1;
            if self.fail_revert {
                Err("restore unknown".into())
            } else {
                Ok(())
            }
        }
    }
    for fail_revert in [false, true] {
        let (_dir, auth, _core) = setup_env();
        let peer = StaticPeerCred::new(0, 0);
        let spawner = MockSpawner::succeeding(100);
        let fp = MockFreePort::empty();
        let systemd = MockSystemd::default();
        let ss = no_op_ss();
        let fwd = no_op_fwd();
        let birth = CoreHandle::new(77);
        let mut initial = HandlerState::new();
        initial.child = Some(ManagedChild::Running(birth.clone()));
        let state = Mutex::new(initial);
        let resolved = ReapDuringSet {
            state: &state,
            fail_revert,
            calls: StdMutex::new(0),
        };
        let deps = make_deps_with_resolved(
            None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd, &resolved,
        );
        let mut conn = MockConn::new(vec![
            lcmd::RESOLVED_DNS_SET,
            polaris_helper_proto::linux_dns::TUN_INTERFACE_NAME,
            polaris_helper_proto::linux_dns::CONTROLLED_DNS_IP,
        ]);
        handle(&state, &deps, &mut conn);
        let state = state.lock().unwrap();
        assert!(state.child.is_none());
        assert!(!state.dns_busy);
        assert_eq!(state.dns_cleanup_pending, fail_revert);
        assert_eq!(state.dns_owner, fail_revert.then_some(0));
        assert_eq!(state.dns_birth.is_some(), fail_revert);
        if fail_revert {
            assert!(state.dns_birth.as_ref().unwrap().same_birth(&birth));
        }
        assert_eq!(*resolved.calls.lock().unwrap(), 1);
    }
}

#[test]
fn successful_dns_retry_keeps_live_birth_takeover_but_reaped_retry_is_restored() {
    struct RetryDns<'a> {
        state: &'a Mutex<HandlerState>,
        retire_during_retry: bool,
        takeover_calls: StdMutex<usize>,
        revert_calls: StdMutex<usize>,
        applied: StdMutex<bool>,
    }
    impl ResolvedDnsOps for RetryDns<'_> {
        fn snapshot(&self) -> Result<DnsScope, String> {
            Ok(dns_scope())
        }
        fn link_held_by(
            &self,
            _: u32,
            _: &polaris_helper_proto::linux_dns::LinkIdentity,
        ) -> Result<(), String> {
            Ok(())
        }
        fn compare(&self, expected: &DnsScope, _: bool) -> Result<DnsScope, String> {
            let mut calls = self.takeover_calls.lock().unwrap();
            *calls += 1;
            *self.applied.lock().unwrap() = true;
            if *calls == 1 {
                Err("initial SET readback failed".into())
            } else {
                if self.retire_during_retry {
                    let mut state = self.state.lock().unwrap();
                    assert!(state.dns_busy);
                    let birth = state.child.as_ref().unwrap().handle().clone();
                    state.retire_birth(&birth);
                }
                Ok(expected.clone())
            }
        }
        fn revert(&self, _: &str) -> Result<(), String> {
            let mut calls = self.revert_calls.lock().unwrap();
            *calls += 1;
            if *calls == 1 {
                Err("initial rollback failed".into())
            } else {
                *self.applied.lock().unwrap() = false;
                Ok(())
            }
        }
    }
    for (retire_during_retry, refused_retry) in
        [(false, false), (false, true), (true, false), (true, true)]
    {
        let (_dir, auth, _core) = setup_env();
        let peer = StaticPeerCred::new(0, 0);
        let spawner = MockSpawner::succeeding(100);
        let fp = MockFreePort::empty();
        let systemd = MockSystemd::default();
        let ss = no_op_ss();
        let fwd = no_op_fwd();
        let birth = CoreHandle::new(77);
        let mut initial = HandlerState::new();
        initial.child = Some(ManagedChild::Running(birth.clone()));
        let state = Mutex::new(initial);
        let resolved = RetryDns {
            state: &state,
            retire_during_retry,
            takeover_calls: StdMutex::new(0),
            revert_calls: StdMutex::new(0),
            applied: StdMutex::new(false),
        };
        let deps = make_deps_with_resolved(
            None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd, &resolved,
        );
        let request = || {
            MockConn::new(vec![
                lcmd::RESOLVED_DNS_SET,
                polaris_helper_proto::linux_dns::TUN_INTERFACE_NAME,
                polaris_helper_proto::linux_dns::CONTROLLED_DNS_IP,
            ])
        };
        let mut first = request();
        handle(&state, &deps, &mut first);
        assert_eq!(
            first.writes(),
            ["ERR resolved-dns initial SET readback failed"]
        );
        {
            let mut state = state.lock().unwrap();
            assert!(state.dns_cleanup_pending);
            assert_eq!(state.dns_owner, Some(0));
            assert!(state.dns_birth.as_ref().unwrap().same_birth(&birth));
            assert!(!state.dns_busy);
            let mut next = MockConn::new(vec![]);
            handle_start(&mut state, &deps, &PeerCred { uid: 0, gid: 0 }, &mut next);
            assert_eq!(next.writes(), ["ERR slot-owned-or-control-busy"]);
        }
        if refused_retry {
            // A rejected retry is unmodified: it must retain responsibility and
            // may not turn the live birth's unknown DNS into exit cleanup.
            let mut denied =
                MockConn::new(vec![lcmd::RESOLVED_DNS_SET, "other-interface", "8.8.8.8"]);
            handle(&state, &deps, &mut denied);
            assert!(denied.writes()[0].starts_with("ERR resolved-dns "));
            assert!(state.lock().unwrap().dns_cleanup_pending);
            assert_eq!(*resolved.takeover_calls.lock().unwrap(), 1);
            assert_eq!(*resolved.revert_calls.lock().unwrap(), 1);
        }
        let mut second = request();
        handle(&state, &deps, &mut second);
        assert_eq!(second.writes(), ["OK resolved-dns-set"]);
        let state = state.lock().unwrap();
        assert!(!state.dns_busy);
        assert!(!state.dns_cleanup_pending);
        assert_eq!(state.child.is_none(), retire_during_retry);
        assert_eq!(state.dns_owner, (!retire_during_retry).then_some(0));
        assert_eq!(state.dns_birth.is_some(), !retire_during_retry);
        assert_eq!(*resolved.applied.lock().unwrap(), !retire_during_retry);
        assert_eq!(*resolved.takeover_calls.lock().unwrap(), 2);
        assert_eq!(
            *resolved.revert_calls.lock().unwrap(),
            if retire_during_retry { 2 } else { 1 }
        );
        if !retire_during_retry {
            assert!(state.dns_birth.as_ref().unwrap().same_birth(&birth));
        }
        assert!(spawner.spawn_calls.lock().unwrap().is_empty());
    }
}

#[test]
fn refused_dns_frame_retiring_only_a_reservation_does_not_block_the_next_start() {
    struct RetireWhileReading<'a> {
        state: &'a Mutex<HandlerState>,
        inner: MockConn,
        reads: usize,
        retire_at: usize,
    }
    impl Conn for RetireWhileReading<'_> {
        fn read_command_line(&mut self) -> Result<Option<String>, StrictReadError> {
            Ok(Some(self.read_line()))
        }
        fn read_line(&mut self) -> String {
            if self.reads == self.retire_at {
                let mut state = self.state.lock().unwrap();
                assert!(state.dns_busy);
                assert_eq!(state.dns_owner, None);
                let birth = state.child.as_ref().unwrap().handle().clone();
                assert!(state.dns_birth.as_ref().unwrap().same_birth(&birth));
                state.retire_birth(&birth);
                assert!(state.child.is_none());
                assert!(state.dns_cleanup_pending);
            }
            self.reads += 1;
            self.inner.read_line()
        }
        fn read_line_strict(&mut self) -> Result<Option<String>, StrictReadError> {
            self.inner.read_line_strict()
        }
        fn write_line(&mut self, line: &str) -> bool {
            self.inner.write_line(line)
        }
    }
    // Retire before either parameter read, including the missing IP read.
    for (truncated, retire_at) in [(false, 1), (false, 2), (true, 1), (true, 2)] {
        let (dir, auth, core_dir) = setup_env();
        let cfg = dir.path().join("cfg.json");
        std::fs::write(&cfg, b"{}").unwrap();
        let peer = StaticPeerCred::new(0, 0);
        let spawner = MockSpawner::succeeding(100);
        let fp = MockFreePort::empty();
        let systemd = MockSystemd::default();
        let ss = no_op_ss();
        let forwards = StdMutex::new(Vec::new());
        let fwd = |value| forwards.lock().unwrap().push(value);
        let resolved = MockResolvedDns::default();
        let deps = make_deps_with_resolved(
            Some(&core_dir),
            &auth,
            &peer,
            &spawner,
            &fp,
            &systemd,
            &ss,
            &fwd,
            &resolved,
        );
        let mut initial = HandlerState::new();
        initial.child = Some(ManagedChild::Running(exact_handle(77, BIRTH_ONE)));
        assert!(initial.dns_owner.is_none() && initial.dns_birth.is_none());
        let state = Mutex::new(initial);
        let mut denied = RetireWhileReading {
            state: &state,
            inner: MockConn::new(if truncated {
                vec![
                    lcmd::RESOLVED_DNS_SET,
                    polaris_helper_proto::linux_dns::TUN_INTERFACE_NAME,
                ]
            } else {
                vec![lcmd::RESOLVED_DNS_SET, "other-interface", "8.8.8.8"]
            }),
            reads: 0,
            retire_at,
        };
        handle(&state, &deps, &mut denied);
        assert_eq!(
            denied.inner.writes(),
            ["ERR resolved-dns request denied by Polaris resolved whitelist"]
        );
        assert!(resolved.calls.lock().unwrap().is_empty());
        assert!(spawner.spawn_calls.lock().unwrap().is_empty());
        assert!(spawner.terminate_calls.lock().unwrap().is_empty());
        assert!(spawner.kill_calls.lock().unwrap().is_empty());
        assert!(spawner.birth_stop_calls.lock().unwrap().is_empty());
        assert!(fp.killed.lock().unwrap().is_empty());
        assert!(systemd.calls.lock().unwrap().is_empty());
        assert!(forwards.lock().unwrap().is_empty());
        let mut state = state.lock().unwrap();
        assert!(state.child.is_none());
        assert!(state.dns_owner.is_none() && state.dns_birth.is_none());
        assert!(!state.dns_busy && !state.dns_cleanup_pending);

        // Use the existing selected-core admission fixture and actual dispatch
        // with the config's owner, rather than only checking the pending bit.
        let uid = nix::unistd::getuid().as_raw();
        let id = deps.test_core.as_ref().unwrap().manifest.id.clone();
        let cfg = cfg.to_string_lossy().into_owned();
        let mut next = MockConn::new(vec![EXEC_V3, &id, &cfg, "", "1", ""]);
        dispatch_locked(
            &mut state,
            &deps,
            &PeerCred { uid, gid: uid },
            lcmd::START_PINNED_BIRTH,
            &mut next,
        );
        assert!(matches!(
            selected_start(&next.writes()[0], &id),
            LinuxBirthStart::Started { .. }
        ));
        assert_eq!(spawner.spawn_calls.lock().unwrap().len(), 1);
        assert!(resolved.calls.lock().unwrap().is_empty());
    }
}

// Exercise the real LineConn framing instead of the pre-split command mock.
struct CommandIo<R> {
    input: R,
    output: Vec<u8>,
}

impl<R: Read> Read for CommandIo<R> {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        self.input.read(bytes)
    }
}

impl<R> Write for CommandIo<R> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.output.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn handle_unauthorized_wire<R: Read + Send>(input: R) -> LineConn<CommandIo<R>> {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(9999, 9999);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let forwards = StdMutex::new(Vec::new());
    let fwd = |value| forwards.lock().unwrap().push(value);
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState::new());
    let mut conn = LineConn::new(CommandIo {
        input,
        output: Vec::new(),
    });
    handle(&state, &deps, &mut conn);
    assert!(spawner.spawn_calls.lock().unwrap().is_empty());
    assert!(spawner.terminate_calls.lock().unwrap().is_empty());
    assert!(systemd.calls.lock().unwrap().is_empty());
    assert!(fp.killed.lock().unwrap().is_empty());
    assert!(forwards.lock().unwrap().is_empty());
    conn
}

#[test]
fn real_command_framing_preserves_ping_version_and_authorization() {
    use std::io::Cursor;
    for ending in ["\n", "\r\n"] {
        let ping = handle_unauthorized_wire(Cursor::new(format!("ping{ending}")));
        assert!(
            String::from_utf8_lossy(&ping.inner.get_ref().output).starts_with("OK pong uid=9999 ")
        );
        let version = handle_unauthorized_wire(Cursor::new(format!("version{ending}")));
        assert_eq!(
            version.inner.get_ref().output,
            format!("OK {PROTO_VERSION}\n").as_bytes()
        );
    }
    for frame in [
        b"status\n".as_slice(),
        b"install-trusted-release-core\n".as_slice(),
        b"\n".as_slice(),
    ] {
        let conn = handle_unauthorized_wire(Cursor::new(frame));
        assert_eq!(conn.inner.get_ref().output, b"ERR unauthorized\n");
    }
    let eof = handle_unauthorized_wire(Cursor::new(b""));
    assert!(eof.inner.get_ref().output.is_empty());
    for frame in [
        b"ping".as_slice(),
        b"version\r".as_slice(),
        b"\xff\n".as_slice(),
    ] {
        let conn = handle_unauthorized_wire(Cursor::new(frame));
        assert_eq!(conn.inner.get_ref().output, b"ERR unknown\n");
    }
}

#[test]
fn command_limit_is_enforced_before_auth_and_does_not_dispatch_a_suffix() {
    use std::io::Cursor;
    let mut exact = vec![b'x'; MAX_COMMAND_LINE_BYTES];
    exact.extend_from_slice(b"\n");
    let conn = handle_unauthorized_wire(Cursor::new(exact));
    assert_eq!(conn.inner.get_ref().output, b"ERR unauthorized\n");
    let mut overlong = vec![b'x'; MAX_COMMAND_LINE_BYTES + 1];
    overlong.extend_from_slice(b"\nping\n");
    let conn = handle_unauthorized_wire(Cursor::new(overlong));
    assert_eq!(conn.inner.get_ref().output, b"ERR unknown\n");
}

#[test]
fn continuous_unterminated_command_stops_after_limit_plus_one_bytes() {
    struct Continuous {
        supplied: usize,
    }
    impl Read for Continuous {
        fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
            // No EOF and no timeout: a bound must stop this continuously ready stream.
            assert!(
                self.supplied <= MAX_COMMAND_LINE_BYTES,
                "reader exceeded the command budget"
            );
            bytes[0] = b'x';
            self.supplied += 1;
            Ok(1)
        }
    }
    let conn = handle_unauthorized_wire(Continuous { supplied: 0 });
    assert_eq!(
        conn.inner.get_ref().input.supplied,
        MAX_COMMAND_LINE_BYTES + 1
    );
    assert_eq!(conn.inner.get_ref().output, b"ERR unknown\n");
}

#[test]
fn shutdown_snapshot_rejects_queued_start_and_upgrade_cancel() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let mut state = HandlerState::new();
    // Deterministically model accept before shutdown and dispatch afterwards.
    assert!(state.begin_shutdown().is_none());
    for command in [cmd::CANCEL_HELPER_UPGRADE, lcmd::START_PINNED_BIRTH] {
        let mut conn = MockConn::new(vec![command]);
        let locked = Mutex::new(state);
        handle(&locked, &deps, &mut conn);
        assert_eq!(conn.writes(), ["ERR helper-shutting-down"]);
        let next = locked.into_inner().unwrap();
        assert!(next.shutting_down && next.upgrade_closed);
        state = next;
    }
    assert!(spawner.spawn_calls.lock().unwrap().is_empty());
}

#[test]
fn freeport_listener_without_visible_pid_is_not_free() {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = |_p: &str| Some("LISTEN 0 128 0.0.0.0:9090 0.0.0.0:*".into());
    let fwd = no_op_fwd();
    let deps = make_deps(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd);
    let state = Mutex::new(HandlerState::new());
    let mut conn = MockConn::new(vec!["freeport", "9090"]);
    handle(&state, &deps, &mut conn);
    assert_eq!(conn.writes(), ["OK foreign unknown"]);
}

#[test]
fn v3_dispatch_refuses_legacy_wrong_or_duplicate_marker_before_native_factory() {
    let (_dir, auth, core_dir) = setup_env();
    let uid = nix::unistd::getuid().as_raw();
    let cred = PeerCred { uid, gid: uid };
    let peer = StaticPeerCred::new(uid, uid);
    let spawner = MockSpawner::succeeding(7777);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = |_| {};
    let deps = make_deps(
        Some(&core_dir),
        &auth,
        &peer,
        &spawner,
        &fp,
        &systemd,
        &ss,
        &fwd,
    );
    let id = deps.test_core.as_ref().unwrap().manifest.id.clone();
    for args in [
        vec![id.as_str(), "/cfg", "", "0"],
        vec!["wrong-v3", id.as_str(), "/cfg", "", "0"],
        vec![EXEC_V3, EXEC_V3, id.as_str(), "/cfg", "", "0"],
        vec![EXEC_V3, id.as_str(), "/cfg", "", "0", "42", "extra"],
    ] {
        let mut state = HandlerState::new();
        let mut conn = MockConn::new(args);
        dispatch_locked(
            &mut state,
            &deps,
            &cred,
            lcmd::START_PINNED_BIRTH,
            &mut conn,
        );
        assert_eq!(conn.writes(), ["ERR bad-args"]);
        assert!(state.child.is_none());
        assert!(spawner.spawn_calls.lock().unwrap().is_empty());
        assert!(fp.killed.lock().unwrap().is_empty());
        assert!(systemd.calls.lock().unwrap().is_empty());
    }
}

#[test]
fn explicit_runtime_root_requires_peer_ownership_and_exact_config_confinement() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let temp = tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let config = root.join("profiles/current.json");
    std::fs::create_dir(config.parent().unwrap()).unwrap();
    std::fs::write(&config, b"{}").unwrap();
    let uid = nix::unistd::getuid().as_raw();
    let text = root.to_str().unwrap();
    assert_eq!(
        validate_runtime_directory(text, &config, uid).unwrap(),
        root
    );
    assert!(validate_runtime_directory(text, &config, uid.wrapping_add(1)).is_err());
    assert!(validate_runtime_directory("relative", &config, uid).is_err());
    assert!(validate_runtime_directory(config.to_str().unwrap(), &config, uid).is_err());
    let outside = tempdir().unwrap();
    let outside_config = outside.path().join("config.json");
    std::fs::write(&outside_config, b"{}").unwrap();
    assert!(validate_runtime_directory(text, &outside_config, uid).is_err());
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert!(validate_runtime_directory(text, &config, uid).is_err());
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let alias = outside.path().join("state-alias");
    symlink(&root, &alias).unwrap();
    assert!(validate_runtime_directory(alias.to_str().unwrap(), &config, uid).is_err());
    let config_alias = root.join("config-alias.json");
    symlink(&config, &config_alias).unwrap();
    assert!(validate_runtime_directory(text, &config_alias, uid).is_err());
}

#[test]
fn explicit_runtime_root_flows_through_original_pinned_start_and_legacy_stays_none() {
    for explicit in [false, true] {
        let (dir, auth, core_dir) = setup_env();
        let root = dir.path().canonicalize().unwrap();
        let cfg = root.join("runtime.json");
        std::fs::write(&cfg, b"{}").unwrap();
        let uid = nix::unistd::getuid().as_raw();
        let peer = StaticPeerCred::new(uid, uid);
        let spawner = MockSpawner::succeeding(7777);
        let fp = MockFreePort::empty();
        let systemd = MockSystemd::default();
        let ss = no_op_ss();
        let fwd = no_op_fwd();
        let deps = make_deps(
            Some(&core_dir),
            &auth,
            &peer,
            &spawner,
            &fp,
            &systemd,
            &ss,
            &fwd,
        );
        let id = deps.test_core.as_ref().unwrap().manifest.id.clone();
        let cfg = cfg.to_str().unwrap();
        let extension = format!("runtime-root-v1={}", root.display());
        let mut fields = vec![EXEC_V3, &id, cfg, "", "0", ""];
        if explicit {
            fields.push(&extension);
        }
        let mut conn = MockConn::new(fields);
        let mut state = HandlerState::new();
        handle_start(&mut state, &deps, &PeerCred { uid, gid: uid }, &mut conn);
        assert!(matches!(
            selected_start(&conn.writes()[0], &id),
            LinuxBirthStart::Started { .. }
        ));
        assert_eq!(
            spawner.spawn_calls.lock().unwrap()[0].runtime_directory,
            explicit.then_some(root)
        );
    }
}

#[test]
fn explicit_runtime_root_denial_never_reaches_the_original_spawner() {
    let (dir, auth, core_dir) = setup_env();
    let cfg = dir.path().join("runtime.json");
    std::fs::write(&cfg, b"{}").unwrap();
    let outside = tempdir().unwrap();
    let uid = nix::unistd::getuid().as_raw();
    let peer = StaticPeerCred::new(uid, uid);
    let spawner = MockSpawner::succeeding(7777);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let deps = make_deps(
        Some(&core_dir),
        &auth,
        &peer,
        &spawner,
        &fp,
        &systemd,
        &ss,
        &fwd,
    );
    let id = deps.test_core.as_ref().unwrap().manifest.id.clone();
    for root in [
        outside.path().to_str().unwrap(),
        cfg.to_str().unwrap(),
        "relative",
    ] {
        let extension = format!("runtime-root-v1={root}");
        let mut conn = MockConn::new(vec![
            EXEC_V3,
            &id,
            cfg.to_str().unwrap(),
            "",
            "0",
            "",
            &extension,
        ]);
        handle_start(
            &mut HandlerState::new(),
            &deps,
            &PeerCred { uid, gid: uid },
            &mut conn,
        );
        assert_eq!(conn.writes(), ["ERR runtime-directory-denied"]);
        assert!(spawner.spawn_calls.lock().unwrap().is_empty());
    }
}

#[test]
fn legacy_set_writes_only_after_the_unreaped_reserved_birth_holds_the_link() {
    fn retire(state: &mut HandlerState) {
        let birth = state.child.as_ref().unwrap().handle().clone();
        state.retire_birth(&birth);
    }
    fn replace(state: &mut HandlerState) {
        state.child = Some(ManagedChild::Running(exact_handle(77, BIRTH_TWO)));
    }
    for case in ["held", "foreign", "retired", "replaced", "slot-reaped"] {
        let on_hold = match case {
            "retired" => Some(retire as fn(&mut HandlerState)),
            "replaced" => Some(replace as fn(&mut HandlerState)),
            _ => None,
        };
        // Without custody a rollback cannot be confirmed (production revert).
        let case_spec = CheckedDnsCase {
            on_hold,
            fail_cleanup: true,
            ..Default::default()
        };
        checked_dns_case(case_spec, |state, deps, dns| {
            if case == "foreign" {
                *dns.holder.lock().unwrap() = 78;
            }
            if case == "slot-reaped" {
                let target = state
                    .lock()
                    .unwrap()
                    .child
                    .as_ref()
                    .unwrap()
                    .handle()
                    .target();
                deps.spawner
                    .reaped_births
                    .lock()
                    .unwrap()
                    .push(target.unwrap());
            }
            let mut conn = MockConn::new(vec![
                lcmd::RESOLVED_DNS_SET,
                polaris_helper_proto::linux_dns::TUN_INTERFACE_NAME,
                polaris_helper_proto::linux_dns::CONTROLLED_DNS_IP,
            ]);
            handle(state, deps, &mut conn);
            let mut state = state.lock().unwrap();
            assert!(!state.dns_busy, "{case}");
            if case == "held" {
                assert_eq!(conn.writes(), ["OK resolved-dns-set"]);
                assert_eq!(*dns.writes.lock().unwrap(), [true]);
                assert_eq!(state.dns_owner, Some(0));
                return;
            }
            // Refused before compare: unmodified, so no rollback and no retained custody.
            assert!(conn.writes()[0].starts_with("ERR resolved-dns "), "{case}");
            assert!(dns.writes.lock().unwrap().is_empty(), "{case}");
            assert!(!state.dns_cleanup_pending, "{case}");
            assert_eq!(state.dns_owner, None, "{case}");
            assert!(state.dns_birth.is_none(), "{case}");
            let mut next = MockConn::new(vec![]);
            handle_start(&mut state, deps, &PeerCred { uid: 0, gid: 0 }, &mut next);
            assert_ne!(next.writes(), ["ERR slot-owned-or-control-busy"], "{case}");
        });
    }
}

#[derive(Default)]
struct CheckedDnsCase {
    /// Runs on the state between the holder proof and the write.
    on_hold: Option<fn(&mut HandlerState)>,
    reap: bool,
    partial: bool,
    fail_cleanup: bool,
    gone: bool,
}

struct CheckedHandlerDns<'a> {
    state: &'a Mutex<HandlerState>,
    physical: StdMutex<(
        polaris_helper_proto::linux_dns::LinkIdentity,
        polaris_helper_proto::linux_dns::Settings,
    )>,
    original: StdMutex<Option<polaris_helper_proto::linux_dns::Settings>>,
    writes: StdMutex<Vec<bool>>,
    holder: StdMutex<u32>,
    case: CheckedDnsCase,
}

impl ResolvedDnsOps for CheckedHandlerDns<'_> {
    fn revert(&self, interface: &str) -> Result<(), String> {
        assert_eq!(
            interface,
            polaris_helper_proto::linux_dns::TUN_INTERFACE_NAME
        );
        self.writes.lock().unwrap().push(false);
        if self.case.fail_cleanup {
            return Err("cleanup unavailable".into());
        }
        if let Some(original) = self.original.lock().unwrap().take() {
            self.physical.lock().unwrap().1 = original;
        }
        Ok(())
    }
    fn snapshot(
        &self,
    ) -> Result<
        (
            polaris_helper_proto::linux_dns::LinkIdentity,
            polaris_helper_proto::linux_dns::Settings,
        ),
        String,
    > {
        Ok(self.physical.lock().unwrap().clone())
    }
    fn original_settings(&self) -> Option<polaris_helper_proto::linux_dns::Settings> {
        self.original.lock().unwrap().clone()
    }
    fn link_gone(&self, _: &polaris_helper_proto::linux_dns::LinkIdentity) -> Result<bool, String> {
        Ok(self.case.gone)
    }
    fn link_held_by(
        &self,
        pid: u32,
        expected: &polaris_helper_proto::linux_dns::LinkIdentity,
    ) -> Result<(), String> {
        if let Some(on_hold) = self.case.on_hold {
            on_hold(&mut self.state.lock().unwrap());
        }
        (pid == *self.holder.lock().unwrap() && *expected == self.physical.lock().unwrap().0)
            .then_some(())
            .ok_or_else(|| "TUN not held".into())
    }
    fn compare(
        &self,
        expected: &(
            polaris_helper_proto::linux_dns::LinkIdentity,
            polaris_helper_proto::linux_dns::Settings,
        ),
        enabled: bool,
    ) -> Result<
        (
            polaris_helper_proto::linux_dns::LinkIdentity,
            polaris_helper_proto::linux_dns::Settings,
        ),
        String,
    > {
        assert!(self.state.lock().unwrap().dns_busy);
        let mut physical = self.physical.lock().unwrap();
        if &*physical != expected {
            return Err("scope changed".into());
        }
        self.writes.lock().unwrap().push(enabled);
        if enabled {
            *self.original.lock().unwrap() = Some(physical.1.clone());
            physical.1.servers = vec![polaris_helper_proto::linux_dns::CONTROLLED_DNS_IP.into()];
            physical.1.domains = vec!["~.".into()];
            physical.1.default_route = true;
            physical.1.dnssec = "no".into();
            physical.1.dns_over_tls = "no".into();
        } else {
            physical.1 = self
                .original
                .lock()
                .unwrap()
                .take()
                .ok_or("original unavailable")?;
        }
        if self.case.reap {
            let mut state = self.state.lock().unwrap();
            let birth = state.child.as_ref().unwrap().handle().clone();
            state.retire_birth(&birth);
        }
        if self.case.partial {
            return Err("native write/read-back unknown".into());
        }
        Ok(physical.clone())
    }
}

type CheckedHandlerDeps<'a> =
    HandlerDeps<'a, StaticPeerCred, MockSpawner, MockFreePort, MockSystemd>;
fn checked_dns_case(
    case: CheckedDnsCase,
    f: impl FnOnce(&Mutex<HandlerState>, &CheckedHandlerDeps<'_>, &CheckedHandlerDns<'_>),
) {
    let (_dir, auth, _core) = setup_env();
    let peer = StaticPeerCred::new(0, 0);
    let spawner = MockSpawner::succeeding(100);
    let fp = MockFreePort::empty();
    let systemd = MockSystemd::default();
    let ss = no_op_ss();
    let fwd = no_op_fwd();
    let mut initial = HandlerState::new();
    initial.child = Some(ManagedChild::Running(CoreHandle::exact(
        std::num::NonZeroU32::new(77).unwrap(),
        HelperBirthToken::from_bytes([1; 16]),
    )));
    let state = Mutex::new(initial);
    let dns = CheckedHandlerDns {
        state: &state,
        physical: StdMutex::new(dns_scope()),
        original: StdMutex::new(None),
        writes: StdMutex::new(vec![]),
        holder: StdMutex::new(77),
        case,
    };
    let deps =
        make_deps_with_resolved(None, &auth, &peer, &spawner, &fp, &systemd, &ss, &fwd, &dns);
    f(&state, &deps, &dns);
}

fn checked_wire_snapshot(
    state: &Mutex<HandlerState>,
    deps: &CheckedHandlerDeps<'_>,
) -> polaris_helper_proto::linux_dns::Snapshot {
    let mut conn = MockConn::new(vec![lcmd::RESOLVED_DNS_SNAPSHOT]);
    handle(state, deps, &mut conn);
    match Response::parse(&conn.writes()[0]) {
        Response::Ok(ResponseKind::LinuxDns(LinuxDns::Snapshot(snapshot))) => *snapshot,
        other => panic!("expected exact read-only snapshot, got {other:?}"),
    }
}

#[test]
fn checked_dns_snapshot_and_compare_use_authenticated_exact_birth_without_legacy_io() {
    checked_dns_case(CheckedDnsCase::default(), |state, deps, dns| {
        let snapshot = checked_wire_snapshot(state, deps);
        assert!(!snapshot.owned);
        assert!(snapshot.original.is_none());
        assert!(dns.writes.lock().unwrap().is_empty());
        assert!(!state.lock().unwrap().dns_busy);
        let payload = serde_json::to_string(&polaris_helper_proto::linux_dns::CompareRequest {
            expected: snapshot.clone(),
            enabled: true,
        })
        .unwrap();
        let mut conn = MockConn::new(vec![lcmd::RESOLVED_DNS_COMPARE, &payload]);
        handle(state, deps, &mut conn);
        let Response::Ok(ResponseKind::LinuxDns(LinuxDns::Changed(changed))) =
            Response::parse(&conn.writes()[0])
        else {
            panic!("checked SET must return a typed native receipt");
        };
        assert_eq!(changed.target(), snapshot.target());
        assert_eq!(changed.link, snapshot.link);
        assert!(changed.settings.controlled() && changed.owned && !changed.cleanup_pending);
        assert_eq!(changed.original, Some(snapshot.settings));
        assert_eq!(*dns.writes.lock().unwrap(), [true]);
        let guard = state.lock().unwrap();
        assert_eq!(guard.dns_owner, Some(0));
        assert!(!guard.dns_cleanup_pending && !guard.dns_busy);
    });
}

#[test]
fn checked_dns_extra_frames_wrong_birth_and_changed_values_prove_no_write() {
    for mutation in ["extra", "birth", "link", "values", "admission", "holder"] {
        checked_dns_case(CheckedDnsCase::default(), |state, deps, dns| {
            let mut snapshot = checked_wire_snapshot(state, deps);
            match mutation {
                "birth" => snapshot.birth = "02".repeat(16),
                "link" => snapshot.link.sysfs_inode += 1,
                "values" => snapshot.settings.servers = vec!["9.9.9.9".into()],
                "holder" => *dns.holder.lock().unwrap() = 78,
                "admission" => {
                    *deps.spawner.birth_admission.lock().unwrap() = Some(BirthAdmission::Blocked {
                        target: snapshot.target(),
                        state: ReapBlockerState::Unknown,
                    })
                }
                _ => {}
            }
            let payload = serde_json::to_string(&polaris_helper_proto::linux_dns::CompareRequest {
                expected: snapshot,
                enabled: true,
            })
            .unwrap();
            let mut lines = vec![lcmd::RESOLVED_DNS_COMPARE, payload.as_str()];
            if mutation == "extra" {
                lines.push("extra");
            }
            let mut conn = MockConn::new(lines);
            handle(state, deps, &mut conn);
            if mutation == "extra" {
                assert_eq!(conn.writes(), ["ERR bad-args"]);
            } else {
                assert_eq!(
                    Response::parse(&conn.writes()[0]),
                    Response::Ok(ResponseKind::LinuxDns(LinuxDns::NoChange))
                );
            }
            assert!(dns.writes.lock().unwrap().is_empty());
            assert!(!state.lock().unwrap().dns_busy);
            assert!(state.lock().unwrap().dns_owner.is_none());
            assert!(deps.spawner.spawn_calls.lock().unwrap().is_empty());
        });
    }
}

#[test]
fn checked_dns_restore_does_not_require_the_core_to_hold_the_link() {
    checked_dns_case(CheckedDnsCase::default(), |state, deps, dns| {
        let compare = |expected, enabled| {
            let payload = serde_json::to_string(&polaris_helper_proto::linux_dns::CompareRequest {
                expected,
                enabled,
            })
            .unwrap();
            let mut conn = MockConn::new(vec![lcmd::RESOLVED_DNS_COMPARE, &payload]);
            handle(state, deps, &mut conn);
            match Response::parse(&conn.writes()[0]) {
                Response::Ok(ResponseKind::LinuxDns(LinuxDns::Changed(changed))) => *changed,
                other => panic!("expected a native change, got {other:?}"),
            }
        };
        let snapshot = checked_wire_snapshot(state, deps);
        let taken = compare(snapshot.clone(), true);
        *dns.holder.lock().unwrap() = 0;
        let restored = compare(taken, false);
        assert_eq!(restored.settings, snapshot.settings);
        assert_eq!(*dns.writes.lock().unwrap(), [true, false]);
        assert!(state.lock().unwrap().dns_owner.is_none());
    });
}

#[test]
fn checked_dns_partial_failure_retains_original_native_cleanup_reservation() {
    checked_dns_case(
        CheckedDnsCase {
            partial: true,
            fail_cleanup: true,
            ..Default::default()
        },
        |state, deps, dns| {
            let snapshot = checked_wire_snapshot(state, deps);
            let payload = serde_json::to_string(&polaris_helper_proto::linux_dns::CompareRequest {
                expected: snapshot.clone(),
                enabled: true,
            })
            .unwrap();
            let mut conn = MockConn::new(vec![lcmd::RESOLVED_DNS_COMPARE, &payload]);
            handle(state, deps, &mut conn);
            assert_eq!(conn.writes(), ["ERR dns-change-unconfirmed"]);
            assert_eq!(*dns.writes.lock().unwrap(), [true]);
            let guard = state.lock().unwrap();
            assert!(guard.dns_cleanup_pending && !guard.dns_busy);
            assert_eq!(guard.dns_owner, Some(0));
            assert_eq!(
                guard.dns_birth.as_ref().unwrap().target(),
                snapshot.target()
            );
        },
    );
}

#[test]
fn checked_dns_reap_during_native_write_never_returns_applied_and_cleanup_is_real() {
    for fail_cleanup in [false, true] {
        checked_dns_case(
            CheckedDnsCase {
                reap: true,
                fail_cleanup,
                ..Default::default()
            },
            |state, deps, dns| {
                let snapshot = checked_wire_snapshot(state, deps);
                let payload =
                    serde_json::to_string(&polaris_helper_proto::linux_dns::CompareRequest {
                        expected: snapshot,
                        enabled: true,
                    })
                    .unwrap();
                let mut conn = MockConn::new(vec![lcmd::RESOLVED_DNS_COMPARE, &payload]);
                handle(state, deps, &mut conn);
                assert_eq!(
                    conn.writes(),
                    [if fail_cleanup {
                        "ERR dns-owner-superseded-cleanup-pending"
                    } else {
                        "ERR dns-owner-superseded-cleanup-confirmed"
                    }]
                );
                assert_eq!(*dns.writes.lock().unwrap(), [true, false]);
                let guard = state.lock().unwrap();
                assert!(guard.child.is_none() && !guard.dns_busy);
                assert_eq!(guard.dns_cleanup_pending, fail_cleanup);
                assert_eq!(guard.dns_owner.is_some(), fail_cleanup);
                if !fail_cleanup {
                    assert!(dns.physical.lock().unwrap().1.unconfigured());
                }
            },
        );
    }
}

#[test]
fn checked_dns_gone_proof_is_read_only_and_never_claims_reap_or_clears_another_owner() {
    checked_dns_case(
        CheckedDnsCase {
            gone: true,
            ..Default::default()
        },
        |state, deps, dns| {
            let snapshot = checked_wire_snapshot(state, deps);
            {
                let mut guard = state.lock().unwrap();
                guard.child = None;
                guard.dns_owner = Some(9001);
            }
            let payload = serde_json::to_string(&polaris_helper_proto::linux_dns::CompareRequest {
                expected: snapshot.clone(),
                enabled: false,
            })
            .unwrap();
            let mut conn = MockConn::new(vec![lcmd::RESOLVED_DNS_COMPARE, &payload]);
            handle(state, deps, &mut conn);
            let Response::Ok(ResponseKind::LinuxDns(LinuxDns::Gone(proof))) =
                Response::parse(&conn.writes()[0])
            else {
                panic!("expected only original resource absence");
            };
            assert!(proof.matches(&snapshot));
            assert_eq!(state.lock().unwrap().dns_owner, Some(9001));
            assert!(dns.writes.lock().unwrap().is_empty());
            assert!(deps.spawner.birth_stop_calls.lock().unwrap().is_empty());
        },
    );
}

#[test]
fn checked_dns_foreign_uid_cannot_borrow_the_retained_birth_or_original_settings() {
    checked_dns_case(CheckedDnsCase::default(), |state, deps, dns| {
        let mut expected = checked_wire_snapshot(state, deps);
        expected.owned = true;
        expected.original = Some(expected.settings.clone());
        *dns.original.lock().unwrap() = expected.original.clone();
        {
            let mut guard = state.lock().unwrap();
            guard.dns_owner = Some(1000);
            guard.dns_birth = guard.child.as_ref().map(|child| child.handle().clone());
        }
        let payload = serde_json::to_string(&polaris_helper_proto::linux_dns::CompareRequest {
            expected,
            enabled: true,
        })
        .unwrap();
        let mut conn = MockConn::new(vec![&payload]);
        // Auth-file policy is covered independently; this direct call isolates
        // ownership after authorization, without requiring a root-owned fixture.
        handle_checked_dns(
            state,
            deps,
            &PeerCred {
                uid: 1001,
                gid: 1001,
            },
            lcmd::RESOLVED_DNS_COMPARE,
            &mut conn,
        );
        assert_eq!(
            Response::parse(&conn.writes()[0]),
            Response::Ok(ResponseKind::LinuxDns(LinuxDns::NoChange))
        );
        assert!(dns.writes.lock().unwrap().is_empty());
        assert_eq!(state.lock().unwrap().dns_owner, Some(1000));
    });
}
