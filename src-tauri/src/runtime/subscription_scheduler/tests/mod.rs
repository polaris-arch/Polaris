use super::*;
use serde_json::json;
use DuePolicy::{Periodic, Startup};
use RefreshScope::{ProxyReady, Scheduled};

#[test]
fn poisoned_scheduler_lock_recovers_and_running_guard_still_resets() {
    let scheduler = SubscriptionScheduler::new();
    let poisoned = Arc::clone(&scheduler.inner);
    assert!(std::thread::spawn(move || {
        let _guard = poisoned.lock().unwrap();
        panic!("poison subscription scheduler lock");
    })
    .join()
    .is_err());

    lock_inner(&scheduler.inner).is_running = true;
    drop(RunningGuard {
        inner: Arc::clone(&scheduler.inner),
        armed: true,
    });
    assert!(!lock_inner(&scheduler.inner).is_running);
}

fn base_cfg(subs: Value) -> Value {
    json!({
        "autoUpdateSubscriptionOnStart": true,
        "subscriptionUpdateIntervalHours": 12,
        "subscriptions": subs,
    })
}

// ── BackoffTracker ─────────────────────────────────────────────────────────
#[test]
fn backoff_exponential_capped_and_reset() {
    let mut b = BackoffTracker::new(BACKOFF_BASE_MS, BACKOFF_MAX_MS);
    assert!(b.is_eligible("s", 0), "无记录 → 可尝试");
    let (f1, d1) = b.record_failure("s", 1000);
    assert_eq!(f1, 1);
    assert_eq!(d1, BACKOFF_BASE_MS, "首败 = base");
    assert!(!b.is_eligible("s", 1000), "退避中不可尝试");
    assert!(
        b.is_eligible("s", 1000 + BACKOFF_BASE_MS),
        "过退避窗 → 可尝试"
    );
    let (f2, d2) = b.record_failure("s", 2000);
    assert_eq!(f2, 2);
    assert_eq!(d2, BACKOFF_BASE_MS * 2, "二败 = base*2");
    // 上限封顶。
    for _ in 0..20 {
        b.record_failure("s", 0);
    }
    let (_, d) = b.record_failure("s", 0);
    assert_eq!(d, BACKOFF_MAX_MS, "封顶 6h");
    // 成功复位。
    b.record_success("s");
    assert!(b.is_eligible("s", 0));
}

#[test]
fn backoff_prune_removes_inactive() {
    let mut b = BackoffTracker::new(BACKOFF_BASE_MS, BACKOFF_MAX_MS);
    b.record_failure("keep", 0);
    b.record_failure("drop", 0);
    b.prune(&std::collections::HashSet::from(["keep".to_string()]));
    assert!(!b.is_eligible("keep", 0), "keep 保留退避");
    assert!(b.is_eligible("drop", 0), "drop 被剪 → 无记录");
}

#[test]
fn backoff_and_persisted_staleness_fail_open_on_clock_rollback() {
    let mut b = BackoffTracker::new(BACKOFF_BASE_MS, BACKOFF_MAX_MS);
    b.record_failure("s", 10_000);
    assert!(
        b.is_eligible("s", 9_000),
        "墙钟回拨到失败记录之前时不能冻结进程内退避"
    );
    assert!(elapsed_or_clock_rollback(9_000, 10_000, 60_000));
    assert!(!elapsed_or_clock_rollback(10_500, 10_000, 60_000));
}

// ── autoupdate 事件 payload ───────────────────────────────────────────────
#[test]
fn autoupdate_payload_failure_carries_real_error() {
    // 失败结果（perform_subscription_update 的 update_failure 形态）→ success:false + 透传 error。
    let result = json!({
        "success": false,
        "addedServers": 0,
        "updatedServers": 0,
        "deletedServers": 0,
        "error": "DNS 解析失败",
    });
    let p = build_autoupdate_payload("sub-1", "机场A", &result);
    assert_eq!(p["subscriptionId"], json!("sub-1"));
    assert_eq!(p["name"], json!("机场A"));
    assert_eq!(p["success"], json!(false));
    assert_eq!(
        p["error"],
        json!("DNS 解析失败"),
        "失败态须透传后端真实 error，不用笼统兜底"
    );
    assert!(p.get("addedServers").is_none(), "失败态不带计数字段");
}

#[test]
fn autoupdate_payload_failure_keeps_structured_error_metadata() {
    let result = json!({
        "success": false,
        "error": "sanitized transport diagnostic",
        "errorKind": "http",
        "httpStatus": 429,
        "code": "UNTRUSTED_DIAGNOSTIC",
    });
    let p = build_autoupdate_payload("sub-1", "provider", &result);
    assert_eq!(p["errorKind"], "http");
    assert_eq!(p["httpStatus"], 429);
    assert_eq!(p["error"], "sanitized transport diagnostic");
    assert!(p.get("code").is_none());

    let pending = build_autoupdate_payload(
        "sub-1",
        "provider",
        &json!({
            "success": false,
            "code": "SUBSCRIPTION_REFRESH_BLOCKED_BY_PENDING",
        }),
    );
    assert_eq!(pending["success"], false);
    assert_eq!(pending["code"], "SUBSCRIPTION_REFRESH_BLOCKED_BY_PENDING");
    assert!(pending.get("errorKind").is_none());
}

#[test]
fn autoupdate_payload_success_carries_counts() {
    let result = json!({
        "success": true,
        "addedServers": 3,
        "updatedServers": 1,
        "deletedServers": 2,
        "unchanged": false,
    });
    let p = build_autoupdate_payload("sub-2", "机场B", &result);
    assert_eq!(p["success"], json!(true));
    assert_eq!(p["addedServers"], json!(3));
    assert_eq!(p["updatedServers"], json!(1));
    assert_eq!(p["deletedServers"], json!(2));
    assert_eq!(p["unchanged"], json!(false));
    assert!(p.get("error").is_none(), "成功态无 error 字段");
}

#[test]
fn autoupdate_payload_failure_falls_back_when_error_missing() {
    // error 字段缺失（异常返回）→ 兜底文案，绝不 panic / 绝不留空。
    let p = build_autoupdate_payload("x", "", &json!({ "success": false }));
    assert_eq!(p["error"], json!("订阅更新失败"));
}

#[test]
fn sub_name_lookup_by_id() {
    let cfg = json!({ "subscriptions": [
        { "id": "a", "name": "Alpha" },
        { "id": "b", "name": "Beta" },
    ]});
    assert_eq!(sub_name(&cfg, "b"), "Beta");
    assert_eq!(sub_name(&cfg, "missing"), "", "缺失订阅 → 空串（不 panic）");
}

// ── rfc3339 解析 ──────────────────────────────────────────────────────────
#[test]
fn rfc3339_parse_roundtrip_with_stats_engine() {
    // 与 stats-engine created_at_to_rfc3339 互逆（同 civil 算法）。
    let ms: u64 = 1_700_000_000_123;
    let iso = polaris_stats_engine::created_at_to_rfc3339(ms as i64).unwrap();
    assert_eq!(rfc3339_to_epoch_ms(&iso), Some(ms), "iso={iso}");
    // epoch 起点。
    assert_eq!(rfc3339_to_epoch_ms("1970-01-01T00:00:00.000Z"), Some(0));
    // 无毫秒段容忍。
    assert_eq!(rfc3339_to_epoch_ms("1970-01-01T00:00:01Z"), Some(1000));
    // 坏输入 → None。
    assert_eq!(rfc3339_to_epoch_ms("not-a-date"), None);
    assert_eq!(rfc3339_to_epoch_ms(""), None);
}

// ── select_due 决策 ───────────────────────────────────────────────────────
#[test]
fn select_due_respects_master_switch() {
    let mut cfg = base_cfg(json!([{"id":"a","autoUpdate":true}]));
    cfg["autoUpdateSubscriptionOnStart"] = json!(false);
    let b = BackoffTracker::new(BACKOFF_BASE_MS, BACKOFF_MAX_MS);
    // 打断总开关 → 空（无论陈旧）。
    assert!(
        select_due(&cfg, 0, &b, true, Scheduled(Startup))
            .due_ids
            .is_empty(),
        "总开关关 → 不更"
    );
}

// 现实 epoch-ms 基准（>1e11，避开 created_at_to_rfc3339 对小值按「秒」的量级分档）。
const NOW: u64 = 1_700_000_000_000; // 2023-11-14

#[test]
fn select_due_stale_and_autoupdate_gate() {
    let cfg = base_cfg(json!([
        {"id":"stale","autoUpdate":true,"lastUpdated":"1970-01-01T00:00:00.000Z"}, // 远超 12h → 陈旧
        {"id":"fresh","autoUpdate":true,"lastUpdated": polaris_stats_engine::created_at_to_rfc3339((NOW - 3_600_000) as i64)}, // 1h 前 → 不陈旧
        {"id":"off","autoUpdate":false,"lastUpdated":"1970-01-01T00:00:00.000Z"} // autoUpdate 关
    ]));
    let b = BackoffTracker::new(BACKOFF_BASE_MS, BACKOFF_MAX_MS);
    let sel = select_due(&cfg, NOW, &b, true, Scheduled(Periodic));
    assert_eq!(
        sel.due_ids,
        vec!["stale".to_string()],
        "仅陈旧且 autoUpdate 开"
    );
}

#[test]
fn select_due_treats_future_timestamp_as_clock_rollback() {
    let future = polaris_stats_engine::created_at_to_rfc3339((NOW + 3_600_000) as i64);
    let cfg = base_cfg(json!([{"id":"a","autoUpdate":true,"lastUpdated":future}]));
    let b = BackoffTracker::new(BACKOFF_BASE_MS, BACKOFF_MAX_MS);
    assert_eq!(
        select_due(&cfg, NOW, &b, true, Scheduled(Periodic)).due_ids,
        vec!["a"]
    );
}

#[test]
fn select_due_ignore_staleness_uses_min_gap() {
    // 距上次 5min（< 12h interval 但也 < 10min 地板）→ ignore_staleness 下仍不更。
    let recent = polaris_stats_engine::created_at_to_rfc3339((NOW - 5 * 60_000) as i64);
    let cfg = base_cfg(json!([{"id":"a","autoUpdate":true,"lastUpdated": recent}]));
    let b = BackoffTracker::new(BACKOFF_BASE_MS, BACKOFF_MAX_MS);
    assert!(
        select_due(&cfg, NOW, &b, true, Scheduled(Startup))
            .due_ids
            .is_empty(),
        "5min < 10min 地板 → 不更"
    );
    // 距上次 15min（> 10min 地板）→ ignore_staleness 下更。
    let older = polaris_stats_engine::created_at_to_rfc3339((NOW - 15 * 60_000) as i64);
    let cfg2 = base_cfg(json!([{"id":"a","autoUpdate":true,"lastUpdated": older}]));
    assert_eq!(
        select_due(&cfg2, NOW, &b, true, Scheduled(Startup)).due_ids,
        vec!["a".to_string()]
    );
}

#[test]
fn select_due_backoff_skips() {
    let cfg =
        base_cfg(json!([{"id":"a","autoUpdate":true,"lastUpdated":"1970-01-01T00:00:00.000Z"}]));
    let mut b = BackoffTracker::new(BACKOFF_BASE_MS, BACKOFF_MAX_MS);
    b.record_failure("a", 1000); // 退避到 1000+base
    assert!(
        select_due(&cfg, 1000, &b, true, Scheduled(Periodic))
            .due_ids
            .is_empty(),
        "退避中跳过"
    );
    assert_eq!(
        select_due(&cfg, 1000 + BACKOFF_BASE_MS, &b, true, Scheduled(Periodic)).due_ids,
        vec!["a".to_string()],
        "退避过 → 更"
    );
}

#[test]
fn select_due_interval_zero_is_manual_only_for_periodic_tick() {
    // #18：UI「仅手动」= interval 0。周期巡检腿一律不选；启动补更腿不受影响（独立开关）。
    let mut cfg = base_cfg(json!([
        {"id":"a","autoUpdate":true,"lastUpdated":"1970-01-01T00:00:00.000Z"}
    ]));
    cfg["subscriptionUpdateIntervalHours"] = json!(0);
    let b = BackoffTracker::new(BACKOFF_BASE_MS, BACKOFF_MAX_MS);
    assert!(
        select_due(&cfg, NOW, &b, true, Scheduled(Periodic))
            .due_ids
            .is_empty(),
        "interval=0 → 周期巡检不选任何订阅（旧实现会当成 12h 照更）"
    );
    assert_eq!(
        select_due(&cfg, NOW, &b, true, Scheduled(Startup)).due_ids,
        vec!["a".to_string()],
        "interval=0 不影响启动补更腿（仍守 10min 地板）"
    );
}

#[test]
fn select_due_missing_or_bad_interval_still_falls_back_to_default() {
    // 缺字段 / 非数 → 仍回落 12h（存量行为不变，只有显式 0 才是「仅手动」）。
    let mut cfg = base_cfg(json!([
        {"id":"a","autoUpdate":true,"lastUpdated":"1970-01-01T00:00:00.000Z"}
    ]));
    cfg.as_object_mut()
        .unwrap()
        .remove("subscriptionUpdateIntervalHours");
    let b = BackoffTracker::new(BACKOFF_BASE_MS, BACKOFF_MAX_MS);
    assert_eq!(
        select_due(&cfg, NOW, &b, true, Scheduled(Periodic)).due_ids,
        vec!["a".to_string()]
    );
    cfg["subscriptionUpdateIntervalHours"] = json!("12");
    assert_eq!(
        select_due(&cfg, NOW, &b, true, Scheduled(Periodic)).due_ids,
        vec!["a".to_string()]
    );
}

#[test]
fn select_due_via_proxy_pending_when_proxy_down() {
    // 全局 proxy 策略 + 代理未起 → 跳过 + pending；直连订阅照常。
    let mut cfg = base_cfg(json!([
        {"id":"proxied","autoUpdate":true,"lastUpdated":"1970-01-01T00:00:00.000Z"},
        {"id":"direct","autoUpdate":true,"updateViaProxy":false,"lastUpdated":"1970-01-01T00:00:00.000Z"}
    ]));
    cfg["subscriptionProxyPolicy"] = json!("proxy"); // 全强制经代理
    let b = BackoffTracker::new(BACKOFF_BASE_MS, BACKOFF_MAX_MS);
    let sel = select_due(&cfg, 100 * 3_600_000, &b, false, Scheduled(Periodic)); // 代理未起
    assert_eq!(
        sel.pending_proxy_catchup,
        HashMap::from([("direct".into(), Periodic), ("proxied".into(), Periodic)])
    );
    assert!(
        sel.due_ids.is_empty(),
        "proxy 策略下两订阅都经代理 → 全跳过"
    );
    // 代理起了 → 两个都更。
    let sel2 = select_due(&cfg, 100 * 3_600_000, &b, true, Scheduled(Periodic));
    assert_eq!(sel2.due_ids.len(), 2);
    assert!(sel2.pending_proxy_catchup.is_empty());
}

#[test]
fn ready_event_during_active_round_is_coalesced_and_drained_without_overlapping_runner() {
    let scheduler = SubscriptionScheduler::new();
    let now = rfc3339_to_epoch_ms("2024-01-01T12:00:00Z").unwrap();
    let periodic = Round::Scheduled(Periodic);
    assert_eq!(
        lock_inner(&scheduler.inner).begin_round(periodic),
        Some(periodic)
    );
    let mut config = base_cfg(json!([
        {"id":"proxied", "autoUpdate":true, "updateViaProxy":true},
        {"id":"direct", "autoUpdate":true, "updateViaProxy":false, "lastUpdated":"2024-01-01T00:00:00Z"},
        {"id":"fresh", "autoUpdate":true, "updateViaProxy":false, "lastUpdated":"2024-01-01T11:00:00Z"}
    ]));
    let mut guard = RunningGuard {
        inner: Arc::clone(&scheduler.inner),
        armed: true,
    };
    {
        let mut inner = lock_inner(&scheduler.inner);
        // A ready event can precede selection setting pending_proxy_catchup.
        assert_eq!(inner.begin_round(Round::ProxyReady), None);
        assert_eq!(inner.begin_round(Round::ProxyReady), None);
        let blocked = select_due(&config, now - 1, &inner.backoff, false, Scheduled(Periodic));
        assert!(inner.record_selection(blocked, periodic).is_empty());
    }
    assert_eq!(guard.next_round(), Some(Round::ProxyReady));
    assert!(
        lock_inner(&scheduler.inner).is_running,
        "catch-up retains the same gate"
    );
    assert!(
        !lock_inner(&scheduler.inner).proxy_ready_requested,
        "duplicate wakes coalesce"
    );
    {
        let mut inner = lock_inner(&scheduler.inner);
        // A real tick can also arrive while the scoped ready pass already owns the runner.
        assert_eq!(inner.begin_round(periodic), None);
        assert_eq!(inner.begin_round(periodic), None);
        let catchup = select_due(
            &config,
            now,
            &inner.backoff,
            true,
            ProxyReady(&inner.pending_proxy_catchup),
        );
        assert_eq!(
            inner.record_selection(catchup, Round::ProxyReady),
            ["proxied"]
        );
        inner.pending_proxy_catchup.remove("proxied");
        config["subscriptions"][0]["lastUpdated"] = json!("2024-01-01T12:00:00Z");
    }
    assert_eq!(guard.next_round(), Some(periodic));
    {
        let mut inner = lock_inner(&scheduler.inner);
        let tick = select_due(&config, now, &inner.backoff, true, Scheduled(Periodic));
        assert_eq!(inner.record_selection(tick, periodic), ["direct"]);
    }
    assert_eq!(guard.next_round(), None);
    assert!(!lock_inner(&scheduler.inner).is_running);
    // A successor may acquire before this old guard is dropped; Drop must not unlock it.
    lock_inner(&scheduler.inner).is_running = true;
    drop(guard);
    assert!(lock_inner(&scheduler.inner).is_running);
}

#[test]
fn ready_event_after_release_starts_catchup_only_when_pending() {
    let scheduler = SubscriptionScheduler::new();
    let mut inner = lock_inner(&scheduler.inner);
    assert_eq!(inner.begin_round(Round::ProxyReady), None);
    inner
        .pending_proxy_catchup
        .insert("proxied".into(), Periodic);
    assert_eq!(
        inner.begin_round(Round::ProxyReady),
        Some(Round::ProxyReady)
    );
    assert!(!inner.proxy_ready_requested);
}

#[test]
fn catchup_rechecks_the_periodic_candidates_against_live_config_and_backoff() {
    let now = rfc3339_to_epoch_ms("2024-01-01T12:00:00Z").unwrap();
    let mut cfg = base_cfg(json!([
        {"id":"direct", "autoUpdate":true, "updateViaProxy":false, "lastUpdated":"2024-01-01T11:00:00Z"},
        {"id":"recent-proxied", "autoUpdate":true, "updateViaProxy":true, "lastUpdated":"2024-01-01T11:00:00Z"},
        {"id":"proxied", "autoUpdate":true, "updateViaProxy":true, "lastUpdated":"2023-12-31T23:00:00Z"},
        {"id":"soon-direct", "autoUpdate":true, "updateViaProxy":true},
        {"id":"backoff", "autoUpdate":true, "updateViaProxy":true},
        {"id":"now-off", "autoUpdate":true, "updateViaProxy":true},
        {"id":"recent-manual", "autoUpdate":true, "updateViaProxy":true},
        {"id":"deleted", "autoUpdate":true, "updateViaProxy":true}
    ]));
    cfg["subscriptionProxyPolicy"] = json!("follow");
    let mut backoff = BackoffTracker::new(BACKOFF_BASE_MS, BACKOFF_MAX_MS);
    let first = select_due(&cfg, now, &backoff, false, Scheduled(Periodic));
    assert!(first.due_ids.is_empty());
    assert_eq!(first.pending_proxy_catchup.len(), 6);
    assert_eq!(first.pending_proxy_catchup.get("proxied"), Some(&Periodic));
    let scope = ProxyReady(&first.pending_proxy_catchup);
    let lost_proxy = select_due(&cfg, now + 1, &backoff, false, scope);
    assert_eq!(
        lost_proxy, first,
        "a proxy that stopped again keeps the same pending policy"
    );

    cfg["subscriptions"][3]["updateViaProxy"] = json!(false);
    backoff.record_failure("backoff", now);
    cfg["subscriptions"][5]["autoUpdate"] = json!(false);
    cfg["subscriptions"][6]["lastUpdated"] = json!("2024-01-01T11:00:00Z");
    cfg["subscriptions"].as_array_mut().unwrap().pop();
    cfg["subscriptions"].as_array_mut().unwrap().push(json!({
        "id":"newly-added", "autoUpdate":true, "updateViaProxy":true
    }));

    let catchup = select_due(&cfg, now + 1, &backoff, true, scope);
    assert_eq!(catchup.due_ids, ["proxied"]);
    assert!(catchup.pending_proxy_catchup.is_empty());
    for interval in [0, 24] {
        cfg["subscriptionUpdateIntervalHours"] = json!(interval);
        assert_eq!(
            select_due(&cfg, now + 1, &backoff, true, scope),
            DueSelection::default()
        );
    }
    cfg["subscriptionUpdateIntervalHours"] = json!(12);
    cfg["autoUpdateSubscriptionOnStart"] = json!(false);
    assert_eq!(
        select_due(&cfg, now + 1, &backoff, true, scope),
        DueSelection::default()
    );
}

#[test]
fn periodic_selection_cannot_erase_a_queued_catchup_including_manual_only_interval() {
    let now = rfc3339_to_epoch_ms("2024-01-01T12:00:00Z").unwrap();
    for interval in [0, 12] {
        for ready_before_selection in [false, true] {
            let scheduler = SubscriptionScheduler::new();
            let mut config = base_cfg(json!([{
                "id":"proxied", "autoUpdate":true, "updateViaProxy":true,
                "lastUpdated":"2024-01-01T11:00:00Z"
            }]));
            config["subscriptionUpdateIntervalHours"] = json!(interval);
            config["subscriptionProxyPolicy"] = json!("follow");
            {
                let mut inner = lock_inner(&scheduler.inner);
                // Startup owes a catch-up: the one-hour-old item clears the ten-minute
                // startup floor, but the proxy is still down.
                let startup = select_due(&config, now, &inner.backoff, false, Scheduled(Startup));
                assert_eq!(startup.pending_proxy_catchup.get("proxied"), Some(&Startup));
                assert!(startup.due_ids.is_empty());
                inner.record_selection(startup, Round::Scheduled(Startup));
                inner.is_running = true;
                if ready_before_selection {
                    assert_eq!(inner.begin_round(Round::ProxyReady), None);
                }
                // The timer takes the gate while the proxy becomes ready. A periodic
                // selection has no due work under either 12h or manual-only interval.
                let periodic = select_due(&config, now, &inner.backoff, true, Scheduled(Periodic));
                assert_eq!(periodic, DueSelection::default());
                inner.record_selection(periodic, Round::Scheduled(Periodic));
                assert_eq!(inner.pending_proxy_catchup.get("proxied"), Some(&Startup));
                if !ready_before_selection {
                    assert_eq!(inner.begin_round(Round::ProxyReady), None);
                }
            }
            let mut guard = RunningGuard {
                inner: Arc::clone(&scheduler.inner),
                armed: true,
            };
            assert_eq!(guard.next_round(), Some(Round::ProxyReady));
            {
                let mut inner = lock_inner(&scheduler.inner);
                assert!(
                    inner.is_running,
                    "catch-up must retain the same runner gate"
                );
                assert!(
                    !inner.proxy_ready_requested,
                    "one pass consumes duplicate ready events"
                );
                let catchup = select_due(
                    &config,
                    now,
                    &inner.backoff,
                    true,
                    ProxyReady(&inner.pending_proxy_catchup),
                );
                assert_eq!(catchup.due_ids, ["proxied"]);
                inner.record_selection(catchup, Round::ProxyReady);
                inner.pending_proxy_catchup.remove("proxied");
                assert!(inner.pending_proxy_catchup.is_empty());
            }
            assert_eq!(guard.next_round(), None);
            assert!(!lock_inner(&scheduler.inner).is_running);
        }
    }
}

#[test]
fn idle_ready_event_still_sees_pending_intent_after_an_empty_periodic_pass() {
    let scheduler = SubscriptionScheduler::new();
    let config = base_cfg(json!([{
        "id":"proxied", "autoUpdate":true, "updateViaProxy":true,
        "lastUpdated":"2024-01-01T11:00:00Z"
    }]));
    let now = rfc3339_to_epoch_ms("2024-01-01T12:00:00Z").unwrap();
    let mut inner = lock_inner(&scheduler.inner);
    let startup = select_due(&config, now, &inner.backoff, false, Scheduled(Startup));
    inner.record_selection(startup, Round::Scheduled(Startup));
    let periodic = select_due(&config, now, &inner.backoff, true, Scheduled(Periodic));
    assert_eq!(periodic, DueSelection::default());
    inner.record_selection(periodic, Round::Scheduled(Periodic));
    inner.queue_round(Round::ProxyReady);
    assert!(
        inner.proxy_ready_requested,
        "idle ready must schedule the still-owed catch-up"
    );
    let periodic = select_due(
        &config,
        now + 12 * 3_600_000,
        &inner.backoff,
        true,
        Scheduled(Periodic),
    );
    assert_eq!(
        inner.record_selection(periodic, Round::Scheduled(Periodic)),
        ["proxied"]
    );
    inner.pending_proxy_catchup.remove("proxied");
    assert!(
        inner.take_next_round().is_none(),
        "a normal pass already selected the owed subscription"
    );
}

#[test]
fn offline_round_preserves_startup_and_releases_the_runner_until_the_next_trigger() {
    let scheduler = SubscriptionScheduler::new();
    let startup = Round::Scheduled(Startup);
    for request in [startup, Round::Scheduled(Periodic)] {
        assert_eq!(
            lock_inner(&scheduler.inner).begin_round(request),
            Some(startup)
        );
        let mut guard = RunningGuard {
            inner: Arc::clone(&scheduler.inner),
            armed: true,
        };
        assert!(guard.defer_if_offline(startup, || true));
        assert!(!lock_inner(&scheduler.inner).is_running);
    }

    let mut inner = lock_inner(&scheduler.inner);
    // Mobile recovery may have no proxy or network wake. The existing tick must
    // consume the startup debt even with periodic subscription updates disabled.
    assert_eq!(inner.begin_round(Round::Scheduled(Periodic)), Some(startup));
    let mut config = base_cfg(json!([
        {"id":"proxied", "autoUpdate":true, "updateViaProxy":true},
        {"id":"direct", "autoUpdate":true, "updateViaProxy":false}
    ]));
    config["subscriptionUpdateIntervalHours"] = json!(0);
    assert_eq!(
        select_due(&config, NOW, &inner.backoff, true, Scheduled(Startup)).due_ids,
        ["proxied", "direct"]
    );
}

#[test]
fn interrupted_catchup_preserves_transport_failure_and_unattempted_subscriptions() {
    let scheduler = SubscriptionScheduler::new();
    let config = base_cfg(json!([
        {"id":"first", "autoUpdate":true, "updateViaProxy":true},
        {"id":"second", "autoUpdate":true, "updateViaProxy":true},
        {"id":"third", "autoUpdate":true, "updateViaProxy":true}
    ]));
    let catchup = Round::ProxyReady;
    {
        let mut inner = lock_inner(&scheduler.inner);
        let selection = select_due(&config, NOW, &inner.backoff, false, Scheduled(Startup));
        inner.record_selection(selection, Round::Scheduled(Startup));
        assert_eq!(inner.begin_round(catchup), Some(catchup));
        let selection = select_due(
            &config,
            NOW,
            &inner.backoff,
            true,
            ProxyReady(&inner.pending_proxy_catchup),
        );
        assert_eq!(
            inner.record_selection(selection, catchup),
            ["first", "second", "third"]
        );
        inner.pending_proxy_catchup.remove("first");
    }
    let mut guard = RunningGuard {
        inner: Arc::clone(&scheduler.inner),
        armed: true,
    };
    let second = json!({"success":false,"errorKind":"timeout"});
    assert!(refresh_transport_failed(
        &second,
        refresh_completion_status(&second)
    ));
    assert!(!guard.defer_if_offline(catchup, || false));
    assert!(guard.defer_if_offline(catchup, || true));
    let mut inner = lock_inner(&scheduler.inner);
    assert_eq!(inner.begin_round(catchup), Some(catchup));
    let selection = select_due(
        &config,
        NOW,
        &inner.backoff,
        true,
        ProxyReady(&inner.pending_proxy_catchup),
    );
    assert_eq!(selection.due_ids, ["second", "third"]);
}

#[test]
fn only_unsuccessful_classified_transport_failures_can_defer_offline() {
    for kind in ["dns", "timeout", "refused"] {
        let result = json!({"success":false,"errorKind":kind});
        assert!(refresh_transport_failed(
            &result,
            refresh_completion_status(&result)
        ));
    }
    for result in [
        json!({"success":true,"errorKind":"timeout"}),
        json!({"success":false,"superseded":true,"errorKind":"timeout"}),
        json!({"success":false,"errorKind":"http","httpStatus":503}),
        json!({"success":false,"errorKind":"parse"}),
        json!({"success":false,"errorKind":"ssrf"}),
        json!({"success":false,"errorKind":"operation_timeout"}),
        json!({"success":false,"errorKind":"unknown","error":"connection timeout"}),
        json!({"success":false,"error":"connection timeout"}),
    ] {
        assert!(
            !refresh_transport_failed(&result, refresh_completion_status(&result)),
            "{result}"
        );
    }
}

#[test]
fn two_known_different_network_epochs_cover_recovery_before_the_request_returns() {
    assert!(crossed_network_epoch(Some(7), Some(9)));
    assert!(!crossed_network_epoch(Some(9), Some(9)));
    assert!(!crossed_network_epoch(Some(7), None));
    assert!(!crossed_network_epoch(None, Some(9)));
    assert!(!crossed_network_epoch(None, None));
}

#[test]
fn overlapping_ready_event_without_blocked_subscriptions_does_not_start_catchup() {
    let scheduler = SubscriptionScheduler::new();
    {
        let mut inner = lock_inner(&scheduler.inner);
        inner.is_running = true;
        assert_eq!(inner.begin_round(Round::ProxyReady), None);
        let config = base_cfg(json!([{
            "id":"recent-direct", "autoUpdate":true, "updateViaProxy":false,
            "lastUpdated":"2024-01-01T11:00:00Z"
        }]));
        let now = rfc3339_to_epoch_ms("2024-01-01T12:00:00Z").unwrap();
        let selection = select_due(&config, now, &inner.backoff, true, Scheduled(Periodic));
        assert_eq!(selection, DueSelection::default());
        inner.record_selection(selection, Round::Scheduled(Periodic));
        assert!(inner.pending_proxy_catchup.is_empty());
    }
    let mut guard = RunningGuard {
        inner: Arc::clone(&scheduler.inner),
        armed: true,
    };
    assert_eq!(guard.next_round(), None);
    let inner = lock_inner(&scheduler.inner);
    assert!(!inner.is_running);
    assert!(!inner.proxy_ready_requested);
}

#[test]
fn superseded_refresh_is_not_a_scheduler_failure_or_announcement() {
    assert_eq!(
        refresh_completion_status(&json!({"success":false,"superseded":true})),
        None
    );
    assert_eq!(
        refresh_completion_status(&json!({"success":false})),
        Some(false)
    );
    assert_eq!(
        refresh_completion_status(&json!({"success":true})),
        Some(true)
    );
    assert_eq!(
        refresh_completion_status(&json!({"success":false,"superseded":"true"})),
        Some(false)
    );
}


#[test]
fn process_owner_lazily_retains_one_scheduler_without_starting_it() {
    let owner = SubscriptionSchedulerOwner::default();
    assert!(owner.0.get().is_none());

    let start = std::sync::Barrier::new(12);
    let mut installs = std::thread::scope(|scope| {
        (0..12)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    owner.install().clone()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect::<Vec<_>>()
    });
    let scheduler = installs.pop().unwrap();
    assert!(installs.iter().all(|value| Arc::ptr_eq(value, &scheduler)));
    assert!(Arc::ptr_eq(owner.install(), &scheduler));
    assert!(!lock_inner(&scheduler.inner).started);

    let weak = Arc::downgrade(&scheduler);
    drop(installs);
    drop(scheduler);
    assert!(weak.upgrade().is_some());
    drop(owner);
    assert!(weak.upgrade().is_none());
}
