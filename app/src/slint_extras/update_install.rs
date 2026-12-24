//! Use the current updater publication for display and its original custody
//! to authorize installing the exact download the user sees.

use std::path::Path;

use polaris_updater::progress::{ProgressDisplay, ProgressDisplayPhase};
use serde_json::Value;

use crate::response::ApiResponse;
use crate::runtime::updater::PortableHandoffStatus;
use crate::runtime::AppRuntime;

use super::update_popup::PopupHost;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct InstallOffer {
    // Internal identity only. The Slint view never receives the path or frame.
    frame: Value,
    path: String,
}

impl InstallOffer {
    pub(crate) fn version(&self) -> &str {
        self.frame["updateInfo"]["version"]
            .as_str()
            .unwrap_or_default()
    }

    /// Displayed only in the portable installer advisory. The path is never
    /// returned by the view or used to authorize a later request.
    pub(crate) fn archive_name(&self) -> &str {
        &self.path
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Transfer {
    Downloading {
        version: String,
        percentage: Option<u8>,
    },
    Downloaded {
        version: String,
        offer: Option<InstallOffer>,
    },
    ManualPending {
        completion_unverified: bool,
        archive: String,
        program_dir: String,
    },
    Failed,
}

fn portable_handoff(runtime: &AppRuntime, version: &str) -> Option<Transfer> {
    if !cfg!(windows) {
        return None;
    }
    let pending = runtime.updater().state().pending_portable_update?;
    let status = pending.handoff_status(version, Path::new(&pending.archive).is_file())?;
    Some(Transfer::ManualPending {
        completion_unverified: status == PortableHandoffStatus::CompletionUnverified,
        archive: pending.archive,
        program_dir: pending.program_dir,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CurrentDownload {
    Downloaded,
    Unavailable,
    Failed,
}

impl PopupHost {
    pub(crate) fn read_transfer(&self) -> Option<Transfer> {
        let runtime = self.runtime.upgrade()?;
        let updater = runtime.updater();
        let feed = updater.progress_feed();
        let Some(receipt) = feed.receipt() else {
            return portable_handoff(&runtime, &self.version);
        };
        let ProgressDisplay {
            phase,
            version,
            percentage,
            ..
        } = receipt.display()?;
        let version = version.unwrap_or_default().to_owned();
        let transfer = match phase {
            ProgressDisplayPhase::Downloading => Transfer::Downloading {
                version,
                percentage,
            },
            ProgressDisplayPhase::Downloaded => {
                let frame = feed.snapshot()?;
                let offer = frame
                    .get("filePath")
                    .and_then(Value::as_str)
                    .filter(|path| {
                        frame["verified"] == true
                            && updater.custody.admits_install(Path::new(path)).is_ok()
                    })
                    .map(str::to_owned)
                    .map(|path| InstallOffer { frame, path });
                Transfer::Downloaded { version, offer }
            }
            ProgressDisplayPhase::Failed => Transfer::Failed,
        };
        // Both the read-only view and any copied path must describe the same
        // publication at this boundary. A new publication gets the next tick.
        feed.is_current(&receipt).then_some(transfer)
    }

    pub(crate) async fn install_offer(
        &self,
        offer: InstallOffer,
        confirmed: bool,
    ) -> ApiResponse<Value> {
        let Some(product) = self.install_product.upgrade() else {
            return ApiResponse::err("The desktop updater is no longer available");
        };
        if !product
            .runtime
            .updater()
            .last_progress()
            .is_some_and(|frame| frame == offer.frame)
        {
            return ApiResponse::err_with_code(
                "The update package changed. Check it again before installing.",
                "updateTrustRequired",
            );
        }
        crate::commands::updater::install_desktop_update(
            &product,
            &self.app_cache_dir,
            &self.version,
            offer.path,
            confirmed,
        )
        .await
        .unwrap_or_else(|()| ApiResponse::err("The app update operation failed"))
    }

    /// Re-download only the installed version through the existing release
    /// selector and custody gate. Installation remains a separate gesture.
    pub(crate) async fn redownload_current(&self) -> CurrentDownload {
        use crate::commands::updater::{self, AppUpdateCheckRequest};
        let Some(runtime) = self.runtime.upgrade() else {
            return CurrentDownload::Failed;
        };
        if matches!(self.read_transfer(), Some(Transfer::Downloading { .. })) {
            return CurrentDownload::Failed;
        }
        let include_pre = runtime
            .config()
            .with_current(updater::app_update_channel_is_prerelease)
            .unwrap_or(false);
        let receipt = updater::run_app_update_check(
            &runtime,
            AppUpdateCheckRequest::current(self.version.clone(), include_pre),
        )
        .await;
        if !receipt.success {
            return CurrentDownload::Failed;
        }
        let Some(info) = receipt.data.and_then(|body| {
            body.get("updateInfo")
                .filter(|info| !info.is_null())
                .cloned()
        }) else {
            return CurrentDownload::Unavailable;
        };
        match updater::run_app_update_download(&runtime, info, None, || {
            Ok(self.app_cache_dir.clone())
        })
        .await
        {
            Ok(receipt) if receipt.success => CurrentDownload::Downloaded,
            _ => CurrentDownload::Failed,
        }
    }

    pub(crate) fn clear_manual_handoff(&self) -> Result<(), String> {
        self.runtime
            .upgrade()
            .ok_or("The desktop updater is no longer available")?
            .updater()
            .clear_portable_handoff()
    }
}
