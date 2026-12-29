//! Slint renders saved preferences, OS observations and action receipts.

use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use polaris_slint_desktop_surface::pages::DesktopSettingsIntent;
use polaris_slint_desktop_surface::{
    ApplicationPage, Dashboard, DesktopGraphicsSettings, DesktopSettingsAction as Action,
    DesktopSettingsModel, DesktopSettingsToggle,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use tokio::runtime::Handle;

use super::about_uninstall;
use super::update_transfer::UpdateView;
use super::{open, read, read_autostart, set, set_autostart, AboutLink, Preference, Preferences};
use crate::commands::config::{
    read_core_log_settings, set_runtime_core_log_file_disabled, CoreLogSettings, CoreLogStamp,
};
use crate::i18n::{self, Lang};
use crate::runtime::AppRuntime;
use crate::slint_extras::update_popup::PopupHost;
use crate::slint_host::desktop::graphics::GraphicsStartup;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Route {
    #[default]
    Closed,
    Preferences,
    Update,
    About,
}

fn route(ui: &Dashboard) -> Route {
    if ui.get_privacy_covered() || ui.get_viewport().mobile {
        return Route::Closed;
    }
    match ui.get_page() {
        ApplicationPage::Settings
            if !ui.get_network_settings_open() && !ui.get_backup_settings_open() =>
        {
            Route::Preferences
        }
        ApplicationPage::Update => Route::Update,
        ApplicationPage::About => Route::About,
        _ => Route::Closed,
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum AutoStart {
    #[default]
    Reading,
    Unavailable,
    Observed(bool),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Failure {
    Save,
    WritePending,
    AutoStart,
    OpenLink,
    Restart,
}

#[derive(Default)]
struct State {
    route: Route,
    auto_start: AutoStart,
    auto_start_revision: u64,
    busy: bool,
    feedback: Option<Failure>,
    review_graphics_restart: bool,
}

#[derive(Eq, PartialEq)]
struct Snapshot {
    lang: Lang,
    preferences: Option<Preferences>,
    core_log: Option<CoreLogSettings>,
    auto_start: AutoStart,
    busy: bool,
    feedback: Option<Failure>,
    graphics: GraphicsStartup,
    review_graphics_restart: bool,
    proxy_running: bool,
    uninstall: about_uninstall::State,
    helper_revision: u64,
}

pub(crate) struct DesktopSettingsView {
    product: crate::slint_host::desktop::Product,
    owner: Arc<AppRuntime>,
    executor: Handle,
    state: Arc<Mutex<State>>,
    shown: RefCell<Option<Snapshot>>,
    update: UpdateView,
    uninstall_cache_dir: std::path::PathBuf,
}

impl DesktopSettingsView {
    pub(crate) fn new(product: crate::slint_host::desktop::Product, popup: Arc<PopupHost>) -> Self {
        Self {
            uninstall_cache_dir: popup.app_cache_dir.clone(),
            owner: product.runtime.clone(),
            update: UpdateView::new(
                popup,
                product.runtime.clone(),
                product.executor.clone(),
                product.helper_settings.clone(),
            ),
            executor: product.executor.clone(),
            product,
            state: Arc::new(Mutex::new(State::default())),
            shown: RefCell::default(),
        }
    }

    pub(crate) fn refresh(&self, ui: &Dashboard) {
        if !ui.get_desktop_settings_enabled() {
            ui.set_desktop_settings_enabled(true);
        }
        let route = route(ui);
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let entering_preferences = state.route != Route::Preferences && route == Route::Preferences;
        if state.route != route {
            state.feedback = None;
            state.review_graphics_restart = false;
        }
        state.route = route;
        drop(state);
        if route != Route::About {
            self.product.uninstall.snapshot(false);
        }
        if route == Route::Closed {
            self.product.helper_settings.revision(false);
        }
        if entering_preferences {
            self.request_autostart_read();
        }
        self.project(ui, route);
        self.project_update_banner(ui);
        self.update.project(
            ui,
            route == Route::Update,
            i18n::runtime_lang(Some(&self.owner)),
        );
    }

    fn offered_update(&self) -> Option<(bool, String)> {
        let (testing, version) = self.owner.updater().startup_update()?;
        let prefs = read(&self.owner).ok()?;
        (prefs.check_updates_on_start
            && testing == (prefs.update_channel == super::UpdateChannel::Prerelease))
            .then_some((testing, version))
    }

    fn project_update_banner(&self, ui: &Dashboard) {
        let old = ui.get_desktop_update_banner();
        let Some((_, version)) = self.offered_update() else {
            if !old.version.is_empty() {
                ui.set_desktop_update_banner(Default::default());
            }
            return;
        };
        let lang = i18n::runtime_lang(Some(&self.owner));
        let text = |key| super::locale_text(lang, key);
        let next = polaris_slint_desktop_surface::DesktopUpdateBanner {
            title: text("settings.update.bannerTitle")
                .replace("{{version}}", &version)
                .into(),
            version: version.into(),
            open: text("settings.update.bannerAction").into(),
            skip: text("settings.update.bannerSkip").into(),
            dismiss: text("settings.update.bannerDismiss").into(),
        };
        if old != next {
            ui.set_desktop_update_banner(next);
        }
    }

    fn project(&self, ui: &Dashboard, route: Route) {
        if route == Route::Closed {
            return;
        }
        let Ok(state) = self.state.lock() else { return };
        let core_log = if route == Route::Preferences {
            CoreLogStamp::current(&self.owner).and_then(|stamp| {
                self.shown
                    .borrow()
                    .as_ref()
                    .and_then(|snapshot| snapshot.core_log)
                    .filter(|log| log.stamp == stamp)
                    .or_else(|| read_core_log_settings(&self.owner))
            })
        } else {
            None
        };
        let next = Snapshot {
            lang: i18n::runtime_lang(Some(&self.owner)),
            preferences: read(&self.owner).ok(),
            core_log,
            auto_start: state.auto_start,
            busy: state.busy,
            feedback: state.feedback,
            graphics: self.product.graphics,
            review_graphics_restart: state.review_graphics_restart,
            proxy_running: self.owner.proxy().status().running,
            uninstall: self.product.uninstall.snapshot(route == Route::About),
            helper_revision: self
                .product
                .helper_settings
                .revision(route == Route::Preferences),
        };
        drop(state);
        if self.shown.borrow().as_ref() != Some(&next) {
            let mut settings = model(&next);
            settings.helper = self
                .product
                .helper_settings
                .model(next.lang, self.owner.helper.platform());
            // Retire a completed check only when the saved selection changes.
            if ui.get_desktop_preferences().channel != settings.channel {
                ui.set_update(polaris_slint_desktop_surface::PageData {
                    status: polaris_slint_desktop_surface::PageStatus::Ready,
                    ..Default::default()
                });
            }
            ui.set_desktop_preferences(settings);
            self.shown.replace(Some(next));
        }
    }

    fn request_autostart_read(&self) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        state.auto_start_revision = state.auto_start_revision.wrapping_add(1);
        state.auto_start = AutoStart::Reading;
        let revision = state.auto_start_revision;
        drop(state);
        let state = self.state.clone();
        drop(self.executor.spawn(async move {
            let observation = match read_autostart().await {
                Ok(enabled) => AutoStart::Observed(enabled),
                Err(error) => {
                    log::warn!("desktop autostart status unavailable: {error}");
                    AutoStart::Unavailable
                }
            };
            if let Ok(mut state) = state.lock() {
                if state.auto_start_revision == revision {
                    state.auto_start = observation;
                }
            }
        }));
    }

    pub(crate) fn intent(&self, ui: &Dashboard, intent: DesktopSettingsIntent) {
        use Action::*;
        let active = route(ui);
        let (target, operation) = match intent.action {
            DismissUpdateBanner | SkipUpdateBanner => {
                let Some((prerelease, version)) = self.offered_update() else {
                    return;
                };
                if intent.text != version {
                    return;
                }
                if intent.action == DismissUpdateBanner {
                    self.owner.updater().dismiss_startup_update(&version);
                } else if !ui.get_desktop_banner_saving() {
                    ui.set_desktop_banner_saving(true);
                    let runtime = self.owner.clone();
                    let weak = ui.as_weak();
                    drop(self.executor.spawn_blocking(move || {
                        let reply = crate::commands::updater::skip_app_update(&runtime, &version);
                        if reply.success {
                            if let Err(error) = runtime
                                .updater()
                                .dismiss_update_reminder(prerelease, &version)
                            {
                                log::warn!("could not close the skipped update reminder: {error}");
                            }
                        }
                        let _ = weak.upgrade_in_event_loop(move |ui| {
                            ui.set_desktop_banner_saving(false);
                            if !reply.success && ui.get_desktop_update_banner().version == version {
                                let lang = i18n::runtime_lang(Some(&runtime));
                                ui.set_action_feedback(
                                    super::locale_text(
                                        lang,
                                        "mobileSettings.update.skipFailedPlain",
                                    )
                                    .into(),
                                );
                            }
                        });
                    }));
                }
                return;
            }
            Notifications => (
                Route::Preferences,
                Operation::Save(Preference::DesktopNotifications(intent.enabled)),
            ),
            KeepTrayWarm if cfg!(any(target_os = "macos", windows)) => (
                Route::Preferences,
                Operation::Save(Preference::KeepTrayWarm(intent.enabled)),
            ),
            KeepTrayWarm => return,
            RememberWindow => (
                Route::Preferences,
                Operation::Save(Preference::RememberWindowSize(intent.enabled)),
            ),
            CloseBehavior => (
                Route::Preferences,
                Operation::Save(Preference::MinimizeToTray(intent.enabled)),
            ),
            AutoLightweight => (
                Route::Preferences,
                Operation::Save(Preference::AutoLightweightMode(intent.enabled)),
            ),
            HardwareAcceleration if self.product.graphics.supports_acceleration => (
                Route::Preferences,
                Operation::Save(Preference::HardwareAcceleration(intent.enabled)),
            ),
            WindowEffects if self.product.graphics.supports_material => (
                Route::Preferences,
                Operation::Save(Preference::WindowEffects(intent.enabled)),
            ),
            HardwareAcceleration | WindowEffects => return,
            ReviewGraphicsRestart | LaterGraphicsRestart if active == Route::Preferences => {
                let Ok(mut state) = self.state.lock() else {
                    return;
                };
                if state.busy {
                    return;
                }
                state.review_graphics_restart =
                    matches!(intent.action, ReviewGraphicsRestart) && self.has_graphics_changes();
                drop(state);
                self.project(ui, active);
                return;
            }
            ReviewGraphicsRestart | LaterGraphicsRestart => return,
            ConfirmGraphicsRestart => (Route::Preferences, Operation::RestartGraphics),
            SilentStart => (
                Route::Preferences,
                Operation::Save(Preference::SilentStart(intent.enabled)),
            ),
            AutoConnect => (
                Route::Preferences,
                Operation::Save(Preference::AutoConnect(intent.enabled)),
            ),
            DisableLogFile => {
                let Some(log) = self
                    .shown
                    .borrow()
                    .as_ref()
                    .and_then(|snapshot| snapshot.core_log)
                    .filter(|log| log.editable && log.disabled != intent.enabled)
                else {
                    return;
                };
                (
                    Route::Preferences,
                    Operation::SetCoreLogFile {
                        disabled: intent.enabled,
                        stamp: log.stamp,
                    },
                )
            }
            AutoStart => (
                Route::Preferences,
                Operation::ChangeAutostart(intent.enabled),
            ),
            RetryAutoStart if active == Route::Preferences => {
                self.request_autostart_read();
                self.project(ui, active);
                return;
            }
            RetryAutoStart => return,
            CheckUpdatesOnStart => (
                Route::Preferences,
                Operation::Save(Preference::CheckUpdatesOnStart(intent.enabled)),
            ),
            DownloadUpdates => (
                Route::Update,
                Operation::Save(Preference::DownloadUpdates(intent.enabled)),
            ),
            UpdateChannel => (
                Route::Update,
                Operation::Save(Preference::UpdateChannel(if intent.enabled {
                    super::UpdateChannel::Prerelease
                } else {
                    super::UpdateChannel::Stable
                })),
            ),
            InstallUpdate
            | ConfirmInstall
            | CancelInstall
            | ClearManualHandoff
            | UpdateReleases
            | RedownloadCurrent
            | DownloadOfferedUpdate
            | ToggleUpdateProgress
            | CopyCoreDiagnostics => {
                if active == Route::Update {
                    self.update
                        .intent(ui, intent, ui.get_desktop_preferences().channel == 1);
                    self.update
                        .project(ui, true, i18n::runtime_lang(Some(&self.owner)));
                }
                return;
            }
            Releases => (Route::About, Operation::Open(AboutLink::Releases)),
            Issues => (Route::About, Operation::Open(AboutLink::Issues)),
            License => (Route::About, Operation::Open(AboutLink::License)),
            Notice => (Route::About, Operation::Open(AboutLink::Notice)),
            Uninstall => {
                if active == Route::About && self.state.lock().is_ok_and(|state| !state.busy) {
                    self.product
                        .uninstall
                        .press(&self.product, self.uninstall_cache_dir.clone());
                    self.project(ui, active);
                }
                return;
            }
            ViewHelperLogs | OpenHelperUpdate => {
                if active == Route::Preferences && ui.get_desktop_preferences().helper.visible {
                    self.product
                        .helper_settings
                        .intent(ui, &self.product, CloseHelper);
                    ui.set_page(if intent.action == ViewHelperLogs {
                        ApplicationPage::Logs
                    } else {
                        ApplicationPage::Update
                    });
                }
                return;
            }
            OpenHelper
            | CloseHelper
            | ReadHelper
            | InstallHelper
            | RepairHelper
            | ReviewHelperMigration
            | ConfirmHelperMigration
            | CancelHelperMigration
            | UninstallHelper
            | CopyHelperDiagnostics
            | CopyHelperLoginItems => {
                if active == Route::Preferences {
                    self.product
                        .helper_settings
                        .intent(ui, &self.product, intent.action);
                    self.project(ui, active);
                }
                return;
            }
        };
        if active != target {
            return;
        }
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if state.busy
            || (matches!(operation, Operation::ChangeAutostart(_))
                && !matches!(state.auto_start, self::AutoStart::Observed(_)))
        {
            return;
        }
        if matches!(operation, Operation::RestartGraphics)
            && (!state.review_graphics_restart || !self.has_graphics_changes())
        {
            return;
        }
        if matches!(operation, Operation::ChangeAutostart(_)) {
            state.auto_start_revision = state.auto_start_revision.wrapping_add(1);
        }
        state.busy = true;
        state.feedback = None;
        let revision = state.auto_start_revision;
        drop(state);
        self.project(ui, active);
        let product = self.product.clone();
        let state = self.state.clone();
        let opens_review = matches!(
            &operation,
            Operation::Save(Preference::HardwareAcceleration(_) | Preference::WindowEffects(_))
        );
        drop(self.executor.spawn(async move {
            let (feedback, observation) = perform(&product, operation).await;
            if let Ok(mut state) = state.lock() {
                state.busy = false;
                if state.route == target {
                    state.feedback = feedback;
                    if opens_review && feedback.is_none() {
                        state.review_graphics_restart = true;
                    }
                }
                if let Some(observation) =
                    observation.filter(|_| state.auto_start_revision == revision)
                {
                    state.auto_start = observation;
                }
            }
        }));
    }

    fn has_graphics_changes(&self) -> bool {
        read(&self.owner)
            .is_ok_and(|saved| self.product.graphics.pending(saved.graphics) != (false, false))
    }
}

enum Operation {
    Save(Preference),
    SetCoreLogFile { disabled: bool, stamp: CoreLogStamp },
    RestartGraphics,
    ChangeAutostart(bool),
    Open(AboutLink),
}

async fn perform(
    product: &crate::slint_host::desktop::Product,
    operation: Operation,
) -> (Option<Failure>, Option<AutoStart>) {
    let owner = &product.runtime;
    match operation {
        Operation::RestartGraphics => {
            // Revalidate saved changes and privacy before entering the existing process exit owner.
            let allowed =
                crate::commands::config::project_unlocked_ui_view(|| Ok::<_, ()>(read(owner).ok()))
                    .ok()
                    .flatten()
                    .is_some_and(|saved| {
                        product.graphics.pending(saved.graphics) != (false, false)
                    });
            let failure = if allowed {
                product
                    .restart()
                    .await
                    .err()
                    .map(|error| report(Failure::Restart, error))
            } else {
                None
            };
            (failure, None)
        }
        Operation::Save(preference) => (
            set(owner, preference)
                .await
                .err()
                .map(|error| report(Failure::Save, error)),
            None,
        ),
        Operation::SetCoreLogFile { disabled, stamp } => {
            let failure = set_runtime_core_log_file_disabled(owner, disabled, stamp)
                .await
                .err()
                .map(|code| {
                    if code == "CONFIG_WRITE_PENDING" {
                        Failure::WritePending
                    } else {
                        report(Failure::Save, code.to_owned())
                    }
                });
            (failure, None)
        }
        Operation::ChangeAutostart(enabled) => {
            let receipt = set_autostart(owner, enabled).await;
            let failure = receipt.error.map(|error| report(Failure::AutoStart, error));
            (
                failure,
                Some(
                    receipt
                        .enabled
                        .map_or(AutoStart::Unavailable, AutoStart::Observed),
                ),
            )
        }
        Operation::Open(link) => {
            let result = tokio::task::spawn_blocking(move || open(link))
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result);
            (
                result.err().map(|error| report(Failure::OpenLink, error)),
                None,
            )
        }
    }
}

fn report(failure: Failure, error: String) -> Failure {
    log::warn!("desktop setting action failed ({failure:?}): {error}");
    failure
}

fn model(snapshot: &Snapshot) -> DesktopSettingsModel {
    use Action::*;
    let text = |key: &str| -> slint::SharedString { super::locale_text(snapshot.lang, key).into() };
    let item = |action, label, detail: Option<&str>, checked| DesktopSettingsToggle {
        action,
        label: text(label),
        detail: detail.map_or_else(Default::default, &text),
        checked,
        disabled: false,
    };
    let mut display = Vec::new();
    let mut general = Vec::new();
    let mut privacy = Vec::new();
    let mut update = Vec::new();
    if let Some(config) = &snapshot.preferences {
        display.extend([
            item(
                RememberWindow,
                "settings.general.rememberWindowSize",
                Some("settings.general.rememberWindowSizeDesc"),
                config.remember_window_size,
            ),
            item(
                Notifications,
                "settings.general.desktopNotifications",
                Some("settings.general.desktopNotificationsDesc"),
                config.desktop_notifications,
            ),
            item(
                AutoLightweight,
                "settings.general.autoLightweightMode",
                Some("settings.general.autoLightweightModeDesc"),
                config.auto_lightweight_mode,
            ),
        ]);
        if cfg!(any(target_os = "macos", windows)) {
            display.push(item(
                KeepTrayWarm,
                "settings.general.keepTrayMenuWarm",
                Some("settings.general.keepTrayMenuWarmDesc"),
                config.keep_tray_warm,
            ));
        }
        general.extend([
            item(
                SilentStart,
                "settings.general.silentStart",
                Some("settings.general.silentStartDesc"),
                config.silent_start,
            ),
            item(
                AutoConnect,
                "settings.general.autoConnect",
                Some("settings.general.autoConnectDesc"),
                config.auto_connect,
            ),
            item(
                CheckUpdatesOnStart,
                "settings.general.autoCheckUpdate",
                Some("settings.general.autoCheckUpdateDesc"),
                config.check_updates_on_start,
            ),
        ]);
        if let Some(log) = snapshot.core_log {
            let mut setting = item(
                DisableLogFile,
                "settings.advanced.disableLogFile",
                Some("settings.advanced.disableLogFileDescFull"),
                log.disabled,
            );
            setting.disabled = !log.editable;
            privacy.push(setting);
        }
        update.push(item(
            DownloadUpdates,
            "settings.update.autoDownloadApp",
            Some(if config.download_updates {
                "settings.update.autoDownloadAppDesc"
            } else {
                "settings.update.autoDownloadAppDescOff"
            }),
            config.download_updates,
        ));
    }
    DesktopSettingsModel {
        ready: snapshot.preferences.is_some(),
        busy: snapshot.busy,
        startup_title: text("settings.general.groupStartup"),
        privacy_title: text("settings.general.groupPrivacy"),
        window_title: text("settings.display.groupWindowNotify"),
        general_choices: ModelRc::new(VecModel::from(general)),
        privacy_choices: ModelRc::new(VecModel::from(privacy)),
        display_choices: ModelRc::new(VecModel::from(display)),
        close_behavior_label: text("settings.display.closeBehavior"),
        close_behavior_detail: text("settings.display.closeBehaviorDesc"),
        close_behavior_choices: ModelRc::new(VecModel::from(vec![
            text("settings.display.closeToTray"),
            text("settings.display.closeQuit"),
        ])),
        close_behavior: i32::from(
            snapshot
                .preferences
                .as_ref()
                .is_some_and(|config| !config.minimize_to_tray),
        ),
        update_choices: ModelRc::new(VecModel::from(update)),
        graphics: graphics_model(snapshot),
        helper: Default::default(),
        auto_start_status: match snapshot.auto_start {
            self::AutoStart::Reading => -2,
            self::AutoStart::Unavailable => -1,
            self::AutoStart::Observed(enabled) => i32::from(enabled),
        },
        auto_start_label: text("settings.general.autoStartTitle"),
        loading: text("common.loading"),
        unavailable: text("common.unknown"),
        retry: text("common.retry"),
        update_heading: text("settings.nav.update"),
        app_version_heading: text("settings.update.appVersionCard"),
        check_update: text("settings.about.checkUpdate"),
        reinstall_current: text("settings.update.reinstallCurrent"),
        reinstall_tip: text("settings.update.reinstallCurrentTip"),
        channel_label: text("settings.update.appChannel"),
        channels: ModelRc::new(VecModel::from(vec![
            text("settings.update.appChannelStable"),
            text("settings.update.appChannelPrerelease"),
        ])),
        channel: i32::from(
            snapshot
                .preferences
                .as_ref()
                .is_some_and(|config| config.update_channel == super::UpdateChannel::Prerelease),
        ),
        version: format!("Polaris {}", env!("CARGO_PKG_VERSION")).into(),
        about_intro: text("settings.about.intro"),
        about_privacy: text("settings.about.noTelemetry"),
        about_links: ModelRc::new(VecModel::from(vec![
            item(Releases, "settings.about.releases", None, false),
            item(Issues, "settings.about.reportIssue", None, false),
            item(License, "settings.about.license", None, false),
            item(Notice, "settings.about.notice", None, false),
        ])),
        uninstall: about_uninstall::model(&snapshot.uninstall, snapshot.lang),
        feedback: snapshot
            .feedback
            .map(|failure| {
                text(match failure {
                    Failure::Save => "common.saveFailed",
                    Failure::WritePending => "home.pendingBarConfigOnly",
                    Failure::AutoStart => "errors.operationFailed",
                    Failure::OpenLink => "settings.about.openExternalFail",
                    Failure::Restart => "settings.restartApp.failed",
                })
            })
            .unwrap_or_default(),
    }
}

fn graphics_model(snapshot: &Snapshot) -> DesktopGraphicsSettings {
    let text = |key| super::locale_text(snapshot.lang, key);
    let mut model = DesktopGraphicsSettings::default();
    let Some(saved) = snapshot
        .preferences
        .as_ref()
        .map(|preferences| preferences.graphics)
    else {
        return model;
    };
    let (hardware_changed, effects_changed) = snapshot.graphics.pending(saved);
    let mut choices = Vec::new();
    let hardware_label = text("settings.general.hardwareAcceleration");
    let effects_label = text("settings.general.windowEffects");
    if snapshot.graphics.supports_acceleration {
        choices.push(DesktopSettingsToggle {
            action: Action::HardwareAcceleration,
            label: hardware_label.into(),
            detail: text("settings.general.hardwareAccelerationDesc").into(),
            checked: saved.hardware_acceleration,
            disabled: false,
        });
    }
    if snapshot.graphics.supports_material {
        choices.push(DesktopSettingsToggle {
            action: Action::WindowEffects,
            label: effects_label.into(),
            detail: text(if cfg!(target_os = "windows") {
                "settings.general.windowEffectsDescWin"
            } else {
                "settings.general.windowEffectsDescMac"
            })
            .into(),
            checked: saved.window_effects,
            disabled: false,
        });
    }
    model.title = text("settings.general.groupGraphics").into();
    model.choices = ModelRc::new(VecModel::from(choices));
    model.restart_pending = hardware_changed || effects_changed;
    model.reviewing = model.restart_pending && snapshot.review_graphics_restart;
    if model.restart_pending {
        let modified = match (hardware_changed, effects_changed) {
            (true, true) => format!("{hardware_label}, {effects_label}"),
            (true, false) => hardware_label.into(),
            _ => effects_label.into(),
        };
        let mut detail = text("settings.restartApp.message").replace("{{items}}", &modified);
        detail.push('\n');
        detail.push_str(text("settings.restartApp.persistNote"));
        if snapshot.proxy_running {
            detail.push('\n');
            detail.push_str(text("settings.restartApp.proxyNote"));
        }
        model.restart_title = text("settings.restartApp.title").into();
        model.restart_detail = detail.into();
        model.confirm = text("settings.restartApp.confirm").into();
        model.later = text("settings.restartApp.later").into();
    }
    model
}
