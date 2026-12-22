use super::*;
use crate::test_support::{crate_code, crate_root_code};

// ── B：原生面主题折算 ────────────────────────────────────────────────────────

#[test]
fn explicit_theme_wins_over_system() {
    // 显式档不看系统（这正是「设置里选了浅色、启动仍闪深色」的修复点）。
    assert!(!resolve_native_dark(Some("light"), Some(true)));
    assert!(resolve_native_dark(Some("dark"), Some(false)));
    assert!(
        !resolve_native_dark(Some(" light "), Some(true)),
        "容忍空白"
    );
}

#[test]
fn system_theme_follows_os_and_falls_back_to_dark() {
    assert!(resolve_native_dark(Some("system"), Some(true)));
    assert!(!resolve_native_dark(Some("system"), Some(false)));
    assert!(!resolve_native_dark(None, Some(false)), "未设 = 跟随系统");
    // 探不到系统明暗（首次建主窗时一个窗都没有）→ 深色，= 本改动前的既有行为，不制造新跳变。
    assert!(resolve_native_dark(Some("system"), None));
    assert!(resolve_native_dark(None, None));
    assert!(resolve_native_dark(Some("weird-value"), None));
}

#[test]
fn native_theme_override_is_the_single_explicit_theme_parser() {
    assert!(matches!(
        native_theme_override(Some("dark")),
        Some(tauri::Theme::Dark)
    ));
    assert!(matches!(
        native_theme_override(Some(" light ")),
        Some(tauri::Theme::Light)
    ));
    for input in [Some("system"), Some("   "), Some("invalid"), None] {
        assert!(
            native_theme_override(input).is_none(),
            "{input:?} 必须交回系统主题"
        );
    }

    let main = crate::commands::guard_scan::top_level_fn_body(
        &crate_root_code(),
        "fn create_main_window(",
    );
    let config = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/config.rs"),
        "fn apply_process_config_projections(",
    );
    let model = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("tray/model.rs"),
        "pub fn resolve_native_dark(",
    );
    assert!(main.contains("tray::native_theme_override(tray::ui_theme(app).as_deref())"));
    assert!(config.contains("crate::tray::native_theme_override("));
    assert!(model.contains("native_theme_override(ui_theme)"));
    let adapter = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("tray/model.rs"),
        "pub fn native_theme_override(",
    );
    assert!(adapter.contains("SavedWindowTheme::from_saved(ui_theme.map(str::trim))"));
    assert!(!adapter.contains("Some(\"dark\")") && !adapter.contains("Some(\"light\")"));
    assert!(
        !model.contains("Some(\"dark\")") && !model.contains("Some(\"light\")"),
        "resolve_native_dark 不得另写显式主题 match"
    );
}

#[test]
fn native_appearance_seeds_override_and_backplate_from_the_same_saved_value() {
    use std::cell::Cell;

    for (saved, native, system, dark, reads) in [
        (Some(" light "), Some(tauri::Theme::Light), Some(true), false, 0),
        (Some("dark"), Some(tauri::Theme::Dark), Some(false), true, 0),
        (Some("system"), None, Some(false), false, 1),
        (Some("invalid"), None, Some(true), true, 1),
        (None, None, None, true, 1),
    ] {
        let samples = Cell::new(0);
        let observed = native_appearance_from_saved(saved, || {
            samples.set(samples.get() + 1);
            system
        });
        assert_eq!(observed, (native, dark), "{saved:?}");
        assert_eq!(samples.get(), reads, "{saved:?}");
    }
}

#[test]
fn first_popup_frame_uses_the_paired_native_seed_but_reload_stays_live() {
    let model = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("tray/model.rs"),
        "pub(crate) fn native_window_appearance(",
    );
    assert_eq!(model.matches("ui_theme(app)").count(), 1);
    let popup = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("runtime/update_popup.rs"),
        "fn build_popup_window(",
    );
    assert_eq!(popup.matches("native_window_appearance(app)").count(), 1);
    assert!(!popup.contains("native_dark(app)") && !popup.contains("ui_theme(app)"));
    let seed = popup.find("native_window_appearance(app)").unwrap();
    let backplate = popup.find("surface_color(dark)").unwrap();
    let document = popup.find("theme_boot_script(dark)").unwrap();
    let reload = popup.find("ui_theme(window.app_handle())").unwrap();
    assert!(seed < backplate && backplate < document && document < reload);
}

#[test]
fn theme_colors_differ_between_light_and_dark() {
    // 变异锁：把 light/dark 映射到同一个色（例如"先都用深色，回头再说"）必须转红 —— 那等于 B 没做。
    assert_ne!(window_bg_color(true).0, window_bg_color(false).0);
    assert_ne!(surface_color(true).0, surface_color(false).0);
    // 深色底必须真的比浅色底暗（防把两个色写反）。
    assert!(window_bg_color(true).0 < window_bg_color(false).0);
    assert!(surface_color(true).0 < surface_color(false).0);
}

#[test]
fn theme_boot_script_seeds_but_does_not_override() {
    let dark = theme_boot_script(true);
    assert!(dark.contains("var t = 'dark';"));
    assert!(theme_boot_script(false).contains("var t = 'light';"));
    // 只播种不接管：属性已存在就不写 —— 否则 DOMContentLoaded 那次回调会把 AppShell 刚设的
    // 运行期真值覆盖回启动值（用户在设置里改主题后，切回主窗会闪回旧主题）。
    assert!(
        dark.contains("!el.hasAttribute('data-theme')"),
        "缺 hasAttribute 守卫 = 会与 AppShell 的主题 effect 抢写"
    );
    // 首帧之前就要落属性：只挂 DOMContentLoaded 而不立即执行一次 = FOUC 照旧。
    assert!(
        dark.contains("apply();\n"),
        "必须立即执行一次，不能只挂事件"
    );
}

// ── A7：FakeIP-TUN 待纠正快照（与前端 applyFakeIpTunEntry 同一组分支）───────────

#[test]
fn fake_ip_tun_entry_corrects_only_when_entering_tun_with_pending_flag() {
    use serde_json::json;
    let mut cfg = json!({
        "proxyModeType": "tun",
        "dnsConfig": { "enableFakeIp": false, "fakeIpTunAutoEnable": true }
    });
    assert!(
        apply_fake_ip_tun_entry(&mut cfg),
        "真把 false 改回 true → 返 true"
    );
    assert_eq!(cfg["dnsConfig"]["enableFakeIp"], json!(true));
    assert_eq!(
        cfg["dnsConfig"]["fakeIpTunAutoEnable"],
        json!(false),
        "flag 一次性消费"
    );
}

#[test]
fn fake_ip_tun_entry_v2_updates_root_defaults_without_shrinking_them() {
    use serde_json::json;
    let mut cfg = json!({
        "proxyModeType": "tun",
        "configSchemaVersion": 2,
        "dnsConfig": { "enableFakeIp": false, "fakeIpTunAutoEnable": true },
        "dnsDefaults": {
            "directServerId": "custom-direct",
            "proxyServerId": "custom-proxy",
            "cacheStrategy": "prefer-cache",
            "unmatchedAction": { "type": "server", "serverId": "custom-direct" }
        }
    });
    assert!(apply_fake_ip_tun_entry(&mut cfg));
    assert_eq!(cfg["dnsConfig"]["enableFakeIp"], json!(true));
    assert_eq!(cfg["dnsDefaults"]["directServerId"], json!("custom-direct"));
    assert_eq!(cfg["dnsDefaults"]["proxyServerId"], json!("custom-proxy"));
    assert_eq!(cfg["dnsDefaults"]["cacheStrategy"], json!("prefer-cache"));
    assert_eq!(
        cfg["dnsDefaults"]["unmatchedAction"],
        json!({ "type": "fakeIp" })
    );

    let mut fallback = json!({
        "proxyModeType": "tun",
        "configSchemaVersion": 2,
        "dnsConfig": { "enableFakeIp": false, "fakeIpTunAutoEnable": true },
        "dnsDefaults": { "custom": true }
    });
    assert!(apply_fake_ip_tun_entry(&mut fallback));
    assert_eq!(fallback["dnsDefaults"]["custom"], json!(true));
    assert_eq!(
        fallback["dnsDefaults"]["directServerId"],
        json!("builtin-domestic")
    );
    assert_eq!(
        fallback["dnsDefaults"]["proxyServerId"],
        json!("builtin-remote")
    );
}

#[test]
fn fake_ip_tun_entry_consumes_flag_without_reporting_correction() {
    use serde_json::json;
    // flag 开着但 enableFakeIp 本就是 true → 只消费 flag，不报"纠正过"（不打扰用户）。
    let mut cfg = json!({
        "proxyModeType": "tun",
        "configSchemaVersion": 2,
        "dnsConfig": { "enableFakeIp": true, "fakeIpTunAutoEnable": true },
        "dnsDefaults": { "unmatchedAction": { "type": "server", "serverId": "keep" } }
    });
    assert!(!apply_fake_ip_tun_entry(&mut cfg));
    assert_eq!(cfg["dnsConfig"]["fakeIpTunAutoEnable"], json!(false));
    assert_eq!(
        cfg["dnsDefaults"]["unmatchedAction"],
        json!({ "type": "server", "serverId": "keep" }),
        "没有真正纠正 legacy 开关时不得改 v2 一等动作"
    );
}

#[test]
fn fake_ip_tun_entry_leaves_non_tun_and_unflagged_configs_untouched() {
    use serde_json::json;
    // 非 tun：flag 存续到真进 TUN 才消费（systemProxy→manual→tun 的绕行仍应纠正）。
    let mut cfg = json!({
        "proxyModeType": "manual",
        "dnsConfig": { "enableFakeIp": false, "fakeIpTunAutoEnable": true }
    });
    let before = cfg.clone();
    assert!(!apply_fake_ip_tun_entry(&mut cfg));
    assert_eq!(cfg, before, "非 tun 一律不动（含不得提前消费 flag）");

    // 无 flag（用户手改过 DNS 开关 = 撤销意图）：进 TUN 也不得自动开回来。
    let mut cfg = json!({
        "proxyModeType": "tun",
        "dnsConfig": { "enableFakeIp": false, "fakeIpTunAutoEnable": false }
    });
    let before = cfg.clone();
    assert!(!apply_fake_ip_tun_entry(&mut cfg));
    assert_eq!(cfg, before, "flag 已撤销 → 不得误纠正");

    // 连 dnsConfig 都没有：不 panic、不凭空造字段。
    let mut cfg = json!({ "proxyModeType": "tun" });
    assert!(!apply_fake_ip_tun_entry(&mut cfg));
    assert_eq!(cfg, json!({ "proxyModeType": "tun" }));

    // legacy schema：仍纠正旧镜像和消费 flag，但不得凭空改 v2 根默认动作。
    let mut legacy = json!({
        "proxyModeType": "tun",
        "configSchemaVersion": 1,
        "dnsConfig": { "enableFakeIp": false, "fakeIpTunAutoEnable": true },
        "dnsDefaults": { "unmatchedAction": { "type": "server", "serverId": "legacy" } }
    });
    assert!(apply_fake_ip_tun_entry(&mut legacy));
    assert_eq!(
        legacy["dnsDefaults"]["unmatchedAction"],
        json!({ "type": "server", "serverId": "legacy" })
    );
}
