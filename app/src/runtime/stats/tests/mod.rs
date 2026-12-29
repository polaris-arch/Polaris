use super::gate::*;
use super::projection::*;
use super::relay::*;
use super::subscription::*;
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::runtime::proxy::ProxyStatus;
use polaris_singbox_grpc::daemon;
use polaris_stats_engine::{
    aggregate_signature, ConnectionEventType, RuleIdentity, SingBoxConnection,
    SingBoxConnectionEvent, SingBoxConnectionEvents, SingBoxStatus, StatsAggregator, Topic,
    TrafficStats,
};

// ══════════════════════════════════════════════════════════════════════════════
// 真机验证（BUG-1 aggregate relay 数据面）—— `#[ignore]`，需 POLARIS_SINGBOX_PATH。
//
//   POLARIS_SINGBOX_PATH=<某个可用的 sing-box 二进制路径> \
//     cargo test -p polaris --bin polaris -- --ignored --nocapture real_core_aggregate
//
// 走**真核 + 真 h2c gRPC + 真连接**，验证 relay 的实际路径：
//   proxy.start(config)（BUG-2：真配置起真核）
//   → first_connection_snapshot（复用热切换批的首帧快照）
//   → build_aggregate（daemon::Connection → 聚合，死连接过滤）
//   → signature_changed（change-driven 去重）。
//
// 安全硬约束（对齐 proxy.rs 真机测试）：config 恒 manual + 全局直连 + 仅 127.0.0.1 混合入站
// → 不接管系统网络、无 TUN、无系统代理；流量只打本地回显服务器（不出网）。
// ══════════════════════════════════════════════════════════════════════════════
mod real_core_tests;

/// impl 内方法的源码切片工具（`guard_scan::top_level_fn_body` 只认列 0 的右花括号，
/// 对 impl 里的方法会一路切到整个 impl 结束 → 守卫可被「删这里、加那里」骗过）。
use crate::test_support::method_body;
// 取材面 = **模块** `runtime/stats`（`runtime/stats.rs` 根文件 + `runtime/stats/**` 递归，
// 剔除 `tests/`）。`stats.rs` 正在按域拆成 `stats/{gate,projection,subscription,relay}.rs`，
// 写死单文件锚点会在拆分那天把取材面砍成门面一份：下面的切片锚点会 panic（体面），
// 而计数型与否定型断言会静默偏/恒真。`module_source` 递归取材 ⇒ 新增的任何
// `stats/**.rs` 自动进面。
use crate::test_support::module_code;

fn conn(id: &str, domain: &str, chain: &str) -> daemon::Connection {
    daemon::Connection {
        id: id.to_string(),
        domain: domain.to_string(),
        chain_list: vec![chain.to_string()],
        rule: "final".to_string(),
        ..Default::default()
    }
}

fn engine_conn(id: &str, closed_at: i64) -> SingBoxConnection {
    SingBoxConnection {
        id: id.to_string(),
        domain: format!("{id}.example"),
        chain_list: vec!["hk".to_string()],
        closed_at,
        ..Default::default()
    }
}

#[test]
fn active_projection_skips_stopped_busy_and_stale_owners_without_reading_the_table() {
    use std::cell::Cell;
    let owner = Cell::new((7, true, false));
    let is_current = |wanted| {
        let (generation, running, busy) = owner.get();
        generation == wanted && running && !busy
    };
    for (wanted, generation, running, busy) in [
        (0, 0, true, false),
        (7, 8, true, false),
        (7, 7, false, false),
        (7, 7, true, true),
    ] {
        owner.set((generation, running, busy));
        assert_eq!(
            read_current_activity::<(), ()>(wanted, is_current, || panic!("stale entered table")),
            Ok(None)
        );
    }
}

#[test]
fn activity_owner_must_survive_projection_and_completed_empty_remains_truthful() {
    use std::cell::Cell;
    let mut active = ActiveConnections::default();
    let owner = Cell::new((7, true, false));
    let is_current = |wanted| {
        let (generation, running, busy) = owner.get();
        wanted == generation && running && !busy
    };
    let project = |active: &ActiveConnections| Ok::<_, ()>(active.project_topology("", 16, 7));
    assert!(read_current_activity(7, is_current, || project(&active))
        .unwrap()
        .is_none());
    active.snapshot_generation = Some(7);
    let empty = read_current_activity(7, is_current, || project(&active))
        .unwrap()
        .expect("completed empty is not missing");
    assert_eq!(empty.total, 0);
    active
        .table
        .append_connection_snapshot(&[SingBoxConnectionEvent {
            kind: ConnectionEventType::New,
            id: "test".into(),
            connection: Some(engine_conn("test", 0)),
            ..Default::default()
        }]);
    assert_eq!(
        read_current_activity(7, is_current, || project(&active))
            .unwrap()
            .unwrap()
            .total,
        1
    );
    for change in [(8, true, false), (7, false, false), (7, true, true)] {
        owner.set((7, true, false));
        assert!(
            read_current_activity(7, is_current, || {
                let result = project(&active);
                owner.set(change);
                result
            })
            .unwrap()
            .is_none(),
            "completed table alone is not current proof"
        );
    }
    owner.set((7, true, false));
    assert_eq!(
        read_current_activity::<(), _>(7, is_current, || Err("locked")),
        Err("locked")
    );
    assert_eq!(
        read_current_activity::<(), _>(7, is_current, || {
            owner.set((8, true, false));
            Err("retired")
        }),
        Ok(None)
    );
}

#[test]
fn completed_activity_receipt_distinguishes_byte_and_topology_updates() {
    use super::source::ConnectionFrame;
    use ActivityPublication::*;

    let mut table = ActiveConnections::default();
    let mut pending = None;
    let generation = 7;
    let update = || {
        ConnectionFrame::Events(SingBoxConnectionEvents {
            reset: false,
            events: vec![SingBoxConnectionEvent {
                kind: ConnectionEventType::Update,
                id: "conn".into(),
                uplink_delta: 5,
                downlink_delta: 9,
                ..Default::default()
            }],
        })
    };
    let apply =
        |frame, table: &mut ActiveConnections, pending: &mut _, generation, awaiting_snapshot| {
            apply_connection_frame(frame, table, None, pending, generation, awaiting_snapshot).map(
                |commit| {
                    commit.map(|detail| {
                        let publication = ActivityPublication::from_detail(&detail);
                        assert_eq!(publication.affects_topology(), detail.affects_topology());
                        assert_eq!(publication == SnapshotCompleted, detail.reset);
                        publication
                    })
                },
            )
        };
    assert_eq!(
        apply(update(), &mut table, &mut pending, generation, true),
        Err(())
    );
    assert_eq!(
        apply(
            ConnectionFrame::SnapshotPart(SingBoxConnectionEvents {
                reset: true,
                events: vec![SingBoxConnectionEvent {
                    kind: ConnectionEventType::New,
                    id: "conn".into(),
                    connection: Some(engine_conn("conn", 0)),
                    ..Default::default()
                }],
            }),
            &mut table,
            &mut pending,
            generation,
            true,
        ),
        Ok(None),
    );
    assert_eq!(
        apply(update(), &mut table, &mut pending, generation, true),
        Err(())
    );
    assert!(table.project_topology("", 16, generation).is_none());
    assert_eq!(
        apply(
            ConnectionFrame::SnapshotTooLarge,
            &mut table,
            &mut pending,
            generation,
            true,
        ),
        Err(()),
    );
    assert!(table.project_topology("", 16, generation).is_none());
    assert_eq!(
        apply(
            ConnectionFrame::SnapshotComplete,
            &mut table,
            &mut pending,
            generation,
            true,
        ),
        Ok(Some(SnapshotCompleted)),
    );
    assert_eq!(
        apply(update(), &mut table, &mut pending, generation + 1, false),
        Err(())
    );
    assert_eq!(
        apply(update(), &mut table, &mut pending, generation, false),
        Ok(Some(CountersOnly)),
    );
    assert_eq!(table.table.entry("conn").unwrap().upload, Some(5));
    assert_eq!(table.table.entry("conn").unwrap().download, Some(9));
    // A new transport attempt can still have an admitted same-Core table
    // from the last source. That old view remains readable, but cannot take
    // even a same-generation delta before the replacement census commits.
    assert_eq!(
        apply(update(), &mut table, &mut pending, generation, true),
        Err(()),
    );
    assert_eq!(table.project_topology("", 16, generation).unwrap().total, 1);
    assert_eq!(table.table.entry("conn").unwrap().upload, Some(5));
    assert_eq!(
        apply(
            ConnectionFrame::SnapshotPart(SingBoxConnectionEvents {
                reset: true,
                events: vec![SingBoxConnectionEvent {
                    kind: ConnectionEventType::New,
                    id: "conn".into(),
                    connection: Some(engine_conn("conn", 0)),
                    ..Default::default()
                }],
            }),
            &mut table,
            &mut pending,
            generation,
            true,
        ),
        Ok(None),
    );
    assert_eq!(table.table.entry("conn").unwrap().upload, Some(5));
    assert_eq!(
        apply(update(), &mut table, &mut pending, generation, true),
        Err(()),
    );
    assert_eq!(
        apply(
            ConnectionFrame::SnapshotComplete,
            &mut table,
            &mut pending,
            generation,
            true
        ),
        Ok(Some(SnapshotCompleted)),
    );
    assert_eq!(table.table.entry("conn").unwrap().upload, Some(0));
    assert_eq!(
        apply(update(), &mut table, &mut pending, generation, false),
        Ok(Some(CountersOnly)),
    );
    assert_eq!(
        apply(
            ConnectionFrame::Events(SingBoxConnectionEvents {
                reset: false,
                events: vec![SingBoxConnectionEvent {
                    kind: ConnectionEventType::Closed,
                    id: "conn".into(),
                    ..Default::default()
                }],
            }),
            &mut table,
            &mut pending,
            generation,
            false,
        ),
        Ok(Some(TopologyChanged)),
    );
    assert_eq!(
        apply(
            ConnectionFrame::Events(SingBoxConnectionEvents {
                reset: false,
                events: Vec::new()
            }),
            &mut table,
            &mut pending,
            generation,
            false,
        ),
        Ok(Some(Unchanged)),
    );
    assert_eq!(
        [SnapshotCompleted, TopologyChanged, CountersOnly, Unchanged]
            .map(ActivityPublication::affects_topology),
        [true, true, false, false],
    );
}

#[test]
fn snapshot_limit_invalidates_the_census_and_belongs_to_its_transport() {
    let mut active = ActiveConnections::default();
    active.snapshot_generation = Some(7);
    let source = snapshot_source(Some("observed"));
    active.record_snapshot_problem(&source, SnapshotProblem::TooLarge);
    assert!(active.project_topology("", 16, 7).is_none());
    assert_eq!(
        active.snapshot_problem(7, source.port, Some("observed")),
        Some(SnapshotProblem::TooLarge)
    );
    assert_eq!(
        active.snapshot_problem(7, source.port, Some("replacement")),
        None
    );
    assert_eq!(active.snapshot_problem(7, source.port, None), None);
    assert_eq!(
        active.snapshot_problem(8, source.port, Some("observed")),
        None
    );
    active.reset();
    assert_eq!(
        active.snapshot_problem(7, source.port, Some("observed")),
        None
    );
}

fn snapshot_source(epoch: Option<&str>) -> SnapshotSource {
    SnapshotSource {
        generation: 7,
        port: 9201,
        observed_epoch: epoch.map(str::to_owned),
        #[cfg(not(target_os = "android"))]
        api_epoch: None,
    }
}

#[cfg(not(target_os = "android"))]
#[test]
fn retired_api_transport_releases_snapshot_limit_even_on_the_same_port() {
    use crate::runtime::proxy::runtime_config::api_handoff::ApiRelayEpoch;

    let mut source = snapshot_source(None);
    let api = Arc::<ApiRelayEpoch>::default();
    source.api_epoch = Some(Arc::downgrade(&api));
    let mut active = ActiveConnections::default();
    active.record_snapshot_problem(&source, SnapshotProblem::TooLarge);
    assert!(source.matches(7, source.port, None));
    assert_eq!(active.snapshot_problem(7, source.port + 1, None), None);
    api.invalidate();
    assert!(!source.matches(7, source.port, None));
    assert_eq!(active.snapshot_problem(7, source.port, None), None);
}

#[test]
fn connection_stream_problems_clear_only_after_a_complete_snapshot() {
    use super::source::ConnectionFrame;

    for problem in [SnapshotProblem::TooLarge, SnapshotProblem::Unavailable] {
        let source = snapshot_source(None);
        let mut active = ActiveConnections::default();
        active.begin_snapshot(Some(&source));
        active.complete_snapshot(7);
        assert_eq!(
            active.project(7, source.port, None, StatsAggregator::conn_count),
            Ok(Some(0))
        );

        active.record_snapshot_problem(&source, problem);
        assert_eq!(active.snapshot_generation, None);
        assert_eq!(
            active.project(8, source.port, None, StatsAggregator::conn_count),
            Ok(None)
        );
        if problem == SnapshotProblem::Unavailable {
            assert!(active
                .project::<()>(7, source.port, None, |_| panic!("stale table"))
                .is_err());
        } else {
            assert_eq!(
                active.project::<()>(7, source.port, None, |_| panic!("stale table")),
                Ok(None)
            );
        }

        active.begin_snapshot(Some(&source));
        let mut pending = None;
        let part = ConnectionFrame::SnapshotPart(SingBoxConnectionEvents {
            reset: true,
            events: Vec::new(),
        });
        assert!(matches!(
            apply_connection_frame(part, &mut active, None, &mut pending, 7, true),
            Ok(None)
        ));
        assert_eq!(active.snapshot_problem(7, source.port, None), Some(problem));
        assert!(matches!(
            apply_connection_frame(
                ConnectionFrame::SnapshotComplete,
                &mut active,
                None,
                &mut pending,
                7,
                true,
            ),
            Ok(Some(_))
        ));
        assert_eq!(active.snapshot_problem(7, source.port, None), None);
        assert_eq!(
            active.project(7, source.port, None, StatsAggregator::conn_count),
            Ok(Some(0))
        );
    }
}

#[test]
fn connection_snapshot_publishes_only_on_completion_and_obeys_latest_history_cutoff() {
    use super::source::ConnectionFrame;

    let mut active = ActiveConnections::default();
    active.table = StatsAggregator::with_max_conn_map_size(2);
    let generation = 7;
    assert!(active.project_topology("", 16, generation).is_none());
    let mut history = ClosedHistory::default();
    let mut pending = None;
    let event = |id: &str, closed_at| SingBoxConnectionEvent {
        kind: ConnectionEventType::New,
        connection: Some(engine_conn(id, closed_at)),
        ..Default::default()
    };
    let part =
        |reset, events| ConnectionFrame::SnapshotPart(SingBoxConnectionEvents { reset, events });
    assert!(apply_connection_frame(
        ConnectionFrame::SnapshotComplete,
        &mut active,
        Some(&mut history),
        &mut pending,
        generation,
        true,
    )
    .is_err());
    assert!(apply_connection_frame(
        part(true, vec![event("aborted", 20)]),
        &mut active,
        Some(&mut history),
        &mut pending,
        generation,
        true,
    )
    .unwrap()
    .is_none());
    drop(pending.take());
    assert_eq!(active.table.conn_count(), 0);
    assert!(history.entries.is_empty());
    assert!(apply_connection_frame(
        part(true, vec![event("oldest", 0), event("cleared", 10)]),
        &mut active,
        Some(&mut history),
        &mut pending,
        generation,
        true,
    )
    .unwrap()
    .is_none());
    history.clear(10_000_000);
    assert!(apply_connection_frame(
        part(
            false,
            vec![
                event("first", 0),
                event("second", 0),
                event("new-close", 11)
            ]
        ),
        &mut active,
        Some(&mut history),
        &mut pending,
        generation,
        true,
    )
    .unwrap()
    .is_none());
    assert!(history.entries.is_empty());
    assert_eq!(active.table.conn_count(), 0);
    assert!(active.project_topology("", 16, generation).is_none());
    let change = apply_connection_frame(
        ConnectionFrame::SnapshotComplete,
        &mut active,
        Some(&mut history),
        &mut pending,
        generation,
        true,
    )
    .unwrap()
    .unwrap();
    assert!(change.reset);
    assert_eq!(active.table.conn_count(), 2);
    assert!(active.table.entry("oldest").is_none());
    assert!(active.table.entry("first").is_some());
    assert!(active.table.entry("second").is_some());
    assert_eq!(history.entries.len(), 1);
    assert_eq!(history.entries[0].entry.id, "new-close");
    assert_eq!(
        active.project_topology("", 16, generation).unwrap().total,
        2
    );
    assert!(active.project_topology("", 16, generation + 1).is_none());

    active.reset();
    assert!(active.project_topology("", 16, generation).is_none());
    let empty_generation = generation + 1;
    assert!(apply_connection_frame(
        part(true, Vec::new()),
        &mut active,
        None,
        &mut pending,
        empty_generation,
        true,
    )
    .unwrap()
    .is_none());
    assert!(active.project_topology("", 16, empty_generation).is_none());
    let empty_change = apply_connection_frame(
        ConnectionFrame::SnapshotComplete,
        &mut active,
        None,
        &mut pending,
        empty_generation,
        true,
    )
    .unwrap()
    .unwrap();
    assert!(empty_change.affects_topology());
    assert_eq!(
        active
            .project_topology("", 16, empty_generation)
            .unwrap()
            .total,
        0
    );
}

#[cfg(not(target_os = "android"))]
#[tokio::test(start_paused = true)]
async fn connection_retry_backs_off_and_yields_to_retired_demand() {
    let (state, mut gate, visible) = test_stream_gate();
    state
        .registry
        .lock()
        .unwrap()
        .subscribe(Topic::Topology, "primary");
    let visible_source = flag_visibility_source(visible.clone());
    let time = tokio::time::Instant::now();
    wait_for_connection_retry(&mut gate, &visible_source, || true).await;
    assert_eq!(time.elapsed(), Duration::from_secs(2));

    let time = tokio::time::Instant::now();
    wait_for_connection_retry(&mut gate, &visible_source, || false).await;
    assert_eq!(time.elapsed(), Duration::ZERO);

    let time = tokio::time::Instant::now();
    let hide = async {
        tokio::time::sleep(Duration::from_millis(25)).await;
        visible.store(false, Ordering::Relaxed);
        state.bump();
    };
    tokio::join!(
        wait_for_connection_retry(&mut gate, &visible_source, || true),
        hide
    );
    assert_eq!(time.elapsed(), Duration::from_millis(25));
}

#[test]
fn closed_history_is_newest_first_and_capped_to_history_limit() {
    let events = SingBoxConnectionEvents {
        reset: true,
        events: (1..=1_002)
            .map(|n| SingBoxConnectionEvent {
                kind: ConnectionEventType::New,
                connection: Some(engine_conn(&format!("c{n}"), n)),
                ..Default::default()
            })
            .collect(),
    };
    let mut history = ClosedHistory::default();
    history.apply_events(&events, &StatsAggregator::new());
    assert_eq!(history.entries.len(), MAX_CLOSED_HISTORY);
    assert_eq!(history.entries.first().unwrap().closed_at, 1_002_000_000);
    assert_eq!(history.entries.last().unwrap().closed_at, 3_000_000);
}

#[test]
fn short_reset_replay_preserves_accumulated_session_history() {
    let mut history = ClosedHistory::default();
    let initial = SingBoxConnectionEvents {
        reset: true,
        events: (1..=MAX_CLOSED_HISTORY)
            .map(|n| SingBoxConnectionEvent {
                kind: ConnectionEventType::New,
                connection: Some(engine_conn(&format!("c{n}"), n as i64)),
                ..Default::default()
            })
            .collect(),
    };
    history.apply_events(&initial, &StatsAggregator::new());

    // 流重订时内核只重放自己的短历史环。它是“当前流的基线”，不是
    // “Polaris 本会话诊断历史的完整真值”，不能把此前 1000 条清成 2 条。
    let short_replay = SingBoxConnectionEvents {
        reset: true,
        events: vec![
            SingBoxConnectionEvent {
                kind: ConnectionEventType::New,
                connection: Some(engine_conn("c1000", 1_000)),
                ..Default::default()
            },
            SingBoxConnectionEvent {
                kind: ConnectionEventType::New,
                connection: Some(engine_conn("c1001", 1_001)),
                ..Default::default()
            },
        ],
    };
    history.apply_events(&short_replay, &StatsAggregator::new());
    assert_eq!(history.entries.len(), MAX_CLOSED_HISTORY);
    assert_eq!(history.entries.first().unwrap().entry.id, "c1001");
    assert_eq!(history.entries.last().unwrap().entry.id, "c2");
}

#[test]
fn clearing_closed_history_blocks_old_reset_replay_but_keeps_new_closes() {
    let mut history = ClosedHistory::default();
    history.clear(500_000_000);
    let events = SingBoxConnectionEvents {
        reset: true,
        events: vec![
            SingBoxConnectionEvent {
                kind: ConnectionEventType::New,
                connection: Some(engine_conn("old", 499)),
                ..Default::default()
            },
            SingBoxConnectionEvent {
                kind: ConnectionEventType::New,
                connection: Some(engine_conn("new", 501)),
                ..Default::default()
            },
        ],
    };
    history.apply_events(&events, &StatsAggregator::new());
    assert_eq!(history.entries.len(), 1);
    assert_eq!(history.entries[0].entry.id, "new");
    assert!(!history.matches_source(Some("observed")));
    history.set_stream_source(1, Some("observed"));
    assert!(history.matches_source(Some("observed")));
    assert!(history.entries.is_empty());
    history.apply_events(&events, &StatsAggregator::new());
    history.set_stream_source(1, Some("observed"));
    assert_eq!(history.entries.len(), 1);
    assert!(!history.matches_source(Some("replacement")));
    assert!(!history.matches_source(None));
    history.set_stream_source(1, Some("replacement"));
    assert!(history.entries.is_empty());
    history.apply_events(&events, &StatsAggregator::new());
    assert_eq!(history.entries[0].entry.id, "new");
}

#[test]
fn closed_event_without_payload_uses_active_entry_before_removal() {
    let mut active = StatsAggregator::new();
    active.on_connection_events(
        &SingBoxConnectionEvents {
            reset: false,
            events: vec![SingBoxConnectionEvent {
                kind: ConnectionEventType::New,
                connection: Some(engine_conn("live", 0)),
                ..Default::default()
            }],
        },
        0,
    );
    let closed = SingBoxConnectionEvents {
        reset: false,
        events: vec![SingBoxConnectionEvent {
            kind: ConnectionEventType::Closed,
            id: "live".to_string(),
            closed_at: 700,
            ..Default::default()
        }],
    };
    let mut history = ClosedHistory::default();
    history.apply_events(&closed, &active);
    assert_eq!(history.entries[0].entry.id, "live");
    active.on_connection_events(&closed, 0);
    assert_eq!(
        active.conn_count(),
        0,
        "活动表仍按 CLOSED 删除，不被历史污染"
    );
}

#[test]
fn closed_payload_keeps_the_name_frozen_on_the_active_connection() {
    let mut active = StatsAggregator::new();
    active.set_named_rules(std::collections::BTreeMap::from([(
        "rule_set=local-rs-a".into(),
        RuleIdentity {
            id: "r1".into(),
            name: "原名称".into(),
        },
    )]));
    let mut live = engine_conn("live", 0);
    live.rule = "rule_set=local-rs-a".into();
    active.on_connection_events(
        &SingBoxConnectionEvents {
            reset: false,
            events: vec![SingBoxConnectionEvent {
                kind: ConnectionEventType::New,
                id: "live".into(),
                connection: Some(live.clone()),
                ..Default::default()
            }],
        },
        0,
    );
    active.set_named_rules(std::collections::BTreeMap::new());
    live.closed_at = 700;
    let closed = SingBoxConnectionEvents {
        reset: false,
        events: vec![SingBoxConnectionEvent {
            kind: ConnectionEventType::Closed,
            id: "live".into(),
            connection: Some(live.clone()),
            closed_at: 700,
            ..Default::default()
        }],
    };
    let mut history = ClosedHistory::default();
    history.set_core_generation(1);
    history.apply_events(&closed, &active);
    assert_eq!(history.entries[0].entry.rule_id.as_deref(), Some("r1"));
    assert_eq!(
        history.entries[0].entry.rule_name.as_deref(),
        Some("原名称")
    );
    let replay = SingBoxConnectionEvents {
        reset: true,
        events: vec![SingBoxConnectionEvent {
            kind: ConnectionEventType::New,
            connection: Some(live),
            ..Default::default()
        }],
    };
    history.apply_events(&replay, &StatsAggregator::new());
    assert_eq!(
        history.entries[0].entry.rule_name.as_deref(),
        Some("原名称"),
        "流重订阅的历史回放不能抹去已冻结名称"
    );
    history.set_core_generation(2);
    assert_eq!(
        history.entries[0].entry.rule_name.as_deref(),
        Some("原名称")
    );
    history.apply_events(&replay, &StatsAggregator::new());
    assert_eq!(
        history.entries[0].entry.rule_name, None,
        "新核复用同 ID 不得继承旧核规则身份"
    );
}

#[test]
fn maps_daemon_connection_fields() {
    let c = daemon::Connection {
        id: "c1".into(),
        source: "1.2.3.4:1234".into(),
        destination: "5.6.7.8:443".into(),
        domain: "example.com".into(),
        network: "tcp".into(),
        inbound_type: "Tun".into(),
        rule: "geoip".into(),
        chain_list: vec!["hk".into()],
        uplink_total: 111,
        downlink_total: 222,
        process_info: Some(daemon::ProcessInfo {
            process_path: "/usr/bin/curl".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let e = daemon_conn_to_entry(&c);
    assert_eq!(e.id, "c1");
    assert_eq!(e.chains, vec!["hk"]);
    let m = e.metadata.unwrap();
    assert_eq!(m.host.as_deref(), Some("example.com"));
    assert_eq!(m.destination_ip.as_deref(), Some("5.6.7.8"));
    assert_eq!(m.destination_port.as_deref(), Some("443"));
    assert_eq!(m.process_path.as_deref(), Some("/usr/bin/curl"));
    assert_eq!(e.upload, Some(111));
    assert_eq!(e.download, Some(222));
}

#[test]
fn build_aggregate_counts_and_excludes_dead_connections() {
    let mut dead = conn("dead", "dead.com", "hk");
    dead.closed_at = 1_000_000_000; // 历史环死连接 → 必须被过滤
    let conns = vec![
        conn("c0", "a.com", "hk"),
        conn("c1", "a.com", "hk"),
        conn("c2", "b.com", "us"),
        dead,
    ];
    let agg = build_aggregate(&conns, 0);
    assert_eq!(agg.total, 3, "死连接不计入 total");
    let a = agg.hosts.iter().find(|h| h.name == "a.com").unwrap();
    assert_eq!(a.count, 2);
    assert!(
        agg.hosts.iter().all(|h| h.name != "dead.com"),
        "死连接不建 host 节点"
    );
    let hk = agg.outbounds.iter().find(|o| o.name == "hk").unwrap();
    assert_eq!(hk.count, 2);
}

// ── change-driven 去重的变异门（BUG-1 relay 核心）──
// 打断 emit（signature_changed 恒 None）→ `first_frame_emits` 转红；
// 打断去重（signature_changed 恒 Some）→ `same_content_deduped` 转红。

#[test]
fn first_frame_emits() {
    let agg = build_aggregate(&[conn("c0", "a.com", "hk")], 0);
    // 无上帧签名 → 必推（Some）。
    assert!(signature_changed(&agg, &None).is_some());
}

#[test]
fn same_content_deduped() {
    // 同内容、不同采样时刻 at → 签名相同（at 被剔）→ 去重（None）。
    let agg1 = build_aggregate(&[conn("c0", "a.com", "hk")], 1000);
    let sig = aggregate_signature(&agg1);
    let agg2 = build_aggregate(&[conn("c0", "a.com", "hk")], 9_999_999);
    assert!(
        signature_changed(&agg2, &Some(sig)).is_none(),
        "内容不变（仅 at 变）应去重不推"
    );
}

#[test]
fn content_change_emits_new_signature() {
    let agg1 = build_aggregate(&[conn("c0", "a.com", "hk")], 0);
    let sig = aggregate_signature(&agg1);
    // 多一条连接 → host 计数变 → 签名变 → 推。
    let agg2 = build_aggregate(&[conn("c0", "a.com", "hk"), conn("c1", "a.com", "hk")], 0);
    assert!(signature_changed(&agg2, &Some(sig)).is_some());
}

// ── detail topic：generation/sequence + 1s 增量合并 ──

#[test]
fn offline_stats_frame_is_all_zero() {
    let v = serde_json::to_value(offline_stats_frame()).expect("清零帧应可序列化");
    assert_eq!(v["uploadSpeed"], 0);
    assert_eq!(v["downloadSpeed"], 0);
    assert_eq!(v["totalUpload"], 0);
    assert_eq!(v["totalDownload"], 0);
    assert_eq!(v["activeConnections"], 0);
    assert_eq!(
        v.as_object().map(serde_json::Map::len),
        Some(5),
        "清零帧的键名/键数必须与 TS 契约一致（下划线名前端读不到，且两侧都不会报错）"
    );
}

/// 清零帧**不得污染速率基线**：核回来后的首帧速率必须是 0，而不是拿「停核期的 0」当基准，
/// 把核重启后的全部历史累计字节一次性算成瞬时速率（天文数字尖峰）。
///
/// 这条锁的是 `offline_stats_frame()` 是个**不碰任何差分状态**的常量帧这一签名约束：
/// 若改成从聚合器里取（`meter.on_status(&Default::default(), t); meter.snapshot()`），
/// 那次调用就把「停核期的 0」写进了基线，本测第二段转红。
#[test]
fn offline_stats_frame_does_not_poison_speed_baseline() {
    // 停核前跑过一帧，留下基线。
    let mut meter = StatsAggregator::new();
    meter.on_status(&status_totals(1_000_000, 1_000_000), 0);

    // 停核：推清零帧（不经聚合器）+ 生产代码紧接着 reset。
    let z = offline_stats_frame();
    assert_eq!(z, TrafficStats::zeroed());
    meter.reset();

    // 核回来：首帧带巨大历史累计 → 速率必须是 0（无基线），不得是尖峰。
    meter.on_status(&status_totals(9_000_000, 9_000_000), 1_000);
    let s = meter.snapshot();
    assert_eq!(
        s.upload_speed, 0,
        "核重启后首帧速率必须 0，不得把历史累计算成尖峰"
    );
    assert_eq!(s.download_speed, 0);
}

// ── BUG-P2-3：relay spawn 侧 TOCTOU 闸门 ──

/// spawn 决策：已在跑 → 不起（单例）；零订阅者 → 不起（TOCTOU：并发 unsubscribe 已退光）。
/// 打断计数条件（`!slot_occupied`）→ `零订阅者` 用例转红；打断单例条件 → `已在跑` 用例转红。
#[test]
fn should_spawn_poller_requires_free_slot_and_live_subscriber() {
    assert!(should_spawn_poller(false, 1), "空 slot + 有订阅 → 起");
    assert!(
        !should_spawn_poller(false, 0),
        "零订阅者绝不起 relay（否则上游流永久开着、无人能停）"
    );
    assert!(!should_spawn_poller(true, 1), "已在跑 → 幂等 no-op");
    assert!(!should_spawn_poller(true, 0));
}

/// 同一 renderer 上下文重复挂载/并发 invoke 只能占一个 token；否则一次 unsubscribe 只删第一项，
/// 余下 token 会永久撑开 registry、让上游流再也停不下来。
#[test]
fn duplicate_window_topic_subscription_is_idempotent() {
    let relay = StatsRelay::new();
    assert!(relay
        .register_subscription("main", Topic::Topology)
        .unwrap());
    assert!(!relay
        .register_subscription("main", Topic::Topology)
        .unwrap());
    assert_eq!(relay.subs.lock().unwrap().len(), 1);
    assert_eq!(relay.connections_subscriber_count(), 1);

    relay.remove_subscription("main", Topic::Topology);
    assert!(relay.subs.lock().unwrap().is_empty());
    assert_eq!(relay.connections_subscriber_count(), 0);
}

#[test]
fn connection_revoke_keeps_both_ledgers_locked_until_exact_token_is_removed() {
    let relay = StatsRelay::new();
    assert!(relay
        .register_subscription("main", Topic::Topology)
        .unwrap());
    let outgoing = relay.subs.lock().unwrap()[0].2;

    std::thread::scope(|threads| {
        use std::sync::TryLockError::WouldBlock;
        use std::time::{Duration, Instant};

        let registry = relay.gate.registry.lock().unwrap();
        let revoker = threads.spawn(|| relay.remove_subscription("main", Topic::Topology));
        // While the gate cannot yet release the outgoing token, the revoker
        // must hold the ledger that a successor needs for ownership admission.
        let deadline = Instant::now() + Duration::from_secs(2);
        let retained = loop {
            if matches!(relay.subs.try_lock(), Err(WouldBlock)) {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            std::thread::yield_now();
        };
        assert_eq!(registry.subscriber_count(Topic::Topology), 1);
        assert!(retained, "release did not retain the ledger");
        let successor = threads.spawn(|| relay.register_subscription("main", Topic::Topology));
        drop(registry);
        revoker.join().unwrap();
        assert!(successor.join().unwrap().unwrap());
    });

    let incoming = relay.subs.lock().unwrap()[0].2;
    assert_ne!(outgoing, incoming);
    assert!(!relay
        .gate
        .registry
        .lock()
        .unwrap()
        .unsubscribe(Topic::Topology, outgoing));
    assert_eq!(relay.connections_subscriber_count(), 1);
}

#[tokio::test]
async fn native_activity_release_holds_worker_slot_before_releasing_the_view() {
    use std::sync::TryLockError::WouldBlock;
    use std::time::{Duration, Instant};

    let relay = StatsRelay::new();
    assert!(relay
        .register_subscription("primary", Topic::Topology)
        .unwrap());
    let epoch = relay.connection_lifecycle.start_task(|| {});
    *relay.connections.lock().unwrap() = Some(dummy_poller(Some(epoch)));
    std::thread::scope(|threads| {
        let registry = relay.gate.registry.lock().unwrap();
        let revoker = threads.spawn(|| relay.remove_subscription("primary", Topic::Topology));
        let deadline = Instant::now() + Duration::from_secs(2);
        let ledger_held = loop {
            if matches!(relay.subs.try_lock(), Err(WouldBlock)) {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            std::thread::yield_now();
        };
        let slot_held = matches!(relay.connections.try_lock(), Err(WouldBlock));
        assert_eq!(registry.subscriber_count(Topic::Topology), 1);
        drop(registry);
        revoker.join().unwrap();
        assert!(ledger_held && slot_held);
    });
    assert_eq!(relay.connections_subscriber_count(), 0);
    assert!(relay.connections.lock().unwrap().is_none());
    assert!(relay.connection_lifecycle.commit(epoch, || ()).is_none());
}

#[tokio::test]
async fn connection_retirement_does_not_treat_a_failed_final_count_as_zero() {
    let relay = StatsRelay::new();
    assert!(relay
        .register_subscription("main", Topic::Topology)
        .unwrap());
    let epoch = relay.connection_lifecycle.start_task(|| {});
    *relay.connections.lock().unwrap() = Some(dummy_poller(Some(epoch)));
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _locked = relay.gate.registry.lock().unwrap();
        panic!("poison registry after a prior successful mutation");
    }));

    relay.stop_connections_stream();

    assert!(relay.connections.lock().unwrap().is_some());
    assert!(relay.connection_lifecycle.commit(epoch, || ()).is_some());
    let registry = relay.gate.registry.lock().unwrap_err().into_inner();
    assert_eq!(registry.subscriber_count(Topic::Topology), 1);
}

#[test]
fn dropping_the_primary_view_keeps_dashboard_demand() {
    let relay = StatsRelay::new();
    assert!(relay
        .register_subscription("primary", Topic::Topology)
        .unwrap());
    assert!(relay
        .register_subscription("dashboard", Topic::Topology)
        .unwrap());
    assert!(relay.register_subscription("status", Topic::Stats).unwrap());
    relay.remove_subscription("primary", Topic::Topology);
    assert_eq!(relay.connections_subscriber_count(), 1);
    assert_eq!(relay.stats_subscriber_count(), 1);
    assert!(!relay
        .register_subscription("dashboard", Topic::Topology)
        .unwrap());
}

#[tokio::test]
async fn revocation_keeps_ownership_when_the_registry_cannot_commit() {
    let relay = StatsRelay::new();
    assert!(relay
        .register_subscription("main", Topic::Topology)
        .unwrap());
    let epoch = relay.connection_lifecycle.start_task(|| {});
    *relay.connections.lock().unwrap() = Some(dummy_poller(Some(epoch)));

    // The old check/remove/release sequence discarded the outgoing owner
    // even when the gate registry could not release its exact token.
    let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _registry = relay.gate.registry.lock().unwrap();
        panic!("poison the subscription gate for this test");
    }));
    assert!(failure.is_err());

    relay.remove_subscription("main", Topic::Topology);

    let subs = relay.subs.lock().unwrap();
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].1, Topic::Topology);
    let registry = relay.gate.registry.lock().unwrap_err().into_inner();
    assert_eq!(registry.subscriber_count(Topic::Topology), 1);
    assert!(relay.connections.lock().unwrap().is_some());
    assert!(relay.connection_lifecycle.commit(epoch, || ()).is_some());
}

// Clearing history and committing observed closes share the same epoch lock.
#[test]
fn closed_reset_and_delta_share_one_lifecycle_commit_boundary() {
    let lifecycle = ConnectionStreamLifecycle::default();
    let epoch = lifecycle.start_task(|| {});
    let order = Mutex::new(Vec::new());

    lifecycle.external_commit(|| {
        assert!(
            lifecycle.is_locked_for_test(),
            "external effect 执行到 snapshot/clear+emit 时必须仍持 lifecycle owner"
        );
        order.lock().unwrap().push("external-reset");
    });
    lifecycle
        .commit(epoch, || order.lock().unwrap().push("relay-delta"))
        .expect("当前 relay epoch 应可提交");
    assert_eq!(
        *order.lock().unwrap(),
        vec!["external-reset", "relay-delta"],
        "两类 closed effect 必须经同一 owner 串行提交"
    );
}

fn dummy_poller(connection_epoch: Option<u64>) -> AggregatePoller {
    AggregatePoller {
        stop: Arc::new(AtomicBool::new(false)),
        connection_epoch,
        handle: tokio::spawn(async {}).abort_handle(),
    }
}

#[cfg(desktop)]
#[tokio::test]
async fn replacement_status_worker_waits_until_cancelled_source_drops() {
    assert_replacement_waits_until_cancelled_source_drops(Arc::new(tokio::sync::Mutex::new(())))
        .await;
}

#[cfg(desktop)]
#[tokio::test]
async fn replacement_connection_worker_waits_until_cancelled_source_drops() {
    let relay = StatsRelay::new();
    assert_replacement_waits_until_cancelled_source_drops(relay.connection_worker_turn.clone())
        .await;
}

#[cfg(desktop)]
async fn assert_replacement_waits_until_cancelled_source_drops(turn: Arc<tokio::sync::Mutex<()>>) {
    let (source_entered, wait_for_source) = tokio::sync::oneshot::channel();
    let (source_lifetime, mut source_dropped) = tokio::sync::oneshot::channel::<()>();
    let first = tokio::spawn(run_exclusive_worker(turn.clone(), async move {
        // Channel closure is sequenced at cancellation of the pending source.
        let source = source_lifetime;
        source_entered.send(()).unwrap();
        std::future::pending::<()>().await;
        drop(source);
    }));
    wait_for_source.await.unwrap();
    let mut replacement = Box::pin(run_exclusive_worker(turn, async {
        assert!(matches!(
            source_dropped.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        ));
    }));
    assert!(futures::poll!(replacement.as_mut()).is_pending());
    first.abort();
    tokio::time::timeout(std::time::Duration::from_secs(2), replacement)
        .await
        .unwrap();
    assert!(first.await.unwrap_err().is_cancelled());
}

#[test]
fn native_connections_spawn_behind_their_own_worker_turn() {
    let src = module_code("runtime/stats");
    let attach = method_body(&src, "    fn attach_native_activity_for(");
    assert!(attach.contains("self.ensure_connection_worker("));
    assert!(attach.contains("run_desktop_connections_stream("));
    assert!(!attach.contains(".spawn("));

    let body = method_body(&src, "    fn ensure_connection_worker<F>(");
    let admission = body.find("should_spawn_poller(").unwrap();
    let epoch = body.find("self.connection_lifecycle.start_task(").unwrap();
    let construct = body.find("let worker = build(").unwrap();
    let serialize = body
        .find("let worker = run_exclusive_worker(self.connection_worker_turn.clone(), worker);")
        .unwrap();
    let spawn = body.find("executor().spawn(worker)").unwrap();
    assert!(admission < epoch && epoch < construct && construct < serialize && serialize < spawn);
    assert!(!body.contains("status_worker_turn"));
    assert_eq!(body.matches(".spawn(").count(), 1);
}

#[cfg(desktop)]
#[tokio::test]
async fn desktop_status_lease_reopens_against_same_cold_runtime() {
    let root = crate::test_support::TestDir::new("desktop-stats-lease-");
    let runtime = crate::runtime::AppRuntime::new(root.to_path_buf()).unwrap();
    let executor = tokio::runtime::Handle::current();
    let generation = runtime.proxy.core_generation();

    for _ in 0..2 {
        let lease = runtime
            .stats
            .attach_desktop_stats(&executor, runtime.proxy.clone(), runtime.config.clone())
            .unwrap();
        assert_eq!(runtime.stats.stats_subscriber_count(), 1);
        assert!(runtime
            .stats
            .attach_desktop_stats(&executor, runtime.proxy.clone(), runtime.config.clone(),)
            .is_err());
        let current_generation = || runtime.proxy.core_generation();
        assert!(lease.take_rate_observation(current_generation).is_none());

        lease.set_visible(true);
        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let Some(frame) = lease.take_rate_observation(current_generation) {
                    break frame;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(matches!(
            frame,
            crate::runtime::stats::NativeRateObservation::Unmeasured
        ));
        drop(lease);
        assert_eq!(runtime.stats.stats_subscriber_count(), 0);
        assert!(runtime.stats.stats_poller.lock().unwrap().is_none());
        assert_eq!(runtime.proxy.core_generation(), generation);
        assert!(!runtime.proxy.status().running);
    }
}

#[test]
fn retired_epoch_cannot_clear_new_table_or_emit_old_frame() {
    let lifecycle = ConnectionStreamLifecycle::default();
    let table = Mutex::new(Vec::<&'static str>::new());
    let emitted = Mutex::new(Vec::<&'static str>::new());

    let old_epoch = lifecycle.start_task(|| table.lock().unwrap().clear());
    lifecycle
        .commit(old_epoch, || table.lock().unwrap().push("old"))
        .expect("旧任务起初当权");
    assert!(lifecycle.retire(old_epoch, || table.lock().unwrap().clear()));

    let new_epoch = lifecycle.start_task(|| table.lock().unwrap().clear());
    lifecycle
        .commit(new_epoch, || table.lock().unwrap().push("new"))
        .expect("新任务当权");

    let stale = lifecycle.commit(old_epoch, || {
        table.lock().unwrap().clear();
        emitted.lock().unwrap().push("old-final-reset");
    });
    assert!(stale.is_none(), "retire 后旧 epoch 必须失去提交权");
    assert_eq!(*table.lock().unwrap(), vec!["new"]);
    assert!(emitted.lock().unwrap().is_empty());
}

// Native Status sampling.

/// 只带累计的 Status 帧（速率推导的最小夹具）。
fn status_totals(up: i64, down: i64) -> SingBoxStatus {
    SingBoxStatus {
        uplink_total: up,
        downlink_total: down,
        traffic_available: true,
        ..Default::default()
    }
}

/// 🔴 **prost `daemon::Status` → 纯逻辑 `SingBoxStatus` 必须逐字段搬到，一个不漏。**
///
/// 漏字段在这里是**静默**的：`..Default::default()` 把漏掉的那个填成 0，而 0 恰好是
/// 「没流量 / 没连接 / 统计不可用」这些完全合理的取值 —— 编译过、测试绿、UI 上只是永远显示 0。
/// 本批要修的原缺陷（`trafficAvailable` 曾被误 typed 成 `i64`）就是同一族。
///
/// **变异探针**：映射里删任一行（让它落进默认值）⇒ 转红。
#[cfg(desktop)]
#[test]
fn daemon_status_to_engine_carries_every_field() {
    let raw = daemon::Status {
        memory: 111,
        goroutines: 22,
        connections_in: 33,
        connections_out: 44,
        traffic_available: true,
        uplink: 55,
        downlink: 66,
        uplink_total: 777,
        downlink_total: 888,
        encrypted_dns_state: 2,
    };
    assert_eq!(
        daemon_status_to_engine(&raw),
        SingBoxStatus {
            memory: 111,
            goroutines: 22,
            connections_in: 33,
            connections_out: 44,
            traffic_available: true,
            uplink: 55,
            downlink: 66,
            uplink_total: 777,
            downlink_total: 888,
        }
    );
}

/// 🔴 **`trafficAvailable=false` 必须发出可观测信号，且只在变化沿发。**
///
/// 核内没有 `trafficManager` 时 `SubscribeStatus` **不报错**，只是把累计/连接数三个字段留成 0：
/// UI 表现是「0 B/s 且零报错」，与「真的没流量」逐像素一致。不判它 = 这条故障永远查不出来。
///
/// **变异探针**：把判据改成恒 false（= 不判、静默）⇒ 第一段转红；改成恒 true（= 每帧一条日志，
/// 每秒一条噪音把真信号淹掉）⇒ 第二段转红。
#[test]
fn traffic_availability_reports_only_on_change() {
    assert!(
        traffic_availability_changed(None, false),
        "新流的第一帧必须报一次（哪怕值一直是 false，也得让人看见一次）"
    );
    assert!(traffic_availability_changed(None, true), "首帧必报");
    assert!(
        !traffic_availability_changed(Some(true), true),
        "值没变就别每秒喊一遍 —— 噪音会把真信号淹掉"
    );
    assert!(!traffic_availability_changed(Some(false), false));
    assert!(
        traffic_availability_changed(Some(true), false),
        "true → false（统计刚失效）必须立刻喊"
    );
    assert!(
        traffic_availability_changed(Some(false), true),
        "false → true（恢复）也该记一笔，否则日志里只有病、没有好"
    );
}

#[test]
fn stream_generation_discard_stops_teardown_frames_without_hiding_live_failure() {
    let running = ProxyStatus {
        running: true,
        clash_api_port: 54321,
        ..Default::default()
    };
    let port = 54321;
    let old_generation = 7;
    assert!(source::stream_session_current(
        &running,
        port,
        old_generation,
        old_generation,
        false
    ));

    // stop_inner 先推进世代、再 await 真正停核：running 此时仍为 true。
    assert!(!source::stream_session_current(
        &running,
        port,
        old_generation,
        old_generation + 1,
        true
    ));
    // 停止事务中就算有人用新世代尝试建流，也不能读拆核尾帧。
    assert!(!source::stream_session_current(
        &running,
        port,
        old_generation + 1,
        old_generation + 1,
        true
    ));
    // 事务结束后旧流仍无权；新核的新流才恢复供数。
    assert!(!source::stream_session_current(
        &running,
        port,
        old_generation,
        old_generation + 2,
        false
    ));
    assert!(source::stream_session_current(
        &running,
        port,
        old_generation + 2,
        old_generation + 2,
        false
    ));
    assert!(!source::stream_session_current(
        &ProxyStatus::default(),
        port,
        old_generation + 2,
        old_generation + 2,
        false
    ));

    // 运行中的真实缺能力帧照旧沿变化沿告警；过滤依据是流归属，不是 false/零值。
    let unavailable = SingBoxStatus {
        traffic_available: false,
        ..Default::default()
    };
    assert!(traffic_availability_changed(
        None,
        unavailable.traffic_available
    ));
}

/// 首帧：速率 0（无基线），累计 + 活跃连接数即刻真实。
///
/// **变异探针**：把首帧速率改成拿 `uplink_total` 本身（或拿 `Status.uplink`）⇒ 第一段转红。
#[test]
fn stats_first_frame_reports_zero_speed_with_real_totals() {
    let mut meter = StatsAggregator::new();
    meter.on_status(
        &SingBoxStatus {
            uplink_total: 100,
            downlink_total: 900,
            connections_in: 3,
            traffic_available: true,
            ..Default::default()
        },
        0,
    );
    let s = meter.snapshot();
    assert_eq!(s.upload_speed, 0, "首帧无基线 → 速率 0");
    assert_eq!(s.download_speed, 0);
    assert_eq!(s.total_upload, 100);
    assert_eq!(s.total_download, 900);
    assert_eq!(s.active_connections, 3, "活跃连接数取 Status.connectionsIn");
}

/// 🔴 **速率的分母是实测 Δt，不是请求里那个 `STATS_STREAM_INTERVAL_NS`。**
///
/// 服务端 ticker 的实际间隔含调度抖动、wire 上也不回传，把常量当分母就是拿期望值冒充实测值。
/// 本例故意让实测 Δt（2s）≠ 请求间隔（1s）：拿常量当分母会实得 4000/8000。
///
/// **变异探针**：分母换成 `STATS_STREAM_INTERVAL_NS / 1_000_000_000` ⇒ 转红；
/// 直接用 `Status.uplink` 当速率 ⇒ 实得 1 ⇒ 转红。
#[test]
fn stats_speed_divides_by_measured_dt_not_the_requested_interval() {
    let mut meter = StatsAggregator::new();
    meter.on_status(&status_totals(1_000, 2_000), 10_000);
    meter.on_status(
        &SingBoxStatus {
            uplink: 1, // 诱饵：内核这个字段不是速率
            downlink: 2,
            ..status_totals(5_000, 10_000)
        },
        12_000, // 实测 Δt = 2s ≠ 请求的 1s
    );
    let s = meter.snapshot();
    assert_eq!(s.upload_speed, 2_000, "(5000-1000)/2s");
    assert_eq!(s.download_speed, 4_000, "(10000-2000)/2s");
}

// Test the native gate's event wake and per-worker visibility with a virtual clock.

use std::sync::atomic::AtomicBool as GateFlag;

fn test_stream_gate() -> (Arc<StreamGateState>, StreamGate, Arc<GateFlag>) {
    let state = Arc::new(StreamGateState::new());
    let gate = StreamGate::desktop_activity(state.clone());
    (state, gate, Arc::new(GateFlag::new(true)))
}

#[tokio::test(start_paused = true)]
async fn native_visibility_is_local_and_requires_its_registered_demand() {
    let (state, mut activity, _) = test_stream_gate();
    let mut status = StreamGate::desktop_stats(state.clone());
    let active_token = state
        .registry
        .lock()
        .unwrap()
        .subscribe(Topic::Topology, "primary");
    state
        .registry
        .lock()
        .unwrap()
        .subscribe(Topic::Stats, "status");

    activity.wait_until(false, &|| false).await;
    status.wait_until(true, &|| true).await;
    assert!(!activity.is_open());
    assert!(status.is_open());

    activity.wait_until(true, &|| true).await;
    status.wait_until(false, &|| false).await;
    assert!(activity.is_open());
    assert!(!status.is_open());

    state
        .registry
        .lock()
        .unwrap()
        .unsubscribe(Topic::Topology, active_token);
    activity.wait_until(false, &|| true).await;
    assert!(!activity.is_open());
}

#[tokio::test(start_paused = true)]
async fn native_status_visibility_wakes_parked_worker_without_waiting_for_recheck() {
    let (state, _, _) = test_stream_gate();
    state
        .registry
        .lock()
        .unwrap()
        .subscribe(Topic::Stats, "status");
    let mut gate = StreamGate::desktop_stats(state.clone());
    let visible = GateFlag::new(false);
    let source = || visible.load(Ordering::Relaxed);
    let start = tokio::time::Instant::now();
    tokio::join!(gate.wait_until(true, &source), async {
        tokio::time::sleep(Duration::from_millis(1)).await;
        visible.store(true, Ordering::Relaxed);
        state.bump();
    });
    assert_eq!(start.elapsed(), Duration::from_millis(1));
}

#[test]
fn ios_history_reply_is_invalidated_by_a_round_trip_to_inactive() {
    let (state, _, _) = test_stream_gate();
    let mut foreground = state.ios_stats_foreground.subscribe();
    let mut streams = state.epoch.subscribe();
    assert!(*foreground.borrow_and_update());
    state.set_ios_stats_foreground(true);
    assert!(!foreground.has_changed().unwrap());
    assert!(!streams.has_changed().unwrap());

    // A scene can re-activate before an earlier provider reply reaches the relay.
    state.set_ios_stats_foreground(false);
    assert!(streams.has_changed().unwrap());
    streams.borrow_and_update();
    state.set_ios_stats_foreground(true);
    assert!(streams.has_changed().unwrap());
    assert!(*foreground.borrow());
    assert!(foreground.has_changed().unwrap());
    assert!(*foreground.borrow_and_update());
    assert!(!foreground.has_changed().unwrap());
}

#[cfg(not(target_os = "android"))]
fn flag_visibility_source(flag: Arc<GateFlag>) -> impl Fn() -> bool {
    move || flag.load(Ordering::Relaxed)
}

#[test]
fn native_stats_workers_publish_rates_for_visible_viewers() {
    let src = module_code("runtime/stats");
    let native = method_body(&src, "    fn attach_native_stats_for(");
    assert!(native.contains("move || visible.worker_has_visible_viewer(id)"));
    assert!(native.contains("let counter_rebase = event.counter_rebase();"));
    assert!(native.contains("frames.publish_rate("));
}

#[test]
fn desktop_window_status_visibility_keeps_window_reads_lazy_and_preserves_errors() {
    use super::main_window_status_visibility as project;

    assert_eq!(
        project(false, || -> Result<bool, &str> {
            panic!("hidden window must not be probed")
        }),
        Ok(false),
    );
    assert_eq!(project(true, || Ok::<_, &str>(true)), Ok(false));
    assert_eq!(project(true, || Ok::<_, &str>(false)), Ok(true));
    assert_eq!(
        project(true, || Err("native read failed")),
        Err("native read failed"),
    );
}
