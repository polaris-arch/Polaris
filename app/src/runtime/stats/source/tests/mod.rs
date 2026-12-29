//! 传输层平台分叉的判据锁。
//!
//! 本模块在**宿主**（桌面 target）上跑，故 `stream_*` 三条谓词测的是桌面腿；Android 腿的
//! 对应事实由模拟器实测 + `scripts/check-android-bridge.mjs` 的 A6/A7/A8/A9 覆盖
//! （见 `~/docs/polaris/design/polaris-android-dataplane-2026-09-04.md`）。

use super::*;
use crate::runtime::proxy::ProxyStatus;
use polaris_stats_engine::Topic;

#[test]
fn native_connection_frame_accepts_only_valid_snapshot_shapes() {
    let empty = || SingBoxConnectionEvents {
        reset: false,
        events: Vec::new(),
    };
    assert!(matches!(
        ConnectionFrame::from_native(0, empty()),
        Some(ConnectionFrame::Events(_))
    ));
    assert!(ConnectionFrame::from_native(1, empty()).is_none());
    let mut start = empty();
    start.reset = true;
    assert!(matches!(
        ConnectionFrame::from_native(1, start),
        Some(ConnectionFrame::SnapshotPart(_))
    ));
    assert!(matches!(
        ConnectionFrame::from_native(2, empty()),
        Some(ConnectionFrame::SnapshotComplete)
    ));
    assert!(matches!(
        ConnectionFrame::from_native(3, empty()),
        Some(ConnectionFrame::SnapshotTooLarge)
    ));
    assert!(ConnectionFrame::from_native(4, empty()).is_none());
}

#[tokio::test]
async fn cancelled_native_handshake_drains_callback_before_next_generation() {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let (entered, started) = tokio::sync::oneshot::channel();
    let (callback, response) = tokio::sync::oneshot::channel::<()>();
    let (finished, drained) = tokio::sync::oneshot::channel();
    let caller = tokio::spawn(detached_open(&LOCK, move |guard| async move {
        entered.send(()).unwrap();
        response.await.unwrap();
        finished.send(()).unwrap();
        Some(guard)
    }));
    started.await.unwrap();
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    assert!(
        LOCK.try_lock().is_err(),
        "old generation still owns native stream"
    );
    // The native sender can still complete after the caller cancels.
    callback.send(()).unwrap();
    drained.await.unwrap();
    let next = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        detached_open(&LOCK, |guard| async move { Some(guard) }),
    )
    .await
    .unwrap();
    assert!(next.is_some(), "abandoned result releases its generation");
}

fn status(running: bool, port: u16) -> ProxyStatus {
    ProxyStatus {
        running,
        clash_api_port: port,
        ..Default::default()
    }
}

/// 🔴 **变异锁：五条渲染层 topic 在 Android 上必须各有供数通道。**
///
/// 少一条 = 对应的屏在 Android 上安静地一直空着，而那件事今天没有任何编译期证据（五条 emit
/// 都在共享 relay 里）。本测把 [`TOPIC_SOURCE`] 钉在 [`Topic`] 枚举上：新增一个 topic 而不给它
/// 声明供数通道 ⇒ 下面的穷举 `match` 编译不过（新变体）或断言转红（表里没有）。
///
/// **变异探针**：从 [`TOPIC_SOURCE`] 删掉任意一行 ⇒ 转红，且红在那条 topic 上。
#[test]
fn 五条topic在android上各有供数通道() {
    // 穷举 match：`Topic` 加一个变体，这里编译不过 —— 强制回来给它声明来源。
    let all = [
        Topic::Stats,
        Topic::Connections,
        Topic::Topology,
        Topic::Detail,
        Topic::Closed,
    ];
    for topic in all {
        let key = match topic {
            Topic::Stats => "stats",
            Topic::Connections => "aggregate",
            Topic::Topology => "topology",
            Topic::Detail => "detail",
            Topic::Closed => "closed",
        };
        let source = TOPIC_SOURCE.iter().find(|(t, _)| *t == key);
        assert!(
            source.is_some(),
            "topic `{key}` 在 TOPIC_SOURCE 里没有供数通道 —— 它在 Android 上会安静地一直空着"
        );
        let channel = source.unwrap().1;
        assert!(
            channel == STATS_LIBBOX_COMMAND || channel == CONNECTIONS_LIBBOX_COMMAND,
            "topic `{key}` 声明的通道 `{channel}` 不在本仓订阅的两条 libbox 通道里"
        );
    }
    assert_eq!(
        TOPIC_SOURCE.len(),
        all.len(),
        "TOPIC_SOURCE 与 Topic 的条数必须一致 —— 多出来的那条没有任何消费者"
    );
    // topic 名与前端 `STATS_TOPIC_EVENT` 的键逐字对齐（跨语言那一侧由契约门 A6 对拍）。
    assert!(
        TOPIC_SOURCE.iter().all(|(t, _)| !t.is_empty()),
        "topic 名不得为空 —— 空串在契约门那侧会匹配到任何东西"
    );
}

/// 桌面腿的建流前提：核在跑**且**管理口已知。
///
/// **变异探针**：把 `clash_api_port != 0` 那半条去掉 ⇒ 转红（端口 0 时会去连 127.0.0.1:0）。
#[test]
fn 桌面建流前提是核在跑且管理口已知() {
    assert!(stream_ready(&status(true, 9090)));
    assert!(!stream_ready(&status(true, 0)), "管理口未知不得建流");
    assert!(!stream_ready(&status(false, 9090)), "核没跑不得建流");
    assert_eq!(stream_port(&status(true, 9090)), 9090);
}

/// 桌面腿的断流判据：核停 或 换了管理口（换核 / 重启动态口）。
///
/// `ReconnectingStream` 断了自己重连、永不 yield 错误，这两件事只能靠复核发现 —— 判据松一分
/// 就是「换核后这条流永远重连到旧端口，两个页面静默冻结」。
#[test]
fn 桌面换管理口即断流() {
    assert!(stream_still_valid(&status(true, 9090), 9090));
    assert!(!stream_still_valid(&status(true, 9091), 9090), "换口须断流");
    assert!(
        !stream_still_valid(&status(false, 9090), 9090),
        "核停须断流"
    );
}

/// 桌面日志文案与换传输层之前逐字相同（本批不改桌面的任何可观测行为）。
#[test]
fn 桌面流标识文案不变() {
    assert_eq!(stream_label(9090), "port=9090");
}

fn timed_status(total: i64, observed_at_ms: u64, reset: bool) -> StatusFrame {
    StatusFrame {
        status: SingBoxStatus {
            uplink_total: total,
            downlink_total: total,
            traffic_available: true,
            ..Default::default()
        },
        observed_at_ms,
        reset,
        encrypted_dns_state: 0,
    }
}

#[test]
fn unavailable_status_and_stopped_core_have_distinct_chart_signals() {
    let mut meter = polaris_stats_engine::StatsAggregator::new();
    let mut frame = timed_status(0, 1_000, false);
    frame.status.traffic_available = false;
    let unavailable = serde_json::to_value(frame.apply(&mut meter, 7, true)).unwrap();
    assert_eq!(
        unavailable,
        serde_json::to_value(TrafficStats::zeroed()).unwrap()
    );
    let mut stopped = serde_json::to_value(StatsEvent::Timed {
        stats: TrafficStats::zeroed(),
        traffic_sample: None,
    })
    .unwrap();
    assert_eq!(
        stopped.as_object_mut().unwrap().remove("trafficSample"),
        Some(serde_json::Value::Null)
    );
    assert_eq!(stopped, unavailable);
}

#[test]
fn recovered_desktop_subscription_primes_instead_of_averaging_outage() {
    let mut meter = polaris_stats_engine::StatsAggregator::new();
    timed_status(0, 1_000, true).apply(&mut meter, 7, true);
    timed_status(1_048_576, 2_000, false).apply(&mut meter, 7, false);
    assert_eq!(meter.snapshot().upload_speed, 1_048_576);
    // Same core generation and port, but a new underlying subscription.
    let event = timed_status(11_534_336, 12_000, true).apply(&mut meter, 7, true);
    assert_eq!(meter.snapshot().upload_speed, 0);
    assert_eq!(meter.snapshot().total_upload, 11_534_336);
    #[cfg(desktop)]
    assert_eq!(event.counter_rebase(), None);
    assert_eq!(
        serde_json::to_value(event).unwrap(),
        serde_json::json!({
            "uploadSpeed": 0, "downloadSpeed": 0, "totalUpload": 11_534_336,
            "totalDownload": 11_534_336, "activeConnections": 0,
            "trafficSample": { "monotonicMs": 12_000, "generation": 7, "reprime": true }
        })
    );
    timed_status(11_534_336, 13_000, false).apply(&mut meter, 7, false);
    assert_eq!(meter.snapshot().upload_speed, 0);
}

#[test]
fn same_owner_counter_rollback_reprimes_the_shared_chart_receipt_only() {
    for (new_up, new_down, legacy_up, legacy_down) in [(50, 250, 0, 50), (250, 50, 50, 0)] {
        let mut meter = polaris_stats_engine::StatsAggregator::new();
        timed_status(100, 1_000, false).apply(&mut meter, 7, true);
        timed_status(200, 2_000, false).apply(&mut meter, 7, false);

        let mut frame = timed_status(new_up, 3_000, false);
        frame.status.downlink_total = new_down;
        frame.status.connections_in = 4;
        let reset = frame.apply(&mut meter, 7, false);
        #[cfg(desktop)]
        assert_eq!(reset.counter_rebase(), Some((7, 3_000)));
        let reset = serde_json::to_value(reset).unwrap();
        assert_eq!(
            reset,
            serde_json::json!({
                "uploadSpeed": legacy_up, "downloadSpeed": legacy_down,
                "totalUpload": new_up, "totalDownload": new_down, "activeConnections": 4,
                "trafficSample": { "monotonicMs": 3_000, "generation": 7, "reprime": true }
            })
        );

        let mut unchanged = timed_status(new_up, 4_000, false);
        unchanged.status.downlink_total = new_down;
        let zero = serde_json::to_value(unchanged.apply(&mut meter, 7, false)).unwrap();
        assert_eq!(zero["trafficSample"]["reprime"], false);
        assert_eq!(zero["uploadSpeed"], 0);
        assert_eq!(zero["downloadSpeed"], 0);
    }
}

#[test]
fn android_batch_uses_prequeue_observation_time_not_drain_time() {
    let mut meter = polaris_stats_engine::StatsAggregator::new();
    for (index, time) in [1_000, 2_000, 3_000].into_iter().enumerate() {
        let event =
            timed_status(index as i64 * 1_048_576, time, false).apply(&mut meter, 7, index == 0);
        assert_eq!(
            serde_json::to_value(event).unwrap()["trafficSample"],
            serde_json::json!({ "monotonicMs": time, "generation": 7, "reprime": index == 0 }),
        );
        assert_eq!(
            meter.snapshot().upload_speed,
            if index == 0 { 0 } else { 1_048_576 }
        );
    }
    assert_eq!(meter.snapshot().total_upload, 2_097_152);
    // Equal/backward observations provide no elapsed window: re-prime, no fake 1ms rate.
    timed_status(3_145_728, 3_000, false).apply(&mut meter, 7, false);
    assert_eq!(meter.snapshot().upload_speed, 0);
    timed_status(4_194_304, 2_000, false).apply(&mut meter, 7, false);
    assert_eq!(meter.snapshot().upload_speed, 0);
    timed_status(5_242_880, 3_000, false).apply(&mut meter, 7, false);
    assert_eq!(meter.snapshot().upload_speed, 1_048_576);
    // New Android subscription starts a separate clock baseline.
    meter.reset();
    timed_status(10_485_760, 50_000, false).apply(&mut meter, 7, true);
    assert_eq!(meter.snapshot().upload_speed, 0);
}
