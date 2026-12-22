use crate::runtime::config::Decision;
use crate::runtime::proxy::ProxyRuntime;
use polaris_singbox_grpc::{Endpoint, SingBoxApiClient};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// 起一个只统计「被连了几次」的本地 TCP 监听器（不说 SS 协议——核**拨过来**这一事实本身
/// 就是路由证据；握手成不成功无关紧要）。
pub(super) async fn counting_listener() -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::AtomicUsize;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            h.fetch_add(1, Ordering::SeqCst);
            drop(s); // 立刻断开：核会报连接失败，但「它拨了我」已被记下。
        }
    });
    (port, hits)
}

/// 经混合入站发一个 HTTP 代理请求（目标 192.0.2.1 = RFC 5737 TEST-NET-1：非私网 →
/// 不命中私网直连规则；IP 字面量 → 不触发 DNS 查询 → 零外部流量）。
pub(super) async fn drive_traffic_through_proxy(mixed: u16) {
    use tokio::io::AsyncWriteExt;
    if let Ok(mut c) = tokio::net::TcpStream::connect(("127.0.0.1", mixed)).await {
        let _ = c
            .write_all(b"GET http://192.0.2.1/ HTTP/1.1\r\nHost: 192.0.2.1\r\n\r\n")
            .await;
        let _ = c.flush().await;
    }
    tokio::time::sleep(Duration::from_millis(600)).await;
}

pub(super) async fn apply_dashboard_toggle(
    rt: &Arc<ProxyRuntime>,
    client: &reqwest::Client,
    port: u16,
    secret: &str,
    enabled: bool,
) -> bool {
    let old_control =
        SingBoxApiClient::connect_captured(Endpoint::new("127.0.0.1", port), secret.to_owned())
            .await
            .unwrap();
    old_control.get_runtime_capabilities().await.unwrap();
    rt.config
        .update(|cfg| {
            cfg["singboxDashboard"] = enabled.into();
            Decision::Write(())
        })
        .unwrap();
    assert_eq!(
        rt.verified_dashboard_endpoint()
            .unwrap()
            .enabled_for_native_verification(),
        !enabled,
        "saving a draft preserves the confirmed serving state"
    );

    let mut choice = rt.apply_pending_transaction(None).await;
    assert_eq!(choice.status, "impactConfirmationRequired", "{enabled}");
    assert!(choice.restart_confirmation.is_none());
    assert!(choice.host_effect_previews.is_empty());
    assert!(choice.core_impacts.iter().any(|impact| {
        impact.path == "services"
            && impact.reconnect_required
            && impact
                .affected_session_classes
                .iter()
                .any(|class| class == "api_generation_handoff_v1")
    }));
    if enabled {
        assert_eq!(
            rt.cancel_runtime_impact_choice(choice.impact_confirmation.as_deref().unwrap())
                .status,
            "cancelled"
        );
        assert!(!rt
            .verified_dashboard_endpoint()
            .unwrap()
            .enabled_for_native_verification());
        choice = rt.apply_pending_transaction(None).await;
        assert_eq!(choice.status, "impactConfirmationRequired");
    }
    let receipt = rt
        .confirm_runtime_impact_choice(choice.impact_confirmation.unwrap())
        .await;
    assert_eq!(receipt.status, "hotApplied", "{enabled}");
    assert!(!rt.pending_changes().pending_apply);
    assert!(old_control.get_runtime_capabilities().await.is_err());
    let response = client
        .get(format!("http://127.0.0.1:{port}/dashboard/"))
        .send()
        .await
        .unwrap();
    if enabled {
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(
            response.text().await.unwrap(),
            "<!doctype html><title>controlled fixture</title>"
        );
    } else {
        assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);
    }
    assert!(!rt
        .management_api()
        .await
        .groups_snapshot()
        .await
        .unwrap()
        .is_empty());
    rt.verified_dashboard_endpoint()
        .unwrap()
        .enabled_for_native_verification()
}
