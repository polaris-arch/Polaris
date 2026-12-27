use super::*;
use crate::test_support::{crate_bytes, crate_code};

#[test]
fn native_speed_test_notice_reports_measured_results() {
    use serde_json::json;

    let notice = |data| native_speed_test_notice(i18n::Lang::EnUS, &data);
    assert_eq!(
        notice(json!({"outcome": "completed", "results": {"a": -1, "b": -1}})).as_deref(),
        Some("Speed test complete: 0 succeeded, 2 failed"),
    );
    assert_eq!(
        notice(json!({
            "outcome": "completed",
            "results": {"a": -1, "b": 0, "c": null},
            "notInPool": ["d"],
        }))
        .as_deref(),
        Some("Speed test complete: 1 succeeded, 1 failed"),
    );
    assert_eq!(
        notice(json!({"outcome": "completed", "results": {"a": 1}})).as_deref(),
        Some("Speed test complete. Open Polaris to view results."),
    );
    assert_eq!(
        notice(json!({"outcome": "completed", "results": {}, "notInPool": ["a"]})).as_deref(),
        Some("No nodes were measured"),
    );
    assert_eq!(
        notice(json!({"outcome": "interrupted", "results": {"a": -1}})).as_deref(),
        Some("Speed test interrupted. Open Polaris to view available results"),
    );
    assert_eq!(notice(json!({"results": {}})), None);
}

#[test]
fn native_routing_menu_effect_preserves_each_real_save_receipt() {
    use crate::{commands::config::SaveOutcome, response::ApiResponse};
    use NativeRoutingMenuEffect::{
        HotApplied, ReportRejected, ReportResponseFailure, RevealForReview, Silent,
    };

    let cases = [
        (SaveOutcome::NeedsManual { reasons: vec![] }, None),
        (SaveOutcome::BlockedByPending, None),
        (
            SaveOutcome::Conflict {
                disk_version: "after".into(),
            },
            Some("conflict"),
        ),
        (
            SaveOutcome::Retryable { reasons: vec![] },
            Some("retryable"),
        ),
        (SaveOutcome::Rejected { reasons: vec![] }, Some("rejected")),
    ];
    for (outcome, wanted_status) in cases {
        let mut receipt = ApiResponse::ok(outcome);
        match native_routing_menu_effect(&receipt) {
            RevealForReview => assert_eq!(wanted_status, None),
            ReportRejected(status) => assert_eq!(wanted_status, Some(status)),
            _ => panic!("unexpected outcome"),
        }
        // A rejection always owns feedback, even if a stale review payload exists.
        receipt.success = false;
        receipt.error = Some("original diagnostic".into());
        let ReportResponseFailure(original) = native_routing_menu_effect(&receipt) else {
            panic!("failed response must bypass save outcome handling");
        };
        assert!(std::ptr::eq(original, &receipt));
    }

    for (status, durable, pending, expected) in [
        ("hotApplied", true, false, HotApplied),
        ("hotApplied", false, false, Silent),
        ("hotDurabilityPending", true, false, Silent),
        ("restartRequired", false, true, RevealForReview),
        ("hotApplied", true, true, RevealForReview),
    ] {
        let receipt = ApiResponse::ok(SaveOutcome::Saved {
            version: "saved".into(),
            config: serde_json::Value::Null,
            runtime_apply: Some(serde_json::json!({
                "status": status,
                "configurationDurable": durable,
                "pendingApply": pending,
            })),
            saved_offline: false,
        });
        assert!(matches!(
            (expected, native_routing_menu_effect(&receipt)),
            (HotApplied, HotApplied) | (Silent, Silent) | (RevealForReview, RevealForReview)
        ));
    }

    let mut receipt = ApiResponse::ok(SaveOutcome::Saved {
        version: "saved".into(),
        config: serde_json::Value::Null,
        runtime_apply: None,
        saved_offline: false,
    });
    assert!(matches!(native_routing_menu_effect(&receipt), Silent));
    receipt.data = None;
    assert!(matches!(native_routing_menu_effect(&receipt), Silent));
}

#[test]
fn native_routing_receipt_is_consumed_without_a_second_save_or_apply() {
    use crate::commands::guard_scan::impl_method_body;
    let source = crate::test_support::crate_code("slint_extras/tray.rs");
    let routing = impl_method_body(&source, "    fn routing(");
    assert_eq!(routing.matches("config_update_runtime_mode(").count(), 1);
    assert!(
        routing.find("config_update_runtime_mode(").unwrap()
            < routing.find("native_routing_menu_effect(").unwrap()
    );
    assert!(routing.contains("(host.review)()"));
    assert!(routing.contains("notify_system_menu("));
    assert!(routing.contains("open.show_notice("));
    assert!(!routing.contains("config_save("));
    assert!(!routing.contains("dispatch_pending_apply("));
}

#[test]
fn native_takeover_review_uses_only_the_existing_blocker_or_pending_receipt() {
    use crate::commands::config::CONFIG_TAKEOVER_BLOCKED_BY_PENDING;
    use crate::response::ApiResponse;

    assert!(native_takeover_requires_review(
        &ApiResponse::err_with_code("pending", CONFIG_TAKEOVER_BLOCKED_BY_PENDING,)
    ));
    assert!(!native_takeover_requires_review(&ApiResponse::err("retry")));
    assert!(!native_takeover_requires_review(
        &ApiResponse::err_with_code("unknown code", "CONFIG_TAKEOVER_UNRELATED",)
    ));
    assert!(native_takeover_requires_review(&ApiResponse::ok(
        serde_json::json!({"pendingApply": true}),
    )));
    for data in [
        serde_json::json!({"pendingApply": false}),
        serde_json::json!({"pendingApply": "true"}),
        serde_json::json!({"pendingApply": 1}),
        serde_json::json!({"pendingApply": null}),
        serde_json::json!({"autoRebuilt": true}),
        serde_json::Value::Null,
    ] {
        assert!(!native_takeover_requires_review(&ApiResponse::ok(data)));
    }
}

#[test]
fn native_takeover_feedback_cannot_run_for_an_old_intent() {
    use crate::commands::guard_scan::{impl_method_body, top_level_fn_body};
    let source = crate_code("slint_extras/tray.rs");
    let takeover = impl_method_body(&source, "    fn takeover(");
    let serial = takeover.find("TAKEOVER_EDIT_SERIAL.lock().await").unwrap();
    let apply = takeover
        .find("apply_native_runtime_takeover_edit(")
        .unwrap();
    let feedback = takeover.find("let needs_review =").unwrap();
    let guards: Vec<_> = takeover
        .match_indices("if !current()")
        .map(|(at, _)| at)
        .collect();
    assert_eq!(guards.len(), 2);
    assert!(serial < guards[0] && guards[0] < apply && apply < guards[1] && guards[1] < feedback);
    assert_eq!(
        takeover
            .matches("apply_native_runtime_takeover_edit(")
            .count(),
        1
    );
    assert!(takeover[feedback..].contains("(host.review)()"));
    assert!(takeover[feedback..].contains("notify_system_menu("));
    let config = crate_code("commands/config.rs");
    let edit = top_level_fn_body(
        &config,
        "pub(crate) async fn apply_native_runtime_takeover_edit(",
    );
    let staged = edit.find("if state.config().has_staged_pending()").unwrap();
    let plan = edit
        .find("proxy.apply_hot_config_edit_without_restart(&edit)")
        .unwrap();
    let save_pending = edit
        .find("proxy.commit_manual_resource_edit(&edit, owner)")
        .unwrap();
    assert!(staged < plan && plan < save_pending);
    assert!(!edit.contains("proxy.apply_hot_config_edit("));
}

#[test]
fn native_update_notice_uses_delivery_language_and_actual_receipt() {
    use crate::commands::guard_scan::impl_method_body;
    let source = crate::test_support::crate_code("slint_extras/tray.rs");
    let update = impl_method_body(&source, "    fn check_update(");
    assert!(update.contains("Ok(TrayUpdateCheckReceipt::PopupPresented) => return"));
    assert!(
        update.contains("Ok(TrayUpdateCheckReceipt::NoUpdate) => key::TRAY_NO_UPDATE_AVAILABLE")
    );
    assert!(update.contains("Err(error) => error.message_key()"));
    assert!(update.contains("let lang = i18n::runtime_lang(Some(&runtime))"));
    assert!(update.contains("i18n::t(lang, message)"));
}

#[test]
fn tray_reconcile_reads_config_by_projection_not_full_clone() {
    use crate::commands::guard_scan::top_level_fn_body;
    let tray = crate_code("app_tray.rs");
    let i18n = crate_code("i18n.rs");
    let read = top_level_fn_body(&tray, "pub(crate) fn read_native_tray_menu_model(");
    let read_lang = top_level_fn_body(&i18n, "pub(crate) fn config_lang(");
    for source in [&read, &read_lang] {
        assert!(!source.contains(".current()"));
    }
    assert!(read.contains(".with_current("));
    assert!(read_lang.contains(".with_shell_preferences("));
    assert_eq!(read.matches(".proxy().status()").count(), 1);
    assert_eq!(read.matches("stoppable_speed_test()").count(), 1);
    let observe = top_level_fn_body(&tray, "fn observe_native_tray_menu_model(");
    let positions = [
        "let status = read_status();",
        "let projection = read_config(&status);",
        "speed_testing: read_speed_test(),",
        "lang: read_language(),",
    ]
    .map(|marker| observe.find(marker).expect(marker));
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
fn native_tray_model_projects_the_same_fields_in_the_same_owner_read_order() {
    let order = std::cell::Cell::new(0);
    let lang = i18n::Lang::EnUS;
    let groups = vec![TrayMenuGroup {
        total: 1,
        label: TrayMenuGroupLabel::Manual,
        nodes: vec![TrayMenuNode {
            id: "fixture".to_string(),
            name: "Fixture node".to_string(),
        }],
    }];
    let (model, _) = observe_native_tray_menu_model(
        || {
            assert_eq!(order.replace(1), 0);
            ProxyStatus {
                running: true,
                ..Default::default()
            }
        },
        |status| {
            assert_eq!(order.replace(2), 1);
            assert!(status.running);
            TrayMenuConfigProjection {
                mode: Some("global".to_string()),
                mode_type: Some("system".to_string()),
                selected_server_id: Some("fixture".to_string()),
                auto: Default::default(),
                node_groups: groups.clone(),
            }
        },
        || {
            assert_eq!(order.replace(3), 2);
            true
        },
        || {
            assert_eq!(order.replace(4), 3);
            lang
        },
    );
    assert_eq!(
        model,
        TrayMenuModel {
            running: true,
            starting: false,
            speed_testing: true,
            mode: "global".to_string(),
            mode_type: "system".to_string(),
            selected_server_id: Some("fixture".to_string()),
            auto: Default::default(),
            node_groups: groups,
            lang,
        }
    );
    assert_eq!(order.get(), 4);
}

#[test]
fn native_tray_model_missing_config_preserves_the_defaults_and_other_inputs() {
    let (model, _) = observe_native_tray_menu_model(
        || ProxyStatus {
            starting: true,
            ..Default::default()
        },
        |_| TrayMenuConfigProjection::default(),
        || false,
        || i18n::Lang::ZhCN,
    );
    assert!(!model.running && model.starting && !model.speed_testing);
    assert_eq!(model.mode, "smart");
    assert_eq!(model.mode_type, "tun");
    assert_eq!(model.selected_server_id, None);
    assert!(model.node_groups.is_empty());
    assert_eq!(model.lang, i18n::Lang::ZhCN);
}

#[test]
fn tray_state_icons_are_all_distinct() {
    // 取材锚在 crate 根（`app/`），不随本测试文件的深度变。
    // `include_bytes!` 与 `include_str!` 的锚点语义相同，失效方式也相同：那串 `..` 的个数
    // 就是锚点，测试一搬家整体平移，撞上另一个真实文件则编译通过、断言跑在别的字节上。
    let icons: [(&str, Vec<u8>); 4] = [
        ("on", crate_bytes("icons/tray-on-black.png")),
        ("connecting", crate_bytes("icons/tray-connecting-black.png")),
        ("off", crate_bytes("icons/tray-off-black.png")),
        ("error", crate_bytes("icons/tray-error-black.png")),
    ];
    for i in 0..icons.len() {
        for j in (i + 1)..icons.len() {
            assert_ne!(
                icons[i].1, icons[j].1,
                "托盘 `{}` 与 `{}` 用的是同一张图 —— 这两个态在菜单栏里无法区分",
                icons[i].0, icons[j].0
            );
        }
        // 白变体只换 RGB、不动 alpha ⇒ 与黑变体等大、必然不同字节。缺一半会让 Win/Linux 某个明暗下无图。
        let white: Vec<u8> = match icons[i].0 {
            "on" => crate_bytes("icons/tray-on-white.png"),
            "connecting" => crate_bytes("icons/tray-connecting-white.png"),
            "off" => crate_bytes("icons/tray-off-white.png"),
            _ => crate_bytes("icons/tray-error-white.png"),
        };
        assert_ne!(
            white, icons[i].1,
            "托盘 `{}` 的黑白变体是同一张图",
            icons[i].0
        );
    }
}

#[test]
fn tray_state_error_is_distinguishable_from_idle() {
    use crate::tray::{resolve_tray_state, TrayState};
    // 这条正是 A2 要修的缺口：`set_error()` 写 running=false + error_code，只发 ERROR 事件。
    // 修之前托盘回读到的就是 running=false ⇒ 与用户主动断开**完全同形**。
    assert_eq!(
        resolve_tray_state(false, false, true),
        TrayState::Error,
        "核崩溃/起核失败必须与主动断开可辨"
    );
    assert_eq!(resolve_tray_state(false, false, false), TrayState::Idle);
}

#[test]
fn tray_state_running_wins_over_stale_error() {
    use crate::tray::{resolve_tray_state, TrayState};
    // `set_nonfatal_error`（如 A1 的 SYSTEM_PROXY_FAILED）在**活核**上留 error_code。
    // 那不是「没连上」，托盘不该翻红叉。
    assert_eq!(resolve_tray_state(true, false, true), TrayState::Connected);
    assert_eq!(resolve_tray_state(true, true, true), TrayState::Connected);
}

#[test]
fn tray_state_starting_wins_over_stale_error() {
    use crate::tray::{resolve_tray_state, TrayState};
    // 新一轮起核已在飞 ⇒ 上一轮的失败不该盖住「正在重试」这个更新的事实。
    assert_eq!(resolve_tray_state(false, true, true), TrayState::Connecting);
    assert_eq!(
        resolve_tray_state(false, true, false),
        TrayState::Connecting
    );
}

#[test]
fn tray_state_four_states_map_to_four_distinct_visuals() {
    use crate::i18n::Lang;
    use crate::tray::TrayState;
    // 变异锁：把某两个态映射到同一张图/同一句 tooltip（例如「connecting 先复用 idle 图标」这种
    // 常见的偷懒实现）必须转红 —— 否则 A2 的「起核中有反馈、错误态可辨」就成了空话。
    let states = [
        TrayState::Idle,
        TrayState::Connecting,
        TrayState::Connected,
        TrayState::Error,
    ];
    let mut tips: Vec<String> = states
        .iter()
        .map(|s| crate::tray::tooltip_text(Lang::ZhCN, *s))
        .collect();
    tips.sort_unstable();
    let n = tips.len();
    tips.dedup();
    assert_eq!(tips.len(), n, "四态 tooltip 必须两两不同");
}

#[test]
fn menu_ids_parse_to_actions() {
    assert_eq!(parse_menu_action("tray_show"), Some(MenuAction::Show));
    assert_eq!(parse_menu_action("tray_quit"), Some(MenuAction::Quit));
    assert_eq!(
        parse_menu_action("tray_toggle"),
        Some(MenuAction::ToggleProxy)
    );
    assert_eq!(parse_menu_action("tray_open_nodes"), None);
    assert_eq!(
        parse_menu_action("tray_manage_nodes"),
        Some(MenuAction::ManageNodes)
    );
    assert_eq!(
        parse_menu_action("tray_settings"),
        Some(MenuAction::OpenSettings)
    );
    assert_eq!(
        parse_menu_action("tray_check_update"),
        Some(MenuAction::CheckUpdate)
    );
    assert_eq!(
        parse_menu_action("tray_speed_test"),
        Some(MenuAction::SpeedTest)
    );
    assert_eq!(parse_menu_action("tray_lock"), Some(MenuAction::Lock));
    assert_eq!(
        parse_menu_action("tray_lightweight"),
        Some(MenuAction::EnterLightweight)
    );
    assert_eq!(
        parse_menu_action("tray_select:node:with:colon"),
        Some(MenuAction::SelectExit("node:with:colon".into())),
        "节点 id 载荷必须完整往返，不能按冒号二次切割"
    );
}

#[test]
fn submenu_ids_roundtrip_for_every_declared_value() {
    // **每一个**声明出来的档都必须能解析回去：菜单是按 TAKEOVER_KINDS/ROUTING_MODES 生成 id 的，
    // 少了任何一档的解析 = 那一项点了没反应（且没有任何报错，纯静默）。
    for k in crate::tray::TAKEOVER_KINDS {
        assert_eq!(
            parse_menu_action(&format!("{MENU_ID_TAKEOVER}{k}")),
            Some(MenuAction::Takeover(k)),
            "接管方式 {k} 的菜单项点了会没反应"
        );
    }
    for m in crate::tray::ROUTING_MODES {
        assert_eq!(
            parse_menu_action(&format!("{MENU_ID_ROUTING}{m}")),
            Some(MenuAction::Routing(m)),
            "分流策略 {m} 的菜单项点了会没反应"
        );
    }
}

#[test]
fn unknown_menu_ids_are_rejected_not_guessed() {
    // 载荷必须回查白名单，不能把 id 尾巴透传去写配置（写进 config.proxyMode 的值域由本文件钉死）。
    assert_eq!(parse_menu_action("tray_routing:evil"), None);
    assert_eq!(parse_menu_action("tray_takeover:"), None);
    assert_eq!(parse_menu_action("tray_takeover:TUN"), None, "大小写不放行");
    assert_eq!(parse_menu_action("tray_select:"), None);
    assert_eq!(parse_menu_action("tray_select:   "), None);
    assert_eq!(
        parse_menu_action("app_quit"),
        None,
        "应用菜单的 id 不该被托盘 handler 认领"
    );
    assert_eq!(parse_menu_action(""), None);
}

#[test]
fn native_proxy_toggle_cancels_startup_instead_of_starting_again() {
    assert_eq!(tray_proxy_action(false, false), TrayProxyAction::Start);
    assert_eq!(tray_proxy_action(true, false), TrayProxyAction::Stop);
    assert_eq!(
        tray_proxy_action(false, true),
        TrayProxyAction::Cancel,
        "起核期 running=false 也必须走 stop 取消，不能叠第二次 start"
    );
    assert_eq!(
        tray_proxy_action(true, true),
        TrayProxyAction::Cancel,
        "starting 与 running 同时为真时，仍与自绘按钮一致由 starting 优先"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn native_tray_presenter_preserves_actions_and_authoritative_checks() {
    use super::linux::{entries, Action, Entry};
    use polaris_config_engine::user_config::dns_constants::BLOCK_SERVER_ID;

    let mut model = TrayMenuModel {
        running: true,
        starting: false,
        speed_testing: false,
        mode: "smart".into(),
        mode_type: "systemProxy".into(),
        selected_server_id: Some("test-node".into()),
        auto: Default::default(),
        node_groups: vec![TrayMenuGroup {
            total: 1,
            label: TrayMenuGroupLabel::Subscription {
                id: "test-subscription".into(),
                name: "A&B".into(),
            },
            nodes: vec![TrayMenuNode {
                id: "test-node".into(),
                name: "测试 & Test".into(),
            }],
        }],
        lang: i18n::Lang::EnUS,
    };
    fn checked_actions(items: &[Entry]) -> Vec<&MenuAction> {
        let mut found = Vec::new();
        for entry in items {
            match entry {
                Entry::Group(_, children) => found.extend(checked_actions(children)),
                Entry::Item {
                    action: Action::Menu(action),
                    checked: Some(true),
                    ..
                } => {
                    found.push(action);
                }
                _ => {}
            }
        }
        found
    }

    let menu = entries(&model);
    assert!(
        matches!(&menu[0], Entry::Item { label, action: Action::QuickControls, .. } if label == "Quick Controls")
    );
    let actions = menu.iter().filter_map(|entry| match entry {
        Entry::Item {
            action: Action::Menu(action),
            ..
        } => Some(action),
        _ => None,
    });
    assert_eq!(
        actions.collect::<Vec<_>>(),
        [
            &MenuAction::ToggleProxy,
            &MenuAction::SpeedTest,
            &MenuAction::Show,
            &MenuAction::OpenSettings,
            &MenuAction::CheckUpdate,
            &MenuAction::Lock,
            &MenuAction::EnterLightweight,
            &MenuAction::Quit,
        ]
    );
    let Entry::Group(_, nodes) = &menu[4] else {
        panic!("missing exit group")
    };
    assert!(nodes.iter().any(|entry| matches!(entry,
        Entry::Group(label, children) if label == "A&B"
        && matches!(&children[..], [Entry::Item { label, .. }] if label == "测试 & Test")
    )));
    assert_eq!(
        checked_actions(&menu),
        [
            &MenuAction::SelectExit("test-node".into()),
            &MenuAction::Routing("smart"),
            &MenuAction::Takeover("systemProxy"),
        ]
    );

    model.node_groups[0].total += 1;
    let expanded = entries(&model);
    let Entry::Group(_, nodes) = &expanded[4] else {
        panic!("missing exit group")
    };
    assert!(nodes.iter().any(|entry| matches!(entry,
        Entry::Group(_, children) if matches!(&children[..], [
            Entry::Item { action: Action::Menu(MenuAction::ManageNodes), enabled: true, .. },
            Entry::Separator,
            Entry::Item { checked: Some(true), .. }
        ])
    )));

    model.running = false;
    model.selected_server_id = None;
    model.node_groups.clear();
    model.mode = "direct".into();
    model.mode_type = "manual".into();
    model.lang = i18n::Lang::Fa;
    let menu = entries(&model);
    assert!(
        matches!(&menu[0], Entry::Item { label, action: Action::QuickControls, .. } if label == "کنترل‌های سریع")
    );
    for action in [MenuAction::ToggleProxy, MenuAction::SpeedTest] {
        assert!(menu.iter().any(|entry| matches!(entry, Entry::Item { action: Action::Menu(found), enabled: false, .. } if *found == action)));
    }
    let Entry::Group(_, nodes) = &menu[4] else {
        panic!("missing exit group")
    };
    assert!(nodes.iter().any(|entry| matches!(entry,
        Entry::Item { action: Action::Menu(MenuAction::SelectExit(id)), enabled: false, .. } if id == BLOCK_SERVER_ID
    )));
    assert_eq!(
        checked_actions(&menu),
        [
            &MenuAction::Routing("direct"),
            &MenuAction::Takeover("manual"),
        ]
    );
}

#[test]
fn auto_choices_follow_exit_membership_across_home_and_tray() {
    use crate::slint_host::catalog::SlintSavedNodes;
    use polaris_config_engine::user_config::auto_select::{eligible_members, AutoSelectTarget::*};

    let mut config = serde_json::json!({
        "autoSelectEnabled": true,
        "subscriptions": [{"id":"sub", "name":"Feed"}],
        "servers": [
            {"id":"local","name":"Local only","protocol":"tailscale"},
            {"id":"lan","name":"LAN","protocol":"wireguard","wireguardSettings":{"allowInternet":false}}
        ]
    });
    let compare = |value: &serde_json::Value| {
        let saved = SlintSavedNodes::project(value).unwrap();
        let tray =
            tray_menu_config_projection(value, &ProxyStatus::default(), NodeSort::Name, |_| None);
        assert_eq!(tray.auto, saved.auto);
        let typed = serde_json::from_value(value.clone()).unwrap();
        for scope in [
            Global,
            Manual,
            Mesh,
            Subscription {
                subscription_id: "sub".into(),
            },
        ] {
            let offered = if scope == Global {
                !saved.auto.groups.is_empty()
            } else {
                saved.auto.groups.contains(&scope)
            };
            assert_eq!(
                offered,
                saved.auto.enabled && !eligible_members(&typed, &scope).is_empty(),
                "{scope:?}"
            );
        }
        saved
    };
    assert!(compare(&config).auto.groups.is_empty());
    config["servers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id":"vpn","name":"VPN","protocol":"openconnect","subscriptionId":"sub"
        }));
    assert!(!compare(&config).auto.manual_at_top());
    config["subscriptions"] = serde_json::json!([]);
    let saved = compare(&config);
    assert!(saved.nodes[2].endpoint && saved.auto.manual_at_top());
    config["servers"][2]["meshRoutes"] = serde_json::json!(["192.0.2.0/24"]);
    assert!(compare(&config).auto.groups.contains(&Mesh));
    config["autoSelectEnabled"] = false.into();
    assert!(compare(&config).auto.groups.is_empty());
}

#[test]
fn native_node_projection_builds_cascading_groups_without_losing_nodes() {
    let projection = tray_menu_config_projection(
        &serde_json::json!({
            "proxyMode": "global",
            "proxyModeType": "tun",
            "selectedServerId": "sub-node",
            "recentServerIds": ["missing", "mesh", "manual", "manual", "orphan"],
            "subscriptions": [
                { "id": "sub-a", "name": "订阅 A&B" },
                { "id": "sub-empty", "name": "空订阅" }
            ],
            "servers": [
                { "id": "manual", "name": "自建", "protocol": "vless" },
                { "id": "mesh", "name": "企业 VPN", "protocol": "openconnect" },
                { "id": "orphan", "name": "孤儿", "protocol": "trojan", "subscriptionId": "gone" },
                { "id": "sub-node", "name": "订阅节点", "protocol": "shadowsocks", "subscriptionId": "sub-a" },
                { "id": "jp10", "name": "Jp10", "protocol": "vless", "subscriptionId": "sub-a" },
                { "id": "jp02", "name": "Jp02", "protocol": "vless", "subscriptionId": "sub-a" },
                { "id": "jp2-masque", "name": "jp2-MASQUE", "protocol": "masque", "subscriptionId": "sub-a" }
            ]
        }),
        &ProxyStatus::default(),
        NodeSort::Name,
        |_| None,
    );

    assert_eq!(projection.mode.as_deref(), Some("global"));
    assert_eq!(projection.mode_type.as_deref(), Some("tun"));
    assert_eq!(projection.selected_server_id.as_deref(), Some("sub-node"));
    assert_eq!(
        projection.node_groups,
        vec![
            TrayMenuGroup {
                total: 2,
                label: TrayMenuGroupLabel::Manual,
                nodes: vec![
                    TrayMenuNode {
                        id: "orphan".into(),
                        name: "孤儿".into()
                    },
                    TrayMenuNode {
                        id: "manual".into(),
                        name: "自建".into()
                    },
                ],
            },
            TrayMenuGroup {
                total: 1,
                label: TrayMenuGroupLabel::Mesh,
                nodes: vec![TrayMenuNode {
                    id: "mesh".into(),
                    name: "企业 VPN".into()
                }],
            },
            TrayMenuGroup {
                total: 4,
                label: TrayMenuGroupLabel::Subscription {
                    id: "sub-a".into(),
                    name: "订阅 A&B".into()
                },
                nodes: vec![
                    TrayMenuNode {
                        id: "jp02".into(),
                        name: "Jp02".into()
                    },
                    TrayMenuNode {
                        id: "jp2-masque".into(),
                        name: "jp2-MASQUE".into()
                    },
                    TrayMenuNode {
                        id: "jp10".into(),
                        name: "Jp10".into()
                    },
                    TrayMenuNode {
                        id: "sub-node".into(),
                        name: "订阅节点".into()
                    },
                ],
            },
        ],
        "原生菜单须按自建、组网、订阅顺序级联，并保留孤儿节点；空订阅不显示"
    );

    let mut servers = Vec::new();
    for i in 0..200 {
        servers.extend([
            serde_json::json!({ "id": format!("manual-{i}") }),
            serde_json::json!({ "id": format!("mesh-{i}"), "protocol": "wireguard" }),
            serde_json::json!({ "id": format!("sub-{i}"), "subscriptionId": "sub" }),
        ]);
    }
    servers.push(serde_json::json!({ "id": "zz-fast", "subscriptionId": "sub" }));
    servers.push(serde_json::json!({ "id": "zz-selected", "subscriptionId": "sub" }));
    servers.push(serde_json::json!({ "id": "A", "subscriptionId": "sub" }));
    servers.push(serde_json::json!({ "id": "still-visible", "subscriptionId": "next" }));
    let config = serde_json::json!({
        "selectedServerId": "manual-1", "servers": servers,
        "subscriptions": [{"id":"sub"}, {"id":"next"}],
    });
    let status = ProxyStatus {
        running: true,
        actual_server_id: Some("zz-selected".into()),
        ..Default::default()
    };
    let latency = |id: &str| match id {
        "zz-fast" => Some(1),
        "sub-10" | "sub-2" => Some(20),
        _ => None,
    };
    let overflow = tray_menu_config_projection(&config, &status, NodeSort::Latency, latency);
    assert_eq!(overflow.selected_server_id.as_deref(), Some("zz-selected"));
    let [manual, mesh, sub, next] = overflow.node_groups.as_slice() else {
        panic!("a large subscription must not hide other groups")
    };
    assert_eq!(
        [manual.nodes.len(), mesh.nodes.len(), sub.nodes.len()],
        [200; 3]
    );
    assert!(!manual.truncated() && !mesh.truncated());
    assert_eq!(sub.total, 203);
    assert!(sub.truncated());
    let ids = |g: &TrayMenuGroup| {
        g.nodes
            .iter()
            .take(5)
            .map(|node| node.id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(sub), ["zz-fast", "sub-2", "sub-10", "A", "sub-0"]);
    assert_eq!(sub.nodes[199].id, "zz-selected");
    assert_eq!(next.nodes[0].id, "still-visible");
    assert!(!next.truncated());
    let by_name = tray_menu_config_projection(&config, &status, NodeSort::Name, latency);
    let sub = &by_name.node_groups[2];
    assert_eq!(ids(sub), ["A", "sub-0", "sub-1", "sub-2", "sub-3"]);
    assert!(!sub.nodes.iter().any(|node| node.id == "zz-fast"));
    assert_eq!(sub.nodes[199].id, "zz-selected");
}

#[test]
fn sentinel_selection_keeps_cascading_node_groups_available() {
    use polaris_config_engine::user_config::dns_constants::DIRECT_SERVER_ID;
    let projection = tray_menu_config_projection(
        &serde_json::json!({
            "selectedServerId": DIRECT_SERVER_ID,
            "recentServerIds": ["node-a"],
            "servers": [{ "id": "node-a", "name": "节点 A" }]
        }),
        &ProxyStatus::default(),
        NodeSort::Name,
        |_| None,
    );
    assert_eq!(projection.node_groups.len(), 1);
    assert_eq!(projection.node_groups[0].nodes[0].id, "node-a");

    let servers = (0..=TRAY_GROUP_LIMIT)
        .map(|i| serde_json::json!({ "id": format!("node-{i}") }))
        .collect::<Vec<_>>();
    let overflow = tray_menu_config_projection(
        &serde_json::json!({
            "selectedServerId": DIRECT_SERVER_ID,
            "servers": servers
        }),
        &ProxyStatus::default(),
        NodeSort::Name,
        |_| None,
    );
    assert_eq!(overflow.node_groups.len(), 1);
    assert_eq!(
        overflow.selected_server_id.as_deref(),
        Some(DIRECT_SERVER_ID)
    );
    assert!(overflow.node_groups[0].truncated());
    assert_eq!(overflow.node_groups[0].nodes.len(), 200);
}

#[test]
fn native_exit_selection_notifies_only_when_the_receipt_needs_attention() {
    use crate::i18n::key;
    use ServerSwitchStatus::{
        Applied, Deferred, NotRunning, Pending, Rejected, Superseded, Unconfirmed,
    };
    assert_eq!(native_exit_selection_notice(Applied, false), None);
    assert_eq!(native_exit_selection_notice(Superseded, false), None);
    assert_eq!(native_exit_selection_notice(Pending, true), None);
    assert_eq!(
        native_exit_selection_notice(Pending, false),
        Some(key::TRAY_SWITCH_PENDING)
    );
    assert_eq!(native_exit_selection_notice(NotRunning, false), None);
    assert_eq!(
        native_exit_selection_notice(Unconfirmed, false),
        Some(key::TRAY_SWITCH_UNCONFIRMED)
    );
    assert_eq!(
        native_exit_selection_notice(Deferred, false),
        Some(key::TRAY_SWITCH_REQUIRES_APPLY)
    );
    assert_eq!(
        native_exit_selection_notice(Rejected, false),
        Some(key::NATIVE_SWITCH_REJECTED)
    );
}
