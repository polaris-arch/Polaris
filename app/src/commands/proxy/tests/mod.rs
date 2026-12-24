mod probe_tests;
mod rule_pattern_admission_tests;

/// [`parse_probe_diagnostic`] 结构化提取门。样本来源标注在每条测试里：**真机**＝真跑随包
/// `resources/linux/sing-box`（`version` 自报 `1.14.0-beta.7`）对构造出的坏 config 执行
/// `check -c` 拿到的原始 stderr（未做任何清理，含真实 ANSI 色码），**构造**＝Windows 场景本机无法
/// 跑 `.exe`，按已用 Linux 等价场景（含冒号目录名）验证过的分隔符规律手工拼的字符串。
mod probe_diagnostic_tests;

/// Strict App admission and verdict mapping; genuine native lifecycle positives
/// use supervisor's private admitted fixture and the same central custody.
#[cfg(unix)]
mod probe_check_process;

mod system_proxy_live_tests;

mod start_payload_guard;

#[test]
fn stop_and_cancel_share_the_same_existing_owner_and_report_errors() {
    use crate::commands::guard_scan::top_level_fn_body;
    use crate::test_support::crate_code;
    let proxy = crate_code("commands/proxy.rs");
    let core = top_level_fn_body(&proxy, "pub(crate) async fn stop_runtime_proxy(");
    let ios = core
        .find("proxy.retire_replaced_ios_session().await;")
        .unwrap();
    let android = core
        .find("proxy.retire_closed_android_core().await;")
        .unwrap();
    let stop = core.find("match proxy.stop().await {").unwrap();
    assert!(ios < stop && android < stop);
    assert_eq!(core.matches("proxy.stop().await").count(), 1);
    assert!(core.contains("Ok(()) => ok_void()"));
    assert!(core.contains("Err(e) => ApiResponse::err(e)"));
    assert!(!core.contains("AppHandle") && !core.contains(".emit("));
    let host = crate_code("slint_extras/tray.rs");
    let toggle = crate::commands::guard_scan::impl_method_body(&host, "    fn toggle_proxy(");
    assert!(toggle.contains("TrayProxyAction::Stop => (PageIntent::Disconnect"));
    assert!(toggle.contains("TrayProxyAction::Cancel => (PageIntent::CancelConnect"));
    assert!(toggle.contains("actions::dispatch(&runtime, intent)"));
    let native = top_level_fn_body(
        &crate_code("slint_host/actions.rs"),
        "pub(crate) async fn dispatch(",
    );
    assert!(native.contains("PageIntent::Disconnect | PageIntent::CancelConnect =>"));
    assert!(native.contains("proxy::stop_runtime_proxy(owner)"));
}
