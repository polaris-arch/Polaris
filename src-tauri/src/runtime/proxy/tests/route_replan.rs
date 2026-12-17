use super::*;

/// 被测对象是 `managed_tun_interface_for_network_watcher` / `managed_tun_interface_for_session` /
/// `ExitInterfaceId` —— 三者都留在 src-tauri，故这半段不随 E2② 搬走。
///
/// 它原本是 `dns_monitor_lines_follow_platform_event_shapes` 的后半段；前半段（平台 monitor 行的
/// 解析）已随被测符号迁进 `polaris-platform-events`。**测试跟着被测符号走，不跟着断言里出现的类型走。**
#[test]
fn managed_tun_interface_resolution_follows_platform_and_mode() {
    let mut config = UserConfig {
        proxy_mode_type: polaris_config_engine::user_config::proxy_mode::ProxyModeType::Tun,
        tun_config: Some(Default::default()),
        ..Default::default()
    };
    assert_eq!(
        managed_tun_interface_for_network_watcher(&config, Platform::Win).as_deref(),
        Some("polaris-tun0")
    );
    assert_eq!(
        managed_tun_interface_for_network_watcher(&config, Platform::Linux).as_deref(),
        Some(polaris_helper_proto::linux_dns::TUN_INTERFACE_NAME)
    );
    assert_eq!(
        managed_tun_interface_for_network_watcher(&config, Platform::Mac),
        None
    );
    assert_eq!(
        managed_tun_interface_for_session(
            &config,
            Platform::Mac,
            ExitInterfaceId::from_alias("utun8")
        ),
        ExitInterfaceId::from_alias("utun8"),
        "macOS 动态 utun 必须由 post-flight 捕获值补齐"
    );
    let win_session = managed_tun_interface_for_session(
        &config,
        Platform::Win,
        Some(ExitInterfaceId {
            alias: None,
            ifindex: Some(42),
        }),
    )
    .expect("Windows TUN 会话身份必须可得");
    assert_eq!(
        win_session.alias(),
        Some("polaris-tun0"),
        "Windows 路由闸返回 ifindex，接口快照/订阅必须继续用稳定别名"
    );
    assert_eq!(
        win_session.ifindex,
        Some(42),
        "同一张网卡的 ifindex 必须并进同一份身份，否则退场等待没有可比表示"
    );
    assert_eq!(
        managed_tun_interface_for_session(&config, Platform::Linux, None)
            .as_ref()
            .and_then(ExitInterfaceId::alias),
        Some(polaris_helper_proto::linux_dns::TUN_INTERFACE_NAME),
        "Linux 会话必须沿用 helper 与 sing-box 共同约定的稳定接口名"
    );
    config.proxy_mode_type =
        polaris_config_engine::user_config::proxy_mode::ProxyModeType::SystemProxy;
    assert_eq!(
        managed_tun_interface_for_network_watcher(&config, Platform::Win),
        None
    );
    assert_eq!(
        managed_tun_interface_for_session(
            &config,
            Platform::Mac,
            ExitInterfaceId::from_alias("utun8")
        ),
        None,
        "非 TUN 模式不得消费捕获接口"
    );
}

/// F5 回归：Windows 口径下「配置别名 + 路由闸 ifindex」与探测出的 ifindex 是同一张网卡。
/// 旧实现拿别名字符串 `!=` `"ifindex:42"`，必然判成两张网卡。
#[test]
fn exit_interface_identity_compares_windows_alias_and_ifindex_as_one_interface() {
    let managed = ExitInterfaceId::from_alias("polaris-tun0")
        .expect("非空别名是合法身份")
        .merged_with(Some(ExitInterfaceId {
            alias: None,
            ifindex: Some(42),
        }));
    let same = ExitInterfaceId {
        alias: None,
        ifindex: Some(42),
    };
    let other = ExitInterfaceId {
        alias: None,
        ifindex: Some(43),
    };
    assert_eq!(managed.same_interface(&same), Some(true));
    assert_eq!(managed.same_interface(&other), Some(false));
    assert_eq!(
        managed.alias(),
        Some("polaris-tun0"),
        "合并只补缺失表示，配置别名不得被覆盖"
    );

    // 只有别名的两侧按别名比。
    let mac = ExitInterfaceId::from_alias("utun8").unwrap();
    assert_eq!(
        mac.same_interface(&ExitInterfaceId::from_alias(" utun8 ").unwrap()),
        Some(true)
    );
    assert_eq!(
        mac.same_interface(&ExitInterfaceId::from_alias("utun9").unwrap()),
        Some(false)
    );

    // 没有共同表示 = 不可比，**不是**「不同」。
    assert_eq!(mac.same_interface(&same), None);
    assert_eq!(ExitInterfaceId::from_alias("   "), None);
}

/// F5 回归：退场等待的三态结局必须各自可达且可辨。
#[tokio::test]
async fn retiring_tun_route_wait_reports_each_outcome() {
    let managed = ExitInterfaceId::from_alias("polaris-tun0")
        .unwrap()
        .merged_with(Some(ExitInterfaceId {
            alias: None,
            ifindex: Some(42),
        }));
    let old_tun = ExitInterfaceId {
        alias: None,
        ifindex: Some(42),
    };
    let physical = ExitInterfaceId {
        alias: None,
        ifindex: Some(7),
    };

    // skipped：没有可等的对象。
    assert_eq!(
        wait_for_retiring_tun_route_outcome(None, 4, Duration::ZERO, || async {
            unreachable!("没有退场对象时不得发起任何探测")
        })
        .await,
        RetiringTunRouteOutcome::Skipped("no_managed_tun_interface")
    );

    // skipped：身份不可比（macOS 别名身份撞 Windows ifindex 探测）——旧实现在这里静默返回。
    let alias_only = ExitInterfaceId::from_alias("polaris-tun0").unwrap();
    assert_eq!(
        wait_for_retiring_tun_route_outcome(Some(&alias_only), 4, Duration::ZERO, || {
            let observed = old_tun.clone();
            async move { Some(observed) }
        })
        .await,
        RetiringTunRouteOutcome::Skipped("incomparable_interface_identity")
    );

    // matched：第 3 次探测出口终于切走。
    let observations = std::sync::Mutex::new(vec![
        Some(old_tun.clone()),
        Some(old_tun.clone()),
        Some(physical.clone()),
    ]);
    assert_eq!(
        wait_for_retiring_tun_route_outcome(Some(&managed), 8, Duration::ZERO, || {
            let next = observations.lock().unwrap().remove(0);
            async move { next }
        })
        .await,
        RetiringTunRouteOutcome::Retired { polls: 3 }
    );

    // timeout：界内每一次都仍是旧 TUN。
    assert_eq!(
        wait_for_retiring_tun_route_outcome(Some(&managed), 4, Duration::ZERO, || {
            let observed = old_tun.clone();
            async move { Some(observed) }
        })
        .await,
        RetiringTunRouteOutcome::TimedOut { polls: 4 }
    );

    // 探测不可读沿用旧行为：不空等满界。
    assert_eq!(
        wait_for_retiring_tun_route_outcome(Some(&managed), 4, Duration::ZERO, || async { None })
            .await,
        RetiringTunRouteOutcome::Retired { polls: 1 }
    );
}

#[test]
fn runtime_binding_replan_matrix_filters_noise_and_keeps_failover_safe() {
    let plan = RuntimeBindingPlan {
        bindings: BTreeMap::from([("node-a".into(), "en0".into())]),
        native_roots: BTreeSet::new(),
        covered_roots: BTreeSet::from(["node-a".into()]),
        probe_ips: BTreeMap::from([("node-a".into(), "198.51.100.77".parse().unwrap())]),
        candidate_count: 1,
        unresolved_roots: BTreeMap::new(),
    };
    let baseline = BTreeMap::from([
        ("en0".into(), (true, vec!["192.0.2.2".into()])),
        ("en9".into(), (true, vec!["198.51.100.2".into()])),
    ]);
    let unrelated_change = BTreeMap::from([
        ("en0".into(), (true, vec!["192.0.2.2".into()])),
        ("en9".into(), (false, vec!["198.51.100.2".into()])),
    ]);
    assert!(inferred_binding_replan_needed(
        &NetworkChangeImpact {
            route: true,
            route_unknown: true,
            ..Default::default()
        },
        &plan,
        Some(&baseline),
        Some(&baseline),
        None,
    ));
    assert!(inferred_binding_replan_needed(
        &NetworkChangeImpact {
            route: true,
            route_prefixes: BTreeSet::from([RoutePrefix::parse("198.51.100.0/24").unwrap(),]),
            ..Default::default()
        },
        &plan,
        Some(&baseline),
        Some(&baseline),
        None,
    ));
    assert!(!inferred_binding_replan_needed(
        &NetworkChangeImpact {
            route: true,
            route_prefixes: BTreeSet::from([RoutePrefix::parse("192.0.2.0/24").unwrap(),]),
            ..Default::default()
        },
        &plan,
        Some(&baseline),
        Some(&baseline),
        None,
    ));
    assert!(!inferred_binding_replan_needed(
        &NetworkChangeImpact {
            route: true,
            ..Default::default()
        },
        &plan,
        Some(&baseline),
        Some(&baseline),
        None,
    ));
    assert!(!inferred_binding_replan_needed(
        &NetworkChangeImpact {
            route: true,
            route_prefixes: BTreeSet::from([RoutePrefix::parse("0.0.0.0/0").unwrap()]),
            ..Default::default()
        },
        &plan,
        Some(&baseline),
        Some(&baseline),
        None,
    ));
    assert!(!inferred_binding_replan_needed(
        &NetworkChangeImpact {
            interface: true,
            ..Default::default()
        },
        &plan,
        Some(&baseline),
        Some(&unrelated_change),
        None,
    ));
    let bound_down = BTreeMap::from([("en0".into(), (false, Vec::new()))]);
    assert!(inferred_binding_replan_needed(
        &NetworkChangeImpact {
            interface: true,
            ..Default::default()
        },
        &plan,
        Some(&baseline),
        Some(&bound_down),
        None,
    ));

    let without_ip = RuntimeBindingPlan {
        candidate_count: 1,
        unresolved_roots: BTreeMap::from([("node-a".into(), "node-a.example.com".into())]),
        ..Default::default()
    };
    assert!(
        !inferred_binding_replan_needed(
            &NetworkChangeImpact {
                interface: true,
                ..Default::default()
            },
            &without_ip,
            Some(&baseline),
            Some(&unrelated_change),
            None,
        ),
        "没解析出 IP 的节点不能让无关网卡变化触发重启"
    );
    let unresolved = RuntimeBindingPlan {
        probe_ips: BTreeMap::from([("node-a".into(), "198.51.100.77".parse().unwrap())]),
        ..without_ip
    };
    assert!(inferred_binding_replan_needed(
        &NetworkChangeImpact {
            interface: true,
            ..Default::default()
        },
        &unresolved,
        Some(&baseline),
        Some(&unrelated_change),
        None,
    ));

    let tun_added = BTreeMap::from([
        ("en0".into(), (true, vec!["192.0.2.2".into()])),
        ("en9".into(), (true, vec!["198.51.100.2".into()])),
        ("utun8".into(), (true, vec!["172.19.0.1".into()])),
    ]);
    assert!(!inferred_binding_replan_needed(
        &NetworkChangeImpact {
            interface: true,
            ..Default::default()
        },
        &unresolved,
        Some(&baseline),
        Some(&tun_added),
        Some("utun8"),
    ));
    assert!(inferred_binding_replan_needed(
        &NetworkChangeImpact {
            interface: true,
            ..Default::default()
        },
        &unresolved,
        Some(&baseline),
        Some(&tun_added),
        None,
    ));

    let tun_added_and_physical_changed = BTreeMap::from([
        ("en0".into(), (false, vec!["192.0.2.2".into()])),
        ("en9".into(), (true, vec!["198.51.100.2".into()])),
        ("utun8".into(), (true, vec!["172.19.0.1".into()])),
    ]);
    assert!(
        inferred_binding_replan_needed(
            &NetworkChangeImpact {
                interface: true,
                ..Default::default()
            },
            &unresolved,
            Some(&baseline),
            Some(&tun_added_and_physical_changed),
            Some("utun8"),
        ),
        "忽略受管 TUN 只能消除自身噪音，不得吞掉同窗发生的物理接口变化"
    );

    let native = RuntimeBindingPlan {
        native_roots: BTreeSet::from(["node-a".into()]),
        covered_roots: BTreeSet::from(["node-a".into()]),
        probe_ips: BTreeMap::from([("node-a".into(), "198.51.100.77".parse().unwrap())]),
        candidate_count: 1,
        ..Default::default()
    };
    // F13：native 计划下的未知路由事件也要重算 —— 它可能就是下面那条 `198.51.100.77/32`
    // （只是事件源没能把前缀交出来）。此处此前断言 false，与下一格自相矛盾。
    assert!(inferred_binding_replan_needed(
        &NetworkChangeImpact {
            route: true,
            interface: true,
            route_unknown: true,
            ..Default::default()
        },
        &native,
        Some(&baseline),
        Some(&unrelated_change),
        None,
    ));
    assert!(inferred_binding_replan_needed(
        &NetworkChangeImpact {
            route: true,
            route_prefixes: BTreeSet::from([RoutePrefix::parse("198.51.100.77/32").unwrap(),]),
            ..Default::default()
        },
        &native,
        Some(&baseline),
        Some(&baseline),
        None,
    ));
    assert!(!inferred_binding_replan_needed(
        &NetworkChangeImpact {
            route: true,
            route_prefixes: BTreeSet::from([RoutePrefix::parse("203.0.113.0/24").unwrap(),]),
            ..Default::default()
        },
        &native,
        Some(&baseline),
        Some(&baseline),
        None,
    ));
}

/// 在跑的 TUN 会话，选中一个普通节点。
#[cfg(target_os = "linux")]
fn tun_session_runtime() -> (Arc<ProxyRuntime>, TestDir) {
    let (rt, _dir) = test_runtime();
    let mut config = polaris_store::default_config();
    config["proxyModeType"] = serde_json::json!("tun");
    config["servers"] = serde_json::json!([{
        "id": "node-a", "name": "node-a", "protocol": "vless",
        "address": "node-a.invalid", "port": 443, "uuid": "00000000-0000-4000-8000-000000000000",
    }]);
    config["selectedServerId"] = serde_json::json!("node-a");
    let typed: UserConfig = serde_json::from_value(config.clone()).unwrap();
    assert!(crate::runtime::route_binding::needs_runtime_binding_plan(
        &typed
    ));
    *rt.current_config.write().unwrap() = Some(config);
    rt.status.write().unwrap().running = true;
    (rt, _dir)
}

/// 显式绑定的网卡恢复后必须重启，哪怕这次变化与任何节点都无关。
#[cfg(target_os = "linux")]
#[tokio::test]
async fn explicit_interface_recovery_still_restarts() {
    let (rt, _dir) = tun_session_runtime();
    let generation = rt.core_generation();
    rt.handle_network_change(Default::default(), generation)
        .await;
    assert!(rt.debounced.is_current_ticket(0));
    rt.runtime_binding_state
        .lock()
        .unwrap()
        .explicit_unavailable
        .missing
        .insert("en9".into());
    rt.handle_network_change(Default::default(), generation)
        .await;
    assert!(!rt.debounced.is_current_ticket(0));
}

/// 网络变化时先补探没解析出的根：仍解析不出不重启；解析出来且确实要走另一张网卡才重启。
#[cfg(target_os = "linux")]
#[tokio::test]
async fn network_change_reprobes_unresolved_roots_before_restarting() {
    let (rt, _dir) = tun_session_runtime();
    let generation = rt.core_generation();
    let unrelated = NetworkChangeImpact {
        route: true,
        route_prefixes: BTreeSet::from([RoutePrefix::parse("192.0.2.0/24").unwrap()]),
        ..Default::default()
    };
    let unresolved_at = |host: &str| RuntimeBindingPlan {
        covered_roots: BTreeSet::from(["node-a".into()]),
        unresolved_roots: BTreeMap::from([("node-a".into(), host.into())]),
        candidate_count: 1,
        ..Default::default()
    };

    let dead = unresolved_at("node-a.invalid");
    rt.runtime_binding_state.lock().unwrap().plan = dead.clone();
    rt.handle_network_change(unrelated.clone(), generation)
        .await;
    assert!(
        rt.debounced.is_current_ticket(0),
        "仍解析不出的节点不排重启"
    );
    assert_eq!(rt.runtime_binding_state.lock().unwrap().plan, dead);

    // 环回地址必定走 lo、默认探针必定不走 lo：等价于一个要走另一张网卡的节点。它起核时没解析出，
    // 本次事件的前缀也没覆盖它，绑定只能靠补探发现。
    rt.runtime_binding_state.lock().unwrap().plan = unresolved_at("127.0.0.1");
    rt.handle_network_change(unrelated, generation).await;
    assert!(
        !rt.debounced.is_current_ticket(0),
        "补探发现节点要走另一张网卡，必须重启补上绑定"
    );
    assert_eq!(
        rt.runtime_binding_state
            .lock()
            .unwrap()
            .plan
            .probe_ips
            .get("node-a"),
        Some(&"127.0.0.1".parse().unwrap())
    );
}

#[test]
fn existing_selector_roots_are_hot_switchable_but_runtime_additions_require_restart() {
    use polaris_config_engine::user_config::proxy_mode::ProxyModeType;
    use polaris_config_engine::user_config::server_config::Protocol;

    let server = |id: &str, address: &str| ServerConfig {
        id: id.into(),
        name: id.into(),
        protocol: Protocol::Vless,
        address: address.into(),
        port: 443,
        ..Default::default()
    };
    let plan = RuntimeBindingPlan {
        native_roots: BTreeSet::new(),
        covered_roots: BTreeSet::from(["node-a".to_string(), "node-b".to_string()]),
        candidate_count: 2,
        unresolved_roots: BTreeMap::from([
            ("node-a".into(), "1.1.1.1".into()),
            ("node-b".into(), "2.2.2.2".into()),
        ]),
        ..Default::default()
    };
    let mut config = UserConfig {
        proxy_mode_type: ProxyModeType::Tun,
        servers: vec![server("node-a", "1.1.1.1"), server("node-b", "2.2.2.2")],
        selected_server_id: Some("node-a".into()),
        ..Default::default()
    };
    assert!(runtime_binding_roots_covered(&config, &plan));

    config.selected_server_id = Some("node-b".into());
    assert!(
        runtime_binding_roots_covered(&config, &plan),
        "同一运行核已生成的 B 必须可从 A 真热切，不能因启动时闲置而重启"
    );

    config.servers.push(server("node-c", "3.3.3.3"));
    assert!(
        runtime_binding_roots_covered(&config, &plan),
        "订阅只新增闲置 C 时仍由当前 B 承流，不得提前重启"
    );
    config.selected_server_id = Some("node-c".into());
    assert!(
        !runtime_binding_roots_covered(&config, &plan),
        "运行期新增 C 未进入当前核的路由规划，必须重启后再承流"
    );

    use polaris_config_engine::user_config::proxy_mode::ProxyMode;
    use polaris_config_engine::user_config::rule::{
        Rule, RuleAction, RuleEffects, RuleRouteEffect, RuleType,
    };
    config.selected_server_id = Some("node-a".into());
    config.proxy_mode = ProxyMode::Smart;
    config.traffic_rules = Some(vec![Rule {
        id: "to-c".into(),
        type_field: RuleType::Domain,
        values: vec!["example.com".into()],
        action: RuleAction::Proxy,
        enabled: true,
        effects: Some(RuleEffects {
            route: Some(RuleRouteEffect {
                enabled: true,
                action: RuleAction::Proxy,
                target_server_id: Some("node-c".into()),
                target_auto_select: None,
                destination_resolution: None,
                resolution_only: false,
            }),
            dns: None,
        }),
        ..Default::default()
    }]);
    assert!(!runtime_binding_roots_covered(&config, &plan));
}

#[test]
fn explicit_interface_unavailability_distinguishes_missing_down_and_recovery() {
    let required = BTreeSet::from(["en0".to_owned(), "utun7".to_owned()]);
    let observed = BTreeMap::from([("en0".into(), (false, Vec::new()))]);
    let unavailable = required_interfaces_unavailable(&required, &observed);
    assert_eq!(unavailable.down, BTreeSet::from(["en0".to_owned()]));
    assert_eq!(unavailable.missing, BTreeSet::from(["utun7".to_owned()]));

    let recovered = BTreeMap::from([
        ("en0".into(), (true, Vec::new())),
        ("utun7".into(), (true, Vec::new())),
    ]);
    assert!(required_interfaces_unavailable(&required, &recovered).is_empty());
}

// ══════════════════════════════════════════════════════════════════════════════
// A1 系统代理启用侧（最大缺口：systemProxy 模式 start 成功却从不设 OS 代理 → 流量不经核）
//
// 注：**start_inner 内的调用点**（wait_ready 成功后）无法在本机验证——它须真核就绪、而本机硬禁
// 起核（同 residual 发射的约束，见其上方注释）。故此处覆盖 `maybe_enable_system_proxy` 的**全部
// 决策 + 装配逻辑**（模式门控 / enable 真被调 / req 参数），start_inner 的单行调用点靠代码审查背书
// （诚实披露，见报告）。enable 内部状态机（marker/防自指/fail-closed 回滚）另在
// `system-integration::proxy_ops` 单测覆盖。
// ══════════════════════════════════════════════════════════════════════════════

/// C-tun-conflict 模式守卫：桌面三平台上 TUN 出口夺取硬闸**仅**适用 TUN 模式。
/// systemProxy/manual 不接管 tun、出口恒在物理网卡 → baseline 差分永不成立，设闸必误判 → 不闸（caveat）。
/// 变异锁：改成恒 true → systemProxy/manual 起核会被本不该有的闸拦（且 baseline/verify 空跑）。
#[test]
fn tun_route_gate_only_applies_to_tun_mode_on_desktop() {
    for platform in [Platform::Mac, Platform::Win, Platform::Linux] {
        assert!(tun_route_gate_applies(ProxyModeType::Tun, platform));
        assert!(!tun_route_gate_applies(
            ProxyModeType::SystemProxy,
            platform
        ));
        assert!(!tun_route_gate_applies(ProxyModeType::Manual, platform));
    }
}

/// **Android / 未知平台：三个存盘档位得到同一个答案 —— 不挂闸。**
///
/// 判据本体是 baseline 差分，而这两个平台上
/// [`SystemRouteOps::exit_interface_for`](polaris_system_integration::route_ops::SystemRouteOps::exit_interface_for)
/// 恒 `Ok(None)`（Android 臂由 `system-integration` 的
/// `impl_android_returns_none_and_never_spawns_ip` 钉住）⇒ 前后两次探测都读不出出口 ⇒ 判定
/// 恒 `Indeterminate`（放行）。挂着闸唯一的效果是每次起核在主链上白付一整个 grace 窗口
/// （`TUN_ROUTE_GRACE_POLLS` × `TUN_ROUTE_POLL_INTERVAL` ≈ 3.5s）。
///
/// **这不是假设**：本条修复前，存盘值恰为 `tun` 的 Android 客户端已经在付这笔钱；而把接管方式
/// 改读生效值之后（Android 恒 TUN），全部 Android 客户端都会付。
///
/// 变异锁：删掉 `tun_route_gate_applies` 里的 `Platform::Android => false` 臂（改成走 true 那一支）
/// → 本测三档全红。
#[test]
fn tun_route_gate_never_applies_where_exit_probing_is_blind() {
    // 2026-09-06 K13 补 `Platform::Ios`：生产侧已有独立臂（`route_replan.rs` 的
    // `Platform::Ios => false`），本圈是手写子集、加变体不会自曝。
    for platform in [Platform::Android, Platform::Other, Platform::Ios] {
        for mode in [
            ProxyModeType::SystemProxy,
            ProxyModeType::Tun,
            ProxyModeType::Manual,
        ] {
            assert!(
                !tun_route_gate_applies(mode, platform),
                "{platform:?} + 存盘 {mode:?}：该平台读不出逐目的出口，闸没有取材面，\
                 挂上去只会在每次起核上白付一个 grace 窗口"
            );
        }
    }
    // 反向对照：同一个 `Tun` 档在桌面上必须仍然挂闸，否则上面那条「全不挂」可能只是谓词整个坏了。
    assert!(tun_route_gate_applies(ProxyModeType::Tun, Platform::Mac));
}

/// 接线门：起核前后那两条腿真的经 [`tun_route_gate_applies`] 分流，而不是各写一份 `is_tun()`。
///
/// 上一条只证明**谓词**答对了；谓词答对而生产不调它，Android 上照样白等 3.5s ——
/// 「机制有门、接线没门」在这一处的形态。故两条成对交。
#[test]
fn tun_route_capture_and_verify_both_go_through_the_gate() {
    let source = module_code("runtime/proxy");
    for signature in [
        "    pub(super) async fn capture_tun_route_baseline(",
        "    pub(super) async fn verify_tun_route_captured(",
    ] {
        let body = method_body(&source, signature);
        assert!(
            body.contains("tun_route_gate_applies(mode, self.helper.platform())"),
            "`{signature}` 必须经 `tun_route_gate_applies(mode, self.helper.platform())` 分流。\
             实得方法体：\n{body}"
        );
    }
}

/// auto_redirect 的 TUN 只在带入站标记的查询里可见；不带标记查，出口恒等于 baseline，
/// 起核必被硬闸拒绝（Linux 保存 MAC 过滤的完整 TUN 实测）。
#[test]
fn tun_route_probe_carries_the_auto_redirect_input_mark() {
    use polaris_config_engine::singbox::inbound::Inbound;
    let inbound = |value| serde_json::from_value::<Inbound>(value).unwrap();
    let mixed = inbound(serde_json::json!({"type":"mixed","tag":"mixed-in"}));
    let tun = |auto_redirect: Option<bool>| {
        inbound(serde_json::json!({"type":"tun","tag":"tun-in","auto_redirect":auto_redirect}))
    };
    assert_eq!(
        tun_route_probe_mark(&[mixed.clone(), tun(Some(true))]),
        Some(0x2023)
    );
    assert_eq!(tun_route_probe_mark(&[mixed.clone(), tun(None)]), None);
    assert_eq!(tun_route_probe_mark(&[mixed, tun(Some(false))]), None);
}

/// 🔴 **K6b 起停循环门（下半）**：起核收尾那次「推断绑定事实变了吗」的判据，
/// **不许在某个平台上恒真** —— 恒真 = 每次起核都排一次去抖重启 = 起停循环。
///
/// # 缺陷原文（真机实测，2026-09-04 模拟器 Pixel 6 / x86_64 / Android 16）
///
/// 300 秒窗口内 `sing-box 已 spawn` **69 次**（均 4.35s 一轮），每一轮起核成功后紧跟一句
/// `起核就绪前推断绑定接口事实发生变化 → 调度一次受控重启重新规划`（105 次 spawn 对 104 次告警），
/// 500ms 后去抖 timer 落到 depth=0 → `Proceed` → `restart` → 下一轮。
///
/// 恒真的成因是**两条平台腿在 `Platform::Other` 上同时缺席**（Android 落在 `Other`：
/// `Platform::current()` 只认 macos/windows/linux）：
///  1. `SystemRouteOps::exit_interface_for` 恒 `Ok(None)` ⇒ 规划恒「0 绑定 + 全部候选未决」，
///     而未决非空会让本判据退回**整份**网卡指纹比对；
///  2. `managed_tun_interface_for_network_watcher(_, Other)` 恒 `None`、post-flight 捕获也
///     `不可断言` ⇒ `ignored_interface` 恒 `None`，**我们自己刚建出来的 TUN 剔不掉**。
///
/// 于是那份「整份指纹比对」比的正是「起核前没有 tun0 / 就绪后有 tun0」——一个由本次起核自己造成的
/// 差异，被读成「外部网络事实变了，需要撤 TUN 重新规划」。
///
/// # 这条门为什么在没有真机的 CI 上也说得出话
///
/// 被测的三样全是纯函数：平台能力谓词、指纹比对、以及喂给它的 plan 形态。真机指纹是**抄下来的常量**
/// （`adb shell ip -o addr`，见文档 §取证），不需要设备在场。它守不住的是「Android 上真的没别的腿再
/// 排重启」——那条只有真机能答，收据在文档里。
///
/// 上半（「无路由腿的平台上候选恒空」及其正对照）在
/// `runtime/route_binding/tests/mod.rs::runtime_binding_planning_is_off_where_the_platform_has_no_route_leg`。
#[test]
fn runtime_binding_replan_is_inert_without_a_route_leg() {
    use crate::runtime::route_binding::runtime_binding_planning_supported;

    // 模拟器实测的两份指纹：起核前 / 就绪后**只差一张我们自己建的 tun0**，
    // 且 tun0 的 link-local 每一代都换（故按名字剔除是唯一可行的剔法）。
    let before: InterfaceFingerprint = BTreeMap::from([
        (
            "dummy0".into(),
            (true, vec!["fe80::40df:abff:fe16:515".into()]),
        ),
        (
            "eth0".into(),
            (
                true,
                vec!["10.0.2.15".into(), "fe80::5054:ff:fe12:3456".into()],
            ),
        ),
        ("lo".into(), (true, vec!["127.0.0.1".into(), "::1".into()])),
        (
            "wlan0".into(),
            (
                true,
                vec!["10.0.2.16".into(), "fe80::f1be:d325:e4e1:8915".into()],
            ),
        ),
    ]);
    let mut after = before.clone();
    after.insert(
        "tun0".into(),
        (
            true,
            vec!["172.19.0.1".into(), "fe80::469b:9602:fc09:232e".into()],
        ),
    );

    // 起核收尾那次调用的形参形态（`startup.rs` 里写死 `interface: true`）。
    let starting_impact = NetworkChangeImpact {
        interface: true,
        ..Default::default()
    };

    // 🔴 正对照：判据**确实**会对这份差异喊「变了」。缺陷当天 Android 产出的 plan 形态就是这个
    // （候选 1 / 绑定 0 / 未决 1，日志原文「TUN 逐目的网卡规划：候选 1，特殊路由绑定 0，
    // 原生自动探测 0，降级 1」）。这条若转绿，下面那条 `false` 就只是「判据坏了」，不是「修好了」。
    let plan_before_fix = RuntimeBindingPlan {
        bindings: BTreeMap::new(),
        native_roots: BTreeSet::new(),
        covered_roots: BTreeSet::from(["k4-probe-node".to_string()]),
        probe_ips: BTreeMap::from([("k4-probe-node".into(), "203.0.113.7".parse().unwrap())]),
        unresolved_roots: BTreeMap::from([("k4-probe-node".into(), "203.0.113.7".into())]),
        candidate_count: 1,
    };
    assert!(
        inferred_binding_replan_needed(
            &starting_impact,
            &plan_before_fix,
            Some(&before),
            Some(&after),
            None,
        ),
        "剔除名单为空时，我方 tun0 的出现本身就会被判成『绑定事实变了』——这正是恒真的那一步"
    );

    // 修复后：`Other` 上不再产候选 ⇒ `plan_runtime_bindings` 走 `candidate_count == 0` 早退，
    // Android 能拿到的**只可能**是这份 default plan；同一份指纹差异下判据为假。
    assert!(!runtime_binding_planning_supported(Platform::Other));
    assert!(
        !inferred_binding_replan_needed(
            &starting_impact,
            &RuntimeBindingPlan::default(),
            Some(&before),
            Some(&after),
            None,
        ),
        "无候选 ⇒ 无未决根、无绑定 ⇒ 起核自己建出来的 tun0 不得再被读成外部网络变化"
    );

    // 桌面零回归的可执行断言：同一份 default plan 在**有**路由腿的平台上也从不因 tun0 排重启，
    // 而真正需要重启的形态（绑定的网卡不见了）照旧转真 —— 判据没有被整体削弱。
    for platform in [Platform::Mac, Platform::Win, Platform::Linux] {
        assert!(runtime_binding_planning_supported(platform));
    }
    let plan_bound_to_missing_iface = RuntimeBindingPlan {
        bindings: BTreeMap::from([("node-a".to_string(), "en9".to_string())]),
        native_roots: BTreeSet::new(),
        covered_roots: BTreeSet::from(["node-a".to_string()]),
        probe_ips: BTreeMap::new(),
        unresolved_roots: BTreeMap::new(),
        candidate_count: 1,
    };
    assert!(
        inferred_binding_replan_needed(
            &starting_impact,
            &plan_bound_to_missing_iface,
            Some(&before),
            Some(&after),
            None,
        ),
        "被绑定的网卡不在指纹里 ⇒ 仍必须重规划（本批只关掉『没有路由腿的平台』，不放宽这条）"
    );
}

/// Explicit close-all closes routed connections without tearing down node transports.
#[test]
fn connections_close_all_uses_only_live_connection_closes() {
    let code = crate::test_support::module_code("commands/proxy");
    assert!(code.contains("close_live_connections("));
    assert!(!code.contains("close_all_connections("));
}

#[test]
fn android_successful_empty_interface_snapshot_is_not_a_bridge_failure() {
    let required = BTreeSet::from(["wlan0".to_owned()]);
    let empty = observed_interface_fingerprint(Ok(Vec::new()), Platform::Android)
        .expect("successful native empty snapshot is authoritative");
    assert_eq!(
        required_interfaces_unavailable(&required, &empty).missing,
        required
    );
    assert!(
        observed_interface_fingerprint(Err("bridge_failure".into()), Platform::Android).is_none()
    );
    assert!(observed_interface_fingerprint(Ok(Vec::new()), Platform::Linux).is_none());
}

#[test]
fn android_interface_snapshot_keeps_real_names_and_availability() {
    let rows = vec![
        crate::commands::system::NetworkInterfaceInfo {
            name: "wlan0".into(),
            display_name: "wlan0".into(),
            is_up: true,
            addresses: vec!["192.0.2.2".into(), "192.0.2.2".into()],
        },
        crate::commands::system::NetworkInterfaceInfo {
            name: "rmnet0".into(),
            display_name: "rmnet0".into(),
            is_up: false,
            addresses: vec![],
        },
    ];
    let observed = observed_interface_fingerprint(Ok(rows), Platform::Android).unwrap();
    assert_eq!(observed["wlan0"], (true, vec!["192.0.2.2".to_owned()]));
    let unavailable = required_interfaces_unavailable(
        &BTreeSet::from([
            "wlan0".to_owned(),
            "rmnet0".to_owned(),
            "missing0".to_owned(),
        ]),
        &observed,
    );
    assert_eq!(unavailable.down, BTreeSet::from(["rmnet0".to_owned()]));
    assert_eq!(unavailable.missing, BTreeSet::from(["missing0".to_owned()]));
}

#[test]
fn windows_tun_rename_is_reported_only_for_a_changed_windows_tun_name() {
    let mut config = UserConfig {
        proxy_mode_type: polaris_config_engine::user_config::proxy_mode::ProxyModeType::Tun,
        tun_config: Some(Default::default()),
        ..Default::default()
    };
    assert_eq!(
        windows_tun_rename(Platform::Win, Some("polaris-tun0"), &config),
        None
    );
    config.tun_config.as_mut().unwrap().interface_name = Some("my-tun".into());
    assert_eq!(
        windows_tun_rename(Platform::Win, Some("polaris-tun0"), &config),
        Some(("polaris-tun0".into(), "my-tun".into()))
    );
    assert_eq!(windows_tun_rename(Platform::Win, None, &config), None);
    for platform in [Platform::Linux, Platform::Mac, Platform::Other] {
        assert_eq!(
            windows_tun_rename(platform, Some("polaris-tun0"), &config),
            None
        );
    }
    config.proxy_mode_type =
        polaris_config_engine::user_config::proxy_mode::ProxyModeType::SystemProxy;
    assert_eq!(
        windows_tun_rename(Platform::Win, Some("polaris-tun0"), &config),
        None
    );
}

#[test]
fn managed_tun_aliases_ignore_both_names_only_during_a_rename() {
    let alias_of = |names: &'static [(u32, &'static str)]| {
        move |index: u32| {
            names
                .iter()
                .find(|(known, _)| *known == index)
                .map(|(_, name)| (*name).to_owned())
        }
    };
    let names: &'static [(u32, &'static str)] =
        &[(28, "polaris-tun0"), (31, "my-tun"), (8, "Ethernet")];
    let aliases = ManagedTunAliases::new(Some("polaris-tun0".into()));
    aliases.remember_index(28);
    assert!(aliases.ignores(28, |_| None));
    assert!(!aliases.ignores(8, alias_of(names)));
    assert!(
        !aliases.ignores(31, alias_of(names)),
        "an unregistered new name still reaches the watcher"
    );

    aliases.begin_rename("polaris-tun0", "my-tun");
    assert!(aliases.ignores(31, alias_of(names)));
    assert!(!aliases.ignores(8, alias_of(names)));
    aliases.finish_rename("polaris-tun0");
    assert!(
        aliases.ignores(28, |_| None),
        "a late removal event of the old adapter stays filtered by index"
    );
    assert!(aliases.ignores(31, |_| None));

    let failed = ManagedTunAliases::new(Some("polaris-tun0".into()));
    failed.remember_index(28);
    failed.begin_rename("polaris-tun0", "my-tun");
    assert!(failed.ignores(31, alias_of(names)));
    failed.finish_rename("my-tun");
    assert!(failed.ignores(28, |_| None));
    assert!(
        failed.ignores(31, |_| None),
        "the compensating removal of the new adapter stays filtered"
    );
    assert!(
        !failed.ignores(32, |_| Some("my-tun".to_owned())),
        "a later adapter with the abandoned name is not ours"
    );
    assert!(!ManagedTunAliases::default().ignores(28, |_| panic!("no alias lookup")));
}
