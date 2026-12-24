use super::*;
// 生产路径不直接用这个常量（终态事件由 `runtime::speedtest::emit_speed_test_done` 单点发），
// 本模块只在门里按名字筛事件流，故只在测试作用域引入。
use crate::events::channel::EVENT_SPEED_TEST_DONE;
use crate::test_support::crate_code;

/// 回退腿与伴测的默认取材：经 `mixed-in`、按生效口径归属。读回由各用例自己给。
fn system_probe(readback: &Readback) -> SystemProbe<'_> {
    SystemProbe {
        inbound: LocalInbound::Mixed,
        selected_tag: None,
        readback,
        attribution: SystemAttribution::LeafMatch,
    }
}

type TestMeasurement<Fut, Out> = futures::future::Map<Fut, fn(Out) -> Probed>;

/// 测试里的测量闭包多数只关心池端口、只给出测量结果：这里把它接成驱动函数要的形状
/// （槽号、池端口、所选成员 → 带源端口的结果）。
fn plain<F, Fut, Out>(f: F) -> impl Fn(usize, u16, ConnectProbe) -> TestMeasurement<Fut, Out>
where
    F: Fn(u16) -> Fut,
    Fut: Future<Output = Out>,
    Out: Into<Probed>,
{
    move |_slot, port, _member| futures::FutureExt::map(f(port), Into::into as fn(Out) -> Probed)
}

/// 同 [`plain`]，给回退腿与伴测那种只测一次的闭包用。
fn plain_once<F, Fut, Out>(f: F) -> impl FnOnce() -> futures::future::Map<Fut, fn(Out) -> Probed>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Out>,
    Out: Into<Probed>,
{
    move || futures::FutureExt::map(f(), Into::into as fn(Out) -> Probed)
}

fn ids(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn speed_action_requirement_keeps_other_platforms_independent() {
    use polaris_helper_proto::Platform;
    assert_eq!(
        NormalMainAction::ManualSpeedTest.requirement(Platform::Ios),
        ActionRequirement::NormalMainRequired
    );
    for platform in [
        Platform::Mac,
        Platform::Win,
        Platform::Linux,
        Platform::Android,
    ] {
        assert_eq!(
            NormalMainAction::ManualSpeedTest.requirement(platform),
            ActionRequirement::IndependentExistingPath
        );
    }
}

#[test]
fn normal_main_speed_holds_real_run_identity_before_permission_and_rereads_after_ready() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "pub(crate) async fn run_runtime_speed_test(",
    );
    // 准入、运行号与「可以停止」的登记都在进入测量主体（含授权等待）之前。
    let measure = body.find("run_manual_speed_test(").unwrap();
    for step in [
        "SpeedTestGuard::acquire(",
        "next_speed_test_run_id(",
        "guard.allow_stop(&run_id)",
    ] {
        assert!(body.find(step).unwrap() < measure, "{step}");
    }
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "async fn run_manual_speed_test(",
    );
    let ready = body.find("proxy.await_normal_main(binding)").unwrap();
    let measurement = &body[ready..];
    assert!(
        measurement.find("state.config().current()").unwrap()
            < measurement.find("let status = proxy.status()").unwrap()
    );
    assert!(body.contains("if ticket.is_some() || cfg!(target_os = \"ios\")"));
    assert!(body.find("run_temp_core_speed_test(").unwrap() > ready);
    assert!(!body.contains("proxy.stop("));
}

#[tokio::test]
async fn prerequisite_speed_failed_binding_has_no_actual_io_or_fake_timeout() {
    let invalid = AtomicBool::new(false);
    let calls = AtomicU64::new(0);
    let result = bound_speed_io(
        |_| async { false },
        &invalid,
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Some(12u32)
        },
    )
    .await;
    assert_eq!(result, None);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(invalid.load(Ordering::SeqCst));
}

#[tokio::test]
async fn prerequisite_speed_binding_change_after_actual_io_discards_result() {
    let invalid = AtomicBool::new(false);
    let checks = AtomicU64::new(0);
    let calls = AtomicU64::new(0);
    let result = bound_speed_io(
        |after_io| {
            checks.fetch_add(1, Ordering::SeqCst);
            std::future::ready(!after_io)
        },
        &invalid,
        || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Some(12u32)
        },
    )
    .await;
    assert_eq!(result, None);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(invalid.load(Ordering::SeqCst));
}

#[test]
fn pool_selector_uses_ticket_transport_when_measuring_a_bound_node() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "async fn run_pool_speed_test(",
    );
    assert!(body.contains("select_legacy_pool_slot(scope, proxy, gen0, slot, &tag, ticket)"));
    let legacy = compact_production_fn("async fn select_legacy_pool_slot(");
    assert!(legacy.contains("Some(ticket)=>proxy.probe_select_slot_bound(ticket,slot,tag).await"));
    assert!(legacy.contains("None=>proxy.probe_select_slot(generation,slot,tag).await"));
    assert!(legacy.contains(".probe_select_slot_on_graph(scope,generation,slot,tag)"));
    assert!(body.contains("|_| pool_ticket_is_current(proxy, ticket, observed_scope),"));
    let current = compact_production_fn("async fn pool_ticket_is_current(");
    assert!(
        current.contains("(Some(ticket),None)=>proxy.validate_ready_main(ticket).await.is_ok()")
    );
    assert!(current.contains("proxy.check_ready_main(ticket).is_ok()&&scope.is_current().await"));
    assert!(body.contains("bound_speed_io("));
    let bound = crate::commands::guard_scan::impl_method_body(
        &crate_code("runtime/proxy.rs"),
        "    pub(crate) async fn probe_select_slot_bound(",
    );
    assert!(bound.contains("prerequisite::select_ticket_probe("));
    assert!(bound.contains("self.current_management_client(port)"));
    assert!(!bound.contains("Self::management_api_at"));
    assert!(!bound.contains("self.management_api()"));
    let transport = crate::commands::guard_scan::impl_method_body(
        &crate_code("runtime/proxy/management_api.rs"),
        "    pub(super) async fn management_api_at(",
    );
    assert!(transport.contains("Endpoint::new(\"127.0.0.1\", port), secret"));
    assert!(!transport.contains("self.status()"));
    assert!(!transport.contains("clash_api_secret()"));
}

#[test]
fn prerequisite_speed_preparation_has_no_counts_and_measurement_context_survives_receipt() {
    let preparation = speed_test_run_payload(json!({"phase":"waitingForReady"}), "7");
    assert_eq!(preparation, json!({"phase":"waitingForReady","runId":"7"}));
    let context = json!({"runId":"7","requestId":"7","mainGeneration":9,"startTime":100});
    for payload in [
        json!({"tested":1,"ok":1,"total":1}),
        json!({"serverId":"node","latency":12}),
        json!({"outcome":"completed","results":{"node":12}}),
    ] {
        let payload = speed_test_measurement_payload(payload, "7", Some(&context));
        assert_eq!(payload["measurementContext"], context);
        assert_eq!(payload["runId"], "7");
    }
}

// ══════════════════════════════════════════════════════════════════════════
// plan_speed_test：本波裁定。每条测都盯住「静默返回 + 前端卡死」这个根因的一个面。
// ══════════════════════════════════════════════════════════════════════════

/// 打断「直连 → NoActiveExit」（改成 Measure/落 skipped）→ 本测转红。
#[test]
fn direct_exit_has_nothing_to_measure() {
    let all = ids(&["a", "b"]);
    assert_eq!(
        plan_speed_test(DIRECT_SERVER_ID, None, &all),
        SpeedTestPlan::NoActiveExit
    );
}

/// 打断「空 active → NoActiveExit」→ 本测转红。空串曾与「有活跃节点」共用一条腿。
#[test]
fn empty_active_has_nothing_to_measure() {
    let all = ids(&["a"]);
    assert_eq!(plan_speed_test("", None, &all), SpeedTestPlan::NoActiveExit);
}

/// 请求集不含活跃节点 → ActiveNotRequested（**零可测**，command 据此返失败信封）。
/// 打断这条（错判成 Measure，或退回 `ok(empty_result())` 的静默腿）→ 本测转红。
/// 这正是原 P1「前端永久卡死」/ P2「单节点点了没反应」的共同根因位。
#[test]
fn active_outside_request_set_is_zero_measurable() {
    let all = ids(&["a", "b", "c"]);
    assert_eq!(
        plan_speed_test("a", Some(&ids(&["b", "c"])), &all),
        SpeedTestPlan::ActiveNotRequested { requested: 2 }
    );
}

/// 请求集含活跃节点 → 测它，其余**全部**如实进 skipped（→ notInPool）。
/// 打断 skipped 计算（漏填 / 填成空 vec）→ 本测转红：那等于回到「组内其余节点无声无息没测」。
#[test]
fn active_inside_request_set_measures_it_and_reports_rest_skipped() {
    let all = ids(&["a", "b", "c"]);
    assert_eq!(
        plan_speed_test("b", Some(&ids(&["a", "b", "c"])), &all),
        SpeedTestPlan::Measure {
            active: "b".to_string(),
            skipped: ids(&["a", "c"]),
        }
    );
}

/// 活跃节点**绝不**出现在 skipped 里（它是本波唯一真测的那个）。
/// 打断过滤条件（`!=` 写成 `==`，或整个 filter 删掉）→ 本测转红。
#[test]
fn active_never_lands_in_skipped() {
    let all = ids(&["a", "b"]);
    let SpeedTestPlan::Measure { skipped, .. } = plan_speed_test("a", None, &all) else {
        panic!("活跃节点在请求集内应走 Measure 腿");
    };
    assert!(!skipped.contains(&"a".to_string()));
    assert_eq!(skipped, ids(&["b"]));
}

/// `serverIds` 缺省 = 全部（Polaris 语义）→ 请求集取 `all`，skipped 取材面也是 `all`。
/// 打断 `requested.unwrap_or(all)`（缺省当成空集）→ 本测转红（会误判成 ActiveNotRequested）。
#[test]
fn none_request_set_means_all_servers() {
    let all = ids(&["a", "b", "c"]);
    assert_eq!(
        plan_speed_test("a", None, &all),
        SpeedTestPlan::Measure {
            active: "a".to_string(),
            skipped: ids(&["b", "c"]),
        }
    );
}

/// 单节点测速点**活跃**节点 → 可测且零缺席（P2 的正向面）。
#[test]
fn single_active_node_request_measures_with_no_skipped() {
    let all = ids(&["a", "b"]);
    assert_eq!(
        plan_speed_test("a", Some(&ids(&["a"])), &all),
        SpeedTestPlan::Measure {
            active: "a".to_string(),
            skipped: vec![],
        }
    );
}

/// 配置无节点且无活跃出口 → NoActiveExit（不 panic、不索引越界）。
#[test]
fn empty_config_is_no_active_exit() {
    assert_eq!(plan_speed_test("", None, &[]), SpeedTestPlan::NoActiveExit);
}

// ── all_server_ids ────────────────────────────────────────────────────────

/// 打断 id 抽取（漏 filter_map / 取错 key）→ 本测转红。
#[test]
fn all_server_ids_extracts_ids_in_order() {
    let cfg = json!({ "servers": [{ "id": "a" }, { "id": "b" }] });
    assert_eq!(all_server_ids(&cfg), ids(&["a", "b"]));
}

/// 缺 servers 字段 / 形态不对 → 空 vec（不 panic）。配置损坏不该把测速打成 panic。
#[test]
fn all_server_ids_tolerates_missing_or_malformed() {
    assert_eq!(all_server_ids(&json!({})), Vec::<String>::new());
    assert_eq!(
        all_server_ids(&json!({ "servers": "nope" })),
        Vec::<String>::new()
    );
    // 无 id 的条目跳过，不占位。
    assert_eq!(
        all_server_ids(&json!({ "servers": [{ "name": "x" }, { "id": "a" }] })),
        ids(&["a"])
    );
}

// ── 单飞闸（去重）────────────────────────────────────────────────────────────

/// 抢占后二次抢占被拒；释放后可再抢——去重的核心不变式。打断（占用不登记 / Drop 不复位）
/// → 本测转红：那等于「并发不拦」或「测一次后永久熄火」。用本地的闸实例，不碰进程级那一个。
#[tokio::test]
async fn speed_test_guard_is_single_flight() {
    let gate = SpeedTestGate::new();
    let g1 = gate.acquire(SpeedTestOrigin::Manual).await;
    assert!(g1.is_some(), "闸空应可抢占");
    assert!(
        gate.acquire(SpeedTestOrigin::Manual).await.is_none(),
        "已被占用应拒绝并发抢占"
    );
    drop(g1);
    let g2 = gate.acquire(SpeedTestOrigin::Manual).await;
    assert!(g2.is_some(), "释放后应可再次抢占");
    drop(g2);
}

#[tokio::test]
async fn production_data_settled_waits_for_new_results_and_the_real_gate_release() {
    use futures::FutureExt;
    let gate = SpeedTestGate::new();
    let ledger = measurement_ledger::MeasurementLedger::new();
    let guard = gate.acquire(SpeedTestOrigin::Manual).await.unwrap();
    let wait = gate.data_settled(&ledger, ledger.version());
    tokio::pin!(wait);
    assert!(wait.as_mut().now_or_never().is_none(), "no results yet");
    ledger.record(
        "settled",
        Ok(1),
        ResultIdentity {
            core_binary_sha256: None,
            run: 1,
            seq: 1,
            origin: SpeedTestOrigin::Manual,
            scope: None,
            path: MeasurePath::Candidate,
            url_digest: "settled-test".into(),
            instance: CoreInstance::Temp,
            config_digest: None,
            node_fingerprint: None,
            network_epoch: None,
            measured_at: 1,
            binding: None,
        },
    );
    assert!(
        wait.as_mut().now_or_never().is_none(),
        "partial results must wait for producer drain"
    );
    drop(guard);
    tokio::time::timeout(Duration::from_secs(1), wait)
        .await
        .unwrap();

    let wait = gate.data_settled(&ledger, ledger.version());
    tokio::pin!(wait);
    assert!(
        wait.as_mut().now_or_never().is_none(),
        "idle alone is not new data"
    );
    ledger.record(
        "settled",
        Ok(2),
        ResultIdentity {
            core_binary_sha256: None,
            run: 2,
            seq: 1,
            origin: SpeedTestOrigin::Manual,
            scope: None,
            path: MeasurePath::Candidate,
            url_digest: "settled-test".into(),
            instance: CoreInstance::Temp,
            config_digest: None,
            node_fingerprint: None,
            network_epoch: None,
            measured_at: 2,
            binding: None,
        },
    );
    tokio::time::timeout(Duration::from_secs(1), wait)
        .await
        .unwrap();
}

// ══════════════════════════════════════════════════════════════════════════
// §15 探测池取材纯逻辑：partition_pool（分区）。
// 真测量走真核=真机门；此处只钉分区的确定性（变异转红面）。
// ══════════════════════════════════════════════════════════════════════════

fn tag_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(id, tag)| ((*id).to_string(), (*tag).to_string()))
        .collect()
}

fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter()
        .map(|(id, tag)| ((*id).to_string(), (*tag).to_string()))
        .collect()
}

// ── partition_pool ────────────────────────────────────────────────────────

/// 无 dirty / TS 预筛（两个注入集皆空）的分区快捷夹具——聚焦 hasTag 那条腿的既有断言。
fn partition_no_ts(requested: &[String], map: &BTreeMap<String, String>) -> PoolPartition {
    partition_pool(requested, map, &BTreeSet::new(), &BTreeSet::new())
}

/// 仅注入 TS 预筛集（dirty 空）——保持既有 TS 腿断言的原语义。
fn partition_ts_only(
    requested: &[String],
    map: &BTreeMap<String, String>,
    ts_pending: &BTreeSet<String>,
) -> PoolPartition {
    partition_pool(requested, map, &BTreeSet::new(), ts_pending)
}

fn id_set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| (*s).to_string()).collect()
}

/// 在池节点带 tag、非池节点进 notInPool，**各自保序**。打断（分反 / 丢 tag）→ 本测转红。
#[test]
fn partition_splits_in_pool_and_not_in_pool_preserving_order() {
    let map = tag_map(&[("a", "HK 01"), ("c", "US 02")]);
    let p = partition_no_ts(&ids(&["a", "b", "c", "d"]), &map);
    assert_eq!(p.testable, pairs(&[("a", "HK 01"), ("c", "US 02")]));
    assert_eq!(p.not_in_pool, ids(&["b", "d"]));
    assert!(p.ts_not_ready.is_empty());
}

/// 请求节点全在池 → notInPool 空。打断（误判在池节点为缺席）→ 本测转红。
#[test]
fn partition_all_in_pool_has_empty_not_in_pool() {
    let map = tag_map(&[("a", "A"), ("b", "B")]);
    let p = partition_no_ts(&ids(&["a", "b"]), &map);
    assert_eq!(p.testable, pairs(&[("a", "A"), ("b", "B")]));
    assert!(p.not_in_pool.is_empty());
}

/// 请求节点全不在池（新增未重启）→ testable 空、全进 notInPool（command 据此返 CODE_NONE_IN_POOL）。
/// 打断（把缺席节点误当可测）→ 本测转红：那等于对没入核的节点伪造 -1。
#[test]
fn partition_none_in_pool_yields_empty_testable() {
    let map = tag_map(&[("x", "X")]);
    let p = partition_no_ts(&ids(&["a", "b"]), &map);
    assert!(p.testable.is_empty());
    assert_eq!(p.not_in_pool, ids(&["a", "b"]));
}

// ── 波前预筛第二腿：tsNotReady（上游 SpeedTestService.ts:692）────────────────
//
// 盯的是**比 -1 更有害的失真数值**：TS 未就绪时运行核已把该出口让位到直连，硬测会量到一个**直连**的
// 漂亮 RTT 并挂到这个连不通的节点名下 —— 用户照着假低延迟选它，比看到 -1 更糟。

/// 在池但 TS 未就绪 → 进 tsNotReady、**不进** testable（不 select / 不 measure / 不 report）。
///
/// **变异锁**：删掉 `ts_pending.contains` 整条腿 → 节点回到 testable、tsNotReady 空 → 两条断言全红；
/// 把该腿改成「仍测但也记进 tsNotReady」→ testable 断言转红（失真数值仍会被量出来）。
#[test]
fn partition_excludes_ts_not_ready_nodes_from_testable() {
    let map = tag_map(&[("a", "A"), ("ts1", "TS1"), ("b", "B")]);
    let p = partition_ts_only(&ids(&["a", "ts1", "b"]), &map, &id_set(&["ts1"]));
    assert_eq!(p.testable, pairs(&[("a", "A"), ("b", "B")]));
    assert_eq!(p.ts_not_ready, ids(&["ts1"]));
    assert!(p.not_in_pool.is_empty());
}

/// **两腿的优先级**：既未入池又 TS 未就绪 → 归 `notInPool`（对齐 上游 `:680` 先于 `:692` 的判定序）。
///
/// 为什么优先级是语义而非风格：用户看到「未纳入」的下一步是重启内核纳入，看到「未登录」的下一步是去
/// 登录 —— 对一个核里根本不存在的出口指引「去登录」是把人引向死路。
/// **变异锁**：把两条腿调序 → 该节点落进 tsNotReady → 转红。
#[test]
fn partition_not_in_pool_wins_over_ts_not_ready() {
    let map = tag_map(&[("a", "A")]); // ts1 不在池
    let p = partition_ts_only(&ids(&["a", "ts1"]), &map, &id_set(&["ts1"]));
    assert_eq!(p.not_in_pool, ids(&["ts1"]));
    assert!(p.ts_not_ready.is_empty(), "未入池优先，不得重复计入 TS 腿");
    assert_eq!(p.testable, pairs(&[("a", "A")]));
}

/// 请求集全是未就绪 TS 节点 → 零可测（command 据此返 CODE_TS_NOT_READY 失败信封防前端卡死）。
#[test]
fn partition_all_ts_not_ready_yields_empty_testable() {
    let map = tag_map(&[("ts1", "T1"), ("ts2", "T2")]);
    let p = partition_ts_only(&ids(&["ts1", "ts2"]), &map, &id_set(&["ts1", "ts2"]));
    assert!(p.testable.is_empty());
    assert_eq!(p.ts_not_ready, ids(&["ts1", "ts2"]));
}

// ── 波前预筛第三腿：dirty（已编辑未生效，上游 SpeedTestService.ts:688 + ProxyManager.ts:3446）──
//
// 盯的同样是**比 -1 更有害的失真数值**：用户改了地址/端口/凭据后没应用，运行核仍跑旧参数。硬测会量到
// **旧参数出口**的真实 RTT，挂在**新参数**的节点名下 —— 用户照着一个「已经不存在的配置」的延迟选节点。

/// 在池但已编辑未生效 → 进 dirty、**不进** testable（不 select / 不 measure / 不 report）。
///
/// **变异锁**：删掉 `dirty_pending.contains` 整条腿 → 节点回到 testable、dirty 空 → 两条断言全红；
/// 把该腿改成「仍测但也记进 dirty」→ testable 断言转红（失真数值仍会被量出来）。
#[test]
fn partition_excludes_dirty_nodes_from_testable() {
    let map = tag_map(&[("a", "A"), ("d1", "D1"), ("b", "B")]);
    let p = partition_pool(
        &ids(&["a", "d1", "b"]),
        &map,
        &id_set(&["d1"]),
        &BTreeSet::new(),
    );
    assert_eq!(p.testable, pairs(&[("a", "A"), ("b", "B")]));
    assert_eq!(p.dirty, ids(&["d1"]));
    assert!(p.not_in_pool.is_empty() && p.ts_not_ready.is_empty());
}

/// **腿序 ①>③**：既未入池又 dirty → 归 `notInPool`（对齐 上游 `:680` 先于 `:688`）。
/// **变异锁**：把 dirty 腿提到 hasTag 之前 → 该节点落进 dirty → 转红。
#[test]
fn partition_not_in_pool_wins_over_dirty() {
    let map = tag_map(&[("a", "A")]); // d1 不在池
    let p = partition_pool(&ids(&["a", "d1"]), &map, &id_set(&["d1"]), &BTreeSet::new());
    assert_eq!(p.not_in_pool, ids(&["d1"]));
    assert!(p.dirty.is_empty(), "未入池优先，不得重复计入 dirty 腿");
}

/// **腿序 ③>②**：既 dirty 又 TS 未就绪 → 归 `dirty`（对齐 上游 `:688` 先于 `:692`）。
///
/// 语义而非风格：应用更改会重起核，那份 TS 配置本身就换了 —— 此刻指引「去登录旧配置」是白做工。
/// **变异锁**：把 dirty 腿与 TS 腿调序 → 该节点落进 tsNotReady → 转红。
#[test]
fn partition_dirty_wins_over_ts_not_ready() {
    let map = tag_map(&[("ts1", "T1")]);
    let p = partition_pool(&ids(&["ts1"]), &map, &id_set(&["ts1"]), &id_set(&["ts1"]));
    assert_eq!(p.dirty, ids(&["ts1"]));
    assert!(p.ts_not_ready.is_empty(), "dirty 优先，不得重复计入 TS 腿");
    assert!(p.testable.is_empty());
}

/// 请求集全 dirty → 零可测（command 据此返 CODE_ALL_DIRTY 失败信封防前端卡死）。
#[test]
fn partition_all_dirty_yields_empty_testable() {
    let map = tag_map(&[("d1", "D1"), ("d2", "D2")]);
    let p = partition_pool(
        &ids(&["d1", "d2"]),
        &map,
        &id_set(&["d1", "d2"]),
        &BTreeSet::new(),
    );
    assert!(p.testable.is_empty());
    assert_eq!(p.dirty, ids(&["d1", "d2"]));
}

/// 贯通：dirty 节点不得排队（进了就会 select_outbound 热切 + 量出旧参数出口的值）。
/// **变异锁**：把 dirty 腿的 `continue` 改成落 testable → `scheduled` 多出 `d1` → 转红。
#[test]
fn partition_keeps_dirty_nodes_out_of_the_queue() {
    let map = tag_map(&[("a", "A"), ("d1", "D1"), ("c", "C")]);
    let p = partition_pool(
        &ids(&["a", "d1", "c"]),
        &map,
        &id_set(&["d1"]),
        &BTreeSet::new(),
    );
    let scheduled: Vec<String> = p.testable.iter().map(|(id, _)| id.clone()).collect();
    assert_eq!(
        scheduled,
        ids(&["a", "c"]),
        "已编辑未生效的节点不得排队：热切它量到的是旧参数出口的 RTT"
    );
}

// ── partition_dirty：dirty 判据本体（上游 MainCoreProbe.isDirty，ProxyManager.ts:3446-3450）──

fn fp_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(id, fp)| ((*id).to_string(), (*fp).to_string()))
        .collect()
}

/// 指纹变了 → dirty；没变 → 不 dirty。这是判据的正反两面，误判任一侧都致命
/// （左侧漏 = 继续量旧参数出口的失真值；右侧误报 = 正常节点永远测不了）。
/// **变异锁**：把 `cur != snap` 写成 `==` → 两条断言互换、全红。
#[test]
fn dirty_when_fingerprint_differs_from_running_snapshot() {
    let snap = fp_map(&[("a", "fp-old"), ("b", "fp-b")]);
    let cur = fp_map(&[("a", "fp-new"), ("b", "fp-b")]);
    assert_eq!(
        partition_dirty(&ids(&["a", "b"]), &snap, &cur),
        id_set(&["a"]),
        "只有指纹真变了的那个算 dirty"
    );
}

/// Unknown connection identity cannot authorize measuring an old pool exit.
#[test]
fn missing_connection_identity_fails_closed_but_pool_membership_keeps_priority() {
    let snap = fp_map(&[("a", "fp-a")]);
    let cur = fp_map(&[("a", "fp-a"), ("newbie", "fp-n")]);
    let dirty = partition_dirty(&ids(&["newbie"]), &snap, &cur);
    assert_eq!(dirty, id_set(&["newbie"]));
    let partition = partition_pool(
        &ids(&["newbie"]),
        &BTreeMap::new(),
        &dirty,
        &BTreeSet::new(),
    );
    assert_eq!(partition.not_in_pool, ids(&["newbie"]));
    assert!(partition.dirty.is_empty());
    assert_eq!(
        partition_dirty(&ids(&["a"]), &snap, &BTreeMap::new()),
        id_set(&["a"])
    );
}

/// 只筛**请求集内**的节点：配置里别的节点脏了不影响本波。
/// **变异锁**：把取材面从 `requested` 换成 `snapshot_fingerprints.keys()` → 转红。
#[test]
fn dirty_only_covers_requested_nodes() {
    let snap = fp_map(&[("a", "old"), ("z", "old")]);
    let cur = fp_map(&[("a", "new"), ("z", "new")]);
    assert_eq!(partition_dirty(&ids(&["a"]), &snap, &cur), id_set(&["a"]));
}

// ── current_server_fingerprints：dirty 判据的「新」一侧取材 ──────────────────────

/// 指纹公式必须与 `SwitchSnapshot` 侧**同源**（`server_fingerprint`），否则两侧永远不等 =「全员恒 dirty」
/// （一个节点都测不成）或永远相等 =「腿形同虚设」。此处直接以同一函数复算断言，钉住同源性。
///
/// **变异锁**：把 `current_server_fingerprints` 改成自拼一个公式（哪怕只少一个维度）→ 转红。
#[test]
fn current_fingerprints_use_the_same_formula_as_the_snapshot_side() {
    let cfg = json!({ "servers": [
        { "id": "a", "name": "A", "protocol": "vless", "address": "a.example", "port": 443,
          "uuid": "u-1", "network": "ws" },
    ]});
    let got = current_server_fingerprints(&cfg);
    let parsed: ServerConfig =
        serde_json::from_value(cfg["servers"][0].clone()).expect("夹具须能解析成 ServerConfig");
    assert_eq!(got.get("a"), Some(&server_fingerprint(&parsed)));
}

/// 改一个参与指纹的维度（端口）→ 指纹必变（否则 dirty 腿对该维度失明）。
#[test]
fn current_fingerprints_change_when_a_node_is_edited() {
    let before = json!({ "servers": [
        { "id": "a", "name": "A", "protocol": "vless", "address": "a.example", "port": 443, "uuid": "u-1" },
    ]});
    let after = json!({ "servers": [
        { "id": "a", "name": "A", "protocol": "vless", "address": "a.example", "port": 8443, "uuid": "u-1" },
    ]});
    assert_ne!(
        current_server_fingerprints(&before).get("a"),
        current_server_fingerprints(&after).get("a"),
        "改端口后指纹不变 ⇒ dirty 腿对「改端口」这类最常见的编辑完全失明"
    );
}

/// 缺 servers / 形态不对 / 单条解析失败 → 跳过该条，不 panic、不误筛其余。
/// **变异锁**：把 `filter_map` 的解析失败腿改成 `unwrap`/`expect` → 第三条断言 panic 转红。
#[test]
fn current_fingerprints_tolerate_missing_or_malformed() {
    assert!(current_server_fingerprints(&json!({})).is_empty());
    assert!(current_server_fingerprints(&json!({ "servers": "nope" })).is_empty());
    let mixed = json!({ "servers": [
        { "id": "broken", "protocol": 12345 },
        { "id": "a", "name": "A", "protocol": "vless", "address": "a.example", "port": 443, "uuid": "u-1" },
    ]});
    let got = current_server_fingerprints(&mixed);
    assert!(got.contains_key("a"), "坏条目不得把好条目一并拖掉");
}

// ── ts_node_ready：TS 登录就绪判据（上游 MainCoreProbe.tsNodeReady）────────────

fn ts_event(backend_state: &str, expired: bool) -> TailscaleStatusEvent {
    TailscaleStatusEvent {
        server_id: "ts1".to_string(),
        backend_state: backend_state.to_string(),
        logged_in: !expired,
        auth_url: None,
        tailscale_ips: vec![],
        expired,
        peers: vec![],
        details: Default::default(),
        // Taildrop 四位在本用例无关，取「无能力、无文件」的中性值；不给 Default 是刻意的：
        // 日后再加字段时，这些构造点必须重新被人看一眼，而不是被 `..Default::default()` 静默补齐。
        can_share_files: false,
        waiting_file_count: 0,
        receiving_file_count: 0,
        unread_file_count: 0,
    }
}

/// Running + 未过期 → 就绪（正常 TS 节点全程走这条；误判即所有 TS 节点永远测不了）。
#[test]
fn ts_ready_when_running_and_not_expired() {
    assert!(ts_node_ready(Some(&ts_event("Running", false))));
}

/// 非 Running（NeedsLogin / Starting / NoState）→ 不就绪。
/// **变异锁**：把判据放宽成「有帧即就绪」→ 三条全红。`Starting` 尤其关键：隧道还没通，
/// 核此刻仍让位直连，放行它测出来的就是直连 RTT。
#[test]
fn ts_not_ready_when_backend_state_is_not_running() {
    assert!(!ts_node_ready(Some(&ts_event("NeedsLogin", false))));
    assert!(!ts_node_ready(Some(&ts_event("Starting", false))));
    assert!(!ts_node_ready(Some(&ts_event("NoState", false))));
}

/// key 已过期 → 不就绪，**即便 backendState 仍是 Running**（过期后走死出口黑洞）。
/// **变异锁**：删掉 `!e.expired` → 转红。
#[test]
fn ts_not_ready_when_key_expired_even_if_running() {
    assert!(!ts_node_ready(Some(&ts_event("Running", true))));
}

/// **无末帧 → 不就绪**（核未起 / 首帧未到 / 停核已清）。这条同时是 Polaris 免掉 上游 `tailscaleStatusGen`
/// （M-4 跨代陈旧帧）那条腿的**依据**：`stop_inner`/崩溃腿均 `clear_ts_status`，restart 复用 `stop_inner`
/// ⇒ 重启后无帧 → 本函数返 false，与 M-4「跨代帧视为未就绪」的结论逐字相同。
/// **变异锁**：把 `None` 当就绪（`is_none_or` / `unwrap_or(true)`）→ 转红。
#[test]
fn ts_not_ready_when_no_status_frame() {
    assert!(!ts_node_ready(None));
}

// ── tailscale_server_ids / partition_ts_not_ready：预筛取材面 ──────────────────

/// 只挑协议 tailscale 的节点，大小写不敏感；非 TS 节点绝不入集。
/// **变异锁**：去掉 protocol 过滤 → 全部节点入集 → 断言转红（那会把整批非 TS 节点也拿去问 TS 就绪，
/// 而它们必然没有 TS 状态帧 ⇒ 一律判「未就绪」⇒ **整批节点全被筛光、一个都测不成**）。
#[test]
fn tailscale_server_ids_picks_only_tailscale_protocol() {
    let cfg = json!({ "servers": [
        { "id": "a", "protocol": "vless" },
        { "id": "ts1", "protocol": "tailscale" },
        { "id": "ts2", "protocol": "Tailscale" },
        { "id": "b" },
    ]});
    assert_eq!(tailscale_server_ids(&cfg), id_set(&["ts1", "ts2"]));
}

/// 缺 servers / 形态不对 → 空集（配置损坏不该把测速打成 panic，也不该误筛）。
#[test]
fn tailscale_server_ids_tolerates_missing_or_malformed() {
    assert!(tailscale_server_ids(&json!({})).is_empty());
    assert!(tailscale_server_ids(&json!({ "servers": "nope" })).is_empty());
}

/// 只对 TS 协议节点询问就绪；未就绪的才入集。
/// **变异锁**：删掉 `tailscale_ids.contains` 过滤 → 非 TS 的 `a`（ready 闭包对它返 false）也入集 → 转红。
#[test]
fn ts_pending_only_covers_unready_tailscale_nodes() {
    let requested = ids(&["a", "ts1", "ts2"]);
    let ts_ids = id_set(&["ts1", "ts2"]);
    let pending = partition_ts_not_ready(&requested, &ts_ids, &|id| id == "ts2");
    assert_eq!(pending, id_set(&["ts1"]), "ts2 已就绪、a 非 TS 节点");
}

/// 全部 TS 节点就绪 → 空集（预筛不得误伤正常路径）。
#[test]
fn ts_pending_empty_when_all_ready() {
    let pending = partition_ts_not_ready(&ids(&["ts1"]), &id_set(&["ts1"]), &|_| true);
    assert!(pending.is_empty());
}

/// 造 n 个「无帧」成因 —— 既有那批用例只关心**计数**如实报，成因用哪一种不影响判据。
/// 成因本身的分流由下面 `ts_not_ready_reason_*` 那组用例守。
fn ts_reasons(n: usize) -> Vec<TsNotReady> {
    vec![TsNotReady::NoFrame; n]
}

fn ts_ev(backend_state: &str, expired: bool) -> TailscaleStatusEvent {
    TailscaleStatusEvent {
        server_id: "ts1".to_string(),
        backend_state: backend_state.to_string(),
        logged_in: !expired,
        auth_url: None,
        tailscale_ips: vec![],
        expired,
        peers: vec![],
        details: Default::default(),
        // Taildrop 四位在本用例无关，取「无能力、无文件」的中性值；不给 Default 是刻意的：
        // 日后再加字段时，这些构造点必须重新被人看一眼，而不是被 `..Default::default()` 静默补齐。
        can_share_files: false,
        waiting_file_count: 0,
        receiving_file_count: 0,
        unread_file_count: 0,
    }
}

// ── 成因分流：把「未登录」和「已登录但隧道没通」分开 ──────────────────────────────

/// 🔴 **本轮缺陷的回归锁**：`Starting` 是「**已登录**、隧道还没通」，绝不能报成「未登录」。
///
/// 真机实证（2026-07-31）：管理后台 `Connected`、应用角标「已登录」，点测速却说「未登录」——
/// 因为角标是折叠值（`Running || Starting`），而本门要求严格 `Running`。用户照那句话反复登录，
/// 登多少次都没用。
///
/// **变异锁**：把 `TunnelNotUp` 支合并回 `NeedsLogin` → 本测转红。
#[test]
fn starting_is_logged_in_but_tunnel_not_up() {
    let r = ts_not_ready_reason(Some(&ts_ev("Starting", false)));
    assert_eq!(r, Some(TsNotReady::TunnelNotUp("Starting".to_string())));
    let phrase = r.unwrap().user_phrase();
    assert!(phrase.contains("已登录"), "必须说清它是登着的：{phrase}");
    assert!(
        phrase.contains("无需重新登录"),
        "必须止住「再登一次」的白做工：{phrase}"
    );
    assert!(!phrase.contains("尚未登录（"), "绝不能说成未登录：{phrase}");
}

/// 只有 `NeedsLogin` 才是真的「未登录」。
#[test]
fn needs_login_is_the_only_real_not_logged_in() {
    assert_eq!(
        ts_not_ready_reason(Some(&ts_ev("NeedsLogin", false))),
        Some(TsNotReady::NeedsLogin)
    );
}

/// key 过期优先于 backendState —— 过期时 backendState 完全可能仍报 `Running`，
/// 那时说「隧道未就绪」会把用户指到错误方向。
/// **变异锁**：把 `expired` 判据挪到 `Running` 之后 → 本测转红。
#[test]
fn expired_wins_over_running() {
    assert_eq!(
        ts_not_ready_reason(Some(&ts_ev("Running", true))),
        Some(TsNotReady::Expired)
    );
}

/// 无帧 ≠ 未登录（核未起 / 首帧未到 / 停核已清）。
#[test]
fn no_frame_is_not_reported_as_not_logged_in() {
    let r = ts_not_ready_reason(None);
    assert_eq!(r, Some(TsNotReady::NoFrame));
    assert!(!r.unwrap().user_phrase().contains("尚未登录（"));
}

/// Running + 未过期 → 就绪（正常路径不得被新分流误伤）。
#[test]
fn running_and_not_expired_is_ready() {
    assert_eq!(ts_not_ready_reason(Some(&ts_ev("Running", false))), None);
    assert!(ts_node_ready(Some(&ts_ev("Running", false))));
}

/// 混合成因**逐类报数**，不折叠成一个总数 —— 折叠回去就是本次缺陷本身。
/// **变异锁**：把 `ts_not_ready_phrase` 改成只报总数 → 本测转红。
#[test]
fn mixed_reasons_are_reported_per_class() {
    let phrase = ts_not_ready_phrase(&[
        TsNotReady::NeedsLogin,
        TsNotReady::TunnelNotUp("Starting".to_string()),
        TsNotReady::TunnelNotUp("Starting".to_string()),
    ]);
    assert!(phrase.contains("1 个尚未登录"), "{phrase}");
    assert!(phrase.contains("2 个已登录但隧道尚未就绪"), "{phrase}");
}

// ── zero_testable_envelope：零可测的 code 分流 ─────────────────────────────────

/// 纯 TS 未就绪 → CODE_TS_NOT_READY（指引「去登录」而非「去重启内核」）。
/// **变异锁**：把这条腿删掉退回单一 CODE_NONE_IN_POOL → 转红。
#[test]
fn zero_testable_pure_ts_uses_ts_code() {
    let (msg, code) = zero_testable_envelope(0, 0, &ts_reasons(2));
    assert_eq!(code, CODE_TS_NOT_READY);
    assert!(msg.contains('2'));
}

/// 纯未入池 → CODE_NONE_IN_POOL（既有语义不得被新腿改写）。
#[test]
fn zero_testable_pure_not_in_pool_keeps_legacy_code() {
    let (msg, code) = zero_testable_envelope(3, 0, &ts_reasons(0));
    assert_eq!(code, CODE_NONE_IN_POOL);
    assert!(msg.contains('3'));
    assert!(!msg.contains("Tailscale"), "无 TS 缺席时不得凭空提 TS");
    assert!(
        !msg.contains("已编辑"),
        "无 dirty 缺席时不得凭空提「已编辑未生效」"
    );
}

/// 两类并存 → 主码取「未入池」，但文案**两个数都报**。
/// **变异锁**：只报一半（丢掉 TS 计数）→ 转红：用户会以为「重启内核」能把 TS 那几个也带回来。
#[test]
fn zero_testable_mixed_reports_both_counts() {
    let (msg, code) = zero_testable_envelope(2, 0, &ts_reasons(5));
    assert_eq!(code, CODE_NONE_IN_POOL);
    assert!(msg.contains('2') && msg.contains('5'), "两类计数都要如实报");
}

/// **纯 dirty → CODE_ALL_DIRTY**（指引「应用更改」而非「重启内核纳入」/「去登录」）。
///
/// **变异锁**：删掉这条腿（让 dirty 落进 `CODE_NONE_IN_POOL` 的兜底）→ 转红：那会告诉用户
/// 「这些节点没纳入测速池」，而它们**明明在池里**，只是核跑的是旧参数 —— 用户会去重启内核（碰巧
/// 也管用）或去查订阅（白费），而不是点那个近在眼前的「立即应用」。
#[test]
fn zero_testable_pure_dirty_uses_dirty_code() {
    let (msg, code) = zero_testable_envelope(0, 4, &ts_reasons(0));
    assert_eq!(code, CODE_ALL_DIRTY);
    assert!(msg.contains('4'));
    assert!(msg.contains("应用更改"), "文案必须指向那个真正能修复的动作");
    assert!(!msg.contains("Tailscale"), "无 TS 缺席时不得凭空提 TS");
}

/// **三类并存 → 主码「未入池」，文案报满三个数**。
/// **变异锁**：任一类的计数被吞（只拼两段）→ 转红：漏报的那类用户永远不知道该去修。
#[test]
fn zero_testable_all_three_classes_report_every_count() {
    let (msg, code) = zero_testable_envelope(2, 3, &ts_reasons(5));
    assert_eq!(code, CODE_NONE_IN_POOL);
    assert!(
        msg.contains('2') && msg.contains('3') && msg.contains('5'),
        "三类计数都要如实报，得到：{msg}"
    );
}

/// **dirty + TS 并存（无未入池）→ 主码取 dirty**，文案两个数都报。
///
/// 优先级依据（非风格）：「应用更改」是一次批量动作，且它会重起核 —— 那批 TS 节点的配置本身也会换，
/// 此刻先把用户支去逐个登录旧配置是白做工。
/// **变异锁**：把两条腿的顺序对调 → 主码变 TS → 转红。
#[test]
fn zero_testable_dirty_outranks_ts_not_ready() {
    let (msg, code) = zero_testable_envelope(0, 1, &ts_reasons(7));
    assert_eq!(code, CODE_ALL_DIRTY);
    assert!(msg.contains('1') && msg.contains('7'), "两类计数都要如实报");
}

/// 退化态（请求集为空）→ 仍返失败信封（绝不 ok(空)：零进度事件会把前端测速按钮永久卡灰）。
#[test]
fn zero_testable_empty_request_still_fails_closed() {
    let (_, code) = zero_testable_envelope(0, 0, &ts_reasons(0));
    assert_eq!(code, CODE_NONE_IN_POOL);
}

/// 非池节点不排队（只有在池节点被排进槽）。
/// 打断（把 notInPool 也排进去热切）→ 本测转红：那会对没入核的节点 select_outbound 抛错/串味。
#[test]
fn partition_keeps_not_in_pool_nodes_out_of_the_queue() {
    let map = tag_map(&[("a", "A"), ("c", "C")]);
    let p = partition_no_ts(&ids(&["a", "b", "c"]), &map);
    assert_eq!(p.not_in_pool, ids(&["b"]));
    let scheduled: Vec<String> = p.testable.iter().map(|(id, _)| id.clone()).collect();
    assert_eq!(scheduled, ids(&["a", "c"]), "只有在池节点排队，b 被排除");
}

/// 贯通：起测前预筛的**两条腿**都不得把缺席节点排进队（排进去就会 select_outbound 热切 → 量出数值）。
/// **变异锁**：把 tsNotReady 腿的 `continue` 改成落 testable → `scheduled` 多出 `ts1` → 转红。
#[test]
fn partition_keeps_ts_not_ready_nodes_out_of_the_queue() {
    let map = tag_map(&[("a", "A"), ("ts1", "T1"), ("c", "C")]);
    let p = partition_ts_only(&ids(&["a", "ts1", "c"]), &map, &id_set(&["ts1"]));
    let scheduled: Vec<String> = p.testable.iter().map(|(id, _)| id.clone()).collect();
    assert_eq!(
        scheduled,
        ids(&["a", "c"]),
        "TS 未就绪节点不得排队：热切它会量到核让位后的直连 RTT"
    );
}

// ══════════════════════════════════════════════════════════════════════════
// 出口伴测门控 plan_warm_rtt_probe（FX-warmttfb）：仅「探测成功 + 核在跑 + 有效混合口 +
// 有非直连活跃出口」四者全真才 fire。每条测钉一个逃逸面（对应门变异转红）。真数值走真机门。
// ══════════════════════════════════════════════════════════════════════════

/// 四条件全真 → fire，返活跃 id（写 EVENT_SPEED_TEST_RESULT.serverId 的键）。
/// 打断任一门（返 None）→ 本测转红：那等于探测成功后徽标永不自动刷新（回到修复前缺陷）。
#[test]
fn warm_rtt_fires_when_all_gates_pass() {
    assert_eq!(
        plan_warm_rtt_probe(true, true, 7890, "hk1"),
        Some("hk1".to_string())
    );
}

/// 探测未探到出口 IP（proxy_probed=false）→ 不 fire。打断此门（无视 proxy_probed）→ 转红：
/// 那等于探测失败 / 直判无效也伴测 → 冷隧道虚高、误刷徽标。
#[test]
fn warm_rtt_skips_when_probe_failed() {
    assert_eq!(plan_warm_rtt_probe(false, true, 7890, "hk1"), None);
}

/// 核未运行 → 不 fire（无出站可测）。打断 running 门 → 转红。
#[test]
fn warm_rtt_skips_when_not_running() {
    assert_eq!(plan_warm_rtt_probe(true, false, 7890, "hk1"), None);
}

/// 混合端口无效（=0）→ 不 fire（伴测无口出网）。打断 mixed_port 门 → 转红。
#[test]
fn warm_rtt_skips_when_mixed_port_zero() {
    assert_eq!(plan_warm_rtt_probe(true, true, 0, "hk1"), None);
}

/// 活跃出口为直连哨兵 → 不 fire（直连无真实出站）。打断 direct 门 → 转红：那等于给直连伪造节点延迟。
#[test]
fn warm_rtt_skips_when_active_is_direct() {
    assert_eq!(
        plan_warm_rtt_probe(true, true, 7890, DIRECT_SERVER_ID),
        None
    );
}

/// 无活跃出口（空串）→ 不 fire。打断 empty 门 → 转红：那会拿空 id 广播、UI 收到无主延迟。
#[test]
fn warm_rtt_skips_when_active_empty() {
    assert_eq!(plan_warm_rtt_probe(true, true, 7890, ""), None);
}

// ══════════════════════════════════════════════════════════════════════════
// §15.11 让位（超代）中断：`is_superseded` 判据 + `drive_pool_slots` 三检查点。
//
// 盯的是**诚实性根基**：核跃迁/崩溃期间「没测成」绝不能写成 `-1`（那是「真实超时」的意思）。
// 未测节点必须**缺席**结果集，且本次 outcome 必须是 `interrupted`（前端据此保留旧值）。
// ══════════════════════════════════════════════════════════════════════════

/// 世代未变 + 核在跑 → 未超代（正常测速全程走这条，误判即全程丢结果）。
#[test]
fn not_superseded_when_generation_stable_and_running() {
    assert!(!is_superseded(7, 7, true));
}

/// 世代跃迁（start/stop/restart/regen）→ 超代。删掉这条腿 → 换节点/重启核后旧轮结果照写回。
#[test]
fn superseded_on_generation_change() {
    assert!(is_superseded(8, 7, true));
}

/// **核自发崩溃**：崩溃分支不 bump 世代（世代腿漏判），靠 `running=false` 兜住。
/// 删掉 `!running` 腿 → 崩溃窗口的在飞失败被记成「真实超时 -1」＝伪造数值。
#[test]
fn superseded_on_crash_even_when_generation_unchanged() {
    assert!(is_superseded(7, 7, false));
}

/// 测试夹具：按「第几次调用」脚本化超代信号（0=从不超代）。
fn superseded_at(trip: usize) -> impl Fn() -> bool {
    let calls = std::sync::atomic::AtomicUsize::new(0);
    move || {
        let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
        trip != 0 && n >= trip
    }
}

/// 三个节点，配两个槽用：a、b 先占槽 0、1，c 等先空出来的那个。
fn three_nodes() -> Vec<(String, String)> {
    pairs(&[("a", "tag-a"), ("b", "tag-b"), ("c", "tag-c")])
}

/// 全程未超代 → 全部节点有结果 + `completed`。这是「三道检查不得误伤正常路径」的基准。
#[tokio::test]
async fn drive_slots_completes_when_never_superseded() {
    let (results, outcome) = drive_pool_slots(
        &three_nodes(),
        2,
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| None,
        |_, _| async { true },
        plain(|_| async { Ok(120_u32) }),
        &mut |_: &str, _: Value| {},
        &[10000, 10001],
        &Readback::off(),
    )
    .await;

    assert_eq!(outcome, "completed");
    assert_eq!(results.len(), 3);
    assert_eq!(
        crate::commands::speedtest::round_results_json(&results)["a"],
        json!(120)
    );
    assert_eq!(
        crate::commands::speedtest::round_results_json(&results)["c"],
        json!(120)
    );
}

/// 未超代时的**真实**热切失败仍记 -1（不可测是真的）→ 检查点不得把它吞成缺席。
#[tokio::test]
async fn drive_slots_records_genuine_select_failure_as_minus_one() {
    let (results, outcome) = drive_pool_slots(
        &three_nodes(),
        2,
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| None,
        |slot, _| async move { slot != 0 }, // 槽 0 热切失败
        plain(|_| async { Ok(120_u32) }),
        &mut |_: &str, _: Value| {},
        &[10000, 10001],
        &Readback::off(),
    )
    .await;

    assert_eq!(outcome, "completed");
    assert_eq!(
        crate::commands::speedtest::round_results_json(&results)["a"],
        json!(-1)
    ); // 真实不可测
    assert_eq!(
        crate::commands::speedtest::round_results_json(&results)["b"],
        json!(120)
    );
}

/// 让位①（取新节点前）：第 1 次调用即超代 → 一个节点都不测，`interrupted`。
#[tokio::test]
async fn drive_slots_interrupts_before_taking_a_node() {
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let (results, outcome) = drive_pool_slots(
        &three_nodes(),
        2,
        &superseded_at(1),
        &SpeedTestCancel::default(),
        &|| None,
        |_, _| {
            calls.fetch_add(1, Ordering::SeqCst);
            async { true }
        },
        plain(|_| async { Ok(120_u32) }),
        &mut |_: &str, _: Value| {},
        &[10000, 10001],
        &Readback::off(),
    )
    .await;

    assert_eq!(outcome, "interrupted");
    assert!(results.is_empty(), "超代下未测节点必须缺席，绝不写假 -1");
    assert_eq!(calls.into_inner(), 0, "没取节点就不会操作任何槽");
}

#[tokio::test]
async fn only_attempted_legacy_selects_need_a_release() {
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let probe = || ConnectProbe::pool_background("member");
    for (entry, current, acknowledged, measured, release) in [
        (
            SlotPreparation::Ticket(probe().with_ticket("fixture".into()).unwrap()),
            true,
            false,
            true,
            false,
        ),
        (SlotPreparation::Unavailable, true, true, false, false),
        (SlotPreparation::Legacy(probe()), false, true, false, false),
        (SlotPreparation::Legacy(probe()), true, false, false, true),
        (SlotPreparation::Legacy(probe()), true, true, true, true),
    ] {
        let before = calls.load(Ordering::Relaxed);
        let (probe, legacy_attempted) = entry
            .activate(|| current, async {
                calls.fetch_add(1, Ordering::Relaxed);
                acknowledged
            })
            .await;
        assert_eq!((probe.is_some(), legacy_attempted), (measured, release));
        assert_eq!(calls.load(Ordering::Relaxed) - before, usize::from(release));
    }
}

/// 让位②（热切后）：第 3 次调用超代（a、b 各查过一次让位①，这次是 a 热切完那一刻）→ 热切作废。
/// **关键**：此时热切结果可能全是 false（stale tag），没有这道检查它们会被记成 `-1`。
#[tokio::test]
async fn drive_slots_interrupts_after_select_without_faking_minus_one() {
    let released = Mutex::new(Vec::new());
    let (results, outcome) = drive_pool_slots(
        &three_nodes(),
        2,
        &superseded_at(3),
        &SpeedTestCancel::default(),
        &|| None,
        |slot, tag| {
            if tag == DIRECT_TAG {
                released.lock().unwrap().push(slot);
            }
            async { false } // 超代导致的热切失败，仍请求归还已尝试的槽
        },
        plain(|_| async { Ok(120_u32) }),
        &mut |_: &str, _: Value| {},
        &[10000, 10001],
        &Readback::off(),
    )
    .await;

    assert_eq!(outcome, "interrupted");
    assert!(
        results.is_empty(),
        "超代所致的热切失败不是「真实不可测」，不得记 -1"
    );
    assert_eq!(released.into_inner().unwrap(), vec![0, 1]);
}

/// 让位③（每节点测完）：第 5 次调用超代（让位①②各查过 a、b，这次是**第一个节点**量完那一刻）→ 丢弃在飞值。
/// 那些值量的是**新核/已死核**的出站，记账即污染。
#[tokio::test]
async fn drive_slots_discards_in_flight_measurements_after_transition() {
    let (results, outcome) = drive_pool_slots(
        &three_nodes(),
        2,
        &superseded_at(5),
        &SpeedTestCancel::default(),
        &|| None,
        |_, _| async { true },
        plain(|_| async { Ok(999_u32) }), // 跨代量出来的值
        &mut |_: &str, _: Value| {},
        &[10000, 10001],
        &Readback::off(),
    )
    .await;

    assert_eq!(outcome, "interrupted");
    assert!(results.is_empty(), "跨代在飞值必须丢弃，不得写入结果集");
}

#[tokio::test]
async fn drive_slots_reports_superseded_when_core_changes_during_final_release() {
    let released = AtomicU64::new(0);
    let mut collected = Vec::new();
    let (results, outcome) = drive_pool_slots(
        &three_nodes()[..2],
        2,
        &|| released.load(Ordering::SeqCst) == 2,
        &SpeedTestCancel::default(),
        &|| None,
        |_, tag| {
            if tag == DIRECT_TAG {
                released.fetch_add(1, Ordering::SeqCst);
            }
            async { true }
        },
        plain(|_| async { Ok(120_u32) }),
        &mut |ev: &str, payload: Value| collected.push((ev.to_string(), payload)),
        &[10000, 10001],
        &Readback::off(),
    )
    .await;

    assert_eq!(outcome, "interrupted");
    assert_eq!(results.len(), 2, "归还前已经完成的测量仍有效");
    assert_eq!(sole_done_payload(&collected)["reason"], json!("superseded"));
}

/// a、b 出值之后超代 → 已测部分**保留**，c（已补进空槽、在飞）缺席，outcome=interrupted。
/// 这条锁「部分结果照常返回」——中断不等于丢弃已经拿到的真值。
#[tokio::test]
async fn drive_slots_keeps_measured_prefix_on_later_interruption() {
    let results_out = AtomicU64::new(0);
    let (results, outcome) = drive_pool_slots(
        &three_nodes(),
        2,
        &|| results_out.load(Ordering::SeqCst) == 2,
        &SpeedTestCancel::default(),
        &|| None,
        |_, _| async { true },
        plain(|_| async { Ok(120_u32) }),
        &mut |ev: &str, _: Value| {
            if ev == EVENT_SPEED_TEST_RESULT {
                results_out.fetch_add(1, Ordering::SeqCst);
            }
        },
        &[10000, 10001],
        &Readback::off(),
    )
    .await;

    assert_eq!(outcome, "interrupted");
    assert_eq!(results.len(), 2, "超代前出值的两个节点应保留");
    assert!(results.contains_key("a") && results.contains_key("b"));
    assert!(!results.contains_key("c"), "c 在飞时超代 → 缺席");
}

// ══════════════════════════════════════════════════════════════════════════
// 终态事件（`EVENT_SPEED_TEST_DONE`）：中断后可续测的全部后端依据。
//
// 为什么这几条必须在**驱动层**而不是 command 层：command 要 `AppHandle`，本机无从构造；
// 而驱动层的 `emit` 是注入的 ⇒ 载荷可逐字断言（真行为，不是源码扫描）。
// ══════════════════════════════════════════════════════════════════════════

/// 从事件流里取**唯一**那条终态事件的载荷（多于一条即当场失败——终态按定义只能有一个）。
fn sole_done_payload(events: &[(String, Value)]) -> Value {
    let done: Vec<&Value> = events
        .iter()
        .filter(|(ev, _)| ev == EVENT_SPEED_TEST_DONE)
        .map(|(_, p)| p)
        .collect();
    assert_eq!(
        done.len(),
        1,
        "一轮测速必须**恰好**发一条终态事件：{events:?}"
    );
    done[0].clone()
}

/// 🔴 **`pending` = 已裁定要测的集合 − 已出结果的集合**（不是空表，也不是全集）。
///
/// 场景与 `drive_slots_keeps_measured_prefix_on_later_interruption` 同构：a/b 出值后
/// 超代 ⇒ c 没测。这一条是**中断后「继续」能不能续对**的全部依据。
///
/// **变异锁（覆盖 coordinator 点名的两个逃逸面）**：
///  - `pending` 恒返空表（`Vec::new()`）→ 第二条断言转红（前端会以为没什么可续的，续测功能整段哑火）；
///  - `pending` 恒返全集（不做 `results` 过滤）→ 同一条转红并点名 a/b（已测的会被白测一遍，
///    「续测」退化成「重测」，也就没有了存在价值）；
///  - `tested` 改成别的口径（如 `total`）→ 第三条转红。
#[tokio::test]
async fn done_event_pending_is_intended_minus_measured() {
    let results_out = AtomicU64::new(0);
    let mut events: Vec<(String, Value)> = Vec::new();
    let (results, outcome) = drive_pool_slots(
        &three_nodes(),
        2,
        &|| results_out.load(Ordering::SeqCst) == 2,
        &SpeedTestCancel::default(),
        &|| None,
        |_, _| async { true },
        plain(|_| async { Ok(120_u32) }),
        &mut |ev: &str, payload: Value| {
            if ev == EVENT_SPEED_TEST_RESULT {
                results_out.fetch_add(1, Ordering::SeqCst);
            }
            events.push((ev.to_string(), payload));
        },
        &[10000, 10001],
        &Readback::off(),
    )
    .await;

    assert_eq!(outcome, "interrupted");
    let done = sole_done_payload(&events);
    assert_eq!(done["outcome"], json!("interrupted"));
    assert_eq!(done["serverIds"], json!(["a", "b", "c"]));
    assert_eq!(
        done["pending"],
        json!(["c"]),
        "pending 必须恰好是「没出值的那些」：空表 = 续测哑火，全集 = 已测的白测一遍"
    );
    assert_eq!(done["tested"], json!(2), "tested = 已出值的节点数");
    assert_eq!(done["total"], json!(3), "total = 本轮已裁定要测的节点数");
    assert_eq!(results.len(), 2);
}

/// 🔴 正常跑完 ⇒ `pending` **空**（防上一条靠「pending 恒非空」平凡通过）。
///
/// 顺带钉住 `completed` 也发终态：前端的静默超时是**纯兜底**，正常路径的收口必须走事件。
/// **变异锁**：只在 interrupted 分支 emit（把薄壳里的调用挪进 `if outcome == "interrupted"`）→
/// `sole_done_payload` 断言「恰一条」转红。
#[tokio::test]
async fn done_event_on_a_completed_round_has_no_pending() {
    let mut events: Vec<(String, Value)> = Vec::new();
    let (_results, outcome) = drive_pool_slots(
        &three_nodes(),
        2,
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| None,
        |_, _| async { true },
        plain(|_| async { Ok(120_u32) }),
        &mut |ev: &str, payload: Value| events.push((ev.to_string(), payload)),
        &[10000, 10001],
        &Readback::off(),
    )
    .await;

    assert_eq!(outcome, "completed");
    let done = sole_done_payload(&events);
    assert_eq!(done["outcome"], json!("completed"));
    assert_eq!(done["serverIds"], json!(["a", "b", "c"]));
    assert_eq!(done["pending"], json!([]), "跑完了就没有待续的");
    assert_eq!(done["tested"], json!(3));
    assert_eq!(done["total"], json!(3));
}

/// 🔴 **真实测不通（-1）不算 pending**：它已经有结论了，续测只会再测出一个 -1。
///
/// 这条把「未测」与「测了但失败」分开 —— 正是本仓贯穿测速模块的那条诚实性根基在续测语义上的投影。
/// **变异锁**：把 `pending` 的判据从「不在 `results` 里」改成「`results` 里不是正数」→ 转红。
#[tokio::test]
async fn a_genuine_minus_one_is_not_pending() {
    let mut events: Vec<(String, Value)> = Vec::new();
    let (_results, outcome) = drive_pool_slots(
        &three_nodes(),
        2,
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| None,
        |_, _| async { true },
        plain(|port| async move {
            if port == 10000 {
                Err(TIMED_OUT) // 真实超时 → -1
            } else {
                Ok(120_u32)
            }
        }),
        &mut |ev: &str, payload: Value| events.push((ev.to_string(), payload)),
        &[10000, 10001],
        &Readback::off(),
    )
    .await;

    assert_eq!(outcome, "completed");
    let done = sole_done_payload(&events);
    assert_eq!(
        done["pending"],
        json!([]),
        "测出 -1 的节点是「测了但失败」，不是「没测」——续测不该再碰它"
    );
    assert_eq!(done["tested"], json!(3), "-1 也算测过（tested 含它）");
}

/// 事件发射：每个落库节点恰好推一条 result + 一条 progress（前端流式回填/进度条的真值来源）。
#[tokio::test]
async fn drive_slots_emits_result_and_progress_per_node() {
    let mut events: Vec<String> = Vec::new();
    let (_results, outcome) = drive_pool_slots(
        &three_nodes(),
        2,
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| None,
        |_, _| async { true },
        plain(|_| async { Ok(120_u32) }),
        &mut |ev: &str, _: Value| events.push(ev.to_string()),
        &[10000, 10001],
        &Readback::off(),
    )
    .await;

    assert_eq!(outcome, "completed");
    assert_eq!(
        events
            .iter()
            .filter(|e| *e == EVENT_SPEED_TEST_RESULT)
            .count(),
        3
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| *e == EVENT_SPEED_TEST_PROGRESS)
            .count(),
        3
    );
}

/// 🔴 **逐节点回填**：先测完的节点必须在**其它节点还在飞**的时候就上屏。
///
/// 等一批测完再统一回填的话，首个延迟数字要等最慢的那个节点。
///
/// **变异锁**：改回「JoinSet 全量 drain → 收集循环统一 emit」→ `emit:a` 落到 `b-measured` 之后 → 转红。
#[tokio::test]
async fn drive_slots_reports_each_node_as_soon_as_it_finishes() {
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let mlog = std::sync::Arc::clone(&log);
    let elog = std::sync::Arc::clone(&log);
    let (_results, outcome) = drive_pool_slots(
        &three_nodes(),
        2,
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| None,
        |_, _| async { true },
        plain(move |port| {
            let mlog = std::sync::Arc::clone(&mlog);
            async move {
                // 槽 1（节点 b）慢：它还没回来时，节点 a 的结果就必须已经推出去了。
                if port == 10001 {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    mlog.lock().unwrap().push("b-measured".to_string());
                }
                Ok(120_u32)
            }
        }),
        &mut |ev: &str, payload: Value| {
            if ev == EVENT_SPEED_TEST_RESULT {
                let id = payload["serverId"].as_str().unwrap().to_string();
                elog.lock().unwrap().push(format!("emit:{id}"));
            }
        },
        &[10000, 10001],
        &Readback::off(),
    )
    .await;

    assert_eq!(outcome, "completed");
    let log = log.lock().unwrap();
    let emit_a = log
        .iter()
        .position(|l| l == "emit:a")
        .expect("节点 a 必须回填");
    let b_done = log
        .iter()
        .position(|l| l == "b-measured")
        .expect("节点 b 必须测完");
    assert!(
        emit_a < b_done,
        "节点 a 的结果必须在慢节点 b 回来之前就上屏（实际顺序：{log:?}）"
    );
}

/// 🔴 **进度计数恒单调**：`tested` 严格 1,2,…,N，`ok` 非降。
///
/// 前端 `NodesScreen` 靠 `tested >= total` 复位测速灰态 —— 计数一旦回退或跳号，要么按钮永久卡灰，
/// 要么进度条倒着走。逐节点回填后计数在 [`record_measured`] 里自增，本测钉住它。
///
/// **变异锁**：把 `tested` 改成按批内下标计算（或在 emit 之后才自增）→ 序列不再是 1,2,3 → 转红。
#[tokio::test]
async fn drive_slots_progress_counter_is_strictly_monotonic() {
    let mut tested_seq: Vec<i64> = Vec::new();
    let mut ok_seq: Vec<i64> = Vec::new();
    let (_results, outcome) = drive_pool_slots(
        &three_nodes(),
        2,
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| None,
        |_, _| async { true }, // 全部热切成功
        plain(|port| async move {
            if port == 10000 {
                Err(TIMED_OUT) // 真实超时 → -1，不计入 ok
            } else {
                Ok(120_u32)
            }
        }),
        &mut |ev: &str, payload: Value| {
            if ev == EVENT_SPEED_TEST_PROGRESS {
                tested_seq.push(payload["tested"].as_i64().unwrap());
                ok_seq.push(payload["ok"].as_i64().unwrap());
            }
        },
        &[10000, 10001],
        &Readback::off(),
    )
    .await;

    assert_eq!(outcome, "completed");
    assert_eq!(tested_seq, vec![1, 2, 3], "tested 必须严格递增且不跳号");
    assert!(
        ok_seq.windows(2).all(|w| w[1] >= w[0]),
        "ok 必须非降：{ok_seq:?}"
    );
}

/// 🔴 **同一个槽只在上一个节点彻底结束之后才重指，且不等别的槽**。
///
/// 槽 ↔ 端口是 1:1 硬绑定：第 k 槽的 `probe-selector-k` 被重指到下一个节点时，占用该槽的测量**必须
/// 已经结束**（含读回与归还），否则在飞的那次测量量到的是**新指向的节点**的出口 —— 数值挂在别人
/// 名下，比测不出来有害得多。别的槽与它无关，慢节点不拖住空出来的槽。
///
/// **变异锁**：测完不等归还就放回空槽 → `sel:0:tag-c` 跑到 `sel:0:direct` 前面 → 转红；
/// 改回整批等齐再取下一批 → `sel:0:tag-c` 落到 `m-end:10001` 之后 → 转红。
#[tokio::test(start_paused = true)]
async fn drive_slots_repoints_a_slot_only_after_its_own_node_is_finished() {
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let slog = std::sync::Arc::clone(&log);
    let mlog = std::sync::Arc::clone(&log);
    let witness = FakeWitness::with(Vec::new());
    let readback = Readback::new(
        ReadbackMode::Observe,
        witness.clone(),
        SpeedBindingContext::default(),
    );
    let (_results, outcome) = drive_pool_slots(
        &three_nodes(),
        2,
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| None,
        move |slot, tag: String| {
            let slog = std::sync::Arc::clone(&slog);
            let witness = witness.clone();
            async move {
                // 归还要走一次 RPC：期间这个槽不得被重指。
                if tag == DIRECT_TAG {
                    let read = witness.lookups.load(Ordering::SeqCst);
                    slog.lock().unwrap().push(format!("read:{read}"));
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                slog.lock().unwrap().push(format!("sel:{slot}:{tag}"));
                true
            }
        },
        plain(move |port| {
            let mlog = std::sync::Arc::clone(&mlog);
            async move {
                // 槽 0 快、槽 1 慢。
                tokio::time::sleep(Duration::from_millis(if port == 10000 { 20 } else { 200 }))
                    .await;
                mlog.lock().unwrap().push(format!("m-end:{port}"));
                Probed {
                    measured: Ok(120_u32),
                    source_port: Some(port),
                }
            }
        }),
        &mut |event: &str, _: Value| {
            if event == EVENT_SPEED_TEST_DONE {
                log.lock().unwrap().push("done".into());
            }
        },
        &[10000, 10001],
        &readback,
    )
    .await;

    assert_eq!(outcome, "completed");
    assert_eq!(
        *log.lock().unwrap(),
        [
            "sel:0:tag-a",
            "sel:1:tag-b",
            "m-end:10000",
            "read:1",
            "sel:0:direct",
            "sel:0:tag-c",
            "m-end:10000",
            "read:2",
            "sel:0:direct",
            "m-end:10001",
            "read:3",
            "sel:1:direct",
            "done"
        ],
    );
}

/// 不通的节点只占住自己那个槽。16 个槽、100 个节点，其中 10 个不通（各 6 秒）、分散排列，其余
/// 0.5 秒：整批等齐再取下一批要 36.5 秒，测完一个补一个正好 10 秒（最后一个不通的第 4 秒才轮到）。
#[tokio::test(start_paused = true)]
async fn a_dead_node_does_not_hold_back_the_other_slots() {
    let nodes: Vec<(String, String)> = (0..100)
        .map(|n| (format!("n{n}"), format!("tag-{n}")))
        .collect();
    let ports: Vec<u16> = (10_000..10_016).collect();
    let on_slot = Mutex::new(vec![String::new(); 16]);
    let started = Instant::now();
    let (results, outcome) = drive_pool_slots(
        &nodes,
        16,
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| None,
        |slot, tag| {
            on_slot.lock().unwrap()[slot] = tag;
            async { true }
        },
        plain(|port| {
            let dead = on_slot.lock().unwrap()[usize::from(port - 10_000)].ends_with('5');
            async move {
                if dead {
                    tokio::time::sleep(Duration::from_secs(6)).await;
                    Err(TIMED_OUT)
                } else {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    Ok(100)
                }
            }
        }),
        &mut |_: &str, _: Value| {},
        &ports,
        &Readback::off(),
    )
    .await;
    let took = started.elapsed();
    assert_eq!((results.len(), outcome), (100, "completed"));
    assert_eq!(results.values().filter(|value| value.is_err()).count(), 10);
    assert_eq!(took, Duration::from_secs(10));
}

// ══════════════════════════════════════════════════════════════════════════
// 单节点计时结构：**两段独立预算**
//   ① 冷建链 `SPEED_TEST_COLD_TIMEOUT_MS`：CONNECT + TLS + GET1
//   ② 复用请求 `SPEED_TEST_REUSE_TIMEOUT_MS`：GET2（= 上报的 measured）
//   + 首段超时**绝不发第二次**。
//
// 隧道 I/O 经 `WarmTunnel` 注入 ⇒ 用假时钟（`start_paused`）验结构事实，不碰任何 socket。
// （真 socket 与假时钟不能共存：真 I/O 挂起时 tokio 会自动推进时钟。CONNECT 报文形态 / 只量第二次 /
//  非 2xx / 超时关 socket 的**线级**门在 `runtime::speedtest_tunnel` 的回环 mock 代理上。）
//
// ⚠️ 本节一切耗时断言都用 `tokio::time::Instant`（模块顶部 `use tokio::time::Instant`）。
//    `std::time::Instant` 不受假时钟影响，在 `start_paused` 下恒 0ms ⇒ 断言恒真 = 假门。
// ══════════════════════════════════════════════════════════════════════════

/// 每次 `get()` 睡 `steps[i]` 再返回 `Some(true)` 的假隧道。
///
/// `seen`（可选）把 `get()` 的调用次数暴露到函数外 —— 「首段超时后还发不发第二次」只能这么观测：
/// 隧道本身已被 `measure_warm_ttfb` move 走，测试拿不回它内部的 `calls`。
struct FakeTunnel {
    steps: Vec<Duration>,
    calls: usize,
    seen: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
}

impl FakeTunnel {
    fn new(secs: &[u64]) -> Self {
        Self {
            steps: secs.iter().map(|s| Duration::from_secs(*s)).collect(),
            calls: 0,
            seen: None,
        }
    }

    /// 同 [`FakeTunnel::new`]，但把每次 `get()` 记进外部计数器。
    fn counted(secs: &[u64], seen: &std::sync::Arc<std::sync::atomic::AtomicUsize>) -> Self {
        let mut t = Self::new(secs);
        t.seen = Some(std::sync::Arc::clone(seen));
        t
    }
}

impl WarmTunnel for FakeTunnel {
    fn get(&mut self) -> impl std::future::Future<Output = Result<u16, TunnelError>> + Send {
        let d = self
            .steps
            .get(self.calls)
            .copied()
            .unwrap_or(Duration::ZERO);
        self.calls += 1;
        if let Some(seen) = &self.seen {
            seen.fetch_add(1, Ordering::Relaxed);
        }
        async move {
            tokio::time::sleep(d).await;
            Ok(204)
        }
    }

    async fn drain_body(&mut self) -> Result<(), TunnelError> {
        Ok(())
    }
}

/// 生产常量装配（每条计时门都走它 ⇒ 常量改了、门跟着改，不会两处各写一个数）。
fn budgets() -> (Duration, Duration) {
    (
        Duration::from_millis(SPEED_TEST_COLD_TIMEOUT_MS),
        Duration::from_millis(SPEED_TEST_REUSE_TIMEOUT_MS),
    )
}

/// 立刻建成、每次 `get()` 都返回固定值的假隧道（非 2xx / 传输错两条腿用）。
struct ConstTunnel(Result<u16, TunnelError>);

impl WarmTunnel for ConstTunnel {
    fn get(&mut self) -> impl std::future::Future<Output = Result<u16, TunnelError>> + Send {
        let v = self.0;
        async move { v }
    }

    async fn drain_body(&mut self) -> Result<(), TunnelError> {
        Ok(())
    }
}

/// 测量闭包的「真实超时」夹具。
const TIMED_OUT: MeasureFailure = MeasureFailure::new(FailPhase::Measure, FailKind::Timeout);

/// 🔴 **两段各有各的预算**（本条**取代**了旧的 `warm_and_measured_share_one_total_timeout`）。
///
/// # 为什么那条旧门必须被改写，而不是「悄悄放宽」
///
/// 旧门钉的是「**一个**计时器包住 CONNECT+TLS+GET1+GET2 全程」这个结构事实，本次改动（陈先生
/// 2026-07-31 裁定的分阶段 6s/4s）**就是要推翻它**，故它必然失效 —— 留着它等于让改动过不了自己的门，
/// 删掉不说等于放宽。改写成本条：钉住**新的**结构事实（两段独立），并把「为什么这不是回到
/// 2026-07-31 上午刚修掉的『两个等长计时器』那个病」的判据写在 [`SPEED_TEST_COLD_TIMEOUT_MS`] 文档里
/// —— 那个病的封顶项是**不可达节点翻倍**，本次由 `a_cold_phase_timeout_never_sends_the_second_get`
/// 直接钉死「不可达节点仍是 6s」，两条合起来才是完整替代。
///
/// 判据：GET1 5s（在 6s 冷预算内）+ GET2 3s（在 4s 复用预算内）= 合计 8s。
/// **变异锁**：合回一个 6s 总预算（或任何 < 8s 的单一预算）→ 8s 超预算 → 拿到 `None` → 转红。
#[tokio::test(start_paused = true)]
async fn cold_and_reuse_phases_have_independent_budgets() {
    let (cold, reuse) = budgets();
    let out = measure_warm_ttfb(cold, reuse, async { Ok(FakeTunnel::new(&[5, 3])) }).await;
    assert!(
        out.is_ok(),
        "GET1 5s（≤冷 6s）+ GET2 3s（≤复用 4s）= 合计 8s：两段各自都不超预算 → 必须出值。\
             拿到 None 说明两段又被合成了一个总预算"
    );
}

/// 🔴 **第二段有它自己、且更小的预算**（防「第二段没预算」与「第二段用了冷预算」两个变异）。
///
/// GET1 1s（冷段轻松通过）+ GET2 5s：5s > 复用预算 4s ⇒ 必须判超时。
/// **变异锁**：
///  - 第二段不套 `timeout` → 出值 → 转红；
///  - 第二段套的是 `cold`（6s）而不是 `reuse`（4s）→ 出值 → 转红。
#[tokio::test(start_paused = true)]
async fn the_reuse_phase_has_its_own_smaller_budget() {
    let (cold, reuse) = budgets();
    let out = measure_warm_ttfb(cold, reuse, async { Ok(FakeTunnel::new(&[1, 5])) }).await;
    assert_eq!(
        out,
        Err(TIMED_OUT),
        "GET2 5s 超出复用预算 4s → 必须判超时（拿到值说明第二段没有自己的预算，或用了冷段那份 6s）"
    );
}

/// 🔴🔴 **首段超时 ⇒ 立即返回，绝不发第二次**（陈先生 2026-07-31 点名的那条）。
///
/// 三条断言各钉一个面，缺一不可：
///  1. 结果是 `None`（首段超时 = 判超时）；
///  2. `get()` **只被调用过一次** —— 这条才是「不再进行资源浪费」的直接证据；
///  3. 整体耗时 ≈ 冷预算 6s，而**不是** 6+4=10s —— 这条钉死「不可达节点的耗时没有因分段而变长」，
///     也就是 2026-07-31 上午修掉的「两个等长计时器让不可达节点翻倍」那个病**没有**复发。
///
/// **变异锁**：把首段的 `?` 改成「超时后仍继续走第二段」（例如先无预算建隧道再分别计时）→
/// 调用次数变 2、耗时变 10s → 第 2、3 条断言转红。
#[tokio::test(start_paused = true)]
async fn a_cold_phase_timeout_never_sends_the_second_get() {
    let (cold, reuse) = budgets();
    let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let t0 = Instant::now(); // tokio 的 Instant：假时钟下才会跟着推进
    let out = {
        let seen = std::sync::Arc::clone(&seen);
        measure_warm_ttfb(cold, reuse, async move {
            // GET1 睡 7s > 冷预算 6s ⇒ 冷段超时。
            Ok(FakeTunnel::counted(&[7, 1], &seen))
        })
        .await
    };
    let spent = t0.elapsed();

    assert_eq!(
        out,
        Err(MeasureFailure::new(FailPhase::Warmup, FailKind::Timeout)),
        "冷建链超时 → 必须判超时，且成因写明是预热那一步超时"
    );
    assert_eq!(
        spent,
        Duration::from_millis(SPEED_TEST_COLD_TIMEOUT_MS),
        "假时钟下，冷段超时的耗时恰为冷预算"
    );
    assert_eq!(
        seen.load(Ordering::Relaxed),
        1,
        "冷段超时后**绝不允许**再发第二次 GET（实测发了 {} 次）",
        seen.load(Ordering::Relaxed)
    );
    assert!(
        spent < Duration::from_millis(SPEED_TEST_COLD_TIMEOUT_MS + 500),
        "不可达节点的耗时必须恒为冷预算 6s，不是 6+4=10s（实测 {spent:?}）—— \
             超了就说明首段超时后还去付了第二段那份钱"
    );
}

/// 🔴 **建隧道花的是冷段预算**（CONNECT + TLS 不得在计时器之外）。
///
/// 本条**取代**旧的 `opening_the_tunnel_spends_the_same_total_budget`：旧门里的「同一份预算」指
/// 那个唯一的总预算，分段后该措辞已无所指；钉的结构事实（`open` 必须在计时器**内部**被 poll）不变，
/// 只是归属从「总预算」变成「冷段预算」—— 这正是边界划在 GET1 之后的直接推论。
///
/// 建隧道 5s + GET1 2s = 7s > 冷预算 6s ⇒ 必须判超时。
/// **变异锁**：把 `open.await` 挪到 `tokio::time::timeout(...)` **之外**（先建好再进计时器）→
/// 冷段只看到 2s → 本测拿到 `Some` → 转红。一个 CONNECT 挂死的节点届时能吃掉远超 6s 的时间。
#[tokio::test(start_paused = true)]
async fn opening_the_tunnel_spends_the_cold_budget() {
    let (cold, reuse) = budgets();
    let t0 = Instant::now();
    let out = measure_warm_ttfb(cold, reuse, async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        Ok(FakeTunnel::new(&[2, 1]))
    })
    .await;
    assert_eq!(
        out,
        Err(MeasureFailure::new(FailPhase::Warmup, FailKind::Timeout)),
        "建隧道 5s + GET1 2s 超出冷预算 6s → 必须判超时（建隧道不得在计时器之外）"
    );
    assert!(
        t0.elapsed() < Duration::from_millis(SPEED_TEST_COLD_TIMEOUT_MS + 500),
        "同样必须在冷预算处截断，不得顺延到第二段"
    );
}

/// 两段预算**之内**的建隧道 + 两次 GET 照常出值 —— 防上面三条靠「一律超时」平凡通过。
#[tokio::test(start_paused = true)]
async fn two_gets_within_both_budgets_still_yield_a_value() {
    let (cold, reuse) = budgets();
    let out = measure_warm_ttfb(cold, reuse, async { Ok(FakeTunnel::new(&[3, 3])) }).await;
    assert!(out.is_ok(), "GET1 3s（≤6s）+ GET2 3s（≤4s）→ 必须出值");
}

/// 🔴 **计的是第二次 GET，不是第一次**（假时钟版；线级版见 `speedtest_tunnel` 的 mock 代理门）。
///
/// warm 3s + measured 1s ⇒ 测得值必须是 1000ms 左右，而不是 3000（量了第一次）或 4000（量了两次之和）。
/// **变异锁**：把 `t0` 挪到第一次 `get()` **之前** → 拿到 4000 → 转红。
///
/// 分阶段改造后本条**保持绿**（陈先生要求的不变式）：3s 在冷段 6s 内、1s 在复用段 4s 内，
/// 且 `t0` 仍紧贴第二段开头 —— 上报值恒等于第二次 GET 的 TTFB，与分不分段无关。
#[tokio::test(start_paused = true)]
async fn measured_value_is_the_second_get_alone() {
    let (cold, reuse) = budgets();
    let out = measure_warm_ttfb(cold, reuse, async { Ok(FakeTunnel::new(&[3, 1])) })
        .await
        .expect("3s + 1s 在两段预算内，应出值");
    assert!(
        (900..1100).contains(&out),
        "measured 只该量第二次 GET（≈1000ms），实得 {out}ms —— \
             ≈3000 = 量了第一次，≈4000 = 把暖身也算进去了"
    );
}

/// 非 2xx 与传输错都不计（绝不伪造数值）。两次 GET 都回同一个值 ⇒ 失败落在先发的预热那一次。
#[tokio::test]
async fn non_success_status_and_transport_error_are_not_counted() {
    let (cold, reuse) = budgets();
    assert_eq!(
        measure_warm_ttfb(cold, reuse, async { Ok(ConstTunnel(Ok(403))) }).await,
        Err(MeasureFailure::new(
            FailPhase::Warmup,
            FailKind::HttpStatus(403)
        )),
        "非 2xx 不计"
    );
    assert_eq!(
        measure_warm_ttfb(cold, reuse, async {
            Ok(ConstTunnel(Err(TunnelError::Transport)))
        })
        .await,
        Err(MeasureFailure::new(FailPhase::Warmup, FailKind::Transport)),
        "传输错不计"
    );
}

/// 隧道**建不起来**（CONNECT 失败 / 非 2xx / TLS 握手失败）→ 失败，绝不伪造数值。
#[tokio::test]
async fn a_tunnel_that_never_opens_yields_none() {
    let (cold, reuse) = budgets();
    assert_eq!(
        measure_warm_ttfb(cold, reuse, async {
            Err::<ConstTunnel, _>(TunnelError::ConnectStatus(502))
        })
        .await,
        Err(MeasureFailure::new(
            FailPhase::Connect,
            FailKind::HttpStatus(502)
        ))
    );
}

/// 🔵 **调用点守卫**：测量腿必须走 CONNECT 隧道，不得退回「经 reqwest 本机代理发 absolute-form」。
///
/// # 为什么源码扫描这一条也要有
///
/// `speedtest_tunnel` 的 mock 代理门验的是 [`open_tunnel`] **本身**说 CONNECT。但把
/// `measure_via_local_proxy` 整个换回 `HttpRuntime::via_local_proxy(...).client().get(url)`
/// —— 那批门一条都不会红（它们测的是另一个函数），而生产路径已经整条退回改前的形态。
/// 这正是本仓「假绿」的经典形态（测方法体 ≠ 测接线）。
///
/// 牙：把函数体换成 reqwest 经代理请求 → 前两条断言转红；把 `open_tunnel` 换成别的建连方式 →
/// 第三条转红。
#[test]
fn measurement_leg_goes_through_a_connect_tunnel() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "async fn measure_via_local_proxy(",
    );
    assert!(
        !body.contains("via_local_proxy(") || !body.contains("HttpRuntime"),
        "测量腿不得退回 `HttpRuntime::via_local_proxy`（那是经代理发 absolute-form 的形态，\
             两次 GET 不复用上游连接 ⇒ measured 每次都含完整节点握手）"
    );
    assert!(
        !body.contains(".send()") && !body.contains("client"),
        "测量腿不得经 reqwest client 请求（同上）"
    );
    assert!(
        body.contains("open_tunnel(proxy_port, auth, &target, probe, &|source_port| {"),
        "测量腿必须经 CONNECT 隧道（`open_tunnel`）建连"
    );
    assert!(
        body.contains("SPEED_TEST_COLD_TIMEOUT_MS") && body.contains("SPEED_TEST_REUSE_TIMEOUT_MS"),
        "两段预算必须仍由本层单点注入（挪走 = 计时结构无人守；只剩一个 = 分阶段被合回单一计时器）"
    );
}

/// 🔴 **线级接线门**：把**生产入口** [`measure_via_local_proxy`] 真跑一遍，断言它在线上说的是
/// CONNECT + origin-form GET。
///
/// 与上面那条源码扫描互补，缺一不可：
/// - 只有源码扫描 → 把 `open_tunnel` 的实现换成 absolute-form 也照样绿（扫的是调用名，不是线上字节）；
/// - 只有 `speedtest_tunnel` 里那批 mock 门 → 把 `measure_via_local_proxy` 整个换回 reqwest 经代理
///   也照样绿（那批测的是 `open_tunnel` 这个函数，不是生产调用点）。
///
/// 对端是**回环 mock 代理**（`127.0.0.1` 随机端口），不触碰宿主网络、不涉及真核/真节点/真目标。
#[tokio::test]
async fn production_measurement_entrypoint_speaks_connect_on_the_wire() {
    use crate::runtime::speedtest_tunnel::mock_proxy::{
        spawn_mock_proxy, GetReply, Script, OK_204,
    };

    let (port, observed) = spawn_mock_proxy(Script {
        connect_reply: Some(OK_204),
        gets: vec![GetReply::ok(), GetReply::ok()],
    })
    .await;

    let announced = std::sync::Mutex::new(Vec::new());
    let out = measure_via_local_proxy(
        port,
        None,
        DEFAULT_SPEED_TEST_URL,
        ConnectProbe::Standard,
        &|source_port| {
            announced.lock().unwrap().push(source_port);
        },
    )
    .await;
    assert!(
        out.measured.is_ok(),
        "mock 代理按脚本回 204，生产入口应出值"
    );
    // 带出的源端口就是代理一侧看到的对端端口：读回见证靠它在连接记录里认出这条连接。
    let peer_port = observed.lock().unwrap().peer_port;
    assert!(peer_port.is_some(), "对照：mock 代理确实接到了连接");
    assert_eq!(out.source_port, peer_port);
    assert_eq!(
        *announced.lock().unwrap(),
        peer_port.into_iter().collect::<Vec<_>>(),
        "登记给见证的是同一个源端口，且只登记一次"
    );

    let lines = observed.lock().unwrap().request_lines.clone();
    assert_eq!(
        lines.first().map(String::as_str),
        Some("CONNECT www.gstatic.com:80 HTTP/1.1"),
        "生产测量腿的首个请求行必须是带显式端口的 CONNECT —— \
             退回 absolute-form（`GET http://... HTTP/1.1`）即转红。实得 {lines:?}"
    );
    assert_eq!(
        lines.len(),
        3,
        "CONNECT + 两次 GET（丢第一次、量第二次），实得 {lines:?}"
    );
    for line in &lines[1..] {
        assert_eq!(
            line, "GET /generate_204 HTTP/1.1",
            "隧道内必须是 origin-form，实得 {line:?}"
        );
    }
}

/// 🔴 **默认端点必须解析得出隧道目标**（[`measure_via_local_proxy`] 的 `?` 兜底不可达的前提）。
///
/// 对齐 上游 用 `!` 断言 `parseSpeedTestUrl(DEFAULT_SPEED_TEST_URL)` 非空、由单测护栏的处置。
/// 牙：把 [`DEFAULT_SPEED_TEST_URL`] 改成解析不出 host 的值 → 转红（否则它会静默让**每个**节点
/// 都记一个 -1 假失败：原因在常量，锅记在节点头上）。
#[test]
fn the_default_speed_test_endpoint_resolves_to_a_tunnel_target() {
    let t =
        SpeedTestTarget::parse(DEFAULT_SPEED_TEST_URL).expect("默认测速端点必须能解析成隧道目标");
    assert_eq!(
        t,
        SpeedTestTarget::parse("http://www.gstatic.com/generate_204").unwrap()
    );
}

/// Invalid explicit endpoints stay visible and fail admission; no fake node failure/default request.
#[test]
fn user_speed_test_url_rejects_explicit_invalid_without_substitution() {
    for good in [
        "http://example.com/check",
        "https://example.com:8443/check?t=1",
    ] {
        let config = json!({"speedTestUrl":good});
        assert!(validate_speed_test_url(&config).is_ok());
        assert_eq!(resolve_speed_test_url(&config), good);
    }
    for bad in [
        "http://",
        "https://example.com:99999",
        "socks5://1.2.3.4:1080",
        "garbage",
    ] {
        let config = json!({"speedTestUrl":bad});
        assert_eq!(
            validate_speed_test_url(&config),
            Err("SPEED_TEST_URL_INVALID")
        );
        assert_eq!(resolve_speed_test_url(&config), bad);
    }
    for config in [
        json!({}),
        json!({"speedTestUrl":""}),
        json!({"speedTestUrl":"  "}),
    ] {
        assert!(validate_speed_test_url(&config).is_ok());
        assert_eq!(resolve_speed_test_url(&config), DEFAULT_SPEED_TEST_URL);
    }
    assert!(validate_speed_test_url(&json!({"speedTestUrl":42})).is_err());
}

// ── 回退腿（probe_pool_ports 为空）的让位覆盖 ──────────────────────────────────
//
// 此前本腿**零 `superseded()` 覆盖**：无 gen0 捕获、measure 前后无检查、outcome 硬编码 "completed"
// ⇒ 测量中途核重启/崩溃会把 -1（或经**新**出口测得的值）记在旧 selectedServerId 上 = 伪造数值，
// 与模块文档「绝不伪造数值」的承诺直接冲突。下列四条锁住修复后的语义。

/// 未超代 → 正常记账：结果落库 + 一条 result + 一条 progress + `completed`。
/// 这是「让位检查不得误伤正常路径」的基准（对齐池路径的同名基准测）。
#[tokio::test]
async fn fallback_completes_when_never_superseded() {
    let mut events: Vec<String> = Vec::new();
    let (results, outcome) = drive_fallback_measure(
        "srv-active",
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| None,
        plain_once(|| async { Ok(88_u32) }),
        &mut |ev: &str, _: Value| events.push(ev.to_string()),
        &system_probe(&Readback::off()),
    )
    .await;

    assert_eq!(outcome, "completed");
    assert_eq!(
        crate::commands::speedtest::round_results_json(&results)["srv-active"],
        json!(88)
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| *e == EVENT_SPEED_TEST_RESULT)
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| *e == EVENT_SPEED_TEST_PROGRESS)
            .count(),
        1
    );
}

/// 未超代时的**真实**超时仍记 -1（测不通是真的）→ 让位检查不得把它吞成缺席。
///
/// 这条与下一条成对：把「真实 -1」与「超代缺席」钉成两种不同结局，正是本项修复的全部意义。
#[tokio::test]
async fn fallback_records_genuine_timeout_as_minus_one() {
    let (results, outcome) = drive_fallback_measure(
        "srv-active",
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| None,
        plain_once(|| async { Err(TIMED_OUT) }), // 真实超时/传输错
        &mut |_: &str, _: Value| {},
        &system_probe(&Readback::off()),
    )
    .await;

    assert_eq!(outcome, "completed");
    assert_eq!(
        crate::commands::speedtest::round_results_json(&results)["srv-active"],
        json!(-1),
        "真实不可测记 -1（非缺席）"
    );
}

/// **让位（测量后）**：测量在飞期间核跃迁/崩溃 → 该节点**缺席** + `interrupted`，
/// 且**不推任何事件**（推了就等于告诉前端「这个节点测出来是 -1」）。
///
/// **变异锁（逐条覆盖逃逸面）**：
///  - 删 `if superseded() { return ... }` 整段 → results 落 `-1`、outcome 变 completed → 三条断言全红；
///  - 只删 `return` 保留判断（continue 语义）→ 同上；
///  - 把 interrupted 腿改成「记 -1 但 outcome=interrupted」→ 「必须缺席」转红（伪造数值仍在）；
///  - 把 interrupted 腿改成「缺席但仍 emit result/progress」→ 「不得推逐节点事件」转红。
///
/// # 断言从「零事件」改成「零逐节点事件 + 恰一条终态事件」的理由
///
/// 本条原文是 `events.is_empty()`。终态事件（2026-07-31 B 批）落地后，**中断路径恰恰必须发一条**
/// —— 它就是为「中断了要立刻让前端知道」而存在的；原断言留着等于禁止本批的核心行为。
/// 但它守的那个诚实性根基不能松：**逐节点** result/progress 一条都不许有（推了就是谎报这个节点
/// 测出过 -1）。故改成按通道分别断言，并顺带把终态载荷一起钉死（缺席的那个必须进 `pending`）。
#[tokio::test]
async fn fallback_interrupts_and_omits_node_when_superseded_mid_measure() {
    let mut events: Vec<(String, Value)> = Vec::new();
    let (results, outcome) = drive_fallback_measure(
        "srv-active",
        &superseded_at(1), // 第 1 次询问（= measure 之后那次）即超代
        &SpeedTestCancel::default(),
        &|| None,
        plain_once(|| async { Ok(88_u32) }),
        &mut |ev: &str, payload: Value| events.push((ev.to_string(), payload)),
        &system_probe(&Readback::off()),
    )
    .await;

    assert_eq!(
        outcome, "interrupted",
        "被核跃迁打断 → interrupted（前端据此保留旧值）"
    );
    assert!(
        !results.contains_key("srv-active"),
        "超代节点必须**缺席**：把新核/已死核测得的值记在旧 selectedServerId 上就是伪造数值"
    );
    assert!(results.is_empty());
    assert!(
        events
            .iter()
            .all(|(ev, _)| ev != EVENT_SPEED_TEST_RESULT && ev != EVENT_SPEED_TEST_PROGRESS),
        "超代轮不得推 result/progress —— 推了等于告诉前端这个节点有过一次真实测量：{events:?}"
    );
    let done: Vec<&Value> = events
        .iter()
        .filter(|(ev, _)| ev == EVENT_SPEED_TEST_DONE)
        .map(|(_, p)| p)
        .collect();
    assert_eq!(done.len(), 1, "中断也必须**恰好**发一条终态事件");
    assert_eq!(done[0]["outcome"], json!("interrupted"));
    assert_eq!(done[0]["serverIds"], json!(["srv-active"]));
    assert_eq!(
        done[0]["pending"],
        json!(["srv-active"]),
        "唯一没测成的那个必须进 pending（否则前端「继续」无从续起）"
    );
}

/// 超代 + 测量本身也失败 → 同样缺席，**不得**退化成「真实超时 -1」。
///
/// 这是最危险的假绿形态：崩溃窗口里测量必然失败，若无让位检查，`None → -1` 恰好「看起来很合理」，
/// 于是一个纯粹由核崩溃造成的失败被永久记成该节点的真实延迟。
#[tokio::test]
async fn fallback_superseded_failure_is_absent_not_minus_one() {
    let (results, outcome) = drive_fallback_measure(
        "srv-active",
        &superseded_at(1),
        &SpeedTestCancel::default(),
        &|| None,
        plain_once(|| async { Err(TIMED_OUT) }),
        &mut |_: &str, _: Value| {},
        &system_probe(&Readback::off()),
    )
    .await;

    assert_eq!(outcome, "interrupted");
    assert!(
        !results.contains_key("srv-active"),
        "核崩溃窗口的失败 ≠ 真实超时：必须缺席，绝不记 -1"
    );
}

/// **调用点守卫**（射程补齐）：让位基准 `gen0` 必须在 **await 之前**捕获。
///
/// [`drive_fallback_measure`] 的让位语义由上面四条注入式测试盖住，但「命令层有没有把 gen0 在正确的
/// 时点取到」是**接线**问题：把 `gen0` 挪到 await 之后（或写成 `core_generation()` 与自己比），
/// 那四条测试**照样全绿** —— 因为它们注入的是现成的 `superseded` 闭包。这条补的就是那个缺口。
///
/// 牙：把 `let gen0 = ...` 挪到 `drive_fallback_measure(` 之后、**挪进 `superseded` 闭包体内**、
/// 或改成自己跟自己比 → 转红。
///
/// 🔴 第二种（挪进闭包）是本轮实测逮到的存活变异：那样 `let gen0` 文本上仍在测量调用之前，纯位置
/// 断言照样绿，而语义已变成「每次询问现取一次基准跟自己比」⇒ 世代腿恒假。故锚点必须带**函数体
/// 缩进**（4 空格；闭包体内是 8 空格），把判据从「文本先后」收紧成「词法作用域」。
#[test]
fn fallback_leg_captures_generation_before_awaiting_measurement() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "async fn run_manual_speed_test(",
    );

    let gen0 = body
        .find("\n    let gen0 = generation;")
        .expect("回退腿必须在**函数体**捕获让位基准 gen0（否则测量中途核跃迁会被记成真实数值）");
    assert!(
        !body.contains("\n        let gen0 = proxy.core_generation();"),
        "gen0 出现在闭包体缩进上 ⇒ 基准是现取的，让位判据的世代腿形同虚设"
    );
    // 逐字负锚仍可绕（闭包体内写 `let gen0 = { proxy.core_generation() };` 等变体即遮蔽外层）。
    // 与临时核腿同款收紧：钉「函数体内 `let gen0` 只许一处」，遮蔽必须引入第二处绑定。
    assert_eq!(
        body.matches("let gen0").count(),
        1,
        "函数体内只许有**一处** `let gen0` 绑定：第二处（含非逐字变体）会遮蔽外层基准 ⇒ 世代腿恒假"
    );
    let drive = body
        .find("drive_fallback_measure(")
        .expect("回退腿必须经 drive_fallback_measure 收口（让位检查在其中）");
    assert!(
        gen0 < drive,
        "gen0 必须在 await（drive_fallback_measure）**之前**捕获：之后取等于跟自己比，让位判据恒假"
    );
    assert!(
        body.contains("is_superseded(proxy.core_generation(), gen0,"),
        "让位判据须以 gen0 为基准与**当前**世代比对，且共用 is_superseded（含崩溃腿 !running）"
    );
}

/// 🔵 **调用点守卫**：出口伴测的 `emit` 必须挡在出口 IP 世代复查**之后**。
///
/// # 缺陷长相
///
/// `active_id` 取自**开探时刻**的 config 快照，测量本身是秒级异步。中途起停 / 热切换掉出口后，
/// 此刻量到的 `latency` 属于**新**出口，写进 `active_id` 就是把新节点的 RTT 记到旧节点头上 ——
/// 而延迟徽标正是用户选节点的依据，记错比不记更糟。本批把伴测从「点一次才跑」改成「每次起停/
/// 热切都跑」后，这条路径的可达性显著上升。
///
/// 牙：删掉复查、把它挪到入账之后、或只传半条判据（`(epoch, epoch)` / 把 `seq` 换成现场
/// 取值）→ 转红。
#[test]
fn warm_rtt_probe_rechecks_ipinfo_epoch_before_recording() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "pub(crate) fn spawn_runtime_warm_rtt_probe(",
    );
    let recheck = body.find("ipinfo_probe_is_current(epoch, seq)").expect(
        "伴测入账前必须用**两条**入参判据复查（否则换节点后新出口的 RTT 会记到旧节点 id 上；\
                 只查世代则热切后那 4s——新腿已排程、尚未领号——复查恒真）",
    );
    let route = "proxy.with_exit_ip_http_route(&route, || {";
    let write = "events.stamp(EVENT_SPEED_TEST_RESULT, MeasurementEvent::Result(result))";
    let (before_route, route_body) = body.split_once(route).expect("伴测必须持有效出口票据");
    let (guarded, _) = route_body.split_once("});").expect("必须取到票据作用域");
    assert!(
        recheck < before_route.len() && guarded.contains(write),
        "成功结果必须在 epoch/seq 复核之后，且在出口票据作用域内入账"
    );
}

// ══════════════════════════════════════════════════════════════════════════
// 临时核腿的**取材面**（requested_server_configs）+ 接线守卫。
// 编排/隔离/让位的行为面在 `runtime::speedtest` 的注入式测试里，此处只钉命令层这一段。
// ══════════════════════════════════════════════════════════════════════════

fn cfg_with_servers() -> Value {
    json!({ "servers": [
        { "id": "a", "name": "A", "protocol": "vless", "address": "a.example", "port": 443, "uuid": "u-a" },
        { "id": "b", "name": "B", "protocol": "trojan", "address": "b.example", "port": 443, "password": "p-b" },
        { "id": "c", "name": "C", "protocol": "vless", "address": "c.example", "port": 443, "uuid": "u-c" },
    ]})
}

/// **按请求序取材**（不是按配置序）。临时核的「节点 ↔ 入站端口 ↔ 出站 tag」是三重逐位绑定，
/// 取材乱序 ⇒ 结果错位 ⇒ 量到的是**别人**的延迟。
///
/// **变异锁**：把实现改成「遍历 config.servers 过滤 requested」（= 按配置序）→ 转红。
#[test]
fn requested_servers_follow_request_order_not_config_order() {
    let got = requested_server_configs(&cfg_with_servers(), &ids(&["c", "a"]));
    assert_eq!(
        got.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
        ids(&["c", "a"])
    );
}

/// 请求了配置里没有的 id → 跳过（调用方计入缺席），不 panic、不占位。
/// **变异锁**：把 `filter_map` 换成「找不到就塞个默认 ServerConfig」→ 长度断言转红：
/// 那个空壳节点会带着空地址进临时核，量出一个属于「不存在的节点」的 -1。
#[test]
fn requested_servers_skip_unknown_ids() {
    let got = requested_server_configs(&cfg_with_servers(), &ids(&["a", "ghost", "b"]));
    assert_eq!(
        got.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
        ids(&["a", "b"])
    );
}

/// 配置形态损坏 → 空 vec（不 panic）。
#[test]
fn requested_servers_tolerate_malformed_config() {
    assert!(requested_server_configs(&json!({}), &ids(&["a"])).is_empty());
    assert!(requested_server_configs(&json!({ "servers": 1 }), &ids(&["a"])).is_empty());
}

/// 🔵 **调用点守卫**：临时核腿必须挂在「主核**未**运行」这条分支上，且**在单飞闸之后**。
///
/// # 这条钉的两件事
///
/// 1. **分支条件**：旧代码是 `!running || mixed_port == 0 → clean error`。把临时核腿挂错条件
///    （比如挂在 `mixed_port == 0` 上）会让它在**主核正跑着**的时候起第二个核 —— 两个核同时握
///    同一批 WG/WARP peer，正是 上游 G1 双会话事故的形态；
/// 2. **闸序**：临时核会起真进程 + 占 N 个回环端口。单飞闸若在它之后抢，跨窗口连点就能同时起两个
///    临时核（两批端口、两份同名配置互相覆盖）。
///
/// 牙：① 丢失未持有主核的判据 ② 把 `SpeedTestGuard::acquire()` 挪到临时核腿之后
/// ③ 删掉临时核腿调用 —— 均转红。
#[test]
fn temp_core_leg_is_gated_on_main_core_absent_and_after_the_single_flight_latch() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "async fn run_manual_speed_test(",
    );
    let gate = body
        .find("if !measuring_main {")
        .expect("临时核腿必须**只**在主核未运行时进（主核在跑时起第二个核 = 双会话事故）");
    let call = body
        .find("run_temp_core_speed_test(")
        .expect("临时核腿必须真被调用——不调等于这条能力不存在");
    assert!(gate < call, "序必须是「判主核未跑 → 起临时核」");
    // 测量主体只有共享入口一个调用方，且在抢到单飞闸之后：否则跨窗口连点能同时起两个临时核。
    let command = compact_production_fn("pub(crate) async fn run_runtime_speed_test(");
    assert!(
        command.find("SpeedTestGuard::acquire(").unwrap()
            < command.find("run_manual_speed_test(").unwrap()
    );
    // 调用被格式化成多行后，入参改在去空白的函数体上钉：本轮的取消句柄必须真的传进去。
    let compact: String = body.chars().filter(|ch| !ch.is_whitespace()).collect();
    assert!(
        compact.contains(
            "run_temp_core_speed_test(emit,state,&config,server_ids,run_id,cancel,done,)"
        ),
        "临时核腿的入参须是本次请求的配置、节点集、运行号与取消句柄"
    );
}

#[test]
fn observed_speed_test_requires_the_same_owner_generation_and_epoch() {
    let expected = ObservedSpeedTest {
        generation: 9,
        epoch: "tunnel-epoch".into(),
        current_only: true,
    };
    assert!(expected.matches_owner(9, Some("tunnel-epoch")));
    assert!(!expected.matches_owner(10, Some("tunnel-epoch")));
    assert!(!expected.matches_owner(9, Some("replacement")));
    assert!(!expected.matches_owner(9, None));
}

/// 🔵 **调用点守卫**：临时核腿的让位基准 `gen0` 必须在 await **之前**捕获，且判据用
/// [`is_temp_core_superseded`] 的**全部三条腿**（`gen` / `running` / `starting`）。
///
/// # 为什么是源码扫描
///
/// `TempCoreSession::run` 的让位语义已由 `runtime::speedtest` 的注入式测试全覆盖 —— 但那些测试注入的是
/// **现成的** `superseded` 闭包。把命令层的 `gen0` 挪到 `.await` 之后（= 跟自己比）、或把判据换成主核
/// 池路径那个 `is_superseded`（第二条腿是 `!running`，方向相反 ⇒ 主核起来时**恒不让位**）、或漏传
/// `st.starting`，那批测试一条都不会红。这正是本仓「逻辑在、接线不在」的形态。
///
/// 牙：① `gen0` 挪到 `TempCoreSession::run(` 之后 ② 判据换成 `is_superseded(` ③ 把 `st.running`
/// 或 `st.starting` 换成字面 `false` ④ 闭包里另起一个 `let gen0` 遮蔽外层 —— 均转红。
#[test]
fn temp_core_leg_captures_generation_before_awaiting_and_yields_to_a_running_core() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "async fn run_temp_core_speed_test(",
    );
    // 🔴 锚点带**函数体缩进**（4 空格）——只找裸字符串挡不住「把 `let gen0` 整行挪进 `superseded`
    // 闭包体内」这一手：那样它文本上仍在 `TempCoreSession::run(` 之前，位置断言照样绿，而语义已经变成
    // 「每次询问都现取一次基准跟自己比」⇒ 世代腿恒假、临时核在主核起来时不再让路。实测该变异能存活，
    // 故判据必须是**词法作用域**（4 空格 = 函数体；闭包体内是 8 空格）。
    let gen0 = body
        .find("\n    let gen0 = proxy.core_generation();")
        .expect(
            "临时核腿必须在**函数体**（而非 superseded 闭包体内）捕获让位基准 gen0：\
                 挪进闭包 = 每次现取跟自己比，世代腿恒假 ⇒ 主核起来时临时核不让路（双会话）",
        );
    assert!(
        !body.contains("\n        let gen0 = proxy.core_generation();"),
        "gen0 出现在闭包体缩进上 ⇒ 基准是现取的，让位判据的世代腿形同虚设"
    );
    // 🔴 收紧后的负锚仍可绕：闭包体内写 `let gen0 = { proxy.core_generation() };`
    // 等**非逐字**变体即可遮蔽外层 gen0，而上面那条逐字负断言不命中。故直接钉「全函数体内
    // `let gen0` 只许出现一次」——遮蔽必须引入第二处绑定，无论写法如何。
    assert_eq!(
        body.matches("let gen0").count(),
        1,
        "函数体内只许有**一处** `let gen0` 绑定：第二处（含 `let gen0 = {{ … }};` 这类非逐字变体）\
             会遮蔽外层基准 ⇒ 世代腿变成跟自己比，恒假"
    );
    let run = body
        .find("TempCoreSession::run(")
        .expect("临时核腿必须经 TempCoreSession::run 收口（收尾纪律在其中）");
    assert!(
        gen0 < run,
        "gen0 必须在 await（TempCoreSession::run）**之前**捕获：之后取等于跟自己比，判据恒假"
    );
    assert!(
        body.contains(
            "is_temp_core_superseded(proxy.core_generation(), gen0, st.running, st.starting)"
        ),
        "让位判据必须是**临时核那一版**且三条腿齐全：`running`/`starting` 与主核路径的 `!running` \
             方向相反；漏掉 `st.starting` ⇒ 「start 已开始、核尚未就绪」那整段启动期两条腿双盲"
    );
}

/// 🔵 **调用点守卫**：「核在跑但缺混合端口」这条半态的文案**不得说「核未运行」**。
///
/// 那句话与事实相反（核正跑着，缺的是端口），会把用户支去点「连接」——而他已经连着，排查方向整个
/// 偏掉。两条腿（`!running` → 临时核；`running && local_proxy.is_none()` → 本条）必须给各自的文案。
///
/// α 批（2026-09-25）：判据从 `mixed_port == 0` 换成「没有可用的本机 http 代理入站」—— Android
/// 不发 mixed 入站、`mixed_port` 恒 0，旧判据让 Android 上每次测速都报端口缺失。文案随之从「混合端口」
/// 改成「本地代理端口」（Android 上缺的是 `probe-proxy-in`，说「混合端口」是指错对象）。
///
/// 牙：把文案改回「核未运行，无法测速」→ 转红。
#[test]
fn missing_mixed_port_error_does_not_claim_the_core_is_down() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "async fn run_manual_speed_test(",
    );
    let branch = body
        .find("if measuring_main && local_proxy.is_none() && observed_pool.is_none() {")
        .expect("半态腿锚点消失，守卫已失去判据");
    // 该分支到下一条早退之间的文案。
    let tail = &body[branch..];
    let msg_end = tail.find("\n    }").unwrap_or(tail.len());
    let msg = &tail[..msg_end];
    assert!(
        !msg.contains("核未运行"),
        "核**在跑**、缺的是本地代理端口：说「核未运行」会把用户支去点已经连着的「连接」"
    );
    assert!(
        msg.contains("本地代理端口"),
        "文案须点明真实缺失项（本地代理端口），否则用户无从判断该做什么"
    );
}

/// 🔴 **调用点守卫**：主核**正在启动**时，入口必须当场 clean error，绝不放行到临时核腿。
///
/// # 缺陷长相（本轮 BLOCKER）
///
/// `ProxyRuntime::start` 的顺序是 `start_inflight+1`（`starting` 的源）→ **stale 清扫（真机可达数秒）**
/// → `bump_generation` → spawn → 就绪门。这整段里 `running` 恒 false，而世代可能已经 bump 完
/// ⇒ 本次测速取的 `gen0` 就是新世代 ⇒ 入口条件（`!status.running`）与让位判据的前两条腿**同时**
/// 看不见正在启动的主核。用户点「连接」后紧接点测速（或托盘/另一窗口点——UI 灰态拦不住跨窗）就是
/// **确定性**命中：起临时核 ⇒ ① 与启动中的主核同 peer 双会话踢线；② 临时核端口只排除
/// control/http/mixed，会抢走主核刚解析、尚未 bind 的 api/update-in/probe 池口 ⇒ 主核 FATAL
/// address-in-use（用户看到的是「连接失败」）。
///
/// 入口这道是**快路径**（用户立刻拿到「核正在启动」而不是等一轮空转）；真正扛竞态的是让位判据的
/// 第三条腿，二者各锁各的，缺一不可。
///
/// 牙：① 删掉 `status.starting` 那道闸 ② 把它挪到临时核腿调用之后 → 均转红。
#[test]
fn starting_main_core_is_treated_as_occupied_before_the_temp_core_leg() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "async fn run_manual_speed_test(",
    );
    let gate = body.find("if status.starting").expect(
        "主核正在启动必须在入口当场挡住：那整段里 running=false 且世代可能已 bump 完，\
             `!status.running` 这个入口条件根本看不见它",
    );
    let call = body
        .find("run_temp_core_speed_test(")
        .expect("临时核腿必须真被调用——不调等于这条能力不存在");
    assert!(
        gate < call,
        "starting 闸必须在临时核腿**之前**：在后 = 临时核已经起来了才发现主核在启动"
    );
    assert!(
        body.contains("CODE_CORE_STARTING"),
        "须走专属结构化错误码（与「已有测速在飞」分开：那是等几秒重试，这是等连接完成后走主核池）"
    );
}

/// 端口排除集取材：**配置形态坏了也必须保住端口**。
///
/// `from_value::<UserConfig>` 对任何一个**无关**字段的形态错误都整体失败（这里让 `servers` 不是
/// 数组）。旧写法 `.unwrap_or_default()` 在那条腿上静默把排除集退化成「默认 control + http/mixed=0」
/// —— 恰好丢掉这段代码存在的唯一理由：临时核于是可能占住主核随后要 bind 的口，用户表现为
/// 「测完速就连不上」，而日志里一个字都没有。
///
/// **变异锁**：退回 `.unwrap_or_default()` → 第二组断言（坏配置仍读到 7890/8080）转红。
#[test]
fn port_exclusions_survive_a_malformed_config() {
    let good = json!({ "mixedPort": 7890, "httpPort": 8080, "servers": [] });
    let c = user_config_for_temp_core(&good);
    assert_eq!((c.mixed_port, c.http_port), (Some(7890), Some(8080)));

    // typed 解析必失败（servers 不是数组），端口字段本身仍是好的 → 必须照样排除。
    let broken = json!({
        "mixedPort": 7890,
        "httpPort": 8080,
        "servers": "oops",
        "subscriptions": [{ "id": "sub-a", "proxyBindInterface": "eth-sub" }],
        "networkInterfaces": { "proxy": "eth-global", "direct": "eth-direct" },
    });
    assert!(
        serde_json::from_value::<UserConfig>(broken.clone()).is_err(),
        "本用例的前提是 typed 解析确实失败；前提没了，下面的断言就不再检验退化腿"
    );
    let c = user_config_for_temp_core(&broken);
    assert_eq!(
        (c.mixed_port, c.http_port),
        (Some(7890), Some(8080)),
        "解析失败时端口必须从原始 JSON 兜回来，否则临时核会占住主核要 bind 的口"
    );
    assert_eq!(
        c.subscriptions[0].proxy_bind_interface.as_deref(),
        Some("eth-sub")
    );
    assert_eq!(
        c.network_interfaces
            .as_ref()
            .and_then(|policy| policy.proxy.as_deref()),
        Some("eth-global"),
        "解析失败时显式网卡策略也不能静默丢失，否则停核测速会换出口"
    );

    // 端口字段本身也坏（字符串）→ 无从兜，如实 None（不猜、不编）。
    let c = user_config_for_temp_core(&json!({ "mixedPort": "7890", "servers": "oops" }));
    assert_eq!((c.mixed_port, c.http_port), (None, None));
}

/// 🔴 临时核日志级别**跟随用户档**，与主核同一求值（用户档 + 隐私模式地板 `warn`）。
///
/// # 这条门盯的是什么
///
/// 改前非诊断档一律压 `warn`，于是「用户设 info、主核就是 info、临时核却是 warn」——同一个配置字段
/// 两种解释，而 `info` 那几类连接行正是判「核停在哪一步」的材料。2026-08-02「全是 -1」那次之所以
/// 无从复盘，就是磁盘上零核侧证据。
///
/// **变异锁**：
/// - 退回 `match { "debug" | "trace" => lv, _ => "warn" }` → `info` 那条当场转红（这条门在本批改动
///   之前就是红的）；
/// - 把 `effective(privacy)` 换成 `effective(false)`（或干脆不接隐私轴）→ 隐私那三条转红（隐私模式
///   下核会开始记连接明细，正是隐私开关要从源头掐掉的东西）；
/// - 把 `trace` 并进 `LogLevel` 的 serde 解析（它不在五档枚举里）→ 落到默认 `info`，第二条转红。
#[test]
fn temp_core_log_level_follows_the_user_level_with_privacy_floor() {
    // 非隐私：原样跟随用户那一档，**不再**压成 warn。
    assert_eq!(
        temp_core_log_level(&json!({ "logLevel": "info" }), false),
        "info"
    );
    assert_eq!(
        temp_core_log_level(&json!({ "logLevel": "debug" }), false),
        "debug"
    );
    // `trace` 不在本仓 `LogLevel` 五档里（那是 sing-box 侧七档词汇），必须单独放行、不得折成 debug
    // 或掉回默认 info —— 用户拨到 trace 正是为了复现最难的那类问题。
    assert_eq!(
        temp_core_log_level(&json!({ "logLevel": "trace" }), false),
        "trace"
    );
    assert_eq!(
        temp_core_log_level(&json!({ "logLevel": "error" }), false),
        "error"
    );
    // 缺省 / 非法值 → `LogLevel` 的 `#[default]` = info（与主核 `log_axes_from_config` 逐字同义）。
    assert_eq!(temp_core_log_level(&json!({}), false), "info");
    assert_eq!(
        temp_core_log_level(&json!({ "logLevel": "bogus" }), false),
        "info"
    );

    // 隐私模式：地板抬到 warn（info/debug/trace 才记连接明细），已在 warn 以上的原样不动。
    assert_eq!(
        temp_core_log_level(&json!({ "logLevel": "info" }), true),
        "warn"
    );
    assert_eq!(
        temp_core_log_level(&json!({ "logLevel": "debug" }), true),
        "warn"
    );
    assert_eq!(
        temp_core_log_level(&json!({ "logLevel": "trace" }), true),
        "warn"
    );
    assert_eq!(
        temp_core_log_level(&json!({ "logLevel": "error" }), true),
        "error"
    );
}

/// 零可测文案：**请求集里没有 TS 节点就不许提 Tailscale**。
///
/// **变异锁**：把 TS 那句改回无条件附加 → 第二条断言转红。零可测的真实原因（构造失败 / naive 缺
/// cronet / 节点已删）一个字没提，却把用户支去查一个他根本没有的 Tailscale 问题。
#[test]
fn none_testable_message_mentions_tailscale_only_when_a_ts_node_was_requested() {
    let with_ts = temp_core_none_testable_message(3, 1, true);
    assert!(with_ts.contains("Tailscale 节点须先连接主核后测"));
    assert!(with_ts.contains("3 个节点") && with_ts.contains("1 个节点不可用"));

    let without_ts = temp_core_none_testable_message(2, 2, false);
    assert!(
        !without_ts.contains("Tailscale"),
        "请求集无 TS 节点却提 Tailscale = 答非所问，把用户支去查一个不存在的问题"
    );
    assert!(without_ts.contains("2 个节点不可用"), "缺席计数不得丢");
}

/// 🔵 **调用点守卫**：临时核必须拿到**排除了用户 control/http/mixed 口**的端口分配。
///
/// 不排除 ⇒ 临时核可能占住主核随后要 bind 的口 ⇒ 用户测完速再点连接就起不来，表现为「测速把代理
/// 搞坏了」，归因极难。这条在本机无法行为验证（要真 bind），故用结构守卫。
///
/// 牙：把 `PortExclusions::for_primary_api(...)` 换成 `PortExclusions::default()` → 转红。
#[test]
fn temp_core_leg_excludes_user_configured_ports_from_allocation() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "async fn run_temp_core_speed_test(",
    );
    assert!(
        body.contains("PortExclusions::for_primary_api(")
            && body.contains("control_api_port(&user_config)")
            && body.contains("user_config.http_port")
            && body.contains("user_config.mixed_port"),
        "临时核端口必须排除用户配置的 control/http/mixed 口，否则主核随后 bind 撞口起不来"
    );
}

/// 🔵 **调用点守卫**：临时核腿的三条出口都必须是**诚实信封**（零可测 / 让位 / 起核失败 → 失败信封）。
///
/// 成功信封 + 零进度事件 ⇒ 前端 `NodesScreen` 的 `testing` 灰态永不复位（测速按钮永久 disabled 到
/// 组件重挂载）。这是本文件反复钉的同一条纪律。
///
/// 牙：把任一分支改成 `ApiResponse::ok(...)` → 转红。
#[test]
fn temp_core_leg_fails_closed_on_every_zero_measurement_path() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "async fn run_temp_core_speed_test(",
    );
    assert!(
        body.contains("CODE_TEMP_CORE_NONE_TESTABLE"),
        "零可测（全 tailscale / 全构造失败）必须走失败信封 + 专属 code"
    );
    assert!(
        body.contains("TempCoreOutcome::Superseded => ApiResponse::err_with_code("),
        "让位（一个节点都没测）必须走失败信封，否则前端拿到成功信封 + 零事件 → 按钮永久卡灰"
    );
    assert!(
        body.contains("TempCoreOutcome::Failed(e) => ApiResponse::err_with_code(e,"),
        "起核/就绪失败必须走失败信封，且原文冒泡（吞成通用文案会让用户无从排查）"
    );
    // 🔴 规模超限必须发**自己的**码。并进 `CODE_TEMP_CORE_FAILED` 编得过、上面那条断言照绿，
    // 而前端把该码无条件映射成 `nodes.speedTestInterrupted`（「测速中断」）⇒ 用户看到的与
    // 「核起不来超时」逐字相同，会朝网络/端口排查，真因却是本轮 naive 太多。
    //
    // ⚠️ **射程登记（T1-R1 分批之后）**：这条腿在生产路径上**已不可达** —— 规划器
    // （`runtime::speedtest::plan_temp_core_batches`）保证每一批的就绪预算至多 ≈11.9s，
    // 永远碰不到 60s 那条拒绝上限（门 `planned_batches_never_trip_the_oversize_refusal`）。
    // 本断言守的是「万一规划器被绕过或回归，那条自曝腿仍然发得出自己的码」，**不是**一条活路径。
    // 读到这里不要以为用户还会看到这个码。
    assert!(
        body.contains("TempCoreOutcome::Oversized(e) => ApiResponse::err_with_code(e,")
            && body.contains("CODE_TEMP_CORE_OVERSIZED"),
        "规模超限必须走独立错误码：与就绪超时共用一个码 ⇒ 前端只能说同一句「测速中断」，\
         而两者的修法南辕北辙（少选 naive 节点 vs 查网络/端口）"
    );
    assert!(
        body.contains("\"tsNotReady\": plan.tailscale"),
        "临时核测不了的 Tailscale 节点必须如实缺席回报，绝不伪造 -1"
    );
}

/// 🔵 **调用点守卫**：临时核腿与主核路径**共用同一个测量口径**（`measure_via_local_proxy`）。
///
/// 两条腿各写一份计时 ⇒ 两边的数值不可比（一边 warm-TTFB、一边含冷握手），而 UI 把它们显示在**同一个
/// 延迟徽标**里 —— 用户会以为「连上之后延迟变了」。
#[test]
fn temp_core_leg_reuses_the_shared_warm_ttfb_measurement() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "async fn run_temp_core_speed_test(",
    );
    assert!(
        body.contains(
            "measure_via_local_proxy(port, None, &url, ConnectProbe::Foreground, &|_| {})"
        ),
        "临时核腿必须复用与主核路径同一个 warm-TTFB 测量（各写一份 ⇒ 同一个徽标里混着两种口径）"
    );
}

/// 🔵 **调用点守卫**：波前预筛第二腿必须**真接线到池路径**（测方法体 ≠ 测接线）。
///
/// # 为什么必须是源码扫描
///
/// 上面那批 `partition_pool` / `partition_ts_not_ready` / `ts_node_ready` 单测全是**注入式**的：
/// 它们喂现成的 `ts_pending` 集合与 `ready` 闭包。把命令层那句 `partition_ts_not_ready(...)` 删掉、
/// 改传 `&BTreeSet::new()`，**那批测试一条都不会红** —— 预筛整个死掉，TS 未就绪节点照旧被测出直连
/// 数值，而 gate 全绿。这正是本仓「假绿」的经典形态，故补这条结构守卫。
///
/// 牙：删掉 `partition_ts_not_ready(` 调用 / 把 `&ts_pending` 换成空集字面量 / 把预筛挪到
/// `run_pool_speed_test` 之后 → 转红。
#[test]
fn pool_leg_wires_ts_prefilter_before_running_the_pool() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "async fn run_manual_speed_test(",
    );
    let compact: String = body.chars().filter(|ch| !ch.is_whitespace()).collect();

    let prefilter = compact
        .find("partition_ts_not_ready(&requested,&tailscale_ids,")
        .expect("池路径必须**现场**算 TS 未就绪集（取材面=本次请求集×config 里的 tailscale 节点）");
    let ready_probe = compact
        .find("ts_node_ready(ts_event(id).as_ref())")
        .expect("就绪判据必须读 TS 状态**活态**，而非任何静态/缓存假设");
    for source in [
        "None=>state.mesh().ts_status_event(id)",
        "Some(proxy.tailscale_status_snapshot().await.statuses)",
    ] {
        assert!(
            compact.find(source).is_some_and(|at| at < ready_probe),
            "本进程起的核读 mesh 末帧，接管的会话读运行中的核：{source}"
        );
    }
    let run = compact
        .find(
            "run_pool_speed_test(app,&proxy,&targets,&requested,&url,\
             configured_concurrency(&config,Platform::current()),&prefilter,run_id",
        )
        .expect("预筛结果必须作为入参传进池编排——不传等于算了不用");
    assert!(
        prefilter < run && ready_probe < run,
        "预筛必须在**起测之前**完成：发出去再筛，节点早就被 select+measure 过了"
    );
}

/// 🔵 **调用点守卫**：波前预筛**第三腿（dirty）**必须真接线到池路径（测方法体 ≠ 测接线）。
///
/// # 为什么必须是源码扫描
///
/// 上面那批 `partition_dirty` 单测是**注入式**的：喂现成的两张连接摘要表。
/// 把命令层那句 `partition_dirty(...)` 删掉、`prefilter.dirty` 改传 `&BTreeSet::new()`，
/// **那批测试一条都不会红** —— 预筛整个死掉，已编辑未生效的节点照旧被测出旧参数出口的失真值，而
/// gate 全绿。同 TS 腿那条守卫的形态。
///
/// 牙：① 删掉 `partition_dirty(` 调用 ② 把「新」一侧从 `connection_fingerprints`（ConfigManager
/// 最新 config 的完整连接摘要）换成运行核镜像 ③ 把「旧」一侧的已加载完整连接摘要换成别的
/// ④ 把预筛挪到 `run_pool_speed_test` 之后 —— 均转红。
#[test]
fn pool_leg_wires_dirty_prefilter_before_running_the_pool() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "async fn run_manual_speed_test(",
    );
    let compact: String = body.chars().filter(|ch| !ch.is_whitespace()).collect();

    assert!(
            compact.contains("letconnection_fingerprints=crate::runtime::node_fingerprints::measurement_table_json(&config);"),
            "「新」一侧必须取自 ConfigManager 最新 config（运行核 config 镜像在订阅自动刷新路径上滞后 ⇒ 漏判 dirty）"
        );
    assert!(compact.contains("letsaved=matchstate.config().current(){"));
    assert!(compact.contains("letconfig=matchstate.config().current(){"));
    assert!(
        compact.contains(
            "letrunning_fingerprints=ifobserved{connection_fingerprints.clone()}\
             else{proxy.speed_measurement_fingerprints()};"
        ),
        "只有接管的 iOS 会话没有起核摘要；其余一律与起核完整连接摘要比对"
    );
    let prefilter = compact
        .find("partition_dirty(&requested,&running_fingerprints,&connection_fingerprints)")
        .expect(
            "池路径必须现场算 dirty 集：「旧」= 起核完整连接摘要，「新」= 当前配置完整连接摘要",
        );
    let run = compact
        .find(
            "run_pool_speed_test(app,&proxy,&targets,&requested,&url,\
             configured_concurrency(&config,Platform::current()),&prefilter,run_id",
        )
        .expect("预筛结果必须作为入参传进池编排——不传等于算了不用");
    assert!(
        prefilter < run,
        "预筛必须在**起测之前**完成：发出去再筛，节点早就被 select+measure 过了"
    );
    assert!(
        body.contains("dirty: &dirty_pending,"),
        "算出来的 dirty 集必须真的装进 PoolPrefilter（装空集 = 预筛死掉但单测全绿）"
    );
}

/// 🔵 **调用点守卫**：分区函数必须真的**消费**注入的两个预筛集，且缺席节点如实回报。
///
/// 牙：把 `prefilter.dirty` / `prefilter.ts_pending` 任一换成 `&BTreeSet::new()`、或把
/// `tsNotReady` / `dirty` 从响应里换回 `[]` 字面量 → 转红。
#[test]
fn pool_runner_consumes_prefilters_and_reports_them() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "async fn run_pool_speed_test(",
    );

    assert!(
        body.contains("prefilter.dirty,") && body.contains("prefilter.ts_pending,"),
        "分区必须消费**注入的**两个预筛集（换成空集 = 预筛死掉但单测全绿）"
    );
    assert!(
        body.contains("\"tsNotReady\": ts_not_ready"),
        "缺席列表必须如实回报给前端（写死 [] = 谎报「全测过了」，toast 的缺席计数归零）"
    );
    assert!(
        body.contains("\"dirty\": dirty"),
        "已编辑未生效的缺席列表必须如实回报（写死 [] = 谎报「这些节点测过了」）"
    );
    assert!(
        body.contains("zero_testable_envelope(not_in_pool.len(), dirty.len(), &ts_reasons)"),
        "零可测分流必须把三类缺席**都**喂进去：少喂一类，那类的专属 code 与文案永远发不出来"
    );
    assert!(
        body.contains("prefilter.ts_reasons.get(id)"),
        "TS 那一类必须喂**成因**而不是计数 —— 只喂计数就退回本轮缺陷：\
             「未登录」与「已登录但隧道未就绪」被折叠成同一句，用户照着去登录是白做工"
    );
}

/// 🔵 **调用点守卫**：回退腿的 TS 就绪门必须挡在**测量之前**。
///
/// 回退腿唯一真测的就是活跃出口。它若是未就绪 TS 节点，核已让位直连 ⇒ 经混合口量到的是**直连** RTT。
/// 这个门放在 `drive_fallback_measure` 之后就等于没门：值已经量出来并写进 results 了。
///
/// 牙：删掉该早退 / 把它挪到 `drive_fallback_measure(` 之后 → 转红。
#[test]
fn fallback_leg_gates_unready_tailscale_exit_before_measuring() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/speedtest.rs"),
        "async fn run_manual_speed_test(",
    );

    let gate = body
        .find("tailscale_ids.contains(&active)")
        .expect("回退腿必须先判活跃出口是不是 TS 节点（非 TS 节点不该被这道门误伤）");
    let measure = body
        .find("drive_fallback_measure(")
        .expect("回退腿必须经 drive_fallback_measure 收口");
    assert!(
        gate < measure,
        "TS 就绪门在测量**之后** = 形同虚设：直连 RTT 已经被记到那个连不通的 TS 节点名下了"
    );
}

#[test]
fn skipped_manual_targets_preserve_native_results_and_retry_scope() {
    let classified = [
        (
            CODE_NONE_IN_POOL,
            ids(&["new"]),
            ids(&["edited"]),
            ids(&["ts"]),
        ),
        (CODE_PROBE_POOL_UNWIRED, ids(&["other"]), vec![], vec![]),
        (CODE_NO_ACTIVE_EXIT, ids(&["other"]), vec![], vec![]),
        (CODE_TS_NOT_READY, ids(&["other"]), vec![], ids(&["ts"])),
    ];
    let context = json!({"runId": "9", "requestId": "9", "mainGeneration": 21, "startTime": 300});
    for (code, not_in_pool, dirty, ts_not_ready) in classified {
        let native = ids(&["native-ready", "native-next"]);
        let requested = not_in_pool
            .iter()
            .chain(&native)
            .chain(&dirty)
            .chain(&ts_not_ready)
            .cloned()
            .collect::<Vec<_>>();
        let skipped = |has_native_targets| {
            skipped_manual_response(
                ApiResponse::err_with_code("original prefilter error", code),
                has_native_targets,
                "9",
                Some(&context),
                &not_in_pool,
                &dirty,
                &ts_not_ready,
            )
        };
        let mut response = skipped(false);
        let mut done = None;
        merge_native_round(
            &mut response,
            &mut done,
            &not_in_pool,
            &[],
            &BTreeMap::new(),
            &[],
            None,
        );
        assert!(!response.success);
        assert!(response.data.is_none());
        assert_eq!(response.code.as_deref(), Some(code));
        assert_eq!(response.error.as_deref(), Some("original prefilter error"));
        assert!(done.is_none());

        for received in 0..=native.len() {
            let results = native[..received]
                .iter()
                .map(|id| (id.clone(), 27))
                .collect();
            let pending = &native[received..];
            let mut response = skipped(true);
            merge_native_round(
                &mut response,
                &mut done,
                &requested,
                &native,
                &results,
                pending,
                None,
            );
            let outcome = if pending.is_empty() {
                "completed"
            } else {
                "interrupted"
            };
            assert!(response.success);
            assert!(response.code.is_none());
            assert!(response.error.is_none());
            assert_eq!(
                response.data,
                Some(json!({
                    "runId": "9", "measurementContext": context, "results": results, "outcome": outcome,
                    "nativePending": pending, "notInPool": not_in_pool, "dirty": dirty, "tsNotReady": ts_not_ready,
                }))
            );
            let mut terminal = json!({"runId": "9", "measurementContext": context, "tested": received,
                "ok": received, "total": native.len(), "serverIds": native, "pending": pending, "outcome": outcome});
            if !pending.is_empty() {
                terminal["reason"] = json!("native_pending");
            }
            assert_eq!(done.take(), Some(terminal));
        }
    }
}

#[test]
fn mixed_speed_test_preserves_manual_failure_and_interrupt_reason() {
    let native = ids(&["native-ready", "native-next"]);
    let mut progress = json!({"tested": 2, "ok": 1, "total": 2});
    add_native_counts(&mut progress, (1, native.len()));
    assert_eq!(progress, json!({"tested": 3, "ok": 2, "total": 4}));
    let requested = ids(&[
        "native-ready",
        "manual-failed",
        "manual-skipped",
        "manual-next",
        "native-next",
    ]);
    let mut response = ApiResponse::ok(json!({
        "runId": "10", "outcome": "interrupted", "results": {"manual-failed": -1},
        "notInPool": ["manual-skipped"],
    }));
    let mut done = Some(
        json!({"runId": "10", "outcome": "interrupted", "reason": "superseded",
        "tested": 1, "ok": 0, "serverIds": ["manual-failed", "manual-next"], "pending": ["manual-next"], "total": 2}),
    );
    merge_native_round(
        &mut response,
        &mut done,
        &requested,
        &native,
        &BTreeMap::from([("native-ready".into(), 27)]),
        &native[1..],
        None,
    );
    assert_eq!(
        response.data.unwrap(),
        json!({"runId": "10", "outcome": "interrupted",
        "results": {"manual-failed": -1, "native-ready": 27}, "nativePending": ["native-next"],
        "notInPool": ["manual-skipped"]})
    );
    assert_eq!(
        done.unwrap(),
        json!({"runId": "10", "outcome": "interrupted", "reason": "superseded",
        "tested": 2, "ok": 1, "total": 4, "pending": ["manual-next", "native-next"],
        "serverIds": ["native-ready", "manual-failed", "manual-next", "native-next"]})
    );
}

#[test]
fn run_identity_is_monotonic_string_and_tag_preserves_existing_event_fields() {
    let sequence = AtomicU64::new(9_007_199_254_740_991);
    let first = next_speed_test_run_id(&sequence).unwrap();
    let second = next_speed_test_run_id(&sequence).unwrap();
    assert_eq!(first, "9007199254740992");
    assert_eq!(second, "9007199254740993");
    for (event, payload) in [
        (
            EVENT_SPEED_TEST_RESULT,
            json!({"serverId":"fixture", "latency":-1}),
        ),
        (
            EVENT_SPEED_TEST_PROGRESS,
            json!({"tested":1, "ok":0, "total":2}),
        ),
        (
            crate::events::channel::EVENT_SPEED_TEST_DONE,
            json!({"outcome":"interrupted", "tested":1, "total":2, "serverIds":["fixture","pending"], "pending":["pending"]}),
        ),
    ] {
        let tagged = speed_test_run_payload(payload.clone(), &first);
        assert_eq!(tagged["runId"], first, "{event}");
        for (key, value) in payload.as_object().unwrap() {
            assert_eq!(&tagged[key], value, "{event}:{key}");
        }
    }
    assert!(next_speed_test_run_id(&AtomicU64::new(u64::MAX)).is_none());
}

// ══════════════════════════════════════════════════════════════════════════
// 预热（GET1）的处理规则：返回值必须过检查，响应体须在计时前排干净。
// 两个回退常量的**两种取值**各有一条：严格取值经生产入口 `measure_warm_ttfb`（即常量本身），
// 旧行为取值经 `measure_warm_ttfb_with` 显式传 `false`。把常量改回 `false`（= 丢弃 GET1 的返回值）
// → 严格那几条转红。
// ══════════════════════════════════════════════════════════════════════════

/// 按脚本逐次应答 `get()` 的假隧道；`get()` 与 `drain_body()` 的调用次数暴露到函数外。
struct ScriptTunnel {
    replies: Vec<Result<u16, TunnelError>>,
    drain: Result<(), TunnelError>,
    gets: Arc<std::sync::atomic::AtomicUsize>,
    drains: Arc<std::sync::atomic::AtomicUsize>,
}

/// `(get 次数, drain 次数)` 的观测面。
type TunnelCalls = (
    Arc<std::sync::atomic::AtomicUsize>,
    Arc<std::sync::atomic::AtomicUsize>,
);

fn script_tunnel(
    replies: &[Result<u16, TunnelError>],
    drain: Result<(), TunnelError>,
) -> (ScriptTunnel, TunnelCalls) {
    let calls: TunnelCalls = Default::default();
    let tunnel = ScriptTunnel {
        replies: replies.to_vec(),
        drain,
        gets: Arc::clone(&calls.0),
        drains: Arc::clone(&calls.1),
    };
    (tunnel, calls)
}

impl WarmTunnel for ScriptTunnel {
    async fn get(&mut self) -> Result<u16, TunnelError> {
        let n = self.gets.fetch_add(1, Ordering::SeqCst);
        self.replies[n]
    }

    async fn drain_body(&mut self) -> Result<(), TunnelError> {
        self.drains.fetch_add(1, Ordering::SeqCst);
        self.drain
    }
}

fn failure(phase: FailPhase, kind: FailKind) -> Measured {
    Err(MeasureFailure::new(phase, kind))
}

/// GET1 传输错（而 GET2 本会 2xx）：失败、阶段为预热、成因为传输错，且 `get()` 恰好一次。
#[tokio::test]
async fn warmup_transport_error_fails_the_node_without_a_second_get() {
    let (cold, reuse) = budgets();
    let (tunnel, (gets, _)) = script_tunnel(&[Err(TunnelError::Transport), Ok(204)], Ok(()));
    let out = measure_warm_ttfb(cold, reuse, async { Ok(tunnel) }).await;
    assert_eq!(out, failure(FailPhase::Warmup, FailKind::Transport));
    assert_eq!(gets.load(Ordering::SeqCst), 1, "预热失败后不得再发 GET2");
}

/// GET1 非 2xx（而 GET2 本会 2xx）：失败、阶段为预热、成因为状态码并附该码，`get()` 恰好一次。
#[tokio::test]
async fn warmup_non_2xx_fails_the_node_with_its_status_code() {
    let (cold, reuse) = budgets();
    let (tunnel, (gets, _)) = script_tunnel(&[Ok(403), Ok(204)], Ok(()));
    let out = measure_warm_ttfb(cold, reuse, async { Ok(tunnel) }).await;
    assert_eq!(out, failure(FailPhase::Warmup, FailKind::HttpStatus(403)));
    assert_eq!(gets.load(Ordering::SeqCst), 1, "预热失败后不得再发 GET2");
}

/// 预热检查取「沿用旧行为」：GET1 的传输错与非 2xx 都被丢弃，GET2 照发并出值。
#[tokio::test]
async fn legacy_warmup_setting_discards_the_first_get_result() {
    let (cold, reuse) = budgets();
    for first in [Err(TunnelError::Transport), Ok(403)] {
        let (tunnel, (gets, drains)) = script_tunnel(&[first, Ok(204)], Ok(()));
        let out = measure_warm_ttfb_with(false, true, cold, reuse, async { Ok(tunnel) }).await;
        assert!(
            out.is_ok(),
            "旧行为：GET1 {first:?} 不阻止出值，实得 {out:?}"
        );
        assert_eq!(gets.load(Ordering::SeqCst), 2, "旧行为：GET2 照发");
        assert_eq!(
            drains.load(Ordering::SeqCst),
            usize::from(first.is_ok()),
            "没拿到响应头的那次没有响应体可排"
        );
    }
}

/// 预热响应体排不干净（连接不可复用）：失败、阶段为预热、成因为被拒，且不发 GET2。
#[tokio::test]
async fn warmup_body_that_cannot_be_drained_fails_the_node() {
    let (cold, reuse) = budgets();
    let (tunnel, (gets, drains)) =
        script_tunnel(&[Ok(200), Ok(200)], Err(TunnelError::NotReusable));
    let out = measure_warm_ttfb(cold, reuse, async { Ok(tunnel) }).await;
    assert_eq!(out, failure(FailPhase::Warmup, FailKind::Rejected));
    assert_eq!(drains.load(Ordering::SeqCst), 1);
    assert_eq!(
        gets.load(Ordering::SeqCst),
        1,
        "连接不可复用时不得再发 GET2"
    );
}

/// 响应体消费取「沿用旧行为」：根本不去排，GET2 照发并出值。
#[tokio::test]
async fn legacy_body_setting_never_drains() {
    let (cold, reuse) = budgets();
    let (tunnel, (gets, drains)) =
        script_tunnel(&[Ok(200), Ok(200)], Err(TunnelError::NotReusable));
    let out = measure_warm_ttfb_with(true, false, cold, reuse, async { Ok(tunnel) }).await;
    assert!(out.is_ok(), "旧行为：不排响应体，实得 {out:?}");
    assert_eq!(drains.load(Ordering::SeqCst), 0);
    assert_eq!(gets.load(Ordering::SeqCst), 2);
}

/// 排响应体的耗时计入冷段：它卡住时在冷预算处判预热超时，不顺延到复用段。
#[tokio::test(start_paused = true)]
async fn draining_the_warmup_body_spends_the_cold_budget() {
    struct StuckDrain;
    impl WarmTunnel for StuckDrain {
        async fn get(&mut self) -> Result<u16, TunnelError> {
            Ok(200)
        }
        async fn drain_body(&mut self) -> Result<(), TunnelError> {
            std::future::pending().await
        }
    }
    let (cold, reuse) = budgets();
    let t0 = Instant::now();
    let out = measure_warm_ttfb(cold, reuse, async { Ok(StuckDrain) }).await;
    assert_eq!(out, failure(FailPhase::Warmup, FailKind::Timeout));
    assert_eq!(t0.elapsed(), cold);
}

/// 冷段超时卡在**建隧道**那一步时，阶段记为建链（与卡在预热分开）。
#[tokio::test(start_paused = true)]
async fn a_cold_timeout_while_opening_is_reported_as_connect() {
    let (cold, reuse) = budgets();
    let t0 = Instant::now();
    let out = measure_warm_ttfb(cold, reuse, async {
        tokio::time::sleep(Duration::from_secs(7)).await;
        Ok(FakeTunnel::new(&[0, 0]))
    })
    .await;
    assert_eq!(out, failure(FailPhase::Connect, FailKind::Timeout));
    assert_eq!(t0.elapsed(), cold, "不可达节点的耗时恰为冷预算");
}

/// GET2 的三种失败：阶段都是计时，成因各自正确。超时那一种见
/// `the_reuse_phase_has_its_own_smaller_budget`。
#[tokio::test]
async fn measure_phase_failures_carry_their_cause() {
    let (cold, reuse) = budgets();
    for (second, kind) in [
        (Ok(503), FailKind::HttpStatus(503)),
        (Err(TunnelError::Transport), FailKind::Transport),
    ] {
        let (tunnel, (gets, _)) = script_tunnel(&[Ok(204), second], Ok(()));
        let out = measure_warm_ttfb(cold, reuse, async { Ok(tunnel) }).await;
        assert_eq!(out, failure(FailPhase::Measure, kind));
        assert_eq!(gets.load(Ordering::SeqCst), 2);
    }
}

/// 失败结果不带毫秒数：`latency` 恒为 -1，载荷里除阶段与成因外没有任何耗时。
#[test]
fn a_failed_result_carries_cause_but_no_milliseconds() {
    let payload = speed_test_result_payload(
        "n",
        &failure(FailPhase::Warmup, FailKind::HttpStatus(403)),
        Some(4),
    );
    assert_eq!(
        payload,
        json!({
            "serverId": "n",
            "latency": -1,
            "status": "failed",
            "failure": { "phase": "warmup", "kind": "http_status", "httpStatus": 403 },
            "identity": { "networkEpoch": 4 },
        })
    );
    let timed_out = speed_test_result_payload("n", &Err(TIMED_OUT), None);
    assert_eq!(
        timed_out["failure"],
        json!({ "phase": "measure", "kind": "timeout" }),
        "非状态码成因不带 httpStatus"
    );
    let ok = speed_test_result_payload("n", &Ok(120), None);
    assert_eq!(ok["latency"], json!(120));
    assert_eq!(ok["status"], json!("ok"));
    assert!(ok.get("failure").is_none());
}

// ══════════════════════════════════════════════════════════════════════════
// 身份块、序号与流的形态（经生产同一个盖章出口 `RunEvents::sink` 收集事件）。
// ══════════════════════════════════════════════════════════════════════════

const IDENTITY_KEYS: [&str; 14] = [
    "run",
    "seq",
    "origin",
    "scope",
    "path",
    "metric",
    "urlDigest",
    "context",
    "instance",
    "configDigest",
    "coreBinarySha256",
    "nodeFingerprint",
    "networkEpoch",
    "measuredAt",
];

fn request(origin: SpeedTestOrigin, path: MeasurePath, targets: &[&str]) -> SpeedTestRequest {
    SpeedTestRequest {
        origin,
        targets: ids(targets),
        scope: None,
        path,
        url: DEFAULT_SPEED_TEST_URL.to_string(),
    }
}

fn main_instance() -> CoreInstance {
    CoreInstance::Main {
        generation: 7,
        start_time: Some(100),
    }
}

fn pool_events(origin: SpeedTestOrigin) -> RunEvents {
    RunEvents::new(
        "41",
        &request(origin, MeasurePath::Candidate, &["a", "b", "c"]),
        main_instance(),
        Some("cfg-digest".to_string()),
        fp_map(&[("a", "fp-a"), ("b", "fp-b"), ("c", "fp-c")]),
        None,
    )
    .with_connection_fingerprints(fp_map(&[("a", "fp-a"), ("b", "fp-b"), ("c", "fp-c")]))
}

/// 跑一轮三节点的池路径，事件经盖章出口收集。
async fn collect_pool_round(events: &mut RunEvents) -> Vec<(String, Value)> {
    let mut collected: Vec<(String, Value)> = Vec::new();
    drive_pool_slots(
        &three_nodes(),
        2,
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| Some(5),
        |_, _| async { true },
        plain(|port| async move {
            if port == 10000 {
                Err(TIMED_OUT)
            } else {
                Ok(120_u32)
            }
        }),
        &mut events.sink(|ev: &str, payload: Value| collected.push((ev.to_string(), payload))),
        &[10000, 10001],
        &Readback::off(),
    )
    .await;
    collected
}

fn result_events(collected: &[(String, Value)]) -> Vec<&Value> {
    collected
        .iter()
        .filter(|(ev, _)| ev == EVENT_SPEED_TEST_RESULT)
        .map(|(_, p)| p)
        .collect()
}

fn assert_identity_complete(payload: &Value) {
    let identity = payload["identity"]
        .as_object()
        .unwrap_or_else(|| panic!("逐节点结果必须带身份块：{payload}"));
    for key in IDENTITY_KEYS {
        assert!(identity.contains_key(key), "身份块缺 {key}：{payload}");
    }
    assert_eq!(identity.len(), IDENTITY_KEYS.len(), "身份块多出未登记的键");
    assert_eq!(identity["metric"], json!("warm_ttfb_v1"));
    assert!(identity["measuredAt"].as_u64().is_some_and(|ms| ms > 0));
}

/// 池路径：每条逐节点结果都带齐身份块，标 `connected` / `candidate`，手动运行顶层有 `runId`。
#[tokio::test]
async fn pool_results_carry_a_complete_connected_identity() {
    let digest = "a".repeat(64);
    let mut events =
        pool_events(SpeedTestOrigin::Manual).with_core_binary_sha256(Some(digest.clone()));
    let collected = collect_pool_round(&mut events).await;
    let results = result_events(&collected);
    assert_eq!(results.len(), 3);
    for payload in results {
        assert_identity_complete(payload);
        let identity = &payload["identity"];
        assert_eq!(payload["runId"], json!("41"), "手动运行顶层带 runId");
        assert_eq!(identity["run"], json!("41"));
        assert_eq!(identity["origin"], json!("manual"));
        assert_eq!(identity["path"], json!("candidate"));
        assert_eq!(identity["context"], json!("connected"));
        assert_eq!(
            identity["instance"],
            json!({ "kind": "main", "generation": 7, "startTime": 100 })
        );
        assert_eq!(identity["configDigest"], json!("cfg-digest"));
        assert_eq!(identity["coreBinarySha256"], json!(digest));
        assert_eq!(identity["networkEpoch"], json!(5));
        let id = payload["serverId"].as_str().unwrap();
        assert_eq!(identity["nodeFingerprint"], json!(format!("fp-{id}")));
        assert_eq!(
            identity["urlDigest"],
            json!(polaris_updater::sha256_hex(
                DEFAULT_SPEED_TEST_URL.as_bytes()
            )),
            "只出摘要"
        );
        assert!(
            !payload.to_string().contains("gstatic"),
            "事件里不得出现测速 URL 原文"
        );
    }
}

/// 回退腿：身份块齐全，路径记 `system`，节点指纹留空（读不到起核快照）。
#[tokio::test]
async fn fallback_result_carries_a_system_path_identity() {
    let mut events = RunEvents::new(
        "42",
        &request(
            SpeedTestOrigin::Manual,
            MeasurePath::System,
            &["srv-active"],
        ),
        main_instance(),
        None,
        BTreeMap::new(),
        None,
    );
    let mut collected: Vec<(String, Value)> = Vec::new();
    drive_fallback_measure(
        "srv-active",
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| None,
        plain_once(|| async { Ok(88_u32) }),
        &mut events.sink(|ev: &str, payload: Value| collected.push((ev.to_string(), payload))),
        &system_probe(&Readback::off()),
    )
    .await;
    let results = result_events(&collected);
    assert_eq!(results.len(), 1);
    assert_identity_complete(results[0]);
    let identity = &results[0]["identity"];
    assert_eq!(results[0]["runId"], json!("42"));
    assert_eq!(identity["path"], json!("system"));
    assert_eq!(identity["context"], json!("connected"));
    assert_eq!(identity["nodeFingerprint"], Value::Null);
    assert_eq!(identity["networkEpoch"], Value::Null, "未知就是 null");
    assert_eq!(
        identity["coreBinarySha256"],
        Value::Null,
        "未知核摘要就是 null"
    );
}

/// 出口伴测只入账，节点页仍能读到完整身份与延迟。
#[test]
fn companion_result_records_identity_without_an_event() {
    let ledger = Box::leak(Box::new(MeasurementLedger::new()));
    let fingerprints = BTreeMap::from([("srv".to_owned(), "running-node".to_owned())]);
    let connections = crate::runtime::node_fingerprints::MeasurementConnections {
        main: BTreeMap::from([("srv".to_owned(), "running-connection".to_owned())]),
        temp: BTreeMap::new(),
    };
    let digest = "a".repeat(64);
    let mut events = RunEvents::new(
        "43",
        &request(SpeedTestOrigin::Companion, MeasurePath::System, &["srv"]),
        main_instance(),
        Some("cfg-digest".to_string()),
        fingerprints.clone(),
        None,
    )
    .with_core_binary_sha256(Some(digest.clone()))
    .with_connection_fingerprints(connections.main.clone())
    .with_ledger(ledger);
    let result = companion_result("srv", 66, Some(2), &system_probe(&Readback::off()), None);
    assert!(events
        .stamp(EVENT_SPEED_TEST_RESULT, MeasurementEvent::Result(result))
        .is_none());
    let context = crate::runtime::measurement_ledger::ReadContext {
        pool_graph: None,
        ios_measurement_epoch: None,
        core_binary_sha256: Some(Some(&digest)),
        main_generation: Some(7),
        fingerprints: &fingerprints,
        main_connections: &connections.main,
        network_epoch: Some(2),
        url_digest: &events.identity.url_digest,
        now_ms: crate::runtime::subscription_scheduler::now_ms(),
        foreground_epoch: None,
        freshness_cap_ms: &|_, _| 1000,
    };
    let rows = ledger.display_rows(&context, Some("cfg-digest"), &connections);
    let row = &rows["srv"]["system"];
    assert_eq!(row["state"], "success");
    assert_eq!(row["latency"], 66);
    let identity = row["identity"].as_object().unwrap();
    for key in IDENTITY_KEYS {
        assert_eq!(
            identity.contains_key(key),
            key != "nodeFingerprint",
            "{key}"
        );
    }
    assert_eq!(identity.len(), IDENTITY_KEYS.len() + 1);
    assert_eq!(identity["run"], "43");
    assert_eq!(identity["seq"], 1);
    assert_eq!(identity["origin"], "companion");
    assert_eq!(identity["path"], "system");
    assert_eq!(identity["context"], "connected");
    assert_eq!(
        identity["instance"],
        json!({ "kind": "main", "generation": 7, "startTime": 100 })
    );
    assert_eq!(identity["networkEpoch"], 2);
    assert_eq!(identity["configDigest"], "cfg-digest");
    assert_eq!(identity["coreBinarySha256"], digest);
    assert_eq!(identity["metric"], "warm_ttfb_v1");
    assert_eq!(identity["urlDigest"], context.url_digest);
    assert!(identity["measuredAt"].as_u64().is_some_and(|ms| ms > 0));
    assert_eq!(
        identity["nodeFingerprintDigest"],
        polaris_updater::sha256_hex(b"running-node")
    );
    assert_eq!(identity["connectionDigest"], "running-connection");
}

/// 非手动来源只发逐节点结果：进度与终态被盖章出口丢弃，结果顶层不带 `runId`。
#[tokio::test]
async fn non_manual_runs_emit_results_only() {
    let mut events = pool_events(SpeedTestOrigin::Schedule);
    let collected = collect_pool_round(&mut events).await;
    assert_eq!(collected.len(), 3, "只该有三条逐节点结果：{collected:?}");
    for (event, payload) in &collected {
        assert_eq!(event, EVENT_SPEED_TEST_RESULT);
        assert!(payload.get("runId").is_none());
        assert_eq!(payload["identity"]["run"], json!("41"));
        assert_eq!(payload["identity"]["origin"], json!("schedule"));
    }
}

/// 既有字段不变：去掉本次新增的可选键后，三类事件的载荷与改动前逐字相同。
#[tokio::test]
async fn existing_event_fields_are_unchanged_under_the_new_keys() {
    let mut events = pool_events(SpeedTestOrigin::Manual);
    let collected = collect_pool_round(&mut events).await;
    let legacy: Vec<(String, Value)> = collected
        .into_iter()
        .map(|(event, mut payload)| {
            let object = payload.as_object_mut().unwrap();
            if event == EVENT_SPEED_TEST_DONE {
                assert_eq!(object.remove("ok"), Some(json!(1)));
            }
            for added in ["identity", "status", "failure", "seq", "binding"] {
                object.remove(added);
            }
            (event, payload)
        })
        .collect();
    let event = |name: &str, payload: Value| (name.to_string(), payload);
    assert_eq!(
        legacy,
        vec![
            // 槽 0（a）立刻失败，槽 1（b）出值；逐节点一对 result + progress。
            event(
                EVENT_SPEED_TEST_RESULT,
                json!({"serverId":"a","latency":-1,"runId":"41"})
            ),
            event(
                EVENT_SPEED_TEST_PROGRESS,
                json!({"tested":1,"ok":0,"total":3,"runId":"41"})
            ),
            event(
                EVENT_SPEED_TEST_RESULT,
                json!({"serverId":"b","latency":120,"runId":"41"})
            ),
            event(
                EVENT_SPEED_TEST_PROGRESS,
                json!({"tested":2,"ok":1,"total":3,"runId":"41"})
            ),
            event(
                EVENT_SPEED_TEST_RESULT,
                json!({"serverId":"c","latency":-1,"runId":"41"})
            ),
            event(
                EVENT_SPEED_TEST_PROGRESS,
                json!({"tested":3,"ok":1,"total":3,"runId":"41"})
            ),
            event(
                EVENT_SPEED_TEST_DONE,
                json!({"outcome":"completed","tested":3,"total":3,
                    "serverIds":["a","b","c"],"pending":[],"runId":"41"})
            ),
        ]
    );
}

fn seq_of(event: &str, payload: &Value) -> u64 {
    let seq = if event == EVENT_SPEED_TEST_RESULT {
        &payload["identity"]["seq"]
    } else {
        &payload["seq"]
    };
    seq.as_u64()
        .unwrap_or_else(|| panic!("{event} 缺序号：{payload}"))
}

/// 序号：一轮内全部事件严格递增，终态带的就是实际最后一个；终态之后不再有事件。
#[tokio::test]
async fn sequence_numbers_increase_strictly_and_the_terminal_event_is_last() {
    let mut events = pool_events(SpeedTestOrigin::Manual);
    let collected = collect_pool_round(&mut events).await;
    let seqs: Vec<u64> = collected.iter().map(|(ev, p)| seq_of(ev, p)).collect();
    assert_eq!(seqs, (1..=7).collect::<Vec<u64>>(), "三类事件共用一个计数");
    let (last_event, last_payload) = collected.last().unwrap();
    assert_eq!(last_event, EVENT_SPEED_TEST_DONE);
    assert_eq!(seq_of(last_event, last_payload), 7);
    for late in [
        EVENT_SPEED_TEST_PROGRESS,
        EVENT_SPEED_TEST_RESULT,
        EVENT_SPEED_TEST_DONE,
    ] {
        assert!(
            events
                .stamp(
                    late,
                    MeasurementEvent::Other(json!({"serverId":"a","latency":1}))
                )
                .is_none(),
            "终态之后 {late} 不得再发"
        );
    }
}

// ══════════════════════════════════════════════════════════════════════════
// 取消、收口、抢占、网络代次。
// ══════════════════════════════════════════════════════════════════════════

/// 永不返回的测量任务；析构时计数（证明任务真的结束了，而不只是被请求中止）。
struct CountsDrop(Arc<std::sync::atomic::AtomicUsize>);
impl Drop for CountsDrop {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// 取消：不等在飞测量走完，终态成因为「被取消」；未出值的节点缺席（没有 -1）；
/// 终态发出那一刻在飞任务已全部析构；终态之后没有事件。
#[tokio::test(start_paused = true)]
async fn cancel_ends_the_round_promptly_with_no_fake_failures() {
    let cancel = SpeedTestCancel::default();
    let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let dropped = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let dropped_at_done = Arc::new(std::sync::atomic::AtomicUsize::new(usize::MAX));
    let occupied = Mutex::new(BTreeSet::new());
    let published = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // b、c 上一轮的旧值：停止之后界面读到的仍应是它们。
    let ledger: &'static MeasurementLedger = leaked_ledger();
    let mut earlier = pool_events(SpeedTestOrigin::Manual).with_ledger(ledger);
    for (id, latency) in [("b", 240), ("c", 250)] {
        earlier
            .sink(|_: &str, _: Value| {})
            .result(NodeResult::new(id, &Ok(latency), None, None));
    }
    let mut events = pool_events(SpeedTestOrigin::Manual).with_ledger(ledger);
    let mut collected: Vec<(String, Value)> = Vec::new();
    let t0 = Instant::now();

    let nodes = three_nodes();
    let run = async {
        drive_pool_slots(
            &nodes,
            2,
            &superseded_at(0),
            &cancel,
            &|| None,
            |slot, tag| {
                let (occupied, dropped, cancel) = (&occupied, &dropped, &cancel);
                async move {
                    if tag == DIRECT_TAG {
                        if cancel.reason().is_some() {
                            assert_eq!(dropped.load(Ordering::SeqCst), 3);
                        }
                        occupied.lock().unwrap().remove(&slot);
                    } else {
                        occupied.lock().unwrap().insert(slot);
                    }
                    true
                }
            },
            plain(|_| {
                let guard = CountsDrop(Arc::clone(&dropped));
                let started = Arc::clone(&started);
                async move {
                    let _guard = guard;
                    if started.fetch_add(1, Ordering::SeqCst) == 0 {
                        return Ok(120_u32); // a 在取消之前出值
                    }
                    std::future::pending::<Measured>().await // b 与补进来的 c 永不返回
                }
            }),
            &mut events.sink(|ev: &str, payload: Value| {
                if ev == EVENT_SPEED_TEST_DONE {
                    dropped_at_done.store(dropped.load(Ordering::SeqCst), Ordering::SeqCst);
                    assert!(occupied.lock().unwrap().is_empty(), "动过的槽都已归还");
                }
                if ev == EVENT_SPEED_TEST_RESULT {
                    published.fetch_add(1, Ordering::SeqCst);
                }
                collected.push((ev.to_string(), payload));
            }),
            &[10000, 10001],
            &Readback::off(),
        )
        .await
    };
    let trigger = async {
        // 等 a 的结果已发布、b 与 c 已在飞，再取消。
        while started.load(Ordering::SeqCst) < 3 || published.load(Ordering::SeqCst) < 1 {
            tokio::task::yield_now().await;
        }
        cancel.cancel(InterruptReason::Cancelled);
    };
    let ((results, outcome), ()) = tokio::join!(run, trigger);

    assert_eq!(outcome, "interrupted");
    assert_eq!(
        t0.elapsed(),
        Duration::ZERO,
        "取消不得等任何计时器：在飞测量的 6s / 10s 一毫秒都没走"
    );
    assert_eq!(
        results.keys().collect::<Vec<_>>(),
        ["a"],
        "未出值的节点缺席"
    );
    assert_eq!(
        crate::commands::speedtest::round_results_json(&results)["a"],
        json!(120),
        "结果里没有 -1"
    );
    assert_eq!(
        dropped_at_done.load(Ordering::SeqCst),
        3,
        "终态发出时，三个测量任务（含两个永不返回的）都已析构"
    );
    drop(events);
    let (last_event, done) = collected.last().unwrap();
    assert_eq!(last_event, EVENT_SPEED_TEST_DONE, "终态之后没有事件");
    assert_eq!(done["reason"], json!("cancelled"));
    assert_eq!(done["pending"], json!(["b", "c"]));
    let published = result_events(&collected);
    assert_eq!(published.len(), 1);

    let fingerprints = fp_map(&[("a", "fp-a"), ("b", "fp-b"), ("c", "fp-c")]);
    let connections = crate::runtime::node_fingerprints::MeasurementConnections {
        main: fingerprints.clone(),
        temp: BTreeMap::new(),
    };
    let identity = &published[0]["identity"];
    let context = crate::runtime::measurement_ledger::ReadContext {
        pool_graph: None,
        ios_measurement_epoch: None,
        core_binary_sha256: None,
        main_generation: Some(7),
        fingerprints: &fingerprints,
        main_connections: &connections.main,
        network_epoch: None,
        url_digest: identity["urlDigest"].as_str().unwrap(),
        now_ms: identity["measuredAt"].as_u64().unwrap(),
        foreground_epoch: None,
        freshness_cap_ms: &|_, _| 60_000,
    };
    let rows = ledger.display_rows(&context, Some("cfg-digest"), &connections);
    for (id, latency) in [("a", 120), ("b", 240), ("c", 250)] {
        assert_eq!(rows[id]["candidate"]["state"], "success", "{id}");
        assert_eq!(rows[id]["candidate"]["latency"], latency, "{id}");
    }
}

/// 取消句柄：成因只认第一次；`cancelled()` 对已取消的句柄立即返回。
#[tokio::test]
async fn cancel_handle_keeps_its_first_reason() {
    let cancel = SpeedTestCancel::default();
    assert_eq!(cancel.reason(), None);
    cancel.cancel(InterruptReason::Preempted);
    cancel.cancel(InterruptReason::Cancelled);
    assert_eq!(cancel.reason(), Some(InterruptReason::Preempted));
    assert_eq!(cancel.clone().cancelled().await, InterruptReason::Preempted);
}

/// 回退腿同样与取消竞速：在飞测量永不返回时，取消命中即以「被取消」收尾，节点缺席。
#[tokio::test]
async fn fallback_cancel_omits_the_node() {
    let cancel = SpeedTestCancel::default();
    cancel.cancel(InterruptReason::Cancelled);
    let mut collected: Vec<(String, Value)> = Vec::new();
    let (results, outcome) = drive_fallback_measure(
        "srv-active",
        &superseded_at(0),
        &cancel,
        &|| None,
        plain_once(std::future::pending::<Measured>),
        &mut |ev: &str, payload: Value| collected.push((ev.to_string(), payload)),
        &system_probe(&Readback::off()),
    )
    .await;
    assert_eq!(outcome, "interrupted");
    assert!(results.is_empty());
    let done = sole_done_payload(&collected);
    assert_eq!(done["reason"], json!("cancelled"));
    assert_eq!(done["pending"], json!(["srv-active"]));
    assert_eq!(collected.len(), 1, "只有终态，没有逐节点事件");
}

/// 抢占：低优先级一轮持闸时手动请求到来 → 前者以「被抢占」收尾并释放，后者**随后**才拿到闸；
/// 同级与更低的请求立即得到「忙」。
#[tokio::test]
async fn a_manual_request_preempts_a_lower_priority_run_and_waits_for_it() {
    let gate = SpeedTestGate::new();
    let order = Mutex::new(Vec::<&str>::new());
    let low = gate
        .acquire(SpeedTestOrigin::Failover)
        .await
        .expect("闸空应可占用");
    assert!(
        gate.acquire(SpeedTestOrigin::Failover).await.is_none(),
        "同级请求立即得到「忙」"
    );
    assert!(
        gate.acquire(SpeedTestOrigin::Schedule).await.is_none(),
        "更低的请求立即得到「忙」"
    );
    assert_eq!(low.cancel().reason(), None, "被拒的请求不得取消持有者");

    let mut collected: Vec<(String, Value)> = Vec::new();
    let nodes = three_nodes();
    let low_run = async {
        // 持闸的一轮：测量永不返回，只能靠被抢占收口。
        let (_, outcome) = drive_pool_slots(
            &nodes,
            2,
            &superseded_at(0),
            low.cancel(),
            &|| None,
            |_, tag| {
                let order = &order;
                async move {
                    if tag == DIRECT_TAG {
                        tokio::task::yield_now().await;
                        order.lock().unwrap().push("slot released");
                    }
                    true
                }
            },
            plain(|_| std::future::pending::<Measured>()),
            &mut |ev: &str, payload: Value| collected.push((ev.to_string(), payload)),
            &[10000, 10001],
            &Readback::off(),
        )
        .await;
        order.lock().unwrap().push("low finished");
        drop(low);
        outcome
    };
    let high = async {
        let guard = gate.acquire(SpeedTestOrigin::Manual).await;
        order.lock().unwrap().push("high admitted");
        guard
    };
    let (outcome, high_guard) = tokio::join!(low_run, high);

    assert_eq!(outcome, "interrupted");
    assert_eq!(sole_done_payload(&collected)["reason"], json!("preempted"));
    assert!(collected
        .iter()
        .all(|(ev, _)| ev != EVENT_SPEED_TEST_RESULT));
    assert_eq!(
        *order.lock().unwrap(),
        [
            "slot released",
            "slot released",
            "low finished",
            "high admitted"
        ],
        "请求方必须等被抢占的一轮收口之后才开始"
    );
    let high_guard = high_guard.expect("被抢占的一轮释放后，手动请求必须拿到闸");
    assert!(
        gate.acquire(SpeedTestOrigin::Manual).await.is_none(),
        "手动对手动仍是「忙」"
    );
    assert_eq!(high_guard.cancel().reason(), None, "同级请求不得取消持有者");
}

/// 用户停止：只停运行号对得上的那一轮。没登记的（周期、自动切换）、已经结束的、以及随后开始的下一轮
/// 都不受影响。
#[tokio::test]
async fn stop_reaches_only_the_manual_run_it_names() {
    let gate = SpeedTestGate::new();
    for origin in [SpeedTestOrigin::Schedule, SpeedTestOrigin::Failover] {
        let guard = gate.acquire(origin).await.unwrap();
        assert!(!gate.stop("1") && gate.stoppable_run().is_none());
        assert_eq!(guard.cancel().reason(), None);
    }
    let first = gate.acquire(SpeedTestOrigin::Manual).await.unwrap();
    first.allow_stop("1");
    assert_eq!(gate.stoppable_run().as_deref(), Some("1"));
    assert!(!gate.stop("2"));
    assert_eq!(first.cancel().reason(), None);
    assert!(gate.stop("1"));
    assert_eq!(first.cancel().reason(), Some(InterruptReason::Cancelled));
    drop(first);
    assert!(!gate.stop("1"), "这一轮已经结束");

    let next = gate.acquire(SpeedTestOrigin::Manual).await.unwrap();
    assert!(!gate.stop("1"), "晚到的停止碰不到还没登记的下一轮");
    next.allow_stop("2");
    assert!(!gate.stop("1"), "也碰不到已经登记的下一轮");
    assert_eq!(next.cancel().reason(), None);
}

#[test]
fn native_speed_test_click_only_cancels_the_captured_manual_run() {
    let gate = SpeedTestGate::new();
    let replace = |origin, run: Option<&str>| {
        let cancel = SpeedTestCancel::default();
        *gate.holder.lock().unwrap() = Some(GateHolder {
            origin,
            cancel: cancel.clone(),
            stoppable_run: run.map(str::to_owned),
        });
        cancel
    };
    assert_eq!(
        finish_native_speed_test_click(&gate, gate.stoppable_run()),
        NativeSpeedTestClick::Start
    );
    for origin in [SpeedTestOrigin::Schedule, SpeedTestOrigin::Failover] {
        let automated = replace(origin, None);
        assert_eq!(
            finish_native_speed_test_click(&gate, gate.stoppable_run()),
            NativeSpeedTestClick::Start
        );
        assert_eq!(automated.reason(), None);
    }
    let original = replace(SpeedTestOrigin::Manual, Some("original"));
    let observed = gate.stoppable_run();
    let replacement = replace(SpeedTestOrigin::Manual, Some("replacement"));
    assert_eq!(
        finish_native_speed_test_click(&gate, observed),
        NativeSpeedTestClick::StopHandled
    );
    assert_eq!(original.reason(), None);
    assert_eq!(replacement.reason(), None);
    assert_eq!(
        finish_native_speed_test_click(&gate, gate.stoppable_run()),
        NativeSpeedTestClick::StopHandled
    );
    assert_eq!(replacement.reason(), Some(InterruptReason::Cancelled));
}

#[test]
fn native_speed_test_uses_the_existing_gate_before_the_measurement_command() {
    use crate::commands::guard_scan::top_level_fn_body;
    let command = crate_code("commands/speedtest.rs");
    let click = top_level_fn_body(&command, "pub(crate) fn handle_native_speed_test_click(");
    assert!(click.contains("SPEED_TEST_GATE.stoppable_run()"));
    assert!(click.contains("finish_native_speed_test_click(&SPEED_TEST_GATE, observed)"));
    let page_stop = top_level_fn_body(&command, "pub(crate) fn stop_speed_test(");
    assert!(page_stop.contains("SPEED_TEST_GATE.stop(run_id)"));
    let source = crate_code("slint_extras/tray.rs");
    let speed = crate::commands::guard_scan::impl_method_body(&source, "    fn speed_test(");
    let stop = speed.find("handle_native_speed_test_click()").unwrap();
    let early = speed.find("NativeSpeedTestClick::StopHandled").unwrap();
    let run = speed.find("run_runtime_speed_test(").unwrap();
    assert!(stop < early && early < run);
    assert!(speed[early..run].contains("return;"));
}

/// 停止之后的回执：已测出的照常带回；没走到测量的失败信封折成「中断、零结果」；没停过的原样返回。
#[test]
fn a_stopped_round_is_never_reported_as_an_error() {
    let failed = || ApiResponse::err_with_code("not ready", CODE_TEMP_CORE_FAILED);
    let cancelled = Some(InterruptReason::Cancelled);
    let stopped = stopped_response(failed(), cancelled, "7");
    assert!(stopped.success && stopped.code.is_none());
    assert_eq!(
        stopped.data,
        Some(json!({"runId":"7","outcome":"interrupted","results":{},
            "notInPool":[],"tsNotReady":[],"reason":"cancelled"}))
    );
    let partial = ApiResponse::ok(json!({"runId":"7","outcome":"interrupted","results":{"a":120}}));
    let data = stopped_response(partial, cancelled, "7").data.unwrap();
    assert_eq!(data["results"], json!({"a":120}));
    assert_eq!(data["reason"], "cancelled");
    let untouched = stopped_response(failed(), None, "7");
    assert!(!untouched.success);
    assert_eq!(untouched.code.as_deref(), Some(CODE_TEMP_CORE_FAILED));
}

/// 优先级次序：手动 > 故障切换 > 周期计划。
#[test]
fn origin_priority_is_manual_over_failover_over_schedule() {
    assert!(SpeedTestOrigin::Manual.priority() > SpeedTestOrigin::Failover.priority());
    assert!(SpeedTestOrigin::Failover.priority() > SpeedTestOrigin::Schedule.priority());
}

/// 网络代次：某节点测量期间代次自增 → 只有它记为未测（缺席，不是 -1），整轮继续，
/// 其后节点的身份块带新代次。
#[tokio::test]
async fn a_network_change_voids_only_the_measurement_that_straddles_it() {
    let epoch = Arc::new(AtomicU64::new(3));
    // 一个槽：逐个测，免得另一个节点也跨过这次变化。
    let nodes = pairs(&[("a", "tag-a"), ("b", "tag-b"), ("c", "tag-c")]);
    let mut events = pool_events(SpeedTestOrigin::Manual);
    let mut collected: Vec<(String, Value)> = Vec::new();
    let first = AtomicBool::new(true);
    let (results, outcome) = drive_pool_slots(
        &nodes,
        1,
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| Some(epoch.load(Ordering::SeqCst)),
        |_, _| async { true },
        plain(|_| {
            let bump = first.swap(false, Ordering::SeqCst);
            let epoch = Arc::clone(&epoch);
            async move {
                if bump {
                    epoch.fetch_add(1, Ordering::SeqCst); // a 在飞时网络变了
                }
                Ok(120_u32)
            }
        }),
        &mut events.sink(|ev: &str, payload: Value| collected.push((ev.to_string(), payload))),
        &[10000],
        &Readback::off(),
    )
    .await;

    assert_eq!(outcome, "completed", "整轮继续，不是中断");
    assert_eq!(
        results.keys().collect::<Vec<_>>(),
        ["b", "c"],
        "跨代次的节点缺席"
    );
    let results = result_events(&collected);
    assert_eq!(results.len(), 2);
    for payload in results {
        assert_eq!(payload["identity"]["networkEpoch"], json!(4), "带新代次");
    }
    let (_, done) = collected.last().unwrap();
    assert_eq!(done["pending"], json!(["a"]), "未测的进 pending，不写 -1");
    assert!(done.get("reason").is_none());
}

/// 代次比较：只有两侧都已知且不同才算变了。
#[test]
fn network_epoch_change_needs_both_sides_known() {
    assert!(network_epoch_changed(Some(1), Some(2)));
    assert!(!network_epoch_changed(Some(1), Some(1)));
    assert!(!network_epoch_changed(None, Some(2)));
    assert!(!network_epoch_changed(Some(1), None));
    assert!(!network_epoch_changed(None, None));
}

// ══════════════════════════════════════════════════════════════════════════
// 结果的消费判据：存放键、新旧、当前性、可选点。
// ══════════════════════════════════════════════════════════════════════════

fn identity(run: u64, seq: u64) -> ResultIdentity {
    ResultIdentity {
        core_binary_sha256: None,
        run,
        seq,
        origin: SpeedTestOrigin::Manual,
        scope: None,
        path: MeasurePath::Candidate,
        url_digest: "url-1".to_string(),
        instance: main_instance(),
        config_digest: None,
        node_fingerprint: Some("fp".to_string()),
        network_epoch: Some(5),
        measured_at: 1,
        binding: None,
    }
}

const CURRENT: CurrentState<'static> = CurrentState {
    main_generation: Some(7),
    node_fingerprint: Some("fp"),
    network_epoch: Some(5),
};

/// 存放键：路径或 URL 摘要不同的结果互不覆盖；同节点同路径同 URL 是同一个键。
#[test]
fn results_are_keyed_by_node_path_url_and_metric() {
    let base = identity(1, 1);
    let key = result_key("n", &base);
    assert_eq!(key, result_key("n", &identity(9, 9)), "运行号不进键");
    assert_eq!(key.metric, "warm_ttfb_v1");
    assert_ne!(key, result_key("other", &base));
    let other_url = ResultIdentity {
        url_digest: "url-2".to_string(),
        ..base.clone()
    };
    assert_ne!(key, result_key("n", &other_url), "不同 URL 摘要互不覆盖");
    let system = ResultIdentity {
        path: MeasurePath::System,
        ..base
    };
    assert_ne!(key, result_key("n", &system), "不同路径互不覆盖");
}

/// 新旧：只接受运行号更大的；运行号相同时只接受序号更大的。
#[test]
fn only_a_newer_run_or_sequence_replaces_a_stored_result() {
    let stored = identity(5, 3);
    for (run, seq, accepted) in [
        (4, 9, false), // 旧运行号被拒
        (5, 2, false),
        (5, 3, false), // 同一条不重复接受
        (5, 4, true),
        (6, 1, true),
    ] {
        assert_eq!(
            supersedes_stored(&identity(run, seq), Some(&stored)),
            accepted,
            "run={run} seq={seq}"
        );
    }
    assert!(supersedes_stored(&identity(1, 1), None), "空位直接接受");
}

/// 当前性与可选点的表：每行改一个维度。
#[test]
fn staleness_and_selectability_table() {
    let ok: Measured = Ok(120);
    let fresh = identity(1, 1);
    assert_eq!(stale_reason(&fresh, &CURRENT), None);
    assert!(is_selectable(&ok, &fresh, &CURRENT));

    // 世代不符 / 核已不在运行 → 过期。
    for main_generation in [Some(8), None] {
        let current = CurrentState {
            main_generation,
            ..CURRENT
        };
        assert_eq!(stale_reason(&fresh, &current), Some(StaleReason::Instance));
        assert!(!is_selectable(&ok, &fresh, &current));
    }

    // 节点参数改过 / 节点已不在配置里 → 过期。
    for node_fingerprint in [Some("fp-edited"), None] {
        let current = CurrentState {
            node_fingerprint,
            ..CURRENT
        };
        assert_eq!(
            stale_reason(&fresh, &current),
            Some(StaleReason::NodeFingerprint)
        );
        assert!(!is_selectable(&ok, &fresh, &current));
    }

    // 网络代次：两侧都已知且不同 → 过期；任一方未知 → 不据此判过期。
    let moved = CurrentState {
        network_epoch: Some(6),
        ..CURRENT
    };
    assert_eq!(
        stale_reason(&fresh, &moved),
        Some(StaleReason::NetworkEpoch)
    );
    assert!(!is_selectable(&ok, &fresh, &moved));
    let unknown_now = CurrentState {
        network_epoch: None,
        ..CURRENT
    };
    assert_eq!(stale_reason(&fresh, &unknown_now), None);
    let unknown_then = ResultIdentity {
        network_epoch: None,
        ..fresh.clone()
    };
    assert_eq!(stale_reason(&unknown_then, &moved), None);
    assert!(is_selectable(&ok, &unknown_then, &moved));

    // 「未连接测量」：不按世代判过期，但永不可选。
    let disconnected = ResultIdentity {
        instance: CoreInstance::Temp,
        ..fresh.clone()
    };
    assert_eq!(stale_reason(&disconnected, &CURRENT), None);
    assert!(!is_selectable(&ok, &disconnected, &CURRENT));

    // `system` 路径永不可选。
    let system = ResultIdentity {
        path: MeasurePath::System,
        ..fresh.clone()
    };
    assert!(!is_selectable(&ok, &system, &CURRENT));

    // 失败的结果不可选。
    assert!(!is_selectable(&Err(TIMED_OUT), &fresh, &CURRENT));
}

// ══════════════════════════════════════════════════════════════════════════
// 收尾、终态与闸的次序、生产接线。
// ══════════════════════════════════════════════════════════════════════════

/// 非手动来源走完一轮：进度与终态不向外发，但**照样收尾**——汇总行出了，终态之后再来的结果被丢弃。
/// 把收尾挪回来源过滤之后 → 汇总为空、迟到的结果照发，两条断言都转红。
#[tokio::test]
async fn a_non_manual_round_still_finishes_and_summarises() {
    let mut events = pool_events(SpeedTestOrigin::Schedule);
    assert!(events.summary.is_none(), "对照：一轮开始前没有汇总");
    let collected = collect_pool_round(&mut events).await;
    assert_eq!(collected.len(), 3, "对照：三条逐节点结果确实发了");

    let line = events
        .summary
        .clone()
        .expect("终态不向外发，也必须走到汇总出口");
    assert!(
        line.starts_with(
            "speed test completed: run=41 origin=schedule context=connected outcome=completed reason=- \
             requested=3 eligible=3 succeeded=1 failed=2 errors={\"measure/timeout\": 2} skipped=[] unmeasured=0 elapsed_ms="
        ),
        "汇总行：{line}"
    );
    assert!(line.ends_with(" failed_nodes=a, c"), "汇总行：{line}");

    let late = MeasurementEvent::Result(NodeResult::new("c", &Ok(1), Some(5), None));
    assert_eq!(
        events.stamp(EVENT_SPEED_TEST_RESULT, late),
        None,
        "终态之后不再放行任何事件"
    );
}

/// 手动来源走的是同一个汇总出口，且一轮只出这一行。
#[tokio::test]
async fn a_manual_round_summarises_through_the_same_exit() {
    let mut events = pool_events(SpeedTestOrigin::Manual);
    collect_pool_round(&mut events).await;
    let line = events.summary.expect("手动一轮必须有汇总");
    assert!(
        line.starts_with(
            "speed test completed: run=41 origin=manual context=connected outcome=completed "
        ),
        "汇总行：{line}"
    );
}

/// **终态发出时单飞闸已经释放**：在终态的处理器里立刻再发起一次手动测速，必须拿到闸。
/// 把 `release_then_emit` 里的两步对调 → 处理器里拿到的是「忙」，转红。
#[tokio::test]
async fn the_gate_is_already_free_when_the_terminal_event_goes_out() {
    use futures::FutureExt;

    let gate = SpeedTestGate::new();
    let guard = gate
        .acquire(SpeedTestOrigin::Manual)
        .await
        .expect("闸空应可占用");
    assert!(
        gate.acquire(SpeedTestOrigin::Manual).await.is_none(),
        "对照：持闸期间再发起得到「忙」"
    );

    let mut seen: Vec<(Value, bool)> = Vec::new();
    release_then_emit(guard, Some(json!({"outcome": "completed"})), |done| {
        let again = gate
            .acquire(SpeedTestOrigin::Manual)
            .now_or_never()
            .flatten();
        seen.push((done, again.is_some()));
    });
    assert_eq!(seen, vec![(json!({"outcome": "completed"}), true)]);

    // 没有终态可发（腿在起测前就返回了）时，闸照样释放。
    let guard = gate
        .acquire(SpeedTestOrigin::Manual)
        .await
        .expect("上一轮已释放");
    release_then_emit(guard, None, |_| panic!("没有终态就不该发"));
    assert!(gate.acquire(SpeedTestOrigin::Manual).await.is_some());
}

/// 取一个顶层函数的函数体：先把注释与字符串内容抹掉，再切片，再去空白（调用被格式化成多行后
/// 入参仍可整段比对）。
fn compact_production_fn(signature: &str) -> String {
    let masked = polaris_source_probe::mask_comments_and_strings(
        &crate::test_support::crate_source("commands/speedtest.rs"),
    );
    crate::commands::guard_scan::top_level_fn_body(&masked, signature)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect()
}

fn occurrences(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

/// 🔵 **接线守卫**：四个生产入口各自的来源、实例、路径、取消句柄与终态出口。
///
/// 身份块与准入的行为测试喂的都是测试自己构造的运行身份与本地的闸，下面这些写错不会让它们转红：
/// 临时核腿标成主核实例（停止态结果被当成「已连接」），两处准入的来源互换（手动可被后台抢占），
/// 后台探测另起一个取消句柄（手动请求要等它自然跑完），某条腿绕过扣发直接把终态发出去。
#[test]
fn production_entries_wire_origin_instance_cancel_and_terminal() {
    let temp = compact_production_fn("async fn run_temp_core_speed_test(");
    let pool = compact_production_fn("async fn run_pool_speed_test(");
    let manual = compact_production_fn("async fn run_manual_speed_test(");
    let failover = compact_production_fn("pub(crate) async fn probe_runtime_candidates(");

    // The manual paths freeze display-only omissions before constructing the
    // executing run. Check both identities separately below; failover has no
    // display snapshot. Exact counts still catch a misplaced/extra constructor.
    for (name, body, own, constructors) in [
        ("临时核腿", &temp, "TempCoreSession::run(", 2),
        ("池路径", &pool, "zero_testable_envelope(", 2),
        ("命令入口", &manual, "plan_speed_test(", 2),
        ("后台探测", &failover, "RuntimeProbeBatch::Busy;", 1),
    ] {
        assert_eq!(
            occurrences(body, "RunEvents::new("),
            constructors,
            "{name}：切片不对"
        );
        assert_eq!(
            occurrences(body, own),
            1,
            "{name}：切片不含自己的锚点 {own}"
        );
    }

    // Omission snapshots retain the same origin/instance and configuration
    // provenance as their path; a display snapshot must not mint another run.
    for (body, displays) in [(&temp, 1), (&pool, 1), (&manual, 2)] {
        assert_eq!(occurrences(body, "let_skip_events=RunEvents::new("), 1);
        assert_eq!(occurrences(body, ".with_display_skipped("), displays);
    }
    assert!(temp.contains(
        "RunEvents::new(run_id,&skip_request,CoreInstance::Temp,None,\
         current_server_fingerprints(config),None,)"
    ));
    assert!(pool.contains(
        "RunEvents::new(run_id,&skip_request,CoreInstance::Main{\
         generation:proxy.core_generation(),start_time:proxy.status().start_time,},\
         emission_digest.clone().or_else(||proxy.ready_main_emission_digest(proxy.core_generation())),\
         targets.fingerprints.clone(),"
    ));
    assert!(manual.contains(
        "RunEvents::new(run_id,&fallback_skip_request,CoreInstance::Main{\
         generation,start_time:status.start_time,},emission_digest.clone(),BTreeMap::new(),"
    ));

    // 临时核腿：手动来源、临时核实例（不带世代与配置摘要）、取消句柄进依赖、终态扣发。
    assert!(temp.contains("origin:SpeedTestOrigin::Manual,"));
    assert!(temp.contains("RunEvents::new(run_id,&request,CoreInstance::Temp,None,"));
    assert_eq!(occurrences(&temp, "CoreInstance::Main"), 0);
    assert!(temp.contains("deps.with_cancel(cancel.clone())"));
    assert!(temp.contains("&mutevents.sink(hold_terminal(emit,done,(0,0))),"));

    // 池路径：手动来源、候选路径、主核实例取本轮的世代基准与该世代的配置摘要。
    assert!(pool.contains("origin:SpeedTestOrigin::Manual,"));
    assert!(pool.contains("path:MeasurePath::Candidate,"));
    assert!(pool.contains(
        "RunEvents::new(run_id,&request,CoreInstance::Main{generation:gen0,\
         start_time:proxy.status().start_time,},\
         emission_digest.or_else(||proxy.ready_main_emission_digest(gen0)),\
         targets.fingerprints.clone(),"
    ));
    assert_eq!(occurrences(&pool, "CoreInstance::Temp"), 0);
    assert!(pool.contains("&superseded,cancel,&||proxy.network_epoch(),"));
    assert!(pool.contains("&mutevents.sink(hold_terminal(emit,done,native_counts)),"));

    // 命令入口：以手动来源准入；回退腿走 system 路径、主核实例；三条腿的终态都在放闸之后发。
    let command = compact_production_fn("pub(crate) async fn run_runtime_speed_test(");
    let presenter = crate::commands::guard_scan::top_level_fn_body(
        &crate::test_support::crate_code("slint_host/actions.rs"),
        "pub(crate) async fn measure_nodes(",
    );
    assert_eq!(
        occurrences(&presenter, "speedtest::run_runtime_speed_test("),
        1
    );
    assert!(presenter.contains("Some(ids)"));
    assert_eq!(occurrences(&command, "SpeedTestGuard::acquire("), 1);
    assert!(command.contains("SpeedTestGuard::acquire(SpeedTestOrigin::Manual).await"));
    assert_eq!(occurrences(&manual, "SpeedTestGuard::acquire("), 0);
    assert!(command.contains("&run_id,&cancel,&mutdone,)).await;"));
    assert!(manual.contains("origin:SpeedTestOrigin::Manual,"));
    assert!(manual.contains("path:MeasurePath::of_local_inbound(local_proxy.inbound),"));
    assert!(manual.contains(
        "RunEvents::new(run_id,&request,CoreInstance::Main{generation:gen0,\
         start_time:status.start_time,},emission_digest,fingerprints,"
    ));
    assert!(manual.contains("proxy.ready_main_emission_digest(generation)"));
    assert!(manual.contains("ReadyMainTicket::ios_measurement_emission_digest"));
    assert_eq!(occurrences(&manual, "CoreInstance::Temp"), 0);
    assert!(manual.contains("&superseded,cancel,&||proxy.network_epoch(),"));
    assert!(manual.contains("context.as_ref(),cancel,done,&open_readback,)"));
    assert!(manual.contains("&mutevents.sink(hold_terminal(emit,done,native_counts)),"));
    assert_eq!(
        occurrences(&command, "release_then_emit(guard,done,"),
        1,
        "三条腿共用一个出口：先放闸再发终态"
    );
    assert_eq!(
        occurrences(&command, "emit(EVENT_SPEED_TEST_DONE,"),
        1,
        "终态只经放闸之后的那一个出口发"
    );

    // 后台探测：以故障切换来源准入，测量用的是准入时发的那个取消句柄，不向外发事件。
    assert_eq!(occurrences(&failover, "SpeedTestGuard::acquire("), 1);
    assert!(failover.contains("SpeedTestGuard::acquire(SpeedTestOrigin::Failover).await"));
    assert!(failover.contains("origin:SpeedTestOrigin::Failover,"));
    assert!(failover.contains("drive_runtime_probe(candidates,width,&superseded,guard.cancel(),"));
    assert!(failover.contains("letmutsink=events.sink(|_,_|{});"));
    assert!(failover
        .contains("&mutsink,targets.pool_ports.as_slice(),&readback,Some((scope,url,true)),)"));
    assert_eq!(occurrences(&failover, "app.emit("), 0);

    // 整份生产源码：取消句柄只在准入处新建一次，终态事件只有命令入口那一处直接发。
    let whole: String = polaris_source_probe::mask_comments_and_strings(
        &crate::test_support::crate_source("commands/speedtest.rs"),
    )
    .chars()
    .filter(|ch| !ch.is_whitespace())
    .collect();
    assert_eq!(occurrences(&whole, "SpeedTestCancel::default()"), 1);
    assert_eq!(occurrences(&whole, "emit(EVENT_SPEED_TEST_DONE,"), 1);
}

// ══════════════════════════════════════════════════════════════════════════════
//  周期一轮：准入、事件形态、冻结判据、并发与本机侧减半。
// ══════════════════════════════════════════════════════════════════════════════

use crate::events::channel::EVENT_SPEED_TEST_RESULT;

/// 周期一轮的测试台：独立的闸、运行号序列与账本，墙钟由测试拨。
struct ScheduleBench<'a> {
    gate: &'static SpeedTestGate,
    sequence: AtomicU64,
    ledger: &'static MeasurementLedger,
    abort: RoundAbort,
    clock: Arc<AtomicU64>,
    id_to_tag: BTreeMap<String, String>,
    none: BTreeSet<String>,
    ports: Vec<u16>,
    /// 读回上下文被开过几次。
    readbacks_opened: std::sync::atomic::AtomicUsize,
    pool_runtime: Option<&'a ProxyRuntime>,
    superseded: bool,
}

impl ScheduleBench<'_> {
    /// `nodes` 个在池节点（`n0`、`n1`…），`ports` 个池端口（从 10000 起）。
    fn new(nodes: usize, ports: u16) -> Self {
        Self {
            gate: Box::leak(Box::new(SpeedTestGate::new())),
            sequence: AtomicU64::new(0),
            ledger: Box::leak(Box::new(MeasurementLedger::new())),
            abort: RoundAbort::default(),
            clock: Arc::new(AtomicU64::new(1_000_000)),
            id_to_tag: (0..nodes)
                .map(|n| (format!("n{n}"), format!("tag-n{n}")))
                .collect(),
            none: BTreeSet::new(),
            ports: (0..ports).map(|k| 10_000 + k).collect(),
            readbacks_opened: std::sync::atomic::AtomicUsize::new(0),
            pool_runtime: None,
            superseded: false,
        }
    }

    fn targets(&self, nodes: usize) -> Vec<String> {
        (0..nodes).map(|n| format!("n{n}")).collect()
    }

    /// 跑一轮。`measure` 按池端口给结果；事件经盖章出口收集。
    async fn run<Sel, SelFut, Meas, MeasFut>(
        &self,
        targets: &[String],
        concurrency: usize,
        select: Sel,
        measure: Meas,
        collected: &mut Vec<(String, Value)>,
    ) -> ScheduledRound
    where
        Sel: Fn(usize, String) -> SelFut,
        SelFut: Future<Output = bool>,
        Meas: Fn(u16) -> MeasFut,
        MeasFut: Future<Output = Measured> + Send + 'static,
    {
        let clock = Arc::clone(&self.clock);
        let measure = plain(measure);
        drive_scheduled_round(
            ScheduledRoundInput {
                core_binary_sha256: None,
                targets,
                scope: "s1,s2".to_string(),
                url: DEFAULT_SPEED_TEST_URL,
                id_to_tag: &self.id_to_tag,
                dirty: &self.none,
                ts_pending: &self.none,
                pool_ports: &self.ports,
                concurrency,
                instance: main_instance(),
                config_digest: None,
                fingerprints: BTreeMap::new(),
                connection_fingerprints: BTreeMap::new(),
                skipped_fingerprints: BTreeMap::new(),
            },
            &ScheduledRoundDeps {
                gate: self.gate,
                sequence: &self.sequence,
                ledger: self.ledger,
                abort: &self.abort,
                wall_clock: &move || clock.load(Ordering::SeqCst),
                freeze_gap_ms: 15_000,
                open_readback: &|| {
                    self.readbacks_opened.fetch_add(1, Ordering::SeqCst);
                    Readback::off()
                },
                pool_runtime: self
                    .pool_runtime
                    .map(|proxy| (proxy, proxy.core_generation(), None)),
            },
            &|| self.superseded,
            &|| None,
            |slot, tag, _| select(slot, tag),
            measure,
            &mut |event, payload| collected.push((event.to_string(), payload)),
        )
        .await
    }

    fn url_digest() -> String {
        polaris_updater::sha256_hex(DEFAULT_SPEED_TEST_URL.as_bytes())
    }
}

#[tokio::test]
async fn scheduled_missing_pool_graph_retires_without_opening_readback() {
    let (proxy, _dir, _) = crate::runtime::proxy::tests::test_runtime_recording();
    for superseded in [false, true] {
        let mut bench = ScheduleBench::new(1, 1);
        bench.pool_runtime = Some(&proxy);
        bench.superseded = superseded;
        let mut events = Vec::new();
        let round = bench
            .run(
                &bench.targets(1),
                1,
                |_, _| async { panic!("must not select a slot") },
                |_| async { panic!("must not measure") },
                &mut events,
            )
            .await;
        if superseded {
            assert_eq!(ran(round).interrupted, Some(InterruptReason::Superseded));
        } else {
            assert!(matches!(round, ScheduledRound::PoolUnavailable));
        }
        assert_eq!(bench.readbacks_opened.load(Ordering::SeqCst), 0);
        assert!(events.is_empty());
    }
}

fn ran(round: ScheduledRound) -> RoundReport {
    match round {
        ScheduledRound::Ran(report) => report,
        other => panic!("这一轮应当跑过：{other:?}"),
    }
}

/// 周期一轮经生产发布口发出的事件只有逐节点结果：顶层没有 `runId`，没有进度与终态事件。
/// 顶层带 `runId` 会被前端当成一轮前台任务（弹进度提示、挡住下一次手动测速）。
/// **变异锁**：把这一轮的来源写成手动 → 本条转红。
#[tokio::test]
async fn a_scheduled_round_publishes_only_per_node_results() {
    let bench = ScheduleBench::new(3, 2);
    // 请求里另有一个不在运行核里的节点：起测前跳过，不出现在任何事件里。
    let mut targets = bench.targets(3);
    targets.push("ghost".to_string());
    let mut collected = Vec::new();
    let report = ran(bench
        .run(
            &targets,
            16,
            |_, _| async { true },
            |port| async move {
                if port == 10_000 {
                    Err(TIMED_OUT)
                } else {
                    Ok(120_u32)
                }
            },
            &mut collected,
        )
        .await);

    assert_eq!(collected.len(), 3, "三个可测节点各一条结果，别无其它事件");
    for (event, payload) in &collected {
        assert_eq!(event, EVENT_SPEED_TEST_RESULT);
        assert!(
            payload.get("runId").is_none(),
            "顶层不得带 runId：{payload}"
        );
        assert!(payload.get("measurementContext").is_none());
        assert_eq!(payload["identity"]["origin"], "schedule");
        assert_eq!(payload["identity"]["scope"], "s1,s2");
        assert_eq!(payload["identity"]["run"], "1");
    }
    assert_eq!(report.interrupted, None);
    assert_eq!(report.measured.len(), 3);
    assert_eq!(report.measured.values().filter(|ok| **ok).count(), 1);
    assert!(report.unmeasured.is_empty());
    assert_eq!(report.skipped, vec![("ghost".to_string(), "notInPool")]);
    assert_eq!(report.width, 2, "并发不超过池端口数");
    // 结果由发布口入账；被预筛跳过的节点登记了原因。
    assert_eq!(bench.ledger.len(), 3);
    assert!(bench
        .ledger
        .candidate_entry("ghost", &ScheduleBench::url_digest())
        .is_none());
    assert!(bench.gate.holder().is_none(), "收尾后闸已释放");
}

#[tokio::test]
async fn a_scheduled_connect_binding_mismatch_keeps_the_node_pending_and_preserves_history() {
    let bench = ScheduleBench::new(2, 2);
    bench.sequence.store(1, Ordering::SeqCst);
    let digest = ScheduleBench::url_digest();
    assert!(bench.ledger.record(
        "n0",
        Ok(80),
        ResultIdentity {
            url_digest: digest.clone(),
            ..identity(1, 1)
        },
    ));
    let mut collected = Vec::new();
    let report = ran(bench
        .run(
            &bench.targets(2),
            2,
            |_, _| async { true },
            |port| async move {
                if port == 10_000 {
                    Err(MeasureFailure::new(
                        FailPhase::Connect,
                        FailKind::BindingMismatch,
                    ))
                } else {
                    Ok(120)
                }
            },
            &mut collected,
        )
        .await);
    assert_eq!(report.unmeasured, ids(&["n0"]));
    assert_eq!(report.measured, BTreeMap::from([("n1".into(), true)]));
    assert_eq!(collected.len(), 1);
    assert_eq!(collected[0].1["serverId"], "n1");
    assert_eq!(
        bench
            .ledger
            .candidate_entry("n0", &digest)
            .unwrap()
            .measured,
        Ok(80)
    );
}

/// 周期一轮持闸时发起手动请求：周期一轮以「被抢占」收尾，已测部分留在账本，没测到的节点
/// 不记失败；手动请求随后拿到闸。
#[tokio::test]
async fn a_manual_request_preempts_a_scheduled_round() {
    let bench = ScheduleBench::new(2, 2);
    let targets = bench.targets(2);
    let first_result = Arc::new(Notify::new());
    let mut collected = Vec::new();
    let round = bench.run(
        &targets,
        16,
        |_, _| async { true },
        |port| {
            let first_result = Arc::clone(&first_result);
            async move {
                if port == 10_000 {
                    first_result.notify_one();
                    Ok(120_u32)
                } else {
                    std::future::pending::<Measured>().await
                }
            }
        },
        &mut collected,
    );
    let manual = async {
        first_result.notified().await;
        tokio::task::yield_now().await;
        bench.gate.acquire(SpeedTestOrigin::Manual).await
    };
    let (round, manual) = tokio::join!(round, manual);
    let report = ran(round);
    assert_eq!(report.interrupted, Some(InterruptReason::Preempted));
    assert_eq!(report.measured, BTreeMap::from([("n0".to_string(), true)]));
    assert_eq!(report.unmeasured, vec!["n1".to_string()]);
    assert!(manual.is_some(), "周期一轮收口后手动请求拿到闸");
    assert_eq!(collected.len(), 1, "被抢占的一轮同样不发终态事件");
    let digest = ScheduleBench::url_digest();
    assert!(bench.ledger.candidate_entry("n0", &digest).is_some());
    assert!(
        bench.ledger.candidate_entry("n1", &digest).is_none(),
        "没测到的节点不入账，更不记失败"
    );
}

/// 手动持闸时周期到期：返回「忙」并带占用方；不热切、不测量、不发事件、不入账。
#[tokio::test]
async fn a_scheduled_round_finds_the_gate_busy_and_measures_nothing() {
    let bench = ScheduleBench::new(2, 2);
    let manual = bench.gate.acquire(SpeedTestOrigin::Manual).await.unwrap();
    let touched = AtomicBool::new(false);
    let mut collected = Vec::new();
    let round = bench
        .run(
            &bench.targets(2),
            16,
            |_, _| {
                touched.store(true, Ordering::SeqCst);
                async { true }
            },
            |_| async { Ok(1_u32) },
            &mut collected,
        )
        .await;
    assert_eq!(round, ScheduledRound::Busy(Some(SpeedTestOrigin::Manual)));
    assert!(!touched.load(Ordering::SeqCst));
    assert!(collected.is_empty());
    assert_eq!(
        bench.readbacks_opened.load(Ordering::SeqCst),
        0,
        "没拿到闸的一轮不建读回流"
    );
    assert_eq!(bench.ledger.len(), 0, "没有任何节点被记成失败");
    assert_eq!(
        bench.sequence.load(Ordering::SeqCst),
        0,
        "被拒的一轮不领运行号"
    );
    // 对照：闸一放，同一个测试台的下一轮就开了一次。
    drop(manual);
    let ran = bench
        .run(
            &bench.targets(2),
            16,
            |_, _| async { true },
            |_| async { Ok(1_u32) },
            &mut collected,
        )
        .await;
    assert!(matches!(ran, ScheduledRound::Ran(_)));
    assert_eq!(bench.readbacks_opened.load(Ordering::SeqCst), 1);
}

/// 冻结判据：相邻两条结果的墙钟间隔 14 秒照常入账；16 秒时该条及其后全部丢弃，本轮取消，
/// 回执标「冻结」，没有任何节点被记成失败。间隔阈值取无穷大即关掉这条判据。
#[tokio::test]
async fn a_gap_between_results_over_the_threshold_discards_the_rest_as_frozen() {
    for (freeze_gap_ms, frozen) in [(15_000_u64, true), (u64::MAX, false)] {
        // K=1：逐个测，间隔由每次测量拨墙钟决定。
        let bench = ScheduleBench::new(4, 1);
        let targets = bench.targets(4);
        let step = AtomicU64::new(0);
        let clock = Arc::clone(&bench.clock);
        let wall = Arc::clone(&bench.clock);
        let mut collected: Vec<(String, Value)> = Vec::new();
        let round = drive_scheduled_round(
            ScheduledRoundInput {
                core_binary_sha256: None,
                targets: &targets,
                scope: "s1".to_string(),
                url: DEFAULT_SPEED_TEST_URL,
                id_to_tag: &bench.id_to_tag,
                dirty: &bench.none,
                ts_pending: &bench.none,
                pool_ports: &bench.ports,
                concurrency: 16,
                instance: main_instance(),
                config_digest: None,
                fingerprints: BTreeMap::new(),
                connection_fingerprints: BTreeMap::new(),
                skipped_fingerprints: BTreeMap::new(),
            },
            &ScheduledRoundDeps {
                gate: bench.gate,
                sequence: &bench.sequence,
                ledger: bench.ledger,
                abort: &bench.abort,
                wall_clock: &move || wall.load(Ordering::SeqCst),
                freeze_gap_ms,
                open_readback: &Readback::off,
                pool_runtime: None,
            },
            &superseded_at(0),
            &|| None,
            |_, _, _| async { true },
            |slot, port, member| {
                plain(|_| {
                    // 第一个节点耗时 14 秒出值；第二个 16 秒后才回来，而且是超时（解冻后的典型表现）。
                    let (elapsed, measured) = match step.fetch_add(1, Ordering::SeqCst) {
                        0 => (14_000, Ok(120_u32)),
                        1 => (16_000, Err(TIMED_OUT)),
                        _ => (1_000, Ok(90_u32)),
                    };
                    let clock = Arc::clone(&clock);
                    async move {
                        clock.fetch_add(elapsed, Ordering::SeqCst);
                        measured
                    }
                })(slot, port, member)
            },
            &mut |event, payload| collected.push((event.to_string(), payload)),
        )
        .await;
        let report = ran(round);
        assert_eq!(report.frozen, frozen, "阈值 {freeze_gap_ms}");
        let digest = ScheduleBench::url_digest();
        if frozen {
            assert_eq!(report.interrupted, Some(InterruptReason::Cancelled));
            assert_eq!(report.measured, BTreeMap::from([("n0".to_string(), true)]));
            assert_eq!(report.unmeasured, bench.targets(4)[1..].to_vec());
            assert_eq!(collected.len(), 1, "16 秒那条及其后的都不发");
            assert!(
                bench.ledger.candidate_entry("n1", &digest).is_none(),
                "冻结期间的超时不入账"
            );
        } else {
            assert_eq!(report.interrupted, None);
            assert_eq!(report.measured.len(), 4);
            assert_eq!(
                bench
                    .ledger
                    .candidate_entry("n1", &digest)
                    .unwrap()
                    .measured,
                Err(TIMED_OUT)
            );
        }
    }
}

/// 调度器在准入之前就要求取消（离开前台正好撞上起一轮）：准入时兑现，不测任何节点。
#[tokio::test]
async fn an_abort_requested_before_admission_is_honoured() {
    let bench = ScheduleBench::new(2, 2);
    bench.abort.abort();
    let mut collected = Vec::new();
    let report = ran(bench
        .run(
            &bench.targets(2),
            16,
            |_, _| async { true },
            |_| async { Ok(1_u32) },
            &mut collected,
        )
        .await);
    assert_eq!(report.interrupted, Some(InterruptReason::Cancelled));
    assert!(report.measured.is_empty() && collected.is_empty());
    assert_eq!(report.unmeasured, bench.targets(2));
}

/// 实际并发 8、池端口 64 时，同时在飞不超过 8 个节点，且只用前 8 个槽。
#[tokio::test]
async fn the_pool_width_is_the_actual_concurrency_not_the_pool_size() {
    let bench = ScheduleBench::new(20, 64);
    let slots = Mutex::new(BTreeSet::new());
    let ports = Arc::new(Mutex::new(BTreeSet::new()));
    let in_flight = Arc::new(AtomicU64::new(0));
    let peak = Arc::new(AtomicU64::new(0));
    let mut collected = Vec::new();
    let report = ran(bench
        .run(
            &bench.targets(20),
            8,
            |slot, _| {
                slots.lock().unwrap().insert(slot);
                async { true }
            },
            |port| {
                let (ports, in_flight, peak) = (
                    Arc::clone(&ports),
                    Arc::clone(&in_flight),
                    Arc::clone(&peak),
                );
                async move {
                    ports.lock().unwrap().insert(port);
                    peak.fetch_max(
                        in_flight.fetch_add(1, Ordering::SeqCst) + 1,
                        Ordering::SeqCst,
                    );
                    tokio::task::yield_now().await;
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                    Ok(100_u32)
                }
            },
            &mut collected,
        )
        .await);
    assert_eq!(report.width, 8);
    assert_eq!(report.measured.len(), 20);
    assert_eq!(*slots.lock().unwrap(), (0..8).collect());
    assert_eq!(*ports.lock().unwrap(), (10_000..10_008).collect());
    assert!(peak.load(Ordering::SeqCst) <= 8, "同时在飞的测量不超过并发");
}

/// 并发取值表：实际并发、池端口数、可测节点数三者取小。
#[test]
fn pool_width_is_the_smallest_of_concurrency_pool_and_targets() {
    for (concurrency, pool, testable, expected) in [
        (8, 64, 300, 8),
        (32, 16, 300, 16),
        (32, 64, 5, 5),
        (32, 0, 300, 0),
        (32, 64, 0, 0),
    ] {
        assert_eq!(
            pool_width(concurrency, pool, testable),
            expected,
            "{concurrency}/{pool}/{testable}"
        );
    }
}

/// 「测速并发」：自动取桌面 32、手机 16；手填 4 到本平台槽位上限的整数；越界、非整数都回落自动。
/// 一份在桌面设为 48 的配置拿到手机上按自动处理。
#[test]
fn configured_concurrency_falls_back_to_auto_outside_the_platform_range() {
    use polaris_helper_proto::Platform;
    let of = |value: Value, platform| {
        configured_concurrency(&json!({ "speedTestConcurrency": value }), platform)
    };
    for platform in [Platform::Mac, Platform::Win, Platform::Linux] {
        assert_eq!(configured_concurrency(&json!({}), platform), 32);
        assert_eq!(of(json!("auto"), platform), 32);
        assert_eq!(of(json!(4), platform), 4);
        assert_eq!(of(json!(64), platform), 64);
        assert_eq!(of(json!(3), platform), 32);
        assert_eq!(of(json!(65), platform), 32);
        assert_eq!(of(json!(8.5), platform), 32);
    }
    assert_eq!(configured_concurrency(&json!({}), Platform::Android), 16);
    assert_eq!(of(json!(32), Platform::Android), 32);
    assert_eq!(of(json!(48), Platform::Android), 16);
    assert_eq!(of(json!(16), Platform::Ios), 16);
    assert_eq!(of(json!(17), Platform::Ios), 16);
}

/// 跑一轮八槽十二节点，第一个被测的节点第一次连本机探针口被拒。返回
/// （结果，每次从槽 0 取起的一段里用到的最大槽序，是否减半过）。
async fn round_with_one_local_refusal(
    local_side_halving: bool,
) -> (RoundResults, Vec<usize>, bool) {
    let testable: Vec<(String, String)> = (0..12)
        .map(|n| (format!("n{n}"), format!("tag-n{n}")))
        .collect();
    let ports: Vec<u16> = (10_000..10_008).collect();
    let refused = Arc::new(AtomicBool::new(false));
    let widest: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    let mut trace = PoolTrace::default();
    let (results, reason) = drive_pool_slots_inner(
        &testable,
        8,
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| None,
        |slot, tag| {
            let mut widest = widest.lock().unwrap();
            if tag != DIRECT_TAG {
                if slot == 0 {
                    widest.push(0);
                } else if let Some(last) = widest.last_mut() {
                    *last = (*last).max(slot);
                }
            }
            async { true }
        },
        plain(|port| {
            let refused = Arc::clone(&refused);
            async move {
                if port == 10_000 && !refused.swap(true, Ordering::SeqCst) {
                    Err(MeasureFailure::new(FailPhase::Connect, FailKind::Local))
                } else {
                    Ok(100_u32)
                }
            }
        }),
        &mut |_: &str, _: Value| {},
        &ports,
        local_side_halving,
        &mut trace,
        &Readback::off(),
        None,
    )
    .await;
    assert_eq!(reason, None);
    let widest = widest.into_inner().unwrap();
    (results, widest, trace.halved)
}

/// 本机侧报错（连本机探针口被拒）：该节点不记失败、排回队尾重测；在飞的走完后并发减半，本轮内不回升。
#[tokio::test]
async fn a_local_side_error_halves_the_pool_width_and_spares_the_node() {
    let (results, widest, halved) = round_with_one_local_refusal(true).await;
    assert!(halved);
    assert_eq!(
        widest,
        vec![7, 3, 0],
        "先 8 槽；减半后 4 槽；被拒的节点排在最后重测"
    );
    assert_eq!(results.len(), 12);
    assert!(
        results.values().all(|latency| latency == &Ok(100)),
        "没有任何节点被记成失败：{results:?}"
    );
}

#[tokio::test]
async fn engine_pressure_retries_at_lower_width_and_preserves_unmeasured_results() {
    use std::sync::atomic::AtomicUsize;

    let candidates = [
        ("available".into(), "tag-a".into()),
        ("deferred".into(), "tag-b".into()),
    ];
    for exhausted_after_narrowing in [false, true] {
        let attempts = Arc::new(AtomicUsize::new(0));
        let mut trace = PoolTrace::default();
        let mut done = Value::Null;
        let (results, reason) = drive_pool_slots_traced(
            &candidates,
            2,
            &|| false,
            &SpeedTestCancel::default(),
            &|| None,
            |_, _| async { true },
            plain(|port| {
                let attempts = Arc::clone(&attempts);
                async move {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    if port == 10_001 || exhausted_after_narrowing {
                        Err(MeasureFailure::new(
                            FailPhase::Connect,
                            FailKind::BudgetBusy,
                        ))
                    } else {
                        Ok(100)
                    }
                }
            }),
            &mut |event: &str, payload: Value| {
                if event == EVENT_SPEED_TEST_DONE {
                    done = payload;
                }
            },
            &[10_000, 10_001],
            &mut trace,
            &Readback::off(),
            None,
        )
        .await;
        assert_eq!(reason, None);
        assert!(trace.halved);
        assert_eq!(trace.budget_deferred.is_empty(), !exhausted_after_narrowing);
        if exhausted_after_narrowing {
            assert_eq!(attempts.load(Ordering::SeqCst), 4);
            assert!(results.is_empty());
            assert_eq!(done["outcome"], "interrupted");
            assert_eq!(done["pending"], json!(["available", "deferred"]));
        } else {
            assert_eq!(attempts.load(Ordering::SeqCst), 3);
            assert_eq!(results["available"], Ok(100));
            assert_eq!(results["deferred"], Ok(100));
            assert_eq!(done["outcome"], "completed");
        }
    }
}

/// 回退开关关掉：本机侧错误按传输错记账，并发不变，空槽照常补位。
#[tokio::test]
async fn with_local_side_halving_off_the_error_is_a_transport_failure() {
    let (results, _, halved) = round_with_one_local_refusal(false).await;
    assert!(!halved);
    assert_eq!(
        crate::commands::speedtest::round_results_json(&results)["n0"],
        json!(-1)
    );
    assert_eq!(results.len(), 12);
    assert_eq!(
        speed_test_result_payload(
            "n0",
            &Err(MeasureFailure::new(FailPhase::Connect, FailKind::Local)),
            None
        )["failure"]["kind"],
        "transport",
        "对外的取值集合不变"
    );
    const { assert!(LOCAL_SIDE_HALVING, "出包取值") };
}

/// 减半不低于 4；已经在下限上的并发不再变，也不算减半过。同一个节点只重排一次。
/// 槽 0 一直连不上：它立刻报错、立刻空出来，但在飞的走完之前不取新节点，所以不会把整队都吃掉。
#[tokio::test]
async fn halving_stops_at_the_floor_and_a_node_is_requeued_once() {
    // 起始 6：先 6 个，减到 4；被拒的两个节点排在最后，其中第一个已重排过、再撞即缺席。
    // 起始 4：已在下限上，每段都是 4 个。
    for (width, expected, halved) in [(6, vec![5, 3, 1], true), (4, vec![3, 3, 3, 0], false)] {
        let testable: Vec<(String, String)> = (0..10)
            .map(|n| (format!("n{n}"), format!("tag-n{n}")))
            .collect();
        let ports: Vec<u16> = (10_000..10_008).collect();
        let widest: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        let mut trace = PoolTrace::default();
        let (results, _) = drive_pool_slots_inner(
            &testable,
            width,
            &superseded_at(0),
            &SpeedTestCancel::default(),
            &|| None,
            |slot, tag| {
                if tag != DIRECT_TAG {
                    let mut widest = widest.lock().unwrap();
                    if slot == 0 {
                        widest.push(0);
                    } else if let Some(last) = widest.last_mut() {
                        *last = (*last).max(slot);
                    }
                }
                async { true }
            },
            // 槽 0 的口一直连不上：每段排在槽 0 的那个节点都受影响。
            plain(|port| async move {
                if port == 10_000 {
                    Err(MeasureFailure::new(FailPhase::Connect, FailKind::Local))
                } else {
                    Ok(100_u32)
                }
            }),
            &mut |_: &str, _: Value| {},
            &ports,
            true,
            &mut trace,
            &Readback::off(),
            None,
        )
        .await;
        let widest = widest.into_inner().unwrap();
        assert_eq!(widest, expected, "起始并发 {width}");
        assert_eq!(trace.halved, halved, "起始并发 {width}");
        assert!(widest.iter().skip(1).all(|slot| *slot < MIN_POOL_WIDTH));
        assert!(
            results.values().all(|latency| latency == &Ok(100)),
            "连不上本机口的节点缺席，不记 -1"
        );
        assert_eq!(
            results.len(),
            9,
            "只有两次都排到槽 0 的那个节点缺席，队列会排空"
        );
    }
}

/// 入账旁路接在盖章之后、出口之前：出口是空闭包的故障切换来源同样入账；
/// 失败的阶段与成因能从载荷原样读回。
#[test]
fn every_stamped_result_enters_the_ledger_regardless_of_the_outlet() {
    let ledger: &'static MeasurementLedger = Box::leak(Box::new(MeasurementLedger::new()));
    let mut events = pool_events(SpeedTestOrigin::Failover).with_ledger(ledger);
    let failure = MeasureFailure::new(FailPhase::Warmup, FailKind::HttpStatus(403));
    {
        let mut sink = events.sink(|_, _| {});
        sink.result(NodeResult::new("a", &Ok(120), Some(5), None));
        sink.result(NodeResult::new("b", &Err(failure), Some(5), None));
    }
    let digest = ScheduleBench::url_digest();
    let a = ledger.candidate_entry("a", &digest).unwrap();
    assert_eq!(a.measured, Ok(120));
    assert_eq!(a.identity.origin, SpeedTestOrigin::Failover);
    assert_eq!(a.identity.node_fingerprint.as_deref(), Some("fp-a"));
    assert_eq!(a.identity.network_epoch, Some(5));
    assert_eq!(
        ledger.candidate_entry("b", &digest).unwrap().measured,
        Err(failure)
    );
    for failure in [
        MeasureFailure::new(FailPhase::Select, FailKind::Rejected),
        MeasureFailure::new(FailPhase::Connect, FailKind::Transport),
        MeasureFailure::new(FailPhase::Measure, FailKind::Timeout),
    ] {
        assert_eq!(failure.for_ledger(), failure);
    }
}

// ══════════════════════════════════════════════════════════════════════════════
//  读回：承载出站的对账、路径与策略的标注、系统路径结果的归属。
// ══════════════════════════════════════════════════════════════════════════════

use super::witness::{
    record_stream, records_of, Frame, WitnessState, BACKLOG_CLOCK_TOLERANCE_MS,
    READBACK_OPEN_WAIT_MS, READBACK_WAIT_MS,
};

fn conn_record(inbound: &str, source_port: u16, outbound: &str, outbound_type: &str) -> ConnRecord {
    ConnRecord {
        inbound: inbound.to_string(),
        source_port,
        // 默认晚于任何登记：是否早于登记由专门的用例自己给时刻。
        created_at: u64::MAX,
        outbound: outbound.to_string(),
        outbound_type: outbound_type.to_string(),
        chain: vec![outbound.to_string(), format!("via-{inbound}")],
        rule: format!("inbound={inbound} => route"),
        destination: "www.gstatic.com:80".to_string(),
        domain: "www.gstatic.com".to_string(),
    }
}

/// 假见证：只在入站 tag 与源端口**都**对上时给记录；按序记下被调过什么。
/// `closed` 在 `close()` 返回的 future **跑完**时才置位：调了不等，不算关。
struct FakeWitness {
    records: Vec<ConnRecord>,
    calls: Mutex<Vec<String>>,
    lookups: std::sync::atomic::AtomicUsize,
    closed: AtomicBool,
}

impl FakeWitness {
    fn with(records: Vec<ConnRecord>) -> Arc<Self> {
        Arc::new(Self {
            records,
            calls: Mutex::new(Vec::new()),
            lookups: std::sync::atomic::AtomicUsize::new(0),
            closed: AtomicBool::new(false),
        })
    }

    fn note(&self, call: impl Into<String>) {
        self.calls.lock().unwrap().push(call.into());
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl BindingWitness for FakeWitness {
    fn ready(&self) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {
            self.note("ready");
        })
    }

    fn expect(&self, inbound: &str, source_port: u16) {
        self.note(format!("expect {inbound} {source_port}"));
    }

    fn lookup<'a>(
        &'a self,
        inbound: &'a str,
        source_port: u16,
    ) -> std::pin::Pin<Box<dyn Future<Output = Option<ConnRecord>> + Send + 'a>> {
        Box::pin(async move {
            self.note("lookup");
            self.lookups.fetch_add(1, Ordering::SeqCst);
            self.records
                .iter()
                .find(|record| record.inbound == inbound && record.source_port == source_port)
                .cloned()
        })
    }

    fn state(&self) -> WitnessState {
        WitnessState::Established
    }

    fn max_wait_ms(&self) -> u64 {
        0
    }

    fn close(&self) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {
            // 让出一次：没被 await 到底的 close 走不到下面这行。
            tokio::task::yield_now().await;
            self.note("close");
            self.closed.store(true, Ordering::SeqCst);
        })
    }
}

/// 只带 endpoint 归类的静态取材。
fn ctx_endpoints(tags: &[&str]) -> SpeedBindingContext {
    SpeedBindingContext {
        endpoint_tags: id_set(tags),
        ..SpeedBindingContext::default()
    }
}

/// [`Kernel`] 里登记用的墙钟读数（Unix 毫秒）。
const REGISTERED_AT: u64 = 1_000_000;

/// 假内核：一条真的 [`StreamWitness`]，帧由测试经通道喂进它的流。登记时刻恒为 [`REGISTERED_AT`]。
struct Kernel {
    feed: futures::channel::mpsc::UnboundedSender<Frame>,
    witness: Arc<StreamWitness>,
}

impl Kernel {
    fn start() -> Self {
        let (feed, frames) = futures::channel::mpsc::unbounded();
        let witness = Arc::new(StreamWitness::spawn_with_clock(
            async move { Ok::<_, String>(frames) },
            || REGISTERED_AT,
        ));
        Self { feed, witness }
    }

    /// 订阅之后新到的事件。
    fn send(&self, records: Vec<ConnRecord>) {
        self.frame(false, records);
    }

    /// 订阅那一刻的首帧存量。
    fn send_backlog(&self, records: Vec<ConnRecord>) {
        self.frame(true, records);
    }

    fn frame(&self, backlog: bool, records: Vec<ConnRecord>) {
        self.feed
            .unbounded_send(Frame { backlog, records })
            .expect("见证流还开着");
    }
}

fn leaked_ledger() -> &'static MeasurementLedger {
    Box::leak(Box::new(MeasurementLedger::new()))
}

/// 用两个槽跑一轮 `three_nodes()`（a、b 先占槽 0、1，c 随后用槽 0）。三条测量连接的本机源端口
/// 按起测顺序取 40001、40002、40003；每个节点都测出 120。事件经盖章出口收集。
async fn readback_round(
    readback: &Readback,
    events: &mut RunEvents,
) -> (RoundResults, Vec<(String, Value)>) {
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let mut collected: Vec<(String, Value)> = Vec::new();
    let (results, outcome) = drive_pool_slots(
        &three_nodes(),
        2,
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| Some(5),
        |_, _| async { true },
        plain(|_| {
            let n = u16::try_from(calls.fetch_add(1, Ordering::SeqCst)).unwrap();
            async move {
                Probed {
                    measured: Ok(120),
                    source_port: Some(40001 + n),
                }
            }
        }),
        &mut events.sink(|ev: &str, payload: Value| collected.push((ev.to_string(), payload))),
        &[10000, 10001],
        readback,
    )
    .await;
    assert_eq!(outcome, "completed", "读回不得让整轮中断");
    (results, collected)
}

/// 三个节点各自对得上的记录：a、c 先后用槽 0，b 用槽 1。
fn matching_records() -> Vec<ConnRecord> {
    vec![
        conn_record("probe-in-0", 40001, "tag-a", "vless"),
        conn_record("probe-in-1", 40002, "tag-b", "wireguard"),
        conn_record("probe-in-0", 40003, "tag-c", "trojan"),
    ]
}

fn binding_of<'a>(collected: &'a [(String, Value)], id: &str) -> &'a Value {
    result_events(collected)
        .into_iter()
        .find(|payload| payload["serverId"] == json!(id))
        .map(|payload| &payload["binding"])
        .unwrap_or_else(|| panic!("没有 {id} 的结果事件：{collected:?}"))
}

fn ledger_view<'a>(fps: &'a BTreeMap<String, String>) -> measurement_ledger::ReadContext<'a> {
    measurement_ledger::ReadContext {
        pool_graph: None,
        ios_measurement_epoch: None,
        core_binary_sha256: None,
        main_generation: Some(7),
        fingerprints: fps,
        main_connections: fps,
        network_epoch: Some(5),
        url_digest: Box::leak(
            polaris_updater::sha256_hex(DEFAULT_SPEED_TEST_URL.as_bytes()).into_boxed_str(),
        ),
        now_ms: u64::MAX,
        foreground_epoch: None,
        freshness_cap_ms: &|_, _| u64::MAX,
    }
}

/// 读回判定的真值表：有没有请求的节点 × 读到的叶子出站。
#[test]
fn binding_verdict_truth_table() {
    use BindingVerdict::{Confirmed, Mismatch, Observed, Unverified};
    for (requested, carried_by, expected) in [
        (Some("node"), Some("node"), Confirmed),
        (Some("node"), Some("other"), Mismatch),
        (Some("node"), Some("direct"), Mismatch),
        (Some("node"), None, Unverified),
        (None, Some("node"), Observed),
        (None, Some("direct"), Observed),
        (None, None, Unverified),
        // 判定只看 tag 是否逐字相同：前缀相同、大小写不同都不算。
        (Some("node"), Some("node-2"), Mismatch),
        (Some("Node"), Some("node"), Mismatch),
    ] {
        assert_eq!(
            judge_binding(requested, carried_by),
            expected,
            "请求 {requested:?}，读到 {carried_by:?}"
        );
    }
    for (verdict, expected) in [
        (Confirmed, "confirmed"),
        (Mismatch, "mismatch"),
        (Unverified, "unverified"),
        (Observed, "observed"),
        (BindingVerdict::Static, "static"),
    ] {
        assert_eq!(verdict.as_str(), expected);
    }
}

/// 路径与策略的对应：四种入站各一个策略；`system` 路径的策略只可能是「走用户规则」。
#[test]
fn route_policy_follows_the_inbound_and_the_core() {
    let main = main_instance();
    for (path, instance, policy, label) in [
        (
            MeasurePath::Candidate,
            main,
            RoutePolicy::SlotPin,
            "slot_pin",
        ),
        (
            MeasurePath::Candidate,
            CoreInstance::Temp,
            RoutePolicy::NodePin,
            "node_pin",
        ),
        (
            MeasurePath::Selected,
            main,
            RoutePolicy::SelectedPin,
            "selected_pin",
        ),
        (
            MeasurePath::System,
            main,
            RoutePolicy::UserRoute,
            "user_route",
        ),
    ] {
        assert_eq!(RoutePolicy::of(path, instance), policy);
        assert_eq!(policy.as_str(), label);
    }
    for instance in [main, CoreInstance::Temp] {
        assert_eq!(
            RoutePolicy::of(MeasurePath::System, instance),
            RoutePolicy::UserRoute,
            "system 路径而策略不是 user_route 的组合构造不出来"
        );
    }
    // 回退腿与出口伴测的路径由实际用的入站定。
    assert_eq!(
        MeasurePath::of_local_inbound(LocalInbound::Mixed),
        MeasurePath::System
    );
    assert_eq!(
        MeasurePath::of_local_inbound(LocalInbound::ProbeProxy),
        MeasurePath::Selected
    );
    assert_eq!(MeasurePath::Selected.as_str(), "selected");
    assert_eq!(MeasurePath::System.as_str(), "system");
}

/// 读回查询用的入站 tag 就是配置生成侧导出的那两个常量，生成侧建入站用的也是它们：全仓只有
/// 一份字面量。对不上时读回不会报错，只会全部落成「未验证」。
#[test]
fn local_inbound_tags_are_the_generator_constants() {
    use polaris_config_engine::builder::helpers::{MIXED_INBOUND_TAG, PROBE_PROXY_INBOUND_TAG};
    assert_eq!(LocalInbound::Mixed.tag(), MIXED_INBOUND_TAG);
    assert_eq!(LocalInbound::ProbeProxy.tag(), PROBE_PROXY_INBOUND_TAG);
    assert_eq!(probe_pool_inbound_tag(3), "probe-in-3");

    // 生成侧与 App 侧都不再自己写这两个字面量：除了常量定义处，生产源码里找不到第二份。
    let mut holders: Vec<String> = Vec::new();
    for (root, dir) in [("crates/config-engine/src", ""), ("app/src", "")] {
        let _ = dir;
        for (path, source) in crate::test_support::repo_dir_files(root, "rs") {
            if path.contains("/tests/") {
                continue;
            }
            let code = polaris_source_probe::mask_comments(&source);
            if code.contains("\"mixed-in\"") || code.contains("\"probe-proxy-in\"") {
                holders.push(path);
            }
        }
    }
    assert_eq!(
        holders,
        vec!["crates/config-engine/src/builder/helpers.rs".to_string()]
    );
    // 路由策略只看入站，与按路径、按核实例派生出来的是同一个值。
    for inbound in [LocalInbound::Mixed, LocalInbound::ProbeProxy] {
        assert_eq!(
            RoutePolicy::of_local_inbound(inbound),
            RoutePolicy::of(MeasurePath::of_local_inbound(inbound), main_instance())
        );
    }
}

/// 连接事件帧折成记录：只留带连接体、经本腿所用入站、源地址解析得出端口的连接；已关闭的也留
/// （它可能正是一条先于首帧关掉的测量连接），建立时刻随记录带出。
#[test]
fn connection_frames_fold_into_records() {
    use polaris_singbox_grpc::daemon;
    let conn = |inbound: &str, source: &str, closed_at: i64| daemon::Connection {
        inbound: inbound.to_string(),
        source: source.to_string(),
        closed_at,
        created_at: 1_700_000_000_123,
        outbound: "leaf".to_string(),
        outbound_type: "vless".to_string(),
        chain_list: vec!["leaf".to_string(), "probe-selector-0".to_string()],
        rule: "rule".to_string(),
        destination: "host:80".to_string(),
        domain: "host".to_string(),
        ..daemon::Connection::default()
    };
    let event = |connection: Option<daemon::Connection>| daemon::ConnectionEvent {
        connection,
        ..daemon::ConnectionEvent::default()
    };
    let frame = || daemon::ConnectionEvents {
        events: vec![
            event(Some(conn("probe-in-0", "127.0.0.1:40001", 0))),
            event(Some(conn("probe-in-7", "[::1]:40002", 1_700_000_000_999))),
            event(Some(conn("mixed-in", "127.0.0.1:40003", 0))),
            event(Some(conn("probe-proxy-in", "127.0.0.1:40004", 0))),
            event(Some(conn("probe-direct-in", "127.0.0.1:40005", 0))),
            event(Some(conn("tun-in", "127.0.0.1:40006", 0))),
            event(Some(conn("probe-in-0", "garbage", 0))),
            event(None),
        ],
        reset: true,
        ..daemon::ConnectionEvents::default()
    };
    let kept = |watched| -> Vec<(String, u16)> {
        records_of(frame(), watched)
            .into_iter()
            .map(|record| (record.inbound, record.source_port))
            .collect()
    };
    // 池腿只收探针槽；别的探针入站（出口探针、直连探针）与用户流量的入站都不收。
    assert_eq!(
        kept(WatchedInbounds::ProbePool),
        vec![
            ("probe-in-0".to_string(), 40001),
            ("probe-in-7".to_string(), 40002)
        ],
        "已关闭的那条也留下"
    );
    // 系统路径腿只收它实际用的那一个入站。
    assert_eq!(
        kept(WatchedInbounds::One("mixed-in")),
        vec![("mixed-in".to_string(), 40003)]
    );
    assert_eq!(
        kept(WatchedInbounds::One("probe-proxy-in")),
        vec![("probe-proxy-in".to_string(), 40004)]
    );
    let first = &records_of(frame(), WatchedInbounds::ProbePool)[0];
    assert_eq!(first.created_at, 1_700_000_000_123);
    assert_eq!(first.outbound, "leaf");
    assert_eq!(first.outbound_type, "vless");
    assert_eq!(first.chain, vec!["leaf", "probe-selector-0"]);
    assert_eq!(first.rule, "rule");
}

/// 内核的事件流接成记录流：正常帧逐帧折出；流一报错就结束，报错之后的帧不再读（不重连、不跳过）。
#[tokio::test]
async fn a_stream_error_ends_the_record_stream() {
    use futures::StreamExt;
    use polaris_singbox_grpc::daemon;
    use polaris_singbox_grpc::tonic::Status;
    let frame = |port: u16| daemon::ConnectionEvents {
        events: vec![daemon::ConnectionEvent {
            connection: Some(daemon::Connection {
                inbound: "probe-in-0".to_string(),
                source: format!("127.0.0.1:{port}"),
                ..daemon::Connection::default()
            }),
            ..daemon::ConnectionEvent::default()
        }],
        // 内核只在订阅那一刻的全量帧上置 `reset`。
        reset: port == 1,
        ..daemon::ConnectionEvents::default()
    };
    let ports = |frames: Vec<Result<daemon::ConnectionEvents, Status>>| async move {
        record_stream(futures::stream::iter(frames), WatchedInbounds::ProbePool)
            .map(|frame| {
                (
                    frame.backlog,
                    frame
                        .records
                        .iter()
                        .map(|record| record.source_port)
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>()
            .await
    };
    assert_eq!(
        ports(vec![Ok(frame(1)), Ok(frame(2))]).await,
        vec![(true, vec![1]), (false, vec![2])],
        "对照：没有错误时每帧都到，首帧标成存量"
    );
    assert_eq!(
        ports(vec![
            Ok(frame(1)),
            Err(Status::unavailable("core is restarting")),
            Ok(frame(3)),
        ])
        .await,
        vec![(true, vec![1])]
    );
}

/// 读到的叶子出站就是请求的节点：结果照常出值，`binding` 块判 `confirmed`，承载出站、出站链、
/// 规则与注入值逐字相同；endpoint 节点同样判 `confirmed`；结论随结果进了账本。
#[tokio::test]
async fn a_confirmed_readback_reaches_the_event_and_the_ledger() {
    let ledger = leaked_ledger();
    let witness = FakeWitness::with(matching_records());
    let readback = Readback::new(
        ReadbackMode::Observe,
        witness.clone(),
        ctx_endpoints(&["tag-b"]),
    );
    let mut events = pool_events(SpeedTestOrigin::Schedule)
        .with_ledger(ledger)
        .with_readback(&readback);
    let (results, collected) = readback_round(&readback, &mut events).await;
    assert_eq!(results.len(), 3);

    let a = binding_of(&collected, "a");
    assert_eq!(
        *a,
        json!({
            "policy": "slot_pin",
            "requestedTag": "tag-a",
            "requestedKind": "outbound",
            "verdict": "confirmed",
            "source": "connection",
            "carriedBy": { "tag": "tag-a", "type": "vless" },
            "chain": ["tag-a", "via-probe-in-0"],
            "rule": "inbound=probe-in-0 => route",
            "destinationDigest": polaris_updater::sha256_hex(b"www.gstatic.com:80"),
            "domainDigest": polaris_updater::sha256_hex(b"www.gstatic.com"),
        })
    );
    // endpoint 节点：种类标 endpoint，叶子类型是 endpoint 类型，照样 confirmed。
    let b = binding_of(&collected, "b");
    assert_eq!(b["requestedKind"], json!("endpoint"));
    assert_eq!(
        b["carriedBy"],
        json!({ "tag": "tag-b", "type": "wireguard" })
    );
    assert_eq!(b["verdict"], json!("confirmed"));
    assert_eq!(binding_of(&collected, "c")["verdict"], json!("confirmed"));
    for (_, payload) in &collected {
        assert!(
            !payload.to_string().contains("gstatic"),
            "事件里不得出现目的地址原文：{payload}"
        );
    }

    // 生产的盖章出口把结论带进了账本。
    let digest = polaris_updater::sha256_hex(DEFAULT_SPEED_TEST_URL.as_bytes());
    for id in ["a", "b", "c"] {
        let entry = ledger.candidate_entry(id, &digest).expect("结果已入账");
        assert_eq!(entry.measured, Ok(120));
        assert_eq!(entry.identity.binding, Some(BindingVerdict::Confirmed));
    }
    let fps = fp_map(&[("a", "fp-a"), ("b", "fp-b"), ("c", "fp-c")]);
    let read = ledger.candidates(&ids(&["a", "b", "c"]), &ledger_view(&fps));
    assert_eq!(read.selectable.len(), 3);
    assert!(read.unverified.is_empty(), "三条都被读回证实");
    assert!(
        witness.closed.load(Ordering::SeqCst),
        "一轮结束时见证已关闭"
    );
    let line = events.summary.expect("汇总行");
    assert!(
        line.contains(" confirmed=3 mismatch=0 unverified=0 observed=0 stream=established "),
        "汇总行：{line}"
    );
}

/// 对账键是「入站 tag + 源端口」两项，由**生产的见证**自己建键。假内核给每条测量连接先发它
/// 自己的记录，再发两条诱饵：同一入站、上一个节点的源端口；同一源端口、另一个入站。只按其中一项建键
/// 的见证会让诱饵盖掉真记录。
#[tokio::test]
async fn readback_is_keyed_by_inbound_and_source_port() {
    let kernel = Kernel::start();
    let readback = Readback::new(
        ReadbackMode::Enforce,
        kernel.witness.clone(),
        SpeedBindingContext::default(),
    );
    let mut events = pool_events(SpeedTestOrigin::Schedule).with_ledger(leaked_ledger());
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let mut collected: Vec<(String, Value)> = Vec::new();
    // a、c 先后用槽 0（池端口 10000），b 用槽 1；源端口按起测顺序取 40001、40002、40003。
    let leaf = ["tag-a", "tag-b", "tag-c"];
    let (results, outcome) = drive_pool_slots(
        &three_nodes(),
        2,
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| Some(5),
        |_, _| async { true },
        plain(|pool_port| {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            let source_port = 40001 + u16::try_from(n).unwrap();
            let (own, other) = if pool_port == 10000 {
                ("probe-in-0", "probe-in-1")
            } else {
                ("probe-in-1", "probe-in-0")
            };
            readback.expect(own, source_port);
            kernel.send(vec![
                conn_record(own, source_port, leaf[n], "vless"),
                conn_record(own, source_port - 1, "stale-leaf", "vless"),
                conn_record(other, source_port, "neighbour-leaf", "vless"),
            ]);
            async move {
                Probed {
                    measured: Ok(120),
                    source_port: Some(source_port),
                }
            }
        }),
        &mut events.sink(|ev: &str, payload: Value| collected.push((ev.to_string(), payload))),
        &[10000, 10001],
        &readback,
    )
    .await;
    assert_eq!(outcome, "completed");
    assert_eq!(
        results.len(),
        3,
        "三个节点都对上了自己的记录：{collected:?}"
    );
    for (id, tag) in [("a", "tag-a"), ("b", "tag-b"), ("c", "tag-c")] {
        let binding = binding_of(&collected, id);
        assert_eq!(binding["verdict"], json!("confirmed"), "{id}");
        assert_eq!(binding["carriedBy"]["tag"], json!(tag), "{id}");
    }
    assert_eq!(
        kernel.witness.table_len(),
        (0, 0),
        "查过的登记与记录都已撤销，诱饵从没进过表"
    );
}

/// 见证表只装登记过的测量连接：没登记的连接来多少都不进表，已登记、尚未查询的那条记录在任何
/// 流量强度下都还在。
#[tokio::test]
async fn unregistered_connections_never_enter_or_evict_the_witness_table() {
    let kernel = Kernel::start();
    kernel.witness.ready().await;
    kernel.witness.expect("mixed-in", 40001);
    kernel.send(vec![conn_record(
        "mixed-in",
        40001,
        "the-measurement",
        "vless",
    )]);
    // 同一入站上的用户流量：十万条，分批到。
    for batch in 0..100_u32 {
        kernel.send(
            (0..1000_u32)
                .map(|n| {
                    let port = u16::try_from(1 + (batch * 1000 + n) % 40_000).unwrap();
                    conn_record("mixed-in", port, "user-traffic", "vless")
                })
                .collect(),
        );
    }
    // 排在洪水之后的一条登记过的连接到了，说明前面的帧都已处理完。
    kernel.witness.expect("mixed-in", 50002);
    kernel.send(vec![conn_record("mixed-in", 50002, "second", "vless")]);
    let second = kernel.witness.lookup("mixed-in", 50002).await;
    assert_eq!(
        second.map(|record| record.outbound).as_deref(),
        Some("second")
    );

    assert_eq!(kernel.witness.table_len(), (1, 1), "表里只剩那条在飞的测量");
    let first = kernel.witness.lookup("mixed-in", 40001).await;
    assert_eq!(
        first.map(|record| record.outbound).as_deref(),
        Some("the-measurement"),
        "在飞测量的记录没有被用户流量挤掉"
    );
    assert_eq!(kernel.witness.table_len(), (0, 0));
}

/// 同一入站下两条登记过的连接各按自己的源端口取到自己的记录；查过即撤销，其后再到的同键记录
/// 不进表。
#[tokio::test(start_paused = true)]
async fn stream_witness_tells_apart_connections_on_the_same_inbound() {
    let kernel = Kernel::start();
    for (inbound, port) in [
        ("probe-in-0", 40001),
        ("probe-in-0", 40002),
        ("probe-in-1", 40002),
    ] {
        kernel.witness.expect(inbound, port);
    }
    kernel.send(vec![
        conn_record("probe-in-0", 40001, "old-node", "vless"),
        conn_record("probe-in-0", 40002, "new-node", "vless"),
        conn_record("probe-in-1", 40002, "neighbour", "vless"),
    ]);
    let leaf = |record: Option<ConnRecord>| record.map(|record| record.outbound);
    assert_eq!(
        leaf(kernel.witness.lookup("probe-in-0", 40002).await).as_deref(),
        Some("new-node")
    );
    assert_eq!(
        leaf(kernel.witness.lookup("probe-in-0", 40001).await).as_deref(),
        Some("old-node")
    );
    assert_eq!(
        leaf(kernel.witness.lookup("probe-in-1", 40002).await).as_deref(),
        Some("neighbour")
    );
    // 撤销之后同一个键再来记录：没人登记，不收；再查也查不到。
    kernel.send(vec![conn_record("probe-in-0", 40002, "late", "vless")]);
    assert_eq!(kernel.witness.lookup("probe-in-0", 40002).await, None);
    assert_eq!(kernel.witness.table_len(), (0, 0));
    assert_eq!(kernel.witness.state(), WitnessState::Established);
    kernel.witness.close().await;
    assert_eq!(kernel.witness.state(), WitnessState::Closed);
}

/// 测量连接先于见证流的首帧关掉：它在首帧里是「已关闭的存量」，照样认。首帧存量靠建立时刻
/// 区分同一个键上更早的旧连接，比较带容差：内核墙钟比 App 墙钟粗（Windows 上到 15.6 毫秒），
/// 真记录的建立时刻可以比登记时刻早几毫秒。
#[tokio::test(start_paused = true)]
async fn backlog_records_are_told_apart_from_older_ones_with_a_clock_tolerance() {
    use polaris_singbox_grpc::daemon;
    let closed = |port: u16, created_at: u64, outbound: &str| daemon::ConnectionEvent {
        connection: Some(daemon::Connection {
            inbound: "mixed-in".to_string(),
            source: format!("127.0.0.1:{port}"),
            created_at: i64::try_from(created_at).unwrap(),
            closed_at: i64::try_from(created_at).unwrap() + 50,
            outbound: outbound.to_string(),
            ..daemon::Connection::default()
        }),
        ..daemon::ConnectionEvent::default()
    };
    let kernel = Kernel::start();
    for port in [40001, 40002, 40003, 40004] {
        kernel.witness.expect("mixed-in", port);
    }
    // 首帧：四条都已关闭。
    kernel.send_backlog(records_of(
        daemon::ConnectionEvents {
            events: vec![
                closed(40001, REGISTERED_AT + 3, "after"),
                // 内核墙钟慢一个系统节拍：建立时刻比登记早 16 毫秒，仍是本轮的连接。
                closed(40002, REGISTERED_AT - 16, "one-tick-early"),
                closed(
                    40003,
                    REGISTERED_AT - BACKLOG_CLOCK_TOLERANCE_MS,
                    "at-the-edge",
                ),
                // 明显早于登记：这个源端口上一次使用留下的旧连接。
                closed(40004, REGISTERED_AT - 30_000, "previous-use"),
            ],
            reset: true,
            ..daemon::ConnectionEvents::default()
        },
        WatchedInbounds::One("mixed-in"),
    ));
    let leaf = |record: Option<ConnRecord>| record.map(|record| record.outbound);
    assert_eq!(
        leaf(kernel.witness.lookup("mixed-in", 40001).await).as_deref(),
        Some("after")
    );
    assert_eq!(
        leaf(kernel.witness.lookup("mixed-in", 40002).await).as_deref(),
        Some("one-tick-early")
    );
    assert_eq!(
        leaf(kernel.witness.lookup("mixed-in", 40003).await).as_deref(),
        Some("at-the-edge")
    );
    assert_eq!(leaf(kernel.witness.lookup("mixed-in", 40004).await), None);
}

/// 流建立之后新到的事件，键对得上登记就认，**不比时刻**：登记先于这条连接上的任何字节，同键的
/// 新事件只可能是它。内核墙钟再粗、甚至明显落后于 App 墙钟，都不该把它判成旧的。
/// 内核的关闭事件带完整的连接体：新增事件没赶上时，关闭事件同样能读回。
#[tokio::test(start_paused = true)]
async fn live_events_are_matched_by_key_without_comparing_clocks() {
    let kernel = Kernel::start();
    let at = |port: u16, created_at: u64, outbound: &str| ConnRecord {
        created_at,
        ..conn_record("probe-in-0", port, outbound, "vless")
    };
    let leaf = |record: Option<ConnRecord>| record.map(|record| record.outbound);

    // 建立时刻比登记早 16 毫秒（一个系统节拍）。
    kernel.witness.expect("probe-in-0", 40001);
    kernel.send(vec![at(40001, REGISTERED_AT - 16, "one-tick-early")]);
    assert_eq!(
        leaf(kernel.witness.lookup("probe-in-0", 40001).await).as_deref(),
        Some("one-tick-early")
    );
    // 内核墙钟落后得远超容差（比如刚被校时拨回）：新事件照认。
    kernel.witness.expect("probe-in-0", 40002);
    kernel.send(vec![at(
        40002,
        REGISTERED_AT - 600_000,
        "clock-stepped-back",
    )]);
    assert_eq!(
        leaf(kernel.witness.lookup("probe-in-0", 40002).await).as_deref(),
        Some("clock-stepped-back")
    );
    // 对照：同样的建立时刻放在首帧存量里就不认 —— 区别只在它是不是订阅之后的新事件。
    kernel.witness.expect("probe-in-0", 40003);
    kernel.send_backlog(vec![at(40003, REGISTERED_AT - 600_000, "stale-backlog")]);
    assert_eq!(leaf(kernel.witness.lookup("probe-in-0", 40003).await), None);

    // 先到新增、后到带体的关闭事件：读到一次，关闭事件不让表里多出东西。
    kernel.witness.expect("probe-in-0", 40004);
    kernel.send(vec![at(40004, REGISTERED_AT, "opened")]);
    kernel.send(vec![at(40004, REGISTERED_AT, "opened")]);
    assert_eq!(
        leaf(kernel.witness.lookup("probe-in-0", 40004).await).as_deref(),
        Some("opened")
    );
    // 查过之后迟到的关闭事件：没人登记，不进表。
    kernel.send(vec![at(40004, REGISTERED_AT, "late-close")]);
    kernel.witness.expect("probe-in-0", 40005);
    kernel.send(vec![at(40005, REGISTERED_AT, "next")]);
    assert_eq!(
        leaf(kernel.witness.lookup("probe-in-0", 40005).await).as_deref(),
        Some("next")
    );
    assert_eq!(kernel.witness.table_len(), (0, 0));
}

/// 起测前等见证流建立：建好即返回；建流失败立即返回；一直建不起来只等到上限。
#[tokio::test(start_paused = true)]
async fn waiting_for_the_witness_stream_is_bounded() {
    let elapsed = |witness: Arc<StreamWitness>| async move {
        let t0 = Instant::now();
        witness.ready().await;
        (t0.elapsed(), witness.state())
    };
    let slow = Arc::new(StreamWitness::spawn(async {
        tokio::time::sleep(Duration::from_millis(120)).await;
        Ok::<_, String>(futures::stream::pending::<Frame>())
    }));
    assert_eq!(
        elapsed(slow).await,
        (Duration::from_millis(120), WitnessState::Established)
    );
    let refused = Arc::new(StreamWitness::spawn(async {
        Err::<futures::stream::Pending<Frame>, _>("refused")
    }));
    assert_eq!(
        elapsed(refused).await,
        (Duration::ZERO, WitnessState::Failed)
    );
    let never = Arc::new(StreamWitness::spawn(std::future::pending::<
        Result<futures::stream::Pending<Frame>, String>,
    >()));
    assert_eq!(
        elapsed(never).await,
        (
            Duration::from_millis(READBACK_OPEN_WAIT_MS),
            WitnessState::Connecting
        )
    );
}

/// 「强制」档：读回不符的节点本轮缺席（没有毫秒数、没有 -1、不入账），整轮继续，其余节点照常出值。
#[tokio::test]
async fn an_enforced_mismatch_leaves_the_node_unmeasured_and_the_round_continues() {
    let ledger = leaked_ledger();
    let mut records = matching_records();
    records[0].outbound = "someone-else".to_string();
    let readback = Readback::new(
        ReadbackMode::Enforce,
        FakeWitness::with(records),
        SpeedBindingContext::default(),
    );
    let mut events = pool_events(SpeedTestOrigin::Manual)
        .with_ledger(ledger)
        .with_readback(&readback);
    let (results, collected) = readback_round(&readback, &mut events).await;

    assert!(
        !results.contains_key("a"),
        "读回不符的节点不出任何数值：{results:?}"
    );
    assert_eq!(
        crate::commands::speedtest::round_results_json(&results)["b"],
        json!(120)
    );
    assert_eq!(
        crate::commands::speedtest::round_results_json(&results)["c"],
        json!(120),
        "后续节点照常出值"
    );
    assert_eq!(
        result_events(&collected)
            .iter()
            .map(|payload| payload["serverId"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["b", "c"],
        "没有 a 的结果事件"
    );
    let done = sole_done_payload(&collected);
    assert_eq!(done["outcome"], json!("completed"));
    assert_eq!(done["pending"], json!(["a"]), "它是没拿到值的那个");
    let digest = polaris_updater::sha256_hex(DEFAULT_SPEED_TEST_URL.as_bytes());
    assert!(
        ledger.candidate_entry("a", &digest).is_none(),
        "不入账，也不算失败"
    );
    let line = events.summary.expect("汇总行");
    assert!(line.contains(" succeeded=2 failed=0 "), "汇总行：{line}");
    assert!(line.contains(" confirmed=2 mismatch=1 "), "汇总行：{line}");
}

/// 「只观测」档：读回不符只标在 `binding` 块里，结果照常发布；但它不进可选点，也不算欠测。
#[tokio::test]
async fn an_observed_mismatch_is_published_but_never_selectable() {
    let ledger = leaked_ledger();
    let mut records = matching_records();
    records[0].outbound = "someone-else".to_string();
    let readback = Readback::new(
        ReadbackMode::Observe,
        FakeWitness::with(records),
        SpeedBindingContext::default(),
    );
    let mut events = pool_events(SpeedTestOrigin::Schedule)
        .with_ledger(ledger)
        .with_readback(&readback);
    let (results, collected) = readback_round(&readback, &mut events).await;

    assert_eq!(
        crate::commands::speedtest::round_results_json(&results)["a"],
        json!(120),
        "只观测：数值照发"
    );
    let a = binding_of(&collected, "a");
    assert_eq!(a["verdict"], json!("mismatch"));
    assert_eq!(a["carriedBy"]["tag"], json!("someone-else"));

    let fps = fp_map(&[("a", "fp-a"), ("b", "fp-b"), ("c", "fp-c")]);
    let all = ids(&["a", "b", "c"]);
    let read = ledger.candidates(&all, &ledger_view(&fps));
    assert_eq!(
        read.selectable
            .iter()
            .map(|candidate| candidate.node_id.as_str())
            .collect::<Vec<_>>(),
        vec!["b", "c"]
    );
    assert_eq!(
        read.excluded,
        vec![(
            "a".to_string(),
            measurement_ledger::Exclusion::BindingMismatch
        )]
    );
    assert!(read.covers_all_testable(), "它有当前结果，不算没覆盖");
    assert_eq!(
        ledger.current_results(&all, &ledger_view(&fps)).len(),
        3,
        "调度器不会因为读回不符而反复补测它"
    );
}

/// 限时内没有记录：数值照发、判 `unverified`，等待不计入测量值（与不做读回时逐毫秒相同）；
/// 未验证的结果照常可选，并被计数。
#[tokio::test(start_paused = true)]
async fn an_unverified_readback_publishes_the_same_value_and_stays_selectable() {
    async fn round(
        readback: &Readback,
        events: &mut RunEvents,
    ) -> (Vec<(String, Value)>, Duration) {
        let mut collected: Vec<(String, Value)> = Vec::new();
        let t0 = Instant::now();
        drive_pool_slots(
            &three_nodes(),
            2,
            &superseded_at(0),
            &SpeedTestCancel::default(),
            &|| Some(5),
            |_, _| async { true },
            plain(|port| async move {
                let started = Instant::now();
                tokio::time::sleep(Duration::from_millis(40)).await;
                Probed {
                    measured: Ok(u32::try_from(started.elapsed().as_millis()).unwrap()),
                    source_port: Some(port),
                }
            }),
            &mut events.sink(|ev: &str, payload: Value| collected.push((ev.to_string(), payload))),
            &[10000, 10001],
            readback,
        )
        .await;
        (collected, t0.elapsed())
    }
    let latencies = |collected: &[(String, Value)]| -> Vec<Value> {
        result_events(collected)
            .iter()
            .map(|payload| json!([payload["serverId"], payload["latency"]]))
            .collect()
    };

    let mut baseline = pool_events(SpeedTestOrigin::Schedule).with_ledger(leaked_ledger());
    let (without, plain_took) = round(&Readback::off(), &mut baseline).await;

    // 流建起来了，但一条记录都不来。
    let ledger = leaked_ledger();
    let witness = Arc::new(StreamWitness::spawn(async {
        Ok::<_, String>(futures::stream::pending::<Frame>())
    }));
    let readback = Readback::new(
        ReadbackMode::Enforce,
        witness.clone(),
        SpeedBindingContext::default(),
    );
    let mut events = pool_events(SpeedTestOrigin::Schedule)
        .with_ledger(ledger)
        .with_readback(&readback);
    let (with, took) = round(&readback, &mut events).await;

    assert_eq!(
        latencies(&with),
        latencies(&without),
        "读回的等待不进测量值"
    );
    assert_eq!(latencies(&with).len(), 3);
    assert_eq!(latencies(&with)[0][1], json!(40));
    // 正向对照：等待确实发生了（同一个槽先后两个节点各等满一次上限），只是没算进数值。
    assert_eq!(witness.max_wait_ms(), READBACK_WAIT_MS);
    assert_eq!(
        took - plain_took,
        Duration::from_millis(2 * READBACK_WAIT_MS)
    );
    for id in ["a", "b", "c"] {
        let binding = binding_of(&with, id);
        assert_eq!(binding["verdict"], json!("unverified"), "{id}");
        assert_eq!(binding["source"], json!("none"), "{id}");
        assert!(binding.get("carriedBy").is_none(), "{id}");
    }
    let fps = fp_map(&[("a", "fp-a"), ("b", "fp-b"), ("c", "fp-c")]);
    let read = ledger.candidates(&ids(&["a", "b", "c"]), &ledger_view(&fps));
    assert_eq!(read.selectable.len(), 3, "未验证的结果照常可选");
    assert_eq!(read.unverified, ids(&["a", "b", "c"]), "但被计数");
    let line = events.summary.expect("汇总行");
    assert!(
        line.contains(" unverified=3 observed=0 stream=closed max_wait_ms=300"),
        "汇总行：{line}"
    );
}

/// 见证流建不起来：本轮不被拒绝，全部结果照发并判 `unverified`，汇总行里流的状态是失败。
#[tokio::test]
async fn a_witness_stream_that_cannot_open_does_not_reject_the_round() {
    let witness = Arc::new(StreamWitness::spawn(async {
        Err::<futures::stream::Pending<Frame>, _>("connection refused")
    }));
    let readback = Readback::new(
        ReadbackMode::Enforce,
        witness.clone(),
        SpeedBindingContext::default(),
    );
    let mut events = pool_events(SpeedTestOrigin::Schedule)
        .with_ledger(leaked_ledger())
        .with_readback(&readback);
    let (results, collected) = readback_round(&readback, &mut events).await;
    assert_eq!(results.len(), 3, "三个节点都出了值");
    for id in ["a", "b", "c"] {
        assert_eq!(binding_of(&collected, id)["verdict"], json!("unverified"));
    }
    assert_eq!(witness.state(), WitnessState::Failed);
    let line = events.summary.expect("汇总行");
    assert!(
        line.contains(" confirmed=0 mismatch=0 unverified=3 observed=0 stream=failed "),
        "汇总行：{line}"
    );
}

/// 「关闭」档：不向见证发任何查询，`binding` 块只有策略与请求的节点，汇总行没有读回一段。
#[tokio::test]
async fn readback_off_only_labels_policy_and_requested_node() {
    let witness = FakeWitness::with(matching_records());
    let readback = Readback::new(
        ReadbackMode::Off,
        witness.clone(),
        ctx_endpoints(&["tag-b"]),
    );
    let mut events = pool_events(SpeedTestOrigin::Schedule)
        .with_ledger(leaked_ledger())
        .with_readback(&readback);
    let (results, collected) = readback_round(&readback, &mut events).await;
    assert_eq!(results.len(), 3);
    assert_eq!(witness.lookups.load(Ordering::SeqCst), 0, "关闭档不查见证");
    assert_eq!(
        *binding_of(&collected, "a"),
        json!({ "policy": "slot_pin", "requestedTag": "tag-a", "requestedKind": "outbound" })
    );
    assert_eq!(
        *binding_of(&collected, "b"),
        json!({ "policy": "slot_pin", "requestedTag": "tag-b", "requestedKind": "endpoint" })
    );
    assert!(!events.summary.expect("汇总行").contains("读回"));
}

/// 见证流永不结束、测量永不返回：取消之后，终态发出那一刻这条流已经析构，不只是被请求中止。
#[tokio::test(start_paused = true)]
async fn the_witness_stream_is_gone_before_the_terminal_event() {
    struct Endless(Arc<AtomicBool>);
    impl futures::Stream for Endless {
        type Item = Frame;
        fn poll_next(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            std::task::Poll::Pending
        }
    }
    impl Drop for Endless {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    let dropped = Arc::new(AtomicBool::new(false));
    let witness = Arc::new(StreamWitness::spawn({
        let dropped = Arc::clone(&dropped);
        async move { Ok::<_, String>(Endless(dropped)) }
    }));
    let readback = Readback::new(
        ReadbackMode::Observe,
        witness.clone(),
        SpeedBindingContext::default(),
    );
    let cancel = SpeedTestCancel::default();
    let dropped_at_done = Arc::new(AtomicBool::new(false));
    let nodes = three_nodes();
    let run = async {
        drive_pool_slots(
            &nodes,
            2,
            &superseded_at(0),
            &cancel,
            &|| None,
            |_, _| async { true },
            plain(|_| std::future::pending::<Measured>()),
            &mut |event: &str, _: Value| {
                if event == EVENT_SPEED_TEST_DONE {
                    dropped_at_done.store(dropped.load(Ordering::SeqCst), Ordering::SeqCst);
                }
            },
            &[10000, 10001],
            &readback,
        )
        .await
    };
    let (_, outcome) = tokio::join!(run, async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            witness.state(),
            WitnessState::Established,
            "对照：流建起来了"
        );
        assert!(!dropped.load(Ordering::SeqCst), "对照：取消之前流还在");
        cancel.cancel(InterruptReason::Cancelled);
    })
    .0;
    assert_eq!(outcome, "interrupted");
    assert!(
        dropped_at_done.load(Ordering::SeqCst),
        "终态发出时读回用的连接事件流必须已经关闭"
    );
    assert_eq!(witness.state(), WitnessState::Closed);
}

/// 回退腿与出口伴测的一次测量：经 `inbound`、源端口 40001，测出 88；见证里只有 `leaf` 这一条。
struct SystemCase {
    inbound: LocalInbound,
    leaf: Option<&'static str>,
    mode: ReadbackMode,
    attribution: SystemAttribution,
}

impl SystemCase {
    fn readback(&self) -> (Readback, Arc<FakeWitness>) {
        let witness = FakeWitness::with(
            self.leaf
                .map(|leaf| conn_record(self.inbound.tag(), 40001, leaf, "vless"))
                .into_iter()
                .collect(),
        );
        (
            Readback::new(self.mode, witness.clone(), SpeedBindingContext::default()),
            witness,
        )
    }

    /// 经生产的回退腿驱动函数与盖章出口跑一次，结果入 `ledger`。
    async fn run(
        &self,
        ledger: &'static MeasurementLedger,
    ) -> (RoundResults, Vec<(String, Value)>) {
        let (readback, witness) = self.readback();
        let mut events = RunEvents::new(
            "52",
            &request(
                SpeedTestOrigin::Manual,
                MeasurePath::of_local_inbound(self.inbound),
                &["srv-active"],
            ),
            main_instance(),
            None,
            BTreeMap::new(),
            None,
        )
        .with_ledger(ledger)
        .with_readback(&readback);
        let mut collected: Vec<(String, Value)> = Vec::new();
        let closed_at_done = AtomicBool::new(false);
        let (results, outcome) = drive_fallback_measure(
            "srv-active",
            &superseded_at(0),
            &SpeedTestCancel::default(),
            &|| None,
            plain_once(|| async {
                Probed {
                    measured: Ok(88),
                    source_port: Some(40001),
                }
            }),
            &mut events.sink(|ev: &str, payload: Value| {
                if ev == EVENT_SPEED_TEST_DONE {
                    closed_at_done.store(witness.closed.load(Ordering::SeqCst), Ordering::SeqCst);
                }
                collected.push((ev.to_string(), payload));
            }),
            &SystemProbe {
                inbound: self.inbound,
                selected_tag: Some("tag-active"),
                readback: &readback,
                attribution: self.attribution,
            },
        )
        .await;
        assert_eq!(outcome, "completed");
        assert!(
            closed_at_done.load(Ordering::SeqCst),
            "终态发出时见证已关闭"
        );
        (results, collected)
    }
}

fn system_entries(ledger: &MeasurementLedger, fps: &BTreeMap<String, String>, id: &str) -> usize {
    // 只有非候选路径记录的节点读出来是 `NonCandidatePath`；一条都没有是 `NeverMeasured`。
    let read = ledger.candidates(&ids(&[id]), &ledger_view(fps));
    usize::from(read.excluded[0].1 == measurement_ledger::Exclusion::NonCandidatePath)
}

/// 走用户规则的测量被规则送去了 direct：结果不带任何节点归属（不发事件、不进返回值），只以
/// 「系统路径」的名义入账；选中节点名下没有多出记录。
#[tokio::test]
async fn a_user_routed_result_carried_by_direct_belongs_to_no_node() {
    let ledger = leaked_ledger();
    let (results, collected) = SystemCase {
        inbound: LocalInbound::Mixed,
        leaf: Some("direct"),
        mode: ReadbackMode::Observe,
        attribution: SystemAttribution::LeafMatch,
    }
    .run(ledger)
    .await;

    assert!(results.is_empty(), "不写选中节点的延迟：{results:?}");
    assert!(result_events(&collected).is_empty(), "不向外发逐节点结果");
    let done = sole_done_payload(&collected);
    assert_eq!(done["pending"], json!(["srv-active"]), "选中节点本轮没有值");
    let fps = BTreeMap::new();
    assert_eq!(system_entries(ledger, &fps, "srv-active"), 0);
    assert_eq!(
        system_entries(ledger, &fps, SYSTEM_PATH_ID),
        1,
        "结果记在系统路径名下"
    );
    assert_eq!(ledger.len(), 1);
}

/// 走用户规则的测量被规则送去了另一个节点：那个节点已有的候选延迟不被这条结果覆盖。
#[tokio::test]
async fn a_user_routed_result_never_overwrites_a_node_candidate_latency() {
    let ledger = leaked_ledger();
    let digest = polaris_updater::sha256_hex(DEFAULT_SPEED_TEST_URL.as_bytes());
    let seeded = ResultIdentity {
        url_digest: digest.clone(),
        ..identity(1, 1)
    };
    ledger.record("srv-other", Ok(77), seeded.clone());
    let (results, _) = SystemCase {
        inbound: LocalInbound::Mixed,
        leaf: Some("tag-other"),
        mode: ReadbackMode::Observe,
        attribution: SystemAttribution::LeafMatch,
    }
    .run(ledger)
    .await;
    assert!(results.is_empty());
    let entry = ledger.candidate_entry("srv-other", &digest).unwrap();
    assert_eq!((entry.measured, entry.identity), (Ok(77), seeded));
    assert_eq!(ledger.len(), 2, "系统路径的结果另占一条");
}

/// 走用户规则的测量确实经由选中节点：照旧写进它的延迟，`binding` 块如实带出承载出站。
#[tokio::test]
async fn a_user_routed_result_carried_by_the_selected_node_is_written_to_it() {
    let ledger = leaked_ledger();
    let (results, collected) = SystemCase {
        inbound: LocalInbound::Mixed,
        leaf: Some("tag-active"),
        mode: ReadbackMode::Observe,
        attribution: SystemAttribution::LeafMatch,
    }
    .run(ledger)
    .await;
    assert_eq!(
        crate::commands::speedtest::round_results_json(&results)["srv-active"],
        json!(88)
    );
    let events = result_events(&collected);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["serverId"], json!("srv-active"));
    assert_eq!(events[0]["latency"], json!(88));
    assert_eq!(events[0]["identity"]["path"], json!("system"));
    let binding = &events[0]["binding"];
    assert_eq!(binding["policy"], json!("user_route"));
    assert_eq!(binding["verdict"], json!("observed"));
    assert_eq!(binding["carriedBy"]["tag"], json!("tag-active"));
    assert!(binding.get("requestedTag").is_none(), "这类测量不指定节点");
    assert_eq!(system_entries(ledger, &BTreeMap::new(), "srv-active"), 1);
}

/// 走用户规则的测量**没读到**承载出站（流没建起来、限时内没到、流已断）：照旧写进选中节点的
/// 延迟，`binding` 块如实标 `unverified`。读回通道出故障不该让这条测量失效。
#[tokio::test]
async fn an_unread_user_routed_result_is_still_written_to_the_selected_node() {
    let ledger = leaked_ledger();
    let (results, collected) = SystemCase {
        inbound: LocalInbound::Mixed,
        leaf: None,
        mode: ReadbackMode::Observe,
        attribution: SystemAttribution::LeafMatch,
    }
    .run(ledger)
    .await;
    assert_eq!(
        crate::commands::speedtest::round_results_json(&results)["srv-active"],
        json!(88)
    );
    let events = result_events(&collected);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["serverId"], json!("srv-active"));
    assert_eq!(events[0]["latency"], json!(88));
    assert_eq!(events[0]["identity"]["path"], json!("system"));
    assert_eq!(
        events[0]["binding"],
        json!({ "policy": "user_route", "verdict": "unverified", "source": "none" })
    );
    assert_eq!(sole_done_payload(&collected)["pending"], json!([]));
    assert_eq!(system_entries(ledger, &BTreeMap::new(), "srv-active"), 1);
    assert_eq!(system_entries(ledger, &BTreeMap::new(), SYSTEM_PATH_ID), 0);
}

/// 归属的其余各格：读到了且不是选中节点才不写，两个回退
/// 开关各自回到旧行为。
#[tokio::test]
async fn system_result_attribution_table() {
    use LocalInbound::{Mixed, ProbeProxy};
    use ReadbackMode::{Enforce, Observe, Off};
    use SystemAttribution::{LeafMatch, SelectedNode};
    for (inbound, leaf, mode, attribution, written, path) in [
        // 走用户规则：读到的叶子不是选中节点才不写。
        (
            Mixed,
            Some("tag-active"),
            Observe,
            LeafMatch,
            true,
            "system",
        ),
        (
            Mixed,
            Some("tag-active"),
            Enforce,
            LeafMatch,
            true,
            "system",
        ),
        (Mixed, Some("direct"), Observe, LeafMatch, false, "system"),
        (Mixed, Some("direct"), Enforce, LeafMatch, false, "system"),
        (Mixed, None, Observe, LeafMatch, true, "system"),
        (Mixed, None, Enforce, LeafMatch, true, "system"),
        // 回退：归属口径取旧行为，或读回关闭。
        (Mixed, Some("direct"), Observe, SelectedNode, true, "system"),
        (Mixed, None, Observe, SelectedNode, true, "system"),
        (Mixed, Some("direct"), Off, LeafMatch, true, "system"),
        // 选中出口也可能在探测期间切走，实际承载者不符就不记在原节点上。
        (
            ProbeProxy,
            Some("tag-active"),
            Observe,
            LeafMatch,
            true,
            "selected",
        ),
        (
            ProbeProxy,
            Some("direct"),
            Observe,
            LeafMatch,
            false,
            "selected",
        ),
        (ProbeProxy, None, Observe, LeafMatch, true, "selected"),
    ] {
        let case = SystemCase {
            inbound,
            leaf,
            mode,
            attribution,
        };
        let (results, collected) = case.run(leaked_ledger()).await;
        let label = format!("{inbound:?} 叶子 {leaf:?} {mode:?} {attribution:?}");
        assert_eq!(results.contains_key("srv-active"), written, "{label}");
        let events = result_events(&collected);
        assert_eq!(events.len(), usize::from(written), "{label}");
        if let Some(event) = events.first() {
            assert_eq!(event["identity"]["path"], json!(path), "{label}");
            assert_eq!(
                event["binding"]["policy"],
                json!(if inbound == Mixed {
                    "user_route"
                } else {
                    "selected_pin"
                }),
                "{label}"
            );
        }
    }
}

/// 回退腿与伴测共用的一次测量：先等见证流，再测，出值之后才读回；伴测读完即把流关到底。
#[tokio::test]
async fn a_system_measurement_waits_measures_reads_back_then_closes() {
    let witness = FakeWitness::with(vec![conn_record("mixed-in", 40001, "tag-sel", "vless")]);
    let readback = Readback::new(
        ReadbackMode::Observe,
        witness.clone(),
        SpeedBindingContext::default(),
    );
    let probe = SystemProbe {
        inbound: LocalInbound::Mixed,
        selected_tag: Some("tag-sel"),
        readback: &readback,
        attribution: SystemAttribution::LeafMatch,
    };
    let measure = || async {
        witness.note("measure");
        Probed {
            measured: Ok(66),
            source_port: Some(40001),
        }
    };
    let (measured, record) = measure_system(&probe, plain_once(measure)).await;
    assert_eq!(measured, Ok(66));
    assert_eq!(
        record.map(|record| record.outbound).as_deref(),
        Some("tag-sel")
    );
    assert_eq!(witness.calls(), ["ready", "measure", "lookup"]);
    assert!(
        !witness.closed.load(Ordering::SeqCst),
        "回退腿由驱动函数在终态前关"
    );

    witness.calls.lock().unwrap().clear();
    let (measured, _) = companion_measure(&probe, plain_once(measure)).await;
    assert_eq!(measured, Ok(66));
    assert_eq!(witness.calls(), ["ready", "measure", "lookup", "close"]);
    assert!(
        witness.closed.load(Ordering::SeqCst),
        "伴测返回时流已经关到底，结果在这之后才发"
    );
}

/// 归属「系统路径」的结果在汇总行里单列，不混进节点的成功与失败数。
#[tokio::test]
async fn system_path_results_are_counted_apart_in_the_summary() {
    let case = SystemCase {
        inbound: LocalInbound::Mixed,
        leaf: Some("direct"),
        mode: ReadbackMode::Observe,
        attribution: SystemAttribution::LeafMatch,
    };
    let (readback, _witness) = case.readback();
    let mut events = RunEvents::new(
        "53",
        &request(
            SpeedTestOrigin::Manual,
            MeasurePath::System,
            &["srv-active"],
        ),
        main_instance(),
        None,
        BTreeMap::new(),
        None,
    )
    .with_ledger(leaked_ledger())
    .with_readback(&readback);
    drive_fallback_measure(
        "srv-active",
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| None,
        plain_once(|| async {
            Probed {
                measured: Ok(88),
                source_port: Some(40001),
            }
        }),
        &mut events.sink(|_, _| {}),
        &SystemProbe {
            inbound: LocalInbound::Mixed,
            selected_tag: Some("tag-active"),
            readback: &readback,
            attribution: SystemAttribution::LeafMatch,
        },
    )
    .await;
    let line = events.summary.expect("汇总行");
    assert!(line.contains(" succeeded=0 failed=0 "), "汇总行：{line}");
    assert!(
        line.contains(" unmeasured=1 "),
        "选中节点本轮没有值：{line}"
    );
    assert!(line.contains(" system_path=1"), "汇总行：{line}");
}

/// 出口伴测沿用同一归属判据，分流到其他叶子出站时记给系统路径。
#[test]
fn companion_result_follows_the_same_attribution() {
    let recorded_result = |inbound: LocalInbound, leaf: Option<&str>| {
        let readback = Readback::new(
            ReadbackMode::Observe,
            Arc::new(NoWitness),
            SpeedBindingContext::default(),
        );
        let ledger = leaked_ledger();
        let mut events = RunEvents::new(
            "44",
            &request(
                SpeedTestOrigin::Companion,
                MeasurePath::of_local_inbound(inbound),
                &["srv"],
            ),
            main_instance(),
            None,
            BTreeMap::new(),
            None,
        )
        .with_ledger(ledger);
        let result = companion_result(
            "srv",
            66,
            None,
            &SystemProbe {
                inbound,
                selected_tag: Some("tag-srv"),
                readback: &readback,
                attribution: SystemAttribution::LeafMatch,
            },
            leaf.map(|leaf| conn_record(inbound.tag(), 40001, leaf, "vless")),
        );
        assert!(events
            .stamp(
                EVENT_SPEED_TEST_RESULT,
                MeasurementEvent::Result(result.clone())
            )
            .is_none());
        assert_eq!(ledger.len(), 1);
        result
    };
    let hit = recorded_result(LocalInbound::Mixed, Some("tag-srv"));
    assert_eq!(hit.node_id, "srv");
    assert_eq!(hit.measured, Ok(66));
    assert_eq!(hit.binding.unwrap().verdict, Some(BindingVerdict::Observed));
    let diverted = recorded_result(LocalInbound::Mixed, Some("direct"));
    assert_eq!(diverted.node_id, SYSTEM_PATH_ID);
    let unread = recorded_result(LocalInbound::Mixed, None);
    assert_eq!(unread.node_id, "srv");
    assert_eq!(unread.measured, Ok(66));
    assert_eq!(
        unread.binding.unwrap().verdict,
        Some(BindingVerdict::Unverified)
    );
    let diverted = recorded_result(LocalInbound::ProbeProxy, Some("direct"));
    assert_eq!(diverted.node_id, SYSTEM_PATH_ID);
    let pinned = recorded_result(LocalInbound::ProbeProxy, None);
    assert_eq!(pinned.node_id, "srv");
    let binding = pinned.binding.unwrap();
    assert_eq!(binding.policy, RoutePolicy::SelectedPin);
    assert_eq!(binding.verdict, Some(BindingVerdict::Unverified));
}

/// 可选点判据的增补：读回不符永不可选；钉到选中出口、走用户规则、临时核的结果永不可选；
/// 未验证与没有读回的照常可选。
#[test]
fn selectability_with_binding_and_policy() {
    let with = |binding: Option<BindingVerdict>| ResultIdentity {
        binding,
        ..identity(1, 1)
    };
    for (binding, selectable) in [
        (None, true),
        (Some(BindingVerdict::Confirmed), true),
        (Some(BindingVerdict::Unverified), true),
        (Some(BindingVerdict::Mismatch), false),
    ] {
        assert_eq!(
            is_selectable(&Ok(50), &with(binding), &CURRENT),
            selectable,
            "{binding:?}"
        );
    }
    for (path, instance) in [
        (MeasurePath::Selected, main_instance()),
        (MeasurePath::System, main_instance()),
        (MeasurePath::Candidate, CoreInstance::Temp),
    ] {
        let other = ResultIdentity {
            path,
            instance,
            binding: Some(BindingVerdict::Confirmed),
            ..identity(1, 1)
        };
        assert!(
            !is_selectable(&Ok(50), &other, &CURRENT),
            "{path:?} {instance:?}"
        );
    }
    // 存放键含策略：同一节点下四种策略各占一条。
    let keys: BTreeSet<ResultKey> = [
        (MeasurePath::Candidate, main_instance()),
        (MeasurePath::Candidate, CoreInstance::Temp),
        (MeasurePath::Selected, main_instance()),
        (MeasurePath::System, main_instance()),
    ]
    .into_iter()
    .map(|(path, instance)| {
        result_key(
            "n",
            &ResultIdentity {
                path,
                instance,
                ..identity(1, 1)
            },
        )
    })
    .collect();
    assert_eq!(keys.len(), 4);
}

/// 🔵 **源门**：测速模块只经探针槽入口换选，槽的 selector tag 恒以 `probe-selector-` 开头；
/// 不出现带锁的 selector 写入口、通用的换选入口与内核的 `URLTest`。
#[test]
fn speed_test_modules_only_repoint_probe_slots() {
    let mut files = vec![
        (
            "commands/speedtest.rs".to_string(),
            crate::test_support::crate_source("commands/speedtest.rs"),
        ),
        (
            "runtime/speedtest.rs".to_string(),
            crate::test_support::crate_source("runtime/speedtest.rs"),
        ),
    ];
    files.extend(crate::test_support::module_files("commands/speedtest"));
    files.extend(crate::test_support::module_files("runtime/speedtest"));
    // 切点自检：子目录里的生产文件确实进了取材面。
    for expected in ["witness.rs", "android.rs"] {
        assert!(
            files.iter().any(|(path, _)| path.ends_with(expected)),
            "取材面缺 {expected}：{:?}",
            files.iter().map(|(path, _)| path).collect::<Vec<_>>()
        );
    }
    let mut slot_calls = 0;
    for (path, source) in &files {
        let code = polaris_source_probe::mask_comments_and_strings(source);
        for banned in [
            "hot_switch_selector",
            "select_outbound",
            "set_clash_mode",
            "url_test",
            "URLTest",
            "UrlTest",
        ] {
            assert_eq!(occurrences(&code, banned), 0, "{path} 不得出现 {banned}");
        }
        slot_calls += occurrences(&code, "probe_select_slot_on_graph(")
            + occurrences(&code, "probe_select_slot(")
            + occurrences(&code, "probe_select_slot_bound(");
    }
    assert!(
        slot_calls >= 4,
        "对照：测速模块确实在换选探针槽（{slot_calls} 处）"
    );

    // 换选和归还都只写探针槽。
    let proxy = crate_code("runtime/proxy.rs");
    let slot = crate::commands::guard_scan::impl_method_body(
        &proxy,
        "    pub async fn probe_select_slot(",
    );
    assert_eq!(occurrences(&slot, "select_outbound("), 1);
    assert!(
        slot.contains(r#".select_outbound(&format!("probe-selector-{slot}"), member_tag)"#),
        "{slot}"
    );
    let bound = crate_code("runtime/proxy/prerequisite.rs");
    let ticket = crate::commands::guard_scan::top_level_fn_body(
        &bound,
        "pub(super) async fn select_ticket_probe<",
    );
    assert_eq!(occurrences(&ticket, "select_outbound("), 1);
    assert!(
        ticket.contains(r#".select_outbound(&format!("probe-selector-{slot}"), member_tag)"#),
        "{ticket}"
    );
}

/// 归属判据的纯函数面：没读到一律照旧记在选中节点名下（无论选中节点有没有 tag）；读到了就比，
/// 选中节点不在起核快照里（没有 tag）算读到且不等。
#[test]
fn attribution_when_nothing_was_read_or_the_selected_node_is_unknown() {
    let belongs = |carried_by, selected_tag| {
        system_result_belongs_to_node(
            ReadbackMode::Observe,
            SystemAttribution::LeafMatch,
            carried_by,
            selected_tag,
        )
    };
    assert!(belongs(None, None));
    assert!(belongs(None, Some("tag")));
    assert!(!belongs(Some("direct"), None));
    assert!(!belongs(Some("other"), Some("tag")));
    assert!(belongs(Some("tag"), Some("tag")));
}

/// 🔵 **接线守卫**：五个生产入口各开一条见证流、用的都是生效的档位常量与起核快照里的静态取材，
/// 并把它接到驱动函数、测量闭包（登记）与汇总出口；回退腿与出口伴测的入站、选中节点 tag 与归属
/// 口径取自生产取材，不是字面量。
#[test]
fn production_entries_wire_the_readback() {
    let manual = compact_production_fn("async fn run_manual_speed_test(");
    let pool = compact_production_fn("async fn run_pool_speed_test(");
    let failover = compact_production_fn("pub(crate) async fn probe_runtime_candidates(");
    let scheduled = compact_production_fn("pub(crate) async fn run_scheduled_round(");
    let companion = compact_production_fn("pub(crate) fn spawn_runtime_warm_rtt_probe(");

    // 手动测速的池腿与回退腿各开一条；端点经运行时按票据裁定。
    assert!(manual.contains(
        "letopen_readback=||{Readback::open(BINDING_READBACK,\
         proxy.readback_binding(ticket.as_ref()),proxy.speed_binding_context(),\
         WatchedInbounds::ProbePool,)};"
    ));
    assert!(manual.contains(
        "letreadback=Readback::open(BINDING_READBACK,proxy.readback_binding(ticket.as_ref()),\
         proxy.speed_binding_context(),WatchedInbounds::One(local_proxy.inbound.tag()),);"
    ));
    assert!(manual.contains("done,&open_readback,)"));
    // 池腿：零可测的早退在前，开流在后。
    let zero = pool.find("zero_testable_envelope(").unwrap();
    let opened = pool
        .find("letreadback=&open_readback();")
        .expect("池腿自己开流");
    assert!(zero < opened, "零可测时不建读回流");
    assert_eq!(occurrences(&pool, "open_readback()"), 1);
    assert!(pool.contains(".with_readback(readback);"));
    assert!(pool.contains("targets.pool_ports.as_slice(),&muttrace,readback,scope.as_ref().map(|scope|(scope,url,false)),"));

    assert!(pool.contains("measure_slot(&readback,slot,port,auth.as_ref(),&url,probe)"));
    assert!(manual.contains(".with_readback(&readback);"));
    assert!(manual.contains(
        "measure_inbound(&readback,local_proxy.inbound.tag(),local_proxy.port,\
         local_proxy.auth.as_ref(),&url,ConnectProbe::Standard,)"
    ));
    for (name, body) in [("回退腿", &manual), ("出口伴测", &companion)] {
        assert_eq!(
            occurrences(
                body,
                "inbound:local_proxy.inbound,selected_tag:selected_tag.as_deref(),\
                 readback:&readback,attribution:SYSTEM_PATH_ATTRIBUTION,"
            ),
            1,
            "{name}"
        );
        assert_eq!(
            occurrences(
                body,
                "path:MeasurePath::of_local_inbound(local_proxy.inbound),"
            ),
            1,
            "{name}"
        );
    }
    assert!(manual.contains("proxy.management_target_for(&active).map("));
    assert!(companion.contains("proxy.management_target_for(&active_id).map("));
    assert!(companion.contains("letbinding_context=proxy.speed_binding_context();"));
    assert!(companion.contains(
        "Readback::open(BINDING_READBACK,endpoint,binding_context,\
         WatchedInbounds::One(local_proxy.inbound.tag()),);"
    ));
    assert!(companion.contains(
        "companion_measure(&probe,||{measure_inbound(&readback,local_proxy.inbound.tag(),\
         local_proxy.port,local_proxy.auth.as_ref(),&request.url,ConnectProbe::Standard,)}).await;"
    ));

    for (name, body) in [("后台探测", &failover), ("周期一轮", &scheduled)] {
        assert_eq!(
            occurrences(
                body,
                "Readback::open(BINDING_READBACK,proxy.readback_binding(None),\
                 proxy.speed_binding_context(),WatchedInbounds::ProbePool,)"
            ),
            1,
            "{name}"
        );
        assert_eq!(
            occurrences(
                body,
                if name == "周期一轮" {
                    "measure_slot(&readback,slot,port,auth.as_ref(),&url,connect_probe).await"
                } else {
                    "measure_slot(&readback,slot,port,auth.as_ref(),&url,probe).await"
                }
            ),
            1,
            "{name}"
        );
    }
    assert!(failover.contains(".with_readback(&readback);"));
    let core = compact_production_fn("async fn drive_runtime_probe<");
    assert!(core.contains("candidate_probes(candidates,&raw,&trace.mismatch_skipped)"));
    // 周期一轮的编排核：没拿到闸、零可测、领不到运行号的三处早退都在开流之前。
    let round = compact_production_fn("pub(crate) async fn drive_scheduled_round<");
    assert!(round.contains("scope.as_ref().map(|scope|(scope,input.url,true))"));
    assert!(failover.contains("Some((scope,url,true))"));
    let opened = round
        .find("letreadback=(deps.open_readback)();")
        .expect("编排核自己开流");
    assert_eq!(occurrences(&round, "(deps.open_readback)()"), 1);
    for early in [
        "returnScheduledRound::Busy(deps.gate.holder());",
        "ifwidth==0{returnScheduledRound::Ran(report);}",
        "next_speed_test_run_id(deps.sequence)else{returnScheduledRound::Ran(report);};",
    ] {
        let at = round
            .find(early)
            .unwrap_or_else(|| panic!("找不到早退 {early}"));
        assert!(at < opened, "{early} 必须在开流之前");
    }
    assert!(scheduled.contains("open_readback:&open_readback,"));
    assert!(scheduled.contains("letreadback=round_readback.get().cloned();"));

    // 生效的档位：首发只观测；系统路径结果按叶子出站归属。
    let whole: String = polaris_source_probe::mask_comments_and_strings(
        &crate::test_support::crate_source("commands/speedtest.rs"),
    )
    .chars()
    .filter(|ch| !ch.is_whitespace())
    .collect();
    assert!(whole.contains("constBINDING_READBACK:ReadbackMode=ReadbackMode::Observe;"));
    assert!(whole
        .contains("constSYSTEM_PATH_ATTRIBUTION:SystemAttribution=SystemAttribution::LeafMatch;"));
}

/// `binding` 块的静态取材：承载出站自带的前置出站（读到了取叶子的，没读到取请求节点的）与命中
/// 规则的名字，都来自起核快照。
#[tokio::test]
async fn binding_carries_the_static_detour_and_the_rule_name() {
    let mut records = matching_records();
    records.remove(1); // b 没读到
    let context = SpeedBindingContext {
        endpoint_tags: id_set(&["tag-b"]),
        static_detours: BTreeMap::from([
            ("tag-a".to_string(), "front-a".to_string()),
            ("tag-b".to_string(), "front-b".to_string()),
        ]),
        rule_names: BTreeMap::from([(
            "inbound=probe-in-0 => route".to_string(),
            "我的规则".to_string(),
        )]),
    };
    let readback = Readback::new(ReadbackMode::Observe, FakeWitness::with(records), context);
    let mut events = pool_events(SpeedTestOrigin::Schedule).with_ledger(leaked_ledger());
    let (_, collected) = readback_round(&readback, &mut events).await;
    let a = binding_of(&collected, "a");
    assert_eq!(a["staticDetour"], json!("front-a"));
    assert_eq!(a["ruleName"], json!("我的规则"));
    let b = binding_of(&collected, "b");
    assert_eq!(b["verdict"], json!("unverified"));
    assert_eq!(b["staticDetour"], json!("front-b"), "没读到时取请求节点的");
    assert_eq!(b["requestedKind"], json!("endpoint"));
    assert!(b.get("ruleName").is_none());
    let c = binding_of(&collected, "c");
    assert!(c.get("staticDetour").is_none(), "没有前置出站就不带");
    assert_eq!(c["requestedKind"], json!("outbound"));
}

/// 跑一轮故障切换腿的编排核：三个候选 a、b、c，源端口按起测顺序取 40001 起。
async fn runtime_probe(
    readback: &Readback,
    measure: impl Fn(u16) -> Measured + Send + Sync + 'static,
) -> BTreeMap<String, CandidateProbe> {
    let measure = Arc::new(measure);
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut events = pool_events(SpeedTestOrigin::Failover).with_ledger(leaked_ledger());
    let mut sink = events.sink(|_, _| {});
    let batch = drive_runtime_probe(
        &three_nodes(),
        2,
        &superseded_at(0),
        &SpeedTestCancel::default(),
        |_, _| async { true },
        |_, _, _| {
            let n = u16::try_from(calls.fetch_add(1, Ordering::SeqCst)).unwrap();
            let measure = Arc::clone(&measure);
            async move {
                let measured = measure(n);
                Probed {
                    measured,
                    // 连不上本机探针口的测量没有源端口。
                    source_port: (!measured.is_err_and(|failure| failure.kind == FailKind::Local))
                        .then_some(40001 + n),
                }
            }
        },
        &mut sink,
        &[10000, 10001],
        readback,
        None,
    )
    .await;
    match batch {
        RuntimeProbeBatch::Completed(probes) => probes,
        other => panic!("一轮应当完成：{other:?}"),
    }
}

/// CONNECT 错载或强制读回不符的候选都记为缺席。
/// 只剩「被跳过 + 失败」时裁定为不下结论，不是全部不可用。
#[tokio::test]
async fn failover_tells_a_binding_mismatch_apart_from_a_failed_node() {
    use crate::runtime::auto_switch::{judge_probes, ProbeVerdict};
    let mut records = matching_records();
    records[0].outbound = "someone-else".to_string();
    let readback = Readback::new(
        ReadbackMode::Enforce,
        FakeWitness::with(records),
        SpeedBindingContext::default(),
    );
    let probes = runtime_probe(&readback, |n| if n == 1 { Err(TIMED_OUT) } else { Ok(120) }).await;
    let without_readback = runtime_probe(&Readback::off(), |n| match n {
        0 => Err(MeasureFailure::new(
            FailPhase::Connect,
            FailKind::BindingMismatch,
        )),
        1 => Err(TIMED_OUT),
        _ => Ok(120),
    })
    .await;
    assert_eq!(without_readback, probes);
    assert_eq!(
        probes,
        BTreeMap::from([
            ("a".to_string(), CandidateProbe::MismatchSkipped),
            ("b".to_string(), CandidateProbe::Failed),
            ("c".to_string(), CandidateProbe::Measured(120)),
        ])
    );
    let named = |ids: &[&str]| -> Vec<(String, String)> {
        ids.iter()
            .map(|id| ((*id).to_string(), format!("节点 {id}")))
            .collect()
    };
    assert!(matches!(
        judge_probes(&named(&["a", "b", "c"]), &probes),
        ProbeVerdict::Best(best) if best.id == "c" && best.latency_ms == Some(120)
    ));
    assert_eq!(
        judge_probes(&named(&["a", "b"]), &probes),
        ProbeVerdict::Inconclusive {
            mismatch_skipped: 1
        },
        "读回不符的 a 不计入失败"
    );
    assert_eq!(
        judge_probes(&named(&["b"]), &probes),
        ProbeVerdict::AllFailed
    );
}

#[tokio::test]
async fn failover_can_use_a_measured_candidate_when_other_probes_hit_the_budget() {
    use crate::runtime::auto_switch::{judge_probes, ProbeVerdict};

    let busy = MeasureFailure::new(FailPhase::Connect, FailKind::BudgetBusy);
    let probes = runtime_probe(
        &Readback::off(),
        move |n| if n == 0 { Ok(120) } else { Err(busy) },
    )
    .await;
    assert_eq!(
        probes,
        BTreeMap::from([("a".into(), CandidateProbe::Measured(120))])
    );
    let named = pairs(&[("a", "A"), ("b", "B"), ("c", "C")]);
    assert!(matches!(judge_probes(&named, &probes), ProbeVerdict::Best(best) if best.id == "a"));
}

/// 「只观测」档下故障切换的裁定与引入读回之前**逐条相同**：读回不符的候选照常出值、照常参选；
/// 因本机探针口连不上而没拿到值的候选（重排一次后仍连不上）按没通计 —— 于是「没有候选测出值」
/// 落在「全部不可用」那一支（warn、`needs_restart > 0` 时认领锁存并上报），不落「不下结论」。
#[tokio::test]
async fn failover_in_observe_mode_judges_exactly_as_before_the_readback() {
    use crate::runtime::auto_switch::{judge_probes, ProbeVerdict};
    let local = MeasureFailure::new(FailPhase::Connect, FailKind::Local);
    let named: Vec<(String, String)> = ["a", "b", "c"]
        .iter()
        .map(|id| ((*id).to_string(), format!("节点 {id}")))
        .collect();
    for mode in [
        ReadbackMode::Observe,
        ReadbackMode::Off,
        ReadbackMode::Enforce,
    ] {
        // 读回全部不符，但没有一个候选测出值：a、c 本机探针口一直连不上，b 真测了没通。
        let mut records = matching_records();
        for record in &mut records {
            record.outbound = "someone-else".to_string();
        }
        let readback = Readback::new(
            mode,
            FakeWitness::with(records),
            SpeedBindingContext::default(),
        );
        // 起测顺序：a、b、c，随后 a、c 各重排一次（第 3、4 次起测）。
        let probes = runtime_probe(
            &readback,
            move |n| if n == 1 { Err(TIMED_OUT) } else { Err(local) },
        )
        .await;
        // 「强制」档下 b 的失败因读回不符被跳过；本机侧连不上的 a、c 在三档下都按没通计。
        let b = if mode == ReadbackMode::Enforce {
            CandidateProbe::MismatchSkipped
        } else {
            CandidateProbe::Failed
        };
        assert_eq!(
            probes,
            BTreeMap::from([
                ("a".to_string(), CandidateProbe::Failed),
                ("b".to_string(), b),
                ("c".to_string(), CandidateProbe::Failed),
            ]),
            "{mode:?}"
        );
        let verdict = judge_probes(&named, &probes);
        if mode == ReadbackMode::Enforce {
            assert_eq!(
                verdict,
                ProbeVerdict::Inconclusive {
                    mismatch_skipped: 1
                }
            );
        } else {
            assert_eq!(
                verdict,
                ProbeVerdict::AllFailed,
                "{mode:?}：与引入读回之前相同"
            );
        }
    }

    // 「只观测」档下读回不符的候选照常参选（引入读回之前它就是一个测出了值的候选）。
    let mut records = matching_records();
    records[0].outbound = "someone-else".to_string();
    let readback = Readback::new(
        ReadbackMode::Observe,
        FakeWitness::with(records),
        SpeedBindingContext::default(),
    );
    let probes = runtime_probe(&readback, |n| Ok(100 + u32::from(n))).await;
    assert_eq!(probes["a"], CandidateProbe::Measured(100));
    assert!(matches!(
        judge_probes(&named, &probes),
        ProbeVerdict::Best(best) if best.id == "a"
    ));
}

/// 读回不符与全失败分别留下诊断。两者都不能证明主机在线、只有当前节点故障。
#[test]
fn auto_switch_consumes_the_three_way_verdict() {
    let code: String = polaris_source_probe::mask_comments_and_strings(
        &crate::test_support::crate_source("runtime/proxy/auto_switch.rs"),
    )
    .chars()
    .filter(|ch| !ch.is_whitespace())
    .collect();
    assert_eq!(occurrences(&code, "judge_probes(&named,&probes)"), 1);
    assert_eq!(
        occurrences(&code, "select_best_candidate("),
        0,
        "不再绕过三态裁定"
    );
    let inconclusive = code
        .find("ProbeVerdict::Inconclusive{mismatch_skipped}=>{")
        .unwrap();
    let all_failed = code.find("ProbeVerdict::AllFailed=>{").unwrap();
    assert!(inconclusive < all_failed);
    let branch = &code[inconclusive..all_failed];
    assert!(branch.contains("returnfalse;"));
    let failed = &code[all_failed..];
    assert!(failed.starts_with("ProbeVerdict::AllFailed=>{log::warn!("));
    assert!(!failed[..failed.find("returnfalse;").unwrap()].contains("set_nonfatal_error"));
    assert!(branch.contains("log::info!("), "不下结论那一支只记 info");
}

/// 池腿的一次测量把自己的连接登记在**所在槽**的入站名下，登记的源端口就是代理看到的对端端口。
#[tokio::test]
async fn a_pool_measurement_registers_under_its_slot_inbound() {
    use crate::runtime::speedtest_tunnel::mock_proxy::{
        spawn_mock_proxy, GetReply, Script, OK_204,
    };
    let (port, observed) = spawn_mock_proxy(Script {
        connect_reply: Some(OK_204),
        gets: vec![GetReply::ok(), GetReply::ok()],
    })
    .await;
    let witness = FakeWitness::with(Vec::new());
    let readback = Readback::new(
        ReadbackMode::Observe,
        witness.clone(),
        SpeedBindingContext::default(),
    );
    let probed = measure_slot(
        &readback,
        2,
        port,
        None,
        DEFAULT_SPEED_TEST_URL,
        ConnectProbe::Foreground,
    )
    .await;
    assert!(probed.measured.is_ok());
    let peer_port = observed.lock().unwrap().peer_port.expect("代理接到了连接");
    assert_eq!(probed.source_port, Some(peer_port));
    assert_eq!(witness.calls(), [format!("expect probe-in-2 {peer_port}")]);

    // 读回关闭时不登记。
    let (port, _observed) = spawn_mock_proxy(Script {
        connect_reply: Some(OK_204),
        gets: vec![GetReply::ok(), GetReply::ok()],
    })
    .await;
    let silent = FakeWitness::with(Vec::new());
    let off = Readback::new(
        ReadbackMode::Off,
        silent.clone(),
        SpeedBindingContext::default(),
    );
    assert!(measure_slot(
        &off,
        0,
        port,
        None,
        DEFAULT_SPEED_TEST_URL,
        ConnectProbe::Foreground
    )
    .await
    .measured
    .is_ok());
    assert!(silent.calls().is_empty());
}

/// 读回的等待不进测量值，**经生产的测量入口**验证：代理对计时的那次 GET 延迟 80ms 才答，见证流
/// 建起来了但一条记录都不来（读回要等满上限）。量到的仍是那 80ms 上下，而不是加上了读回的等待。
#[tokio::test]
async fn the_readback_wait_stays_outside_the_value_measured_by_the_production_path() {
    use crate::runtime::speedtest_tunnel::mock_proxy::{
        spawn_mock_proxy, GetReply, Script, OK_204,
    };
    let (port, _observed) = spawn_mock_proxy(Script {
        connect_reply: Some(OK_204),
        gets: vec![GetReply::ok(), GetReply::delayed(80)],
    })
    .await;
    let witness = Arc::new(StreamWitness::spawn(async {
        Ok::<_, String>(futures::stream::pending::<Frame>())
    }));
    let readback = Readback::new(
        ReadbackMode::Observe,
        witness.clone(),
        SpeedBindingContext::default(),
    );
    let mut collected: Vec<(String, Value)> = Vec::new();
    let nodes = pairs(&[("a", "tag-a")]);
    let pool_ports = [port];
    let started = std::time::Instant::now();
    let (results, _) =
        drive_pool_slots(
            &nodes,
            1,
            &superseded_at(0),
            &SpeedTestCancel::default(),
            &|| None,
            |_, _| async { true },
            |slot, port, probe| {
                let readback = readback.clone();
                async move {
                    measure_slot(&readback, slot, port, None, DEFAULT_SPEED_TEST_URL, probe).await
                }
            },
            &mut |ev: &str, payload: Value| collected.push((ev.to_string(), payload)),
            &pool_ports,
            &readback,
        )
        .await;
    let took = started.elapsed();
    let latency = crate::commands::speedtest::round_results_json(&results)["a"]
        .as_u64()
        .expect("测出了值");
    assert!(
        (80..80 + READBACK_WAIT_MS / 2).contains(&latency),
        "量到 {latency}ms：应是那次 GET 的 80ms 上下，不含读回的等待"
    );
    // 正向对照：读回确实等满了上限，这段等待在数值之外、在整轮耗时之内。
    assert!(
        witness.max_wait_ms() >= READBACK_WAIT_MS,
        "等了 {}ms",
        witness.max_wait_ms()
    );
    assert!(
        took >= Duration::from_millis(80 + READBACK_WAIT_MS),
        "整轮 {took:?}"
    );
    assert_eq!(binding_of(&collected, "a")["verdict"], json!("unverified"));
}

/// 生产的开流入口：没有管理端点、端点上没有服务端，都只是这条流建不起来（状态「失败」），不报错、
/// 不阻塞；「关闭」档根本不建流。
///
/// 「不阻塞」与「失败」是两件事，分开断言：等待以 [`READBACK_OPEN_WAIT_MS`] 为限，而对一个没人
/// 监听的回环端口，拒连多久才报回来由系统定（Windows 要先重发几次 SYN），可以晚于这个上限；
/// 再晚也晚不过客户端自己的拨号时限。
#[tokio::test]
async fn opening_the_readback_never_fails_the_round() {
    let unbound = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    for endpoint in [None, Some((unbound, "secret".to_string()))] {
        let readback = Readback::open(
            ReadbackMode::Observe,
            endpoint
                .as_ref()
                .map(|(port, secret)| crate::runtime::proxy::ApiReadbackBinding {
                    port: *port,
                    secret: secret.clone(),
                    epoch: None,
                    control: None,
                }),
            SpeedBindingContext::default(),
            WatchedInbounds::ProbePool,
        );
        let started = std::time::Instant::now();
        readback.ready().await;
        assert!(
            started.elapsed() < Duration::from_millis(READBACK_OPEN_WAIT_MS + 1_000),
            "起测前的等待以上限为界：{endpoint:?} 等了 {:?}",
            started.elapsed()
        );
        if endpoint.is_none() {
            // 没有端点不涉及任何网络动作：等待一返回就已经是失败。
            assert_eq!(readback.witness.state(), WitnessState::Failed);
        }
        let settle = std::time::Instant::now()
            + polaris_singbox_grpc::CONNECT_TIMEOUT
            + Duration::from_secs(1);
        while readback.witness.state() == WitnessState::Connecting
            && std::time::Instant::now() < settle
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // 在关流之前就得是失败：关流会把还在建的流记成失败，那样下面的断言就什么也没验。
        assert_eq!(
            readback.witness.state(),
            WitnessState::Failed,
            "{endpoint:?}"
        );
        assert_eq!(readback.lookup("probe-in-0", Some(1)).await, None);
        readback.close().await;
        assert_eq!(
            readback.witness.state(),
            WitnessState::Failed,
            "关流不盖掉失败"
        );
    }
    let off = Readback::open(
        ReadbackMode::Off,
        Some(crate::runtime::proxy::ApiReadbackBinding {
            port: unbound,
            secret: String::new(),
            epoch: None,
            control: None,
        }),
        SpeedBindingContext::default(),
        WatchedInbounds::ProbePool,
    );
    assert_eq!(off.witness.state(), WitnessState::Off);
}

/// 隧道没建成（代理对 CONNECT 回 502）时，已经登记的那条连接照样有人去查并撤销：登记项不留到
/// 轮末，结果带出登记时的源端口。
#[tokio::test]
async fn a_failed_tunnel_still_withdraws_its_registration() {
    use crate::runtime::speedtest_tunnel::mock_proxy::{spawn_mock_proxy, Script};
    const BAD_GATEWAY: &str = "HTTP/1.1 502 Bad Gateway\r\n\r\n";
    let refused = || async {
        spawn_mock_proxy(Script {
            connect_reply: Some(BAD_GATEWAY),
            gets: vec![],
        })
        .await
    };

    // 入口本身：失败的结果也带出源端口，且它就是登记给见证的那一个。
    let (port, observed) = refused().await;
    let fake = FakeWitness::with(Vec::new());
    let readback = Readback::new(
        ReadbackMode::Observe,
        fake.clone(),
        SpeedBindingContext::default(),
    );
    let probed = measure_slot(
        &readback,
        0,
        port,
        None,
        DEFAULT_SPEED_TEST_URL,
        ConnectProbe::Foreground,
    )
    .await;
    let peer_port = observed.lock().unwrap().peer_port.expect("代理接到了连接");
    assert_eq!(
        probed.measured,
        Err(MeasureFailure::new(
            FailPhase::Connect,
            FailKind::HttpStatus(502)
        ))
    );
    assert_eq!(probed.source_port, Some(peer_port));
    assert_eq!(fake.calls(), [format!("expect probe-in-0 {peer_port}")]);

    // 经驱动函数与真的见证表：一轮跑完，表里不剩登记。
    let (port, _observed) = refused().await;
    let kernel = Kernel::start();
    let readback = Readback::new(
        ReadbackMode::Observe,
        kernel.witness.clone(),
        SpeedBindingContext::default(),
    );
    let registered_mid_flight = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut collected: Vec<(String, Value)> = Vec::new();
    let nodes = pairs(&[("a", "tag-a")]);
    let pool_ports = [port];
    let (results, _) = drive_pool_slots(
        &nodes,
        1,
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| None,
        |_, _| async { true },
        |slot, port, probe| {
            let readback = readback.clone();
            let witness = kernel.witness.clone();
            let seen = Arc::clone(&registered_mid_flight);
            async move {
                let probed =
                    measure_slot(&readback, slot, port, None, DEFAULT_SPEED_TEST_URL, probe).await;
                seen.store(witness.table_len().0, Ordering::SeqCst);
                probed
            }
        },
        &mut |ev: &str, payload: Value| collected.push((ev.to_string(), payload)),
        &pool_ports,
        &readback,
    )
    .await;
    assert_eq!(
        crate::commands::speedtest::round_results_json(&results)["a"],
        json!(-1)
    );
    assert_eq!(
        registered_mid_flight.load(Ordering::SeqCst),
        1,
        "对照：测量返回那一刻登记还在"
    );
    assert_eq!(
        kernel.witness.table_len(),
        (0, 0),
        "驱动函数查过之后登记已撤销"
    );
    assert_eq!(binding_of(&collected, "a")["verdict"], json!("unverified"));
}

/// 周期一轮在零可测时不建读回流（与没拿到闸时一样）；有可测目标时恰好建一次。
#[tokio::test]
async fn a_scheduled_round_with_nothing_testable_opens_no_readback() {
    let bench = ScheduleBench::new(2, 2);
    let mut collected = Vec::new();
    let round = bench
        .run(
            &ids(&["not-in-the-pool"]),
            16,
            |_, _| async { true },
            |_| async { Ok(1_u32) },
            &mut collected,
        )
        .await;
    assert!(matches!(round, ScheduledRound::Ran(_)));
    assert!(collected.is_empty(), "对照：确实一个节点都没测");
    assert_eq!(bench.readbacks_opened.load(Ordering::SeqCst), 0);
}

#[test]
fn saved_unapplied_tls_sni_and_ws_changes_are_dirty_without_staged_drafts() {
    use crate::runtime::node_fingerprints::measurement_table_json;
    let base = json!({"servers": [{"id":"a", "name":"A", "protocol":"trojan",
        "address":"example.test", "port":443, "password":"fixture", "network":"ws",
        "security":"tls", "tlsSettings":{"serverName":"old.test"}, "wsSettings":{"path":"/old"}}]});
    let running = measurement_table_json(&base);
    assert!(partition_dirty(&ids(&["a"]), &running, &running).is_empty());
    for (key, value) in [
        ("security", json!("none")),
        ("tlsSettings", json!({"serverName":"new.test"})),
        ("wsSettings", json!({"path":"/new"})),
    ] {
        let mut desired = base.clone();
        desired["servers"][0][key] = value;
        assert_eq!(
            current_server_fingerprints(&base),
            current_server_fingerprints(&desired)
        );
        let dirty = partition_dirty(&ids(&["a"]), &running, &measurement_table_json(&desired));
        assert_eq!(dirty, id_set(&["a"]));
        let partition = partition_pool(
            &ids(&["a"]),
            &fp_map(&[("a", "tag-a")]),
            &dirty,
            &BTreeSet::new(),
        );
        assert!(
            partition.testable.is_empty(),
            "saved changes must not measure the old running exit"
        );
    }
    for key in ["name", "providerName", "updatedAt", "subscriptionId"] {
        let mut desired = base.clone();
        desired["servers"][0][key] = json!("display-only");
        assert!(
            partition_dirty(&ids(&["a"]), &running, &measurement_table_json(&desired)).is_empty()
        );
    }
}

/// Typed input, not the JSON projection, is the only source of ledger evidence.
#[test]
fn typed_results_reject_json_result_injection_and_preserve_local_failure_contract() {
    let ledger = leaked_ledger();
    let mut events = pool_events(SpeedTestOrigin::Manual).with_ledger(ledger);
    assert!(events
        .stamp(
            EVENT_SPEED_TEST_RESULT,
            MeasurementEvent::Other(
                json!({"serverId":"a","latency":1,"binding":{"verdict":"confirmed"}})
            ),
        )
        .is_none());
    assert!(ledger
        .candidate_entry("a", &ScheduleBench::url_digest())
        .is_none());
    let local = MeasureFailure::new(FailPhase::Connect, FailKind::Local);
    let binding = Binding::static_node_pin("tag-a", false, None);
    let payload = events
        .stamp(
            EVENT_SPEED_TEST_RESULT,
            MeasurementEvent::Result(NodeResult::new("a", &Err(local), Some(5), Some(&binding))),
        )
        .unwrap();
    let entry = ledger
        .candidate_entry("a", &ScheduleBench::url_digest())
        .unwrap();
    assert_eq!(
        entry.measured,
        Err(MeasureFailure::new(FailPhase::Connect, FailKind::Transport))
    );
    assert_eq!(entry.identity.binding, Some(BindingVerdict::Static));
    assert_eq!(
        entry.identity.seq, 1,
        "rejected JSON does not consume a sequence number"
    );
    assert_eq!(
        payload["failure"],
        json!({"phase":"connect","kind":"transport"})
    );
    assert_eq!(payload["latency"], -1);
    assert_eq!(payload["status"], "failed");
    assert_eq!(payload["binding"], binding.to_json());
    assert_eq!(payload["identity"]["networkEpoch"], 5);
    assert_eq!(payload["runId"], "41");
}

#[test]
fn typed_round_decisions_preserve_zero_failure_and_absence() {
    let results = RoundResults::from([
        ("zero".to_owned(), Ok(0)),
        ("max".to_owned(), Ok(u32::MAX)),
        ("failed".to_owned(), Err(TIMED_OUT)),
    ]);
    assert_eq!(
        round_results_json(&results),
        json!({"zero":0,"max":4294967295_u64,"failed":-1})
    );
    let candidates = pairs(&[
        ("zero", "z"),
        ("max", "m"),
        ("failed", "f"),
        ("missing", "x"),
        ("mismatch", "y"),
    ]);
    let probes = candidate_probes(
        &candidates,
        &results,
        &BTreeSet::from(["mismatch".to_owned()]),
    );
    assert_eq!(probes["zero"], CandidateProbe::Measured(0));
    assert_eq!(probes["max"], CandidateProbe::Measured(u32::MAX));
    assert_eq!(probes["failed"], CandidateProbe::Failed);
    assert_eq!(probes["missing"], CandidateProbe::Failed);
    assert_eq!(probes["mismatch"], CandidateProbe::MismatchSkipped);
}

#[tokio::test]
async fn a_foreground_epoch_change_drops_inflight_scheduled_results_before_the_ledger() {
    let bench = ScheduleBench::new(1, 1);
    let ledger = bench.ledger;
    let mut collected = Vec::new();
    let ScheduledRound::Ran(report) = bench
        .run(
            &bench.targets(1),
            1,
            |_, _| async { true },
            move |_| async move {
                // Models an inactive/reactivated device during the measurement.
                ledger.set_foreground_epoch(ledger.foreground_epoch() + 1);
                Ok(17)
            },
            &mut collected,
        )
        .await
    else {
        panic!("round admitted");
    };
    assert!(collected.is_empty());
    assert!(report.measured.is_empty());
    assert_eq!(report.unmeasured, vec!["n0".to_owned()]);
    assert!(ledger
        .candidate_entry("n0", &ScheduleBench::url_digest())
        .is_none());
}

#[test]
fn production_result_consumers_do_not_reparse_the_wire_projection() {
    let source = crate::test_support::crate_source("commands/speedtest.rs");
    assert!(!source.contains("MeasureFailure::from_json"));
    assert!(!source.contains("BindingVerdict::parse"));
    let masked = polaris_source_probe::mask_comments_and_strings(&source);
    let stamp: String =
        crate::commands::guard_scan::impl_method_body(&masked, "    pub(crate) fn stamp(")
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
    assert!(stamp.contains("result.measured.map_err(MeasureFailure::for_ledger)"));
    assert!(stamp.contains("result.binding.as_ref().and_then(|binding|binding.verdict)"));
    assert!(!stamp.contains(".as_u64()"));
    let scheduled = compact_production_fn("pub(crate) async fn drive_scheduled_round<");
    assert!(scheduled.contains("Some((result.node_id.clone(),result.measured.is_ok()))"));
    assert!(!scheduled.contains(".as_i64()"));
}

#[test]
fn epoch_recheck_rejects_a_lifecycle_race_without_replacing_current_evidence() {
    let ledger = leaked_ledger();
    let mut old = pool_events(SpeedTestOrigin::Schedule)
        .with_ledger(ledger)
        .with_foreground_epoch(0);
    // The outer gate may have seen epoch zero. Lifecycle changes before stamp.
    ledger.set_foreground_epoch(1);
    let mut current = pool_events(SpeedTestOrigin::Schedule)
        .with_ledger(ledger)
        .with_foreground_epoch(1);
    assert!(current
        .stamp(
            EVENT_SPEED_TEST_RESULT,
            MeasurementEvent::Result(NodeResult::new("a", &Ok(17), Some(5), None))
        )
        .is_some());
    old.identity.run += 1; // A newer run must not bypass the epoch check.
    assert!(old
        .stamp(
            EVENT_SPEED_TEST_RESULT,
            MeasurementEvent::Result(NodeResult::new("a", &Err(TIMED_OUT), Some(5), None))
        )
        .is_none());
    let entry = ledger
        .candidate_entry("a", &ScheduleBench::url_digest())
        .unwrap();
    assert_eq!(entry.measured, Ok(17));
    assert_eq!(entry.foreground_epoch, 1);
    assert_eq!(old.ok, 0);
    assert!(old.failures.is_empty());
}

#[tokio::test]
async fn fallback_local_failure_uses_typed_ledger_classification() {
    let ledger = leaked_ledger();
    let mut events = pool_events(SpeedTestOrigin::Manual).with_ledger(ledger);
    let local = MeasureFailure::new(FailPhase::Connect, FailKind::Local);
    let (results, outcome) = drive_fallback_measure(
        "a",
        &superseded_at(0),
        &SpeedTestCancel::default(),
        &|| Some(5),
        plain_once(|| async { Err(local) }),
        &mut events.sink(|_, _| {}),
        &system_probe(&Readback::off()),
    )
    .await;
    assert_eq!(outcome, "completed");
    assert_eq!(results["a"], Err(local));
    assert_eq!(
        ledger
            .candidate_entry("a", &ScheduleBench::url_digest())
            .unwrap()
            .measured,
        Err(MeasureFailure::new(FailPhase::Connect, FailKind::Transport))
    );
}
