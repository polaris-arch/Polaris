//! Platform-owned preferences for the installed Slint desktop host.

use serde_json::Value;

use super::desktop::graphics::GraphicsPreferences;
use crate::commands::config::patch_runtime_app_preference;
use crate::runtime::AppRuntime;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UpdateChannel {
    Stable,
    Prerelease,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Preferences {
    pub(crate) desktop_notifications: bool,
    pub(crate) keep_tray_warm: bool,
    pub(crate) remember_window_size: bool,
    pub(crate) minimize_to_tray: bool,
    pub(crate) auto_lightweight_mode: bool,
    pub(crate) graphics: GraphicsPreferences,
    pub(crate) silent_start: bool,
    pub(crate) auto_connect: bool,
    pub(crate) check_updates_on_start: bool,
    pub(crate) download_updates: bool,
    pub(crate) update_channel: UpdateChannel,
}

pub(crate) fn read(runtime: &AppRuntime) -> Result<Preferences, String> {
    runtime
        .config()
        .with_current(|config| {
            let flag = |key: &str, default| config[key].as_bool().unwrap_or(default);
            Preferences {
                desktop_notifications: flag("desktopNotifications", true),
                keep_tray_warm: flag("keepTrayMenuWarm", true),
                remember_window_size: flag("rememberWindowSize", true),
                minimize_to_tray: flag("minimizeToTray", true),
                auto_lightweight_mode: flag("autoLightweightMode", false),
                graphics: GraphicsPreferences::from_config(config),
                silent_start: flag("silentStart", false),
                auto_connect: flag("autoConnect", false),
                check_updates_on_start: flag("autoCheckUpdate", true),
                download_updates: flag("autoDownloadUpdate", false),
                update_channel: if crate::commands::updater::app_update_channel_is_prerelease(
                    config,
                ) {
                    UpdateChannel::Prerelease
                } else {
                    UpdateChannel::Stable
                },
            }
        })
        .map_err(|error| error.to_string())
}

pub(crate) enum Preference {
    DesktopNotifications(bool),
    KeepTrayWarm(bool),
    RememberWindowSize(bool),
    MinimizeToTray(bool),
    AutoLightweightMode(bool),
    HardwareAcceleration(bool),
    WindowEffects(bool),
    SilentStart(bool),
    AutoConnect(bool),
    CheckUpdatesOnStart(bool),
    DownloadUpdates(bool),
    UpdateChannel(UpdateChannel),
}

pub(crate) async fn set(runtime: &AppRuntime, preference: Preference) -> Result<(), String> {
    let (key, value): (_, Value) = match preference {
        Preference::DesktopNotifications(enabled) => ("desktopNotifications", enabled.into()),
        Preference::KeepTrayWarm(enabled) => ("keepTrayMenuWarm", enabled.into()),
        Preference::RememberWindowSize(enabled) => ("rememberWindowSize", enabled.into()),
        Preference::MinimizeToTray(enabled) => ("minimizeToTray", enabled.into()),
        Preference::AutoLightweightMode(enabled) => ("autoLightweightMode", enabled.into()),
        Preference::HardwareAcceleration(enabled) => ("hardwareAcceleration", enabled.into()),
        Preference::WindowEffects(enabled) => ("windowEffects", enabled.into()),
        Preference::SilentStart(enabled) => ("silentStart", enabled.into()),
        Preference::AutoConnect(enabled) => ("autoConnect", enabled.into()),
        Preference::CheckUpdatesOnStart(enabled) => ("autoCheckUpdate", enabled.into()),
        Preference::DownloadUpdates(enabled) => ("autoDownloadUpdate", enabled.into()),
        Preference::UpdateChannel(channel) => (
            "appUpdateChannel",
            match channel {
                UpdateChannel::Stable => "stable",
                UpdateChannel::Prerelease => "prerelease",
            }
            .into(),
        ),
    };
    persist(runtime, key, value).await
}

async fn persist(runtime: &AppRuntime, key: &'static str, value: Value) -> Result<(), String> {
    let response = patch_runtime_app_preference(runtime, key, value).await;
    if response.success {
        Ok(())
    } else {
        Err(response
            .error
            .unwrap_or_else(|| "application preference was not saved".into()))
    }
}

static AUTOSTART: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) async fn lock_autostart() -> tokio::sync::MutexGuard<'static, ()> {
    AUTOSTART.lock().await
}

pub(crate) struct UninstallAutostart;

impl crate::runtime::uninstall::AutostartOps for UninstallAutostart {
    fn is_enabled(&self) -> Result<bool, String> {
        launch_agent()?
            .is_enabled()
            .map_err(|error| error.to_string())
    }

    fn disable(&self) -> Result<(), String> {
        launch_agent()?.disable().map_err(|error| error.to_string())
    }
}

fn launch_agent() -> Result<auto_launch::AutoLaunch, String> {
    use auto_launch::AutoLaunchBuilder;

    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    #[cfg(target_os = "macos")]
    let exe = exe.canonicalize().map_err(|error| error.to_string())?;
    #[cfg(target_os = "linux")]
    let exe = std::env::var("APPIMAGE")
        .ok()
        .map(std::path::PathBuf::from)
        .unwrap_or(exe);
    let mut builder = AutoLaunchBuilder::new();
    builder
        .set_app_name("Polaris")
        .set_app_path(&exe.display().to_string())
        .set_args(&["--autostart"]);
    #[cfg(target_os = "macos")]
    builder.set_macos_launch_mode(auto_launch::MacOSLaunchMode::LaunchAgent);
    builder.build().map_err(|error| error.to_string())
}

pub(crate) async fn read_autostart() -> Result<bool, String> {
    let _serial = AUTOSTART.lock().await;
    tokio::task::spawn_blocking(|| {
        launch_agent()?
            .is_enabled()
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

pub(crate) struct AutostartReceipt {
    pub(crate) enabled: Option<bool>,
    pub(crate) error: Option<String>,
}

pub(crate) async fn set_autostart(runtime: &AppRuntime, enabled: bool) -> AutostartReceipt {
    let _serial = AUTOSTART.lock().await;
    let result = tokio::task::spawn_blocking(move || {
        let agent = launch_agent()?;
        let action = if enabled {
            agent.enable()
        } else {
            agent.disable()
        }
        .map_err(|error| error.to_string());
        let observed = agent.is_enabled().map_err(|error| error.to_string());
        Ok::<_, String>((action, observed))
    })
    .await
    .map_err(|error| error.to_string())
    .and_then(|result| result);
    let (action, observed) = match result {
        Ok(result) => result,
        Err(error) => {
            return AutostartReceipt {
                enabled: None,
                error: Some(error),
            }
        }
    };
    let enabled = observed.as_ref().ok().copied();
    let error = match (action, observed) {
        (Err(error), _) | (Ok(()), Err(error)) => Some(error),
        (Ok(()), Ok(actual)) => persist(runtime, "autoStart", actual.into()).await.err(),
    };
    AutostartReceipt { enabled, error }
}

pub(crate) enum AboutLink {
    Releases,
    Issues,
    License,
    Notice,
}

pub(crate) fn open(link: AboutLink) -> Result<(), String> {
    let path = match link {
        AboutLink::Releases => "releases",
        AboutLink::Issues => "issues",
        AboutLink::License => "blob/polaris-main/LICENSE",
        AboutLink::Notice => "blob/polaris-main/NOTICE",
    };
    let (owner, project) = polaris_updater::github::APP_UPDATE_REPO;
    ::open::that_detached(format!("https://github.com/{owner}/{project}/{path}"))
        .map_err(|error| error.to_string())
}

mod geometry;
pub(crate) use geometry::{WindowGeometry, WindowWrites};

mod about_uninstall;
pub(crate) use about_uninstall::UninstallView;
mod helper;
pub(crate) use helper::HelperView;
mod presentation;
pub(crate) use presentation::DesktopSettingsView;

mod core_info;
mod update_transfer;

fn locale_text(lang: crate::i18n::Lang, key: &str) -> &'static str {
    key.split('.')
        .fold(super::locale_catalog(lang), |locale, part| &locale[part])
        .as_str()
        .unwrap_or_default()
}
