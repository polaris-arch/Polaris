//! Hardware-independent checks around the real launch and callback sources.
//! The desktop platform modules have separate two-process IPC fixtures.

const APP: &str = include_str!("../src/lib.rs");
const STARTUP: &str = include_str!("../src/startup.rs");
const PROFILE: &str = include_str!("../src/desktop_profile_transfer.rs");
const DESKTOP_BOOT: &str = include_str!("../src/desktop_runtime_init.rs");
const APP_RUNTIME: &str = include_str!("../src/runtime.rs");
const SLINT_WINDOW: &str = include_str!("../../ui/slint/desktop-surface/src/window.rs");
const LINUX_INSTANCE: &str = include_str!("../../crates/polaris-linux-instance/src/lib.rs");
const LINUX_HOST: &str = include_str!("../src/desktop_instance/linux.rs");
const INSTALLED: &str = include_str!("../src/slint_host/desktop.rs");
const HOST: &str = include_str!("../src/slint_host.rs");
const SESSION: &str = include_str!("../src/desktop_instance/session.rs");
const WINDOWS_HOST: &str = include_str!("../src/desktop_instance/windows.rs");

#[path = "../src/desktop_instance/recall_inbox.rs"]
mod recall_inbox;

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
    let primary = between(INSTALLED, "fn primary(", "fn mount(");
    in_order(
        primary,
        &[
            ".start_product(workspace, executor.handle())?",
            ".into_parts()",
            "let product = Product {",
            "runtime: Arc::new(runtime)",
            "cleanup: Arc::new(cleanup)",
            "recover_system_proxy_on_startup()",
            "mount(&product, inbox, silent)",
        ],
    );
    let mount = between(INSTALLED, "fn mount(", "fn install_extras(");
    in_order(
        mount,
        &[
            "super::initialize(&product.runtime, &product.executor)?",
            "SlintDesktopHost::installed",
        ],
    );
    let initialize = between(HOST, "pub(crate) fn initialize(", "use crate::i18n::Lang;");
    in_order(
        initialize,
        &[
            ".with_shell_preferences(|_| ())",
            "spawn_warp_drain(owner.http.clone(), executor)",
            "executor.spawn(async move {",
            "check_builtin_rule_streams_on_open(&config)",
            "check_builtin_rules_on_open(&config, &core)",
        ],
    );
    assert_eq!(initialize.matches("spawn_warp_drain").count(), 1);
}

#[test]
fn native_instance_is_admitted_before_product_owner_and_windows_listener_is_ready() {
    let entry = between(INSTALLED, "pub(crate) fn run(", "fn primary(");
    in_order(
        entry,
        &[
            "DesktopAdmission::Primary(instance)",
            "desktop_instance::admit(&executor, move || caller.offer())?",
            "else {",
            "return Ok(())",
            "primary(&executor, recall, inbox, arg_hidden, restart.clone())",
            "instance.release(&executor)",
            "result?",
            "drop(executor)",
            "launch.start()?",
        ],
    );
    let admit = between(WINDOWS_HOST, "pub(super) fn admit(", "fn forward(");
    in_order(
        admit,
        &[
            "StartupGate::acquire(identifier)?",
            "CreateMutexW(",
            "ERROR_ALREADY_EXISTS",
            "return forward(",
            "thread::Builder::new()",
            "match published.recv()",
            "Ok(Ok(listener_thread)) => Ok(Some(Lease",
        ],
    );
    let listener = between(
        WINDOWS_HOST,
        "fn listen(",
        r#"unsafe extern "system" fn window_proc("#,
    );
    in_order(
        listener,
        &[
            "CreateWindowExW(",
            "ready.send(Ok(GetCurrentThreadId()))",
            "GetMessageW(",
        ],
    );
}

#[test]
fn desktop_product_uses_the_admitted_root_before_starting_the_runtime() {
    let primary = between(INSTALLED, "fn primary(", "fn mount(");
    in_order(
        primary,
        &[
            "desktop_profile_transfer::prepare_installed()",
            "desktop_runtime_init::claim()?",
            "super::prepare_profile(workspace.root())?",
            ".start_product(workspace, executor.handle())?",
            ".into_parts()",
        ],
    );
    in_order(
        DESKTOP_BOOT,
        &[
            "fn start_product(",
            "workspace: crate::desktop_profile_transfer::InstalledDesktopWorkspace",
            "self.prepare_product(",
            "AppRuntime::start_admitted_desktop_product(workspace, executor)",
            "ExitCleanupState::default,",
            "let runtime = build_runtime()?;",
            "let exit = build_exit();",
        ],
    );
    let native_handoff = between(DESKTOP_BOOT, "fn into_parts(", "\n    }");
    assert!(native_handoff.contains("self.permit.publish((self.runtime, self.exit))"));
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
            "let runtime = Self::new(root)?;",
            "runtime.proxy.bind_task_executor(executor)?;",
            "Ok(runtime)",
        ],
    );
    let prepare = between(
        PROFILE,
        "pub(crate) fn prepare_on_start(",
        "fn transfer_from(",
    );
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
        "deb_removal::listen(",
    ] {
        assert!(!startup.contains(not_allowed));
    }
    let product = APP.split_once("pub fn run() {").unwrap().1;
    in_order(
        product,
        &[
            "arg == deb_removal::CHECK_ARG",
            "slint_host::desktop::run(arg_hidden)",
        ],
    );
    in_order(
        INSTALLED,
        &[
            "desktop_instance::admit(",
            "desktop_profile_transfer::prepare_installed()",
            ".start_product(workspace, executor.handle())?",
            ".into_parts()",
            "desktop_instance::install_session(product)?",
        ],
    );
    assert!(SESSION.contains("crate::deb_removal::installed_exit_listener("));
}

#[test]
fn profile_failure_precedes_listeners_and_debian_exit_uses_the_product_commit() {
    let primary = between(INSTALLED, "fn primary(", "fn mount(");
    in_order(
        primary,
        &[
            "desktop_profile_transfer::prepare_installed()",
            ".start_product(workspace, executor.handle())?",
            ".into_parts()",
            "mount(&product, inbox, silent)",
        ],
    );
    let removal = between(
        SESSION,
        "crate::deb_removal::installed_exit_listener(",
        "Ok(NativeSession",
    );
    assert!(removal.contains("owner.exit(ExitKind::Final).await"));
    assert!(!removal.contains("Ok(())"));
    let exit = between(
        INSTALLED,
        "pub(crate) async fn exit(",
        "pub(crate) async fn prepare_exit(",
    );
    in_order(
        exit,
        &[
            "if self.cleanup.wait_for_commit().await",
            "self.prepare_exit()",
            "self.commit_prepared_exit(ready, kind)",
        ],
    );
    let prepare = between(
        INSTALLED,
        "pub(crate) async fn prepare_exit(",
        "pub(crate) fn commit_prepared_exit(",
    );
    assert!(prepare.contains("prepare_desktop_runtime_exit(&self.runtime, &self.cleanup).await"));
    let commit = between(
        INSTALLED,
        "pub(crate) fn commit_prepared_exit(",
        "fn request_close(",
    );
    in_order(
        commit,
        &[
            "commit_desktop_runtime_exit(",
            "&self.runtime",
            "ready",
            "kind",
            "|| self.recall.stop()",
        ],
    );
}

#[test]
fn informational_commands_exit_before_the_desktop_launches_a_host() {
    let shared = "use polaris_application_ui::desktop_cli::{desktop_cli_query, DesktopCliQuery};";
    assert!(STARTUP.contains(shared));
    assert!(STARTUP.contains("match desktop_cli_query(args)"));
    in_order(
        APP,
        &[
            "arg == deb_removal::CHECK_ARG",
            "let arg_hidden = match resolve_startup",
            "StartupAction::Version",
            "startup::desktop_cli_version_line()",
            "StartupAction::HeadlessExit",
            "slint_host::desktop::run(arg_hidden)",
        ],
    );
}

#[test]
fn linux_installed_ingress_forwards_only_after_confirming_the_existing_owner() {
    let product = between(LINUX_HOST, "pub(super) fn admit(", "impl Lease {");
    in_order(
        product,
        &[
            "executor.block_on(admit_bus(identifier, recall))?",
            "Admission::Primary(lease) => Some(Lease(lease))",
            "Admission::Forwarded => None",
        ],
    );
    let wire = between(LINUX_INSTANCE, "pub async fn admit(", "#[cfg(test)]");
    in_order(
        wire,
        &[
            ".replace_existing_names(false)",
            ".allow_name_replacements(false)",
            "Ok(connection) => Ok(Admission::Primary(Lease",
            "Err(zbus::Error::NameTaken)",
            ".map_err(AdmissionError::Forward)?;",
            "std::env::args_os()",
            ".call_method(",
            ".map_err(AdmissionError::Forward)?;",
            "Ok(Admission::Forwarded)",
            "Err(error) => Err(AdmissionError::Listen(error))",
        ],
    );
    assert!(LINUX_HOST.contains("executor.block_on(self.0.release())"));
}

#[test]
fn window_placement_releases_its_attachment_without_closing_recall_ingress() {
    in_order(
        SLINT_WINDOW,
        &[
            "slint::invoke_from_event_loop(move || queued.dispatch_pending())",
            "ui.invoke_launcher_wake()",
            "let action = close_action();",
            "return action;",
            "timer.stop();",
            "if wake.0.gate.is_closed()",
            "inbox.try_recv().is_ok()",
            "if ui.window().is_visible() || pending_attachment.is_waiting()",
            "timer.restart();",
            "ui.on_launcher_wake",
            "timer.start(TimerMode::Repeated, WINDOW_TICK",
            "wake_binding.activate();",
        ],
    );
    let window_drop = between(
        SLINT_WINDOW,
        "impl<L: WindowStatusAttachment> Drop for WindowPlacement<L>",
        "#[cfg(test)]",
    );
    assert!(!window_drop.contains("wake.close()") && !window_drop.contains("inbox"));
    in_order(
        window_drop,
        &[
            "self.wake_binding.take();",
            "self.timer.stop();",
            "ui.on_launcher_wake(|| {});",
            "ui.hide()",
        ],
    );
    in_order(
        SLINT_WINDOW,
        &[
            "impl Drop for WindowIngress",
            "self.wake.close();",
            "let wake_binding = wake.claim(ui)?;",
            "Rc::downgrade(&ingress.inbox)",
        ],
    );
    let stop = between(INSTALLED, "fn stop(&self)", "\n    }");
    in_order(stop, &["self.inbox.stop();", "self.wake.close();"]);
    assert!(!SLINT_WINDOW.contains("quit_event_loop("));
    assert_eq!(SLINT_WINDOW.matches("timer.start(").count(), 1);
}

#[test]
fn linux_session_reads_the_registered_product_commit_without_host_relookup() {
    let mount = between(INSTALLED, "fn mount(", "fn install_extras(");
    assert!(mount.contains("desktop_instance::install_session(product)?"));
    let read = between(SESSION, "fn is_committed(", "async fn request_quit(");
    assert!(read.contains("self.cleanup.is_finished()"));
    assert!(!read.contains("try_state"));
    let quit = between(
        SESSION,
        "async fn request_quit(",
        "fn finish_committed_exit(",
    );
    assert!(quit.contains("self.exit(ExitKind::Quit).await"));
    let installed = between(
        SESSION,
        "pub(crate) fn install_session(product:",
        r#"#[cfg(target_os = "windows")]"#,
    );
    in_order(
        installed,
        &[
            "let owner = product.clone()",
            "run_linux_session_exit(super::PRODUCT_ID, &owner)",
            "crate::deb_removal::installed_exit_listener(",
        ],
    );
}

#[test]
fn sync_wm_copydata_callback_queues_the_window_action_before_returning() {
    let callback = between(
        WINDOWS_HOST,
        "WM_COPYDATA => {",
        "_ => unsafe { DefWindowProcW",
    );
    in_order(
        callback,
        &[
            "LEGACY_COPYDATA | NUL_COPYDATA",
            "recall.is_some_and(|recall| recall())",
        ],
    );
    let callback_owner = between(INSTALLED, "pub(crate) fn run(", "fn primary(");
    assert!(callback_owner.contains("move || caller.offer()"));
    let offer = between(INSTALLED, "fn offer_page(&self", "fn stop(&self)");
    in_order(
        offer,
        &[
            "if !self.inbox.offer()",
            "return false",
            "self.posted.swap(true",
            "slint::invoke_from_event_loop(move || {",
            "posted.store(false",
            "on_main_windows(|windows| windows.reveal(page))",
        ],
    );
    assert!(!offer.contains("Dashboard::new") && !offer.contains(".show("));
}

#[test]
fn installed_recall_replays_only_after_pinned_setup_publishes_the_owner() {
    let primary = between(INSTALLED, "fn primary(", "fn mount(");
    in_order(
        primary,
        &[
            "desktop_profile_transfer::prepare_installed()",
            ".start_product(workspace, executor.handle())?",
            ".into_parts()",
            "let product = Product {",
            "mount(&product, inbox, silent)",
        ],
    );
    let mount = between(INSTALLED, "fn mount(product:", "fn install_extras(");
    in_order(
        mount,
        &[
            "super::initialize(&product.runtime, &product.executor)?",
            "let show = !silent || !extras.tray_available()",
            "let early_recall = inbox.try_recv().is_ok()",
            "WindowIngress::new(inbox, product.recall.wake.clone())",
            "Rc::downgrade(&windows)",
            "if show {",
            "windows.mount(true)?",
            "if early_recall {",
            "windows.reveal(None)",
            "product.recall.wake.request()",
            "slint::run_event_loop_until_quit()",
        ],
    );
    let attach = between(INSTALLED, "fn mount(self:", "fn reveal(");
    in_order(
        attach,
        &[
            "Dashboard::new()",
            "WindowPlacement::bind(",
            "&self.ingress",
            "self.mounted.replace(",
        ],
    );
    let reveal = between(INSTALLED, "fn reveal(", "fn on_idle_tick(");
    in_order(
        reveal,
        &[
            "self.product.cleanup.is_committed()",
            "self.mount(false)",
            "self.product.recall.wake.request()",
        ],
    );
}

#[test]
fn installed_recall_coalesces_racing_requests_before_placement_consumes_them() {
    use recall_inbox::RecallInbox;
    use std::sync::Barrier;

    for _ in 0..32 {
        let (inbox, receiver) = RecallInbox::new();
        let starting_line = Barrier::new(2);
        let (first, second) = std::thread::scope(|scope| {
            let request = scope.spawn(|| {
                starting_line.wait();
                inbox.offer()
            });
            starting_line.wait();
            let second = inbox.offer();
            (request.join().unwrap(), second)
        });
        assert!(
            first && second,
            "the pending recall is acknowledged by both callers"
        );
        assert!(
            receiver.try_recv().is_ok(),
            "one wake survives until the placement exists"
        );
        assert!(receiver.try_recv().is_err(), "no duplicate display request");
    }
}

#[test]
fn installed_recall_accepts_new_demand_after_recall_delivery() {
    let (inbox, receiver) = recall_inbox::RecallInbox::new();
    assert!(inbox.offer());
    assert!(receiver.try_recv().is_ok());
    assert!(inbox.offer());
    assert!(receiver.try_recv().is_ok());
    assert!(receiver.try_recv().is_err());
}

#[test]
fn blocked_or_disconnected_installed_owner_never_acknowledges_a_later_recall() {
    let (inbox, receiver) = recall_inbox::RecallInbox::new();
    inbox.stop();
    assert!(!inbox.offer());
    assert!(receiver.try_recv().is_err());
    let (inbox, receiver) = recall_inbox::RecallInbox::new();
    drop(receiver);
    assert!(!inbox.offer());
}

#[test]
fn installed_recall_can_admit_one_wake_before_the_native_loop_runs() {
    let (inbox, receiver) = recall_inbox::RecallInbox::new();
    assert!(
        receiver.try_recv().is_err(),
        "admission alone must not manufacture a wake"
    );
    assert!(inbox.offer());
    assert!(receiver.try_recv().is_ok());
    assert!(receiver.try_recv().is_err());
}

#[test]
fn named_mutex_is_not_a_positive_delivery_receipt() {
    let receive = between(
        WINDOWS_HOST,
        "WM_COPYDATA =>",
        "_ => unsafe { DefWindowProcW",
    );
    in_order(
        receive,
        &[
            "GetWindowLongPtrW(window, GWLP_USERDATA)",
            "(lparam as *const COPYDATASTRUCT).as_ref()",
            "isize::from(",
            "copy.is_some_and(|copy| matches!(copy.dwData, LEGACY_COPYDATA | NUL_COPYDATA))",
            "recall.is_some_and(|recall| recall())",
        ],
    );
    let admit = between(WINDOWS_HOST, "pub(super) fn admit(", "fn forward(");
    in_order(
        admit,
        &[
            "ERROR_ALREADY_EXISTS",
            "CloseHandle(mutex)",
            "forward(&class_name, &window_name).map(|()| None)",
        ],
    );
    assert!(WINDOWS_HOST.contains("const LEGACY_COPYDATA: usize = 1542;"));
    assert!(WINDOWS_HOST.contains("const NUL_COPYDATA: usize = 1543;"));
    let send = between(WINDOWS_HOST, "fn forward(", "fn listen(");
    in_order(
        send,
        &[
            "FindWindowW(",
            "GetWindowThreadProcessId(",
            "has no ready listener",
            "SendMessageTimeoutW(",
            "&mut accepted",
            "if sent == 0",
            "return Err(",
            "if accepted != 1",
            "return Err(",
            "Ok(())",
        ],
    );
}

#[test]
fn failed_primary_publication_never_leases_the_app() {
    let initialize = between(WINDOWS_HOST, "pub(super) fn admit(", "fn forward(");
    in_order(
        initialize,
        &[
            "if mutex.is_null()",
            "return Err(",
            "let mutex = MutexLease(mutex)",
            "thread::Builder::new()",
            "match published.recv()",
            "Ok(Ok(listener_thread)) => Ok(Some(Lease",
            "listener.join()",
            "Err(outcome",
        ],
    );
    let listen = between(
        WINDOWS_HOST,
        "fn listen(",
        r#"unsafe extern "system" fn window_proc("#,
    );
    in_order(
        listen,
        &[
            "RegisterClassW(",
            "CreateWindowExW(",
            "if window.is_null()",
            "Err(io::Error::last_os_error())",
            "SetWindowLongPtrW(",
            "if previous == 0 && GetLastError() != 0",
            "FindWindowW(class_name.as_ptr(), window_name.as_ptr()) != window",
            "ready.send(Ok(GetCurrentThreadId()))",
            "DestroyWindow(window)",
            "UnregisterClassW(",
        ],
    );
    let drop_mutex = between(
        WINDOWS_HOST,
        "impl Drop for MutexLease",
        "pub(super) fn admit(",
    );
    in_order(drop_mutex, &["ReleaseMutex(", "CloseHandle("]);
    let drop_lease = WINDOWS_HOST.split_once("impl Drop for Lease").unwrap().1;
    in_order(
        drop_lease,
        &[
            "self.listener.take()",
            "PostThreadMessageW(self.listener_thread, WM_QUIT",
            "listener.join()",
        ],
    );
}
