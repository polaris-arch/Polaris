use std::sync::Arc;

use polaris_core_supervisor::admitted_payload::{
    check_selected_capability, AdmissionError, AdmissionErrorKind, RecoveryAction,
};
use polaris_updater::extract_version_token;

use crate::runtime::{core_identity, proxy, AppRuntime};

#[derive(Debug)]
pub(crate) struct CoreVersionInfo {
    pub(crate) packaged_version: String,
    pub(crate) bundled_version: String,
    pub(crate) patch_set: Option<String>,
    pub(crate) refusal: Option<CoreRefusal>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CoreRefusal {
    pub(crate) kind: AdmissionErrorKind,
    pub(crate) recovery: RecoveryAction,
}

pub(crate) async fn read_core_version_info(
    state: Arc<AppRuntime>,
) -> Result<CoreVersionInfo, tokio::task::JoinError> {
    tokio::task::spawn_blocking(move || {
        let updater = state.updater();
        let mut info = core_version_info(
            &updater.read_core_version_line(),
            updater.bundled_core_version(),
            updater.bundled_core_patch_set(),
        );
        let purpose = core_identity::ExecPurpose::CheckConfig;
        // Diagnostics read admission without starting a Core or changing helper ownership.
        info.refusal = core_admission_info(check_selected_capability(purpose), || {
            let path = proxy::resolve_core_candidate()
                .map_err(|error| core_identity::selection_error(error, purpose))?;
            core_identity::acquire_at(&path, purpose).map(|_| ())
        });
        info
    })
    .await
}

/// A static capability refusal is reported without attempting admission.
pub(super) fn core_admission_info(
    capability: Result<(), AdmissionError>,
    direct: impl FnOnce() -> Result<(), AdmissionError>,
) -> Option<CoreRefusal> {
    let (kind, recovery) = match capability {
        Err(error) => (error.kind, RecoveryAction::None),
        Ok(()) => {
            let error = direct().err()?;
            (error.kind, error.recovery)
        }
    };
    Some(CoreRefusal { kind, recovery })
}

/// Preserve an absent reported version separately from the bundled manifest.
pub(super) fn core_version_info(
    version_line: &str,
    bundled_version: &str,
    patch_set: Option<&str>,
) -> CoreVersionInfo {
    CoreVersionInfo {
        packaged_version: extract_version_token(version_line),
        bundled_version: bundled_version.to_owned(),
        patch_set: patch_set.map(str::to_owned),
        refusal: None,
    }
}
