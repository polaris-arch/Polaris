//! Linux：经 system bus 调 polkit `CheckAuthorization`，由桌面认证代理弹「输入密码」，PAM 里配了
//! fprintd 时可刷指纹（设计 §4.5）。action 用 `auth_self`，不复用 5 分钟内的认证。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use zbus::zvariant::Value;

use super::{classify_polkit, AuthError, Availability};

const ACTION_ID: &str = "com.polaris.app.privacy-unlock";
/// deb 安装的 action 文件（`tauri.conf.json` 的 `bundle.linux.deb.files`）；AppImage 没有它。
const POLICY_FILE: &str = "/usr/share/polkit-1/actions/com.polaris.app.privacy.policy";

/// 上一次认证识别到的环境性不可用（没有认证代理、action 未注册、连不上 system bus）。只记到下一次认证：
/// 每次认证重新探测并覆盖它，登录时代理比 Polaris 晚起、代理崩溃后重启，都能回到 `Available`。
static UNAVAILABLE: AtomicBool = AtomicBool::new(false);

pub(super) fn availability() -> Availability {
    static BLANK_PASSWORD: OnceLock<bool> = OnceLock::new();
    if *BLANK_PASSWORD.get_or_init(blank_password) {
        Availability::NoCredential
    } else if UNAVAILABLE.load(Ordering::Relaxed) || !std::path::Path::new(POLICY_FILE).exists() {
        Availability::Environment
    } else {
        Availability::Available
    }
}

/// 当前账户是否空密码：`passwd -S` 第二列为 `NP`（P-D4：普通用户可查自己，状态 `P`）。
/// 查不了按有密码处理（系统 `nullok` 本来就放行空密码，与「系统可用」语义一致）。
fn blank_password() -> bool {
    std::process::Command::new("passwd")
        .arg("-S")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .is_some_and(|output| {
            String::from_utf8_lossy(&output.stdout)
                .split_whitespace()
                .nth(1)
                == Some("NP")
        })
}

pub(super) async fn authenticate() -> Result<(), AuthError> {
    let result = check_authorization().await;
    UNAVAILABLE.store(result == Err(AuthError::Unavailable), Ordering::Relaxed);
    result
}

async fn check_authorization() -> Result<(), AuthError> {
    let connection = zbus::Connection::system().await.map_err(|_| {
        log::warn!("polkit 认证不可用: system bus");
        AuthError::Unavailable
    })?;
    // subject 用本连接的唯一总线名：polkit 由它反查本进程，调用方就是被认证的主体。
    let name = connection.unique_name().map_or("", |name| name.as_str());
    let subject = (
        "system-bus-name",
        HashMap::from([("name", Value::from(name))]),
    );
    const ALLOW_USER_INTERACTION: u32 = 1;
    let reply = connection
        .call_method(
            Some("org.freedesktop.PolicyKit1"),
            "/org/freedesktop/PolicyKit1/Authority",
            Some("org.freedesktop.PolicyKit1.Authority"),
            "CheckAuthorization",
            &(
                subject,
                ACTION_ID,
                HashMap::<&str, &str>::new(),
                ALLOW_USER_INTERACTION,
                "",
            ),
        )
        .await;
    let (authorized, challenge, details): (bool, bool, HashMap<String, String>) = match reply {
        Ok(message) => message
            .body()
            .deserialize()
            .map_err(|_| AuthError::Failed)?,
        // action 未注册（例如 policy 文件被删）：确定性不可用。
        Err(zbus::Error::MethodError(name, Some(description), _))
            if name.as_str() == "org.freedesktop.PolicyKit1.Error.Failed"
                && description.contains("not registered") =>
        {
            log::warn!("polkit 认证不可用: action not registered");
            return Err(AuthError::Unavailable);
        }
        Err(_) => {
            log::warn!("polkit 认证失败: CheckAuthorization error");
            return Err(AuthError::Failed);
        }
    };
    let dismissed = details.contains_key("polkit.dismissed");
    let result = classify_polkit(authorized, challenge, dismissed);
    if result.is_err() {
        log::warn!("polkit 认证未通过: challenge={challenge} dismissed={dismissed}");
    }
    result
}
