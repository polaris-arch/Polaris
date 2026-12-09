//! C5 出口路由 op 纯逻辑门（argv 构造 / ifconfig 解析 / tailnet 反查）——真 OS 手术是 mac/Linux 真机门，
//! 但 argv 与解析是纯字符串→数据，可离线单测 + 变异（防真机门代码悄悄写错却无人守）。
use super::super::*;

#[test]
fn macos_scoped_exit_requires_current_core_socket_and_self_addresses() {
    let fixture = "Registered kernel control modules
Active kernel control sockets
Proto Recv-Q Send-Q rxbytes txbytes rhiwat shiwat process:pid state options gencnt flags flags1 usecnt rtncnt fltrs unit id name
kctl 0 0 0 0 524288 524288 OtherVPN:55 00182 00000000 0000000000001001 00008000 00000000 1 0 000000 4 5 com.apple.net.utun_control
kctl 0 0 0 0 524288 524288 sing-box:42 00182 00000000 0000000000001002 00008000 00000000 1 0 000000 8 5 com.apple.net.utun_control
kctl 0 0 0 0 524288 524288 sing-box:42 00182 00000000 0000000000001003 00008000 00000000 1 0 000000 9 5 com.apple.net.utun_control
";
    let sockets = parse_macos_utun_sockets(fixture).unwrap();
    let addresses = [
        "100.64.0.9".parse().unwrap(),
        "fd7a:115c:a1e0::9".parse().unwrap(),
    ];
    let source = "utun3: flags=1
    inet 100.64.0.9
    inet6 fd7a:115c:a1e0::9
utun7: flags=1
    inet6 fe80::7%utun7
    inet 100.64.0.9
    inet6 fd7a:115c:a1e0:0::9
en0: flags=1
    inet 100.64.0.9
utun8: flags=1
    inet 100.64.0.9
";
    let ifaces = parse_ifconfig_ifaces(source);
    // A concurrent VPN with identical addresses finishes first.
    assert_eq!(
        pick_tailnet_iface(&ifaces[..1], &sockets, 42, &addresses),
        None
    );
    assert_eq!(
        pick_tailnet_iface(&ifaces, &sockets, 42, &addresses),
        Some((
            "utun7".into(),
            MacosUtunSocket {
                pid: 42,
                generation: 0x1002
            }
        ))
    );
    assert_eq!(
        pick_tailnet_iface(&ifaces, &sockets, 42, &addresses[..1]),
        None
    );
    assert_eq!(pick_tailnet_iface(&ifaces, &sockets, 42, &[]), None);
    let unstable = format!("{fixture}Some kctl sockets may have been created.\n");
    assert!(parse_macos_utun_sockets(&unstable).is_none());
    assert!(parse_macos_utun_sockets(&fixture.replace("gencnt", "unknown")).is_none());
}

#[test]
fn linux_disappeared_interface_requires_routes_and_policy_rule_absence() {
    let cidrs = vec!["0.0.0.0/0".into()];
    let empty = serde_json::json!([]);
    assert!(linux_exit_route_inventory_absent(
        &empty,
        &empty,
        "polaris-ts",
        &cidrs
    ));
    let leftover_rule = serde_json::json!([{"table":7732,"oif":"polaris-ts"}]);
    assert!(!linux_exit_route_inventory_absent(
        &empty,
        &leftover_rule,
        "polaris-ts",
        &cidrs
    ));
    let leftover_route = serde_json::json!([{"table":7732,"dst":"default","dev":"polaris-ts"}]);
    assert!(!linux_exit_route_inventory_absent(
        &leftover_route,
        &empty,
        "polaris-ts",
        &cidrs
    ));
    let other = serde_json::json!([{"table":254,"dst":"default","dev":"eth0"}]);
    assert!(linux_exit_route_inventory_absent(
        &other,
        &empty,
        "polaris-ts",
        &cidrs
    ));
    assert!(!linux_exit_route_inventory_absent(
        &serde_json::json!({}),
        &empty,
        "polaris-ts",
        &cidrs
    ));
    assert!(!linux_exit_route_inventory_absent(
        &empty,
        &serde_json::json!([{"oif":"polaris-ts"}]),
        "polaris-ts",
        &cidrs
    ));
}

#[test]
fn linux_cleanup_unknown_relevant_table_remains_debt() {
    let empty = serde_json::json!([]);
    let cidrs = vec!["0.0.0.0/0".to_string()];
    for table in [
        serde_json::Value::Null,
        serde_json::json!({}),
        serde_json::json!("garbage"),
        serde_json::json!("18446744073709551616"),
        serde_json::json!(4294967296_u64),
        serde_json::json!("4294967296"),
        serde_json::json!(-1),
    ] {
        let route = serde_json::json!([{"dev":"polaris-ts", "dst":"default", "table":table}]);
        let rule = serde_json::json!([{"oif":"polaris-ts", "table":table}]);
        assert!(!linux_exit_route_inventory_absent(
            &route,
            &empty,
            "polaris-ts",
            &cidrs
        ));
        assert!(!linux_exit_route_inventory_absent(
            &empty,
            &rule,
            "polaris-ts",
            &cidrs
        ));
    }
    let missing = serde_json::json!([{"dev":"polaris-ts", "dst":"default"}]);
    assert!(!linux_exit_route_inventory_absent(
        &missing,
        &empty,
        "polaris-ts",
        &cidrs
    ));
    for table in [serde_json::json!(254), serde_json::json!("254")] {
        let route = serde_json::json!([{"dev":"polaris-ts", "dst":"default", "table":table}]);
        let rule = serde_json::json!([{"oif":"polaris-ts", "table":table}]);
        assert!(linux_exit_route_inventory_absent(
            &route,
            &rule,
            "polaris-ts",
            &cidrs
        ));
    }
}

#[test]
fn linux_inventory_query_requires_detailed_numeric_tables() {
    for family in ["-4", "-6"] {
        let args = linux_exit_route_inventory_args(family);
        assert_eq!(
            args[0],
            vec![family, "-j", "-N", "-details", "route", "show", "table", "all"]
        );
        assert_eq!(
            args[1],
            vec![family, "-j", "-N", "-details", "rule", "show"]
        );
    }
    // iproute2's detailed numeric output explicitly identifies the main table.
    // The default destination alone must not make this an owned table-7732 route.
    let main = serde_json::json!([{
        "type":"unicast", "dst":"default", "gateway":"192.0.2.1",
        "dev":"eth0", "table":"254", "protocol":"3", "scope":"0", "flags":[]
    }]);
    let rules = serde_json::json!([{"priority":32766, "src":"all", "table":"254"}]);
    let cidrs = vec!["0.0.0.0/0".to_string()];
    assert!(linux_exit_route_inventory_absent(
        &main,
        &rules,
        "polaris-ts",
        &cidrs
    ));
    let mut missing_table = main;
    missing_table[0].as_object_mut().unwrap().remove("table");
    assert!(!linux_exit_route_inventory_absent(
        &missing_table,
        &rules,
        "polaris-ts",
        &cidrs
    ));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn linux_inventory_capture_rejects_incomplete_output_and_reaps_timeout() {
    for (script, expected) in [
        ("printf '[]'", Some(serde_json::json!([]))),
        ("printf '[]'; exit 1", None),
        ("printf '['", None),
        ("head -c 4194305 /dev/zero", None),
    ] {
        let mut command = tokio::process::Command::new("sh");
        command.args(["-c", script]);
        assert_eq!(read_linux_exit_route_inventory(command).await, expected);
    }
    let directory = crate::test_support::TestDir::new("linux-inventory-timeout");
    let pid_file = directory.path().join("pid");
    let mut command = tokio::process::Command::new("sh");
    command
        .args(["-c", "echo $$ > \"$PID_FILE\"; exec sleep 30"])
        .env("PID_FILE", &pid_file);
    let started = std::time::Instant::now();
    assert!(read_linux_exit_route_inventory(command).await.is_none());
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    let pid = std::fs::read_to_string(pid_file).unwrap();
    assert!(!tokio::process::Command::new("kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .unwrap()
        .success());
}
