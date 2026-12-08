#![allow(clippy::too_many_lines)]

use super::*;

#[test]
fn default_config_paths_match_design() {
    // 锁住默认路径（运维契约：systemd unit 文件、pkexec 安装器依赖这些路径）。
    let cfg = ServerConfig::default();
    assert_eq!(cfg.sock_path, PathBuf::from("/run/polaris/helper.sock"));
    assert_eq!(
        cfg.auth_file,
        PathBuf::from("/var/lib/polaris/authorized-uids")
    );
    assert_eq!(
        cfg.core_dir,
        Some(PathBuf::from("/usr/local/lib/polaris/core"))
    );
    assert!(!cfg.console);
}

#[test]
fn server_config_can_override_paths() {
    let cfg = ServerConfig {
        sock_path: PathBuf::from("/tmp/test.sock"),
        auth_file: PathBuf::from("/tmp/auth"),
        core_dir: None,
        console: true,
    };
    assert_eq!(cfg.sock_path, PathBuf::from("/tmp/test.sock"));
    assert!(cfg.core_dir.is_none());
    assert!(cfg.console);
}

#[test]
fn server_config_clone_is_deep_copy() {
    let cfg = ServerConfig::default();
    let cfg2 = cfg.clone();
    assert_eq!(cfg.sock_path, cfg2.sock_path);
    assert_eq!(cfg.auth_file, cfg2.auth_file);
}

#[test]
fn prepare_socket_creates_dir_and_binds() {
    // 真实 socket bind（不碰宿主：用 tempdir，非 /run）。
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("test.sock");
    let cfg = ServerConfig {
        sock_path: sock.clone(),
        auth_file: dir.path().join("auth"),
        core_dir: None,
        console: false,
    };
    let listener = prepare_socket(&cfg).expect("prepare_socket 应成功");
    // socket 文件已创建。
    assert!(sock.exists(), "socket 文件应被创建");
    // 权限 0666（socket 本身可连）。
    use std::os::unix::fs::MetadataExt;
    let mode = std::fs::metadata(&sock).unwrap().mode() & 0o777;
    assert_eq!(mode, 0o666, "socket 应 chmod 0666");
    // 目录权限 0755。
    let dir_mode = std::fs::metadata(dir.path()).unwrap().mode() & 0o777;
    assert_eq!(dir_mode, 0o755, "socket 目录应 0755");
    // listener 可用（drop 关闭）。
    drop(listener);
}

#[test]
fn prepare_socket_removes_stale_socket() {
    // 旧 socket 存在 → 应删后重 bind（Go :31 os.Remove）。
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("stale.sock");
    // 造一个 stale socket 文件。
    std::fs::write(&sock, b"stale").unwrap();
    let cfg = ServerConfig {
        sock_path: sock.clone(),
        auth_file: dir.path().join("auth"),
        core_dir: None,
        console: false,
    };
    let listener = prepare_socket(&cfg).expect("应清旧 socket 后成功 bind");
    // 内容应被新 socket 替换（非 "stale"）。
    assert!(sock.exists());
    let meta = std::fs::metadata(&sock).unwrap();
    // unix socket 是特殊类型（非普通文件）。
    use std::os::unix::fs::FileTypeExt;
    assert!(meta.file_type().is_socket(), "应是 unix socket 类型");
    drop(listener);
}

#[test]
fn prepare_socket_fails_on_uncreatable_dir() {
    // 目录路径不可创建（如 /proc 下的虚构路径）→ Mkdir 错误。
    let cfg = ServerConfig {
        sock_path: PathBuf::from("/proc/nonexistent_root_xyz/test.sock"),
        auth_file: PathBuf::from("/tmp/auth"),
        core_dir: None,
        console: false,
    };
    let r = prepare_socket(&cfg);
    assert!(r.is_err());
    match r {
        Err(ServerError::Mkdir { .. }) => {}
        other => panic!("expected Mkdir error, got {other:?}"),
    }
}

#[test]
fn set_mode_sets_unix_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("mode_test");
    std::fs::write(&f, b"x").unwrap();
    set_mode(&f, 0o600).unwrap();
    use std::os::unix::fs::MetadataExt;
    let mode = std::fs::metadata(&f).unwrap().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn pinned_log_path_survives_parent_name_swap() {
    let dir = tempfile::tempdir().unwrap();
    let live = dir.path().join("live");
    let moved = dir.path().join("moved");
    let decoy = dir.path().join("decoy");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::create_dir_all(&decoy).unwrap();
    let uid = nix::unistd::getuid().as_raw();
    let pinned = pin_log_path(&live.join("core.log"), uid).unwrap();

    std::fs::rename(&live, &moved).unwrap();
    std::os::unix::fs::symlink(&decoy, &live).unwrap();
    std::fs::write(&pinned.path, b"safe").unwrap();

    assert_eq!(std::fs::read(moved.join("core.log")).unwrap(), b"safe");
    assert!(!decoy.join("core.log").exists());
}

#[test]
fn pinned_log_path_rejects_directory_owned_by_another_uid() {
    let dir = tempfile::tempdir().unwrap();
    let uid = nix::unistd::getuid().as_raw();
    let wrong_uid = uid.checked_add(1).unwrap_or(uid.saturating_sub(1));
    let error = pin_log_path(&dir.path().join("core.log"), wrong_uid).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
}

#[test]
fn pinned_log_path_rejects_fifo_parent_without_blocking_and_keeps_symlink_policy() {
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::mpsc;

    let dir = tempfile::tempdir().unwrap();
    let uid = nix::unistd::getuid().as_raw();
    let linked = dir.path().join("linked");
    std::os::unix::fs::symlink(dir.path(), &linked).unwrap();
    assert!(pin_log_path(&linked.join("core.log"), uid).is_ok());
    let fifo = dir.path().join("fifo-parent");
    nix::unistd::mkfifo(
        &fifo,
        nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
    )
    .unwrap();
    let log_path = fifo.join("core.log");
    let (done_tx, done_rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        done_tx.send(pin_log_path(&log_path, uid).is_err()).unwrap();
    });
    let rejected = match done_rx.recv_timeout(Duration::from_secs(2)) {
        Ok(rejected) => rejected,
        Err(error) => {
            let _peer = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(nix::libc::O_NONBLOCK)
                .open(&fifo);
            worker.join().unwrap();
            panic!("log parent open blocked on FIFO: {error}");
        }
    };
    worker.join().unwrap();
    assert!(rejected);
}

/// The production spawner has no shared-filesystem precondition: its first
/// refusal is the per-request log directory check, which fails here before any
/// fork, so no child or slot is created.
#[test]
fn production_spawn_reaches_log_pinning_without_a_deployment_gate() {
    let dir = tempfile::tempdir().unwrap();
    let uid = nix::unistd::getuid().as_raw();
    let wrong_uid = uid.checked_add(1).unwrap_or(uid.saturating_sub(1));
    let state = Arc::new(Mutex::new(HandlerState::new()));
    let spawner = AmbientCapsSpawner::new(Arc::clone(&state));
    let request = SpawnCoreRequest {
        birth: None,
        binary: dir.path().join("sing-box"),
        config: dir.path().join("cfg.json"),
        runtime_directory: None,
        log: Some(dir.path().join("core.log")),
        fwd: false,
        parent_pid: None,
        uid: wrong_uid,
        gid: wrong_uid,
        groups: Vec::new(),
    };
    let Err(SpawnError::Spawn { detail }) = spawner.spawn(&request) else {
        panic!("a log directory owned by another uid must refuse the spawn");
    };
    assert!(detail.starts_with("secure log path: "), "got {detail}");
    assert!(
        detail.contains("not owned by the authenticated uid"),
        "got {detail}"
    );
    assert!(spawner.slots.lock().unwrap().is_empty());
    assert!(state.lock().unwrap().child.is_none());
}

#[test]
fn ss_lookup_returns_none_when_ss_missing() {
    // ss 可能未装（best-effort，Go 同样容忍）。
    // 仅验证不 panic；结果 None 或 Some 均可（取决于机器）。
    let _ = ss_lookup("99999");
}

// ===== L16 AmbientCaps 集/常量（对照 Go helper.go:51-55,441）=====

#[test]
fn ambient_caps_match_go_set_and_l16_constants() {
    // 集内容 + 顺序对照 Go AmbientCaps=[NET_ADMIN, NET_RAW, NET_BIND_SERVICE]（:441）。
    let caps = ambient_caps();
    assert_eq!(caps.len(), 3);
    assert_eq!(caps[0], caps::Capability::CAP_NET_ADMIN);
    assert_eq!(caps[1], caps::Capability::CAP_NET_RAW);
    assert_eq!(caps[2], caps::Capability::CAP_NET_BIND_SERVICE);
    // L16 数值常量 == 内核 cap 号 == caps crate 的 index()（Go helper.go:52-54）。
    assert_eq!(
        caps::Capability::CAP_NET_BIND_SERVICE.index(),
        CAP_NET_BIND_SERVICE_NUM
    );
    assert_eq!(caps::Capability::CAP_NET_ADMIN.index(), CAP_NET_ADMIN_NUM);
    assert_eq!(caps::Capability::CAP_NET_RAW.index(), CAP_NET_RAW_NUM);
}

// ===== terminate 决策（TERM→≤5s→KILL；不发真信号）=====

#[test]
fn terminate_child_kills_only_on_timeout() {
    // 期限内退出 → 只 TERM，不 KILL（Go: <-done 分支）。
    let mut termed = false;
    let mut killed = false;
    terminate_child(
        || termed = true,
        || true, /* exited */
        || killed = true,
    );
    assert!(termed, "应先 TERM");
    assert!(!killed, "期限内退出不应 KILL");
}

#[test]
fn terminate_child_escalates_to_kill_on_timeout() {
    // 超时未退 → TERM 后 KILL（Go: <-time.After(5s) 分支）。
    let mut termed = false;
    let mut killed = false;
    terminate_child(
        || termed = true,
        || false, /* timeout */
        || killed = true,
    );
    assert!(termed);
    assert!(killed, "超时应升级 KILL");
}

// ===== watchParent 决策（对照 Go watchParent 循环体）=====

#[test]
fn watch_parent_step_truth_table() {
    // 非当前 child → 停（Go: if !current { return }）—— 优先于父存活判定。
    assert_eq!(watch_parent_step(false, true), WatchStep::Stop);
    assert_eq!(watch_parent_step(false, false), WatchStep::Stop);
    // 当前 child + 父死 → ParentDead（Go: kill(ppid,0)==ESRCH）。
    assert_eq!(watch_parent_step(true, false), WatchStep::ParentDead);
    // 当前 child + 父活 → 继续。
    assert_eq!(watch_parent_step(true, true), WatchStep::Continue);
}

// ===== ChildSlot 退出协调（收割线程 mark_exited 唤醒 terminate 的 wait_exited）=====

#[test]
fn child_slot_wait_returns_true_when_marked() {
    let slot = ChildSlot::new(4242);
    let s2 = Arc::clone(&slot);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        s2.mark_exited();
    });
    // 收割线程 20ms 后 mark → wait（宽限 2s）应在期限内返 true。
    assert!(
        slot.wait_exited(Duration::from_secs(2)),
        "mark_exited 后 wait 应返 true（→ terminate 不 KILL）"
    );
}

#[test]
fn child_slot_wait_times_out_when_never_marked() {
    let slot = ChildSlot::new(1);
    // 从不 mark → 短宽限内超时返 false（→ terminate 升级 KILL）。
    assert!(!slot.wait_exited(Duration::from_millis(30)));
}

// ===== ReapGroup（对应 Go reapWG / waitReaps）=====

#[test]
fn reap_group_wait_returns_after_all_done() {
    let rg = ReapGroup::new();
    rg.add();
    rg.add();
    let r2 = Arc::clone(&rg);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(10));
        r2.done();
        r2.done();
    });
    // 两个在途 → done 归零后 wait 立即返回（不吃满 timeout）。
    let t0 = std::time::Instant::now();
    rg.wait(Duration::from_secs(5));
    assert!(t0.elapsed() < Duration::from_secs(4), "归零后应尽快返回");
}

#[test]
fn reap_group_wait_returns_immediately_when_empty() {
    let rg = ReapGroup::new();
    let t0 = std::time::Instant::now();
    rg.wait(Duration::from_secs(5)); // 计数已 0 → 立即返回。
    assert!(t0.elapsed() < Duration::from_secs(1));
}

#[test]
fn linux_lifecycle_has_no_host_forwarding_writer() {
    for source in [
        polaris_source_probe::crate_source!("platform/linux/server.rs"),
        polaris_source_probe::crate_source!("platform/linux/handler.rs"),
        polaris_source_probe::crate_source!("platform/linux/daemon.rs"),
    ] {
        assert!(!source.contains("set_forward_prod"));
        assert!(!source.contains("deps.set_forward"));
    }
}

/// 静态断言：ServerError 实现了 std::error::Error + Display。
#[test]
fn server_error_implements_error() {
    fn takes_error<E: std::error::Error>(_e: &E) {}
    let e = ServerError::Mkdir {
        dir: PathBuf::from("/x"),
        source: std::io::Error::new(std::io::ErrorKind::NotFound, "test"),
    };
    takes_error(&e);
    assert!(e.to_string().contains("/x"));
}

// ===== pid 复用误杀（复审 Medium，server.rs cleanup 腿）=====

/// 起一个本机短命子进程当「pid 的当前占有者」。不碰网络、不碰宿主状态。
fn spawn_sleeper() -> std::process::Child {
    std::process::Command::new("sleep")
        .arg("30")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("本机应能起 sleep（测试前置）")
}

/// 轮询等子进程退出；返回是否在预算内退出。
fn exited_within(child: &mut std::process::Child, budget: Duration) -> bool {
    let deadline = std::time::Instant::now() + budget;
    while std::time::Instant::now() < deadline {
        if child.try_wait().expect("try_wait").is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn child_slot_signal_if_live_delivers_only_before_reap() {
    // 正向：未收割 → 投递，且拿到的是本 slot 的 pid。
    let slot = ChildSlot::new(4242);
    let mut got = None;
    assert!(
        slot.signal_if_live(|pid| {
            got = Some(pid);
            Ok(())
        })
        .unwrap(),
        "未收割应投递"
    );
    assert_eq!(got, Some(4242));

    // 反向：已收割（wait 已返回 ⇒ pid 随时可能被系统复用）→ 一律不投递。
    let reaped = ChildSlot::new(4242);
    reaped.mark_exited();
    let mut delivered = false;
    assert!(
        !reaped
            .signal_if_live(|_| {
                delivered = true;
                Ok(())
            })
            .unwrap(),
        "已收割应返回未投递"
    );
    assert!(!delivered, "已收割的 pid 不得再收到任何信号");
}

/// cleanup 腿（`handle_cleanup` → `CoreSpawner::kill`）对已收割 pid 直发 SIGKILL = 误杀。
///
/// 用真进程做观察面：把一个**活着的**无关进程的 pid 装进一个已标记收割的 slot（正是 pid 复用后
/// 的现场形态），kill 必须打不到它；同一路径下未收割的 child 必须照杀（正向对照，防「kill 整个失效」
/// 也能让上半场变绿）。
#[test]
fn kill_skips_reaped_slot_but_still_kills_live_child() {
    let state = Arc::new(Mutex::new(HandlerState::new()));
    let spawner = AmbientCapsSpawner::new(state);

    // ① 反向：slot 已收割 → 不得投递（受害者进程必须活着）。
    let mut victim = spawn_sleeper();
    let victim_pid = victim.id();
    let victim_slot = ChildSlot::new(victim_pid);
    victim_slot.mark_exited();
    let victim_handle = victim_slot.handle.clone();
    spawner.slots.lock().unwrap().push(victim_slot);
    spawner.kill(&victim_handle);
    assert!(
        !exited_within(&mut victim, Duration::from_millis(300)),
        "已收割 slot 的 pid 收到了 SIGKILL —— 正是 pid 复用误杀"
    );
    let _ = victim.kill();
    let _ = victim.wait();

    // ② 正向对照：同一条 kill 路径，未收割的 slot 必须真杀掉。
    let mut live = spawn_sleeper();
    let live_pid = live.id();
    let live_slot = ChildSlot::new(live_pid);
    let live_handle = live_slot.handle.clone();
    spawner.slots.lock().unwrap().push(live_slot);
    spawner.kill(&live_handle);
    assert!(
        exited_within(&mut live, Duration::from_secs(3)),
        "未收割的 child 必须被 SIGKILL（否则上一条的绿无信息量）"
    );
}

/// terminate 的两条信号腿（TERM / 升级 KILL）同受身份判据约束 —— 注释宣称的
/// 「pid-复用安全」此前只有「slot 还在册」这一半。
#[test]
fn terminate_slot_sends_nothing_to_a_reaped_slot() {
    let mut sleeper = spawn_sleeper();
    let pid = sleeper.id();
    let slot = ChildSlot::new(pid);
    slot.mark_exited();
    let t0 = std::time::Instant::now();
    terminate_slot(&slot);
    // 已收割 → 不发 TERM；wait_exited 立即返 true → 不升级 KILL；整体近乎立即返回（不吃满 5s 宽限）。
    assert!(t0.elapsed() < Duration::from_secs(1), "已收割不应等宽限期");
    assert!(
        !exited_within(&mut sleeper, Duration::from_millis(300)),
        "已收割 slot 的 pid 收到了 TERM/KILL"
    );
    let _ = sleeper.kill();
    let _ = sleeper.wait();
}

struct ScriptedWaiter {
    steps: std::collections::VecDeque<std::io::Result<Option<ExitStatus>>>,
}

impl ChildWaiter for ScriptedWaiter {
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        self.steps.pop_front().unwrap_or(Ok(None))
    }
}

fn scripted_slot(pid: u32, steps: Vec<std::io::Result<Option<ExitStatus>>>) -> Arc<ChildSlot> {
    ChildSlot::with_waiter(
        CoreHandle::new(pid),
        Box::new(ScriptedWaiter {
            steps: steps.into(),
        }),
        None,
    )
}

fn exact_scripted_slot(
    pid: u32,
    byte: u8,
    steps: Vec<std::io::Result<Option<ExitStatus>>>,
) -> Arc<ChildSlot> {
    ChildSlot::with_waiter(
        CoreHandle::exact(
            NonZeroU32::new(pid).unwrap(),
            polaris_helper_proto::HelperBirthToken::from_bytes([byte; 16]),
        ),
        Box::new(ScriptedWaiter {
            steps: steps.into(),
        }),
        None,
    )
}

#[test]
fn hidden_birth_blocks_exact_admission_without_inventing_empty_or_already() {
    let state = Arc::new(Mutex::new(HandlerState::new()));
    let spawner = AmbientCapsSpawner::new(state);
    let hidden = exact_scripted_slot(4242, 1, vec![Ok(None)]);
    let target = hidden.handle.target().unwrap();
    spawner.slots.lock().unwrap().push(hidden);
    assert_eq!(
        spawner.scan_birth_admission(None),
        BirthAdmission::Blocked {
            target: Some(target),
            state: ReapBlockerState::Pending,
        }
    );
    assert!(spawner.has_exact_birth());

    let legacy = ChildSlot::new(4243);
    spawner.slots.lock().unwrap().push(legacy);
    assert!(matches!(
        spawner.scan_birth_admission(None),
        BirthAdmission::Blocked { .. }
    ));
}

#[test]
fn state_held_birth_without_native_slot_is_unknown_not_empty() {
    let state = Arc::new(Mutex::new(HandlerState::new()));
    let spawner = AmbientCapsSpawner::new(state);
    let missing = CoreHandle::exact(
        NonZeroU32::new(5151).unwrap(),
        polaris_helper_proto::HelperBirthToken::from_bytes([3; 16]),
    );
    assert_eq!(
        spawner.scan_birth_admission(Some(&missing)),
        BirthAdmission::Blocked {
            target: missing.target(),
            state: ReapBlockerState::Unknown,
        }
    );
}

#[test]
fn native_reap_tombstone_serves_late_stop_but_not_restarted_helper() {
    use std::os::unix::process::ExitStatusExt;
    let state = Arc::new(Mutex::new(HandlerState::new()));
    let spawner = AmbientCapsSpawner::new(Arc::clone(&state));
    let old = exact_scripted_slot(4242, 1, vec![Ok(Some(ExitStatus::from_raw(0)))]);
    let old_target = old.handle.target().unwrap();
    state.lock().unwrap().child = Some(ManagedChild::Running(old.handle.clone()));
    spawner.slots.lock().unwrap().push(Arc::clone(&old));
    run_reaper(
        &old.handle,
        &state,
        &old,
        &spawner.slots,
        &spawner.tombstones,
    );
    assert!(state.lock().unwrap().child.is_none());
    assert!(spawner.slots.lock().unwrap().is_empty());
    assert_eq!(spawner.stop_birth(&old_target), StopReap::Reaped);

    let successor = exact_scripted_slot(4242, 2, vec![Ok(None)]);
    let successor_target = successor.handle.target().unwrap();
    spawner.slots.lock().unwrap().push(Arc::clone(&successor));
    assert_eq!(
        spawner.stop_birth(&old_target),
        StopReap::Reaped,
        "late old Stop must not signal a successor with a reused PID"
    );
    assert!(matches!(successor.reap_fact(), LocalReapFact::Pending));
    assert!(successor
        .custody
        .lock()
        .unwrap()
        .termination_started
        .is_none());
    assert_ne!(old_target, successor_target);

    let restarted = AmbientCapsSpawner::new(Arc::new(Mutex::new(HandlerState::new())));
    assert_eq!(
        restarted.stop_birth(&old_target),
        StopReap::Unknown,
        "a daemon restart has no proof of the previous birth"
    );
}

#[test]
fn tombstones_are_bounded_and_only_native_reap_populates_them() {
    use std::os::unix::process::ExitStatusExt;
    let state = Arc::new(Mutex::new(HandlerState::new()));
    let spawner = AmbientCapsSpawner::new(Arc::clone(&state));
    let mut first = None;
    let mut last = None;
    for byte in 0..=REAP_TOMBSTONES as u8 {
        let slot = exact_scripted_slot(
            u32::from(byte) + 1,
            byte,
            vec![Ok(Some(ExitStatus::from_raw(0)))],
        );
        let target = slot.handle.target().unwrap();
        first.get_or_insert(target);
        last = Some(target);
        spawner.slots.lock().unwrap().push(Arc::clone(&slot));
        run_reaper(
            &slot.handle,
            &state,
            &slot,
            &spawner.slots,
            &spawner.tombstones,
        );
    }
    assert_eq!(spawner.tombstones.lock().unwrap().len(), REAP_TOMBSTONES);
    assert_eq!(spawner.stop_birth(&first.unwrap()), StopReap::Unknown);
    assert_eq!(spawner.stop_birth(&last.unwrap()), StopReap::Reaped);

    let unknown = exact_scripted_slot(
        9999,
        99,
        vec![Err(std::io::Error::other("native wait failed"))],
    );
    let unknown_target = unknown.handle.target().unwrap();
    spawner.slots.lock().unwrap().push(Arc::clone(&unknown));
    run_reaper(
        &unknown.handle,
        &state,
        &unknown,
        &spawner.slots,
        &spawner.tombstones,
    );
    assert_eq!(spawner.stop_birth(&unknown_target), StopReap::Unknown);
    assert!(spawner
        .slots
        .lock()
        .unwrap()
        .iter()
        .any(|slot| slot.handle.same_birth(&unknown.handle)));
}

#[test]
fn slot_removal_and_tombstone_publish_share_one_registry_lock_domain() {
    use std::os::unix::process::ExitStatusExt;
    use std::sync::mpsc;
    let state = Arc::new(Mutex::new(HandlerState::new()));
    let spawner = Arc::new(AmbientCapsSpawner::new(Arc::clone(&state)));
    let slot = exact_scripted_slot(5252, 5, vec![Ok(Some(ExitStatus::from_raw(0)))]);
    let target = slot.handle.target().unwrap();
    spawner.slots.lock().unwrap().push(Arc::clone(&slot));
    let LocalReapFact::Reaped(proof) = slot.reap_fact() else {
        panic!("native wait must reap")
    };
    let tombstone_lock = spawner.tombstones.lock().unwrap();
    let clear_slots = Arc::clone(&spawner.slots);
    let clear_tombstones = Arc::clone(&spawner.tombstones);
    let clear_state = Arc::clone(&state);
    let clear = std::thread::spawn(move || {
        clear_reaped_birth(&proof, &clear_state, &clear_slots, &clear_tombstones)
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while spawner.slots.try_lock().is_ok() {
        assert!(
            std::time::Instant::now() < deadline,
            "clear never acquired registry lock"
        );
        std::thread::yield_now();
    }
    let query_spawner = Arc::clone(&spawner);
    let (tx, rx) = mpsc::channel();
    let query = std::thread::spawn(move || tx.send(query_spawner.stop_birth(&target)).unwrap());
    assert!(
        rx.recv_timeout(Duration::from_millis(30)).is_err(),
        "Stop must not observe slot deletion before tombstone publication"
    );
    drop(tombstone_lock);
    clear.join().unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        StopReap::Reaped
    );
    query.join().unwrap();
}

#[test]
fn native_wait_error_retains_unknown_custody_and_blocks_signal() {
    let slot = scripted_slot(421, vec![Err(std::io::Error::other("fake wait failure"))]);
    assert!(matches!(slot.reap_fact(), LocalReapFact::Unknown));
    let mut signals = 0;
    assert!(!slot
        .signal_if_live(|_| {
            signals += 1;
            Ok(())
        })
        .unwrap());
    assert_eq!(signals, 0);
    assert!(matches!(slot.reap_fact(), LocalReapFact::Unknown));
    assert!(!slot.wait_exited(Duration::from_millis(1)));
}

#[test]
fn start_admission_scans_every_slot_and_unknown_wins() {
    let state = Arc::new(Mutex::new(HandlerState::new()));
    let spawner = AmbientCapsSpawner::new(state);
    let current = ChildSlot::new(610);
    let earlier_pending = ChildSlot::new(611);
    let earlier_unknown = scripted_slot(
        612,
        vec![Err(std::io::Error::other("unrecoverable native wait"))],
    );
    spawner
        .slots
        .lock()
        .unwrap()
        .extend([Arc::clone(&current), earlier_pending, earlier_unknown]);

    assert_eq!(
        spawner.scan_start_admission(Some(&current.handle)),
        StartAdmission::Blocked {
            pid: 612,
            state: ReapBlockerState::Unknown,
        },
        "an exact Running slot cannot hide an earlier unreaped birth"
    );
}

#[test]
fn termination_booking_is_single_worker_and_never_mints_reap() {
    let slot = ChildSlot::new(613);
    assert_eq!(slot.begin_or_poll_termination(), (StopReap::Pending, true));
    assert_eq!(
        slot.begin_or_poll_termination(),
        (StopReap::Pending, false),
        "a retry may poll but must not dispatch a second TERM/KILL worker"
    );
    assert!(matches!(slot.reap_fact(), LocalReapFact::Pending));
}

#[test]
fn failed_native_wait_cannot_clear_handler_or_registry_when_reaper_finishes() {
    let slot = scripted_slot(425, vec![Err(std::io::Error::other("fake wait failure"))]);
    let state = Arc::new(Mutex::new(HandlerState::new()));
    state.lock().unwrap().child = Some(ManagedChild::Running(slot.handle.clone()));
    let slots = Arc::new(Mutex::new(vec![Arc::clone(&slot)]));
    run_reaper(
        &slot.handle,
        &state,
        &slot,
        &slots,
        &Arc::new(Mutex::new(VecDeque::new())),
    );
    assert!(state
        .lock()
        .unwrap()
        .child
        .as_ref()
        .is_some_and(|h| h.handle().same_birth(&slot.handle)));
    assert!(Arc::ptr_eq(&slots.lock().unwrap()[0], &slot));
    assert!(matches!(slot.reap_fact(), LocalReapFact::Unknown));
}

#[test]
fn unknown_native_wait_stops_parent_watcher_without_probe_or_clear() {
    let slot = scripted_slot(427, vec![Err(std::io::Error::other("fake wait failure"))]);
    let state = Arc::new(Mutex::new(HandlerState::new()));
    state.lock().unwrap().child = Some(ManagedChild::Running(slot.handle.clone()));
    let slots = Arc::new(Mutex::new(vec![Arc::clone(&slot)]));
    assert!(matches!(slot.reap_fact(), LocalReapFact::Unknown));
    assert_eq!(
        slot.wait_outcome(Duration::from_secs(1)),
        ChildWaitOutcome::Unknown
    );
    watch_parent_loop(123, &slot.handle, &state, &slot, |_| {
        panic!("Unknown watcher must exit before probing parent")
    });
    assert!(state
        .lock()
        .unwrap()
        .child
        .as_ref()
        .is_some_and(|h| h.handle().same_birth(&slot.handle)));
    assert!(Arc::ptr_eq(&slots.lock().unwrap()[0], &slot));
}

#[test]
fn signal_success_or_error_never_mints_reaped_fact() {
    let slot = scripted_slot(422, vec![Ok(None), Ok(None), Ok(None)]);
    assert!(slot.signal_if_live(|_| Ok(())).unwrap());
    assert!(matches!(slot.reap_fact(), LocalReapFact::Pending));
    assert!(slot.signal_if_live(|_| Err(nix::Error::EIO)).is_err());
    assert!(matches!(slot.reap_fact(), LocalReapFact::Pending));
}

#[test]
fn late_old_birth_reaper_cannot_clear_successor_with_reused_pid() {
    let old = ChildSlot::new(423);
    let successor = ChildSlot::new(423);
    assert!(!old.handle.same_birth(&successor.handle));
    let state = Arc::new(Mutex::new(HandlerState::new()));
    state.lock().unwrap().child = Some(ManagedChild::Running(successor.handle.clone()));
    let slots = Arc::new(Mutex::new(vec![Arc::clone(&old), Arc::clone(&successor)]));
    old.mark_exited();
    let LocalReapFact::Reaped(old_proof) = old.reap_fact() else {
        panic!("old native wait must produce a same-birth fact");
    };
    clear_reaped_birth(
        &old_proof,
        &state,
        &slots,
        &Arc::new(Mutex::new(VecDeque::new())),
    );
    assert!(state
        .lock()
        .unwrap()
        .child
        .as_ref()
        .is_some_and(|h| h.handle().same_birth(&successor.handle)));
    let remaining = slots.lock().unwrap();
    assert_eq!(remaining.len(), 1);
    assert!(remaining[0].handle.same_birth(&successor.handle));
}

#[test]
fn mismatched_reaper_handle_cannot_clear_reaped_slot() {
    let slot = ChildSlot::new(428);
    slot.mark_exited();
    let wrong = CoreHandle::new(428);
    let state = Arc::new(Mutex::new(HandlerState::new()));
    state.lock().unwrap().child = Some(ManagedChild::Running(slot.handle.clone()));
    let slots = Arc::new(Mutex::new(vec![Arc::clone(&slot)]));
    run_reaper(
        &wrong,
        &state,
        &slot,
        &slots,
        &Arc::new(Mutex::new(VecDeque::new())),
    );
    assert!(state
        .lock()
        .unwrap()
        .child
        .as_ref()
        .is_some_and(|h| h.handle().same_birth(&slot.handle)));
    assert!(Arc::ptr_eq(&slots.lock().unwrap()[0], &slot));
}

#[test]
fn stale_handle_cannot_find_successor_slot_with_same_pid() {
    let state = Arc::new(Mutex::new(HandlerState::new()));
    let spawner = AmbientCapsSpawner::new(state);
    let old = CoreHandle::new(426);
    let successor = ChildSlot::new(426);
    spawner.slots.lock().unwrap().push(Arc::clone(&successor));
    assert!(spawner.find_slot(&old).is_none());
    assert!(spawner.find_slot(&successor.handle).is_some());
    assert!(matches!(
        spawner.local_reap_fact(&old),
        LocalReapFact::Unknown
    ));
}

#[test]
fn native_wait_and_signal_serialize_at_birth_lock() {
    use std::os::unix::process::ExitStatusExt;
    use std::sync::mpsc;

    struct HeldWaiter {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    }
    impl ChildWaiter for HeldWaiter {
        fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
            self.entered.send(()).unwrap();
            self.release.recv().unwrap();
            Ok(Some(ExitStatus::from_raw(0)))
        }
    }
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let slot = ChildSlot::with_waiter(
        CoreHandle::new(424),
        Box::new(HeldWaiter {
            entered: entered_tx,
            release: release_rx,
        }),
        None,
    );
    let for_reaper = Arc::clone(&slot);
    let reaper = std::thread::spawn(move || for_reaper.reap_fact());
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let for_signal = Arc::clone(&slot);
    let (started_tx, started_rx) = mpsc::channel();
    let (signal_tx, signal_rx) = mpsc::channel();
    let signal = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        let mut sent = false;
        let result = for_signal.signal_if_live(|_| {
            sent = true;
            Ok(())
        });
        signal_tx.send((result, sent)).unwrap();
    });
    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(signal_rx.recv_timeout(Duration::from_millis(30)).is_err());
    release_tx.send(()).unwrap();
    assert!(matches!(reaper.join().unwrap(), LocalReapFact::Reaped(_)));
    let (result, sent) = signal_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    signal.join().unwrap();
    assert!(!result.unwrap());
    assert!(!sent, "wait reaped before signal obtained the birth lock");
}

#[test]
fn real_local_child_yields_reaped_only_after_native_wait() {
    let child = spawn_sleeper();
    let handle = CoreHandle::new(child.id());
    let slot = ChildSlot::from_child(child, handle.clone());
    assert!(matches!(slot.reap_fact(), LocalReapFact::Pending));
    assert!(slot
        .signal_if_live(|pid| send_signal(pid, nix::sys::signal::Signal::SIGKILL))
        .unwrap());
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        match slot.reap_fact() {
            LocalReapFact::Pending if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            LocalReapFact::Reaped(proof) => {
                assert!(proof.birth.same_birth(&handle));
                assert!(!proof.status.success());
                break;
            }
            _ => panic!("real child must be reaped by its owned Child handle"),
        }
    }
}

#[test]
fn production_stop_poll_is_pending_until_native_reaper_clears_birth() {
    let child = spawn_sleeper();
    let handle = CoreHandle::new(child.id());
    let slot = ChildSlot::from_child(child, handle.clone());
    let state = Arc::new(Mutex::new(HandlerState {
        child: Some(ManagedChild::Stopping(handle.clone())),
        ..HandlerState::new()
    }));
    let spawner = AmbientCapsSpawner::new(Arc::clone(&state));
    spawner.slots.lock().unwrap().push(Arc::clone(&slot));
    spawn_reaper(
        handle.clone(),
        Arc::clone(&state),
        Arc::clone(&slot),
        Arc::clone(&spawner.slots),
        Arc::clone(&spawner.tombstones),
    );

    assert_eq!(
        spawner.terminate(&handle),
        StopReap::Pending,
        "dispatching TERM is not a successful Stop receipt"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        if state.lock().unwrap().child.is_none() && spawner.slots.lock().unwrap().is_empty() {
            spawner.wait_reaps(Duration::from_secs(1));
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("native Child::try_wait never produced the reap proof");
}

// ===== 连接并发闸的接线（复审 Medium：spawn_blocking 在鉴权之前，且此前无上限）=====

/// `dispatch` 必须在起阻塞任务**之前**过闸：超限连接当场关掉，闸内连接照常被接手。
///
/// 端到端走真 `dispatch`（不是只测 `ConnLimiter` 本身 —— 那份单测在 `platform::conn_limit`）：
/// 用 `UnixStream::pair()` 造纯本机 socketpair（不 bind 文件、不碰网络），对端是否**立刻**读到 EOF
/// 就是「快速失败 vs 被接手」的可观测差别。测试进程是非 root、authfile 不存在 ⇒ 对端 uid 未授权，
/// 走未授权那本账；用满后已授权 uid 的许可必须一个不少。
#[tokio::test]
async fn dispatch_refuses_connections_beyond_the_concurrency_cap() {
    use crate::platform::conn_limit::{
        MAX_CONCURRENT_CONNECTIONS, MAX_CONNECTIONS_PER_UID, MAX_UNAUTHORIZED_CONNECTIONS,
    };
    use tokio::io::AsyncReadExt;

    let dir = tempfile::tempdir().unwrap();
    let cfg = ServerConfig {
        sock_path: dir.path().join("helper.sock"),
        auth_file: dir.path().join("authorized-uids"),
        core_dir: None,
        console: true,
    };
    let server = ConnServer::new(&cfg);

    // 占满闸门：对端保持存活且不发数据 ⇒ 阻塞任务被按在读上，许可不归还。
    let mut peers = Vec::new();
    for _ in 0..MAX_UNAUTHORIZED_CONNECTIONS {
        let (client, srv) = tokio::net::UnixStream::pair().unwrap();
        server.dispatch(srv, None);
        peers.push(client);
    }

    let mut probe = [0u8; 1];
    // 正向对照：闸内的连接**没有**被关掉。缺了这条，下面的 EOF 断言对「dispatch 一律关连接」
    // 的实现同样成立 —— 那就成了无信息量的绿。
    assert!(
        tokio::time::timeout(Duration::from_millis(200), peers[0].read(&mut probe))
            .await
            .is_err(),
        "闸内连接被立刻关闭 ⇒ 判据不具区分力"
    );

    // 超限连接：`dispatch` 当场 drop stream ⇒ 对端立刻读到 EOF，而不是排队、也不是等满 5s 读超时。
    let (mut extra, srv) = tokio::net::UnixStream::pair().unwrap();
    server.dispatch(srv, None);
    let n = tokio::time::timeout(Duration::from_millis(200), extra.read(&mut probe))
        .await
        .expect("超限连接必须快速失败（不排队、不等 5s 读超时）")
        .expect("读超限连接");
    assert_eq!(n, 0, "超限连接的对端应立刻读到 EOF");

    // 未授权连接不占已授权 uid 的许可。
    let authorized: Vec<_> = (0..)
        .take(MAX_CONCURRENT_CONNECTIONS / MAX_CONNECTIONS_PER_UID)
        .flat_map(|uid| (0..MAX_CONNECTIONS_PER_UID).map(move |_| uid))
        .map(|uid| server.limiter.try_acquire(Some(uid)))
        .collect();
    assert!(
        authorized.iter().all(Option::is_some),
        "未授权连接占用了已授权 uid 的许可"
    );

    drop(peers);
}

/// 公共入口被未授权连接占满时，专属入口的请求照常得到应答（许可记在对端 uid 名下）。
#[tokio::test]
async fn private_endpoint_is_served_while_the_shared_endpoint_is_flooded() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let dir = tempfile::tempdir().unwrap();
    let cfg = ServerConfig {
        sock_path: dir.path().join("helper.sock"),
        auth_file: dir.path().join("authorized-uids"),
        core_dir: None,
        console: true,
    };
    let server = ConnServer::new(&cfg);
    let mut flood = Vec::new();
    for _ in 0..crate::platform::conn_limit::MAX_UNAUTHORIZED_CONNECTIONS + 4 {
        let (client, srv) = tokio::net::UnixStream::pair().unwrap();
        server.dispatch(srv, None);
        flood.push(client);
    }

    let uid = nix::unistd::getuid().as_raw();
    let (mut client, srv) = tokio::net::UnixStream::pair().unwrap();
    server.dispatch(srv, Some(uid));
    client.write_all(b"ping\n").await.unwrap();
    client.shutdown().await.unwrap();
    let mut reply = String::new();
    tokio::time::timeout(Duration::from_secs(2), client.read_to_string(&mut reply))
        .await
        .expect("private endpoint must answer during a shared-endpoint flood")
        .unwrap();
    assert!(reply.starts_with("OK pong "), "{reply}");
    drop(flood);
}

/// 专属入口上不是属主（也不是 root）的对端只能是属主放宽了 socket 权限：当场关闭，不占许可。
#[tokio::test]
async fn private_endpoint_closes_peers_other_than_its_owner() {
    use crate::platform::conn_limit::{MAX_CONCURRENT_CONNECTIONS, MAX_CONNECTIONS_PER_UID};
    use tokio::io::AsyncReadExt;

    let uid = nix::unistd::getuid().as_raw();
    if uid == 0 {
        return; // root 是任何专属入口的合法对端，这里区分不出「非属主」。
    }
    let dir = tempfile::tempdir().unwrap();
    let cfg = ServerConfig {
        sock_path: dir.path().join("helper.sock"),
        auth_file: dir.path().join("authorized-uids"),
        core_dir: None,
        console: true,
    };
    let server = ConnServer::new(&cfg);
    let mut probe = [0u8; 1];
    let mut held = Vec::new();
    for _ in 0..MAX_CONCURRENT_CONNECTIONS {
        let (mut client, srv) = tokio::net::UnixStream::pair().unwrap();
        assert_eq!(server.dispatch(srv, Some(uid + 1)), None);
        let n = tokio::time::timeout(Duration::from_millis(200), client.read(&mut probe))
            .await
            .expect("a non-owner peer must be closed at once")
            .unwrap();
        assert_eq!(n, 0);
        held.push(client);
    }
    // None of them took a permit: every authorized uid still gets its full share.
    let permits: Vec<_> = (0..)
        .take(MAX_CONCURRENT_CONNECTIONS / MAX_CONNECTIONS_PER_UID)
        .flat_map(|uid| (0..MAX_CONNECTIONS_PER_UID).map(move |_| uid))
        .map(|uid| server.limiter.try_acquire(Some(uid)))
        .collect();
    assert!(permits.iter().all(Option::is_some));
}

/// 公共入口认出的已授权对端 uid 交回 daemon，由它补建该 uid 的专属入口（`daemon.rs` 的 `ensure`）；
/// 未授权对端不交回，别人刷公共入口建不出入口。
#[tokio::test]
async fn shared_endpoint_hands_authorized_peers_to_ensure() {
    use crate::platform::conn_limit::file_stamp;
    let uid = nix::unistd::getuid().as_raw();
    if uid == 0 {
        return; // root 恒为已授权，区分不出未授权的一面。
    }
    let dir = tempfile::tempdir().unwrap();
    let cfg = ServerConfig {
        sock_path: dir.path().join("helper.sock"),
        auth_file: dir.path().join("authorized-uids"),
        core_dir: None,
        console: true,
    };
    std::fs::write(&cfg.auth_file, format!("{uid}\n")).unwrap();
    let dispatch = |server: &Arc<ConnServer>| {
        let (client, srv) = tokio::net::UnixStream::pair().unwrap();
        let handed = server.dispatch(srv, None);
        drop(client);
        handed
    };
    // 测试进程写的授权文件不归 root，不可信：未授权。
    assert_eq!(dispatch(&ConnServer::new(&cfg)), None);
    // 授权结论按授权文件身份戳缓存；这里直接记成已授权（root 属主的文件 CI 里造不出）。
    let server = ConnServer::new(&cfg);
    assert!(server
        .auth_cache
        .authorized(uid, file_stamp(&cfg.auth_file), || true));
    assert_eq!(dispatch(&server), Some(uid));
    // 专属入口上的连接不再交回（它已经在服务）。
    let (_client, srv) = tokio::net::UnixStream::pair().unwrap();
    assert_eq!(server.dispatch(srv, Some(uid)), None);
    // daemon 把交回的 uid 交给 `ensure`。
    let daemon = polaris_source_probe::crate_source!("platform/linux/daemon.rs")
        .split_whitespace()
        .collect::<String>();
    assert!(daemon.contains(
        "ifletSome(uid)=server.dispatch(stream,None){endpoints.ensure(uid,serve,stop);}"
    ));
}

/// 许可随阻塞任务结束归还 —— 否则闸门用满一次就永久关死，比没有闸更糟。
#[tokio::test]
async fn dispatch_permits_are_returned_when_the_connection_finishes() {
    use tokio::io::AsyncReadExt;

    let dir = tempfile::tempdir().unwrap();
    let cfg = ServerConfig {
        sock_path: dir.path().join("helper.sock"),
        auth_file: dir.path().join("authorized-uids"),
        core_dir: None,
        console: true,
    };
    let server = ConnServer::new(&cfg);

    // 占满闸门，但对端立刻半关闭写端 ⇒ handle 读到 EOF 即返回，许可归还。
    for _ in 0..crate::platform::conn_limit::MAX_UNAUTHORIZED_CONNECTIONS {
        let (client, srv) = tokio::net::UnixStream::pair().unwrap();
        server.dispatch(srv, None);
        drop(client);
    }

    // 归还是异步的（阻塞任务在另一线程收尾），故有界轮询而不是定睡一觉。
    let mut probe = [0u8; 1];
    for attempt in 0..100 {
        let (mut client, srv) = tokio::net::UnixStream::pair().unwrap();
        server.dispatch(srv, None);
        let refused = tokio::time::timeout(Duration::from_millis(50), client.read(&mut probe))
            .await
            .is_ok_and(|r| matches!(r, Ok(0)));
        if !refused {
            drop(client); // 别把这条连接留到 runtime 收尾时才断（阻塞任务要等满读超时）。
            return; // 已收到许可 ⇒ 闸门没有被关死。
        }
        assert!(attempt < 99, "许可始终未归还：闸门被一次用满就永久关死");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn reaped_birth_keeps_dns_responsibility_until_native_revert_succeeds() {
    struct Dns(bool);
    impl crate::platform::linux::resolved_dns::ResolvedDnsOps for Dns {
        fn takeover(&self, _: u32, _: &str, _: &str) -> Result<(), String> {
            unreachable!()
        }
        fn revert(&self, name: &str) -> Result<(), String> {
            assert_eq!(name, polaris_helper_proto::linux_dns::TUN_INTERFACE_NAME);
            if self.0 {
                Ok(())
            } else {
                Err("native revert failed".into())
            }
        }
    }
    for (success, upper_retired) in [(false, false), (true, false), (false, true), (true, true)] {
        let slot = ChildSlot::new(712);
        let state = Arc::new(Mutex::new(HandlerState::new()));
        {
            let mut state = state.lock().unwrap();
            state.child = Some(ManagedChild::Running(slot.handle.clone()));
            state.dns_owner = Some(1000);
            state.dns_birth = Some(slot.handle.clone());
            if upper_retired {
                state.retire_birth(&slot.handle);
            }
        }
        slot.mark_exited();
        let LocalReapFact::Reaped(proof) = slot.reap_fact() else {
            panic!("expected native wait");
        };
        clear_reaped_birth_with_dns(
            &proof,
            &state,
            &Arc::new(Mutex::new(vec![slot])),
            &Arc::new(Mutex::new(VecDeque::new())),
            &Dns(success),
        );
        let state = state.lock().unwrap();
        assert!(state.child.is_none());
        assert!(!state.dns_busy);
        assert_eq!(state.dns_owner, if success { None } else { Some(1000) });
        assert_eq!(state.dns_birth.is_some(), !success);
        assert_eq!(state.dns_cleanup_pending, !success);
    }
}

#[test]
fn reaper_hands_busy_dns_to_completion_and_never_reverts_another_birth() {
    struct Dns(std::sync::atomic::AtomicUsize);
    impl crate::platform::linux::resolved_dns::ResolvedDnsOps for Dns {
        fn takeover(&self, _: u32, _: &str, _: &str) -> Result<(), String> {
            unreachable!()
        }
        fn revert(&self, _: &str) -> Result<(), String> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }
    for same_birth in [true, false] {
        let old = ChildSlot::new(712);
        let next = ChildSlot::new(712); // numeric PID reuse is not physical identity
        let state = Arc::new(Mutex::new(HandlerState::new()));
        {
            let mut state = state.lock().unwrap();
            state.child = Some(ManagedChild::Running(next.handle.clone()));
            state.dns_owner = Some(1000);
            state.dns_birth = Some(if same_birth {
                old.handle.clone()
            } else {
                next.handle.clone()
            });
            state.dns_busy = same_birth;
        }
        old.mark_exited();
        let LocalReapFact::Reaped(proof) = old.reap_fact() else {
            panic!("missing native proof")
        };
        let dns = Dns(std::sync::atomic::AtomicUsize::new(0));
        clear_reaped_birth_with_dns(
            &proof,
            &state,
            &Arc::new(Mutex::new(vec![old, Arc::clone(&next)])),
            &Arc::new(Mutex::new(VecDeque::new())),
            &dns,
        );
        let state = state.lock().unwrap();
        assert!(state
            .child
            .as_ref()
            .unwrap()
            .handle()
            .same_birth(&next.handle));
        assert_eq!(state.dns_owner, Some(1000));
        assert_eq!(state.dns_cleanup_pending, same_birth);
        assert_eq!(dns.0.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}

#[test]
fn shutdown_tail_counter_does_not_certify_live_reader() {
    let group = ReapGroup::new();
    let tail = ReapTail::new(&group);
    assert!(!group.wait(Duration::ZERO));
    drop(tail);
    assert!(group.wait(Duration::ZERO));
}

#[test]
fn native_reap_revokes_old_writer_before_successor_without_waiting_for_pipe_eof() {
    use std::os::unix::process::ExitStatusExt;
    use std::sync::mpsc;

    struct ControlledReader {
        chunks: mpsc::Receiver<Vec<u8>>,
        next_read: mpsc::Sender<()>,
    }
    impl Read for ControlledReader {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.next_read.send(()).unwrap();
            let bytes = self.chunks.recv().unwrap();
            buffer[..bytes.len()].copy_from_slice(&bytes);
            Ok(bytes.len())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.log");
    std::fs::write(&path, b"prior").unwrap();
    let state = Arc::new(Mutex::new(HandlerState::new()));
    let spawner = AmbientCapsSpawner::new(state);
    let (chunks_tx, chunks_rx) = mpsc::channel();
    let (reads_tx, reads_rx) = mpsc::channel();
    let reader = PinnedReader {
        inner: ControlledReader {
            chunks: chunks_rx,
            next_read: reads_tx,
        },
        _directory: Arc::new(File::open(dir.path()).unwrap()),
        _tail: ReapTail::new(&spawner.reaps),
    };
    let log_custody = polaris_log_budget::spawn_pipe_loggers_with_file(
        Some(reader),
        None::<io::Empty>,
        &path,
        64,
        |opened| assert!(opened.is_some()),
    );
    assert!(
        std::fs::read(&path).unwrap().is_empty(),
        "Fresh is synchronous"
    );
    reads_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    chunks_tx.send(b"old-live".to_vec()).unwrap();
    reads_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    let slot = exact_scripted_slot(4242, 1, vec![Ok(Some(ExitStatus::from_raw(0)))]);
    slot.custody.lock().unwrap().log_custody = Some(log_custody);
    let target = slot.handle.target().unwrap();
    spawner.slots.lock().unwrap().push(slot);
    assert_eq!(spawner.stop_birth(&target), StopReap::Reaped);
    assert!(spawner.reaped_birth(&target));
    assert!(!spawner.has_exact_birth());
    assert_eq!(spawner.scan_birth_admission(None), BirthAdmission::Admitted);
    assert!(
        !spawner.wait_reaps(Duration::ZERO),
        "reader has not reached EOF"
    );

    let successor = polaris_log_budget::spawn_pipe_loggers_with_file(
        None::<io::Empty>,
        None::<io::Empty>,
        &path,
        64,
        |opened| assert!(opened.is_some()),
    );
    std::fs::write(&path, b"new-live").unwrap();
    chunks_tx.send(b"late-old".to_vec()).unwrap();
    reads_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"new-live");
    assert_eq!(
        std::fs::read(path.with_extension("log.1")).unwrap(),
        b"old-live"
    );
    successor.revoke().unwrap();
    chunks_tx.send(Vec::new()).unwrap();
    assert!(spawner.wait_reaps(Duration::from_secs(2)));
}
