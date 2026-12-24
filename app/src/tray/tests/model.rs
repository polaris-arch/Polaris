use super::*;
use crate::test_support::crate_code;

#[test]
fn native_popup_keeps_its_frame_ownership_through_show_refresh_and_close() {
    use crate::commands::guard_scan::impl_method_body;
    let source = crate_code("slint_extras/update_popup.rs");
    let render = impl_method_body(&source, "    fn render(");
    let appearance = render.find("let appearance = (self.appearance)()").unwrap();
    let project = render
        .find("DisplayFrame::project(view, appearance.lang.code(), appearance.dark)")
        .unwrap();
    let seed = render.find("BoundPopupView::seed_frame(frame)").unwrap();
    let show = render.find("panel.window().show()").unwrap();
    let refresh = render.find("host.render(generation, None, None)").unwrap();
    assert!(appearance < project && project < seed && seed < show && show < refresh);
    assert!(render[seed..show].contains("read_popup_frame(Some(generation)"));
    assert!(render.contains("mounted.appearance != (host.appearance)()"));

    // A queued close can run after another popup has been mounted.
    let close = impl_method_body(&source, "    fn enqueue_close(");
    let queue = close.find("slint::invoke_from_event_loop(").unwrap();
    let hide = close.find("mounted.panel.window().hide()").unwrap();
    assert!(close[queue..hide].contains("mounted.generation == generation"));
}

#[test]
fn fake_ip_tun_entry_corrects_only_when_entering_tun_with_pending_flag() {
    use serde_json::json;
    let mut cfg = json!({
        "proxyModeType": "tun",
        "dnsConfig": { "enableFakeIp": false, "fakeIpTunAutoEnable": true }
    });
    assert!(
        apply_fake_ip_tun_entry(&mut cfg),
        "真把 false 改回 true → 返 true"
    );
    assert_eq!(cfg["dnsConfig"]["enableFakeIp"], json!(true));
    assert_eq!(
        cfg["dnsConfig"]["fakeIpTunAutoEnable"],
        json!(false),
        "flag 一次性消费"
    );
}

#[test]
fn fake_ip_tun_entry_v2_updates_root_defaults_without_shrinking_them() {
    use serde_json::json;
    let mut cfg = json!({
        "proxyModeType": "tun",
        "configSchemaVersion": 2,
        "dnsConfig": { "enableFakeIp": false, "fakeIpTunAutoEnable": true },
        "dnsDefaults": {
            "directServerId": "custom-direct",
            "proxyServerId": "custom-proxy",
            "cacheStrategy": "prefer-cache",
            "unmatchedAction": { "type": "server", "serverId": "custom-direct" }
        }
    });
    assert!(apply_fake_ip_tun_entry(&mut cfg));
    assert_eq!(cfg["dnsConfig"]["enableFakeIp"], json!(true));
    assert_eq!(cfg["dnsDefaults"]["directServerId"], json!("custom-direct"));
    assert_eq!(cfg["dnsDefaults"]["proxyServerId"], json!("custom-proxy"));
    assert_eq!(cfg["dnsDefaults"]["cacheStrategy"], json!("prefer-cache"));
    assert_eq!(
        cfg["dnsDefaults"]["unmatchedAction"],
        json!({ "type": "fakeIp" })
    );

    let mut fallback = json!({
        "proxyModeType": "tun",
        "configSchemaVersion": 2,
        "dnsConfig": { "enableFakeIp": false, "fakeIpTunAutoEnable": true },
        "dnsDefaults": { "custom": true }
    });
    assert!(apply_fake_ip_tun_entry(&mut fallback));
    assert_eq!(fallback["dnsDefaults"]["custom"], json!(true));
    assert_eq!(
        fallback["dnsDefaults"]["directServerId"],
        json!("builtin-domestic")
    );
    assert_eq!(
        fallback["dnsDefaults"]["proxyServerId"],
        json!("builtin-remote")
    );
}

#[test]
fn fake_ip_tun_entry_consumes_flag_without_reporting_correction() {
    use serde_json::json;
    // flag 开着但 enableFakeIp 本就是 true → 只消费 flag，不报"纠正过"（不打扰用户）。
    let mut cfg = json!({
        "proxyModeType": "tun",
        "configSchemaVersion": 2,
        "dnsConfig": { "enableFakeIp": true, "fakeIpTunAutoEnable": true },
        "dnsDefaults": { "unmatchedAction": { "type": "server", "serverId": "keep" } }
    });
    assert!(!apply_fake_ip_tun_entry(&mut cfg));
    assert_eq!(cfg["dnsConfig"]["fakeIpTunAutoEnable"], json!(false));
    assert_eq!(
        cfg["dnsDefaults"]["unmatchedAction"],
        json!({ "type": "server", "serverId": "keep" }),
        "没有真正纠正 legacy 开关时不得改 v2 一等动作"
    );
}

#[test]
fn fake_ip_tun_entry_leaves_non_tun_and_unflagged_configs_untouched() {
    use serde_json::json;
    // 非 tun：flag 存续到真进 TUN 才消费（systemProxy→manual→tun 的绕行仍应纠正）。
    let mut cfg = json!({
        "proxyModeType": "manual",
        "dnsConfig": { "enableFakeIp": false, "fakeIpTunAutoEnable": true }
    });
    let before = cfg.clone();
    assert!(!apply_fake_ip_tun_entry(&mut cfg));
    assert_eq!(cfg, before, "非 tun 一律不动（含不得提前消费 flag）");

    // 无 flag（用户手改过 DNS 开关 = 撤销意图）：进 TUN 也不得自动开回来。
    let mut cfg = json!({
        "proxyModeType": "tun",
        "dnsConfig": { "enableFakeIp": false, "fakeIpTunAutoEnable": false }
    });
    let before = cfg.clone();
    assert!(!apply_fake_ip_tun_entry(&mut cfg));
    assert_eq!(cfg, before, "flag 已撤销 → 不得误纠正");

    // 连 dnsConfig 都没有：不 panic、不凭空造字段。
    let mut cfg = json!({ "proxyModeType": "tun" });
    assert!(!apply_fake_ip_tun_entry(&mut cfg));
    assert_eq!(cfg, json!({ "proxyModeType": "tun" }));

    // legacy schema：仍纠正旧镜像和消费 flag，但不得凭空改 v2 根默认动作。
    let mut legacy = json!({
        "proxyModeType": "tun",
        "configSchemaVersion": 1,
        "dnsConfig": { "enableFakeIp": false, "fakeIpTunAutoEnable": true },
        "dnsDefaults": { "unmatchedAction": { "type": "server", "serverId": "legacy" } }
    });
    assert!(apply_fake_ip_tun_entry(&mut legacy));
    assert_eq!(
        legacy["dnsDefaults"]["unmatchedAction"],
        json!({ "type": "server", "serverId": "legacy" })
    );
}
