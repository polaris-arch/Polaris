use super::*;
use crate::test_support::crate_code;
use serde_json::json;

#[test]
fn app_runtime_rule_scheduler_is_visible_only_after_the_original_start_returns() {
    let owner = RuleResourceSchedulerOwner::default();
    assert!(owner.get().is_none());
    let mut started = None;
    owner.start_then_publish(|scheduler| {
        assert!(owner.get().is_none());
        owner
            .start_then_publish(|_| panic!("a reentrant install must not start another scheduler"));
        started = Some(scheduler.clone());
    });
    assert!(Arc::ptr_eq(owner.get().unwrap(), &started.unwrap()));
    owner.start_then_publish(|_| panic!("a repeated install must keep the identical scheduler"));
}

#[test]
fn unwinding_host_setup_leaves_rule_scheduler_unpublished_without_replay() {
    let owner = RuleResourceSchedulerOwner::default();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        owner.start_then_publish(|_| panic!("synthetic unwind during host registration"));
    }));
    assert!(failed.is_err());
    assert!(owner.get().is_none());
    owner.start_then_publish(|_| panic!("an unwound setup must not replay startup"));
    assert!(owner.get().is_none());
}

#[test]
fn poisoned_scheduler_lock_recovers_and_running_guard_still_resets() {
    let scheduler = RuleResourceScheduler::new();
    let poisoned = Arc::clone(&scheduler.inner);
    assert!(std::thread::spawn(move || {
        let _guard = poisoned.lock().unwrap();
        panic!("poison rule resource scheduler lock");
    })
    .join()
    .is_err());

    lock_inner(&scheduler.inner).is_running = true;
    drop(RunningGuard {
        inner: Arc::clone(&scheduler.inner),
    });
    assert!(!lock_inner(&scheduler.inner).is_running);
}

#[test]
fn resume_and_timer_cannot_overlap_a_live_round() {
    let scheduler = RuleResourceScheduler::new();
    let active = scheduler.try_running_guard().expect("first round starts");
    assert!(scheduler.try_running_guard().is_none());
    drop(active);
    assert!(scheduler.try_running_guard().is_some());
}

const NOW: u64 = 1_700_000_000_000; // 2023-11-14
const HOUR: u64 = 3_600_000;

/// 全部文件都在（默认注入）。
fn all_present(_: &Value) -> bool {
    true
}
/// 全部文件都缺。
fn all_missing(_: &Value) -> bool {
    false
}

fn iso(ms: u64) -> String {
    polaris_stats_engine::created_at_to_rfc3339(ms as i64).unwrap()
}

fn cfg_with(resources: Value) -> Value {
    json!({ "ruleResources": resources })
}

fn fresh(id: &str) -> Value {
    json!({ "id": id, "fileName": format!("{id}.srs"), "downloadedAt": iso(NOW - HOUR) })
}
fn stale(id: &str) -> Value {
    json!({ "id": id, "fileName": format!("{id}.srs"), "downloadedAt": iso(NOW - 24 * HOUR) })
}

fn tracker() -> BackoffTracker {
    BackoffTracker::new(BACKOFF_BASE_MS, BACKOFF_MAX_MS)
}

#[test]
fn resume_after_suspension_only_updates_due_resources_with_their_own_period() {
    let mut cfg = cfg_with(json!([fresh("a")]));
    cfg["ruleResourceUpdateIntervalHours"] = json!(6);
    cfg["subscriptionUpdateIntervalHours"] = json!(0);
    let mut backoff = tracker();
    assert!(plan_due_updates(&cfg, NOW, &mut backoff, &all_present)
        .external_ids
        .is_empty());
    assert_eq!(
        plan_due_updates(&cfg, NOW + 5 * HOUR, &mut backoff, &all_present).external_ids,
        vec!["a".to_string()]
    );
    for disabled in [
        json!({"ruleResourceUpdateIntervalHours": 0}),
        json!({"ruleResourceAutoUpdate": false}),
    ] {
        let mut disabled_cfg = cfg.clone();
        disabled_cfg
            .as_object_mut()
            .unwrap()
            .extend(disabled.as_object().unwrap().clone());
        let plan = plan_due_updates(&disabled_cfg, NOW + 24 * HOUR, &mut backoff, &all_missing);
        assert!(plan.external_ids.is_empty());
        assert!(plan.builtin_tags.is_empty());
        assert!(!catalog_refresh_due(&disabled_cfg, NOW + 24 * HOUR, 0, 0));
    }
}

#[test]
fn repeated_resumes_keep_the_failed_resource_backoff() {
    let cfg = cfg_with(json!([stale("a")]));
    let mut backoff = tracker();
    let builtin_tag = builtin_geo_rulesets()[0].tag.clone();
    backoff.record_failure("a", NOW);
    backoff.record_failure(&builtin_id_for(&builtin_tag), NOW);
    for resumed_at in [NOW, NOW + 1, NOW + BACKOFF_BASE_MS - 1] {
        let plan = plan_due_updates(&cfg, resumed_at, &mut backoff, &all_present);
        assert!(plan.external_ids.is_empty());
        assert!(!plan.builtin_tags.contains(&builtin_tag));
    }
    assert_eq!(
        plan_due_updates(&cfg, NOW + BACKOFF_BASE_MS, &mut backoff, &all_present).external_ids,
        vec!["a".to_string()]
    );
    assert!(
        plan_due_updates(&cfg, NOW + BACKOFF_BASE_MS, &mut backoff, &all_present)
            .builtin_tags
            .contains(&builtin_tag)
    );
}

#[test]
fn startup_timer_and_resume_cannot_run_overlapping_rounds() {
    let scheduler = Arc::new(RuleResourceScheduler::new());
    let running = scheduler.try_running_guard().unwrap();
    let contender = scheduler.clone();
    assert!(
        std::thread::spawn(move || contender.try_running_guard().is_none())
            .join()
            .unwrap()
    );
    assert!(scheduler.try_running_guard().is_none());
    drop(running);
    let next = scheduler.try_running_guard().unwrap();
    drop(next);
    assert!(!lock_inner(&scheduler.inner).is_running);
}

#[test]
fn master_switch_only_stops_when_explicitly_false() {
    let mut cfg = cfg_with(json!([stale("a")]));
    cfg["ruleResourceAutoUpdate"] = json!(false);
    assert!(
        select_due_resources(&cfg, NOW, &tracker(), &all_present).is_empty(),
        "显式 false → 停"
    );
    // 缺省（老配置 undefined）→ 照跑。这是与本仓 UI `!!config.ruleResourceAutoUpdate` 的已知
    // 不一致点，代码按 上游 语义（缺省=开）。
    let cfg_default = cfg_with(json!([stale("a")]));
    assert_eq!(
        select_due_resources(&cfg_default, NOW, &tracker(), &all_present),
        vec!["a".to_string()]
    );
    // 显式 true 同样跑。
    let mut cfg_on = cfg_with(json!([stale("a")]));
    cfg_on["ruleResourceAutoUpdate"] = json!(true);
    assert_eq!(
        select_due_resources(&cfg_on, NOW, &tracker(), &all_present),
        vec!["a".to_string()]
    );
}

#[test]
fn stale_and_fresh_are_split() {
    let cfg = cfg_with(json!([stale("old"), fresh("new")]));
    assert_eq!(
        select_due_resources(&cfg, NOW, &tracker(), &all_present),
        vec!["old".to_string()],
        "仅超间隔的进入本轮"
    );
}

#[test]
fn future_resource_timestamp_after_clock_rollback_is_due() {
    let cfg = cfg_with(json!([{
        "id": "future",
        "fileName": "future.srs",
        "downloadedAt": iso(NOW + HOUR)
    }]));
    assert_eq!(
        select_due_resources(&cfg, NOW, &tracker(), &all_present),
        vec!["future".to_string()]
    );
}

#[test]
fn never_downloaded_is_always_due() {
    // 无 downloadedAt / 空串 → 从未记录 → 立即到期。
    let cfg = cfg_with(json!([
        { "id": "a", "fileName": "a.srs" },
        { "id": "b", "fileName": "b.srs", "downloadedAt": "" },
    ]));
    assert_eq!(
        select_due_resources(&cfg, NOW, &tracker(), &all_present),
        vec!["a".to_string(), "b".to_string()]
    );
}

#[test]
fn missing_file_forces_update_even_when_fresh() {
    // 1h 前刚下过（远未到 12h），但磁盘文件不在 → 强制补更。
    let cfg = cfg_with(json!([fresh("a")]));
    assert!(
        select_due_resources(&cfg, NOW, &tracker(), &all_present).is_empty(),
        "文件在 + 新鲜 → 不更"
    );
    assert_eq!(
        select_due_resources(&cfg, NOW, &tracker(), &all_missing),
        vec!["a".to_string()],
        "文件缺失 → 即便新鲜也补更"
    );
}

#[test]
fn missing_filename_field_treated_as_missing_file() {
    // fileName 缺失 = 条目损坏 → 按文件缺失处理（进入本轮，由命令层如实报 BAD_ITEM）。
    let cfg = cfg_with(json!([{ "id": "a", "downloadedAt": iso(NOW - HOUR) }]));
    assert_eq!(
        select_due_resources(&cfg, NOW, &tracker(), &all_present),
        vec!["a".to_string()]
    );
}

#[test]
fn backoff_skips_then_recovers() {
    let cfg = cfg_with(json!([stale("a")]));
    let mut b = tracker();
    b.record_failure("a", NOW);
    assert!(
        select_due_resources(&cfg, NOW, &b, &all_present).is_empty(),
        "退避中跳过"
    );
    assert_eq!(
        select_due_resources(&cfg, NOW + BACKOFF_BASE_MS, &b, &all_present),
        vec!["a".to_string()],
        "退避过期 → 恢复"
    );
    // 退避对「文件缺失」同样生效：故障源不因缺文件被高频重试。
    assert!(
        select_due_resources(&cfg, NOW, &b, &all_missing).is_empty(),
        "退避中即便文件缺失也跳过"
    );
}

#[test]
fn interval_falls_back_to_default_on_illegal_values() {
    // 13h 前下过：默认 12h 下算陈旧；若非法值被当成别的数就会判错。
    let res = json!([{ "id": "a", "fileName": "a.srs", "downloadedAt": iso(NOW - 13 * HOUR) }]);
    for bad in [json!(null), json!("12"), json!(-1), json!(1.5)] {
        let mut cfg = cfg_with(res.clone());
        cfg["ruleResourceUpdateIntervalHours"] = bad.clone();
        assert_eq!(
            select_due_resources(&cfg, NOW, &tracker(), &all_present),
            vec!["a".to_string()],
            "非法值 {bad} 应回落 12h"
        );
    }
    // 合法自定义间隔被尊重：24h 间隔下 13h 前的资源不陈旧。
    let mut cfg = cfg_with(res);
    cfg["ruleResourceUpdateIntervalHours"] = json!(24);
    assert!(select_due_resources(&cfg, NOW, &tracker(), &all_present).is_empty());
}

#[test]
fn interval_zero_is_manual_only() {
    // #18 的 0 语义：本调度器只有一条腿 → 0 = 彻底不自动跑（含文件缺失的强制补更）。
    let mut cfg = cfg_with(json!([stale("a")]));
    cfg["ruleResourceUpdateIntervalHours"] = json!(0);
    assert!(select_due_resources(&cfg, NOW, &tracker(), &all_present).is_empty());
    assert!(
        select_due_resources(&cfg, NOW, &tracker(), &all_missing).is_empty(),
        "仅手动优先于文件缺失补更（用户显式要求别动网）"
    );
}

#[test]
fn missing_or_bad_resources_array_is_empty() {
    assert!(select_due_resources(&json!({}), NOW, &tracker(), &all_present).is_empty());
    assert!(select_due_resources(
        &json!({"ruleResources": "x"}),
        NOW,
        &tracker(),
        &all_present
    )
    .is_empty());
    // 无 id 的条目跳过（无退避键可记，也无法调 redownload）。
    let cfg = cfg_with(json!([{ "fileName": "a.srs" }]));
    assert!(select_due_resources(&cfg, NOW, &tracker(), &all_missing).is_empty());
}

#[test]
fn round_plan_keeps_builtin_updates_when_external_leg_has_no_work() {
    let registered: Vec<String> = builtin_geo_rulesets().into_iter().map(|b| b.tag).collect();
    for cfg in [
        json!({}),
        cfg_with(json!([])),
        cfg_with(json!([fresh("a")])),
    ] {
        let plan = plan_due_updates(&cfg, NOW, &mut tracker(), &all_present);
        assert!(plan.external_ids.is_empty());
        assert_eq!(plan.builtin_tags, registered);
    }
}

#[test]
fn round_plan_respects_builtin_staleness_switch_interval_and_backoff_pruning() {
    let builtins = builtin_geo_rulesets();
    let tag = &builtins[0].tag;
    let key = builtin_id_for(tag);
    let mut cfg = json!({ "builtinGeoMeta": {} });
    for b in &builtins {
        cfg["builtinGeoMeta"][&b.tag] = json!({ "updatedAt": iso(NOW - HOUR) });
    }
    assert!(plan_due_updates(&cfg, NOW, &mut tracker(), &all_present)
        .builtin_tags
        .is_empty());
    cfg["builtinGeoMeta"][tag] = json!({ "updatedAt": iso(NOW - 24 * HOUR) });
    let mut backoff = tracker();
    backoff.record_failure(&key, NOW);
    backoff.record_failure("removed-external", NOW);
    let plan = plan_due_updates(&cfg, NOW + 1, &mut backoff, &all_present);
    assert!(plan.builtin_tags.is_empty(), "内置失败退避须跨 prune 保留");
    assert!(!backoff.is_eligible(&key, NOW + 1));
    assert!(backoff.is_eligible("removed-external", NOW + 1));
    assert_eq!(
        plan_due_updates(&cfg, NOW + BACKOFF_BASE_MS, &mut backoff, &all_present).builtin_tags,
        vec![tag.clone()]
    );
    for (field, value) in [
        ("ruleResourceAutoUpdate", json!(false)),
        ("ruleResourceUpdateIntervalHours", json!(0)),
    ] {
        let mut disabled = cfg.clone();
        disabled[field] = value;
        let plan = plan_due_updates(&disabled, NOW, &mut tracker(), &all_missing);
        assert_eq!(plan, DueUpdatePlan::default());
    }
}

/* ── 资源库目录（catalog）刷新腿 ─────────────────────────────────────────────────── */

/// 空配置（总开关缺省=开、间隔缺省 12h）。
fn cfg_empty() -> Value {
    json!({})
}

#[test]
fn catalog_refresh_due_when_never_fetched() {
    // 从未拉过（缓存无 fetchedAt）+ 本进程未尝试过 → 立即到期（对齐 上游的 `?? 0`）。
    assert!(catalog_refresh_due(&cfg_empty(), NOW, 0, 0));
}

#[test]
fn catalog_refresh_throttled_by_cached_fetched_at() {
    // **节流的第一条腿**：上次成功拉取在间隔内 → 跳过；跨过间隔 → 到期。
    // 删掉 `cached_fetched_at_ms` 这一项（或整个节流）→ 本用例第一条断言转红。
    assert!(
        !catalog_refresh_due(&cfg_empty(), NOW, NOW - 11 * HOUR, 0),
        "11h < 12h 间隔 → 不刷（每 30min 一 tick，不节流就是每 30min 白打一次 GitHub）"
    );
    assert!(catalog_refresh_due(&cfg_empty(), NOW, NOW - 13 * HOUR, 0));
    // 边界：恰好到点即刷（`>=`，与 上游 同）。
    assert!(catalog_refresh_due(&cfg_empty(), NOW, NOW - 12 * HOUR, 0));
}

#[test]
fn catalog_refresh_throttled_by_last_attempt_even_when_never_fetched() {
    // **节流的第二条腿**：远程一直拉不到 ⇒ 缓存 fetchedAt 恒 0，只靠它会每 tick 重拉。
    // 「上次尝试」把失败也算一次配额 → 离线/限流下不再高频重打。
    assert!(
        !catalog_refresh_due(&cfg_empty(), NOW, 0, NOW - HOUR),
        "1h 前刚尝试过（虽然失败了）→ 本轮跳过"
    );
    assert!(
        catalog_refresh_due(&cfg_empty(), NOW, 0, NOW - 13 * HOUR),
        "尝试也过期 → 重试"
    );
}

#[test]
fn catalog_refresh_takes_the_later_of_the_two_marks() {
    // 取较晚者：任一条在间隔内就该跳过（取较早者会让另一条形同虚设）。
    assert!(!catalog_refresh_due(
        &cfg_empty(),
        NOW,
        NOW - 20 * HOUR,
        NOW - HOUR
    ));
    assert!(!catalog_refresh_due(
        &cfg_empty(),
        NOW,
        NOW - HOUR,
        NOW - 20 * HOUR
    ));
}

#[test]
fn catalog_refresh_shares_the_master_switch_and_interval() {
    // 总开关显式 false → 目录也不刷（否则「我关了自动更新」是假话）。
    let mut off = cfg_empty();
    off["ruleResourceAutoUpdate"] = json!(false);
    assert!(!catalog_refresh_due(&off, NOW, 0, 0));
    // 「仅手动」(0) → 彻底不自动动网，目录同样不刷（与 select_due_resources 同一道门）。
    let mut manual = cfg_empty();
    manual["ruleResourceUpdateIntervalHours"] = json!(0);
    assert!(!catalog_refresh_due(&manual, NOW, 0, 0));
    // 自定义间隔被尊重：24h 下 13h 前拉过的不到期（12h 下则到期，见上一用例）。
    let mut long = cfg_empty();
    long["ruleResourceUpdateIntervalHours"] = json!(24);
    assert!(!catalog_refresh_due(&long, NOW, NOW - 13 * HOUR, 0));
    assert!(catalog_refresh_due(&long, NOW, NOW - 25 * HOUR, 0));
}

/* ── 接线守卫（变异锁）：纯函数全对、但没人调它 = 用户拿不到刷新 ───────────────── */

/// 取具名函数体（从签名起到下一个同缩进的 `\n    }` 为止，够本文件用）。
fn fn_body(sig: &str) -> String {
    let src = crate_code("runtime/rule_resource_scheduler.rs");
    let start = src.find(sig).unwrap_or_else(|| panic!("找不到 {sig}"));
    let rest = &src[start..];
    let end = rest.find("\n    }").unwrap_or(rest.len());
    rest[..end].to_string()
}

/// 🔴 **一轮保鲜只准给核一次配置变更**（真机实证 2026-08-02）。
///
/// 逐条广播时一轮启动补更打出 33 次 `broadcast_config_changed` ⇒ 33 次 `switch_mode`
/// （日志实测 11 秒内 35 条）。核未跑时只是刷屏，**核在跑时是连砸 33 次热切/去抖重启判定**。
///
/// 后台只使用没有进度发布者的下载入口，内置资源只记录已提交结果。每条批次腿只收尾一次。
#[test]
fn one_refresh_round_finalizes_each_resource_lane_exactly_once() {
    let rules = crate_code("commands/rules/resources.rs");
    let builtin = crate::commands::guard_scan::top_level_fn_body(
        &rules,
        "pub(crate) async fn rule_resources_update_builtin_silent(",
    );
    assert!(builtin.contains("&SilentProgress"));
    assert!(builtin.contains("changes.record(saved)"));
    let registered = crate::commands::guard_scan::top_level_fn_body(
        &rules,
        "pub(crate) async fn rule_resources_redownload_silent(",
    );
    assert!(registered.contains("&SilentProgress"));

    let body = fn_body("async fn run_due_updates(");
    assert_eq!(body.matches("changes.publish_scheduled(").count(), 1);
    assert!(!body.contains("broadcast_config_changed("));
    assert_eq!(body.matches("batch.finish_silent(").count(), 1);
    assert!(body.find("batch.finish_silent(").unwrap() < body.find(".run_builtin_geo(").unwrap());
    assert!(
        body.find(".run_builtin_geo(").unwrap() < body.find("changes.publish_scheduled(").unwrap()
    );
}

/// 🟡 **调用点守卫：目录缓存的读盘 + JSON parse 必须发生在拿 `inner` 锁之前。**
///
/// 原实现把 [`cached_catalog_fetched_at`]（同步 `read` + `serde_json` parse）写在
/// `catalog_refresh_due(...)` 的实参位置上 ⇒ 整个读盘都在持锁期间、且在 async fn 里。
/// 缓存文件几百 KB 且落在用户配置目录（可能是网络盘 / 正被备份软件锁住），
/// 那段时间 `run_due_updates` 的防重入判定与退避记账全部排队等它。
///
/// **变异探针**：把 `cached_catalog_fetched_at(res_dir)` 挪回 `catalog_refresh_due` 的实参位
/// （即挪到 `lock_inner(&self.inner)` 之后）⇒ 本条转红。
#[test]
fn catalog_refresh_reads_disk_before_taking_the_lock() {
    use crate::test_support::method_body;
    let src = crate_code("runtime/rule_resource_scheduler.rs");
    let body = method_body(&src, "    async fn refresh_catalog_if_due(");
    let read_at = body
        .find("cached_catalog_fetched_at(res_dir)")
        .expect("锚点消失：守卫已失去判据");
    let lock_at = body
        .find("lock_inner(&self.inner)")
        .expect("锚点消失：守卫已失去判据");
    assert!(
        read_at < lock_at,
        "读盘 + JSON parse 必须在锁外完成（实得 read@{read_at} / lock@{lock_at}）—— \
             锁内只留判定与记 attempt 两步纯内存操作"
    );
    // 锁内不得再出现任何读盘。
    let in_lock = &body[lock_at..];
    assert!(
        !in_lock.contains("cached_catalog_fetched_at("),
        "持锁期间又读了一次盘"
    );
}

#[test]
fn registered_file_damaged_on_disk_counts_as_missing() {
    let dir = crate::test_support::TestDir::new("scheduler-damaged");
    let mut res = fresh("a");
    res["format"] = "binary".into();
    let cfg = cfg_with(json!([res.clone()]));
    let usable = |res: &Value| registered_file_usable(dir.path(), res);
    assert_eq!(select_due_resources(&cfg, NOW, &tracker(), &usable), ["a"]);
    std::fs::write(dir.path().join("a.srs"), b"not a rule set").unwrap();
    assert_eq!(select_due_resources(&cfg, NOW, &tracker(), &usable), ["a"]);
    std::fs::write(
        dir.path().join("a.srs"),
        crate::runtime::geo_seed::bundled_rule_set_bytes("geosite-cn.srs").unwrap(),
    )
    .unwrap();
    assert!(select_due_resources(&cfg, NOW, &tracker(), &usable).is_empty());
    res["format"] = "source".into();
    assert_eq!(
        select_due_resources(&cfg_with(json!([res])), NOW, &tracker(), &usable),
        ["a"]
    );
}
