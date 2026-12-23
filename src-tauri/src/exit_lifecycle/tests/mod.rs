use crate::commands::guard_scan::top_level_fn_body;
use crate::test_support::{crate_code, crate_root_code};

#[test]
fn exit_requested_preserves_c16_then_vetoes_unprepared_exit_without_business_shutdown() {
    let main = top_level_fn_body(&crate_root_code(), "fn run_legacy_host(");
    let start = main
        .find("tauri::RunEvent::ExitRequested { api, .. } => {")
        .unwrap();
    let end = main.find("tauri::RunEvent::Exit => {").unwrap();
    let leg = &main[start..end];
    let c16 = leg
        .find("ExitRequestedAction::PreserveLightweight")
        .unwrap();
    let c16_return = leg.find("return;").unwrap();
    let committed = leg
        .find("!exit_lifecycle::exit_is_committed(app_handle)")
        .unwrap();
    let veto = leg[committed..].find("api.prevent_exit();").unwrap() + committed;
    let prepare = leg.find("exit_lifecycle::queue_quit(app_handle);").unwrap();
    assert!(c16 < c16_return && c16_return < committed && committed < veto && veto < prepare);
    assert!(!leg.contains("shutdown_begin") && !leg.contains("mark_clean_exit"));
    assert!(main[end..].contains("exit_lifecycle::final_exit_best_effort(app_handle);"));
}

#[test]
fn final_platform_exit_fences_dns_before_drain_but_normal_quit_keeps_its_flush() {
    let source = crate_code("exit_lifecycle.rs");
    let final_exit = top_level_fn_body(&source, "pub(crate) fn final_exit_best_effort(");
    let committed = final_exit.find("if exit_is_committed(app)").unwrap();
    let early_return = final_exit[committed..].find("return;").unwrap() + committed;
    let fence = final_exit
        .find("windows_session::begin_final_exit()")
        .unwrap();
    let drain = final_exit.find("prepare_desktop_exit(app)").unwrap();
    assert!(committed < early_return && early_return < fence && fence < drain);
    let prepare = top_level_fn_body(&source, "pub(crate) async fn prepare_desktop_exit(");
    assert!(!prepare.contains("begin_final_exit"));
}

#[test]
fn only_ready_commit_owns_irreversible_shutdown_marker_and_restart_request() {
    let source = crate_code("exit_lifecycle.rs");
    for signature in [
        "pub(crate) async fn prepare_desktop_exit(",
        "pub(crate) async fn prepare_desktop_runtime_exit(",
    ] {
        let prepare = top_level_fn_body(&source, signature);
        assert!(
            !prepare.contains("mark_clean_exit")
                && !prepare.contains("mark_unless_restarting")
                && !prepare.contains("shutdown_begin")
        );
    }
    let prepare = top_level_fn_body(&source, "pub(crate) async fn prepare_desktop_exit(");
    assert!(prepare.contains("prepare_desktop_runtime_exit(&runtime, &state).await"));

    let facade = top_level_fn_body(&source, "pub(crate) fn commit_desktop_runtime_exit(");
    let identity = facade
        .find("DesktopExitPorts::from_runtime(runtime).identity()")
        .unwrap();
    let ready = facade.find("ready.commit(identity, || {").unwrap();
    assert_eq!(source.matches("finish_committed_desktop_exit(").count(), 3);
    let effects = top_level_fn_body(&source, "fn finish_committed_desktop_exit(");
    let finish = facade.find("finish_committed_desktop_exit(").unwrap();
    let started = effects.find("on_commit_started()").unwrap();
    let begin = effects
        .find("subscription_create().shutdown_begin()")
        .unwrap();
    let parser = effects.find("subscription_parse().shutdown()").unwrap();
    let wait = effects
        .find("subscription_create().shutdown_wait()")
        .unwrap();
    let mark = effects
        .find("crate::clean_exit::mark_unless_restarting(runtime.config.dir(), kind.restarting());")
        .unwrap();
    let finalized = effects.find("on_committed()").unwrap();
    assert!(identity < ready && ready < finish);
    assert!(
        started < begin
            && begin < parser
            && parser < wait
            && wait < mark
            && mark < finalized
    );
    assert!(!facade.contains("AppHandle") && !facade.contains("app.exit("));

    let commit = top_level_fn_body(&source, "pub(crate) fn commit_desktop_exit(");
    let delegate = commit.find("commit_desktop_runtime_exit(").unwrap();
    let kind = commit[delegate..].find("kind,").unwrap() + delegate;
    let quitting = commit.find("app.state::<QuitState>()").unwrap();
    let restart = commit.find("app.request_restart()").unwrap();
    assert!(delegate < kind && kind < quitting && quitting < restart);
    assert!(commit.contains("ExitKind::Quit => app.exit(0)"));
    assert!(commit.contains("ExitKind::Final => {}"));
    assert!(!commit.contains("mark_unless_restarting") && !commit.contains("RestartState"));

    // The older Android lifecycle still passes its own one-shot restart bit.
    let mobile = top_level_fn_body(&source, "fn mark_clean_exit(");
    assert!(mobile.contains("consume_restart_state(app)"));
    let consume = top_level_fn_body(&source, "fn consume_restart_state(");
    assert!(consume.contains("RestartState") && consume.contains("swap(false"));
}

#[test]
fn restart_and_all_quit_entrypoints_consume_the_shared_prepare_gate() {
    let restart = top_level_fn_body(
        &crate_code("commands/window.rs"),
        "pub async fn app_restart(",
    );
    assert!(
        restart.find("prepare_desktop_exit(&app).await").unwrap()
            < restart.find("commit_desktop_exit(").unwrap()
    );
    assert!(restart.contains("ExitKind::Restart"));
    let request = top_level_fn_body(
        &crate_code("exit_lifecycle.rs"),
        "pub(crate) async fn request_quit(",
    );
    assert!(
        request.find("desktop_exit_owners(app)?").unwrap()
            < request.find("request_desktop_runtime_quit(").unwrap()
    );
    assert!(request.contains("|| app.state::<QuitState>().0.store(true, Ordering::SeqCst)"));
    assert!(request.contains("|| app.exit(0)"));
    let exit = crate_code("exit_lifecycle.rs");
    let shared = top_level_fn_body(&exit, "pub(crate) async fn request_desktop_runtime_quit(");
    let bound = shared.find("DesktopExitPorts::from_runtime(runtime)").unwrap();
    let admit = shared
        .find(".request_quit_with(&ports, EXIT_PREPARE_BUDGET, || {")
        .unwrap();
    let finish = shared
        .find("finish_committed_desktop_exit(runtime, ExitKind::Quit, on_commit_started, on_committed)")
        .unwrap();
    assert!(bound < admit && admit < finish);
    assert!(!shared.contains("AppHandle") && !shared.contains("app.exit("));
    let actual = crate::commands::guard_scan::impl_method_body(
        &exit, "    async fn request_quit_with(",
    );
    let prepare = actual.find("self.prepare(ports, budget).await?").unwrap();
    let commit = actual
        .find("ready.commit(ports.identity(), on_committed)")
        .unwrap();
    assert!(prepare < commit);
    let tray = top_level_fn_body(&crate_code("tray/commands.rs"), "pub async fn tray_quit(");
    assert!(tray.contains("request_quit(&app).await") && !tray.contains("app.exit("));
    let menu = top_level_fn_body(&crate_code("app_tray.rs"), "pub(crate) fn run_menu_action(");
    assert!(
        menu.contains("MenuAction::Quit => crate::exit_lifecycle::queue_quit(app)")
            && !menu.contains("app.exit(")
    );
    assert!(!crate_root_code().contains("app_handle.exit(0)"));
}

#[cfg(target_os = "linux")]
#[test]
fn linux_session_observes_only_its_own_registered_commit_state() {
    use std::sync::atomic::Ordering;
    let paired = super::ExitCleanupState::default();
    let unrelated = super::ExitCleanupState::default();
    let read = paired.linux_commit_read();
    assert!(!read.is_committed());
    unrelated.committed.store(true, Ordering::SeqCst);
    assert!(!read.is_committed());
    paired.committed.store(true, Ordering::SeqCst);
    assert!(read.is_committed());
    assert!(
        paired.linux_commit_read().is_committed(),
        "a late reader sees the same commit"
    );
}

#[test]
fn deb_removal_listener_replies_only_after_the_host_commits() {
    let source = crate_code("deb_removal.rs");
    let host = top_level_fn_body(&source, "pub(crate) fn listen(");
    let prepare = host.find("prepare_desktop_exit(&app)").unwrap();
    let commit = host
        .find("commit_desktop_exit(&app, ready, ExitKind::Final)")
        .unwrap();
    let spawn = host.find("tauri::async_runtime::spawn(task)").unwrap();
    assert!(prepare < commit && commit < spawn);

    let transport = top_level_fn_body(&source, "pub(crate) fn installed_exit_listener");
    let installed = transport.find("installed_executable().is_err()").unwrap();
    let bind = transport.find("UnixListener::bind_addr(&address)").unwrap();
    let peer = transport.find("peer.uid() == 0").unwrap();
    let quit = transport.find("Ok(Ok(QUIT))").unwrap();
    let commit = transport.find("match prepare_and_commit().await").unwrap();
    let ack = transport.find("client.write_u8(CLEAN_EXIT)").unwrap();
    let exit = transport.find("exit();").unwrap();
    assert!(installed < bind && bind < peer && peer < quit && quit < commit);
    assert!(commit < ack && ack < exit);
    // A disconnected package manager (or timed-out ACK) must not veto an
    // already committed exit. The error leg must never reach ACK or exit.
    let success_and_failure = transport[commit..]
        .split_whitespace()
        .collect::<String>();
    assert!(success_and_failure.starts_with(concat!(
        "matchprepare_and_commit().await{Ok(())=>{",
        "let_=tokio::time::timeout(Duration::from_secs(1),client.write_u8(CLEAN_EXIT)).await;",
        "exit();return;}",
        "Err(error)=>log::warn!",
    )));
    assert!(!transport.contains("AppHandle") && !transport.contains("tauri::"));
}

#[test]
fn ios_host_quit_and_restart_preserve_ne_without_desktop_owner_receipts() {
    fn cfg_body<'a>(source: &'a str, predicate: &str) -> &'a str {
        let at = source.find(predicate).unwrap();
        let open = at + source[at..].find('{').unwrap();
        let mut depth = 0;
        for (index, byte) in source.as_bytes().iter().enumerate().skip(open) {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &source[open + 1..index];
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced cfg block");
    }
    let exit = crate_code("exit_lifecycle.rs");
    for signature in [
        "pub(crate) async fn request_quit(",
        "pub(crate) fn final_exit_best_effort(",
    ] {
        let body = top_level_fn_body(&exit, signature);
        let ios = cfg_body(&body, "#[cfg(target_os = \"ios\")]");
        for forbidden in [
            "prepare_desktop_exit",
            "commit_desktop_exit",
            "run_android_exit_once",
            "mark_clean_exit",
            "shutdown_for_exit",
            "proxy.stop",
        ] {
            assert!(
                !ios.contains(forbidden),
                "iOS host exit reached {forbidden}"
            );
        }
    }
    let restart = top_level_fn_body(
        &crate_code("commands/window.rs"),
        "pub async fn app_restart(",
    );
    let ios = cfg_body(&restart, "#[cfg(target_os = \"ios\")]");
    assert!(ios.contains("app.request_restart()"));
    assert!(!ios.contains("prepare_desktop_exit") && !ios.contains("commit_desktop_exit"));
    let desktop = cfg_body(
        &restart,
        "#[cfg(not(any(target_os = \"android\", target_os = \"ios\")))]",
    );
    assert!(
        desktop.find("prepare_desktop_exit").unwrap()
            < desktop.find("commit_desktop_exit").unwrap()
    );
    let run = crate_root_code();
    assert!(run.contains("#[cfg(not(any(target_os = \"android\", target_os = \"ios\")))]\n            if !exit_lifecycle::exit_is_committed"));
}

#[test]
fn updater_must_prepare_before_detached_spawn_with_no_running_shortcut() {
    let body = top_level_fn_body(
        &crate_code("commands/updater/app_update.rs"),
        "pub async fn update_install(",
    );
    let android = body
        .find("if plan.platform == update_install::InstallPlatform::Android")
        .unwrap();
    let prepare = body.find("prepare_desktop_exit(&app).await").unwrap();
    let spawn = body
        .find("update_install::spawn_detached_script(&dir, spec)")
        .unwrap();
    let commit = body.find("commit_desktop_exit(").unwrap();
    assert!(android < prepare && prepare < spawn && spawn < commit);
    assert!(!body.contains("proxy.status().running") && !body.contains("proxy.stop().await"));
    assert!(body[prepare..spawn].contains("return Ok(ApiResponse::err_with_code("));
}

#[cfg(desktop)]
mod desktop {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex as StdMutex;

    use super::super::*;

    #[test]
    fn desktop_exit_kind_preserves_staged_edits_only_for_restart() {
        assert!(!ExitKind::Quit.restarting());
        assert!(!ExitKind::Final.restarting());
        assert!(ExitKind::Restart.restarting());
    }

    struct FakePorts {
        identity: AtomicUsize,
        change_identity_after_drain: AtomicBool,
        fail_fence: AtomicBool,
        admission_closed: [AtomicBool; 4],
        custody: [AtomicUsize; 4],
        results: StdMutex<[Result<(), String>; 4]>,
        pending: AtomicBool,
        trace: StdMutex<Vec<&'static str>>,
    }

    impl FakePorts {
        fn new() -> Self {
            Self {
                identity: AtomicUsize::new(1),
                change_identity_after_drain: AtomicBool::new(false),
                fail_fence: AtomicBool::new(false),
                admission_closed: std::array::from_fn(|_| AtomicBool::new(false)),
                custody: std::array::from_fn(|_| AtomicUsize::new(1)),
                results: StdMutex::new(std::array::from_fn(|_| Ok(()))),
                pending: AtomicBool::new(false),
                trace: StdMutex::new(Vec::new()),
            }
        }

        fn fence(&self, index: usize, event: &'static str) -> Result<(), String> {
            self.admission_closed[index].store(true, Ordering::SeqCst);
            self.trace.lock().unwrap().push(event);
            if index == 0 && self.fail_fence.load(Ordering::SeqCst) {
                return Err("synthetic main admission fence denied".into());
            }
            Ok(())
        }

        async fn drain(&self, index: usize, event: &'static str) -> Result<(), String> {
            assert!(self
                .admission_closed
                .iter()
                .all(|a| a.load(Ordering::SeqCst)));
            self.trace.lock().unwrap().push(event);
            tokio::task::yield_now().await;
            if self.pending.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            let result = self.results.lock().unwrap()[index].clone();
            if result.is_ok() {
                self.custody[index].store(0, Ordering::SeqCst);
                if index == 3 && self.change_identity_after_drain.swap(false, Ordering::SeqCst) {
                    self.identity.store(7, Ordering::SeqCst);
                }
            }
            result
        }
    }

    #[async_trait]
    impl ExitPorts for FakePorts {
        fn identity(&self) -> RuntimeIdentity {
            [self.identity.load(Ordering::SeqCst), 2, 3]
        }

        fn fence_main(&self) -> Result<(), String> {
            self.fence(0, "main-fence")
        }

        fn fence_login(&self) -> Result<(), String> {
            self.fence(1, "login-fence")
        }

        fn fence_temp(&self) -> Result<(), String> {
            self.fence(2, "temp-fence")
        }

        fn fence_check(&self) -> Result<(), String> {
            self.fence(3, "check-fence")
        }

        async fn drain_check(&self) -> Result<(), String> {
            self.drain(3, "check-drain").await
        }

        async fn drain_main(&self) -> Result<(), String> {
            self.drain(0, "main-drain").await
        }

        async fn drain_login(&self) -> Result<(), String> {
            self.drain(1, "login-drain").await
        }

        async fn drain_temp(&self) -> Result<(), String> {
            self.drain(2, "temp-drain").await
        }
    }

    #[tokio::test]
    async fn every_admission_is_fenced_before_any_drain_and_prepare_has_no_commit_effects() {
        let state = ExitCleanupState::default();
        let ports = FakePorts::new();
        let ready = state.prepare(&ports, Duration::from_secs(1)).await.unwrap();
        assert_eq!(
            &ports.trace.lock().unwrap()[..4],
            &["main-fence", "login-fence", "temp-fence", "check-fence"]
        );
        assert!(!state.committed.load(Ordering::SeqCst));
        assert!(ports.custody.iter().all(|c| c.load(Ordering::SeqCst) == 0));
        drop(ready);
        assert!(!state.committed.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn any_unknown_or_error_preserves_custody_and_allows_a_later_successful_retry() {
        for failed_owner in 0..4 {
            let state = ExitCleanupState::default();
            let ports = FakePorts::new();
            ports.results.lock().unwrap()[failed_owner] = Err("same birth close unknown".into());
            let effects = AtomicUsize::new(0);
            assert!(state.prepare(&ports, Duration::from_secs(1)).await.is_err());
            assert_eq!(ports.custody[failed_owner].load(Ordering::SeqCst), 1);
            assert!(!state.committed.load(Ordering::SeqCst));
            assert_eq!(effects.load(Ordering::SeqCst), 0);
            ports.results.lock().unwrap()[failed_owner] = Ok(());
            let ready = state.prepare(&ports, Duration::from_secs(1)).await.unwrap();
            ready
                .commit(ports.identity(), || {
                    effects.fetch_add(1, Ordering::SeqCst);
                })
                .unwrap();
            assert_eq!(effects.load(Ordering::SeqCst), 1);
            assert_eq!(ports.custody[failed_owner].load(Ordering::SeqCst), 0);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn pending_or_timeout_never_produces_ready_or_retires_custody() {
        let state = ExitCleanupState::default();
        let ports = FakePorts::new();
        ports.pending.store(true, Ordering::SeqCst);
        let error = state
            .prepare(&ports, Duration::from_millis(50))
            .await
            .err()
            .unwrap();
        assert!(error.contains("超时"));
        assert!(ports.custody.iter().all(|c| c.load(Ordering::SeqCst) == 1));
        assert!(!state.committed.load(Ordering::SeqCst));
        ports.pending.store(false, Ordering::SeqCst);
        assert!(state.prepare(&ports, Duration::from_secs(1)).await.is_ok());
    }

    #[tokio::test]
    async fn detached_spawn_failure_keeps_ready_and_admissions_closed_for_retry() {
        let state = ExitCleanupState::default();
        let ports = FakePorts::new();
        let ready = state.prepare(&ports, Duration::from_secs(1)).await.unwrap();
        let drains = ports.trace.lock().unwrap().len();
        // The detached script failed before commit; dropping its held Ready is the production path.
        drop(ready);
        assert!(!state.committed.load(Ordering::SeqCst));
        assert!(ports
            .admission_closed
            .iter()
            .all(|a| a.load(Ordering::SeqCst)));
        let retry = state.prepare(&ports, Duration::from_secs(1)).await.unwrap();
        assert_eq!(ports.trace.lock().unwrap().len(), drains + 4);
        retry.commit(ports.identity(), || {}).unwrap();
        assert!(state.committed.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn runtime_bound_ready_rejects_another_runtime_without_commit_effects() {
        let state = ExitCleanupState::default();
        let ports = FakePorts::new();
        let ready = state.prepare(&ports, Duration::from_secs(1)).await.unwrap();
        let effects = AtomicUsize::new(0);
        assert!(ready
            .commit([7, 2, 3], || {
                effects.fetch_add(1, Ordering::SeqCst);
            })
            .is_err());
        assert_eq!(effects.load(Ordering::SeqCst), 0);
        assert!(!state.committed.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn concurrent_exit_requests_commit_once_and_cannot_spawn_two_installers() {
        let state = ExitCleanupState::default();
        let ports = FakePorts::new();
        let effects = AtomicUsize::new(0);
        let request = || async {
            let ready = state.prepare(&ports, Duration::from_secs(1)).await?;
            // Actual exit / restart / detached spawn effects must occur while this Ready owns the lock.
            ready.commit(ports.identity(), || {
                effects.fetch_add(1, Ordering::SeqCst);
            })
        };
        let (first, second) = tokio::join!(request(), request());
        assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1);
        assert_eq!(effects.load(Ordering::SeqCst), 1);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn normal_quit_drains_once_and_publishes_the_paired_commit_before_late_recall() {
        let state = ExitCleanupState::default();
        let read = state.linux_commit_read();
        let unrelated = ExitCleanupState::default().linux_commit_read();
        let owner = Arc::new(FakePorts::new());
        let terminal = AtomicUsize::new(0);
        let retained = StdMutex::new(Some(owner.clone()));
        let window_effects = AtomicUsize::new(0);
        let late_recall = || {
            if !read.is_committed() {
                window_effects.fetch_add(1, Ordering::SeqCst);
            }
        };
        assert!(!read.is_committed());
        assert!(!unrelated.is_committed());
        late_recall();
        assert_eq!(window_effects.load(Ordering::SeqCst), 1);
        let request = || state.request_quit_with(&*owner, Duration::from_secs(1), || {
            // Mirrors the installed late-recall read at the commit callback,
            // without dispatching a window event or invoking an AppRuntime.
            assert!(read.is_committed());
            assert!(!unrelated.is_committed());
            assert_eq!(
                owner.trace.lock().unwrap().iter().filter(|&&e| e == "main-fence").count(),
                2,
                "the second request reached the coordinator before this commit",
            );
            late_recall();
            let released = retained.lock().unwrap().take().expect("one retained owner");
            assert!(Arc::ptr_eq(&released, &owner));
            terminal.fetch_add(1, Ordering::SeqCst);
        });
        let (first, second) = tokio::join!(request(), request());
        assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1);
        assert!(request().await.unwrap_err().contains("已提交"));
        late_recall();
        assert_eq!(window_effects.load(Ordering::SeqCst), 1);
        assert_eq!(terminal.load(Ordering::SeqCst), 1);
        assert!(retained.lock().unwrap().is_none());
        assert!(owner.custody.iter().all(|c| c.load(Ordering::SeqCst) == 0));
        let trace = owner.trace.lock().unwrap();
        for name in ["main-drain", "login-drain", "temp-drain", "check-drain"] {
            assert_eq!(trace.iter().filter(|&&event| event == name).count(), 1, "{name}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn normal_quit_never_commits_after_fence_drain_or_owner_failure() {
        let state = ExitCleanupState::default();
        let ports = FakePorts::new();
        let effects = AtomicUsize::new(0);
        let request = || state.request_quit_with(&ports, Duration::from_millis(1), || {
            effects.fetch_add(1, Ordering::SeqCst);
        });

        ports.fail_fence.store(true, Ordering::SeqCst);
        assert!(request().await.unwrap_err().contains("fence denied"));
        assert_eq!(
            &*ports.trace.lock().unwrap(),
            &["main-fence", "login-fence", "temp-fence", "check-fence"],
        );
        assert!(ports.custody.iter().all(|c| c.load(Ordering::SeqCst) == 1));

        ports.fail_fence.store(false, Ordering::SeqCst);
        ports.results.lock().unwrap()[0] = Err("synthetic main drain unknown".into());
        assert!(request().await.unwrap_err().contains("drain unknown"));
        assert!(matches!(*state.phase.lock().await, ExitPhase::Pending));
        assert_eq!(ports.custody[0].load(Ordering::SeqCst), 1);
        assert_eq!(effects.load(Ordering::SeqCst), 0);

        ports.results.lock().unwrap()[0] = Ok(());
        ports.change_identity_after_drain.store(true, Ordering::SeqCst);
        assert!(request().await.unwrap_err().contains("凭据失效"));
        assert!(!state.committed.load(Ordering::SeqCst));
        assert_eq!(effects.load(Ordering::SeqCst), 0);

        // Ready belongs to the old identity; a different owner cannot retry
        // it. Only reacquiring the same owner can finish without a re-drain.
        assert!(request().await.unwrap_err().contains("运行时不匹配"));
        ports.identity.store(1, Ordering::SeqCst);
        let before = ports.trace.lock().unwrap().len();
        request().await.unwrap();
        assert_eq!(ports.trace.lock().unwrap().len(), before + 4);
        assert!(state.committed.load(Ordering::SeqCst));
        assert_eq!(effects.load(Ordering::SeqCst), 1);
    }


    #[tokio::test(start_paused = true)]
    async fn normal_quit_timeout_never_emits_a_terminal_effect() {
        let state = ExitCleanupState::default();
        let ports = FakePorts::new();
        ports.pending.store(true, Ordering::SeqCst);
        let result = state
            .request_quit_with(&ports, Duration::from_millis(1), || {
                panic!("timeout is not Ready");
            })
            .await;
        assert!(result.unwrap_err().contains("超时"));
        assert!(ports.custody.iter().all(|c| c.load(Ordering::SeqCst) == 1));
        assert!(matches!(*state.phase.lock().await, ExitPhase::Pending));
        assert!(!state.committed.load(Ordering::SeqCst));
    }

    /// Main drain is the real ProxyRuntime path; only the unrelated owners and OS
    /// DNS operations are fixtures. No application/service/device removal is used.
    struct DnsExitPorts {
        proxy: Arc<crate::runtime::proxy::ProxyRuntime>,
    }
    #[async_trait]
    impl ExitPorts for DnsExitPorts {
        fn identity(&self) -> RuntimeIdentity {
            [0, Arc::as_ptr(&self.proxy) as usize, 0]
        }
        fn fence_main(&self) -> Result<(), String> {
            self.proxy.begin_shutdown()
        }
        fn fence_login(&self) -> Result<(), String> {
            Ok(())
        }
        fn fence_temp(&self) -> Result<(), String> {
            Ok(())
        }
        fn fence_check(&self) -> Result<(), String> {
            Ok(())
        }
        async fn drain_main(&self) -> Result<(), String> {
            self.proxy.shutdown_for_exit().await
        }
        async fn drain_login(&self) -> Result<(), String> {
            Ok(())
        }
        async fn drain_temp(&self) -> Result<(), String> {
            Ok(())
        }
        async fn drain_check(&self) -> Result<(), String> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn dns_failure_denies_exit_ready_and_preserves_full_removal_material_until_retry() {
        use crate::runtime::proxy::tests::{install_dns_recovery_fixture, test_runtime_recording};
        use crate::runtime::uninstall::{self, StepOutcome, UninstallOps};
        struct Removal {
            config: std::path::PathBuf,
            calls: AtomicUsize,
        }
        impl UninstallOps for Removal {
            fn disable_autostart(&self) -> StepOutcome {
                StepOutcome::done("fixture")
            }
            fn uninstall_helper(&self) -> StepOutcome {
                StepOutcome::done("fixture")
            }
            fn remove_user_config(&self) -> StepOutcome {
                self.calls.fetch_add(1, Ordering::SeqCst);
                std::fs::remove_dir_all(&self.config).unwrap();
                StepOutcome::done("temporary fixture only")
            }
            fn remove_cache_dir(&self) -> StepOutcome {
                StepOutcome::done("fixture")
            }
            fn remove_preferences(&self) -> StepOutcome {
                StepOutcome::done("fixture")
            }
            fn remove_app(&self) -> StepOutcome {
                StepOutcome::done("fixture")
            }
        }
        let (proxy, dir, _) = test_runtime_recording();
        let dns = install_dns_recovery_fixture(&proxy);
        let removal = Removal {
            config: dir.to_path_buf(),
            calls: AtomicUsize::new(0),
        };
        let ports = DnsExitPorts { proxy };
        let state = ExitCleanupState::default();
        let prepare_and_remove = || async {
            let ready = state
                .prepare(&ports, Duration::from_secs(5))
                .await?
                .for_uninstall(&removal.config)?;
            // Same authority boundary as app_uninstall_all: no deletion pipeline
            // exists without Ready, and Ready remains held throughout the pipeline.
            let report = uninstall::run_uninstall(
                crate::i18n::Lang::EnUS,
                &removal,
                StepOutcome::done("exit confirmed"),
            );
            drop(ready);
            Ok::<_, String>(report)
        };
        assert!(prepare_and_remove().await.is_err());
        assert_eq!(removal.calls.load(Ordering::SeqCst), 0);
        assert_eq!(std::fs::read(&dns.marker).unwrap(), dns.original_marker);
        assert!(matches!(*state.phase.lock().await, ExitPhase::Pending));
        dns.fail_restore.store(false, Ordering::SeqCst);
        // A disabled service may still own a proxy snapshot after DNS recovery.
        let deferred = removal
            .config
            .join(polaris_system_integration::PROXY_MARKER_FILENAME);
        std::fs::write(&deferred, b"deferred proxy").unwrap();
        assert!(prepare_and_remove().await.is_err());
        assert!(!dns.marker.exists());
        assert_eq!(removal.calls.load(Ordering::SeqCst), 0);
        assert_eq!(std::fs::read(&deferred).unwrap(), b"deferred proxy");
        assert!(matches!(*state.phase.lock().await, ExitPhase::Pending));
        std::fs::remove_file(deferred).unwrap();
        assert!(prepare_and_remove().await.is_ok());
        assert_eq!(removal.calls.load(Ordering::SeqCst), 1);
        assert!(!removal.config.exists());
        assert!(!dns.marker.exists());
    }

    /// Ordinary exit closes this App's owners, not all clients of the shared helper.
    /// Main uses real helper terminal replay; unrelated owner drains are fixtures.
    #[cfg(target_os = "linux")]
    struct HelperTerminalExitPorts {
        proxy: Arc<crate::runtime::proxy::ProxyRuntime>,
        other: FakePorts,
    }
    #[cfg(target_os = "linux")]
    #[async_trait]
    impl ExitPorts for HelperTerminalExitPorts {
        fn identity(&self) -> RuntimeIdentity {
            [0, Arc::as_ptr(&self.proxy) as usize, 0]
        }
        fn fence_main(&self) -> Result<(), String> {
            self.other.fence(0, "main-fence")?;
            self.proxy.begin_shutdown()
        }
        fn fence_login(&self) -> Result<(), String> {
            self.other.fence(1, "login-fence")
        }
        fn fence_temp(&self) -> Result<(), String> {
            self.other.fence(2, "temp-fence")
        }
        fn fence_check(&self) -> Result<(), String> {
            self.other.fence(3, "check-fence")
        }
        async fn drain_main(&self) -> Result<(), String> {
            self.proxy.shutdown_for_exit().await?;
            self.other.drain(0, "main-drain").await
        }
        async fn drain_login(&self) -> Result<(), String> {
            self.other.drain(1, "login-drain").await
        }
        async fn drain_temp(&self) -> Result<(), String> {
            self.other.drain(2, "temp-drain").await
        }
        async fn drain_check(&self) -> Result<(), String> {
            self.other.drain(3, "check-drain").await
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn helper_local_terminal_allows_normal_quit_only_after_all_app_drains() {
        use crate::runtime::proxy::tests::helper_terminal_exit_fixture;
        for rollback in [false, true] {
            let (proxy, _dir, frames) = helper_terminal_exit_fixture(rollback).await;
            let ports = HelperTerminalExitPorts {
                proxy,
                other: FakePorts::new(),
            };
            let state = ExitCleanupState::default();
            for owner in 1..4 {
                ports.other.results.lock().unwrap()[owner] =
                    Err("original owner remains pending".into());
                assert!(state.prepare(&ports, Duration::from_secs(5)).await.is_err());
                assert!(matches!(*state.phase.lock().await, ExitPhase::Pending));
                assert_eq!(
                    frames.lock().unwrap().len(),
                    1,
                    "terminal replay must not send a second IPC"
                );
                ports.other.results.lock().unwrap()[owner] = Ok(());
            }
            let ready = state.prepare(&ports, Duration::from_secs(5)).await.unwrap();
            assert_eq!(frames.lock().unwrap().len(), 1);
            let committed = AtomicBool::new(false);
            ready
                .commit(ports.identity(), || committed.store(true, Ordering::SeqCst))
                .unwrap();
            assert!(committed.load(Ordering::SeqCst));
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn helper_terminal_cannot_bypass_confirmed_dns_restoration() {
        use crate::runtime::proxy::tests::{helper_terminal_exit_fixture, install_dns_recovery_fixture};
        let (proxy, _dir, frames) = helper_terminal_exit_fixture(true).await;
        let dns = install_dns_recovery_fixture(&proxy);
        let ports = HelperTerminalExitPorts {
            proxy,
            other: FakePorts::new(),
        };
        let state = ExitCleanupState::default();
        assert!(state.prepare(&ports, Duration::from_secs(5)).await.is_err());
        assert!(matches!(*state.phase.lock().await, ExitPhase::Pending));
        assert_eq!(std::fs::read(&dns.marker).unwrap(), dns.original_marker);
        assert_eq!(frames.lock().unwrap().len(), 1);
        dns.fail_restore.store(false, Ordering::SeqCst);
        assert!(state.prepare(&ports, Duration::from_secs(5)).await.is_ok());
        assert!(!dns.marker.exists());
        assert_eq!(frames.lock().unwrap().len(), 1);
    }
}
