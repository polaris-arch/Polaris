use super::lifecycle::{overlay_retention_action, OverlayRetentionAction};
use super::model::tooltip_status_key;
use super::placement::{
    overlay_physical_size, overlay_xy, physical_tray_rect, resolve_tray_edge,
    tray_edge_boot_script, ScreenArea, TrayEdge,
};
use super::window::{TRAY_EDGE_GAP_LOGICAL, TRAY_WIDTH};
use super::*;
use crate::i18n::{t, Lang};
use polaris_system_integration::tray_overlay::main_window::TrayMainTarget;
use tauri::{PhysicalPosition, PhysicalSize};

mod autosave_name_gate;
mod overlay_lifecycle_gate;

// 取材面 = 模块（`tray.rs` 根文件 + `tray/**` 递归，剔除 `tests/`）而非单文件：
// `tray.rs` 正在按域拆成 `tray/{model,lifecycle,window,placement,platform,commands,transition}.rs`，
// 写死 `crate_source("tray.rs")` 的门在函数搬进子模块的那一刻**只剩半张判据面**——
// 下面的 `top_level_fn_body` 锚点会 panic（还算体面），而同文件里的否定型断言会恒真。
use crate::test_support::module_code;

fn rect(x: f64, y: f64, w: f64, h: f64) -> PhysicalRect {
    PhysicalRect { x, y, w, h }
}
// 单显示器 2000×1200@原点，浮层 536×700，gap=4。
const SCREEN: ScreenArea = ScreenArea {
    left: 0,
    top: 0,
    right: 2000,
    bottom: 1200,
};
const WIN: (u32, u32) = (536, 700);
const GAP: i32 = 4;

#[test]
fn overlay_retention_switch_only_changes_the_active_timer_when_needed() {
    use OverlayRetentionAction::{CancelReclaim, None, ScheduleReclaim};

    // 任意无关配置保存都不能续期现有回收计时器。
    assert_eq!(overlay_retention_action(false, false, true), None);
    assert_eq!(overlay_retention_action(true, true, true), None);
    // 开启 warm 必须取消在飞回收，无论浮层当前是否存在/可见。
    assert_eq!(overlay_retention_action(false, true, false), CancelReclaim);
    assert_eq!(overlay_retention_action(false, true, true), CancelReclaim);
    // 关闭 warm：隐藏态立即恢复计时，可见态交给下一次 hide 挂计时。
    assert_eq!(overlay_retention_action(true, false, true), ScheduleReclaim);
    assert_eq!(overlay_retention_action(true, false, false), None);
}

#[test]
fn tray_event_rect_is_already_physical() {
    let event_rect = tauri::Rect {
        position: PhysicalPosition::new(-1180, 2160).into(),
        size: PhysicalSize::new(32, 32).into(),
    };
    assert_eq!(
        physical_tray_rect(event_rect),
        Some(rect(-1180.0, 2160.0, 32.0, 32.0))
    );
}

#[test]
fn top_edge_centers_on_icon_and_hugs_menu_bar() {
    // 图标在菜单栏中右：x=1000 w=44，y=0 h=48。
    let work = ScreenArea { top: 48, ..SCREEN };
    let (x, y) = overlay_xy(
        Some(rect(1000.0, 0.0, 44.0, 48.0)),
        work,
        WIN,
        GAP,
        TrayEdge::Top,
    );
    assert_eq!(x, 1022 - 268); // icon_cx(1022) - win_w/2(268) = 754，水平居中图标
    assert_eq!(y, 48 + GAP); // 图标下沿 + gap，紧贴菜单栏（不是屏顶+28）
}

#[test]
fn bottom_edge_places_above_icon() {
    let work = ScreenArea {
        bottom: 1160,
        ..SCREEN
    };
    let (_, y) = overlay_xy(
        Some(rect(1000.0, 1160.0, 40.0, 40.0)),
        work,
        WIN,
        GAP,
        TrayEdge::Bottom,
    );
    assert_eq!(y, 1160 - 700 - GAP);
}

#[test]
fn bottom_overflow_anchor_still_uses_taskbar_work_edge() {
    let work = ScreenArea {
        bottom: 1160,
        ..SCREEN
    };
    // Windows 隐藏图标面板位于工作区内部；锚点上沿比任务栏边界高 72px。
    // 浮层只沿 x 轴跟随图标，底边仍须与普通系统托盘浮层处于同一高度。
    let (_, y) = overlay_xy(
        Some(rect(1500.0, 1088.0, 40.0, 40.0)),
        work,
        WIN,
        GAP,
        TrayEdge::Bottom,
    );
    assert_eq!(y, work.bottom - 700 - GAP);
}

#[test]
fn platform_tray_gap_scales_from_logical_pixels() {
    let expected = if cfg!(target_os = "windows") { 12 } else { 1 };
    assert_eq!(TRAY_EDGE_GAP_LOGICAL.round() as i32, expected);
    assert_eq!((TRAY_EDGE_GAP_LOGICAL * 2.0).round() as i32, expected * 2);
}

#[test]
fn overlay_size_conversion_adds_no_hidden_window_chrome() {
    assert_eq!(
        overlay_physical_size(TRAY_WIDTH, 700.0, 1.0),
        PhysicalSize::new(268, 700)
    );
    assert_eq!(
        overlay_physical_size(TRAY_WIDTH, 700.0, 1.25),
        PhysicalSize::new(335, 875)
    );
}

#[test]
fn left_edge_places_right_of_icon() {
    let work = ScreenArea { left: 48, ..SCREEN };
    let (x, y) = overlay_xy(
        Some(rect(0.0, 500.0, 48.0, 40.0)),
        work,
        WIN,
        GAP,
        TrayEdge::Left,
    );
    assert_eq!(x, 48 + GAP);
    assert_eq!(y, 520 - 350);
}

#[test]
fn right_edge_places_left_of_icon() {
    let work = ScreenArea {
        right: 1952,
        ..SCREEN
    };
    let (x, y) = overlay_xy(
        Some(rect(1952.0, 500.0, 48.0, 40.0)),
        work,
        WIN,
        GAP,
        TrayEdge::Right,
    );
    assert_eq!(x, 1952 - 536 - GAP);
    assert_eq!(y, 520 - 350);
}

#[test]
fn degenerate_anchor_falls_back_to_edge_corner() {
    let (x, y) = overlay_xy(
        Some(rect(0.0, 0.0, 0.0, 0.0)),
        SCREEN,
        WIN,
        GAP,
        TrayEdge::Top,
    );
    assert_eq!(x, 2000 - 536 - GAP);
    assert_eq!(y, GAP);
}

#[test]
fn clamps_to_same_negative_coordinate_work_area() {
    let work = ScreenArea {
        left: -2520,
        top: 40,
        right: -48,
        bottom: 1400,
    };
    let (x, y) = overlay_xy(
        Some(rect(-60.0, 1360.0, 40.0, 40.0)),
        work,
        WIN,
        GAP,
        TrayEdge::Bottom,
    );
    assert_eq!(x, -48 - 536);
    assert_eq!(y, work.bottom - 700 - GAP);
}

#[test]
fn reserved_work_edge_breaks_vertical_taskbar_corner_tie() {
    let work = ScreenArea { left: 48, ..SCREEN };
    assert_eq!(
        resolve_tray_edge(
            Some(rect(0.0, 1160.0, 48.0, 40.0)),
            SCREEN,
            work,
            TrayEdge::Bottom,
        ),
        TrayEdge::Left
    );
}

#[test]
fn auto_hidden_taskbar_uses_anchor_with_platform_tie_break() {
    assert_eq!(
        resolve_tray_edge(
            Some(rect(1960.0, 1160.0, 40.0, 40.0)),
            SCREEN,
            SCREEN,
            TrayEdge::Bottom,
        ),
        TrayEdge::Bottom
    );
    assert_eq!(
        resolve_tray_edge(
            Some(rect(1960.0, 0.0, 40.0, 40.0)),
            SCREEN,
            SCREEN,
            TrayEdge::Bottom,
        ),
        TrayEdge::Top
    );
}

#[test]
fn edge_boot_script_sets_stable_css_contract() {
    let script = tray_edge_boot_script(TrayEdge::Right);
    assert!(script.contains("window.__POLARIS_TRAY_EDGE__ = 'right'"));
    assert!(script.contains("data-tray-edge"));
    assert!(script.contains("__POLARIS_SET_TRAY_EDGE__"));
}

#[test]
fn placement_uses_anchor_monitor_and_work_area_not_overlay_current_screen() {
    let tray_rs = module_code("tray");
    let store = crate::commands::guard_scan::top_level_fn_body(&tray_rs, "fn store_anchor(");
    assert!(!store.contains("current_monitor"));
    assert!(!store.contains("to_physical"));

    let placement =
        crate::commands::guard_scan::top_level_fn_body(&tray_rs, "fn overlay_placement(");
    assert!(placement.contains("app.monitor_from_point("));
    assert!(placement.contains("monitor.work_area()"));

    let reposition = crate::commands::guard_scan::top_level_fn_body(&tray_rs, "fn reposition(");
    assert!(!reposition.contains("current_monitor"));
    assert!(reposition.contains("placement.work_area"));
}

// ── 托盘原生文案：五语齐备 + 值→键映射 ─────────────────────────────────────
//
// 语言**解析**的门在 `crate::i18n`（那是纯函数、与托盘无关）。这里只守托盘自己的两件事：
// ① tooltip 的拼装形状；② `config` 取值域 → 文案键的映射不得塌成同一档。

#[test]
fn tooltip_is_brand_plus_localized_status() {
    assert_eq!(
        tooltip_text(Lang::ZhCN, TrayState::Connected),
        "Polaris — 已连接"
    );
    assert_eq!(
        tooltip_text(Lang::EnUS, TrayState::Idle),
        "Polaris — Disconnected"
    );
    assert_eq!(
        tooltip_text(Lang::Ru, TrayState::Error),
        "Polaris — Ошибка подключения"
    );
    // 繁中此前与简中同归一档（旧 TrayLang 二态），这条钉住它现在是**独立**的一档。
    assert_ne!(
        tooltip_text(Lang::ZhTW, TrayState::Connecting),
        tooltip_text(Lang::EnUS, TrayState::Connecting)
    );
    // 五语种四态：一条都不许回落成键名（回落 = 那一格漏译）。
    for lang in crate::i18n::SUPPORTED {
        for st in [
            TrayState::Idle,
            TrayState::Connecting,
            TrayState::Connected,
            TrayState::Error,
        ] {
            let tip = tooltip_text(lang, st);
            assert!(
                tip.starts_with("Polaris — ") && !tip.contains("tray.status"),
                "{lang:?}/{st:?} 的 tooltip 回落成了键名：{tip}"
            );
        }
    }
}

/// 四态必须映射到**四个不同**的键：塌成一个的症状是「连接中 / 连接异常 / 未连接」在 tooltip 上
/// 长得一样，而图标是对的 ⇒ 功能「正常」、纯 UI 撒谎。
#[test]
fn tooltip_status_keys_are_four_distinct_keys() {
    let mut keys: Vec<&str> = [
        TrayState::Idle,
        TrayState::Connecting,
        TrayState::Connected,
        TrayState::Error,
    ]
    .into_iter()
    .map(tooltip_status_key)
    .collect();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), 4, "托盘四态的文案键塌了");
}

/// 子菜单三档若有两档文案相同，用户根本分不出点的是哪个（而 id 是对的 ⇒ 功能"正常"、纯 UI 撒谎）。
/// 五语种逐个查——旧版本只查 zh/en，ru/fa 的漏译在那道门下恒绿。
#[test]
fn takeover_and_routing_labels_are_distinct_per_value_in_all_languages() {
    for lang in crate::i18n::SUPPORTED {
        for (name, vals, f) in [
            (
                "接管方式",
                TAKEOVER_KINDS,
                takeover_key as fn(&str) -> &'static str,
            ),
            (
                "分流策略",
                ROUTING_MODES,
                routing_key as fn(&str) -> &'static str,
            ),
        ] {
            let mut labels: Vec<String> = vals.iter().map(|v| t(lang, f(v))).collect();
            let n = labels.len();
            assert!(
                labels.iter().all(|l| !l.starts_with("tray.")),
                "{name} 有一档回落成了键名（{lang:?}）：{labels:?}"
            );
            labels.sort_unstable();
            labels.dedup();
            assert_eq!(labels.len(), n, "{name}三档文案必须两两不同（{lang:?}）");
        }
    }
}

/// 值域外的取值必须落到与浮层同一个默认档（`smart` / `tun`），**不得**回落成别的档 ——
/// 那会让托盘显示的当前档与真实配置不符。
#[test]
fn unknown_config_values_fall_back_to_the_same_default_as_the_overlay() {
    assert_eq!(takeover_key("no-such-kind"), takeover_key("tun"));
    assert_eq!(routing_key("no-such-mode"), routing_key("smart"));
}

// ── A1：跨窗导航白名单 ───────────────────────────────────────────────────────

#[test]
fn tray_screen_boot_script_preserves_registered_wire_names() {
    for (target, expected) in [
        (TrayMainTarget::Settings, "settings"),
        (TrayMainTarget::Nodes, "nodes"),
        (TrayMainTarget::SettingsHelper, "settings-helper"),
        (TrayMainTarget::HelperRecovery, "helper-recovery"),
    ] {
        assert_eq!(
            tray_screen_boot_script(target),
            format!("window.__POLARIS_TRAY_SCREEN__ = '{expected}';\n")
        );
    }
}

#[test]
fn legacy_and_native_tray_actions_share_the_real_typed_main_window_port() {
    use crate::commands::guard_scan::top_level_fn_body;
    use crate::test_support::{crate_code, crate_root_code};

    let command_src = crate_code("tray/commands.rs");
    let command = top_level_fn_body(&command_src, "pub fn tray_show_main(");
    assert!(command.contains("TrayMainRequest::from_legacy_screen(screen.as_deref())"));
    assert!(command.contains("present_main_from_tray("));
    let dispatch = top_level_fn_body(&command_src, "pub(crate) fn present_main_from_tray(");
    assert!(dispatch.contains("request.dispatch(&mut TauriTrayMainHost(app))"));
    let native_src = crate_code("app_tray.rs");
    let native = top_level_fn_body(&native_src, "pub(crate) fn run_menu_action(");
    assert_eq!(native.matches("tray::present_main_from_tray(").count(), 2);
    assert!(native.contains("TrayMainRequest::Navigate(TrayMainTarget::Nodes)"));
    assert!(native.contains("TrayMainRequest::Navigate(TrayMainTarget::Settings)"));
    assert!(native.contains("MenuAction::Show => show_main_window(app)"));

    let take = top_level_fn_body(&command_src, "pub fn take_pending_screen(");
    assert!(take.contains("s.pending_screen.lock().ok().and_then(|mut g| g.take())"));
    let web_take = top_level_fn_body(&command_src, "pub fn tray_take_pending_screen(");
    assert!(web_take.contains("take_pending_screen(&app).map(TrayMainTarget::as_wire_name)"));
    let boot = crate_root_code();
    assert!(boot.contains("if let Some(screen) = tray::take_pending_screen(app)"));
    assert!(boot.contains("builder.initialization_script(tray::tray_screen_boot_script(screen))"));
}

#[test]
fn web_tray_check_maps_typed_receipts_to_the_existing_json_envelopes() {
    use super::commands::tray_update_wire_response;
    use crate::i18n::key as k;

    for (receipt, expected) in [
        (TrayUpdateCheckReceipt::NoUpdate, false),
        (TrayUpdateCheckReceipt::PopupPresented, true),
    ] {
        let wire = tray_update_wire_response(Ok(receipt), |_| panic!("success never localizes"));
        assert_eq!(
            serde_json::to_value(wire).unwrap(),
            serde_json::json!({ "success": true, "data": expected })
        );
    }

    for (failure, code) in [
        (
            TrayUpdateCheckFailure::CheckFailed,
            k::TRAY_UPDATE_CHECK_FAILED,
        ),
        (
            TrayUpdateCheckFailure::IncompleteUpdateInfo,
            k::NATIVE_UPDATE_INFO_INCOMPLETE,
        ),
        (
            TrayUpdateCheckFailure::PopupFailed,
            k::NATIVE_UPDATE_POPUP_FAILED,
        ),
    ] {
        let wire = tray_update_wire_response(Err(failure), |key| t(Lang::EnUS, key));
        assert_eq!(
            serde_json::to_value(wire).unwrap(),
            serde_json::json!({ "success": false, "error": t(Lang::EnUS, code), "code": code })
        );
    }
}

#[test]
fn actual_web_tray_check_invokes_the_typed_workflow_before_encoding() {
    let source = crate::test_support::crate_code("tray/commands.rs");
    let wrapper =
        crate::commands::guard_scan::top_level_fn_body(&source, "pub async fn tray_check_update(");
    let runtime = wrapper.find("app.state::<crate::runtime::AppRuntime>()").unwrap();
    let version = wrapper.find("app.package_info().version.to_string()").unwrap();
    let workflow = wrapper.find("check_for_tray_update(&state, current,").unwrap();
    let popup = wrapper.find("crate::commands::update_popup_show(").unwrap();
    let wire = wrapper.find("tray_update_wire_response(receipt,").unwrap();
    assert!(runtime < version && version < workflow && workflow < popup && popup < wire);
    assert_eq!(wrapper.matches("crate::commands::update_popup_show(").count(), 1);
    assert!(!wrapper.contains("run_app_update_check("));
    let runner = crate::commands::guard_scan::top_level_fn_body(
        &source,
        "pub(crate) async fn check_for_tray_update<F>(",
    );
    assert!(!runner.contains("app.") && !runner.contains("update_popup_show("));
    assert!(runner.contains("present_popup(version, current, include_prerelease).await"));
}

// ── 「检查更新」结果文案：五语齐备 + 成功/失败不得同形 ────────────────────────

#[test]
fn update_result_labels_are_localized_and_distinguishable() {
    use crate::i18n::key as k;
    assert_eq!(
        t(Lang::EnUS, k::TRAY_UPDATE_CHECK_FAILED),
        "Update check failed"
    );
    for lang in crate::i18n::SUPPORTED {
        for key in [
            k::NATIVE_UPDATE_NOTIFY_TITLE,
            k::TRAY_NO_UPDATE_AVAILABLE,
            k::TRAY_UPDATE_CHECK_FAILED,
            k::NATIVE_UNKNOWN_ERROR,
            k::NATIVE_UPDATE_INFO_INCOMPLETE,
            k::NATIVE_UPDATE_POPUP_FAILED,
        ] {
            let s = t(lang, key);
            assert!(!s.trim().is_empty(), "{lang:?} 的 {key} 是空串");
            assert_ne!(s, key, "{lang:?} 的 {key} 回落成了键名 = 那一格漏译");
        }
        assert_ne!(
            t(lang, k::TRAY_NO_UPDATE_AVAILABLE),
            t(lang, k::TRAY_UPDATE_CHECK_FAILED)
        );
        assert_ne!(
            t(lang, k::TRAY_UPDATE_CHECK_FAILED),
            t(lang, k::NATIVE_UPDATE_POPUP_FAILED)
        );
    }
}
