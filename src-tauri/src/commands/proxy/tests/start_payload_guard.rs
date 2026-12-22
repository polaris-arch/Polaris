use crate::commands::guard_scan::{impl_method_body, top_level_fn_body};
use crate::test_support::crate_code;

/// **起核配置必须由后端读盘**（接线守卫，锚点失配自带 panic）。
///
/// 缺陷原形：签名收 `config: Value`，渲染端传 `app-store.config` —— 一份只靠
/// `event:configChanged` → `loadConfig(true)` 异步刷新的内存副本。而 `start_inner` 从不读盘，
/// 逐字用调用方给的那份 ⇒ 「写盘 → 立刻点启动」用的是**写之前**的配置（连带
/// `attest_selected_exit` 从盘读 `selectedServerId` 而生成用陈旧值 → 可撞 `EXIT_MISMATCH`）。
///
/// 本守卫钉两件事：① 命令体内真的向 `state.config()` 取值 —— **只断言取值来源，不锁具体方法**
/// （`current()` 与 `load_full()` 都是合法的「读盘」，锁死其中一个会让另一种写法误红）；
/// ② 签名里**不得**再出现 `config: Value`。
///
/// ②「重新加回参数」这个变异形态其实**编译器已经先拦下了**（内部调用点不再传第三个实参 ⇒
/// E0061）—— 实跑确认过。故 ② 真正独立覆盖的是「加回参数**并且**把各调用点重新接上」那种
/// 能编译的退化；留着它是因为那种退化恰恰会静默恢复本缺陷。
///
/// 射程边界：**只管命令层**。[`ProxyRuntime::start`] 的 `Value` 参数是刻意保留的 ——
/// `commands/updater::swap_core_with_restart` 要在停核**之前**钉住配置（「停完再读若失败
/// 就没法把用户的代理恢复回去」），起核失败腿的单测也要注入压根无法落盘的配置
/// （`bad_config()` 是非对象 JSON）。把读盘下沉进 `start_inner` 会同时砸掉这两者。
///
/// 端到端那一半（真点一次启动、核真拿到新配置）需要真核，列为真机确认项，不在此假装覆盖。
///
/// D14：原覆盖 `proxy_start`/`proxy_restart` 两个签名；`proxy_restart`（死 IPC command，D12 已删
/// 前端调用点）已退役，现只钉 `proxy_start`。
#[test]
fn start_reads_the_config_from_disk_not_from_the_caller() {
    let src = crate_code("commands/proxy.rs");
    for (signature, delegation) in [
        (
            "pub async fn proxy_start(",
            "proxy_start_with_admission(app, state, None, ios_legacy_recovery).await",
        ),
        (
            "pub(crate) async fn proxy_start_automatic(",
            "proxy_start_with_admission(app, state, Some(admission), false).await",
        ),
    ] {
        let entry = top_level_fn_body(&src, signature);
        assert!(
            entry.contains(delegation),
            "{signature} must use the shared admission path"
        );
        assert!(
            !entry.contains("config: Value"),
            "{signature} must not accept renderer config"
        );
    }
    let adapter = top_level_fn_body(&src, "async fn proxy_start_with_admission(");
    assert!(adapter.contains("start_runtime_proxy(&state, intent, || unsaved_start_message(&app))"));
    assert!(
        adapter.find("background_time().await").unwrap()
            < adapter.find("start_runtime_proxy(").unwrap()
    );
    let ipc = top_level_fn_body(&src, "pub async fn proxy_start(");
    assert!(
        ipc.find("ios_legacy_recovery && !cfg!(target_os = \"ios\")")
            .unwrap()
            < ipc.find("proxy_start_with_admission(").unwrap()
    );
    assert!(
        ipc.find("proxy_start_with_admission(").unwrap()
            < ipc.find("Some(code::HELPER_CORE_ABSENT)").unwrap()
    );
    let native = top_level_fn_body(&crate_code("app_tray.rs"), "pub(crate) fn run_menu_action(");
    assert!(native.contains("commands::proxy::proxy_start(app.clone(), state, None).await"));
    let body = top_level_fn_body(&src, "pub(crate) async fn start_runtime_proxy(");
    let draft = body.find("if should_block_unsaved_start(").unwrap();
    let maintenance = body
        .find("run_startup_maintenance_once(state.config())")
        .unwrap();
    let read = body.find("state.config().current()").unwrap();
    assert!(draft < maintenance && maintenance < read);
    assert!(!body.contains("AppHandle") && !body.contains(".emit("));
    assert!(
        body.contains("state.config().current()"),
        "shared start must load backend config"
    );
    let load = body.find("state.config().current()").unwrap();
    for start in [
        "proxy.start_automatic(config, admission).await",
        "proxy.start_ios_legacy_recovery(config).await",
        "proxy.start(config).await",
    ] {
        assert!(
            load < body
                .find(start)
                .expect("both admission variants must start the loaded config")
        );
    }
    assert!(
        !body.contains("config: Value"),
        "shared start must not accept renderer config"
    );
}

/// A status read that adopts the running iOS or Android Core must project that Core's exit.
#[test]
fn status_reads_the_exit_after_adopting_the_running_core() {
    let src = crate_code("commands/proxy.rs");
    let body = top_level_fn_body(&src, "pub async fn proxy_get_status(");
    let owner = body
        .find("crate::ui_read::UiReadDispatch::from_owner(state.inner())")
        .unwrap();
    let ios_delegate = body.find(".ios_runtime_snapshot(|generation|").unwrap();
    let ios_activation = body
        .find("state.proxy.activate_observed_ios_reads(&app, generation)")
        .unwrap();
    let android_snapshot = body.find("read.runtime_snapshot().await").unwrap();
    let android_adoption = body.find("state.proxy.adopt_system_core().await").unwrap();
    assert!(
        owner < ios_delegate
            && ios_delegate < ios_activation
            && ios_activation < android_snapshot
            && android_snapshot < android_adoption
    );
    assert_eq!(
        body.matches("state.proxy.adopt_system_core().await")
            .count(),
        1,
        "the iOS adoption belongs to the borrowed iOS status operation"
    );
    let after_android = &body[android_adoption..];
    assert!(
        after_android
            .find("refresh_native_auto_observation().await")
            .unwrap()
            < after_android
                .find("proxy_status_response(state.proxy())")
                .unwrap()
    );

    let shared_code = crate_code("ui_read.rs");
    let ios = impl_method_body(
        &shared_code,
        "    pub(crate) async fn ios_runtime_snapshot(",
    );
    let ios_steps = [
        "retire_replaced_ios_session().await",
        "ios_system_vpn_phase().await",
        "adopt_system_core().await",
        "self.runtime_snapshot().await",
        "*generation == status.main_generation",
        "*generation == self.owner.proxy().core_generation()",
        "ios_measurement_status(status.main_generation)",
        "on_observed_ready(status.main_generation)",
        "status.ios_system_vpn = Some(phase)",
    ]
    .map(|step| {
        ios.find(step)
            .unwrap_or_else(|| panic!("missing iOS status step: {step}"))
    });
    assert!(ios_steps.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(ios.contains("!status.running") && ios.contains("!status.starting"));
    assert_eq!(
        ios.matches("on_observed_ready(status.main_generation)")
            .count(),
        1
    );
    assert!(ios.contains("on_observed_ready: impl FnOnce(u64)"));
    assert!(!ios.contains("AppRuntime::new("));
    assert!(!ios.contains("tauri::") && !ios.contains("activate_observed_ios_reads"));

    let snapshot = impl_method_body(
        &shared_code,
        "    pub(crate) async fn runtime_snapshot(&self)",
    );
    assert!(
        snapshot
            .find("refresh_native_auto_observation().await")
            .unwrap()
            < snapshot.find("proxy_status_response(proxy)").unwrap()
    );
    assert!(snapshot.contains("PROXY_STATUS_WRITER_BUSY"));
}
