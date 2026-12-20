use super::{
    classify_hello, classify_la_error, classify_logon, classify_plugin_code, classify_polkit,
    remember, remembered, AuthError, Availability,
};

#[test]
fn privacy_auth_hello_result_classification() {
    assert_eq!(classify_hello(0), Ok(()));
    assert_eq!(classify_hello(6), Err(AuthError::Canceled));
    // 重试用尽是反复验证没通过：失败，不能借此降级。
    assert_eq!(classify_hello(5), Err(AuthError::Failed));
    // 设备不在、未配置、策略禁用、设备忙，以及没见过的值：环境性不可用。
    for result in [1, 2, 3, 4, 7] {
        assert_eq!(classify_hello(result), Err(AuthError::Environment));
    }
}

/// 插件错误码（iOS / Android / macOS）：取消、确无凭据、失败各有明确的码，其余一律环境性不可用。
#[test]
fn privacy_auth_plugin_code_classification() {
    for code in [
        "userCancel",
        "systemCancel",
        "appCancel",
        "userFallback",
        "notInteractive",
    ] {
        assert_eq!(
            classify_plugin_code(Some(code)),
            AuthError::Canceled,
            "{code}"
        );
    }
    assert_eq!(
        classify_plugin_code(Some("passcodeNotSet")),
        AuthError::Unavailable
    );
    for code in ["authenticationFailed", "biometryLockout"] {
        assert_eq!(
            classify_plugin_code(Some(code)),
            AuthError::Failed,
            "{code}"
        );
    }
    for code in [
        Some("biometryNotAvailable"),
        Some("biometryNotEnrolled"),
        Some("invalidContext"),
        Some("somethingNew"),
        None,
    ] {
        assert_eq!(
            classify_plugin_code(code),
            AuthError::Environment,
            "{code:?}"
        );
    }
}

/// iOS 原始 `LAError` 码：与插件码同一套分法；系统超时收回（-1003）算取消，不能降成密码。
#[test]
fn privacy_auth_la_error_classification() {
    for code in [-2, -4, -9, -3, -1004, -1003] {
        assert_eq!(classify_la_error(code), AuthError::Canceled, "{code}");
    }
    assert_eq!(classify_la_error(-5), AuthError::Unavailable);
    for code in [-1, -8] {
        assert_eq!(classify_la_error(code), AuthError::Failed, "{code}");
    }
    for code in [-6, -7, -10, -11, -1005] {
        assert_eq!(classify_la_error(code), AuthError::Environment, "{code}");
    }
}

/// 环境性不可用记到下一次认证为止；确无凭据优先，不被它盖掉。
#[test]
fn privacy_auth_environment_lasts_until_next_authentication() {
    assert_eq!(
        remember(Err(AuthError::Environment)),
        Err(AuthError::Environment)
    );
    assert_eq!(
        remembered(Availability::Available),
        Availability::Environment
    );
    assert_eq!(
        remembered(Availability::NoCredential),
        Availability::NoCredential
    );
    // 失败、取消、成功都清掉：只有环境性错误才降级。
    for result in [
        Err(AuthError::Failed),
        Err(AuthError::Canceled),
        Err(AuthError::Unavailable),
        Ok(()),
    ] {
        remember(Err(AuthError::Environment)).ok();
        remember(result).ok();
        assert_eq!(remembered(Availability::Available), Availability::Available);
    }
}

#[test]
fn privacy_auth_logon_classification() {
    assert_eq!(classify_logon(Ok(()), true, false, true), Ok(()));
    // 别的账户的凭据一律拒绝，空密码也不能借此判成不可用。
    assert_eq!(
        classify_logon(Ok(()), false, false, true),
        Err(AuthError::Failed)
    );
    assert_eq!(
        classify_logon(Ok(()), false, true, true),
        Err(AuthError::Failed)
    );
    assert_eq!(
        classify_logon(Err(1327), false, true, true),
        Err(AuthError::Failed)
    );
    // 当前账户空密码：登录成功，或本机账户被空密码策略拒绝，判不可用。
    assert_eq!(
        classify_logon(Ok(()), true, true, false),
        Err(AuthError::Unavailable)
    );
    assert_eq!(
        classify_logon(Err(1327), true, true, true),
        Err(AuthError::Unavailable)
    );
    // 1327 是通用账户限制码：域账户遇到它不说明空密码，按失败处理。
    assert_eq!(
        classify_logon(Err(1327), true, true, false),
        Err(AuthError::Failed)
    );
    // 密码错、非空密码遇到账户限制、连续输错被锁：失败，不改判。
    assert_eq!(
        classify_logon(Err(1326), true, false, true),
        Err(AuthError::Failed)
    );
    assert_eq!(
        classify_logon(Err(1909), true, false, true),
        Err(AuthError::Failed)
    );
    assert_eq!(
        classify_logon(Err(1326), true, true, true),
        Err(AuthError::Failed)
    );
    assert_eq!(
        classify_logon(Err(1327), true, false, true),
        Err(AuthError::Failed)
    );
    // 当前账户的其余错误不是用户造成的：环境性不可用。
    for code in [1311, 1314, 1385, 5] {
        assert_eq!(
            classify_logon(Err(code), true, false, false),
            Err(AuthError::Environment),
            "{code}"
        );
    }
    // 别的账户（例如填一个停用账户）不能借此降级。
    assert_eq!(
        classify_logon(Err(1331), false, false, true),
        Err(AuthError::Failed)
    );
}

#[test]
fn privacy_auth_polkit_classification() {
    assert_eq!(classify_polkit(true, false, false), Ok(()));
    assert_eq!(
        classify_polkit(false, false, true),
        Err(AuthError::Canceled)
    );
    // 没有认证代理：环境性不可用。
    assert_eq!(
        classify_polkit(false, true, false),
        Err(AuthError::Environment)
    );
    // 用户关框优先于 challenge：取消不算不可用。
    assert_eq!(classify_polkit(false, true, true), Err(AuthError::Canceled));
    assert_eq!(classify_polkit(false, false, false), Err(AuthError::Failed));
}
