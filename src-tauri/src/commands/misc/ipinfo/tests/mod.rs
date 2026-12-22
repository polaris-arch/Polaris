use super::*;
#[cfg(not(target_os = "ios"))]
use std::sync::Arc;

struct BoundIpTestGuard(std::sync::Mutex<Option<&'static str>>);
#[async_trait::async_trait]
impl ManualBindingGuard for BoundIpTestGuard {
    fn check(&self) -> Result<(), ManualCheckFailure> {
        self.0
            .lock()
            .unwrap()
            .map_or(Ok(()), |code| Err(ManualCheckFailure::new(code)))
    }
}

#[cfg(not(target_os = "ios"))]
struct ProducerIpCommitGuard {
    proxy: Arc<crate::runtime::proxy::ProxyRuntime>,
    ticket: crate::runtime::proxy::ReadyMainTicket,
    checked: std::sync::Barrier,
    resume: std::sync::Barrier,
}

#[cfg(not(target_os = "ios"))]
#[async_trait::async_trait]
impl ManualBindingGuard for ProducerIpCommitGuard {
    fn check(&self) -> Result<(), ManualCheckFailure> {
        self.proxy
            .check_ready_main(&self.ticket)
            .map_err(ManualCheckFailure::from)
    }
    fn commit<T>(
        &self,
        commit: impl FnOnce() -> Result<T, ManualCheckFailure>,
    ) -> Result<T, ManualCheckFailure> {
        self.check()?;
        self.checked.wait();
        self.resume.wait();
        self.proxy
            .with_ready_main_commit(&self.ticket, commit)
            .map_err(ManualCheckFailure::from)?
    }
}

#[cfg(not(target_os = "ios"))]
#[test]
fn actual_saved_writer_between_last_ticket_check_and_ip_publish_rejects() {
    let (proxy, ticket, _directory) =
        crate::runtime::proxy::ProxyRuntime::ready_commit_fixture_for_test();
    let guard = Arc::new(ProducerIpCommitGuard {
        proxy: Arc::clone(&proxy),
        ticket,
        checked: std::sync::Barrier::new(2),
        resume: std::sync::Barrier::new(2),
    });
    let publishing = Arc::clone(&guard);
    let publish = std::thread::spawn(move || {
        commit_bound_ipinfo(
            &*publishing,
            &json!({"proxy":{"ip":"stale-config-commit-test"}}),
            |_| panic!("a superseded result must not be broadcast"),
        )
    });
    guard.checked.wait();
    let before = proxy.config_for_commit_test().current().unwrap();
    let mut next = before.clone();
    next["logLevel"] = json!("debug");
    proxy
        .config_for_commit_test()
        .save_full_deferred_cleanup(&before, &next)
        .unwrap();
    guard.resume.wait();
    assert_eq!(
        publish.join().unwrap().unwrap_err().code,
        "configurationPending"
    );
    assert_ne!(
        peek_ipinfo_snapshot()["proxy"]["ip"],
        "stale-config-commit-test"
    );
}

#[tokio::test]
async fn bound_manual_ip_round_keeps_direct_and_proxy_results_distinct() {
    let guard = BoundIpTestGuard(std::sync::Mutex::new(None));
    let result = bound_ipinfo_round(
        &guard,
        || async { Ok(json!({"ip":"1.1.1.1"})) },
        || async { Ok(json!({"ip":"9.9.9.9"})) },
    )
    .await
    .unwrap();
    assert_eq!(result["direct"]["ip"], "1.1.1.1");
    assert_eq!(result["proxy"]["ip"], "9.9.9.9");
    assert_eq!(result["proxyReachability"], "reachable");
}

#[tokio::test(start_paused = true)]
async fn failed_pinned_proxy_never_falls_back_to_the_direct_result() {
    let guard = BoundIpTestGuard(std::sync::Mutex::new(None));
    let result = bound_ipinfo_round(
        &guard,
        || async { Ok(json!({"ip":"1.1.1.1"})) },
        || async { Err(ProbeFailure::transport("private proxy diagnostic")) },
    )
    .await;
    let result = result.unwrap();
    assert_eq!(result["direct"]["ip"], "1.1.1.1");
    assert!(result["proxy"].is_null());
    assert_eq!(result["proxyReachability"], "unreachable");
    assert_eq!(result["error"], "ipInfoFailed");
    assert_eq!(result["exitProbe"], "direct=ok proxy=Transport");
}

#[tokio::test(start_paused = true)]
async fn local_dns_failure_does_not_block_the_bound_proxy_trace() {
    use polaris_net_stack::safe_redirect::{GuardedTarget, MinimalResponse};
    struct Trace(u16);
    impl HttpClient for Trace {
        async fn fetch(&self, url: &str, init: &FetchInit) -> Result<MinimalResponse, String> {
            assert_eq!(url, polaris_unlock::endpoints::EGRESS_TRACE_URL);
            assert_eq!(init.max_body_bytes, Some(IPINFO_MAX_BODY));
            Ok(MinimalResponse {
                status: self.0,
                location: Some("https://127.0.0.1/private".into()),
                body: b"ip=192.0.2.8\nloc=US\n".to_vec(),
                ..Default::default()
            })
        }

        async fn fetch_guarded(
            &self,
            _: &str,
            _: &FetchInit,
            _: &GuardedTarget,
        ) -> Result<MinimalResponse, String> {
            panic!("the fixed proxy trace must not use a local DNS result")
        }
    }

    let guard = BoundIpTestGuard(std::sync::Mutex::new(None));
    let result = bound_ipinfo_round(
        &guard,
        || async { Err(ProbeFailure::Dns) },
        || fetch_trace_ipinfo(&Trace(200)),
    )
    .await
    .unwrap();
    assert_eq!(result["proxyReachability"], "reachable");
    assert_eq!(result["proxy"]["ip"], "192.0.2.8");
    assert_eq!(result["exitProbe"], "direct=Dns proxy=ok");
    assert_eq!(
        fetch_trace_ipinfo(&Trace(302)).await,
        Err(ProbeFailure::Http(302))
    );
    assert_eq!(trace_ipinfo(b"portal"), Err(ProbeFailure::Parse));
}

#[tokio::test(start_paused = true)]
async fn first_proxy_claim_absorbs_local_contention_within_its_old_cutoff() {
    let started = Instant::now();
    let mut attempts = Vec::new();
    let receipt = retry_first_proxy_local_claim(started + Duration::from_secs(4), || {
        attempts.push(started.elapsed());
        (attempts.len() == 3).then_some("fixed receipt")
    })
    .await;
    assert_eq!(receipt, Some("fixed receipt"));
    assert_eq!(
        attempts,
        [
            Duration::ZERO,
            FIRST_PROXY_LOCAL_CLAIM_INTERVAL,
            FIRST_PROXY_LOCAL_CLAIM_INTERVAL * 2,
        ]
    );

    let started = Instant::now();
    let cutoff = started + FIRST_PROXY_LOCAL_CLAIM_INTERVAL;
    let mut attempts = 0;
    let receipt = retry_first_proxy_local_claim(cutoff, || {
        attempts += 1;
        (attempts == 2).then_some("late receipt")
    })
    .await;
    assert_eq!(receipt, None);
    assert_eq!(attempts, 1);
    tokio::time::sleep_until(cutoff).await;
    assert_eq!(
        retry_first_proxy_local_claim(cutoff, || Some(())).await,
        None
    );
    assert_eq!(Instant::now(), cutoff);
}

#[tokio::test(start_paused = true)]
async fn post_connect_proxy_request_and_retries_do_not_wait_for_direct() {
    for (
        prior,
        direct_delay,
        first_delay,
        first_success,
        expected_starts,
        expected_early,
        expected_end,
    ) in [
        (
            FirstProxyAttempt::NotAttempted,
            5,
            1,
            true,
            vec![0],
            Some(1),
            5,
        ),
        (
            FirstProxyAttempt::NotAttempted,
            8,
            1,
            false,
            vec![0, 5],
            Some(5),
            8,
        ),
        (
            FirstProxyAttempt::NotAttempted,
            5,
            8,
            true,
            vec![0],
            None,
            8,
        ),
        (
            FirstProxyAttempt::Completed(None),
            5,
            1,
            true,
            vec![0],
            Some(1),
            5,
        ),
        (FirstProxyAttempt::Unconfirmed, 8, 1, false, vec![], None, 8),
    ] {
        let started = tokio::time::Instant::now();
        let mut starts = Vec::new();
        let mut published = Vec::new();
        let (direct, proxy) = probe_post_connect_ipinfo(
            async {
                tokio::time::sleep(Duration::from_secs(direct_delay)).await;
                Ok(json!({ "ip": "192.0.2.1" }))
            },
            {
                let starts = &mut starts;
                move |attempts, cutoff| {
                    with_ipinfo_retry(
                        move || {
                            let first = starts.is_empty();
                            starts.push(started.elapsed().as_secs());
                            async move {
                                if first {
                                    tokio::time::sleep(Duration::from_secs(first_delay)).await;
                                    if !first_success {
                                        return Err(ProbeFailure::Connect);
                                    }
                                }
                                Ok(json!({ "ip": "192.0.2.2" }))
                            }
                        },
                        attempts,
                        IPINFO_PROXY_POST_CONNECT_RETRY_MS,
                        Some(cutoff),
                    )
                }
            },
            prior,
            |proxy| published.push((started.elapsed(), proxy.clone())),
        )
        .await;
        assert_eq!(direct.unwrap()["ip"], "192.0.2.1");
        if expected_starts.is_empty() {
            assert_eq!(
                proxy,
                Err(ProbeFailure::Unconfirmed),
                "uncertain native drain cannot start a legacy proxy"
            );
        } else {
            assert_eq!(proxy.as_ref().unwrap()["ip"], "192.0.2.2");
        }
        assert_eq!(starts, expected_starts);
        assert_eq!(
            published,
            expected_early
                .map(|seconds| (Duration::from_secs(seconds), proxy.unwrap()))
                .into_iter()
                .collect::<Vec<_>>()
        );
        assert_eq!(started.elapsed(), Duration::from_secs(expected_end));
    }
}

#[tokio::test(start_paused = true)]
async fn post_connect_route_wait_uses_the_existing_proxy_budget() {
    let started = Instant::now();
    let (direct, proxy) = probe_post_connect_ipinfo(
        async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            assert_eq!(started.elapsed(), Duration::from_secs(2));
            Ok(json!({ "ip": "192.0.2.1" }))
        },
        |_, _| async {
            tokio::time::sleep(Duration::from_secs(9)).await;
            tokio::time::sleep(Duration::from_secs(2)).await;
            Ok(json!({ "ip": "192.0.2.2" }))
        },
        FirstProxyAttempt::NotAttempted,
        |_| panic!("proxy result exceeded its original budget"),
    )
    .await;
    assert!(direct.is_ok());
    assert_eq!(proxy, Err(ProbeFailure::Timeout));
    assert_eq!(
        started.elapsed(),
        Duration::from_millis(IPINFO_PROBE_BUDGET_MS)
    );
}

#[tokio::test]
async fn stop_or_configuration_change_between_ip_legs_prevents_proxy_io() {
    for code in ["superseded", "configurationPending"] {
        let guard = BoundIpTestGuard(std::sync::Mutex::new(None));
        let proxy_calls = std::sync::atomic::AtomicUsize::new(0);
        let result = bound_ipinfo_round(
            &guard,
            || async {
                *guard.0.lock().unwrap() = Some(code);
                Ok(json!({"ip":"1.1.1.1"}))
            },
            || async {
                proxy_calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ip":"9.9.9.9"}))
            },
        )
        .await;
        assert_eq!(result.unwrap_err().code, code);
        assert_eq!(proxy_calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            commit_bound_ipinfo(&guard, &json!({"proxy":{"ip":"old"}}), |_| panic!(
                "stale IP update"
            ))
            .unwrap_err()
            .code,
            code
        );
    }
}

#[test]
fn running_probe_attributes_warm_rtt_to_runtime_exit_not_saved_selection() {
    let runtime = json!({"selectedServerId":"node-a","servers":[{"id":"node-a"}]});
    let disk = json!({"selectedServerId":"node-b","servers":[{"id":"node-b"}]});
    let selected = ipinfo_probe_config(true, Some(runtime.clone()), Some(disk.clone()));
    assert_eq!(selected["selectedServerId"], "node-a");
    assert!(ipinfo_config_has_real_exit(&selected));
    assert_eq!(
        ipinfo_probe_config(false, Some(runtime), Some(disk.clone())),
        disk
    );
    assert!(
        ipinfo_probe_config(true, None, Some(disk)).is_null(),
        "运行中无 R 时不得把 D 节点冒充实际出口"
    );
}

/// 🔴 出口 IP 自动重探的排程腿不得用 `tokio::spawn` —— 2026-07-21 真机 `SIGABRT` 的同款守卫。
///
/// # 为什么必须是源码扫描，而不是行为测试
///
/// [`schedule_ipinfo_refresh_inner`] 的调用链可自**同步 command / 主线程**路径进入（`ProxyErrorEmitter` 的
/// 实现被同步 command 间接触达），而 `tokio::spawn` 要求调用处已在 Tokio runtime 上下文内，否则 panic
/// ⇒ Tauri IPC 回调里无处可 catch ⇒ `abort()` ⇒ 整个应用崩溃。
///
/// **单测结构性抓不到**：`#[tokio::test]` 自带 runtime 上下文，两种 spawn 在测试里行为完全一致、都能过
/// （`runtime::unlock` 那次 14/14 变异全杀 + 5 门全绿照样放进了生产）。唯一能在本层锁住的判据就是
/// 「源码里不许出现那个 API」。
///
/// # ⚠️ 本守卫的逃逸面（已知取舍，别高估它的射程 —— 也别低估）
///
/// 射程**只有 [`schedule_ipinfo_refresh_inner`] 这一个函数体**（`top_level_fn_body` 按列 0 的右花括号封顶），
/// 本文件之外的任何 `tokio::spawn` 一概看不见。
///
/// 但**「整个 `spawn` 挪进 helper fn」并不是逃逸**：正向断言（1564 行的
/// `assert!(body.contains("tauri::async_runtime::spawn"))`）会因为函数体里再也找不到合规 spawn 而**转红**。
/// 2026-07-21 第三轮复审前，这里写的正是「挪进 helper 则守卫不转红」—— 那句话是从**负向**守卫的逃逸面
/// 抄过来的，与本守卫的实际行为相反。
///
/// **真正够得着的逃逸只有一种**：函数体内**保留**这句合规的 `tauri::async_runtime::spawn`（正向断言过），
/// 另外再调一个内部含裸 `tokio::spawn` 的 helper fn（负向断言扫不到 helper 的体）—— 崩溃条件一字未变。
///
/// 接受这个取舍是因为：真正的判据（「调用链有没有 runtime 上下文」）跨函数、跨文件、跨线程，静态扫描
/// 本就够不着；本守卫只承诺钉住**历史上真的出过事的那一处**。要扩射程得换成全仓 lint，不在本批范围。
mod ipinfo_spawn_guard;

/// 带 direct + proxy + error 的既有缓存帧（折叠的取材面）。
fn cached_frame_with_error() -> Value {
    json!({
        "direct": { "ip": "9.9.9.9", "countryCode": "CN" },
        "proxy": { "ip": "1.1.1.1", "countryCode": "HK" },
        "updatedAt": 1,
        "error": "上一轮探测超时",
        "exitProbe": "direct=ok proxy=Timeout",
    })
}

/// **代理出口清空、直连出口保留**（上游 `{...this.snapshot, proxy:null}` 的 spread 语义）。
///
/// **变异锁**：把折叠改成「整帧重建」（`empty_ipinfo_snapshot()` 起手，丢掉 `cached`）→ direct
/// 断言转红。那等于代理出口无效时把状态栏那格已探到的**本机**出口一并抹成 `—`，用户读到的是
/// 「网络全挂」而不是「代理出口无效」——两者的下一步动作完全不同。
#[test]
fn fold_proxy_blocked_clears_proxy_but_keeps_direct() {
    let out = fold_proxy_blocked(Some(cached_frame_with_error()), "ts-exit-device-offline");
    assert!(out["proxy"].is_null(), "已知无效的代理出口必须清空");
    assert!(out.get("exitProbe").is_none());
    assert_eq!(
        out["direct"]["ip"],
        json!("9.9.9.9"),
        "直连出口与代理出口无效互不相干，不得被一并抹掉"
    );
}

/// **`proxyBlocked` 置原因 + `loading:false`**（终态，不是「还在探」）。
///
/// **变异锁**：漏 `loading:false` → 缓存里留着上一帧的 `loading:true` ⇒ peek 型消费方永远读到
/// 「检测中」，而实际上根本没有任何探测在飞、也永远不会有。
#[test]
fn fold_proxy_blocked_marks_terminal_state_with_reason() {
    let out = fold_proxy_blocked(Some(json!({ "loading": true })), "ts-no-exit-device");
    assert_eq!(out["proxyBlocked"], json!("ts-no-exit-device"));
    assert_eq!(out["loading"], json!(false), "直判终态不得留在「检测中」");
    assert_eq!(out["proxyReachability"], json!("blocked"));
}

/// **`error` 必须删键，不是置 null**：`blocked`（已知无效、压根没探）与 `error`（探了但失败）是
/// 互斥语义，同帧并存会让 UI 同时收到两个终态。
///
/// **变异锁**：把 `obj.remove("error")` 改成 `insert("error", Null)` → `get("error")` 变
/// `Some(Null)` ⇒ `is_none()` 转红（前端 `error !== undefined` 的判据会被 null 骗过）。
#[test]
fn fold_proxy_blocked_drops_stale_error_key() {
    let out = fold_proxy_blocked(Some(cached_frame_with_error()), "ts-exit-not-advertised");
    assert!(
        out.get("error").is_none(),
        "blocked 与 error 互斥：上一轮的 error 必须删键而非置 null"
    );
}

/// **从未探过（缓存空）也要落成完整终态帧**，而不是 panic / 回半截帧。
///
/// 真实可达：冷启动后用户还没点过「网络检测」，选中的 TS 出口即被直判无效。
#[test]
fn fold_proxy_blocked_handles_empty_cache() {
    let out = fold_proxy_blocked(None, "ts-no-exit-device");
    assert!(out["direct"].is_null() && out["proxy"].is_null());
    assert_eq!(out["proxyBlocked"], json!("ts-no-exit-device"));
    assert_eq!(out["loading"], json!(false));
    assert!(out["updatedAt"].as_u64().is_some(), "updatedAt 须为数字");
}

/// 缓存被写坏成非 object（防御面）→ 从空快照重建，绝不 panic、也绝不把坏值当基底往下发。
#[test]
fn fold_proxy_blocked_recovers_from_non_object_cache() {
    let out = fold_proxy_blocked(Some(json!("garbage")), "ts-no-exit-device");
    assert_eq!(out["proxyBlocked"], json!("ts-no-exit-device"));
    assert!(out["direct"].is_null());
}

/// `updatedAt` 必须**刷新**（不能沿用缓存里的旧值）——前端/托盘按它判新旧帧，不刷新 ⇒ 终态帧
/// 会被当成陈旧帧丢弃。**变异锁**：删掉 `updatedAt` 的 insert → 沿用 `1` → 转红。
#[test]
fn fold_proxy_blocked_refreshes_updated_at() {
    let out = fold_proxy_blocked(Some(cached_frame_with_error()), "ts-no-exit-device");
    assert!(
        out["updatedAt"].as_u64().is_some_and(|t| t > 1),
        "updatedAt 必须刷成当前时刻，不得沿用缓存里的旧值"
    );
}

/// **「检测中」占位快照的形状**：延迟腿睡之前发的这一帧，必须把 direct/proxy **双双置 null**。
///
/// 只发 `loading:true` 而留着旧 direct/proxy 是最坏解：状态栏会在起核/热切后的 4s 收敛窗口里
/// 继续显示**上一个出口**的 IP 与旗面，等于用旧出口冒充新出口（与「不得用入口域名派生出口位置」
/// 是同一条纪律）。
///
/// **变异锁**：任一字段改回沿用旧值 / 漏掉 `loading` → 转红。
#[test]
fn pending_snapshot_blanks_both_exits() {
    let snap = pending_ipinfo_snapshot();
    assert!(snap["direct"].is_null(), "收敛窗口内不得留着上一个直连出口");
    assert!(
        snap["proxy"].is_null(),
        "收敛窗口内不得留着上一个代理出口——那正是「旧出口冒充新出口」"
    );
    assert_eq!(
        snap["loading"],
        json!(true),
        "须显式标注「检测中」，与「探完了但没探到」区分开"
    );
    assert_eq!(snap["proxyReachability"], json!("checking"));
    assert!(
        snap["updatedAt"].as_u64().is_some(),
        "updatedAt 须为数字（前端/托盘按它判新旧帧）"
    );
}

#[tokio::test]
async fn proxy_reachability_reports_only_observed_probe_state() {
    let local = crate::runtime::proxy::LocalHttpProxy {
        port: 7890,
        auth: None,
        inbound: crate::runtime::proxy::LocalInbound::Mixed,
    };
    let stopped = ProxyStatus::default();
    assert_eq!(
        proxy_reachability(&stopped, Some(&local), &Value::Null),
        "unknown"
    );

    let running = ProxyStatus {
        running: true,
        mixed_port: 7890,
        ..Default::default()
    };
    assert_eq!(
        proxy_reachability(&running, Some(&local), &Value::Null),
        "unreachable"
    );
    assert_eq!(
        proxy_reachability(&running, Some(&local), &json!({ "ip": "1.1.1.1" })),
        "reachable"
    );
    // 核在跑但本机没有可用的 http 代理入站（端口分配失败）→ 没探过，不许报「不可达」。
    assert_eq!(proxy_reachability(&running, None, &Value::Null), "unknown");
    let verified = trace_ipinfo(b"ip=192.0.2.8\nloc=US\n").unwrap();
    assert_eq!(proxy_reachability(&running, None, &verified), "reachable");
    assert_eq!(verified["countryCode"], "US");
    assert!(trace_ipinfo(&vec![b'x'; IPINFO_MAX_BODY + 1]).is_err());

    let inputs = IpinfoProbeInputs {
        status: running,
        http: std::sync::Arc::new(HttpRuntime::new().unwrap()),
        http_route: None,
        doh_blocked: None,
        config: Value::Null,
    };
    for probe in [
        ProxyProbe::Standard { with_latency: true },
        ProxyProbe::PostConnect(FirstProxyAttempt::NotAttempted),
    ] {
        let tested_route = OnceLock::new();
        let snapshot = build_ipinfo_snapshot(
            &inputs,
            std::future::ready(Ok(json!({ "ip": "192.0.2.1" }))),
            &tested_route,
            std::future::ready(None),
            &probe,
            (0, 0),
            |_| panic!("a refused probe cannot publish proxy data"),
        )
        .await;
        assert!(tested_route.get().is_none());
        assert_eq!(snapshot["proxyReachability"], "unknown");
        assert_eq!(snapshot["direct"]["ip"], "192.0.2.1");
    }
}

/// **α 批回归**：Android 形态（`mixed_port == 0`、有 `probe-proxy-in`）下代理出口**照样探**。
///
/// 旧判据 `status.mixed_port == 0 ⇒ unknown` 让 Android 上首页代理出口 IP 恒空、状态恒「未知」。
#[test]
fn proxy_reachability_does_not_depend_on_mixed_port() {
    let android_like = ProxyStatus {
        running: true,
        mixed_port: 0,
        ..Default::default()
    };
    let probe = crate::runtime::proxy::LocalHttpProxy {
        port: 31002,
        auth: None,
        inbound: crate::runtime::proxy::LocalInbound::ProbeProxy,
    };
    assert_eq!(
        proxy_reachability(&android_like, Some(&probe), &Value::Null),
        "unreachable"
    );
    assert_eq!(
        proxy_reachability(&android_like, Some(&probe), &json!({ "ip": "1.1.1.1" })),
        "reachable"
    );
}

#[test]
fn ipinfo_retry_requires_a_real_selected_node() {
    let config = |selected: Option<&str>| {
        json!({
            "selectedServerId": selected,
            "servers": [{ "id": "node-1" }]
        })
    };
    assert!(ipinfo_config_has_real_exit(&config(Some("node-1"))));
    assert!(!ipinfo_config_has_real_exit(&config(None)));
    assert!(!ipinfo_config_has_real_exit(&config(Some(
        DIRECT_SERVER_ID
    ))));
    assert!(!ipinfo_config_has_real_exit(&config(Some(BLOCK_SERVER_ID))));
    assert!(!ipinfo_config_has_real_exit(&config(Some("missing-node"))));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn ipinfo_carries_network_recovery_only_across_the_scoped_route_wait() {
    let mut state = IpinfoState::default();
    assert_eq!(
        state.scoped_recovery_for_schedule(7, true, false, true),
        None
    );
    assert_eq!(
        state.scoped_recovery_for_schedule(7, true, false, false),
        Some(false)
    );

    assert_eq!(
        state.scoped_recovery_for_schedule(7, true, true, true),
        None
    );
    assert_eq!(
        state.scoped_recovery_for_schedule(7, true, false, true),
        None
    );
    assert_eq!(
        state.scoped_recovery_for_schedule(7, true, false, false),
        Some(true)
    );
    assert_eq!(
        state.scoped_recovery_for_schedule(7, true, false, false),
        Some(false)
    );

    assert_eq!(
        state.scoped_recovery_for_schedule(7, true, true, true),
        None
    );
    assert_eq!(
        state.scoped_recovery_for_schedule(8, false, false, false),
        Some(false)
    );
    assert_eq!(
        state.scoped_recovery_for_schedule(8, true, false, false),
        Some(false)
    );
}

#[test]
fn exit_recovery_unlock_gate_requires_a_reachable_current_exit() {
    let unreachable = json!({
        "proxy": Value::Null,
        "proxyReachability": "unreachable"
    });
    let reachable = json!({
        "proxy": { "ip": "1.1.1.1" },
        "proxyReachability": "reachable"
    });
    assert!(should_recheck_unlock_after_exit_recovery(
        Some(&unreachable),
        &reachable,
        false,
    ));
    assert!(!should_recheck_unlock_after_exit_recovery(
        Some(&reachable),
        &json!({ "proxy": Value::Null, "proxyReachability": "unreachable" }),
        true,
    ));
}

#[test]
fn exit_recovery_unlock_gate_detects_exit_change_or_degraded_unlock() {
    let before = json!({
        "proxy": { "ip": "1.1.1.1" },
        "proxyReachability": "reachable"
    });
    let same = json!({
        "proxy": { "ip": "1.1.1.1" },
        "proxyReachability": "reachable"
    });
    let changed = json!({
        "proxy": { "ip": "8.8.8.8" },
        "proxyReachability": "reachable"
    });
    assert!(!should_recheck_unlock_after_exit_recovery(
        Some(&before),
        &same,
        false,
    ));
    assert!(should_recheck_unlock_after_exit_recovery(
        Some(&before),
        &changed,
        false,
    ));
    assert!(should_recheck_unlock_after_exit_recovery(
        Some(&before),
        &same,
        true,
    ));
}

#[test]
fn unreachable_retry_backoff_caps_without_overflow() {
    assert_eq!(
        next_unreachable_retry_delay_ms(IPINFO_UNREACHABLE_RETRY_INITIAL_MS),
        30_000
    );
    assert_eq!(next_unreachable_retry_delay_ms(30_000), 60_000);
    assert_eq!(next_unreachable_retry_delay_ms(60_000), 60_000);
    assert_eq!(next_unreachable_retry_delay_ms(u64::MAX), 60_000);
}

#[test]
fn unreachable_retry_claim_is_atomic_and_rejects_stale_legs() {
    let seq = AtomicU64::new(7);
    assert_eq!(claim_schedule_seq(&seq, 7), Some(8));
    assert_eq!(seq.load(Ordering::SeqCst), 8);
    assert_eq!(claim_schedule_seq(&seq, 7), None);
    assert_eq!(seq.load(Ordering::SeqCst), 8);
}

// ── 探测重试（1:1 移植 上游 `IpInfoService.withRetry`）──
//
// 时间用 `start_paused = true`：`sleep` / `timeout` 由 tokio 自动推进虚拟时钟 ⇒ 断言的是**真实
// 的间隔与预算算术**，且零墙钟耗时、不碰宿主网络。

/// 调用计数器（每个测试各持一份，互不干扰）。
type Calls = std::rc::Rc<std::cell::Cell<usize>>;

/// 造一个「前 `fail_times` 次失败、之后成功」的尝试动作，调用次数记进 `calls`。
fn flaky_attempt(
    calls: Calls,
    fail_times: usize,
) -> impl FnMut() -> std::future::Ready<ProbeResult> {
    move || {
        let n = calls.get();
        calls.set(n + 1);
        std::future::ready(if n < fail_times {
            Err(ProbeFailure::Http(501 + u16::try_from(n).unwrap()))
        } else {
            Ok(json!({ "ip": "203.0.113.1" }))
        })
    }
}

/// **成功即止**：第一次就成功时不得再试第二次（重试是补救，不是加压）。
#[tokio::test(start_paused = true)]
async fn retry_stops_at_first_success() {
    let calls: Calls = Default::default();
    let out = with_ipinfo_retry(
        flaky_attempt(calls.clone(), 0),
        IPINFO_DIRECT_ATTEMPTS,
        IPINFO_DIRECT_RETRY_MS,
        None,
    )
    .await;
    assert!(out.is_ok(), "首次成功却回了失败");
    assert_eq!(
        calls.get(),
        1,
        "首次成功后仍继续重试 ⇒ 每次探测都在给出口 IP 端点做无谓加压"
    );
}

/// **失败会重试**（本轮要根治的症状）：一次失败不再是终局。
///
/// 变异锁：把重试删成单次（`attempts` 恒 1 / 循环体 `break`）→ 转红。
#[tokio::test(start_paused = true)]
async fn retry_recovers_from_transient_failure() {
    let calls: Calls = Default::default();
    let out = with_ipinfo_retry(
        flaky_attempt(calls.clone(), 2),
        IPINFO_DIRECT_ATTEMPTS,
        IPINFO_DIRECT_RETRY_MS,
        None,
    )
    .await;
    assert!(
        out.is_ok(),
        "3 次预算内第 3 次成功，却回了失败 ⇒ 起核瞬间的一次抖动就把状态栏 IP/旗面/延迟三格一起打空，\
             即使按需自愈稍后兜底，用户也会先经历一轮无意义的失败态"
    );
    assert_eq!(calls.get(), 3, "定额 3 次应恰好用满到成功那次");
}

/// **额度用尽回最后一次的错**：诊断要看终态，不是首次抖动。
#[tokio::test(start_paused = true)]
async fn retry_exhausts_budget_and_reports_last_error() {
    let calls: Calls = Default::default();
    let out = with_ipinfo_retry(
        flaky_attempt(calls.clone(), usize::MAX),
        IPINFO_PROXY_ATTEMPTS,
        IPINFO_PROXY_RETRY_MS,
        None,
    )
    .await;
    assert_eq!(
        out.unwrap_err(),
        ProbeFailure::Http(502),
        "应冒泡**最后**一次的错误（回首次错会把「一直没好」误报成「一开始没好」）"
    );
    assert_eq!(
        calls.get(),
        IPINFO_PROXY_ATTEMPTS as usize,
        "常规 proxy 腿定额 2 次"
    );
}

/// **总预算封顶**：间隔 × 次数超出 [`IPINFO_PROBE_BUDGET_MS`] 时，到点即止，不跑满次数。
///
/// 这是 post-connect 腿（4×4s = 12s > 10s 预算）的真实形态 —— 上游 同款截断
/// （`IpInfoService.ts:257-290` 的 deadline 检查 + 赛跑 `setTimeout`）。
///
/// 变异锁：去掉 `tokio::time::timeout` 封顶 → 调用次数变 4、转红。
#[tokio::test(start_paused = true)]
async fn retry_is_capped_by_the_total_budget() {
    let calls: Calls = Default::default();
    let started = tokio::time::Instant::now();
    let out = with_ipinfo_retry(
        flaky_attempt(calls.clone(), usize::MAX),
        IPINFO_PROXY_POST_CONNECT_ATTEMPTS,
        IPINFO_PROXY_POST_CONNECT_RETRY_MS,
        Some(started + Duration::from_millis(IPINFO_PROBE_BUDGET_MS)),
    )
    .await;
    let elapsed = started.elapsed();
    assert_eq!(out, Err(ProbeFailure::Http(503)));
    assert!(
        elapsed <= Duration::from_millis(IPINFO_PROBE_BUDGET_MS),
        "跑过了总预算（{elapsed:?}）⇒ 在飞窗口无界拉长，peek 型消费方（托盘/水合腿）跟着空更久"
    );
    assert!(
        calls.get() < IPINFO_PROXY_POST_CONNECT_ATTEMPTS as usize,
        "4×4s = 12s 超出 10s 预算，必须被截断在第 4 次之前（实际 {} 次）",
        calls.get()
    );
}

/// 读当前缓存快照（`commit_ipinfo_snapshot` 的落地结果）。
fn cached_snapshot() -> Value {
    ipinfo_state()
        .lock()
        .unwrap()
        .cache
        .clone()
        .expect("前置：本测试已至少落地过一次快照")
}

fn commit_test_snapshot(epoch: u64, seq: u64, snap: &Value) -> bool {
    commit_ipinfo_snapshot(epoch, seq, snap).is_some()
}

/// 造一份带代理出口的快照（`cc` = 代理出口地区码）。
fn snap_with_proxy(ip: &str, cc: &str) -> Value {
    json!({
        "direct": { "ip": "9.9.9.9", "countryCode": "CN" },
        "proxy": { "ip": ip, "countryCode": cc },
        "updatedAt": 1,
    })
}

/// 造一份**没有**代理出口的快照（核未起 / 已停 ⇒ proxy=null）。
fn snap_direct_only() -> Value {
    json!({
        "direct": { "ip": "9.9.9.9", "countryCode": "CN" },
        "proxy": Value::Null,
        "updatedAt": 1,
    })
}

/// 一条腿**开探那一刻**取的完整判据（世代 + 排程线快照）—— 与生产代码里 `let epoch = …;
/// let seq = …;` 那两行同刻同序。测试里所有「开探」都必须走它，否则模型与实现就漂了。
/// 排程（[`next_ipinfo_schedule_seq`]）则由各段按事件时刻**单独**调，那才是本轮修的那一维。
fn probe_start() -> (u64, u64) {
    (next_ipinfo_epoch(), current_ipinfo_schedule_seq())
}

/// 🔴 **回归**：被更新的腿超越的旧腿，绝不许落地（不写缓存、不广播、不伴测）。
///
/// # 缺陷长相
///
/// 世代闸原先**只在探测「之前」查一次**，而 [`build_ipinfo_snapshot`] 最长跑
/// `IPINFO_PROBE_BUDGET_MS × 2 = 20s`（direct 和 proxy 各自封顶），排程间隔却只有 4s ——
/// **探测窗口远大于排程间隔**，先发起的慢腿完全可能在后发起的快腿之后落地，同时污染
/// `IPINFO_CACHE` 与广播。且 `delay_ms == 0` 的停核腿连那一次都不查。
///
/// # 时刻口径：两条时间线，各段按**真实事件顺序**逐个调
///
/// - [`next_ipinfo_schedule_seq`] = 一次**排程 / 事件**（起核就绪、停核、热切、启动腿、手点）；
/// - [`probe_start`] = 一次**开探**（睡满之后领世代 + 快照排程线，与读 status/config 同刻）。
///
/// 故段内的调用先后 == 真机上的事件/开探先后。段 (a)/(b)/(c)/(d) 的开探先后是
/// startup t=3s < ready t≈6.5s、stop t=0 < restart t≈5.5s、B t=4s < C t=5s、手点 t≈2 < 收敛 t=4，
/// 四条的排程都落在两腿开探之前 ⇒ 排程线同值、**由世代定序**，四段原样成立。
/// 段 (f) 是唯一「排程夹在两次开探之间」的形态 —— 世代闸对它天生失明，只有排程线认得出。
///
/// # 为什么各段挤在同一个 `#[test]` 里
///
/// 各段共用 `IPINFO_REFRESH_EPOCH` / `IPINFO_CACHE` / `IPINFO_INFLIGHT` 三个**进程级 static**；
/// 拆成多个测试会被 cargo 的并行 runner 交错执行而互相污染（一段领的世代把另一段的腿作废掉、
/// 一段置的在飞标记让另一段的 peek 吐置空帧），从而变成随机假红。
///
/// ⚠️ 本测试是全仓**唯一**碰这三个 static 的测试，这一点必须保持：将来再加动世代 / 动缓存 /
/// 动在飞标记的测试，要么并进本函数，要么给它们配一把测试锁 —— 另起一个 `#[test]` 会让两边都变
/// 成随机红。
///
/// **变异锁**：删掉 [`commit_ipinfo_snapshot`] 里的世代比对 → 段 (a)–(d) 转红；删掉排程线比对
/// → 段 (f) 转红（段 (a)–(d) **全绿**，这正是第三轮复审逮到的那一半）。
#[tokio::test(start_paused = true)]
async fn stale_probe_leg_must_not_overwrite_newer_leg() {
    assert_eq!(
        peek_ipinfo_snapshot()["revision"],
        json!(0),
        "进程初始空快照也必须携带可比较版本"
    );
    // ── 前提：世代**严格单调递增且互不相等** ──
    // 若两条腿能领到同一个号，「后来者胜」就退化成「两条都算最新」，下面整道闸形同虚设。
    // **变异锁**：把 `next_ipinfo_epoch` 的 `fetch_add(1, …) + 1` 改成 `load(…) + 1` → 此处转红。
    let (e1, e2, e3) = (
        next_ipinfo_epoch(),
        next_ipinfo_epoch(),
        next_ipinfo_epoch(),
    );
    assert!(e1 < e2 && e2 < e3, "世代号必须严格递增：{e1} / {e2} / {e3}");
    // 排程线同理：两次事件领到同一个号 ⇒ 「我开探后世界又变了」这件事无从表达。
    let (s1, s2) = (next_ipinfo_schedule_seq(), next_ipinfo_schedule_seq());
    assert!(s1 < s2, "排程线必须严格递增：{s1} / {s2}");

    // ── 序列 (a) 冷启动：startup 腿 t=3s 开探（慢），起核就绪腿 t≈6.5s 开探（快，先落地）──
    // 两次排程（startup_tasks t≈1、autoconnect 起核就绪 t≈2.5）都发生在两腿开探**之前**
    // ⇒ 两腿快照到同一个排程线值，本序列纯由世代定序。
    next_ipinfo_schedule_seq(); // t≈1 startup_tasks 排程
    next_ipinfo_schedule_seq(); // t≈2.5 起核就绪 → 排程
    let (startup, startup_seq) = probe_start(); // t=3
    let (started, started_seq) = probe_start(); // t≈6.5
    assert_eq!(
        startup_seq, started_seq,
        "两腿都在最后一次排程之后开探 ⇒ 排程线同值，本序列的判据只剩世代"
    );

    let fresh = snap_with_proxy("1.1.1.1", "HK");
    assert!(
        commit_test_snapshot(started, started_seq, &fresh),
        "最新一腿必须能落地，否则这道闸就成了「谁都别想发布」的死规则"
    );
    // startup 腿 t≈10s 才探完，此刻核还没起 ⇒ 它手里是 proxy=null。
    assert!(
        !commit_test_snapshot(startup, startup_seq, &snap_direct_only()),
        "冷启动慢腿必须退场：它一落地就把代理出口盖成 null ⇒ 状态栏回退 '—'、旗面消失"
    );
    assert_eq!(
        cached_snapshot()["proxy"]["countryCode"],
        json!("HK"),
        "缓存被旧腿盖回 direct-only ⇒ 序列 (a) 复现"
    );

    // ── 序列 (b) 停核 → 1.5s 后起核：停核腿零延迟、t=0 就开探；起核腿 t≈5.5s 才开探 ──
    next_ipinfo_schedule_seq(); // t=0 停核事件（零延迟腿：排程与开探同刻）
    let (stopped, stopped_seq) = probe_start();
    next_ipinfo_schedule_seq(); // t≈1.5 起核就绪 → 排程（睡 4s）
    let (restarted, restarted_seq) = probe_start(); // t≈5.5 开探
    assert!(commit_test_snapshot(
        restarted,
        restarted_seq,
        &snap_with_proxy("2.2.2.2", "JP")
    ));
    assert!(
        !commit_test_snapshot(stopped, stopped_seq, &snap_direct_only()),
        "零延迟停核腿完全跳过睡前那道闸，只能靠探测**之后**这道闸挡住"
    );
    assert_eq!(
        cached_snapshot()["proxy"]["countryCode"],
        json!("JP"),
        "停核腿把刚起的新出口盖成 null ⇒ 序列 (b) 复现"
    );

    // ── 序列 (c) 连点热切 B→C（间隔 <4s）：两次排程都落在两腿开探之前 ⇒ 排程线同值，
    // 由世代定序。B 腿 t=4s 开探（慢），C 腿 t=5s 开探（快）先落地。
    // 间隔 >4s 的那个变体（世代闸认不出）见段 (f)。
    next_ipinfo_schedule_seq(); // t=0 切到 B
    next_ipinfo_schedule_seq(); // t=1 切到 C
    let (node_b, node_b_seq) = probe_start(); // t=4
    let (node_c, node_c_seq) = probe_start(); // t=5
    assert_eq!(
        node_b_seq, node_c_seq,
        "连点（<4s）两腿快照到同一个排程线值"
    );
    assert!(commit_test_snapshot(
        node_c,
        node_c_seq,
        &snap_with_proxy("3.3.3.3", "SG")
    ));
    assert!(
        !commit_test_snapshot(node_b, node_b_seq, &snap_with_proxy("4.4.4.4", "HK")),
        "B 腿后到必须退场，否则状态栏长期显示已经切走的 B 的出口 IP 与旗面"
    );
    let cached = cached_snapshot();
    assert_eq!(
        cached["proxy"]["ip"],
        json!("3.3.3.3"),
        "序列 (c) 复现：显示的是切走的那个节点"
    );
    assert_eq!(cached["proxy"]["countryCode"], json!("SG"));

    // ── 🟠 序列 (d) 收敛窗口内手点「网络检测」：**新增的回归段** ──
    //
    // 真机路径：t=0 起核就绪 → 排程 4s 收敛腿；t≈2 用户点首页「网络检测」（按钮此刻可点：
    // `disabled={!connected || unlockCooldown}`，而 `unlockCooldown` 派生自解锁 `lastRunAt`，
    // 重连后通常 >15s ⇒ 不置灰）→ `ipinfoApi.get(true, true)` force 绕过 TTL 立刻开探。
    // 选路尚未收敛 ⇒ 这一次**大概率拿回 `proxy=null`**（这正是那 4s 存在的全部理由）。
    //
    // 旧实现在**排程时**（t=0）就领了号 ⇒ 手点腿（t=2）领到更大的号 ⇒ t=4 收敛腿醒来一比对即
    // 判过期、**原地退场、永不开探**；赢的是设计自己判定为不可信的那次探测。按需复查至少要再等
    // 一轮退避，期间状态栏 `—`、两处旗面消失、`proxy_probed=false` 连伴测都不跑。
    //
    // 改成**开探时**领号后，先后关系颠倒过来：手点腿 t=2 先领，收敛腿 t=4 后领 ⇒ 收敛腿胜。
    next_ipinfo_schedule_seq(); // t=0 起核就绪 → 排程收敛腿（睡 4s）
    next_ipinfo_schedule_seq(); // t≈2 用户手点：force 腿的排程与开探同刻
    let (manual_click, manual_seq) = probe_start(); // t≈2 开探
    assert!(
        commit_test_snapshot(manual_click, manual_seq, &snap_direct_only()),
        "手点腿此刻是最新的一条，它自己必须能落地（否则用户点了按钮什么都不会发生）"
    );
    let (settled, settled_seq) = probe_start(); // t=4：收敛腿睡满后才领号、才开探
    assert!(
        settled > manual_click,
        "🟠 号必须按**开探**顺序发：排程时领号会让 t=0 排上的收敛腿(号 {settled})\
             反而旧于 t≈2 的手点腿(号 {manual_click})，收敛腿于是永不开探"
    );
    assert_eq!(
        settled_seq, manual_seq,
        "手点腿的排程发生在收敛腿开探**之前** ⇒ 两腿快照到同一个排程线值，本序列仍由世代定序；\
             若排程线在这里把收敛腿判过期，本轮新加的那一半判据就把 round-2 修好的洞又打开了"
    );
    assert!(
        commit_test_snapshot(settled, settled_seq, &snap_with_proxy("6.6.6.6", "JP")),
        "收敛后那条重探腿必须能落地 —— 它才是唯一能拿到真出口的一次探测"
    );
    assert_eq!(
        cached_snapshot()["proxy"]["ip"],
        json!("6.6.6.6"),
        "序列 (d) 复现：收敛腿被窗口内的手点腿静默作废，状态栏停在 proxy=null（`—` + 无旗面）"
    );

    // ── 🔴 序列 (f) 两次热切间隔 >4s：**世代闸对它天生失明**（第三轮复审的回归段）──
    //
    // 真机路径（间隔 >4s 完全常规）：
    //   t=0   热切到 B → L1 置在飞 + 广播置空，睡到 t=4；
    //   t=4.0 L1 醒 → 领世代 → 读 status/config（selected=B）→ 经 B 的隧道开探；
    //   t=4.1 热切到 C → L2 排程，睡到 t=8.1 —— **它要到 t=8.1 才领世代**；
    //   t=5.0 L1 探完落地：`IPINFO_REFRESH_EPOCH` 仍是 L1 自己的号 ⇒ 过闸。
    //
    // 后果两条、性质不同：广播 B 的出口（状态栏 + 两处旗面显示已切走的节点，~4s 后自愈），
    // 以及 `spawn_warm_rtt_probe` 把**经 C 的隧道量到的 RTT** 写进 B 的延迟徽标 ——
    // 后者**持久**（`latencyMap[B]` 保留错值到下次测 B 为止），而那道复查存在的全部理由
    // 就是「记错比不记更糟」。
    //
    // 根因：一个计数器兼了两件事 ——「谁最新」（该在**排程**时宣告）与「谁的世界快照最新」
    // （该在**开探**时取号）。round-1 用排程时刻做后者、round-2 用开探时刻做前者，两边都只对一半。
    next_ipinfo_schedule_seq(); // t=0 热切到 B → L1 排程
    let (l1, l1_seq) = probe_start(); // t=4.0 L1 领世代 + 快照排程线 → 开探（走 B）
    next_ipinfo_schedule_seq(); // t=4.1 热切到 C → L2 排程（尚未领世代）
    assert_eq!(
        IPINFO_REFRESH_EPOCH.load(Ordering::SeqCst),
        l1,
        "前置：L2 还在睡、尚未领号 ⇒ 世代仍是 L1 自己的 —— 这正是世代闸在本序列里失明的原因，\
             也是为什么本段的红/绿完全取决于排程线那一半判据"
    );
    assert!(
        !commit_test_snapshot(l1, l1_seq, &snap_with_proxy("8.8.8.8", "HK")),
        "🔴 睡眠中的新腿必须能作废在飞的旧腿：L1 落地会广播已切走的 B 的出口，\
             并把经 C 隧道量到的 RTT 持久写进 B 的延迟徽标"
    );
    assert_eq!(
        cached_snapshot()["proxy"]["ip"],
        json!("6.6.6.6"),
        "序列 (f) 复现：缓存被 B 腿盖掉（peek 型消费方随即吐已切走的节点）"
    );
    let (l2, l2_seq) = probe_start(); // t=8.1 L2 醒 → 领世代开探
    assert!(
        commit_test_snapshot(l2, l2_seq, &snap_with_proxy("5.5.5.5", "SG")),
        "L2 是最新的一条，它自己必须能落地（否则这道闸又成了「谁都别想发布」）"
    );
    assert_eq!(cached_snapshot()["proxy"]["ip"], json!("5.5.5.5"));

    // ── 可见 pending 与终态：同毫秒时仍按 revision 定序 ──
    let before = peek_ipinfo_snapshot();
    let (ticket, pending) = declare_scheduled_refresh(IPINFO_SETTLE_DELAY_MS);
    assert_eq!(
        pending,
        peek_ipinfo_snapshot(),
        "peek 必须复用原 pending 帧"
    );
    assert!(pending["proxy"].is_null() && pending["direct"].is_null());
    assert_eq!(pending["loading"], json!(true));
    assert!(pending["revision"].as_u64() > before["revision"].as_u64());
    assert_eq!(
        cached_snapshot()["proxy"]["ip"],
        json!("5.5.5.5"),
        "pending 不得毒化真实终态 TTL 缓存"
    );
    assert_eq!(
        fresh_cached_snapshot(),
        Some(pending.clone()),
        "非 force 水合也不得在 pending 期间返回旧出口"
    );

    // 第二个事件同步替换 pending；旧排程醒来时不能抢新版的探测身份。
    let (new_ticket, newer_pending) = declare_scheduled_refresh(IPINFO_SETTLE_DELAY_MS);
    assert!(newer_pending["revision"].as_u64() > pending["revision"].as_u64());
    assert!(begin_scheduled_probe(ticket, true).is_none());
    assert_eq!(peek_ipinfo_snapshot(), newer_pending);
    assert!(finish_scheduled_probe(ticket, None).is_none());
    assert_eq!(peek_ipinfo_snapshot(), newer_pending);

    let (manual_epoch, manual_seq) = begin_manual_probe();
    let manual_frame = commit_ipinfo_snapshot(manual_epoch, manual_seq, &snap_direct_only())
        .expect("手点腿在自动收敛窗口内应可先落地");
    assert!(manual_frame["revision"].as_u64() > newer_pending["revision"].as_u64());
    assert_eq!(
        ipinfo_state().lock().unwrap().pending_seq,
        Some(new_ticket),
        "手点终态不得取消自动长热身排程"
    );
    let (landed, landed_seq) = begin_scheduled_probe(new_ticket, true).unwrap();
    let status = ProxyStatus {
        running: true,
        ..Default::default()
    };
    let local = LocalHttpProxy {
        port: 31002,
        auth: None,
        inbound: crate::runtime::proxy::LocalInbound::ProbeProxy,
    };
    let proxy = json!({ "ip": "7.7.7.7", "countryCode": "SG" });
    let mut early = ipinfo_snapshot(
        &status,
        Some(&local),
        Some("fallback"),
        None,
        Ok(proxy.clone()),
    );
    early["loading"] = json!(true);
    let early_frame = commit_ipinfo_snapshot(landed, landed_seq, &early).unwrap();
    assert!(early_frame["revision"].as_u64() > manual_frame["revision"].as_u64());
    assert!(early_frame["direct"].is_null());
    assert!(early_frame.get("error").is_none());
    assert_eq!(early_frame["proxyReachability"], "reachable");
    assert_eq!(early_frame["dohBlocked"], "fallback");
    assert_eq!(peek_ipinfo_snapshot(), early_frame);
    assert_eq!(cached_snapshot(), manual_frame);
    assert_eq!(fresh_cached_snapshot(), Some(early_frame.clone()));

    let complete = ipinfo_snapshot(
        &status,
        Some(&local),
        Some("fallback"),
        Some(Ok(json!({ "ip": "9.9.9.9", "countryCode": "CN" }))),
        Ok(proxy),
    );
    let final_frame = commit_ipinfo_snapshot(landed, landed_seq, &complete).unwrap();
    assert!(final_frame["revision"].as_u64() > early_frame["revision"].as_u64());
    assert_eq!(final_frame["proxy"], early_frame["proxy"]);
    assert_eq!(final_frame["direct"]["ip"], "9.9.9.9");
    let report = diagnostic_exit_probe(landed_seq, None).unwrap();
    assert!(diagnostic_exit_probe(landed_seq - 1, None).is_none());
    assert!(diagnostic_exit_probe(landed_seq, Some("other")).is_none());
    assert!(report.ends_with("Z direct=ok proxy=ok"));
    assert!(!report.contains("9.9.9.9"));
    assert_eq!(
        final_frame,
        peek_ipinfo_snapshot(),
        "终态与 peek 必须是同一权威帧"
    );
    assert!(finish_scheduled_probe(new_ticket, None).is_none());

    let mut observed = complete.clone();
    observed["iosMeasurementEpoch"] = json!("observed");
    commit_ipinfo_snapshot(landed, landed_seq, &observed).unwrap();
    assert_eq!(
        diagnostic_exit_probe(landed_seq, Some("observed")),
        Some(report)
    );
    assert!(diagnostic_exit_probe(landed_seq, None).is_none());

    // 停核同步清代理并写缓存，旧在飞探测不能在新版后落地。
    let (stop_ticket, stopped) = declare_scheduled_refresh(0);
    assert!(stopped["proxy"].is_null());
    assert!(diagnostic_exit_probe(stop_ticket, Some("observed")).is_none());
    assert_eq!(stopped, peek_ipinfo_snapshot());
    assert_eq!(stopped, cached_snapshot());
    assert!(stopped["revision"].as_u64() > final_frame["revision"].as_u64());
    assert!(!commit_test_snapshot(landed, landed_seq, &complete));
    let (stop_epoch, stop_seq) = begin_scheduled_probe(stop_ticket, false).unwrap();
    let (_, restarted_pending) = declare_scheduled_refresh(IPINFO_SETTLE_DELAY_MS);
    assert!(
        !commit_test_snapshot(stop_epoch, stop_seq, &snap_direct_only()),
        "旧停核探测不得越过重启 pending"
    );
    assert_eq!(peek_ipinfo_snapshot(), restarted_pending);

    // ── 🔴 段 (g) 出口**直判无效终态**：mark 必须宣告排程线，否则在飞探测腿把终态盖回去 ──
    //
    // 真机路径：
    //   t=0    TS 隧道就绪边沿 → 排一次 refresh（收敛 4s）；
    //   t=4    腿醒来领世代 + 快照排程线 → 开探（proxy 侧预算最长 20s）；
    //   t=5    exit peer 掉线 → `reconcile_ts_exit_block` 跨态 → `mark_exit_blocked`
    //          → `mark_ipinfo_proxy_blocked` 直落 `proxyBlocked` 终态；
    //   t=15   探测腿落地。不宣告时**两个计数器在整段无人自增** ⇒ 恒过闸 ⇒ 用一个对已知无效出口
    //          的探测结果（`proxy:null` + `error`）覆盖 `proxyBlocked`。
    //
    // 为什么覆盖了就回不来：`reconcile_ts_exit_block` 是**边沿**触发、同态帧直接早退 ⇒ 终态
    // **不会重落**；按需复查只认“不可达”、不知道丢失的 TS API 直判原因，不能重建这个终态。
    //
    // **变异锁**：删掉 `commit_proxy_blocked_snapshot` 体首那行 `next_ipinfo_schedule_seq();`
    // → 本段转红（这一段调的就是生产函数本体，不是复刻）。
    next_ipinfo_schedule_seq(); // t=0 TS 隧道就绪 → 排 refresh（睡 4s）
    let (blocked_probe, blocked_probe_seq) = probe_start(); // t=4 腿醒来开探
                                                            // t=5 直判终态落地（= `mark_ipinfo_proxy_blocked` 去掉广播的那一半，见该函数文档）。
    commit_proxy_blocked_snapshot("ts-exit-device-offline");
    assert_eq!(
        cached_snapshot()["proxyBlocked"],
        json!("ts-exit-device-offline"),
        "前置：终态已落进权威缓存（peek 型消费方就是从这里读的）"
    );
    // t=15 在飞腿落地 —— 必须退场。
    assert!(
        !commit_test_snapshot(blocked_probe, blocked_probe_seq, &snap_direct_only()),
        "🔴 直判终态之后落地的在飞腿必须退场：它探的是一个**已知无效**的出口，结果只可能是 \
             null/error，而覆盖掉 proxyBlocked 之后终态不会重落（reconcile 同态早退）"
    );
    assert_eq!(
        cached_snapshot()["proxyBlocked"],
        json!("ts-exit-device-offline"),
        "段 (g) 复现：状态栏从「出口无效」被改写成「检测失败」，并一直挂到下一次真跨态"
    );

    // 自愈认领与手点交错：自愈若先认领，手点领更大的世代且能落地；
    // 若手点先宣告，自愈 CAS 失败。两者不允许出现“旧自愈在手点后领更大世代”的中间态。
    let expected = current_ipinfo_schedule_seq();
    let (retry_epoch, retry_seq) = claim_unreachable_retry_probe(expected).unwrap();
    let (manual_epoch, manual_seq) = begin_manual_probe();
    assert!(retry_epoch < manual_epoch && retry_seq < manual_seq);
    assert!(commit_ipinfo_snapshot(manual_epoch, manual_seq, &snap_direct_only()).is_some());
    assert!(!commit_test_snapshot(
        retry_epoch,
        retry_seq,
        &snap_with_proxy("8.8.8.8", "HK")
    ));
    assert!(claim_unreachable_retry_probe(retry_seq).is_none());

    // The single shared-state fixture also exercises the real cancellation path.
    let (ticket, _) = declare_scheduled_refresh(IPINFO_SETTLE_DELAY_MS);
    let (epoch, seq) = begin_scheduled_probe(ticket, true).unwrap();
    let started = tokio::time::Instant::now();
    let attempts = std::cell::Cell::new(0);
    let dropped = std::cell::Cell::new(false);
    struct MarkDropped<'a>(&'a std::cell::Cell<bool>);
    impl Drop for MarkDropped<'_> {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }
    let (_, stopped) = tokio::join!(
        run_automatic_ipinfo_probe(ticket, async {
            let _drop = MarkDropped(&dropped);
            let _ = with_ipinfo_retry(
                || async {
                    attempts.set(attempts.get() + 1);
                    Err(ProbeFailure::Transport)
                },
                IPINFO_PROXY_POST_CONNECT_ATTEMPTS,
                IPINFO_PROXY_POST_CONNECT_RETRY_MS,
                None,
            )
            .await;
            panic!("a superseded task completed its retry budget");
        }),
        async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let _ = begin_manual_probe();
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert!(
                !dropped.get(),
                "manual detection must preserve the background schedule"
            );
            declare_scheduled_refresh(0).1
        },
    );
    assert!(dropped.get());
    assert_eq!(attempts.get(), 1);
    assert!(started.elapsed() < Duration::from_millis(IPINFO_PROXY_POST_CONNECT_RETRY_MS));
    assert!(!ipinfo_probe_is_current(epoch, seq));
    assert!(finish_scheduled_probe(ticket, None).is_none());
    assert_eq!(peek_ipinfo_snapshot(), stopped);

    // A blocked verdict cancels even a task that has not first been polled.
    let (ticket, _) = declare_scheduled_refresh(IPINFO_SETTLE_DELAY_MS);
    let blocked = commit_proxy_blocked_snapshot("ts-exit-device-offline");
    run_automatic_ipinfo_probe(ticket, async {
        panic!("a previously revoked probe opened");
    })
    .await;
    assert_eq!(peek_ipinfo_snapshot(), blocked);

    // If the response itself is still pending, invalidation drops it too.
    let (ticket, _) = declare_scheduled_refresh(IPINFO_SETTLE_DELAY_MS);
    let in_request = std::cell::Cell::new(false);
    dropped.set(false);
    let (_, replacement) = tokio::join!(
        run_automatic_ipinfo_probe(ticket, async {
            let _drop = MarkDropped(&dropped);
            in_request.set(true);
            std::future::pending::<()>().await;
        }),
        async {
            tokio::task::yield_now().await;
            assert!(in_request.get());
            declare_scheduled_refresh(IPINFO_SETTLE_DELAY_MS).1
        },
    );
    assert!(dropped.get());
    assert_eq!(peek_ipinfo_snapshot(), replacement);

    // Manual detection supersedes publication, while the route and its already
    // observed proxy are still current. The superseded direct result cannot fill in.
    let (ticket, _) = declare_scheduled_refresh(IPINFO_SETTLE_DELAY_MS);
    let (epoch, seq) = begin_scheduled_probe(ticket, true).unwrap();
    let retained = commit_ipinfo_snapshot(epoch, seq, &early).unwrap();
    let (manual_epoch, manual_seq) = begin_manual_probe();
    assert!(commit_ipinfo_snapshot(epoch, seq, &complete).is_none());
    let terminal = finish_scheduled_probe(ticket, None).expect("retired ticket closes its partial");
    assert_eq!(terminal["proxy"], retained["proxy"]);
    assert_eq!(terminal["updatedAt"], retained["updatedAt"]);
    assert_eq!(terminal["loading"], json!(false));
    assert!(terminal["direct"].is_null());
    assert_eq!(fresh_cached_snapshot(), Some(terminal.clone()));
    assert_eq!(peek_ipinfo_snapshot(), terminal);
    assert!(commit_ipinfo_snapshot(manual_epoch, manual_seq, &complete).is_some());

    // A rejected Core receipt cannot become terminal through the legacy
    // finalizer, including when a settle episode returns to idle.
    let (ticket, _) = declare_scheduled_refresh(IPINFO_SETTLE_DELAY_MS);
    let (epoch, seq) = begin_scheduled_probe(ticket, true).unwrap();
    let partial = commit_ipinfo_snapshot(epoch, seq, &early).unwrap();
    let rejected = partial["revision"].as_u64();
    let terminal = finish_scheduled_probe(ticket, rejected).unwrap();
    assert!(terminal["proxy"].is_null());
    assert_eq!(terminal["proxyReachability"], "unknown");
    assert_eq!(fresh_cached_snapshot(), Some(terminal));

    let (ticket, _) = declare_scheduled_refresh(IPINFO_SETTLE_DELAY_MS);
    let (epoch, seq) = begin_scheduled_probe(ticket, true).unwrap();
    let legacy = commit_ipinfo_snapshot(epoch, seq, &early).unwrap();
    let terminal = finish_scheduled_probe(ticket, rejected).unwrap();
    assert_eq!(terminal["proxy"], legacy["proxy"]);
    assert_eq!(terminal["updatedAt"], legacy["updatedAt"]);
}
