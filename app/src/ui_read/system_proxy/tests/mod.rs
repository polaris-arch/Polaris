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
            read_when_applicable(
                true,
                7890,
                false,
                || mode,
                |_| -> u16 {
                    panic!("the OS must not be queried in a different mode");
                }
            ),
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
        (
            ReadFailed("fixture".into()),
            "读取系统代理设置失败: fixture",
        ),
        (
            JoinFailed("fixture".into()),
            "系统代理活态查询 join 失败: fixture",
        ),
    ] {
        assert_eq!(error.to_string(), expected);
    }
}
