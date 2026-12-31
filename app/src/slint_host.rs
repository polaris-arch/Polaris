//! UI-thread bindings borrow the process owner. Dropping a surface never
//! constructs, shuts down or replaces the AppRuntime.
#[cfg(mobile)]
mod about;
pub(crate) mod actions;
mod activity;
#[cfg(desktop)]
pub(crate) use activity::connection_display;
#[cfg(target_os = "android")]
mod android_update;
pub(crate) mod appearance;
mod backup;
#[cfg(target_os = "android")]
pub(crate) use backup::BackupView;
pub(crate) mod catalog;
#[cfg(desktop)]
mod coex_view;
mod home_details;
#[cfg(desktop)]
pub(crate) use home_details::ActivityRead;
mod mesh;
mod mesh_evidence;
#[cfg(mobile)]
mod mobile_home;
mod network_settings;
mod node_codec;
mod node_editor;
pub(crate) mod node_presentation;
mod nodes;
mod pending;
#[cfg(desktop)]
mod privacy;
#[cfg(any(desktop, target_os = "ios"))]
pub(crate) mod privacy_settings;
mod routing;
pub(crate) mod services;
mod subscription_settings;
mod subscriptions;
#[cfg(desktop)]
pub(crate) mod system_proxy_live;
mod taildrop;
#[cfg(target_os = "android")]
pub(crate) use taildrop::can_focus_taildrop;
mod tunnel_codec;
mod view;
mod vpn_auth;
#[cfg(desktop)]
use view::bind_desktop;
#[cfg(mobile)]
pub(crate) use view::{bind, ApplicationBinding};
#[cfg(desktop)]
pub(crate) use vpn_auth::{browser_url, AuthQr, DashboardVpnForm};
#[cfg(desktop)]
pub(crate) mod desktop;
#[cfg(desktop)]
mod desktop_proxy;
#[cfg(desktop)]
mod desktop_settings;
#[cfg(desktop)]
mod notifications;

use crate::runtime::{self, AppRuntime};

/// Only reuse controls when their actions still address the same items.
fn retain_rows_by<T: Clone + PartialEq + 'static>(
    current: &slint::ModelRc<T>,
    next: &mut slint::ModelRc<T>,
    same_item: impl Fn(&T, &T) -> bool,
) {
    use slint::Model;
    if current != next
        && current.row_count() == next.row_count()
        && current
            .iter()
            .zip(next.iter())
            .all(|(old, new)| same_item(&old, &new))
    {
        retain_rows(current, next);
    }
}

/// Keep Slint repeaters mounted while values change. Callers with actionable
/// rows must first check that the same item still owns each position.
pub(crate) fn retain_rows<T: Clone + PartialEq + 'static>(
    current: &slint::ModelRc<T>,
    next: &mut slint::ModelRc<T>,
) {
    use slint::{Model, VecModel};

    if current == next || current.row_count() != next.row_count() {
        return;
    }
    let Some(rows) = current.as_any().downcast_ref::<VecModel<T>>() else {
        return;
    };
    for (i, value) in next.iter().enumerate() {
        if rows.row_data(i).as_ref() != Some(&value) {
            rows.set_row_data(i, value);
        }
    }
    *next = current.clone();
}

pub(crate) fn prepare_profile(
    config_dir: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::logging;
    #[cfg(windows)]
    if !config_dir.exists()
        && polaris_helper::platform::windows::native_caller::process_is_elevated()?
    {
        for dir in config_dir.parent().into_iter().chain([config_dir]) {
            if !dir.try_exists()? {
                polaris_helper::platform::windows::create_profile_entry(dir, true)?;
            }
        }
    }
    // 确保目录存在（首次启动）。
    std::fs::create_dir_all(config_dir)?;
    // Helper 要求该目录组/他人不可写（helper core_objects::check_owner，同为 linux/macos），
    // 不能随 umask（Ubuntu 默认 0002 → 0775）；已存在的目录同样收紧。
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(config_dir, std::fs::Permissions::from_mode(0o700));
    }
    // 日志 sink 必须最先装：在此之前所有 log::* 都是静默 no-op（`log` 只是门面）。
    logging::init(config_dir);
    Ok(())
}

/// Read startup preferences before the store is available.
fn read_config_raw(config_dir: &std::path::Path) -> Option<String> {
    std::fs::read_to_string(config_dir.join("config.json")).ok()
}

pub(crate) fn seed_rules(
    app_runtime: &AppRuntime,
    raw_config: Option<&str>,
) -> Option<polaris_config_engine::user_config::UserConfig> {
    let read_saved_config = || {
        app_runtime.config().current().ok().and_then(|raw| {
            serde_json::from_value::<polaris_config_engine::user_config::UserConfig>(raw).ok()
        })
    };
    let saved_config = raw_config.and_then(|_| read_saved_config());
    let root = app_runtime.config().dir();
    // 首次启动播种随包资源。已有配置的当前依赖保留原件，交由重置提示与 Core 检查。
    runtime::geo_seed::seed_builtin_rule_sets_into(
        root,
        "启动",
        &runtime::geo_seed::SeedOptions {
            network_updated_tags: runtime::geo_seed::network_updated_tags_from_raw(raw_config),
            refresh_out_of_box: true,
            required_tags: saved_config
                .as_ref()
                .map(runtime::geo_seed::required_builtin_rule_tags)
                .unwrap_or_default(),
        },
    );

    let builtin_rule_check_config = saved_config.or_else(read_saved_config);
    if let Some(config) = builtin_rule_check_config.as_ref() {
        app_runtime.proxy.require_builtin_rule_repair(
            runtime::geo_seed::missing_required_builtin_rule_tags(config, &root.join("rules")),
        );
    }
    builtin_rule_check_config
}

pub(crate) fn initialize(
    owner: &AppRuntime,
    executor: &tokio::runtime::Handle,
) -> Result<(), String> {
    // Desktop binds at instance admission. Mobile binds before the product
    // and its OS callbacks are published, even when no window is attached.
    #[cfg(mobile)]
    owner.proxy().bind_task_executor(executor)?;
    let raw = read_config_raw(owner.config().dir());
    let config = seed_rules(owner, raw.as_deref());
    #[cfg(desktop)]
    let core = owner
        .prepare_desktop_startup_core_candidate()
        .inspect_err(|error| log::warn!("bundled Core unavailable: {error}"))
        .ok();
    // Duplicate identities admit only the recovery shell. Publishing ordinary
    // config or starting the proxy still requires a successful identity repair.
    owner
        .config()
        .with_shell_preferences(|_| ())
        .map_err(|error| error.to_string())?;
    owner
        .mesh
        .clone()
        .spawn_warp_drain(owner.http.clone(), executor);
    if let Some(config) = config {
        let proxy = owner.proxy.clone();
        executor.spawn(async move {
            if proxy
                .check_builtin_rule_streams_on_open(&config)
                .await
                .is_some()
            {
                return;
            }
            #[cfg(desktop)]
            if let Some(core) = core {
                let _ = proxy.check_builtin_rules_on_open(&config, &core).await;
            }
        });
    }
    Ok(())
}

use crate::i18n::Lang;
use polaris_slint_desktop_surface::{MobileSettingAction, MobileSettingRow};
use serde_json::Value;
use std::sync::OnceLock;

// System Back and a native sheet's close button dismiss one layer.
// Home owns the launcher's focus. Let it close the picker after any submenus.
#[cfg(mobile)]
pub(crate) fn dismiss_mobile_popup(ui: &polaris_slint_desktop_surface::Dashboard) -> bool {
    use i_slint_core::window::{WindowInner, WindowKind};
    use slint::ComponentHandle;

    let window = WindowInner::from_pub(ui.window());
    let (id, single) = {
        let stack = window.active_popups();
        let mut layers = stack
            .iter()
            .rev()
            .filter(|p| !matches!(p.window_kind, WindowKind::ToolTip));
        let Some(top) = layers.next() else {
            return false;
        };
        (top.popup_id, layers.next().is_none())
    };
    if !single || !ui.invoke_dismiss_mobile_home_picker() {
        window.close_popup(id);
    }
    true
}

fn relative_update(lang: Lang, time: u64, now: u64) -> String {
    let minutes = now.saturating_sub(time) / 60_000;
    let hours = minutes / 60;
    let (key, count) = match hours {
        0 if minutes == 0 => ("relJustNow", 0),
        0 => ("relMinutesAgo", minutes),
        1..=23 => ("relHoursAgo", hours),
        24..=47 => ("relYesterday", 0),
        _ => ("relDaysAgo", hours / 24),
    };
    words(lang, "common", key).replace("{{count}}", &count.to_string())
}

pub(crate) fn locale_catalog(lang: Lang) -> &'static Value {
    static CATALOG: [OnceLock<Value>; 5] = [const { OnceLock::new() }; 5];
    let (index, source) = match lang {
        Lang::ZhCN => (0, include_str!("../../ui/src/i18n/locales/zh-CN.json")),
        Lang::ZhTW => (1, include_str!("../../ui/src/i18n/locales/zh-TW.json")),
        Lang::EnUS => (2, include_str!("../../ui/src/i18n/locales/en-US.json")),
        Lang::Ru => (3, include_str!("../../ui/src/i18n/locales/ru.json")),
        Lang::Fa => (4, include_str!("../../ui/src/i18n/locales/fa.json")),
    };
    CATALOG[index].get_or_init(|| serde_json::from_str(source).expect("valid Polaris locale"))
}

pub(crate) fn words(lang: Lang, section: &str, key: &str) -> &'static str {
    locale_catalog(lang)[section][key].as_str().unwrap_or("")
}

pub(crate) fn publish_system_settings_rows(
    ui: &polaris_slint_desktop_surface::Dashboard,
    section: i32,
    rows: Vec<MobileSettingRow>,
) {
    use slint::{ModelRc, VecModel};

    let current = ui.get_mobile_system_settings_rows();
    let mut next = ModelRc::new(VecModel::from(rows));
    if ui.get_mobile_system_settings_section() != section {
        ui.set_mobile_system_settings_section(section);
    } else {
        retain_rows_by(&current, &mut next, |a, b| a.action == b.action);
    }
    if current != next {
        ui.set_mobile_system_settings_rows(next);
    }
}

// The toggle owns first-time setup. When the lock is off, the only
// independent password action is clearing an existing credential.
pub(crate) fn privacy_password_row(
    lang: Lang,
    lock_enabled: bool,
    has_password: bool,
) -> Option<MobileSettingRow> {
    let (detail, action) = match (lock_enabled, has_password) {
        (false, false) => return None,
        (false, true) => ("privacyPasswordClearHint", "privacyPasswordClear"),
        (true, false) => ("privacyPasswordUnset", "privacyPasswordSetBtn"),
        (true, true) => ("privacyPasswordSet", "privacyPasswordChange"),
    };
    let general = &locale_catalog(lang)["settings"]["general"];
    let copy = |key: &str| general[key].as_str().unwrap_or_default().into();
    Some(MobileSettingRow {
        action: MobileSettingAction::PasswordEdit,
        title: copy("privacyPassword"),
        description: copy(detail),
        control: copy(action),
        ..Default::default()
    })
}

// Only an explicit copy sends data. Mobile paste remains a separate user gesture.
pub(crate) fn write_clipboard(text: &str) -> Result<(), String> {
    use slint::platform::Clipboard::DefaultClipboard;
    use slint::private_unstable_api::re_exports::SlintContext;

    let context = SlintContext::current().ok_or("system clipboard is unavailable")?;
    let platform = context.platform();
    platform.set_clipboard_text(text, DefaultClipboard);
    #[cfg(mobile)]
    return Ok(());
    #[cfg(desktop)]
    (platform.clipboard_text(DefaultClipboard).as_deref() == Some(text))
        .then_some(())
        .ok_or_else(|| "system clipboard did not confirm the copy".into())
}

#[cfg(target_os = "linux")]
#[test]
fn system_settings_updates_keep_rows_for_the_same_actions_and_section() {
    use polaris_slint_desktop_surface::Dashboard;
    use slint::Model;

    i_slint_backend_testing::init_no_event_loop();
    let ui = Dashboard::new().unwrap();
    let mut row = MobileSettingRow {
        action: MobileSettingAction::PrivacyToggle,
        switch: true,
        ..Default::default()
    };
    publish_system_settings_rows(&ui, 0, vec![row.clone()]);
    let first = ui.get_mobile_system_settings_rows();

    row.checked = true;
    publish_system_settings_rows(&ui, 0, vec![row.clone()]);
    assert!(first == ui.get_mobile_system_settings_rows());
    assert!(first.row_data(0).unwrap().checked);

    row.action = MobileSettingAction::PrivacyRetry;
    row.switch = false;
    publish_system_settings_rows(&ui, 0, vec![row.clone()]);
    let retry = ui.get_mobile_system_settings_rows();
    assert!(first != retry);
    assert_eq!(
        retry.row_data(0).unwrap().action,
        MobileSettingAction::PrivacyRetry
    );

    row.section = 3;
    publish_system_settings_rows(&ui, 3, vec![row]);
    assert_eq!(ui.get_mobile_system_settings_section(), 3);
    assert!(retry != ui.get_mobile_system_settings_rows());
}

#[test]
fn read_config_raw_missing_file_is_none() {
    let dir = std::env::temp_dir().join("polaris-profile-absent");
    assert!(read_config_raw(&dir).is_none());
}
