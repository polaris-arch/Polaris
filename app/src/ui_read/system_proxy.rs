//! One on-demand, read-only OS proxy observation for the admitted UI owner.

use polaris_config_engine::user_config::ProxyModeType;
use polaris_system_integration::proxy_ops::SystemProxyLiveStatus;

use super::UiReadDispatch;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SystemProxyReadError {
    NoRunningInbound,
    TakeoverStarting,
    NotSystemProxy,
    ReadFailed(String),
    JoinFailed(String),
}

impl std::fmt::Display for SystemProxyReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoRunningInbound => f.write_str("核未运行，无 mixed 入站可比对"),
            Self::TakeoverStarting => f.write_str("代理接管仍在启动，系统代理活态尚未落定"),
            Self::NotSystemProxy => f.write_str("当前运行核不是系统代理接管模式"),
            Self::ReadFailed(error) => write!(f, "读取系统代理设置失败: {error}"),
            Self::JoinFailed(error) => write!(f, "系统代理活态查询 join 失败: {error}"),
        }
    }
}

fn read_when_applicable<T>(
    running: bool,
    mixed_port: u16,
    starting: bool,
    applied_effective_mode: impl FnOnce() -> Option<ProxyModeType>,
    read: impl FnOnce(u16) -> T,
) -> Result<T, SystemProxyReadError> {
    if !running || mixed_port == 0 {
        return Err(SystemProxyReadError::NoRunningInbound);
    }
    // Saved mode changes during a restart and a Core that has not finished
    // takeover do not describe what this OS observation should compare.
    if starting {
        return Err(SystemProxyReadError::TakeoverStarting);
    }
    if applied_effective_mode() != Some(ProxyModeType::SystemProxy) {
        return Err(SystemProxyReadError::NotSystemProxy);
    }
    Ok(read(mixed_port))
}

impl UiReadDispatch<'_> {
    /// A caller owns its visibility/refresh cadence. This observation does
    /// not start a Core, alter OS proxy settings, or schedule another read.
    pub(crate) async fn system_proxy_live(
        &self,
    ) -> Result<SystemProxyLiveStatus, SystemProxyReadError> {
        let proxy = self.owner.proxy();
        let status = proxy.status();
        let outcome = read_when_applicable(
            status.running,
            status.mixed_port,
            status.starting,
            || proxy.running_effective_proxy_mode_type(),
            |mixed_port| {
                // Match ProxyEnableRequest; do not use the writing proxy clearer.
                tokio::task::spawn_blocking(move || {
                    polaris_system_integration::production_system_proxy_live_status(
                        "127.0.0.1",
                        mixed_port,
                    )
                })
            },
        )?;
        outcome
            .await
            .map_err(|error| SystemProxyReadError::JoinFailed(error.to_string()))?
            .map_err(|error| SystemProxyReadError::ReadFailed(error.to_string()))
    }
}

#[cfg(test)]
mod tests;
