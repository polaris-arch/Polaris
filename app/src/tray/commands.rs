//! The runtime-owned update workflow used by the native tray and settings.

use std::sync::Arc;

use polaris_updater::popup::{invitation::PopupInvitation, UpdatePopupState};

use crate::i18n::key;
use crate::runtime::updater::UpdaterRuntime;

/// Renderer-neutral receipt for the existing tray check. A successful popup
/// receipt certifies the update window presenter returned success, not that a
/// new update is merely available or that anything has been installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayUpdateCheckReceipt {
    NoUpdate,
    PopupPresented,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayUpdateCheckFailure {
    CheckFailed,
    IncompleteUpdateInfo,
    PopupFailed,
}

impl TrayUpdateCheckFailure {
    pub(crate) const fn message_key(self) -> &'static str {
        match self {
            Self::CheckFailed => key::TRAY_UPDATE_CHECK_FAILED,
            Self::IncompleteUpdateInfo => key::NATIVE_UPDATE_INFO_INCOMPLETE,
            Self::PopupFailed => key::NATIVE_UPDATE_POPUP_FAILED,
        }
    }
}

/// Renderer callers must use the same live updater, package version, configured
/// release channel and real popup presenter. Call from the existing async
/// lane, not synchronously inside the tray event callback.
pub(crate) async fn check_for_tray_update<F>(
    state: &crate::runtime::AppRuntime,
    current: String,
    expected_channel: Option<bool>,
    present_popup: impl FnOnce(Arc<UpdaterRuntime>, UpdatePopupState) -> F,
) -> Result<TrayUpdateCheckReceipt, TrayUpdateCheckFailure>
where
    F: std::future::Future<Output = Result<(), String>>,
{
    let channel = || {
        state
            .config()
            .with_current(crate::commands::updater::app_update_channel_is_prerelease)
            .map_err(|_| TrayUpdateCheckFailure::CheckFailed)
    };
    let include_prerelease = channel()?;
    if expected_channel.is_some_and(|expected| expected != include_prerelease) {
        return Err(TrayUpdateCheckFailure::CheckFailed);
    }
    let request = crate::commands::updater::AppUpdateCheckRequest::newer(
        current.clone(),
        Some(include_prerelease),
    );
    let resp = crate::commands::updater::run_app_update_check(state, request).await;
    // A saved channel change while the settings request was in flight must
    // not open a reminder for the previous channel.
    if channel()? != include_prerelease {
        return Err(TrayUpdateCheckFailure::CheckFailed);
    }
    if !resp.success {
        log::warn!(
            "托盘检查更新失败: {}",
            resp.error.as_deref().unwrap_or("no error detail")
        );
        return Err(TrayUpdateCheckFailure::CheckFailed);
    }
    let invitation = match PopupInvitation::from_successful_check(
        resp.data.as_ref(),
        current,
        include_prerelease,
    ) {
        Ok(Some(invitation)) => invitation,
        Ok(None) => return Ok(TrayUpdateCheckReceipt::NoUpdate),
        Err(_) => {
            log::warn!("托盘检查更新：hasUpdate 为真但缺 updateInfo.version，跳过弹窗");
            return Err(TrayUpdateCheckFailure::IncompleteUpdateInfo);
        }
    };
    let popup = invitation.into_state();
    match present_popup(Arc::clone(&state.updater), popup).await {
        Ok(()) => Ok(TrayUpdateCheckReceipt::PopupPresented),
        Err(error) => {
            log::warn!("托盘打开更新提醒失败: {error}");
            Err(TrayUpdateCheckFailure::PopupFailed)
        }
    }
}
