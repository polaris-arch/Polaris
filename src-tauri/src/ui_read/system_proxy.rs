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
    applied_mode: impl FnOnce() -> Option<ProxyModeType>,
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
    if applied_mode() != Some(ProxyModeType::SystemProxy) {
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
mod tests {
    use super::*;

    #[test]
    fn an_unsettled_owner_never_reads_applied_mode_or_probes_the_os() {
        let forbidden = || panic!("the current Core has no comparable mixed inbound");
        let probe = |_: u16| -> u16 { panic!("the OS must not be queried") };
        for (running, port, starting) in [(false, 7890, false), (true, 0, false), (false, 0, true)] {
            assert_eq!(
                read_when_applicable(running, port, starting, forbidden, probe),
                Err(SystemProxyReadError::NoRunningInbound)
            );
        }
        assert_eq!(
            read_when_applicable(true, 7890, true, forbidden, probe),
            Err(SystemProxyReadError::TakeoverStarting)
        );
    }

    #[test]
    fn only_the_running_system_proxy_mode_can_probe_the_same_mixed_port() {
        for mode in [None, Some(ProxyModeType::Manual), Some(ProxyModeType::Tun)] {
            assert_eq!(
                read_when_applicable(true, 7890, false, || mode, |_| -> u16 {
                    panic!("the OS must not be queried in a different mode");
                }),
                Err(SystemProxyReadError::NotSystemProxy)
            );
        }
        let mut probes = Vec::new();
        assert_eq!(
            read_when_applicable(
                true,
                7890,
                false,
                || Some(ProxyModeType::SystemProxy),
                |port| {
                    probes.push(port);
                    "typed fixture result"
                },
            ),
            Ok("typed fixture result")
        );
        assert_eq!(probes, [7890]);
    }

    #[test]
    fn unavailable_reads_keep_the_previous_wire_messages() {
        use SystemProxyReadError::*;
        for (error, expected) in [
            (NoRunningInbound, "核未运行，无 mixed 入站可比对"),
            (TakeoverStarting, "代理接管仍在启动，系统代理活态尚未落定"),
            (NotSystemProxy, "当前运行核不是系统代理接管模式"),
            (ReadFailed("fixture".into()), "读取系统代理设置失败: fixture"),
            (JoinFailed("fixture".into()), "系统代理活态查询 join 失败: fixture"),
        ] {
            assert_eq!(error.to_string(), expected);
        }
    }
}
