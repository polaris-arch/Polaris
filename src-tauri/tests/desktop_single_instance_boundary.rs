//! Hardware-independent checks around the real launch and callback sources.
//! The Windows two-process IPC cases live in the vendored plugin's instance_lock suite;
//! this file doesn't stand in for their native execution.

const APP: &str = include_str!("../src/lib.rs");
const WIN: &str =
    include_str!("../../vendor/tauri-plugin-single-instance/src/platform_impl/windows.rs");
const WIN_GATE: &str = include_str!("../src/windows_single_instance.rs");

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
fn plugin_is_registered_before_app_runtime_and_releases_startup_gate_after_validation() {
    in_order(
        APP,
        &[
            "windows_single_instance::StartupGate::acquire(&single_instance_identifier)",
            ".plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd|",
            "let app_runtime = AppRuntime::new(config_dir)?;",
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
