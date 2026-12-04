//! 隐私锁的系统认证：按平台判定系统凭据是否可用、发起认证。结果只在后端消费，网页拿不到插件。

use tauri::AppHandle;

/// 系统认证失败的结果，对应 `privacy_authenticate` 的返回码。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AuthError {
    /// 确定性信号判定系统凭据不可用（§4.0）：前端重新取解锁方式。
    Unavailable,
}

impl AuthError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Unavailable => "PRIVACY_SYSTEM_AUTH_UNAVAILABLE",
        }
    }
}

/// 系统凭据是否可用。只认确定性的不可用信号；拿不准时按可用处理，由认证结果再修正。
pub(crate) async fn available(_app: &AppHandle) -> bool {
    false
}

/// 系统认证用到的生物识别类型（`faceId` / `touchId`），用于按钮文字；拿不准时为 `None`。
pub(crate) async fn biometry(_app: &AppHandle) -> Option<&'static str> {
    None
}

pub(crate) async fn authenticate(_app: &AppHandle, _reason: &str) -> Result<(), AuthError> {
    Err(AuthError::Unavailable)
}
