//! Linux：经 system bus 调 polkit `CheckAuthorization`，由桌面认证代理弹「输入密码」，PAM 里配了
//! fprintd 时可刷指纹（设计 §4.5）。action 用 `auth_self`，不复用 5 分钟内的认证。

use std::collections::HashMap;
use std::sync::OnceLock;

use zbus::Variant;

use super::{classify_polkit, AuthError, Availability};

const ACTION_ID: &str = "com.polarisarch.polaris.privacy-unlock";
/// deb 安装的 action 文件（`tauri.conf.json` 的 `bundle.linux.deb.files`）；AppImage 没有它。
const POLICY_FILE: &str = "/usr/share/polkit-1/actions/com.polarisarch.polaris.privacy.policy";

/// 上一次认证判出的环境性不可用（没有认证代理、polkitd 不在等）由 `super::ENVIRONMENT` 记着，这里只判
/// 本平台的静态信号。
pub(super) fn availability() -> Availability {
    static BLANK_PASSWORD: OnceLock<bool> = OnceLock::new();
    if *BLANK_PASSWORD.get_or_init(blank_password) {
        Availability::NoCredential
    } else if is_root() || !std::path::Path::new(POLICY_FILE).exists() {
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

/// 以 root（有效 uid 0）运行时 polkit 不经输入直接授权（F3）：不发起认证，按环境性不可用改用 Polaris 密码。
fn is_root() -> bool {
    nix::unistd::geteuid().is_root()
}

pub(super) async fn authenticate() -> Result<(), AuthError> {
    if is_root() {
        log::warn!("polkit 认证不可用: root");
        return Err(AuthError::Environment);
    }
    check_authorization().await
}

/// 调用本身出错（连不上 system bus、polkitd 不在、action 未注册、回包解不开等）都不是用户造成的，
/// 一律算环境性不可用；只有回包里的判否才算失败（见 [`classify_polkit`]）。
async fn check_authorization() -> Result<(), AuthError> {
    let connection = zbus::Connection::system().await.map_err(|_| {
        log::warn!("polkit 认证不可用: system bus");
        AuthError::Environment
    })?;
    // subject 用本连接的唯一总线名：polkit 由它反查本进程，调用方就是被认证的主体。
    let name = connection.unique_name().map_or("", |name| name.as_str());
    let subject = (
        "system-bus-name",
        HashMap::from([("name", Variant::from(name))]),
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
    let (authorized, challenge, details): (bool, bool, HashMap<String, String>) = reply
        .and_then(|message| message.body().deserialize())
        .map_err(|error| {
            // 只记 D-Bus 错误名，描述里可能带用户信息。
            let name = match &error {
                zbus::Error::MethodError(name, _, _) => name.as_str(),
                _ => "other",
            };
            log::warn!("polkit 认证不可用: {name}");
            AuthError::Environment
        })?;
    let dismissed = details.contains_key("polkit.dismissed");
    let result = classify_polkit(authorized, challenge, dismissed);
    if result.is_err() {
        log::warn!("polkit 认证未通过: challenge={challenge} dismissed={dismissed}");
    }
    result
}
