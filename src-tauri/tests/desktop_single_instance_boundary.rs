//! Hardware-independent checks around the real launch and callback sources.
//! The Windows two-process IPC cases live in the vendored plugin's instance_lock suite;
//! this file doesn't stand in for their native execution.

const APP: &str = include_str!("../src/lib.rs");
const STARTUP: &str = include_str!("../src/startup.rs");
const PROFILE: &str = include_str!("../src/desktop_profile_transfer.rs");
const DESKTOP_BOOT: &str = include_str!("../src/desktop_runtime_init.rs");
const APP_RUNTIME: &str = include_str!("../src/runtime.rs");
const SLINT_STAGE: &str = include_str!("../src/slint_desktop.rs");
const SLINT_RUNNER: &str = include_str!("../../experiments/slint-skia/native-app/src/main.rs");
const SLINT_WINDOW: &str =
    include_str!("../../experiments/slint-skia/desktop-surface/src/window.rs");
const SLINT_WINDOW_ADAPTER: &str =
    include_str!("../../experiments/slint-skia/native-app/src/dashboard_window.rs");
const LINUX_INSTANCE: &str = include_str!("../../crates/polaris-linux-instance/src/lib.rs");
const LINUX_PLUGIN: &str =
    include_str!("../../vendor/tauri-plugin-single-instance/src/platform_impl/linux.rs");
const WIN: &str =
    include_str!("../../vendor/tauri-plugin-single-instance/src/platform_impl/windows.rs");
const WIN_GATE: &str = include_str!("../src/windows_single_instance.rs");
const TAURI_APP: &str = include_str!("../../vendor/tauri/src/app.rs");

#[path = "../src/desktop_recall_startup.rs"]
mod desktop_recall;

fn between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let body = source.split_once(start).expect("missing start anchor").1;
    body.split_once(end).expect("missing end anchor").0
}

fn in_order(source: &str, markers: &[&str]) {
    let mut remainder = source;
    for marker in markers {
        remainder = remainder
            .split_once(marker)
            .unwrap_or_else(|| panic!("missing or out-of-order: {marker}"))
            .1;
    }
}

#[test]
fn desktop_starts_background_work_only_after_its_runtime_and_exit_are_managed() {
    let setup = between(APP, "let desktop_product = desktop_runtime_permit.start_product", "windows_session_end::install");
    let mobile = between(setup, "recover_system_proxy_on_startup());", "let install_window_lifecycle");
    in_order(
        mobile,
        &[
            "#[cfg(not(desktop))]\n            app_runtime",
            "spawn_warp_drain(app_runtime.http.clone())",
            "require_builtin_rule_repair",
            "#[cfg(mobile)]\n            if let Some(config) = builtin_rule_check_config",
            "check_builtin_rule_streams_on_open(&config)",
        ],
    );
    let desktop = setup.split_once("desktop_product.publish_to(").unwrap().1;
    in_order(
        desktop,
        &[
            "|owner| app.manage(owner)",
            "install_window_lifecycle();",
            "app.manage(exit_cleanup)",
            ")?;",
            "#[cfg(desktop)]",
            "let owner = app.state::<AppRuntime>();",
            "owner.mesh.clone().spawn_warp_drain(owner.http.clone());",
            "let proxy = owner.proxy.clone();",
            "check_builtin_rule_streams_on_open(&config)",
            "check_builtin_rules_on_open(&config, &core)",
        ],
    );
    assert_eq!(setup.matches("check_builtin_rules_on_open").count(), 1);
    assert_eq!(setup.matches("spawn_warp_drain").count(), 2);
}

#[test]
fn plugin_is_registered_before_app_runtime_and_releases_startup_gate_after_validation() {
    in_order(
        APP,
        &[
            "windows_single_instance::StartupGate::acquire(&single_instance_identifier)",
            ".plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd|",
            "let desktop_product = desktop_runtime_permit.start_product(workspace)?;",
            ".build(ctx)",
            "windows_single_instance::verify_listener(&single_instance_identifier)",
            "drop(single_instance_startup_gate);",
            "app.run(move",
        ],
    );
    let readiness = between(WIN_GATE, "pub fn verify_listener", "fn wide");
    in_order(
        readiness,
        &[
            "FindWindowW(",
            "if listener.is_null()",
            "GetWindowThreadProcessId(listener, &mut listener_pid)",
            "listener_pid != unsafe { GetCurrentProcessId() }",
            "Ok(())",
        ],
    );
}

#[test]
fn desktop_product_uses_the_admitted_root_without_granting_it_to_staging() {
    in_order(
        APP,
        &[
            "let workspace = match desktop_profile_transfer::prepare_on_start(",
            "let desktop_runtime_permit = desktop_runtime_init::claim()?;",
            "let desktop_product = desktop_runtime_permit.start_product(workspace)?;",
            "let app_runtime = desktop_product.runtime();",
            "desktop_product.publish_to(",
            "|owner| app.manage(owner),",
            "|exit_cleanup| {",
            "install_window_lifecycle();",
            "app.manage(exit_cleanup)",
            ")?;",
            "linux_session_end::install(app.handle());",
            "deb_removal::listen(app.handle());",
        ],
    );
    let admit = between(
        APP,
        "let workspace = match desktop_profile_transfer::prepare_on_start(",
        "let config_dir = workspace.root().to_path_buf();",
    );
    in_order(
        admit,
        &[
            "Err(error) =>",
            "report_transfer_error(app.handle(), &error);",
            "return Ok(());",
        ],
    );
    in_order(
        DESKTOP_BOOT,
        &[
            "fn start_product(",
            "workspace: crate::desktop_profile_transfer::InstalledDesktopWorkspace",
            "self.prepare_product(",
            "AppRuntime::start_admitted_desktop_product(workspace)",
            "ExitCleanupState::default,",
            "let runtime = build_runtime()?;",
            "let exit = build_exit();",
        ],
    );
    let desktop_handoff = between(
        APP,
        "desktop_product.publish_to(",
        "#[cfg(target_os = \"android\")]",
    );
    assert!(desktop_handoff.trim_end().ends_with(")?;"));
    in_order(
        DESKTOP_BOOT,
        &[
            "fn publish_to(",
            "self.permit.publish_checked(||",
            "if !install_runtime(self.runtime)",
            "if !install_exit(self.exit)",
            "fn publish_checked(",
            "self.slot.phase.store(HANDOFF, Ordering::Release);",
            "install()?;",
            "self.publish(());",
            "== Err(HANDOFF)",
            "self.slot.phase.store(REFUSED, Ordering::Release);",
        ],
    );
    let constructor = between(
        APP_RUNTIME,
        "pub(crate) fn start_admitted_desktop_product(",
        "pub fn config(&self)",
    );
    in_order(
        constructor,
        &[
            "workspace: crate::desktop_profile_transfer::InstalledDesktopWorkspace",
            "workspace.start_runtime(|root|",
            "core_paths::init_base_dir(root.clone());",
            "Self::new(root)",
        ],
    );
    let isolated = between(
        SLINT_STAGE,
        "pub fn isolated()",
        "pub fn isolated_profile_path(",
    );
    in_order(
        isolated,
        &[
            "StagingDesktopWorkspace::admit_fresh_staging(root)",
            "workspace.start_runtime(AppRuntime::new)",
        ],
    );
    assert!(!isolated.contains("start_admitted_desktop_product"));
    assert!(!isolated.contains("InstalledDesktopWorkspace"));
    let prepare = between(PROFILE, "pub(crate) fn prepare_on_start(", "fn transfer_from(");
    in_order(
        prepare,
        &[
            "io::Result<InstalledDesktopWorkspace>",
            "InstalledDesktopWorkspace::admit(current, |current|",
            "transfer_from(&legacy, current)",
            "legacy_source_at(",
            "pending_takeover,",
        ],
    );
    assert!(!isolated.contains("init_base_dir"));
}

#[test]
fn deb_removal_preflight_does_not_boot_a_workspace_or_a_second_app() {
    let startup = between(APP, "pub fn run() {", "let has_display");
    let preflight = startup.split_once("let args: Vec<String>").unwrap().1;
    let compact = preflight.split_whitespace().collect::<String>();
    assert!(compact.contains(concat!(
        "#[cfg(target_os=\"linux\")]",
        "ifargs.get(1).is_some_and(|arg|arg==deb_removal::CHECK_ARG){",
        "std::process::exit(i32::from(args.len()!=2||deb_removal::prepare().is_err(),));}",
    )));
    assert_eq!(startup.matches("deb_removal::prepare()").count(), 1);
    for not_allowed in [
        "prepare_on_start(",
        "desktop_runtime_init::claim(",
        "tauri::generate_context!",
        "tauri::Builder",
        "deb_removal::listen(",
    ] {
        assert!(!startup.contains(not_allowed));
    }
    let product = APP.split_once("pub fn run() {").unwrap().1;
    in_order(
        product,
        &[
            "arg == deb_removal::CHECK_ARG",
            ".plugin(tauri_plugin_single_instance::init(",
            "desktop_profile_transfer::prepare_on_start(",
            "desktop_runtime_permit.start_product(workspace)?;",
            ".build(ctx)",
            "deb_removal::listen(app.handle());",
            "app.run(move",
        ],
    );
}

#[test]
fn only_the_pre_runtime_blocked_startup_may_skip_exit_preparation() {
    let module = include_str!("../src/deb_removal.rs");
    let host = between(
        module,
        "pub(crate) fn listen(",
        "pub(crate) fn installed_exit_listener",
    );
    in_order(
        host,
        &[
            "installed_exit_listener(",
            "if crate::transfer_blocked(&app)",
            "Ok(())",
            "} else {",
            "prepare_desktop_exit(&app)",
            "commit_desktop_exit(&app, ready, ExitKind::Final)",
        ],
    );
    assert_eq!(host.matches("Ok(())").count(), 1);
    assert_eq!(APP.matches("app.manage(PreviousProfile::Blocked)").count(), 1);
    let startup = between(
        APP,
        "let workspace = match desktop_profile_transfer::prepare_on_start(",
        "let desktop_runtime_permit = desktop_runtime_init::claim()?;",
    );
    in_order(
        startup,
        &["Err(error) =>", "report_transfer_error(app.handle(), &error);", "return Ok(());"],
    );
    let blocked = between(APP, "fn transfer_blocked(", "fn report_transfer_error(");
    assert!(blocked.contains("matches!(*state, PreviousProfile::Blocked)"));
}

#[test]
fn informational_commands_exit_before_either_desktop_launches_a_host() {
    let shared = "use polaris_application_ui::desktop_cli::{desktop_cli_query, DesktopCliQuery};";
    assert!(STARTUP.contains(shared));
    assert!(STARTUP.contains("match desktop_cli_query(args)"));
    assert!(SLINT_RUNNER.contains(shared));
    assert!(!SLINT_STAGE.contains("desktop_cli_query"));
    in_order(
        APP,
        &[
            "arg == deb_removal::CHECK_ARG",
            "let arg_hidden = match resolve_startup",
            "StartupAction::Version",
            "startup::desktop_cli_version_line()",
            "StartupAction::HeadlessExit",
            "tauri::generate_context!()",
        ],
    );
    in_order(
        SLINT_RUNNER,
        &[
            "match desktop_cli_query(&mode)",
            "Some(DesktopCliQuery::Version)",
            "installed package not checked",
            "return Ok(());",
            "Some(DesktopCliQuery::Help)",
            "return Ok(());",
            "tokio::runtime::Builder::new_multi_thread()",
            "SlintDesktopHost::isolated()",
            "run_linux_admitted(&executor)",
        ],
    );
}

#[test]
fn linux_installed_ingress_keeps_the_compatibility_route_out_of_private_staging() {
    let product = between(
        LINUX_INSTANCE,
        "pub async fn admit_installed(",
        "fn resolve_installed(",
    );
    in_order(
        product,
        &["admit(", "Launch::current_process", "None", ".await"],
    );
    let wire = between(
        LINUX_INSTANCE,
        "pub async fn admit(",
        "pub enum InstalledAdmission",
    );
    in_order(
        wire,
        &[
            ".replace_existing_names(false)",
            ".allow_name_replacements(false)",
            "Ok(connection) => Ok(Admission::Primary(Lease",
            "Err(zbus::Error::NameTaken)",
            "builder.build().await.map_err(AdmissionError::Forward)?;",
            "let launch = secondary_payload();",
            ".call_method(",
            ".map_err(AdmissionError::Forward)?;",
            "Ok(Admission::Forwarded)",
            "Err(error) => Err(AdmissionError::Listen(error))",
        ],
    );
    in_order(
        LINUX_PLUGIN,
        &[
            "impl Drop for InstanceLock",
            "block_on(lease.release());",
            "match block_on(polaris_linux_instance::admit_installed(",
            "suffix.as_deref(),",
            "block_in_place(|| callback(&app_handle, argv, cwd));",
            "Ok(InstalledAdmission::Primary(lease))",
            "manage_instance_lock(app, InstanceLock(Some(lease)));",
            "Ok(InstalledAdmission::Forwarded)",
            "app.cleanup_before_exit();",
            "std::process::exit(0);",
            "Err(InstalledAdmissionError::Address(error))",
            "Err(error @ InstalledAdmissionError::Forward(_))",
            "Ok(InstalledAdmission::WithoutListener(error))",
            "D-Bus session bus unavailable, launching normally",
        ],
    );
    let stage = between(SLINT_RUNNER, "fn run_linux_admitted(", "fn run_dashboard(");
    assert!(stage.contains("Launch::recall_only,"));
    assert!(!stage.contains("admit_installed") && !stage.contains("WithoutListener"));
}

#[test]
fn linux_private_recall_and_quit_wake_the_same_parked_window_dispatcher() {
    in_order(
        SLINT_WINDOW_ADAPTER,
        &[
            "let accepted = polaris_linux_instance::offer_recall(&sender);",
            "if accepted.is_ok()",
            "wake.request();",
            "accepted",
        ],
    );
    in_order(
        SLINT_RUNNER,
        &[
            "let signal = quit_wake.map",
            "tokio::signal::ctrl_c().await.is_ok()",
            "quit.store(true, Ordering::Release);",
            "wake.request();",
        ],
    );
    in_order(
        SLINT_WINDOW,
        &[
            "slint::invoke_from_event_loop(move || queued.dispatch_pending())",
            "ui.invoke_launcher_wake()",
            "let action = close_action();",
            "return action;",
            "if can_park",
            "timer.stop();",
            "if quit.load(Ordering::Acquire)",
            "ingress.close_terminal();",
            "slint::quit_event_loop();",
            "ingress.take_recall()",
            "if ui.window().is_visible() || pending_attachment.is_waiting()",
            "timer.restart();",
            "ui.on_launcher_wake",
            "timer.start(TimerMode::Repeated, WINDOW_TICK",
            "binding.activate();",
        ],
    );
    let window_drop = between(
        SLINT_WINDOW,
        "impl<L: WindowStatusAttachment> Drop for WindowPlacement<L>",
        "#[cfg(test)]",
    );
    assert!(!window_drop.contains("close_terminal") && !window_drop.contains("inbox"));
    in_order(window_drop, &["self.wake_binding.take();", "self.timer.stop();", "ui.on_launcher_wake(|| {});", "ui.hide()"]);
    in_order(
        SLINT_WINDOW,
        &[
            "if self.inbox.borrow_mut().take().is_some() {",
            "self.wake.close();",
            "impl Drop for WindowIngress",
            "self.0.close_terminal();",
            "let wake_binding = ingress.map(|port| port.0.wake.claim(ui)).transpose()?;",
            "let tick_ingress = ingress.map(|port| Rc::downgrade(&port.0));",
        ],
    );
    in_order(
        SLINT_RUNNER,
        &[
            "WindowIngress::new(inbox, wake)",
            "ingress.as_ref(),",
            "slint::run_event_loop_until_quit()",
            "drop(ingress);",
            "drop(placement);",
            "drop(host);",
        ],
    );
    assert_eq!(SLINT_WINDOW.matches("timer.start(").count(), 1);
}

#[test]
fn linux_session_reads_the_registered_product_commit_without_host_relookup() {
    let sessions = include_str!("../src/linux_session_end.rs");
    in_order(
        APP,
        &[
            "desktop_product.publish_to(",
            "app.manage(exit_cleanup)",
            "linux_session_end::install(app.handle());",
            "deb_removal::listen(app.handle());",
        ],
    );
    let read = between(sessions, "fn is_committed(", "async fn request_quit(");
    assert!(read.contains("LinuxExitCommitRead::is_committed"));
    assert!(!read.contains("AppHandle") && !read.contains("try_state"));
    assert_eq!(
        sessions.matches("try_state::<ExitCleanupState>()").count(),
        1
    );
    in_order(
        sessions,
        &[
            "fn install(",
            ".try_state::<ExitCleanupState>()",
            ".map(|state| state.linux_commit_read())",
            "run_linux_session_exit(&identifier, &exit)",
        ],
    );
    assert!(sessions.contains("request_quit(&self.app).await"));
}

#[test]
fn linux_admitted_runner_only_creates_a_dashboard_owner_inside_the_primary_arm() {
    let admission = between(SLINT_RUNNER, "fn run_linux_admitted(", "fn run_dashboard(");
    in_order(
        admission,
        &[
            "if address != private",
            "admit(",
            "Admission::Primary(lease)",
            "let result = (|| {",
            "let host = SlintDesktopHost::isolated()?;",
            "run_dashboard(executor, host, Some((rx, wake)))",
            "})();",
            "executor.block_on(lease.release());",
            "Admission::Forwarded => Ok(())",
        ],
    );
    assert_eq!(admission.matches("SlintDesktopHost::isolated()").count(), 1);
    assert!(!admission.contains("start_admitted_desktop_product"));

    let renderer = SLINT_RUNNER.split_once("fn run_dashboard(").unwrap().1;
    assert!(renderer.contains("host: SlintDesktopHost"));
    assert!(!renderer.contains("SlintDesktopHost::isolated()"));
    assert!(!renderer.contains("verify_cold_wiring"));

    let headless = between(
        SLINT_RUNNER,
        "[mode] if mode == \"--headless-check\"",
        "fn run_linux_admitted(",
    );
    assert!(headless.contains("verify_cold_wiring"));
    assert!(!headless.contains("run_dashboard("));
}

#[test]
fn sync_wm_copydata_callback_queues_the_window_action_before_returning() {
    let callback = between(
        APP,
        ".plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {",
        "}));",
    );
    assert_eq!(callback.trim(), "show_main_window(app);");

    let dispatch = between(
        APP,
        "fn show_main_window(app: &tauri::AppHandle)",
        "fn show_main_window_on_main_thread",
    );
    in_order(
        dispatch,
        &[
            "tauri::async_runtime::spawn(async move",
            ".run_on_main_thread(move ||",
            "show_main_window_on_main_thread(&h);",
        ],
    );
    assert_eq!(
        dispatch.matches("show_main_window_on_main_thread(").count(),
        1
    );
}

#[test]
fn installed_recall_replays_only_after_pinned_setup_publishes_the_owner() {
    let launcher = APP.split_once("pub fn run() {").unwrap().1;
    in_order(
        launcher,
        &[
            "builder.manage(desktop_recall_startup::StartupRecall::default())",
            ".plugin(tauri_plugin_single_instance::init(",
            ".setup(move |app|",
            "desktop_product.publish_to(",
            "app.run(move |app_handle, event| match event",
        ],
    );

    let tauri_ready = between(
        TAURI_APP.split_once("fn make_run_event_loop_callback").unwrap().1,
        "RuntimeRunEvent::Ready =>",
        "RuntimeRunEvent::Exit =>",
    );
    in_order(
        tauri_ready,
        &[
            "if let Err(e) = setup(&mut self)",
            "panic!",
            "on_event_loop_event(self.handle(), RuntimeRunEvent::Ready",
            "callback(self.handle(), event);",
        ],
    );

    let ready = between(
        launcher,
        "tauri::RunEvent::Ready =>",
        "// 迁移未完成时",
    );
    in_order(
        ready,
        &[
            "let installed_owner = !transfer_blocked(app_handle)",
            "&& app_handle.try_state::<AppRuntime>().is_some()",
            "&& app_handle.try_state::<WindowHealth>().is_some()",
            "&& app_handle.try_state::<exit_lifecycle::ExitCleanupState>().is_some()",
            ".state::<desktop_recall_startup::StartupRecall>()",
            ".finish(installed_owner)",
            "show_main_window(app_handle);",
        ],
    );
    assert_eq!(ready.matches("show_main_window(app_handle)").count(), 1);
    assert!(!ready.contains("create_main_window") && !ready.contains("present_main_window"));

    let delivery = between(APP, "fn show_main_window_on_main_thread(", "/// 按代理连接态");
    in_order(
        delivery,
        &[
            "if transfer_blocked(app)",
            "|| !app.state::<desktop_recall_startup::StartupRecall>().request()",
            "return;",
            "app.get_webview_window(\"main\")",
            "create_main_window(app, false)",
        ],
    );
}

#[test]
fn installed_recall_racing_readiness_has_one_delivery_or_none_if_blocked() {
    use desktop_recall::StartupRecall;
    use std::sync::Barrier;

    for installed_owner in [true, false] {
        for _ in 0..32 {
            let recall = StartupRecall::default();
            let starting_line = Barrier::new(2);
            let (delivered, replayed) = std::thread::scope(|scope| {
                let request = scope.spawn(|| {
                    starting_line.wait();
                    recall.request()
                });
                starting_line.wait();
                let replayed = recall.finish(installed_owner);
                (request.join().unwrap(), replayed)
            });
            assert_eq!(
                u8::from(delivered) + u8::from(replayed),
                u8::from(installed_owner)
            );
            assert_eq!(recall.request(), installed_owner);
        }
    }
}

#[test]
fn named_mutex_is_not_a_positive_delivery_receipt() {
    let receive = between(WIN, "WM_COPYDATA =>", "WM_NCDESTROY =>");
    in_order(
        receive,
        &[
            "if userdata.is_null() || lparam == 0",
            "return 0;",
            "(*userdata).run_callback(args, cwd)",
            "1",
        ],
    );
    let send = between(
        WIN,
        "if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS",
        "let userdata = Box::new(UserData",
    );
    in_order(
        send,
        &[
            "let sent = SendMessageTimeoutW(",
            "&mut acknowledged",
            "if sent == 0",
            "return Err(",
            "if acknowledged != 1",
            "return Err(",
            "has no ready listener",
            "std::process::exit(0)",
        ],
    );
}

#[test]
fn failed_primary_publication_never_leases_the_app() {
    let initialize = between(WIN, "let hmutex =", "unsafe extern \"system\" fn");
    in_order(
        initialize,
        &[
            "if hmutex.is_null()",
            "return Err(",
            "let hwnd = create_event_target_window",
            "if hwnd.is_null()",
            "ReleaseMutex(hmutex)",
            "CloseHandle(hmutex)",
            "return Err(error.into())",
            "manage_instance_lock(",
        ],
    );
    let drop_lease = between(WIN, "impl Drop for InstanceLock", "struct UserData");
    in_order(
        drop_lease,
        &["DestroyWindow(", "ReleaseMutex(", "CloseHandle("],
    );
}
