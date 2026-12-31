//! The Android update page reads the process update feed and uses the existing
//! verified APK custody and system installer.
use super::{locale_catalog, view::Owner};
use crate::{
    commands::{
        config::patch_runtime_app_preference,
        updater::{
            app_update_channel_is_prerelease, install_android_update, run_app_update_check,
            run_app_update_download, skip_app_update, AppUpdateCheckRequest,
        },
    },
    i18n::{self, Lang},
    response::ApiResponse,
    runtime::proxy::android_bridge::{
        request_apk_install_permission, ApkInstallPermissionResponse,
    },
};
use polaris_slint_desktop_surface::{
    AndroidUpdateAction as Action, AndroidUpdateButton, AndroidUpdateModel,
    AndroidUpdatePreference, ApplicationPage, Dashboard,
};
use polaris_updater::github::strip_v;
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{future::Future, rc::Rc};
use tokio::{runtime::Handle, sync::oneshot};

const INSTALLED: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Eq, PartialEq)]
struct Artifact {
    version: String,
    path: String,
    info: Value,
}

enum Confirmation {
    Redownload,
    Install(Artifact),
}

#[derive(Clone, Copy)]
struct Preferences {
    auto_check: bool,
    auto_download: bool,
    testing: bool,
}

impl Preferences {
    fn read(owner: &Owner) -> Option<Self> {
        owner
            .config()
            .with_current(|config| Self {
                auto_check: config["autoCheckUpdate"].as_bool().unwrap_or(true),
                auto_download: config["autoDownloadUpdate"].as_bool().unwrap_or(false),
                testing: app_update_channel_is_prerelease(config),
            })
            .ok()
    }
}

#[derive(Copy, Clone, Eq, PartialEq)]
enum Job {
    Check,
    Download,
    Reinstall,
    Permission,
    Install,
    Skip,
}

enum ResultFrame {
    Check {
        testing: bool,
        reply: ApiResponse<Value>,
    },
    Download(Option<String>),
    NoCurrentRelease,
    Permission(Artifact, Result<ApkInstallPermissionResponse, String>),
    Install(Artifact, Option<ApiResponse<Value>>),
    Skip(bool),
}

#[derive(Default)]
pub(super) struct AndroidUpdateView {
    job: Option<(Job, oneshot::Receiver<ResultFrame>)>,
    manifest: Option<Value>,
    checked: bool,
    manual_check: bool,
    preference_job: Option<(Action, oneshot::Receiver<bool>)>,
    preference_problem: Option<Action>,
    confirmation: Option<Confirmation>,
    permission_for_page: bool,
    progress_hidden: bool,
    authorized: Option<Artifact>,
    notice: Option<(&'static str, bool)>,
    installed: Option<Artifact>,
    channel: Option<bool>,
}

impl AndroidUpdateView {
    fn progress_active(&self, progress: &Value) -> bool {
        progress["status"] == "downloading"
            || matches!(
                self.job,
                Some((Job::Check | Job::Download | Job::Reinstall, _))
            )
    }

    pub(super) fn refresh(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        visible: bool,
    ) {
        let in_update = ui.get_page() == ApplicationPage::Update;
        let in_general = ui.get_show_general_settings();
        let visible = visible && !ui.get_privacy_covered();
        if !in_update || ui.get_privacy_covered() {
            self.confirmation = None;
            self.permission_for_page = false;
            self.authorized = None;
        }
        let prefs = Preferences::read(owner);
        let channel = prefs.map(|prefs| prefs.testing);
        if self.channel != channel {
            self.channel = channel;
            self.checked = false;
            self.manual_check = false;
            self.manifest = None;
            self.confirmation = None;
        }
        let progress = owner.updater().last_progress().unwrap_or_default();
        let skipped = owner.updater().state().skipped_version;
        if !self.manual_check && self.manifest.is_none() {
            self.manifest = channel
                .and_then(|testing| owner.updater().android_startup_offer(testing))
                .filter(|info| {
                    version(info).is_some_and(|v| skipped.as_deref() != Some(strip_v(v)))
                });
            self.checked |= self.manifest.is_some();
        }
        if let Some((action, result)) = &mut self.preference_job {
            let action = *action;
            match result.try_recv() {
                Ok(saved) => {
                    self.preference_job = None;
                    self.preference_problem = (!saved).then_some(action);
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.preference_job = None;
                    self.preference_problem = Some(action);
                }
            }
        }
        let artifact = self.matching_artifact(&progress, skipped.as_deref());
        if self.installed.as_ref() != artifact.as_ref() {
            self.installed = None;
        }
        if matches!(&self.confirmation, Some(Confirmation::Install(selected)) if Some(selected) != artifact.as_ref())
        {
            self.confirmation = None;
            self.notice = Some(("settings.update.updateTrustRequired", true));
        }
        if let Some((kind, rx)) = &mut self.job {
            let kind = *kind;
            match rx.try_recv() {
                Ok(completion) => {
                    self.job = None;
                    self.finish(completion, artifact.as_ref());
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.job = None;
                    self.notice = Some((
                        if kind == Job::Check {
                            "mobileSettings.update.checkFailedPlain"
                        } else {
                            "settings.update.failed"
                        },
                        true,
                    ));
                }
            }
        }
        // Permission can return while the settings Activity is still in front.
        // Only the same visible update page can spend the resulting grant.
        if in_update
            && visible
            && self.authorized.is_some()
            && crate::android_ui::system_interaction_ready()
        {
            if let Some(authorized) = self.authorized.take() {
                if artifact.as_ref() == Some(&authorized) {
                    let owner = owner.clone();
                    self.start(executor, Job::Install, async move {
                        let reply = install_android_update(&owner, authorized.path.clone())
                            .await
                            .ok();
                        ResultFrame::Install(authorized, reply)
                    });
                } else {
                    self.notice = Some(("settings.update.updateTrustRequired", true));
                }
            }
        }
        if !in_update || !self.progress_active(&progress) {
            self.progress_hidden = false;
        }
        let lang = i18n::runtime_lang(Some(owner.as_ref()));
        let active = ui.get_android_update();
        let mut next = if in_update && visible {
            self.project(lang, &progress, artifact.as_ref())
        } else {
            AndroidUpdateModel {
                enabled: true,
                title: copy(lang, "mobileSettings.update.appTitle").into(),
                ..Default::default()
            }
        };
        if visible {
            if let Some(candidate) = self
                .offered_version(skipped.as_deref())
                .filter(|version| !owner.updater().android_update_dismissed(strip_v(version)))
            {
                next.available_title = announcement(lang, candidate).into();
                next.dismiss_label = copy(lang, "settings.update.bannerDismiss").into();
            }
            if (in_update || in_general) && self.confirmation.is_none() {
                next.preferences = update_preferences(lang, prefs, in_general);
                next.general_preferences = in_general;
                next.preferences_busy = self.preference_job.is_some();
                if self
                    .preference_problem
                    .is_some_and(|action| (action == Action::AutoCheck) == in_general)
                {
                    next.preference_error = copy(lang, "common.saveFailed").into();
                }
            }
        }
        if active.buttons.iter().eq(next.buttons.iter()) {
            next.buttons = active.buttons.clone();
        }
        if active.preferences.iter().eq(next.preferences.iter()) {
            next.preferences = active.preferences.clone();
        }
        if next != active {
            ui.set_android_update(next);
        }
    }

    pub(super) fn intent(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        action: Action,
        enabled: bool,
    ) {
        if ui.get_privacy_covered()
            || !ui.window().is_visible()
            || !crate::android_ui::system_interaction_ready()
        {
            return;
        }
        let in_update = ui.get_page() == ApplicationPage::Update;
        let in_general = ui.get_show_general_settings();
        let skipped = owner.updater().state().skipped_version;
        match action {
            Action::Dismiss => {
                let lang = i18n::runtime_lang(Some(owner.as_ref()));
                if let Some(version) = self.offered_version(skipped.as_deref()).filter(|version| {
                    ui.get_android_update().available_title.as_str() == announcement(lang, version)
                }) {
                    owner.updater().dismiss_android_update(strip_v(version));
                }
                return;
            }
            Action::AutoCheck | Action::AutoDownload | Action::Testing => {
                let on_preference_page = if action == Action::AutoCheck {
                    in_general
                } else {
                    in_update
                };
                if on_preference_page
                    && self.preference_job.is_none()
                    && self.confirmation.is_none()
                {
                    self.save_preference(owner, executor, action, enabled);
                }
                return;
            }
            _ if !in_update => return,
            _ => {}
        }
        if action == Action::Cancel {
            self.confirmation = None;
            self.notice = Some(("prerequisite.cancelled", false));
            return;
        }
        let progress = owner.updater().last_progress().unwrap_or_default();
        if action == Action::ToggleProgress {
            if self.progress_active(&progress) {
                self.progress_hidden = !self.progress_hidden;
            }
            return;
        }
        if self.job.is_some() || self.authorized.is_some() || progress["status"] == "downloading" {
            return;
        }
        self.notice = None;
        let action = match (action, &self.confirmation) {
            (Action::Reinstall, None) => {
                self.confirmation = Some(Confirmation::Redownload);
                return;
            }
            (Action::Confirm, Some(Confirmation::Redownload)) => Action::Reinstall,
            (Action::Confirm, Some(Confirmation::Install(_))) => action,
            (_, Some(_)) => return,
            _ => action,
        };
        let runtime = owner.clone();
        match action {
            Action::Check | Action::Reinstall => {
                self.confirmation = None;
                let Some(prefs) = Preferences::read(owner) else {
                    self.notice = Some(("mobileSettings.update.checkFailedPlain", true));
                    return;
                };
                let testing = prefs.testing;
                if action == Action::Check {
                    self.manual_check = true;
                    self.checked = false;
                    self.manifest = None;
                    self.start(executor, Job::Check, async move {
                        ResultFrame::Check {
                            testing,
                            reply: run_app_update_check(
                                &runtime,
                                AppUpdateCheckRequest::newer(INSTALLED.to_owned(), Some(testing)),
                            )
                            .await,
                        }
                    });
                } else {
                    self.start(executor, Job::Reinstall, async move {
                        let check = run_app_update_check(
                            &runtime,
                            AppUpdateCheckRequest::current(INSTALLED.to_owned(), testing),
                        )
                        .await;
                        if !check.success {
                            return ResultFrame::Check {
                                testing,
                                reply: check,
                            };
                        }
                        let Some(info) = check
                            .data
                            .and_then(|mut data| data.as_object_mut()?.remove("updateInfo"))
                        else {
                            return ResultFrame::NoCurrentRelease;
                        };
                        if version(&info).map(strip_v) != Some(INSTALLED) || !downloadable(&info) {
                            return ResultFrame::NoCurrentRelease;
                        }
                        download(&runtime, info).await
                    });
                }
            }
            Action::Download => {
                let Some(info) = self.manifest.clone().filter(downloadable) else {
                    return;
                };
                self.start(executor, Job::Download, async move {
                    download(&runtime, info).await
                });
            }
            Action::Install => {
                self.confirmation = self
                    .matching_artifact(&progress, skipped.as_deref())
                    .map(Confirmation::Install);
                self.installed = None;
            }
            Action::Confirm => {
                let Some(Confirmation::Install(selected)) = self.confirmation.take() else {
                    return;
                };
                if self
                    .matching_artifact(&progress, skipped.as_deref())
                    .as_ref()
                    != Some(&selected)
                {
                    self.notice = Some(("settings.update.updateTrustRequired", true));
                    return;
                }
                self.permission_for_page = true;
                self.start(executor, Job::Permission, async move {
                    ResultFrame::Permission(selected, request_apk_install_permission().await)
                });
            }
            Action::Skip => {
                let Some(version) = self.manifest.as_ref().and_then(version).map(str::to_owned)
                else {
                    return;
                };
                self.start(executor, Job::Skip, async move {
                    ResultFrame::Skip(skip_app_update(&runtime, &version).success)
                });
            }
            Action::AutoCheck
            | Action::AutoDownload
            | Action::Testing
            | Action::Dismiss
            | Action::Cancel
            | Action::ToggleProgress => {}
        }
    }

    fn offered_version(&self, skipped: Option<&str>) -> Option<&str> {
        self.manifest.as_ref().and_then(version).filter(|version| {
            let number = strip_v(version);
            number != INSTALLED && skipped != Some(number)
        })
    }

    fn save_preference(&mut self, owner: &Owner, executor: &Handle, action: Action, enabled: bool) {
        let (key, value) = match action {
            Action::AutoCheck => ("autoCheckUpdate", enabled.into()),
            Action::AutoDownload => ("autoDownloadUpdate", enabled.into()),
            Action::Testing => (
                "appUpdateChannel",
                if enabled { "prerelease" } else { "stable" }.into(),
            ),
            _ => return,
        };
        self.preference_problem = None;
        let (send, receive) = oneshot::channel();
        self.preference_job = Some((action, receive));
        let runtime = owner.clone();
        executor.spawn(async move {
            let _ = send.send(
                patch_runtime_app_preference(&runtime, key, value)
                    .await
                    .success,
            );
        });
    }

    fn start(
        &mut self,
        executor: &Handle,
        kind: Job,
        task: impl Future<Output = ResultFrame> + Send + 'static,
    ) {
        let (send, receive) = oneshot::channel();
        self.job = Some((kind, receive));
        executor.spawn(async move {
            let _ = send.send(task.await);
        });
    }

    fn finish(&mut self, result: ResultFrame, artifact: Option<&Artifact>) {
        match result {
            ResultFrame::Check {
                testing,
                reply: response,
            } => {
                if self.channel != Some(testing) {
                    return;
                }
                self.checked = response.success;
                self.manifest = response
                    .data
                    .filter(|data| response.success && data["hasUpdate"] == true)
                    .and_then(|data| data.get("updateInfo").cloned());
                if !response.success {
                    self.notice = Some(("mobileSettings.update.checkFailedPlain", true));
                }
            }
            ResultFrame::Download(error) => {
                if let Some(key) = error {
                    self.notice = Some((download_failure(&key), true));
                }
            }
            ResultFrame::NoCurrentRelease => {
                self.notice = Some(("settings.update.reinstallUnavailable", true));
            }
            ResultFrame::Permission(requested, reply) => {
                if std::mem::take(&mut self.permission_for_page) {
                    match reply {
                        Ok(reply)
                            if reply.granted
                                && reply.reason.is_none()
                                && artifact == Some(&requested) =>
                        {
                            self.authorized = Some(requested);
                        }
                        Ok(reply) if reply.granted => {
                            self.notice = Some(("settings.update.updateTrustRequired", true));
                        }
                        Ok(reply) => {
                            self.notice = Some((install_failure(reply.reason.as_deref()), true))
                        }
                        Err(_) => {
                            self.notice = Some(("mobileSettings.update.installHandoffFailed", true))
                        }
                    }
                }
            }
            ResultFrame::Install(requested, result) => {
                if let Some(response) = result {
                    if !response.success {
                        let key = if response.code.as_deref() == Some("updateTrustRequired") {
                            "settings.update.updateTrustRequired"
                        } else {
                            "mobileSettings.update.installHandoffFailed"
                        };
                        self.notice = Some((key, true));
                        return;
                    }
                    let info = response.data.unwrap_or_default();
                    if info["ok"] == true
                        && info["awaitingSystemInstaller"] == true
                        && info["reason"].is_null()
                    {
                        self.installed = Some(requested);
                        return;
                    }
                    self.notice = Some((install_failure(info["reason"].as_str()), true));
                } else {
                    self.notice = Some(("mobileSettings.update.installHandoffFailed", true));
                }
            }
            ResultFrame::Skip(skipped) => {
                if skipped {
                    self.checked = false;
                    self.manifest = None;
                } else {
                    self.notice = Some(("mobileSettings.update.skipFailedPlain", true));
                }
            }
        }
    }

    fn matching_artifact(&self, progress: &Value, skipped: Option<&str>) -> Option<Artifact> {
        let artifact = completed_artifact(progress)?;
        let version = strip_v(&artifact.version);
        if (version != INSTALLED && skipped == Some(version))
            || (artifact.info["isPrerelease"] == true && self.channel != Some(true))
        {
            return None;
        }
        // An explicit reinstall may use the current version. Every other
        // retained download corresponds to the same manifest or a newer build.
        if version == INSTALLED
            || !self.checked
            || self
                .manifest
                .as_ref()
                .is_some_and(|manifest| same_asset(manifest, &artifact.info))
        {
            Some(artifact)
        } else {
            None
        }
    }

    fn project(
        &self,
        lang: Lang,
        progress: &Value,
        artifact: Option<&Artifact>,
    ) -> AndroidUpdateModel {
        let t = |key| copy(lang, key);
        let mut buttons = Vec::new();
        let mut push = |action, key| {
            buttons.push(AndroidUpdateButton {
                action,
                label: t(key).into(),
            })
        };
        let running = self.job.as_ref().map(|(kind, _)| *kind);
        let downloading = progress["status"] == "downloading";
        let progress_active = self.progress_active(progress);
        let confirm = self.confirmation.as_ref();
        let pending = artifact.is_some() && self.installed.as_ref() == artifact;
        let target = artifact
            .map(|asset| asset.version.as_str())
            .or_else(|| {
                progress["updateInfo"]["version"]
                    .as_str()
                    .filter(|_| downloading)
            })
            .or_else(|| self.manifest.as_ref().and_then(version));
        if let Some(prompt) = confirm {
            push(
                Action::Confirm,
                match prompt {
                    Confirmation::Redownload => "settings.update.download",
                    Confirmation::Install(_) => "settings.update.advisory.continue",
                },
            );
            push(Action::Cancel, "common.cancel");
        } else if progress_active {
            push(
                Action::ToggleProgress,
                if self.progress_hidden {
                    "settings.update.showProgress"
                } else {
                    "settings.update.hideProgress"
                },
            );
        } else if running.is_none() && self.authorized.is_none() {
            if artifact.is_some() {
                push(Action::Install, "mobileSettings.update.installAction");
            } else if self.manifest.as_ref().is_some_and(downloadable) {
                push(Action::Download, "settings.update.download");
            }
            push(Action::Check, "mobileSettings.update.checkAction");
            push(Action::Reinstall, "settings.update.reinstallCurrent");
            if self.manifest.as_ref().and_then(version).is_some() {
                push(Action::Skip, "settings.update.bannerSkip");
            }
        }
        let (status, problem) = if self.progress_hidden && progress_active {
            (t("settings.update.backgroundProgress").to_owned(), false)
        } else if downloading {
            let percent = progress["percentage"]
                .as_u64()
                .filter(|percentage| (1..100).contains(percentage));
            let status = percent.map_or_else(
                || t("settings.update.downloadingApp").to_owned(),
                |value| {
                    t("mobileSettings.update.downloadingPercent")
                        .replace("{{percent}}", &value.to_string())
                },
            );
            (status, false)
        } else {
            let facts = match running {
                Some(Job::Check | Job::Reinstall) => {
                    Some(("mobileSettings.update.checking", false))
                }
                Some(Job::Download) => Some(("settings.update.downloadingApp", false)),
                _ => self.notice.or_else(|| {
                    if pending {
                        Some(("mobileSettings.update.handedOffNote", false))
                    } else if artifact.is_some() && confirm.is_none() {
                        Some(("mobileSettings.update.downloadReady", false))
                    } else if progress["status"] == "error"
                        && (!self.checked
                            || self.manifest.as_ref().is_some_and(|manifest| {
                                same_asset(manifest, &progress["updateInfo"])
                            }))
                    {
                        Some((
                            download_failure(progress["errorCode"].as_str().unwrap_or_default()),
                            true,
                        ))
                    } else if self.checked {
                        Some(match self.manifest.as_ref() {
                            Some(info)
                                if nonempty(&info["downloadUrl"]).is_some()
                                    && !downloadable(info) =>
                            {
                                ("settings.update.digestMissingBefore", true)
                            }
                            Some(_) => ("settings.update.foundNew", false),
                            None => ("settings.update.noUpdateAvailable", false),
                        })
                    } else {
                        None
                    }
                }),
            };
            facts.map_or_else(
                || (String::new(), false),
                |(key, warning)| (t(key).to_owned(), warning),
            )
        };
        AndroidUpdateModel {
            enabled: true,
            title: t("mobileSettings.update.appTitle").into(),
            current: format!("{} · {INSTALLED}", t("settings.update.appVersionCard")).into(),
            target: target.unwrap_or_default().into(),
            status: status.into(),
            problem,
            busy: running.is_some() || downloading || self.authorized.is_some(),
            confirmation: confirm
                .map(|prompt| match prompt {
                    Confirmation::Redownload => t("settings.update.reinstallCurrentTip").to_owned(),
                    Confirmation::Install(asset) => {
                        t("settings.update.advisory.title").replace("{{version}}", &asset.version)
                    }
                })
                .unwrap_or_default()
                .into(),
            buttons: ModelRc::from(Rc::new(VecModel::from(buttons))),
            ..Default::default()
        }
    }
}

fn update_preferences(
    lang: Lang,
    preferences: Option<Preferences>,
    general: bool,
) -> ModelRc<AndroidUpdatePreference> {
    let Some(prefs) = preferences else {
        return ModelRc::default();
    };
    let label = |key| copy(lang, key).into();
    let row = |action, checked, name, detail| AndroidUpdatePreference {
        action,
        checked,
        label: label(name),
        detail: label(detail),
        ..Default::default()
    };
    let choices = if general {
        vec![row(
            Action::AutoCheck,
            prefs.auto_check,
            "settings.general.autoCheckUpdate",
            "settings.general.autoCheckUpdateDesc",
        )]
    } else {
        let channel = AndroidUpdatePreference {
            stable_label: label("settings.update.appChannelStable"),
            testing_label: label("settings.update.appChannelPrerelease"),
            ..row(
                Action::Testing,
                prefs.testing,
                "settings.update.appChannel",
                "settings.update.appChannelDesc",
            )
        };
        vec![
            row(
                Action::AutoDownload,
                prefs.auto_download,
                "settings.update.autoDownloadApp",
                if prefs.auto_download {
                    "settings.update.autoDownloadAppDesc"
                } else {
                    "settings.update.autoDownloadAppDescOff"
                },
            ),
            channel,
        ]
    };
    ModelRc::new(VecModel::from(choices))
}

fn announcement(lang: Lang, version: &str) -> String {
    copy(lang, "settings.update.bannerTitle").replace("{{version}}", version)
}

async fn download(owner: &Owner, info: Value) -> ResultFrame {
    let result = run_app_update_download(
        owner,
        info,
        #[cfg(test)]
        None,
        || crate::android_ui::document_cache_dir().map_err(|error| error.to_string()),
    )
    .await;
    let failure = match result {
        Ok(reply) if reply.success => None,
        Ok(reply) => Some(reply.code.unwrap_or_default()),
        Err(()) => Some(String::new()),
    };
    ResultFrame::Download(failure)
}

fn completed_artifact(progress: &Value) -> Option<Artifact> {
    if progress["status"] != "downloaded" || progress["verified"] != true {
        return None;
    }
    let info = &progress["updateInfo"];
    let path = nonempty(&progress["filePath"])?;
    Some(Artifact {
        version: version(info)?.to_owned(),
        path: path.to_owned(),
        info: info.clone(),
    })
}

fn version(info: &Value) -> Option<&str> {
    nonempty(&info["version"])
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.trim().is_empty())
}

fn downloadable(info: &Value) -> bool {
    version(info).is_some()
        && nonempty(&info["downloadUrl"]).is_some()
        && nonempty(&info["sha256"]).is_some_and(|digest| {
            digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

fn same_asset(left: &Value, right: &Value) -> bool {
    ["version", "downloadUrl", "sha256"]
        .iter()
        .all(|key| left[*key] == right[*key])
}

fn install_failure(code: Option<&str>) -> &'static str {
    match code {
        Some("unknown-sources-denied") => "mobileSettings.update.installUnknownSourcesDenied",
        Some("unknown-sources-settings-unavailable") => {
            "mobileSettings.update.installUnknownSourcesNoSettings"
        }
        Some("no-installer-activity") => "mobileSettings.update.installNoInstaller",
        Some("package-not-app-private") => "mobileSettings.update.installPathRejected",
        Some("package-missing") => "mobileSettings.update.installPackageMissing",
        _ => "mobileSettings.update.installHandoffFailed",
    }
}

fn download_failure(code: &str) -> &'static str {
    match code {
        "missingDownloadUrl" => "settings.update.err.missingDownloadUrl",
        "digestFieldInvalid" => "settings.update.err.digestFieldInvalid",
        "cacheDirFailed" => "settings.update.err.cacheDirFailed",
        "downloadFailed" => "settings.update.err.downloadFailed",
        "downloadTaskFailed" => "settings.update.err.downloadTaskFailed",
        "sizeMismatch" => "settings.update.err.sizeMismatch",
        "digestHexInvalid" => "settings.update.err.digestHexInvalid",
        "digestMismatch" => "settings.update.err.digestMismatch",
        "landingFailed" => "settings.update.err.landingFailed",
        "recheckFailed" => "settings.update.err.recheckFailed",
        _ => "settings.update.failed",
    }
}

fn copy(lang: Lang, key: &str) -> &'static str {
    key.split('.')
        .fold(locale_catalog(lang), |subtree, part| &subtree[part])
        .as_str()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn downloaded(verified: bool) -> Value {
        json!({
            "status": "downloaded",
            "filePath": "/private/test.apk",
            "updateInfo": {
                "version": "v999.0.0",
                "downloadUrl": "https://example.invalid/test.apk",
                "sha256": "0".repeat(64)
            },
            "verified": verified
        })
    }

    #[test]
    fn a_ready_package_requires_verification_and_the_exact_active_asset() {
        let mut progress = downloaded(true);
        let manifest = progress["updateInfo"].clone();
        let view = AndroidUpdateView {
            manifest: Some(manifest),
            checked: true,
            ..Default::default()
        };
        assert!(view.matching_artifact(&progress, None).is_some());
        assert!(view.matching_artifact(&downloaded(false), None).is_none());
        assert!(view.matching_artifact(&progress, Some("999.0.0")).is_none());
        progress["updateInfo"]["sha256"] = Value::String("f".repeat(64));
        assert!(view.matching_artifact(&progress, None).is_none());
    }

    #[test]
    fn app_update_preferences_match_the_current_settings_page() {
        let prefs = Preferences {
            auto_check: true,
            auto_download: false,
            testing: true,
        };
        let general = update_preferences(Lang::EnUS, Some(prefs), true);
        assert_eq!(
            general.iter().map(|row| row.action).collect::<Vec<_>>(),
            [Action::AutoCheck]
        );
        assert!(general.row_data(0).unwrap().checked);

        let update = update_preferences(Lang::EnUS, Some(prefs), false);
        assert_eq!(
            update.iter().map(|row| row.action).collect::<Vec<_>>(),
            [Action::AutoDownload, Action::Testing]
        );
        assert!(!update.row_data(0).unwrap().checked);
        let channel = update.row_data(1).unwrap();
        assert!(channel.checked);
        assert_eq!(channel.stable_label.as_str(), "Stable");
        assert_eq!(channel.testing_label.as_str(), "Testing");
    }

    #[test]
    fn a_release_without_a_package_still_has_an_offer_but_cannot_download() {
        let info = json!({"version": "v999.0.0", "downloadUrl": ""});
        let view = AndroidUpdateView {
            manifest: Some(info.clone()),
            checked: true,
            ..Default::default()
        };
        assert_eq!(view.offered_version(None), Some("v999.0.0"));
        assert_eq!(view.offered_version(Some("999.0.0")), None);
        assert!(!downloadable(&info));
        let buttons = view.project(Lang::EnUS, &Value::Null, None).buttons;
        assert!(buttons.iter().any(|button| button.action == Action::Check));
        assert_eq!(
            buttons
                .iter()
                .map(|button| button.action)
                .collect::<Vec<_>>(),
            [Action::Check, Action::Reinstall, Action::Skip]
        );
        assert!(!buttons
            .iter()
            .any(|button| button.action == Action::Download));
    }

    #[test]
    fn a_late_grant_after_leaving_never_authorizes_installation() {
        let artifact = completed_artifact(&downloaded(true)).unwrap();
        let granted = || {
            ResultFrame::Permission(
                artifact.clone(),
                Ok(ApkInstallPermissionResponse {
                    granted: true,
                    reason: None,
                }),
            )
        };
        let mut view = AndroidUpdateView::default();
        view.finish(granted(), Some(&artifact));
        assert!(view.authorized.is_none());
        view.permission_for_page = true;
        view.finish(granted(), Some(&artifact));
        assert!(view.authorized.as_ref() == Some(&artifact));
    }

    #[test]
    fn installer_handoff_requires_both_fields_and_only_reports_waiting() {
        let artifact = completed_artifact(&downloaded(true)).unwrap();
        let mut view = AndroidUpdateView::default();
        view.finish(
            ResultFrame::Install(artifact.clone(), Some(ApiResponse::ok(json!({"ok":true})))),
            Some(&artifact),
        );
        assert!(view.installed.is_none());
        view.finish(
            ResultFrame::Install(
                artifact.clone(),
                Some(ApiResponse::ok(
                    json!({"ok":true, "awaitingSystemInstaller":true}),
                )),
            ),
            Some(&artifact),
        );
        assert!(view.installed.as_ref() == Some(&artifact));
    }
}
