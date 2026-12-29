//! Project existing update progress and admit explicit installation gestures.

use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use polaris_slint_desktop_surface::pages::DesktopSettingsIntent;
use polaris_slint_desktop_surface::{Dashboard, DesktopSettingsAction, DesktopUpdateTransfer};
use polaris_updater::progress::ProgressDisplayPhase;
use serde_json::Value;
use tokio::runtime::Handle;

use crate::commands::updater;
use crate::i18n::Lang;
use crate::response::ApiResponse;
use crate::runtime::AppRuntime;
use crate::slint_extras::{
    update_install::{CurrentDownload, InstallOffer, Transfer},
    update_popup::PopupHost,
};
use crate::tray::TrayUpdateCheckReceipt;

use super::{core_info::CoreInfoView, locale_text, open, AboutLink, HelperView};

#[derive(Clone)]
struct Confirmation {
    offer: InstallOffer,
    advisory: String,
    program_dir: String,
}

#[derive(Clone, Default)]
enum Outcome {
    #[default]
    Empty,
    Confirm(Confirmation),
    ManualOpened,
    Checked {
        prerelease: bool,
        failed: bool,
    },
    Message(&'static str),
    Failure(&'static str),
}

#[derive(Default)]
struct State {
    active: bool,
    busy: bool,
    progress_hidden: bool,
    outcome: Outcome,
}

pub(super) struct UpdateView {
    popup: Arc<PopupHost>,
    executor: Handle,
    state: Arc<Mutex<State>>,
    shown: RefCell<Option<Transfer>>,
    core: CoreInfoView,
    helper: HelperView,
}

impl UpdateView {
    pub(super) fn new(
        popup: Arc<PopupHost>,
        owner: Arc<AppRuntime>,
        executor: Handle,
        helper: HelperView,
    ) -> Self {
        Self {
            popup,
            core: CoreInfoView::new(owner, executor.clone()),
            executor,
            helper,
            state: Default::default(),
            shown: RefCell::default(),
        }
    }

    pub(super) fn project(&self, ui: &Dashboard, active: bool, lang: Lang) {
        self.core.sync(active.then(|| self.helper.core_revision()));
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let changed = state.active != active;
        state.active = active;
        if !active {
            if changed {
                state.progress_hidden = false;
                if matches!(state.outcome, Outcome::Confirm(_)) {
                    state.outcome = Outcome::Empty;
                }
                self.shown.replace(None);
                ui.set_desktop_update_transfer(Default::default());
            }
            return;
        }
        let prerelease = ui.get_desktop_preferences().channel == 1;
        if matches!(state.outcome, Outcome::Checked { prerelease: checked, .. } if checked != prerelease)
        {
            state.outcome = Outcome::Empty;
        }
        let transfer = self.popup.read_transfer();
        let updated_package = self
            .shown
            .borrow()
            .as_ref()
            .is_some_and(|last| Some(last) != transfer.as_ref());
        if updated_package
            && !state.busy
            && matches!(transfer, Some(Transfer::Downloading { .. }))
            && matches!(
                state.outcome,
                Outcome::ManualOpened
                    | Outcome::Checked { .. }
                    | Outcome::Message(_)
                    | Outcome::Failure(_)
            )
        {
            state.outcome = Outcome::Empty;
        }
        let mut model = project_model(lang, transfer.as_ref(), state.busy, &state.outcome);
        let check_enabled = ui.get_update_check_enabled();
        let checking = !model.visible && !check_enabled;
        if checking {
            model.visible = true;
            model.status = locale_text(lang, "settings.about.checkingUpdate").into();
        }
        if checking || (model.download_active && matches!(state.outcome, Outcome::Empty)) {
            model.progress_toggle = locale_text(
                lang,
                if state.progress_hidden {
                    "settings.update.showProgress"
                } else {
                    "settings.update.hideProgress"
                },
            )
            .into();
            if state.progress_hidden {
                model.status = locale_text(lang, "settings.update.backgroundProgress").into();
                model.detail = Default::default();
                model.percentage = -1;
            }
        } else {
            state.progress_hidden = false;
        }
        model.core = self.core.model(lang);
        let transfer_failed = matches!(transfer, Some(Transfer::Failed));
        let show_download = !state.busy
            && (transfer.is_none() || transfer_failed)
            && matches!(state.outcome, Outcome::Empty | Outcome::Failure(_));
        drop(state);
        let previous = ui.get_desktop_update_transfer();
        if let (true, Some(runtime)) = (check_enabled, self.popup.runtime.upgrade()) {
            let updater = runtime.updater();
            let _ = updater.read_desktop_update_offer(prerelease, |version, info| {
                if show_download {
                    let retry = transfer_failed
                        && updater.progress_feed().receipt().is_some_and(|receipt| {
                            receipt.display().is_some_and(|frame| {
                                frame.phase == ProgressDisplayPhase::Failed
                                    && frame.version == Some(version)
                            })
                        });
                    if !model.visible || (transfer_failed && !retry) {
                        model.status = locale_text(lang, "settings.update.foundNew").into();
                        model.status_failed = false;
                        model.releases = Default::default();
                    }
                    model.visible = true;
                    model.detail = version.into();
                    model.detail_failed = false;
                    if has_release_digest(info) {
                        model.offered_version = version.into();
                        let label = if retry {
                            "common.retry"
                        } else {
                            "settings.update.download"
                        };
                        model.download = locale_text(lang, label).into();
                    } else {
                        let explanation = locale_text(lang, "settings.update.digestMissingBefore");
                        model.detail = format!("{version}\n{explanation}").into();
                        model.releases =
                            locale_text(lang, "mobileSettings.update.openReleases").into();
                    }
                }
                let Some(body) = info["releaseNotes"]
                    .as_str()
                    .filter(|body| !body.trim().is_empty())
                else {
                    return;
                };
                model.visible = true;
                let label = locale_text(lang, "settings.update.releaseNotes");
                model.release_notes_label = format!("{label} · {version}").into();
                model.release_notes = if previous.release_notes.as_str() == body {
                    previous.release_notes.clone()
                } else {
                    body.into()
                };
            });
        }
        self.shown.replace(transfer);
        if previous != model {
            ui.set_desktop_update_transfer(model);
        }
    }

    pub(super) fn intent(&self, ui: &Dashboard, intent: DesktopSettingsIntent, prerelease: bool) {
        use DesktopSettingsAction::*;
        let action = intent.action;
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if !state.active {
            return;
        }
        if action == ToggleUpdateProgress {
            state.progress_hidden = !state.progress_hidden;
            return;
        }
        if action == CopyCoreDiagnostics {
            drop(state);
            self.core.copy_diagnostics(ui, self.helper.core_revision());
            return;
        }
        if state.busy {
            return;
        }
        let operation = match action {
            InstallUpdate => match self.shown.borrow().as_ref() {
                Some(Transfer::Downloaded {
                    offer: Some(offer), ..
                }) => Operation::Install(offer.clone(), false),
                _ => return,
            },
            ConfirmInstall => match &state.outcome {
                Outcome::Confirm(confirmed) => Operation::Install(confirmed.offer.clone(), true),
                _ => return,
            },
            CancelInstall if matches!(state.outcome, Outcome::Confirm(_)) => {
                state.outcome = Outcome::Empty;
                return;
            }
            ClearManualHandoff
                if matches!(
                    self.shown.borrow().as_ref(),
                    Some(Transfer::ManualPending { .. })
                ) =>
            {
                Operation::ClearManual(prerelease)
            }
            UpdateReleases => Operation::OpenReleases,
            DownloadOfferedUpdate
                if matches!(self.shown.borrow().as_ref(), None | Some(Transfer::Failed)) =>
            {
                Operation::DownloadOffer {
                    prerelease,
                    version: intent.text,
                }
            }
            RedownloadCurrent
                if !matches!(
                    self.shown.borrow().as_ref(),
                    Some(Transfer::Downloading { .. })
                ) =>
            {
                Operation::Redownload
            }
            _ => return,
        };
        state.busy = true;
        state.outcome = Outcome::Empty;
        drop(state);
        let popup = self.popup.clone();
        let state = self.state.clone();
        drop(self.executor.spawn(async move {
            let outcome = run(&popup, operation).await;
            if let Ok(mut state) = state.lock() {
                state.busy = false;
                if state.active || !matches!(outcome, Outcome::Confirm(_)) {
                    state.outcome = outcome;
                }
            }
        }));
    }
}

enum Operation {
    Install(InstallOffer, bool),
    ClearManual(bool),
    OpenReleases,
    Redownload,
    DownloadOffer { prerelease: bool, version: String },
}

async fn run(host: &Arc<PopupHost>, operation: Operation) -> Outcome {
    match operation {
        Operation::Install(offer, confirmed) => {
            install_outcome(host.install_offer(offer.clone(), confirmed).await, offer)
        }
        Operation::ClearManual(prerelease) => {
            if let Err(error) = host.clear_manual_handoff() {
                log::warn!("desktop updater could not clear the portable handoff: {error}");
                return Outcome::Failure("settings.update.portableReminderClearFailed");
            }
            match host.check_for_update(Some(prerelease)).await {
                Ok(TrayUpdateCheckReceipt::PopupPresented) => Outcome::Empty,
                result => Outcome::Checked {
                    prerelease,
                    failed: result.is_err(),
                },
            }
        }
        Operation::Redownload => match host.redownload_current().await {
            CurrentDownload::Downloaded => Outcome::Empty,
            CurrentDownload::Unavailable => {
                Outcome::Message("settings.update.reinstallUnavailable")
            }
            CurrentDownload::Failed => Outcome::Failure("settings.update.failed"),
        },
        Operation::DownloadOffer {
            prerelease,
            version,
        } => download_offer(host, prerelease, &version).await,
        Operation::OpenReleases => {
            match tokio::task::spawn_blocking(|| open(AboutLink::Releases)).await {
                Ok(Ok(())) => Outcome::Empty,
                _ => Outcome::Failure("settings.about.openExternalFail"),
            }
        }
    }
}

async fn download_offer(host: &Arc<PopupHost>, prerelease: bool, version: &str) -> Outcome {
    let failed = || Outcome::Failure("settings.update.failed");
    let Some(runtime) = host.runtime.upgrade() else {
        return failed();
    };
    let updater = runtime.updater();
    if runtime
        .config()
        .with_current(updater::app_update_channel_is_prerelease)
        .ok()
        != Some(prerelease)
        || matches!(host.read_transfer(), Some(Transfer::Downloading { .. }))
    {
        return Outcome::Empty;
    }
    let Some(info) = updater
        .read_desktop_update_offer(prerelease, |offered, info| {
            (offered == version && has_release_digest(info)).then(|| info.clone())
        })
        .flatten()
    else {
        return Outcome::Empty;
    };
    if let Err(error) = updater.dismiss_update_reminder(prerelease, version) {
        log::warn!("could not close the update reminder: {error}");
    }
    match updater::run_app_update_download(&runtime, info, None, || Ok(host.app_cache_dir.clone()))
        .await
    {
        Ok(receipt) if receipt.success => Outcome::Empty,
        _ => failed(),
    }
}

fn has_release_digest(info: &Value) -> bool {
    info["sha256"]
        .as_str()
        .is_some_and(polaris_updater::verify::is_valid_sha256_hex)
}

fn install_outcome(response: ApiResponse<Value>, offer: InstallOffer) -> Outcome {
    if !response.success {
        if let Some(error) = response.error {
            log::warn!("desktop update not handed off: {error}");
        }
        return match response.code.as_deref() {
            Some("installRestartRequired") => {
                Outcome::Message("settings.update.installRestartRequired")
            }
            Some("updateTrustRequired") => Outcome::Message("settings.update.updateTrustRequired"),
            _ => Outcome::Failure("settings.update.failed"),
        };
    }
    let value = response.data.unwrap_or(Value::Null);
    if value["requiresRedownload"] == true {
        return Outcome::Message("settings.update.updateTrustRequired");
    }
    if value["awaitingManualInstall"] == true {
        return Outcome::ManualOpened;
    }
    if value["needConfirm"] == true {
        if let Some(
            advisory @ ("debElevation"
            | "windowsSmartScreen"
            | "macosGatekeeper"
            | "portableManualReplace"),
        ) = value["advisory"].as_str()
        {
            return Outcome::Confirm(Confirmation {
                offer,
                advisory: advisory.into(),
                program_dir: value["programDir"].as_str().unwrap_or_default().into(),
            });
        }
    }
    if value["ok"] == true {
        Outcome::Empty
    } else {
        Outcome::Failure("settings.update.failed")
    }
}

fn project_model(
    lang: Lang,
    transfer: Option<&Transfer>,
    busy: bool,
    outcome: &Outcome,
) -> DesktopUpdateTransfer {
    let text = |key: &str| -> slint::SharedString { locale_text(lang, key).into() };
    let mut model = DesktopUpdateTransfer {
        percentage: -1,
        busy,
        ..Default::default()
    };
    if let Some(transfer) = transfer {
        model.visible = true;
        match transfer {
            Transfer::Downloading {
                version,
                percentage,
            } => {
                model.status = text("settings.update.downloadingApp");
                model.download_active = true;
                if let Some(value) = percentage {
                    model.percentage = i32::from(*value);
                    model.detail = format!("{version}  {value}%").into();
                } else {
                    model.detail = version.as_str().into();
                }
            }
            Transfer::Downloaded { version, offer } => {
                model.status = text("settings.update.downloadDone");
                model.detail = version.as_str().into();
                if offer.is_some() {
                    model.install = text("settings.update.restartAndInstall");
                } else {
                    model.detail = text("settings.update.updateTrustRequired");
                    model.releases = text("mobileSettings.update.openReleases");
                }
            }
            Transfer::ManualPending {
                completion_unverified,
                archive,
                program_dir,
            } => {
                model.status = text(if *completion_unverified {
                    "settings.update.portableCompletionUnknown"
                } else {
                    "settings.update.downloadedManual"
                });
                let steps = locale_text(lang, "settings.update.portableManualReplace")
                    .replace("{{path}}", archive)
                    .replace("{{dir}}", program_dir);
                // The installer was already handed off. The first line is
                // the explanation for opening folders from the earlier card.
                let paths_and_steps = steps
                    .split_once('\n')
                    .map_or(steps.as_str(), |(_, rest)| rest);
                model.detail = if *completion_unverified {
                    let reminder =
                        locale_text(lang, "settings.update.portableCompletionUnverified");
                    format!("{reminder}\n{paths_and_steps}").into()
                } else {
                    paths_and_steps.into()
                };
                model.clear_handoff = text("settings.update.portableClearAndCheck");
            }
            Transfer::Failed => {
                model.status = text("settings.update.downloadInterrupted");
                model.status_failed = true;
                model.releases = text("mobileSettings.update.openReleases");
            }
        }
    }
    let (key, failed) = match outcome {
        Outcome::Empty => return model,
        Outcome::Confirm(confirmation) => {
            let advisory = &confirmation.advisory;
            model.visible = true;
            model.install = Default::default();
            model.status_failed = false;
            if advisory == "portableManualReplace" {
                model.status = text("settings.update.downloadedManual");
                model.detail = locale_text(lang, "settings.update.portableManualReplace")
                    .replace("{{path}}", confirmation.offer.archive_name())
                    .replace("{{dir}}", &confirmation.program_dir)
                    .into();
                model.confirm = text("settings.update.portableQuitAndOpen");
            } else {
                let title = locale_text(lang, "settings.update.advisory.title")
                    .replace("{{version}}", confirmation.offer.version());
                let disconnect = locale_text(lang, "settings.update.advisory.disconnect");
                let platform = locale_text(lang, &format!("settings.update.advisory.{advisory}"));
                model.status = title.trim().into();
                model.detail = format!("{disconnect}\n{platform}").into();
                model.confirm = text("settings.update.advisory.continue");
            }
            model.cancel = text("common.cancel");
            return model;
        }
        Outcome::ManualOpened => {
            model.visible = true;
            model.status = text("settings.update.manualInstallPending");
            model.status_failed = false;
            model.detail = text("settings.update.manualInstallerOpened");
            model.install = Default::default();
            return model;
        }
        Outcome::Checked { failed: true, .. } => ("settings.update.failed", true),
        Outcome::Checked { failed: false, .. } => ("settings.update.noUpdateAvailable", false),
        Outcome::Failure(key) => (*key, true),
        Outcome::Message(key) => (*key, false),
    };
    model.visible = true;
    if model.status.is_empty() {
        model.status = text(key);
        model.status_failed = failed;
    } else {
        model.detail = text(key);
        model.detail_failed = failed;
    }
    if matches!(
        key,
        "settings.update.updateTrustRequired" | "settings.update.installRestartRequired"
    ) {
        model.install = Default::default();
    }
    model
}
