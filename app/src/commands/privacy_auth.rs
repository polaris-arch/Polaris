//! 隐私锁的系统认证：按平台判定系统凭据是否可用、发起认证。结果只在后端消费，网页拿不到插件。
//!
//! 系统认证由现役宿主发起。只有确定的凭据移除信号才改变凭据策略；取消和认证拒绝保持锁定。

#[cfg(target_os = "linux")]
mod linux;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;

use std::sync::atomic::{AtomicBool, Ordering};

/// 系统认证失败的结果，供原生隐私锁和各平台权限入口共用。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AuthError {
    /// 用户或系统取消：前端不提示、不再自动弹。
    Canceled,
    /// 账户确实没有凭据（§4.0，如 `passcodeNotSet`、Windows 本机空密码）：前端重新取解锁方式。
    Unavailable,
    /// 环境性不可用：不是用户造成的错误（认证代理或服务不在、接口出错等）。记到下一次认证（[`ENVIRONMENT`]），
    /// 期间改用 Polaris 密码；前端同样重新取解锁方式。
    Environment,
    /// 用户输错或认证被判否（含重试用尽、锁定）。不改解锁方式，免得故意输错就能把系统认证降成密码。
    Failed,
}

impl AuthError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Canceled => "PRIVACY_AUTH_CANCELED",
            Self::Unavailable | Self::Environment => "PRIVACY_SYSTEM_AUTH_UNAVAILABLE",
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
    /// 环境性不可用（上一次认证判出 [`AuthError::Environment`]、Linux policy 文件缺失或以 root 运行）：账户有凭据，
    /// 只是此刻认证不成，改用 Polaris 密码，不触发 P-R1。
    Environment,
}

/// 上一次认证判出的环境性不可用（M1，各平台通用）。只记到下一次认证：每次认证按结果覆盖它，代理或服务
/// 恢复后就回到 `Available`。它只让解锁改走 Polaris 密码，不直接解锁、不关开关。
static ENVIRONMENT: AtomicBool = AtomicBool::new(false);

/// 把一次认证结果记进 [`ENVIRONMENT`]：环境性不可用置位，其余结果（含成功）清掉。
pub(crate) fn remember(result: Result<(), AuthError>) -> Result<(), AuthError> {
    ENVIRONMENT.store(result == Err(AuthError::Environment), Ordering::Relaxed);
    result
}

/// 进入新一轮锁定时清掉 [`ENVIRONMENT`]：每轮锁定先试系统认证，上一轮判出的环境性不可用不带过来。
/// 移动端密码形态没有「改用系统验证」入口，不清的话会一直走密码直到进程退出。
pub(crate) fn forget_environment() {
    ENVIRONMENT.store(false, Ordering::Relaxed);
}

/// 平台判为可用、但上一次认证判出环境性不可用时，按环境性不可用。确无凭据优先。
fn remembered(availability: Availability) -> Availability {
    if availability == Availability::Available && ENVIRONMENT.load(Ordering::Relaxed) {
        Availability::Environment
    } else {
        availability
    }
}

#[cfg(target_os = "ios")]
pub(crate) async fn native_ios_availability() -> Availability {
    native_ios_capability().await.0
}

#[cfg(target_os = "ios")]
pub(crate) async fn native_ios_capability() -> (Availability, u8) {
    let (available, biometry) = polaris_ios_services::device_owner_auth_capability()
        .await
        .unwrap_or((true, 0));
    let availability = remembered(if available {
        Availability::Available
    } else {
        Availability::NoCredential
    });
    (availability, biometry)
}

#[cfg(desktop)]
pub(crate) async fn desktop_biometry() -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    {
        use objc2_local_authentication::{LABiometryType, LAContext, LAPolicy};
        let context = unsafe { LAContext::new() };
        // This only detects available biometrics. The actual prompt still
        // requests DeviceOwnerAuthentication with login-password fallback.
        unsafe {
            context.canEvaluatePolicy_error(LAPolicy::DeviceOwnerAuthenticationWithBiometrics)
        }
        .ok()?;
        match unsafe { context.biometryType() } {
            LABiometryType::TouchID => Some("unlockWithTouchId"),
            LABiometryType::FaceID => Some("unlockWithFaceId"),
            _ => None,
        }
    }
    #[cfg(windows)]
    {
        windows::biometry().await.map(|_| "unlockWithHello")
    }
    #[cfg(target_os = "linux")]
    {
        None
    }
}

#[cfg(desktop)]
pub(crate) fn desktop_availability() -> Availability {
    #[cfg(target_os = "macos")]
    let available = macos_available();
    #[cfg(windows)]
    let available = windows::available();
    #[cfg(target_os = "linux")]
    let availability = linux::availability();
    #[cfg(not(target_os = "linux"))]
    let availability = if available {
        Availability::Available
    } else {
        Availability::NoCredential
    };
    remembered(availability)
}

#[cfg(target_os = "android")]
pub(crate) async fn native_android_availability() -> Availability {
    let capability = match crate::runtime::proxy::android_bridge::device_secure().await {
        Ok(true) => Availability::Available,
        Ok(false) => Availability::NoCredential,
        Err(_) => Availability::Environment,
    };
    remembered(capability)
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

/// A native host supplies its current Win32 HWND from the UI thread. On Mac
/// and Linux the system authentication agent presents its own window.
#[cfg(desktop)]
pub(crate) async fn authenticate_desktop(
    window: Option<isize>,
    reason: &str,
) -> Result<(), AuthError> {
    #[cfg(windows)]
    {
        match window {
            Some(hwnd) if hwnd != 0 => windows::authenticate(hwnd, reason).await,
            _ => Err(AuthError::Canceled),
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = window;
        authenticate_macos(reason).await
    }
    #[cfg(target_os = "linux")]
    {
        let _ = (window, reason);
        linux::authenticate().await
    }
}

#[cfg(target_os = "macos")]
async fn authenticate_macos(reason: &str) -> Result<(), AuthError> {
    use block2::RcBlock;
    use objc2::{rc::autoreleasepool, runtime::Bool};
    use objc2_foundation::{NSError, NSString};
    use objc2_local_authentication::{LAContext, LAPolicy};

    if reason.trim().is_empty() {
        return Err(AuthError::Environment);
    }
    let reason = reason.to_owned();
    tokio::task::spawn_blocking(move || {
        autoreleasepool(|_| {
            // SAFETY: a new context is confined to this invocation. The OS reply
            // retains only a thread-safe sender and reads NSError in the callback.
            let context = unsafe { LAContext::new() };
            let reason = NSString::from_str(&reason);
            let (send, receive) = std::sync::mpsc::channel();
            let reply = RcBlock::new(move |succeeded: Bool, error: *mut NSError| {
                let result = if succeeded.as_bool() {
                    Ok(())
                } else if let Some(error) = unsafe { error.as_ref() } {
                    let code = error.code() as i64;
                    log::warn!("macOS system authentication ended with LAError {code}");
                    Err(classify_la_error(code))
                } else {
                    Err(AuthError::Failed)
                };
                let _ = send.send(result);
            });
            unsafe {
                context.setTouchIDAuthenticationAllowableReuseDuration(0.0);
                context.evaluatePolicy_localizedReason_reply(
                    LAPolicy::DeviceOwnerAuthentication,
                    &reason,
                    &reply,
                );
            }
            receive.recv().unwrap_or(Err(AuthError::Environment))
        })
    })
    .await
    .unwrap_or(Err(AuthError::Environment))
}

#[cfg(target_os = "ios")]
pub(crate) async fn native_ios_authenticate(reason: &str) -> Result<(), AuthError> {
    ios_authenticate(reason).await
}

/// iOS 系统 owner 返回完整的 LocalAuthentication 回执。
#[cfg(target_os = "ios")]
async fn ios_authenticate(reason: &str) -> Result<(), AuthError> {
    let locked = super::config::PRIVACY_MODE.load(Ordering::Relaxed);
    match polaris_ios_services::authenticate_device_owner(reason, locked).await {
        Ok(None) => Ok(()),
        Ok(Some(code)) => {
            log::warn!("系统认证未通过: LAError {code}");
            Err(classify_la_error(code))
        }
        Err(_) => {
            log::warn!("系统认证未通过: 插件调用失败");
            Err(AuthError::Environment)
        }
    }
}

/// Apple 平台的 `LAError` 码 → 认证结果，与 Android 插件同一套分法：
///
/// - 取消：-2 `userCancel`、-4 `systemCancel`、-9 `appCancel`、-3 `userFallback`、-1004 `notInteractive`，
///   另加 -1003：系统认证框无人理会约 5 分钟后由系统超时收回（未公开的码，真机实测），与系统取消同类。
/// - -5 `passcodeNotSet`：账户确无凭据。
/// - 失败：-1 `authenticationFailed`（含非 `LAError` 的未知错误）、-8 `biometryLockout`。
/// - 其余（-6 `biometryNotAvailable`、-7 `biometryNotEnrolled`、-10 `invalidContext`、没见过的码）：环境性不可用。
#[cfg(any(target_os = "ios", target_os = "macos", test))]
fn classify_la_error(code: i64) -> AuthError {
    match code {
        -2 | -4 | -9 | -3 | -1004 | -1003 => AuthError::Canceled,
        -5 => AuthError::Unavailable,
        -1 | -8 => AuthError::Failed,
        _ => AuthError::Environment,
    }
}

/// Windows Hello 的 `UserConsentVerificationResult` → 认证结果。0 = Verified，6 = Canceled，
/// 5 = RetriesExhausted（反复验证没通过，算失败）；其余（1 设备不在、2 未配置、3 策略禁用、4 设备忙）
/// 不是用户造成的，算环境性不可用。
#[cfg(any(windows, test))]
fn classify_hello(result: i32) -> Result<(), AuthError> {
    match result {
        0 => Ok(()),
        6 => Err(AuthError::Canceled),
        5 => Err(AuthError::Failed),
        _ => Err(AuthError::Environment),
    }
}

/// Windows 第二级：`LogonUserW` 的结果（失败时为 Win32 错误码）→ 认证结果。
///
/// - `same_user`：凭据所属账户与本进程用户的 SID 一致；不一致一律拒绝，防止输入别的账户。
/// - `blank`：提交的密码为空。当前账户空密码时登录成功，说明账户没有凭据，判为不可用（§4.0）。
/// - `local`：账户属于本机账户库（不是域账户）。`ERROR_ACCOUNT_RESTRICTION`（1327）是通用的账户限制码，
///   只有「Limit local account use of blank passwords to console logon only」这条只管本机账户的策略
///   才能说明是空密码，所以只在本机账户提交空密码时判为不可用，其余按失败处理。
/// - 输入决定的错误算失败：`ERROR_LOGON_FAILURE`（1326 密码错）、1327、`ERROR_ACCOUNT_LOCKED_OUT`
///   （1909，连续输错）。不自动重试，每次输错都计入账户锁定。
/// - 当前账户的其余错误（如 1311 没有登录服务器、1314 缺特权、1385 未授予登录类型）不是用户造成的，
///   算环境性不可用。别的账户一律失败在前，免得填一个停用账户就能降级。
#[cfg(any(windows, test))]
fn classify_logon(
    logon: Result<(), u32>,
    same_user: bool,
    blank: bool,
    local: bool,
) -> Result<(), AuthError> {
    const ERROR_LOGON_FAILURE: u32 = 1326;
    const ERROR_ACCOUNT_RESTRICTION: u32 = 1327;
    const ERROR_ACCOUNT_LOCKED_OUT: u32 = 1909;
    match logon {
        _ if !same_user => Err(AuthError::Failed),
        Ok(()) if blank => Err(AuthError::Unavailable),
        Err(ERROR_ACCOUNT_RESTRICTION) if blank && local => Err(AuthError::Unavailable),
        Ok(()) => Ok(()),
        Err(ERROR_LOGON_FAILURE | ERROR_ACCOUNT_RESTRICTION | ERROR_ACCOUNT_LOCKED_OUT) => {
            Err(AuthError::Failed)
        }
        Err(_) => Err(AuthError::Environment),
    }
}

/// polkit `CheckAuthorization` 的回包 → 认证结果。用户关掉认证框时 details 带 `polkit.dismissed`；
/// 未授权且 `is_challenge` 表示没有认证代理可弹框（`pkcheck` 退出码 2），算环境性不可用；其余未授权是
/// 认证被判否（如连输错密码），算失败。调用本身出错见 `linux::check_authorization`。
#[cfg(any(target_os = "linux", test))]
fn classify_polkit(authorized: bool, challenge: bool, dismissed: bool) -> Result<(), AuthError> {
    if authorized {
        Ok(())
    } else if dismissed {
        Err(AuthError::Canceled)
    } else if challenge {
        Err(AuthError::Environment)
    } else {
        Err(AuthError::Failed)
    }
}
