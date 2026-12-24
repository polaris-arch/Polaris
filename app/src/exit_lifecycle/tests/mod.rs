use crate::commands::guard_scan::top_level_fn_body;
use crate::test_support::{crate_code, crate_root_code};

#[test]
fn native_desktop_window_closes_only_after_the_owner_commits() {
    use crate::commands::guard_scan::impl_method_body;

    let native = crate_code("slint_host/desktop.rs");
    let close = impl_method_body(&native, "    fn request_close(");
    let policy = close
        .find("resolve_close_action(self.cleanup.is_committed(), has_tray, minimize_to_tray)")
        .unwrap();
    let allow_close = close
        .find("CloseAction::AllowClose => return CloseRequestResponse::HideWindow")
        .unwrap();
    let hide = close.find("queue_lightweight(window)").unwrap();
    let queue = close.find("self.queue_quit(window)").unwrap();
    let shown = close
        .rfind("CloseRequestResponse::KeepWindowShown")
        .unwrap();
    assert!(policy < allow_close && allow_close < hide && hide < queue && queue < shown);

    let queued = impl_method_body(&native, "    pub(super) fn queue_quit(");
    let prepare = queued.find("owner.exit(ExitKind::Quit).await").unwrap();
    let committed = queued[prepare..].find("Ok(()) =>").unwrap() + prepare;
    let quit = queued.find("slint::quit_event_loop()").unwrap();
    assert!(prepare < committed && committed < quit);
    for body in [close, queued] {
        assert!(!body.contains("shutdown_begin") && !body.contains("mark_clean_exit"));
    }

    let privacy = crate_code("slint_host/privacy.rs");
    let bind = top_level_fn_body(&privacy, "pub(super) fn bind(");
    let shortcut = bind.find("if quit_shortcut.on_event(event)").unwrap();
    let submit = bind.find("quit.queue_quit(ui.as_weak())").unwrap();
    let handled = bind[submit..]
        .find("return EventResult::PreventDefault")
        .unwrap()
        + submit;
    assert!(shortcut < submit && submit < handled);
}

#[test]
fn native_restart_is_committed_once_and_relaunches_after_admission_release() {
    use crate::commands::guard_scan::impl_method_body;
    let native = crate_code("slint_host/desktop.rs");
    let restart = impl_method_body(&native, "    pub(crate) async fn restart(");
    let discover = restart.find("RestartLaunch::current()").unwrap();
    let ready = restart.find("self.prepare_exit().await?").unwrap();
    let commit = restart.find("commit_desktop_runtime_exit(").unwrap();
    let preserve_staged = restart.find("ExitKind::Restart").unwrap();
    let publish = restart.find("= Some(launch)").unwrap();
    let quit = restart.find("slint::quit_event_loop()").unwrap();
    assert!(discover < ready && ready < commit && commit < preserve_staged);
    assert!(preserve_staged < publish && publish < quit);
    assert_eq!(restart.matches("= Some(launch)").count(), 1);

    let run = top_level_fn_body(&native, "pub(crate) fn run(");
    let primary = run.find("let result = primary(").unwrap();
    let release = run.find("instance.release(&executor)").unwrap();
    let checked = run.find("result?").unwrap();
    let runtime = run.find("drop(executor)").unwrap();
    let launch = run.find("launch.start()?").unwrap();
    assert!(primary < release && release < checked && checked < runtime && runtime < launch);
}

#[test]
fn final_platform_exit_fences_dns_before_drain_but_normal_quit_keeps_its_flush() {
    let windows = crate_code("windows_session_end.rs");
    let final_exit = windows.split_once("WM_ENDSESSION => {").unwrap().1;
    let fence = final_exit
        .find("windows_session::begin_final_exit()")
        .unwrap();
    let dispatch = final_exit.find("(context.final_exit)()").unwrap();
    assert!(fence < dispatch);

    let session = crate_code("desktop_instance/session.rs");
    let skip = session.find("if final_exit.cleanup.is_finished()").unwrap();
    let drain = session
        .find(".block_on(final_exit.exit(ExitKind::Final))")
        .unwrap();
    assert!(skip < drain);

    let source = crate_code("exit_lifecycle.rs");
    let quit = top_level_fn_body(&source, "pub(crate) async fn request_desktop_runtime_quit(");
    assert!(!quit.contains("begin_final_exit"));
}

#[test]
fn only_ready_commit_owns_irreversible_shutdown_marker_and_restart_request() {
    let source = crate_code("exit_lifecycle.rs");
    let prepare = top_level_fn_body(&source, "pub(crate) async fn prepare_desktop_runtime_exit(");
    assert!(prepare.contains("state.prepare(&ports, EXIT_PREPARE_BUDGET).await"));
    assert!(!prepare.contains("mark_unless_restarting") && !prepare.contains("shutdown_begin"));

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
    assert!(started < begin && begin < parser && parser < wait && wait < mark && mark < finalized);
    assert!(!facade.contains("AppHandle") && !facade.contains("app.exit("));

    let host = crate_code("slint_host/desktop.rs");
    let commit = crate::commands::guard_scan::impl_method_body(
        &host,
        "    pub(crate) fn commit_prepared_exit(",
    );
    assert!(commit.contains("commit_desktop_runtime_exit("));
    assert!(commit.contains("&self.runtime"));
    assert!(commit.contains("|| self.recall.stop()"));
    assert!(!commit.contains("mark_unless_restarting"));
}

#[test]
fn android_last_window_commits_only_after_native_teardown_and_idle_admission() {
    use crate::commands::guard_scan::impl_method_body;
    use crate::test_support::repo_file;

    let native =
        repo_file("app/mobile/android/app/src/main/java/com/polaris2/app/PolarisNativeActivity.kt");
    let destroy = impl_method_body(&native, "    override fun onDestroy()");
    let candidates = destroy
        .find("current.get() === this && !isChangingConfigurations")
        .unwrap();
    let closed_ui = destroy.find("super.onDestroy()").unwrap();
    let socket_owner = destroy
        .find("!PolarisVpnService.hasSocketProtector()")
        .unwrap();
    let kotlin_fence = destroy
        .find("AndroidNativeAdmissionGate.ledger.admitIdleProcessExit(::nativeLastWindowClosed)")
        .unwrap();
    assert!(candidates < closed_ui && closed_ui < socket_owner && socket_owner < kotlin_fence);

    let host = crate_code("android_ui.rs");
    let closed = top_level_fn_body(&host, "pub fn native_last_window_closed(");
    let replacement = closed.find("host.is_some()").unwrap();
    let ready = closed
        .find("product.exit.admit_android_idle_exit(&product.runtime)")
        .unwrap();
    let spawn = closed.find("executor.spawn_blocking(").unwrap();
    let cleanup = closed
        .find("finish_android_idle_exit(ready, executor.handle())")
        .unwrap();
    let exit = closed.find("std::process::exit(0)").unwrap();
    assert!(replacement < ready && ready < spawn && spawn < cleanup && cleanup < exit);

    let source = crate_code("exit_lifecycle.rs");
    let admitted = impl_method_body(&source, "    pub(crate) fn admit_android_idle_exit<'a>(");
    assert!(
        admitted.find("self.is_committed()").unwrap()
            < admitted
                .find("runtime.proxy.fence_android_idle_exit()")
                .unwrap()
    );
    assert!(
        admitted
            .find("runtime.proxy.fence_android_idle_exit()")
            .unwrap()
            < admitted.find("self.progress.store(FINISHED,").unwrap()
    );

    let proxy = crate_code("runtime/proxy/lifecycle.rs");
    let fence = impl_method_body(&proxy, "    pub(crate) fn fence_android_idle_exit(");
    let lock = fence.find("self.android_main_token.lock()").unwrap();
    let idle = fence
        .find("custody.is_some() || !self.android_core_idle_without_custody()")
        .unwrap();
    let sealed = fence.find("*closing = true").unwrap();
    let generation = fence
        .find("self.claim_generation(None, LifecycleKind::Stop)")
        .unwrap();
    assert!(lock < idle && idle < sealed && sealed < generation);
    let supervision = crate_code("runtime/proxy/process_supervision.rs");
    let booking = impl_method_body(
        &supervision,
        "    pub(super) fn book_android_global_start_for_generation(",
    );
    assert!(
        booking.find("if *closing").unwrap()
            < booking
                .find("Self::book_android_global_start_locked(")
                .unwrap()
    );

    let finish = top_level_fn_body(&source, "pub(crate) fn finish_android_idle_exit(");
    let create = finish
        .find("subscription_create().shutdown_begin()")
        .unwrap();
    let parse = finish.find("subscription_parse().shutdown()").unwrap();
    let wait = finish
        .find("subscription_create().shutdown_wait()")
        .unwrap();
    let mark = finish
        .find("clean_exit::mark(runtime.config.dir())")
        .unwrap();
    let temp = finish.find("kill_inflight_temp_cores()").unwrap();
    let proxy = finish
        .find("executor.block_on(runtime.proxy.stop())")
        .unwrap();
    assert!(create < parse && parse < wait && wait < mark && mark < temp && temp < proxy);
}

#[test]
fn quit_entrypoints_consume_the_shared_prepare_gate() {
    let source = crate_code("slint_host/desktop.rs");
    let request =
        crate::commands::guard_scan::impl_method_body(&source, "    pub(crate) async fn exit(");
    let quitting = request.find("if matches!(kind, ExitKind::Quit)").unwrap();
    let shared_quit = request
        .find("exit_lifecycle::request_desktop_runtime_quit(")
        .unwrap();
    let final_ready = request.find("self.prepare_exit()").unwrap();
    let final_commit = request
        .find("self.commit_prepared_exit(ready, kind)")
        .unwrap();
    assert!(quitting < shared_quit && shared_quit < final_ready && final_ready < final_commit);
    assert!(request.contains("&self.runtime") && request.contains("&self.cleanup"));
    assert!(request.contains("|| self.recall.stop()"));
    let exit = crate_code("exit_lifecycle.rs");
    let shared = top_level_fn_body(&exit, "pub(crate) async fn request_desktop_runtime_quit(");
    let bound = shared
        .find("DesktopExitPorts::from_runtime(runtime)")
        .unwrap();
    let admit = shared
        .find(".request_quit_with(&ports, EXIT_PREPARE_BUDGET, || {")
        .unwrap();
    let finish = shared
        .find("finish_committed_desktop_exit(runtime, ExitKind::Quit, on_commit_started, on_committed)")
        .unwrap();
    assert!(bound < admit && admit < finish);
    assert!(!shared.contains("AppHandle") && !shared.contains("app.exit("));
    let actual =
        crate::commands::guard_scan::impl_method_body(&exit, "    async fn request_quit_with(");
    let prepare = actual.find("self.prepare(ports, budget).await?").unwrap();
    let commit = actual
        .find("ready.commit(ports.identity(), on_committed)")
        .unwrap();
    assert!(prepare < commit);
    let extras = crate_code("slint_extras.rs");
    let menu = crate::commands::guard_scan::impl_method_body(&extras, "    pub(crate) fn install(");
    let quit = menu.split_once("MenuAction::Quit =>").unwrap().1;
    assert!(
        quit.find("product.exit(ExitKind::Quit).await").unwrap()
            < quit.find("slint::quit_event_loop()").unwrap()
    );
    assert!(!quit.contains("app.exit("));
    assert!(!crate_root_code().contains("app_handle.exit(0)"));
}

#[test]
fn deb_removal_listener_replies_only_after_the_host_commits() {
    let source = crate_code("deb_removal.rs");
    let host = crate_code("desktop_instance/session.rs");
    let listen = host
        .find("crate::deb_removal::installed_exit_listener(")
        .unwrap();
    let commit = host.find("owner.exit(ExitKind::Final).await").unwrap();
    let stop = host[commit..].find("quit_window_loop").unwrap() + commit;
    let spawn = host
        .find(".map(|task| product.executor.spawn(task))")
        .unwrap();
    assert!(listen < commit && commit < stop && stop < spawn);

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
    let success_and_failure = transport[commit..].split_whitespace().collect::<String>();
    assert!(success_and_failure.starts_with(concat!(
        "matchprepare_and_commit().await{Ok(())=>{",
        "let_=tokio::time::timeout(Duration::from_secs(1),client.write_u8(CLEAN_EXIT)).await;",
        "exit();return;}",
        "Err(error)=>log::warn!",
    )));
    assert!(!transport.contains("AppHandle") && !transport.contains("tauri::"));
}

#[test]
fn ios_scene_disconnect_retires_its_surface_without_stopping_ne() {
    use crate::commands::guard_scan::impl_method_body;
    use crate::test_support::repo_file;

    let scene = repo_file("app/mobile/apple/polaris_iOS/PolarisSceneDelegate.swift");
    let disconnect = impl_method_body(&scene, "    func sceneDidDisconnect(");
    assert!(disconnect.contains("content?.disconnect()"));
    let content = impl_method_body(&scene, "    func disconnect()");
    assert!(content.contains("metal.disconnect()"));
    let metal = repo_file("app/mobile/apple/polaris_iOS/PolarisMetalContent.swift");
    let detach = impl_method_body(&metal, "    func disconnect()");
    assert!(detach.contains("polaris_ios_surface_destroy(attachment)"));

    let source = crate_code("slint_ios.rs");
    let retire = top_level_fn_body(&source, "extern \"C\" fn polaris_ios_surface_destroy(");
    assert!(retire.contains("*current == id") && retire.contains("drop(removed)"));
    for body in [&disconnect, &content, &detach, &retire] {
        for forbidden in [
            "prepare_desktop_exit",
            "prepare_desktop_runtime_exit",
            "commit_desktop_exit",
            "commit_desktop_runtime_exit",
            "finish_android_idle_exit",
            "mark_clean_exit",
            "shutdown_for_exit",
            "proxy.stop",
            "stopVPNTunnel",
        ] {
            assert!(
                !body.contains(forbidden),
                "iOS scene disconnect reached {forbidden}"
            );
        }
    }
}

#[test]
fn updater_must_prepare_before_detached_spawn_with_no_running_shortcut() {
    let body = top_level_fn_body(
        &crate_code("commands/updater/app_update.rs"),
        "async fn run_runtime_update_install(",
    );
    let stage = body.find("stage_install(state, &installer).await").unwrap();
    let prepare = body.find("host.prepare().await").unwrap();
    let spawn = body
        .find("update_install::spawn_detached_script(&dir, spec)")
        .unwrap();
    let commit = body.find("host.commit(ready)").unwrap();
    assert!(stage < prepare && prepare < spawn && spawn < commit);
    assert!(!body.contains("hand_apk_to_system_installer("));
    assert!(!body.contains("proxy.status().running") && !body.contains("proxy.stop().await"));
    assert!(body[prepare..spawn].contains("return Ok(ApiResponse::err_with_code("));
}

#[cfg(desktop)]
mod desktop {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
                if index == 3
                    && self
                        .change_identity_after_drain
                        .swap(false, Ordering::SeqCst)
                {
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
        assert!(!state.is_committed());
        assert!(ports.custody.iter().all(|c| c.load(Ordering::SeqCst) == 0));
        drop(ready);
        assert!(!state.is_committed());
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
            assert!(!state.is_committed());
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
        assert!(!state.is_committed());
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
        assert!(!state.is_committed());
        assert!(ports
            .admission_closed
            .iter()
            .all(|a| a.load(Ordering::SeqCst)));
        let retry = state.prepare(&ports, Duration::from_secs(1)).await.unwrap();
        assert_eq!(ports.trace.lock().unwrap().len(), drains + 4);
        retry.commit(ports.identity(), || {}).unwrap();
        assert!(state.is_finished());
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
        assert!(!state.is_committed());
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
    async fn normal_quit_blocks_recall_before_acknowledging_completed_cleanup() {
        use std::{
            future::Future,
            pin::pin,
            task::{Context, Waker},
        };

        let state = ExitCleanupState::default();
        let unrelated = ExitCleanupState::default();
        let owner = Arc::new(FakePorts::new());
        let terminal = AtomicUsize::new(0);
        let retained = StdMutex::new(Some(owner.clone()));
        let window_effects = AtomicUsize::new(0);
        let late_recall = || {
            if !state.is_committed() {
                window_effects.fetch_add(1, Ordering::SeqCst);
            }
        };
        assert!(!state.is_finished());
        assert!(!unrelated.is_finished());
        late_recall();
        assert_eq!(window_effects.load(Ordering::SeqCst), 1);
        let request = || {
            state.request_quit_with(&*owner, Duration::from_secs(1), || {
                // Keep the App alive and reject recall while the first owner has
                // the lease and is still committing its exit effects.
                assert!(state.is_committed());
                assert!(!state.is_finished());
                assert!(!unrelated.is_finished());
                let mut duplicate = pin!(state.wait_for_commit());
                assert!(duplicate
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending());
                assert_eq!(
                    owner
                        .trace
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|&&e| e == "main-fence")
                        .count(),
                    2,
                    "the second request reached the coordinator before this commit",
                );
                late_recall();
                let released = retained.lock().unwrap().take().expect("one retained owner");
                assert!(Arc::ptr_eq(&released, &owner));
                terminal.fetch_add(1, Ordering::SeqCst);
            })
        };
        let (first, second) = tokio::join!(request(), request());
        assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1);
        assert!(state.wait_for_commit().await);
        assert!(state.is_finished());
        assert!(request().await.unwrap_err().contains("已提交"));
        late_recall();
        assert_eq!(window_effects.load(Ordering::SeqCst), 1);
        assert_eq!(terminal.load(Ordering::SeqCst), 1);
        assert!(retained.lock().unwrap().is_none());
        assert!(owner.custody.iter().all(|c| c.load(Ordering::SeqCst) == 0));
        let trace = owner.trace.lock().unwrap();
        for name in ["main-drain", "login-drain", "temp-drain", "check-drain"] {
            assert_eq!(
                trace.iter().filter(|&&event| event == name).count(),
                1,
                "{name}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn normal_quit_never_commits_after_fence_drain_or_owner_failure() {
        let state = ExitCleanupState::default();
        let ports = FakePorts::new();
        let effects = AtomicUsize::new(0);
        let request = || {
            state.request_quit_with(&ports, Duration::from_millis(1), || {
                effects.fetch_add(1, Ordering::SeqCst);
            })
        };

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
        ports
            .change_identity_after_drain
            .store(true, Ordering::SeqCst);
        assert!(request().await.unwrap_err().contains("凭据失效"));
        assert!(!state.is_committed());
        assert_eq!(effects.load(Ordering::SeqCst), 0);

        // Ready belongs to the old identity; a different owner cannot retry
        // it. Only reacquiring the same owner can finish without a re-drain.
        assert!(request().await.unwrap_err().contains("运行时不匹配"));
        ports.identity.store(1, Ordering::SeqCst);
        let before = ports.trace.lock().unwrap().len();
        request().await.unwrap();
        assert_eq!(ports.trace.lock().unwrap().len(), before + 4);
        assert!(state.is_finished());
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
        assert!(!state.is_committed());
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
        use crate::runtime::proxy::tests::{
            helper_terminal_exit_fixture, install_dns_recovery_fixture,
        };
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
