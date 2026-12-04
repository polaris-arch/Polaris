//! 隐私锁的系统认证：按平台判定系统凭据是否可用、发起认证。结果只在后端消费，网页拿不到插件。
//!
//! iOS / Android / macOS 走 `tauri-plugin-biometric`（设计 §4.1–4.3）；Windows 见 [`windows`]，Linux 见
//! [`linux`]。判定「不可用」只认设计 §4.0 列的确定性信号，取消与认证失败不算。日志只记错误码。

#[cfg(target_os = "linux")]
mod linux;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;

use tauri::AppHandle;
#[cfg(any(mobile, target_os = "macos"))]
use tauri_plugin_biometric::BiometricExt;

/// 系统认证失败的结果，对应 `privacy_authenticate` 的返回码。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AuthError {
    /// 用户或系统取消：前端不提示、不再自动弹。
    Canceled,
    /// 确定性信号判定系统凭据不可用（§4.0）：前端重新取解锁方式。
    Unavailable,
    /// 其它失败（认证没通过、接口出错）。
    Failed,
}

impl AuthError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Canceled => "PRIVACY_AUTH_CANCELED",
            Self::Unavailable => "PRIVACY_SYSTEM_AUTH_UNAVAILABLE",
            Self::Failed => "PRIVACY_AUTH_FAILED",
        }
    }
}

/// 系统凭据的可用性（§4.0、§1.3 K2）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Availability {
    Available,
    /// 账户确实没有配置凭据：iOS / macOS `passcodeNotSet`、Android 无锁屏、Linux `passwd -S` 为 `NP`、
    /// Windows 本机空密码账户。只有这一类会触发 P-R1。
    NoCredential,
    /// 环境性不可用（Linux 没有认证代理、action 未注册、policy 文件缺失、连不上 system bus）：账户有凭据，
    /// 只是此刻弹不出认证，不触发 P-R1。
    #[cfg_attr(
        not(target_os = "linux"),
        allow(dead_code, reason = "只有 Linux 会判出环境性不可用")
    )]
    Environment,
}

/// 系统凭据的可用性。只认确定性的不可用信号；拿不准时按可用处理，由认证结果再修正。
pub(crate) async fn availability(app: &AppHandle) -> Availability {
    let _ = app;
    #[cfg(target_os = "ios")]
    let available = tauri_plugin_polaris_ios::device_owner_auth_available()
        .await
        .unwrap_or(true);
    #[cfg(target_os = "android")]
    let available = crate::runtime::proxy::android_bridge::device_secure()
        .await
        .unwrap_or(true);
    #[cfg(target_os = "macos")]
    let available = macos_available();
    #[cfg(windows)]
    let available = windows::available();
    #[cfg(target_os = "linux")]
    let availability = linux::availability();
    // Linux 以外的不可用信号都表示账户没有凭据。
    #[cfg(not(target_os = "linux"))]
    let availability = if available {
        Availability::Available
    } else {
        Availability::NoCredential
    };
    availability
}

/// macOS：只有账户没有登录密码（`passcodeNotSet`）才判不可用；生物识别未录入等错误时登录密码仍可用。
/// 插件的 `status` 只查生物识别，没有 Touch ID 的 Mac 会被误判，所以直接问 `deviceOwnerAuthentication`。
#[cfg(target_os = "macos")]
fn macos_available() -> bool {
    use objc2_local_authentication::{LAContext, LAError, LAPolicy};
    // SAFETY: 新建的 LAContext 只在本函数内使用，canEvaluatePolicy 不弹任何界面。
    let result =
        unsafe { LAContext::new().canEvaluatePolicy_error(LAPolicy::DeviceOwnerAuthentication) };
    result.map_or_else(|error| error.code() != LAError::PasscodeNotSet.0, |()| true)
}

/// 系统认证用到的生物识别类型（`faceId` / `touchId` / `windowsHello`），用于按钮文字；拿不准时为 `None`。
/// Android 无法得知录入的是哪种生物识别，恒为 `None`（设计 §8 第 1 条）。
pub(crate) async fn biometry(app: &AppHandle) -> Option<&'static str> {
    let _ = app;
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    let biometry = apple_biometry(app).await;
    #[cfg(windows)]
    let biometry = windows::biometry().await;
    #[cfg(any(target_os = "android", target_os = "linux"))]
    let biometry = None;
    biometry
}

/// iOS / macOS：生物识别可用时取其类型（插件 `status` 只查生物识别，正合此用）。
#[cfg(any(target_os = "ios", target_os = "macos"))]
async fn apple_biometry(app: &AppHandle) -> Option<&'static str> {
    use tauri_plugin_biometric::BiometryType;
    let app = app.clone();
    // 插件调用是同步的，放进阻塞线程。
    let status = tauri::async_runtime::spawn_blocking(move || app.biometric().status())
        .await
        .ok()?
        .ok()
        .filter(|status| status.is_available)?;
    match status.biometry_type {
        BiometryType::TouchID => Some("touchId"),
        BiometryType::FaceID => Some("faceId"),
        BiometryType::None => None,
    }
}

pub(crate) async fn authenticate(app: &AppHandle, reason: &str) -> Result<(), AuthError> {
    #[cfg(any(mobile, target_os = "macos"))]
    let result = plugin_authenticate(app, reason).await;
    #[cfg(windows)]
    let result = windows::authenticate(app, reason).await;
    #[cfg(target_os = "linux")]
    let result = {
        let _ = (app, reason);
        linux::authenticate().await
    };
    result
}

/// iOS / Android / macOS：`deviceOwnerAuthentication`，生物识别失败或用户选择时转设备密码，由系统完成。
#[cfg(any(mobile, target_os = "macos"))]
async fn plugin_authenticate(app: &AppHandle, reason: &str) -> Result<(), AuthError> {
    let app = app.clone();
    let options = tauri_plugin_biometric::AuthOptions {
        allow_device_credential: true,
        title: Some("Polaris".to_owned()),
        ..Default::default()
    };
    let reason = reason.to_owned();
    // 插件调用是同步的，放进阻塞线程。
    tauri::async_runtime::spawn_blocking(move || app.biometric().authenticate(reason, options))
        .await
        .map_err(|_| AuthError::Failed)?
        .map_err(|error| {
            let code = plugin_error_code(&error);
            log::warn!("系统认证未通过: {}", code.unwrap_or("unknown"));
            classify_plugin_code(code)
        })
}

#[cfg(any(mobile, target_os = "macos"))]
fn plugin_error_code(error: &tauri_plugin_biometric::Error) -> Option<&str> {
    match error {
        #[cfg(mobile)]
        tauri_plugin_biometric::Error::PluginInvoke(
            tauri::plugin::mobile::PluginInvokeError::InvokeRejected(response),
        ) => response.code.as_deref(),
        #[cfg(desktop)]
        tauri_plugin_biometric::Error::AuthenticationFailed { code, .. }
        | tauri_plugin_biometric::Error::Unavailable { code, .. } => code.as_deref(),
        _ => None,
    }
}

/// 插件错误码（iOS / Android / macOS 同一套标识）→ 认证结果。
#[cfg(any(mobile, target_os = "macos"))]
fn classify_plugin_code(code: Option<&str>) -> AuthError {
    match code {
        Some("userCancel" | "systemCancel" | "appCancel") => AuthError::Canceled,
        Some("passcodeNotSet") => AuthError::Unavailable,
        _ => AuthError::Failed,
    }
}

/// Windows Hello 的 `UserConsentVerificationResult` → 认证结果。0 = Verified，6 = Canceled；
/// 其余（设备忙、重试次数用尽、未配置）算失败，Hello 未配置时根本不会走到这里（先查过可用性）。
#[cfg(any(windows, test))]
fn classify_hello(result: i32) -> Result<(), AuthError> {
    match result {
        0 => Ok(()),
        6 => Err(AuthError::Canceled),
        _ => Err(AuthError::Failed),
    }
}

/// Windows 第二级：`LogonUserW` 的结果（失败时为 Win32 错误码）→ 认证结果。
///
/// - `same_user`：凭据所属账户与本进程用户的 SID 一致；不一致一律拒绝，防止输入别的账户。
/// - `blank`：提交的密码为空。当前账户空密码时登录成功，说明账户没有凭据，判为不可用（§4.0）。
/// - `local`：账户属于本机账户库（不是域账户）。`ERROR_ACCOUNT_RESTRICTION`（1327）是通用的账户限制码，
///   只有「Limit local account use of blank passwords to console logon only」这条只管本机账户的策略
///   才能说明是空密码，所以只在本机账户提交空密码时判为不可用，其余按失败处理。
/// - 其余（`ERROR_LOGON_FAILURE` 1326 密码错等）算失败；不自动重试，每次输错都计入账户锁定。
#[cfg(any(windows, test))]
fn classify_logon(
    logon: Result<(), u32>,
    same_user: bool,
    blank: bool,
    local: bool,
) -> Result<(), AuthError> {
    const ERROR_ACCOUNT_RESTRICTION: u32 = 1327;
    match logon {
        _ if !same_user => Err(AuthError::Failed),
        Ok(()) if blank => Err(AuthError::Unavailable),
        Err(ERROR_ACCOUNT_RESTRICTION) if blank && local => Err(AuthError::Unavailable),
        Ok(()) => Ok(()),
        Err(_) => Err(AuthError::Failed),
    }
}

/// polkit `CheckAuthorization` 的回包 → 认证结果。用户关掉认证框时 details 带 `polkit.dismissed`；
/// 未授权且 `is_challenge` 表示没有认证代理可弹框（`pkcheck` 退出码 2），判为不可用。
#[cfg(any(target_os = "linux", test))]
fn classify_polkit(authorized: bool, challenge: bool, dismissed: bool) -> Result<(), AuthError> {
    if authorized {
        Ok(())
    } else if dismissed {
        Err(AuthError::Canceled)
    } else if challenge {
        Err(AuthError::Unavailable)
    } else {
        Err(AuthError::Failed)
    }
}
