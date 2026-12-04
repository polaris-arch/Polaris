use super::{classify_hello, classify_logon, classify_polkit, AuthError};

#[test]
fn privacy_auth_hello_result_classification() {
    assert_eq!(classify_hello(0), Ok(()));
    assert_eq!(classify_hello(6), Err(AuthError::Canceled));
    // 设备忙、重试用尽不算不可用。
    assert_eq!(classify_hello(4), Err(AuthError::Failed));
    assert_eq!(classify_hello(5), Err(AuthError::Failed));
}

#[test]
fn privacy_auth_logon_classification() {
    assert_eq!(classify_logon(Ok(()), true, false), Ok(()));
    // 别的账户的凭据一律拒绝，空密码也不能借此判成不可用。
    assert_eq!(classify_logon(Ok(()), false, false), Err(AuthError::Failed));
    assert_eq!(classify_logon(Ok(()), false, true), Err(AuthError::Failed));
    assert_eq!(classify_logon(Err(1327), false, true), Err(AuthError::Failed));
    // 当前账户空密码：登录成功或被空密码策略拒绝，都判不可用。
    assert_eq!(classify_logon(Ok(()), true, true), Err(AuthError::Unavailable));
    assert_eq!(classify_logon(Err(1327), true, true), Err(AuthError::Unavailable));
    // 密码错、非空密码遇到账户限制：失败，不改判。
    assert_eq!(classify_logon(Err(1326), true, false), Err(AuthError::Failed));
    assert_eq!(classify_logon(Err(1326), true, true), Err(AuthError::Failed));
    assert_eq!(classify_logon(Err(1327), true, false), Err(AuthError::Failed));
}

#[test]
fn privacy_auth_polkit_classification() {
    assert_eq!(classify_polkit(true, false, false), Ok(()));
    assert_eq!(classify_polkit(false, false, true), Err(AuthError::Canceled));
    assert_eq!(classify_polkit(false, true, false), Err(AuthError::Unavailable));
    // 用户关框优先于 challenge：取消不算不可用。
    assert_eq!(classify_polkit(false, true, true), Err(AuthError::Canceled));
    assert_eq!(classify_polkit(false, false, false), Err(AuthError::Failed));
}
