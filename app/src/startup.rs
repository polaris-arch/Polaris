//! Application bootstrap state and pure startup/window policy helpers.

use polaris_application_ui::desktop_cli::{desktop_cli_query, DesktopCliQuery};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum StartupAction {
    Version,
    Help,
    HeadlessExit,
    Run { hidden: bool },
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

#[cfg(test)]
mod tests;
