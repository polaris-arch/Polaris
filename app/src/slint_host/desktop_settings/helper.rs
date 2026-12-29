use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use polaris_helper_proto::Platform;
use polaris_slint_desktop_surface::{
    Dashboard, DesktopHelperSettings, DesktopSettingsAction as Action, DesktopSettingsToggle as Row,
};
use slint::{ModelRc, SharedString, VecModel};

use crate::commands::helper::{install_helper, read_helper_status, uninstall_helper};
use crate::i18n::{runtime_lang, Lang};
use crate::runtime::helper::{
    HelperActionErrorCode as Code, HelperActionResult, HelperInstallMode as Mode,
    HelperStatusSnapshot as Status, SelectedCoreState,
};
use crate::slint_host::desktop::Product;

#[derive(Clone, Default)]
pub(crate) struct HelperView(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    revision: u64,
    core_revision: u64,
    open: bool,
    busy: bool,
    status: Option<Status>,
    error: Option<Code>,
    feedback: Option<&'static str>,
    copy_failure: Option<&'static str>,
    migration: bool,
    uninstall_until: Option<Instant>,
}

#[derive(Clone, Copy)]
enum Operation {
    Read,
    Install(Option<Mode>),
    Uninstall,
}

impl State {
    fn changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    fn close(&mut self) {
        self.open = false;
        self.migration = false;
        self.uninstall_until = None;
        self.copy_failure = None;
        self.changed();
    }

    fn may_migrate(&self, platform: Platform) -> bool {
        self.error == Some(Code::UpgradeDeferred)
            && self
                .status
                .as_ref()
                .is_some_and(|status| may_migrate(status, platform))
    }

    fn cleanup_pending(&self) -> bool {
        self.error == Some(Code::PartialCleanup)
    }

    fn may_uninstall(&self) -> bool {
        self.status
            .as_ref()
            .map_or(self.cleanup_pending(), |status| status.supported)
    }

    fn command(&mut self, action: Action, platform: Platform, now: Instant) -> Option<Operation> {
        use Action::*;
        if action == CloseHelper && self.open {
            self.close();
            return None;
        }
        if action == OpenHelper {
            if self.open {
                return None;
            }
            self.open = true;
            self.changed();
        }
        if !self.open || self.busy {
            return None;
        }
        let install = !self.cleanup_pending() && self.status.as_ref().is_some_and(may_install);
        let operation = match action {
            OpenHelper | ReadHelper => Operation::Read,
            InstallHelper if install && !self.may_migrate(platform) && !self.migration => {
                Operation::Install(None)
            }
            RepairHelper
                if install
                    && !self.may_migrate(platform)
                    && !self.migration
                    && self
                        .status
                        .as_ref()
                        .is_some_and(|status| status.needs_repair) =>
            {
                Operation::Install((platform == Platform::Mac).then_some(Mode::Repair))
            }
            ReviewHelperMigration if self.may_migrate(platform) => {
                self.migration = true;
                self.uninstall_until = None;
                self.changed();
                return None;
            }
            CancelHelperMigration if self.migration => {
                self.migration = false;
                self.changed();
                return None;
            }
            ConfirmHelperMigration if self.migration && self.may_migrate(platform) => {
                Operation::Install(Some(Mode::StopAndUpgrade))
            }
            UninstallHelper if self.may_uninstall() && !self.migration => {
                if !self
                    .uninstall_until
                    .take()
                    .is_some_and(|expiry| now < expiry)
                {
                    self.uninstall_until = Some(now + Duration::from_millis(2600));
                    self.changed();
                    return None;
                }
                Operation::Uninstall
            }
            _ => return None,
        };
        self.migration = false;
        self.uninstall_until = None;
        self.feedback = None;
        self.copy_failure = None;
        self.busy = true;
        self.changed();
        Some(operation)
    }

    fn complete(
        &mut self,
        operation: Operation,
        report: Option<HelperActionResult>,
        current: Option<Status>,
    ) {
        let read = matches!(operation, Operation::Read);
        if !read {
            self.core_revision = self.core_revision.wrapping_add(1);
            // A missing service, a failed retry, or cancelled authorization
            // cannot establish that protected Helper files were removed.
            if !self.cleanup_pending() || report.as_ref().is_some_and(|report| report.success) {
                self.error = report
                    .as_ref()
                    .filter(|report| !report.success)
                    .and_then(|report| report.error_code);
            }
        }
        self.feedback = match &report {
            Some(report) if !report.success && report.error_code != Some(Code::PartialCleanup) => {
                Some(action_error_key(report.error_code))
            }
            Some(_) => None,
            None if !read => Some(match operation {
                Operation::Uninstall => "uninstallFail",
                _ => "installFail",
            }),
            None if current.is_none() => Some("statusCheckFail"),
            None => None,
        };
        self.status = report.map(|report| report.status).or(current);
        self.busy = false;
        self.changed();
    }
}

fn admission_unavailable(status: &Status) -> bool {
    // An absent or unresponsive helper has no admission verdict yet.
    status.selected_core.as_ref().is_some_and(|core| {
        core.state == SelectedCoreState::Unavailable
            && (core.admission.is_some()
                || (status.installed
                    && !status.needs_repair
                    && !status.upgradeable
                    && !status.path_mismatch))
    })
}

fn core_needs_app_update(status: &Status) -> bool {
    admission_unavailable(status)
        && matches!(
            status
                .selected_core
                .as_ref()
                .and_then(|core| core.admission.as_deref()),
            Some("UnsupportedExactObject" | "UnsupportedCapability" | "LoaderPolicy")
        )
}

fn may_install(status: &Status) -> bool {
    status.supported && !status.background_disabled && !admission_unavailable(status)
}

fn may_migrate(status: &Status, platform: Platform) -> bool {
    Mode::StopAndUpgrade.supported_on(platform)
        && may_install(status)
        && !(status.installed
            && !status.upgradeable
            && (status.version.is_some() || status.selected_core_missing()))
}

impl HelperView {
    pub(in crate::slint_host) fn action_feedback(lang: Lang, code: Option<Code>) -> &'static str {
        super::locale_text(lang, &format!("helper.{}", action_error_key(code)))
    }

    pub(crate) fn core_changed(&self) {
        let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        state.core_revision = state.core_revision.wrapping_add(1);
    }

    pub(super) fn core_revision(&self) -> u64 {
        let state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        state.core_revision
    }

    pub(super) fn revision(&self, display: bool) -> u64 {
        let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if state.open && !display {
            state.close();
        }
        if state
            .uninstall_until
            .is_some_and(|expiry| Instant::now() >= expiry)
        {
            state.uninstall_until = None;
            state.changed();
        }
        state.revision
    }

    pub(super) fn intent(&self, ui: &Dashboard, product: &Product, action: Action) {
        if product.cleanup.is_committed() {
            return;
        }
        let platform = product.runtime.helper.platform();
        let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if state.cleanup_pending()
            && matches!(
                action,
                Action::CopyHelperLoginItems | Action::CopyHelperDiagnostics
            )
        {
            return;
        }
        if action == Action::CopyHelperLoginItems {
            if platform == Platform::Mac
                && state.open
                && !state.busy
                && state
                    .status
                    .as_ref()
                    .is_some_and(|status| status.supported && status.background_disabled)
            {
                let lang = runtime_lang(Some(&product.runtime));
                let path = super::locale_text(lang, "helper.loginItemsPath");
                let copied = crate::slint_host::write_clipboard(path).is_ok();
                state.copy_failure = (!copied).then_some("common.copyFail");
                state.changed();
                drop(state);
                if copied {
                    ui.invoke_show_toast(super::locale_text(lang, "connections.copied").into());
                }
            }
            return;
        }
        if action == Action::CopyHelperDiagnostics && state.open && !state.busy {
            if let Some(status) = &state.status {
                // Copy the observed identities and flags only. No installer
                // error output, credential, configuration, or path is exported.
                let json = serde_json::json!({
                    "supported": status.supported,
                    "installed": status.installed,
                    "ready": status.ready,
                    "loaded": status.loaded,
                    "upgradeable": status.upgradeable,
                    "needsRepair": status.needs_repair,
                    "backgroundDisabled": status.background_disabled,
                    "pathMismatch": status.path_mismatch,
                    "version": status.version,
                    "expectedProtocolVersion": status.expected_protocol_version,
                    "helperBuildId": status.helper_build_id,
                    "expectedBuildId": status.expected_build_id,
                    "selectedCore": status.selected_core,
                });
                let copied = crate::slint_host::write_clipboard(
                    &serde_json::to_string_pretty(&json).unwrap_or_default(),
                )
                .is_ok();
                state.copy_failure = (!copied).then_some("helper.diagnosticsCopyFailed");
                state.changed();
                drop(state);
                if copied {
                    let lang = runtime_lang(Some(&product.runtime));
                    ui.invoke_show_toast(
                        super::locale_text(lang, "helper.diagnosticsCopied").into(),
                    );
                }
            }
            return;
        }
        let operation = state.command(action, platform, Instant::now());
        drop(state);
        if let Some(operation) = operation {
            let state = self.0.clone();
            let runtime = product.runtime.clone();
            drop(product.executor.spawn(async move {
                // A typed deferral and an explicit confirmation are necessary,
                // and the entry rechecks present eligibility on the same owner.
                let report = match operation {
                    Operation::Read => None,
                    Operation::Install(mode) => {
                        let eligible = if mode == Some(Mode::StopAndUpgrade) {
                            read_helper_status(&runtime)
                                .await
                                .ok()
                                .and_then(|reply| reply.data)
                                .is_some_and(|status| may_migrate(&status, platform))
                        } else {
                            true
                        };
                        if eligible {
                            install_helper(&runtime, mode)
                                .await
                                .ok()
                                .and_then(|reply| reply.data)
                        } else {
                            None
                        }
                    }
                    Operation::Uninstall => uninstall_helper(&runtime)
                        .await
                        .ok()
                        .and_then(|reply| reply.data),
                };
                let current = if report.is_none() {
                    read_helper_status(&runtime)
                        .await
                        .ok()
                        .and_then(|reply| reply.data)
                } else {
                    None
                };
                state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .complete(operation, report, current);
            }));
        }
    }

    pub(super) fn model(&self, lang: Lang, platform: Platform) -> DesktopHelperSettings {
        use Action::*;
        let state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        let text = |key: &str| -> SharedString {
            super::locale_text(lang, &format!("helper.{key}")).into()
        };
        let mut model = DesktopHelperSettings {
            title: text("title"),
            subtitle: text("daemonDesc"),
            diagnostics_title: text("diagnosticsTitle"),
            back: text("closeHelperPage"),
            visible: state.open,
            busy: state.busy,
            feedback: if state.cleanup_pending() {
                let partial = text(action_error_key(Some(Code::PartialCleanup)));
                match state.feedback {
                    Some(key) if key != "uninstallFail" => {
                        format!("{partial}\n{}", text(key)).into()
                    }
                    _ => partial,
                }
            } else {
                state.feedback.map_or_else(SharedString::default, text)
            },
            ..DesktopHelperSettings::default()
        };
        let mut actions = Vec::new();
        let mut action = |action, key, primary| {
            actions.push(Row {
                action,
                label: text(key),
                checked: primary,
                ..Row::default()
            })
        };
        if state.migration && state.may_migrate(platform) {
            model.status_tone = 3;
            model.status = text(if platform == Platform::Linux {
                "linuxStopAndUpgradeTitle"
            } else {
                "stopAndUpgradeTitle"
            });
            model.detail = text(if platform == Platform::Linux {
                "linuxStopAndUpgradeWarning"
            } else {
                "stopAndUpgradeWarning"
            });
            action(ConfirmHelperMigration, "stopAndUpgradeConfirm", true);
            actions.push(Row {
                action: CancelHelperMigration,
                label: super::locale_text(lang, "common.cancel").into(),
                ..Row::default()
            });
        } else {
            if state.cleanup_pending() {
                model.status = text("uninstallFail");
                model.status_tone = 3;
            } else if let Some(status) = &state.status {
                if !status.supported {
                    model.status = text("unsupportedTitle");
                } else if status.background_disabled {
                    model.status = text("btmTitle");
                    model.status_tone = 3;
                    model.detail = text("btmDesc");
                    if platform == Platform::Mac {
                        action(CopyHelperLoginItems, "btmCopyPath", true);
                    }
                } else if admission_unavailable(status) {
                    model.status = text("coreState.unavailable");
                    model.admission_warning = true;
                    model.status_tone = 3;
                    if core_needs_app_update(status) {
                        model.detail = text("coreAdmissionSupportHint");
                    } else {
                        model.detail = text("coreUnavailableDesc");
                    }
                } else if status.upgradeable {
                    model.status = text("statusUpgradeable");
                    model.status_tone = 3;
                    model.detail = text(if status.ready {
                        "upgradeDescCard"
                    } else {
                        "upgradeTunDesc"
                    });
                } else if status.needs_repair {
                    model.status = text("statusNeedsRepair");
                    model.status_tone = 3;
                    model.detail = text("repairDesc");
                } else if status.ready {
                    model.status = text("statusInstalled");
                    model.status_tone = 2;
                    model.detail = text("pageSub");
                } else if status.installed {
                    model.status = text("statusTunNotReady");
                    model.detail = text("restoreTunDesc");
                } else {
                    model.status = text("statusNotInstalled");
                    model.detail = text("noneDesc");
                }
                if state.may_migrate(platform) {
                    action(ReviewHelperMigration, "stopAndUpgradeAction", true);
                } else if may_install(status) {
                    if status.needs_repair {
                        action(RepairHelper, "repairAction", true);
                    } else if status.upgradeable {
                        action(InstallHelper, "upgradeHelperAction", true);
                    } else if status.installed {
                        action(
                            InstallHelper,
                            if status.ready {
                                "checkOrRestoreAction"
                            } else {
                                "restoreOfflineAction"
                            },
                            false,
                        );
                    } else {
                        action(InstallHelper, "installAction", true);
                    }
                }
            } else if state.busy {
                model.status = text("statusChecking");
                model.status_tone = 1;
            }
            action(ReadHelper, "recheck", false);
            if state.may_uninstall() {
                let risk = text("uninstallRisk");
                model.detail = if model.detail.is_empty() {
                    risk
                } else {
                    format!("{}\n{risk}", model.detail).into()
                };
                let armed = state.uninstall_until.is_some();
                action(
                    UninstallHelper,
                    if armed {
                        "uninstallConfirmAgain"
                    } else {
                        "uninstall"
                    },
                    armed,
                );
            }
            if !state.cleanup_pending() {
                if let Some(status) = &state.status {
                    model.copy_diagnostics = text("copyDiagnostics");
                    model.observations = ModelRc::new(VecModel::from(observations(status, text)));
                }
                if state.error.is_some() || state.feedback == Some("installFail") {
                    model.feedback_failed =
                        !model.feedback.is_empty() && state.error != Some(Code::Cancelled);
                    action(ViewHelperLogs, "viewLogsAction", false);
                }
                if state.status.as_ref().is_some_and(core_needs_app_update) {
                    actions.push(Row {
                        action: OpenHelperUpdate,
                        label: super::locale_text(lang, "settings.update.bannerAction").into(),
                        ..Row::default()
                    });
                }
            }
        }
        if let Some(key) = state.copy_failure {
            let failure = super::locale_text(lang, key);
            model.feedback = if model.feedback.is_empty() {
                failure.into()
            } else {
                format!("{}\n{failure}", model.feedback).into()
            };
        }
        let mut ordinary = Vec::new();
        let mut admission = Vec::new();
        let mut failures = Vec::new();
        for item in actions {
            match item.action {
                ReadHelper | OpenHelperUpdate if model.admission_warning => admission.push(item),
                ViewHelperLogs if model.feedback_failed => failures.push(item),
                _ => ordinary.push(item),
            }
        }
        model.actions = ModelRc::new(VecModel::from(ordinary));
        model.admission_actions = ModelRc::new(VecModel::from(admission));
        model.failure_actions = ModelRc::new(VecModel::from(failures));
        model
    }
}

fn observations(status: &Status, text: impl Fn(&str) -> SharedString) -> Vec<Row> {
    let row = |key, value| Row {
        label: text(key),
        detail: value,
        ..Row::default()
    };
    let observed = |value| {
        text(match value {
            Some(true) => "checkYes",
            Some(false) => "checkNo",
            None => "checkUnknown",
        })
    };
    let identity = |actual: &str, expected: &str| -> SharedString {
        let unknown = text("checkUnknown");
        let actual = if actual.is_empty() {
            unknown.as_str()
        } else {
            actual
        };
        let expected = if expected.is_empty() {
            unknown.as_str()
        } else {
            expected
        };
        format!(
            "{} · {actual}\n{} · {expected}",
            text("diagnosticObserved"),
            text("diagnosticExpected"),
        )
        .into()
    };
    let mut rows = vec![
        row("checkScope", SharedString::default()),
        row("checkInstallation", observed(Some(status.installed))),
        row("checkReady", observed(Some(status.ready))),
        row("checkLoaded", observed(status.loaded)),
        row(
            "diagnosticProtocol",
            identity(
                &status
                    .version
                    .map(|version| version.to_string())
                    .unwrap_or_default(),
                &status.expected_protocol_version.to_string(),
            ),
        ),
        row(
            "diagnosticBuild",
            identity(
                status.helper_build_id.as_deref().unwrap_or_default(),
                &status.expected_build_id,
            ),
        ),
    ];
    if let Some(core) = &status.selected_core {
        rows.extend([
            row("selectedCoreVersion", core.version.as_str().into()),
            row("selectedCoreId", core.id.as_str().into()),
            row(
                "selectedCoreProvider",
                core.provider_fingerprint.as_str().into(),
            ),
        ]);
    }
    rows
}

fn action_error_key(code: Option<Code>) -> &'static str {
    match code {
        Some(Code::Cancelled) => "actionError.cancelled",
        Some(Code::PartialCleanup) => "actionError.partialCleanup",
        Some(Code::AuthorizationIncomplete) => "actionError.authorizationIncomplete",
        Some(Code::ProxyRunning) => "actionError.proxyRunning",
        Some(Code::UpgradeDeferred) => "actionError.upgradeDeferred",
        Some(Code::Unsupported) => "actionError.unsupported",
        Some(Code::MissingAsset) => "actionError.missingAsset",
        Some(Code::BundleMismatch) => "actionError.bundleMismatch",
        Some(Code::NotReady) => "actionError.notReady",
        Some(Code::InvalidInstallation) => "actionError.invalidInstallation",
        Some(Code::TokenWriteFailed) => "actionError.tokenWriteFailed",
        Some(Code::ScriptWriteFailed) => "actionError.scriptWriteFailed",
        Some(Code::AuthorizationLaunchFailed) => "actionError.authorizationLaunchFailed",
        Some(Code::InstallerFailed) => "actionError.installerFailed",
        Some(Code::RegistrationFailed) => "actionError.registrationFailed",
        _ => "actionError.failed",
    }
}

#[cfg(test)]
mod tests;
