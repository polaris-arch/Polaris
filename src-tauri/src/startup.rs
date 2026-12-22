//! Application bootstrap state and pure startup/window policy helpers.

use std::sync::atomic::AtomicBool;
#[cfg(all(desktop, not(target_os = "macos")))]
use std::sync::atomic::Ordering;

use tauri::Manager;

use crate::runtime::AppRuntime;

pub(crate) struct QuitState(pub(crate) AtomicBool);
pub(crate) struct LightweightState(pub(crate) AtomicBool);
#[cfg(mobile)]
pub(crate) struct RestartState(pub(crate) AtomicBool);

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupConfigFlags {
    pub hardware_acceleration: bool,
    pub window_effects: bool,
    pub remember_window_size: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum StartupAction {
    Version,
    Help,
    HeadlessExit,
    Run { hidden: bool },
}

/// Informational CLI requests never select a profile or construct a desktop host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopCliQuery {
    Version,
    Help,
}

/// Both launchers answer these queries before loading the native UI or an executor.
pub fn desktop_cli_query<S: AsRef<std::ffi::OsStr>>(args: &[S]) -> Option<DesktopCliQuery> {
    let has = |flags: &[&str]| {
        args.iter()
            .any(|argument| flags.iter().any(|flag| argument.as_ref() == std::ffi::OsStr::new(flag)))
    };
    if has(&["-V", "--version"]) {
        Some(DesktopCliQuery::Version)
    } else if has(&["-h", "--help"]) {
        Some(DesktopCliQuery::Help)
    } else {
        None
    }
}

/// Product version, not the isolated launcher's own package version.
pub fn desktop_cli_version_line() -> &'static str {
    concat!("Polaris ", env!("CARGO_PKG_VERSION"))
}

pub(crate) fn resolve_startup(args: &[String], has_display: bool) -> StartupAction {
    match desktop_cli_query(args) {
        Some(DesktopCliQuery::Version) => return StartupAction::Version,
        Some(DesktopCliQuery::Help) => return StartupAction::Help,
        None => {}
    }
    if !has_display {
        return StartupAction::HeadlessExit;
    }
    StartupAction::Run {
        hidden: args.iter().any(|argument| argument == "--hidden"),
    }
}

pub(crate) fn cli_help_text() -> String {
    format!(
        "{}\n\nUsage: polaris [options]\n  -V, --version   Show version and exit\n  -h, --help      Show this help and exit\n  --hidden        Start hidden to the system tray\n",
        desktop_cli_version_line()
    )
}

pub(crate) fn config_silent_start(raw: Option<&str>) -> bool {
    raw.and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok())
        .and_then(|v| v.get("silentStart").and_then(serde_json::Value::as_bool))
        .unwrap_or(false)
}

pub(crate) fn config_remember_window_size(raw: Option<&str>) -> bool {
    raw.and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok())
        .and_then(|v| {
            v.get("rememberWindowSize")
                .and_then(serde_json::Value::as_bool)
        })
        .unwrap_or(true)
}

#[cfg(all(desktop, not(target_os = "macos")))]
pub(crate) fn commit_maximized_observation(state: &AtomicBool, current: bool) -> bool {
    state.swap(current, Ordering::SeqCst) != current
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CloseAction {
    AllowClose,
    EnterLightweight,
    QuitApp,
}

pub(crate) fn resolve_close_action(
    quitting: bool,
    tray_present: bool,
    minimize_to_tray: bool,
) -> CloseAction {
    if quitting {
        return CloseAction::AllowClose;
    }
    if minimize_to_tray && tray_present {
        return CloseAction::EnterLightweight;
    }
    CloseAction::QuitApp
}

pub(crate) fn config_minimize_to_tray(app: &tauri::AppHandle) -> bool {
    app.try_state::<AppRuntime>()
        .and_then(|rt| rt.config().load_full().ok())
        .and_then(|v| v.get("minimizeToTray").and_then(serde_json::Value::as_bool))
        .unwrap_or(true)
}

pub(crate) fn refresh_stats_visibility(app: &tauri::AppHandle) {
    if let Some(rt) = app.try_state::<AppRuntime>() {
        rt.stats().refresh_window_visible(app);
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn set_macos_dock_visible(app: &tauri::AppHandle, visible: bool) {
    if let Err(e) = app.set_dock_visibility(visible) {
        log::warn!("macOS Dock 图标显隐切换失败（visible={visible}，非致命）：{e}");
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn set_macos_dock_visible(_app: &tauri::AppHandle, _visible: bool) {}

#[cfg(test)]
mod tests;
