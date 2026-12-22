use super::*;

/// 面板语言映射：繁体前缀 → zh-Hant；简体/其它 zh → zh-Hans；fa/ru 命中；缺省/未知 → en。
#[test]
fn dashboard_lang_maps_by_prefix() {
    assert_eq!(map_locale_to_dashboard_lang(Some("zh-CN")), "zh-Hans");
    assert_eq!(map_locale_to_dashboard_lang(Some("zh-Hans")), "zh-Hans");
    assert_eq!(map_locale_to_dashboard_lang(Some("zh-TW")), "zh-Hant");
    assert_eq!(map_locale_to_dashboard_lang(Some("zh-Hant")), "zh-Hant");
    assert_eq!(map_locale_to_dashboard_lang(Some("fa-IR")), "fa");
    assert_eq!(map_locale_to_dashboard_lang(Some("ru")), "ru");
    assert_eq!(map_locale_to_dashboard_lang(Some("en-US")), "en");
    assert_eq!(map_locale_to_dashboard_lang(None), "en");
}

/// preload 脚本：写两个权威键 + 语言键；且**含引号的 secret 经双重序列化后不破坏脚本**（防注入）。
/// 变异门：把 `serde_json::to_string(&…to_string())` 退成裸拼接 → 含 `"` 的 secret 会截断字面量 →
/// 解析出的 JSON 不再含完整 secret → 下面 `payload["secret"]` 断言转红。
#[test]
fn dashboard_preload_script_injects_keys_and_escapes_secret() {
    let evil_secret = r#"a"b\c'd"#; // 引号 + 反斜杠 + 单引号
    let s = build_dashboard_preload_script("127.0.0.1:9090", evil_secret, "zh-Hans");
    assert!(s.contains("sing-box-dashboard.servers"));
    assert!(s.contains("sing-box-dashboard.server'"), "须写旧版迁移键");
    assert!(s.contains("sing-box-dashboard.language"));
    let origin_check = s
        .find("window.location.origin!==\"http://127.0.0.1:9090\"")
        .unwrap();
    assert!(origin_check < s.find("window.localStorage").unwrap());

    // 提取 servers setItem 的 JS 字面量 → 反序列化两层 → 校验 secret/url 完整无损。
    let marker = "ls.setItem('sing-box-dashboard.servers',";
    let start = s.find(marker).unwrap() + marker.len();
    let rest = &s[start..];
    let end = rest.find(");").unwrap();
    let js_literal = &rest[..end]; // 形如 "{\"servers\":[…]}"（含外层引号的 JS 字符串字面量）
    let inner_json: String =
        serde_json::from_str(js_literal).expect("外层字面量应为合法 JSON 字符串");
    let payload: Value = serde_json::from_str(&inner_json).expect("内层应为合法 JSON");
    assert_eq!(payload["activeId"], "polaris");
    assert_eq!(payload["servers"][0]["url"], "127.0.0.1:9090");
    assert_eq!(
        payload["servers"][0]["secret"], evil_secret,
        "含引号/反斜杠的 secret 须原样无损（双重序列化防注入）"
    );
    let epoch = Arc::new(ApiRelayEpoch::default());
    let ownership = DashboardCloseAuthority::new();
    let stamp = ownership.stamp();
    let binding = |epoch, preload: &str| {
        DashboardBinding::new(
            epoch,
            Sha256::digest(preload.as_bytes()).into(),
            "zh-Hans",
            stamp,
        )
    };
    let mut current = binding(epoch.clone(), &s);
    assert!(current.allows_refresh(stamp, true));
    assert!(!current.allows_refresh(stamp, false));
    current.mark_replacement_pending();
    assert!(current.allows_refresh(stamp, false));
    ownership.observe_native_close();
    assert!(!current.allows_refresh(ownership.stamp(), false));
    assert!(!current.allows_refresh(ownership.stamp(), true));
    assert!(current.matches_preload(&binding(epoch.clone(), &s)));
    assert!(!current.matches_preload(&binding(Arc::default(), &s)));
    for next in [
        build_dashboard_preload_script("127.0.0.1:9091", evil_secret, "zh-Hans"),
        build_dashboard_preload_script("127.0.0.1:9090", "replacement", "zh-Hans"),
    ] {
        assert!(!current.matches_preload(&binding(epoch.clone(), &next)));
    }
}

#[test]
fn production_background_refresh_captures_close_before_spawn_and_checks_before_any_window_work() {
    use crate::commands::guard_scan::top_level_fn_body;

    let source = crate::test_support::crate_code("commands/misc/dashboard.rs");
    let queue = top_level_fn_body(&source, "pub(crate) fn refresh_open_singbox_dashboard(");
    let capture = queue.find("let requested_at = DASHBOARD_CLOSE_REVISION.stamp()").unwrap();
    let spawn = queue.find("tauri::async_runtime::spawn(async move").unwrap();
    assert!(capture < spawn && queue[spawn..].contains("requested_at,"));

    let worker = top_level_fn_body(&source, "async fn reconcile_dashboard_window(");
    let retry = worker.find("= loop {").unwrap();
    let gate = worker.find("if !intent.accepts_close_stamp(close_revision)").unwrap();
    let first_window = worker.find("app.get_webview_window(DASHBOARD_WINDOW_LABEL)").unwrap();
    assert!(retry < gate && gate < first_window);
    let rejected = &worker[gate..first_window];
    assert!(rejected.contains("return ApiResponse::ok"));
    assert!(!rejected.contains("*active ="));
    assert!(first_window < worker.find(".verified_dashboard_endpoint()").unwrap());
    let final_gate = worker.find("intent.allows_build_after_close(binding.close_stamp(), DASHBOARD_CLOSE_REVISION.stamp())").unwrap();
    let build = worker.find("match builder.build()").unwrap();
    assert!(final_gate < build);
    assert!(!worker[final_gate..build].contains("*active ="));
}

// ── 日志直播流：`_id` 出境 + UI 不活跃期的单批截断 ──
