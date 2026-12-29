use std::sync::{Arc, Mutex};

use polaris_core_supervisor::admitted_payload::{AdmissionErrorKind as Kind, RecoveryAction};
use polaris_slint_desktop_surface::{Dashboard, DesktopCoreInfo};
use slint::SharedString;
use tokio::runtime::Handle;

use crate::commands::{
    helper::read_helper_status,
    updater::{read_core_version_info, CoreRefusal, CoreVersionInfo},
};
use crate::i18n::{runtime_lang, Lang};
use crate::runtime::{
    helper::{SelectedCoreSnapshot, SelectedCoreState},
    AppRuntime,
};

use super::locale_text;

#[derive(Default)]
struct Observation {
    versions: Option<CoreVersionInfo>,
    selected: Option<SelectedCoreSnapshot>,
}

#[derive(Default)]
struct State {
    requested: Option<u64>,
    busy: bool,
    observation: Observation,
    copy_failed: bool,
}

pub(super) struct CoreInfoView {
    owner: Arc<AppRuntime>,
    executor: Handle,
    state: Arc<Mutex<State>>,
}

impl CoreInfoView {
    pub(super) fn new(owner: Arc<AppRuntime>, executor: Handle) -> Self {
        Self {
            owner,
            executor,
            state: Default::default(),
        }
    }

    pub(super) fn sync(&self, revision: Option<u64>) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if state.requested == revision {
            return;
        }
        state.requested = None;
        state.observation = Observation::default();
        state.copy_failed = false;
        let Some(revision) = revision.filter(|_| !state.busy) else {
            return;
        };
        state.requested = Some(revision);
        state.busy = true;
        drop(state);

        let owner = self.owner.clone();
        let shared = self.state.clone();
        drop(self.executor.spawn(async move {
            let (versions, helper) = tokio::join!(
                read_core_version_info(owner.clone()),
                read_helper_status(&owner)
            );
            if let Ok(mut state) = shared.lock() {
                state.busy = false;
                if state.requested == Some(revision) {
                    state.observation = Observation {
                        versions: versions.ok(),
                        selected: helper.ok().and_then(|r| r.data?.selected_core),
                    };
                }
            }
        }));
    }

    pub(super) fn model(&self, lang: Lang) -> DesktopCoreInfo {
        let text = |key| -> SharedString { locale_text(lang, key).into() };
        let value = |value: Option<&str>| -> SharedString {
            value.filter(|v| !v.is_empty()).unwrap_or("—").into()
        };
        let Ok(state) = self.state.lock() else {
            return Default::default();
        };
        let versions = state.observation.versions.as_ref();
        let selected = state.observation.selected.as_ref();
        let refusal = versions.and_then(|v| v.refusal);
        let patch_set = versions.and_then(|v| v.patch_set.as_deref());
        DesktopCoreInfo {
            title: text("settings.update.coreCard"),
            packaged_label: text("settings.update.corePackaged"),
            packaged_version: value(versions.map(|v| v.packaged_version.as_str())),
            bundled_label: text("settings.update.coreBundled"),
            bundled_version: value(versions.map(|v| v.bundled_version.as_str())),
            version_detail: text("settings.update.coreInfoTip"),
            selected_label: text("helper.selectedCoreVersion"),
            selected_version: value(selected.map(|v| v.version.as_str())),
            state_label: text("helper.selectedCoreState"),
            state_value: text(selected.map_or("helper.checkUnknown", |v| state_key(v.state))),
            state_detail: text("helper.checkScope"),
            warning: refusal.map_or_else(SharedString::default, |r| text(refusal_key(r.kind))),
            reinstall: refusal
                .filter(|r| should_offer_reinstall(*r))
                .map_or_else(SharedString::default, |_| text("coreRecovery.reinstall")),
            update: refusal
                .filter(|r| r.kind == Kind::UnsupportedCapability)
                .map_or_else(SharedString::default, |_| {
                    text("settings.about.checkUpdate")
                }),
            diagnostics: text("helper.coreDiagnosticsTitle"),
            id_label: text("helper.selectedCoreId"),
            id_value: selected
                .and_then(|v| digest(&v.id))
                .map_or_else(|| text("helper.checkUnknown"), SharedString::from),
            provider_label: text("helper.selectedCoreProvider"),
            provider_value: selected
                .and_then(|v| digest(&v.provider_fingerprint))
                .map_or_else(|| text("helper.checkUnknown"), SharedString::from),
            provider_detail: text("helper.providerFingerprintTip"),
            patch_label: text("settings.update.corePatchSet"),
            patch_set: patch_set.unwrap_or_default().into(),
            copy: text("helper.copyDiagnostics"),
            copy_enabled: selected.is_some(),
            copy_feedback: if state.copy_failed {
                text("helper.diagnosticsCopyFailed")
            } else {
                SharedString::default()
            },
        }
    }

    pub(super) fn copy_diagnostics(&self, ui: &Dashboard, revision: u64) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let Some(selected) = state
            .observation
            .selected
            .as_ref()
            .filter(|_| state.requested == Some(revision))
        else {
            return;
        };
        let copied = crate::slint_host::write_clipboard(&diagnostics(selected)).is_ok();
        state.copy_failed = !copied;
        drop(state);
        if copied {
            let lang = runtime_lang(Some(&self.owner));
            ui.invoke_show_toast(locale_text(lang, "helper.diagnosticsCopied").into());
        }
    }
}

fn refusal_key(kind: Kind) -> &'static str {
    match kind {
        Kind::UnsupportedExactObject => "helper.coreAdmission.unsupportedExactObject",
        Kind::UnsupportedCapability => "helper.coreAdmission.unsupportedCapability",
        Kind::Missing | Kind::Mismatch | Kind::Changed => "helper.coreAdmission.damaged",
        Kind::Busy => "helper.coreAdmission.busy",
        Kind::LoaderPolicy | Kind::Unknown | Kind::Io => "helper.coreAdmission.unavailable",
    }
}

fn should_offer_reinstall(refusal: CoreRefusal) -> bool {
    matches!(
        refusal.kind,
        Kind::UnsupportedExactObject | Kind::LoaderPolicy
    ) || (refusal.kind.is_payload_damage()
        && refusal.recovery == RecoveryAction::ReinstallCurrentApp)
}

fn state_key(state: SelectedCoreState) -> &'static str {
    match state {
        SelectedCoreState::Present => "helper.coreState.present",
        SelectedCoreState::Absent => "helper.coreState.absent",
        SelectedCoreState::Invalid => "helper.coreState.invalid",
        SelectedCoreState::Unavailable => "helper.coreState.unavailable",
    }
}

fn digest(value: &str) -> Option<&str> {
    (value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then_some(value)
}

fn diagnostics(selected: &SelectedCoreSnapshot) -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "selectedCore": {
            "id": digest(&selected.id),
            "providerFingerprint": digest(&selected.provider_fingerprint),
            "state": selected.state,
        }
    }))
    .expect("fixed text and enum payload")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_exposes_only_selected_core_state_and_checked_identifiers() {
        let provider = "a".repeat(64);
        let selected = SelectedCoreSnapshot {
            id: "/private/selected-core".into(),
            version: "untrusted/version".into(),
            provider_fingerprint: provider.clone(),
            state: SelectedCoreState::Unavailable,
            admission: Some("internal refusal".into()),
        };
        let payload: serde_json::Value = serde_json::from_str(&diagnostics(&selected)).unwrap();
        assert_eq!(
            payload,
            serde_json::json!({"selectedCore": {
                "id": null,
                "providerFingerprint": provider,
                "state": "unavailable"
            }})
        );
        assert_eq!(digest(&"F".repeat(64)), None);
        assert_eq!(digest(&"0".repeat(63)), None);
    }
}
