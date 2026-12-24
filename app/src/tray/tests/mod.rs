use super::model::tooltip_status_key;
use super::*;
use crate::i18n::{t, Lang};

mod overlay_lifecycle_gate;

#[test]
fn tray_autosave_name_is_frozen() {
    assert_eq!(
        super::platform::TRAY_AUTOSAVE_NAME,
        ["com", "polaris", "app", "tray"].join(".")
    );
}

#[test]
fn native_placement_uses_the_tray_anchor_and_its_monitor_work_area() {
    let src = crate::test_support::crate_code("slint_extras/tray.rs");
    let show = crate::commands::guard_scan::impl_method_body(&src, "    pub(crate) fn toggle(");
    assert!(show
        .contains("resolve_tray_edge(Some(anchor.icon), anchor.screen, anchor.work, preferred)"));
    assert!(show.contains("overlay_xy(Some(anchor.icon), anchor.work, size, gap.max(1), edge)"));
    assert!(show.contains("window.window().set_position(PhysicalPosition::new(x, y))"));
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
fn native_tray_delivers_navigation_after_main_window_admission() {
    use crate::commands::guard_scan::{impl_method_body, top_level_fn_body};
    use crate::test_support::crate_code;

    let extras = crate_code("slint_extras.rs");
    let native = impl_method_body(&extras, "    pub(crate) fn install(");
    assert!(native.contains("let _ = host.recall_window();"));
    assert!(native.contains("MenuAction::ManageNodes => (ports.navigate)(TrayMainTarget::Nodes)"));
    assert!(
        native.contains("MenuAction::OpenSettings => (ports.navigate)(TrayMainTarget::Settings)")
    );

    let desktop = crate_code("slint_host/desktop.rs");
    let setup = top_level_fn_body(&desktop, "fn install_extras(");
    assert!(setup.contains("owner.recall.offer_page(Some(target))"));
    let offer = impl_method_body(&desktop, "    fn offer_page(");
    let remember = offer.find("= Some(page);").unwrap();
    let enqueue = offer.find("slint::invoke_from_event_loop(").unwrap();
    let consume = offer.find(".take()").unwrap();
    let reveal = offer.find("windows.reveal(page)").unwrap();
    assert!(remember < enqueue && enqueue < consume && consume < reveal);

    let reveal = impl_method_body(&desktop, "    fn reveal(");
    let mount = reveal.find("self.mount(false)").unwrap();
    let wake = reveal.find("self.product.recall.wake.request()").unwrap();
    for route in [
        "TrayMainTarget::Nodes => ui.invoke_open_tray_page(ApplicationPage::Nodes)",
        "TrayMainTarget::Settings => ui.invoke_open_tray_page(ApplicationPage::Settings)",
        "TrayMainTarget::HelperRecovery => ui.invoke_open_helper_settings()",
    ] {
        let select = reveal.find(route).unwrap();
        assert!(mount < select && select < wake);
    }
}

#[test]
fn native_tray_check_passes_the_live_runtime_to_its_presenter() {
    use crate::commands::guard_scan::impl_method_body;
    let source = crate::test_support::crate_code("slint_extras/update_popup.rs");
    let check = impl_method_body(&source, "    pub(crate) async fn check_for_update(");
    let live = check.find(".upgrade()").unwrap();
    let workflow = check.find("crate::tray::check_for_tray_update(").unwrap();
    let owner = check.find("Arc::ptr_eq(&updater, expected)").unwrap();
    let show = check.find("self.present(state).await").unwrap();
    assert!(live < workflow && workflow < owner && owner < show);
    assert!(check.contains("self.version.clone()"));
}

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
