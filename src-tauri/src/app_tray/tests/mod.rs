use super::*;
use crate::test_support::{crate_bytes, crate_code};

fn wired_sources() -> (Vec<&'static str>, Vec<std::time::Duration>) {
    let mut events = Vec::new();
    let mut polls = Vec::new();
    wire_tray_icon_sync(|ev| events.push(ev), |d| polls.push(d));
    (events, polls)
}

fn vis(state: crate::tray::TrayState, dark_bg: bool, lang: crate::i18n::Lang) -> TrayVisual {
    TrayVisual {
        state,
        dark_bg,
        lang,
    }
}

fn run(cache: &mut Option<TrayVisual>, next: TrayVisual, applied_ok: bool) -> bool {
    let mut called = false;
    reconcile_tray_visual(cache, next, |v| {
        assert_eq!(v, next, "apply 必须拿到本次要落的态，不是别的");
        called = true;
        applied_ok
    });
    called
}

#[test]
fn tray_tracks_starting_and_terminal_events() {
    let (events, _) = wired_sources();
    // ERROR 是本 bug 的原形：`set_error()` 把 running=false 落盘却只发它，图标此前收不到。
    for want in [
        crate::events::channel::EVENT_PROXY_START_STATUS_CHANGED,
        crate::events::channel::EVENT_PROXY_STARTED,
        crate::events::channel::EVENT_PROXY_STOPPED,
        crate::events::channel::EVENT_PROXY_ERROR,
    ] {
        assert!(
            events.contains(&want),
            "代理状态事件 {want} 未接入托盘汇流点"
        );
    }
    // 无重复订阅（同一事件订两次 = 每次终态刷两遍图标）。
    let mut uniq = events.clone();
    uniq.sort_unstable();
    uniq.dedup();
    assert_eq!(uniq.len(), events.len(), "存在重复订阅：{events:?}");
}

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
        ReportResponseFailure, ReportUnknownFailure, RevealForReview, Silent,
    };

    let cases = [
        (SaveOutcome::NeedsManual { reasons: vec![] }, true),
        (SaveOutcome::BlockedByPending, true),
        (
            SaveOutcome::Conflict {
                disk_version: "after".into(),
            },
            false,
        ),
        (SaveOutcome::Retryable { reasons: vec![] }, false),
        (SaveOutcome::Rejected { reasons: vec![] }, false),
    ];
    for (outcome, wants_review) in cases {
        let mut receipt = Ok(ApiResponse::ok(outcome));
        assert!(matches!(
            (wants_review, native_routing_menu_effect(&receipt)),
            (true, RevealForReview) | (false, ReportUnknownFailure)
        ));
        // A rejection always owns feedback, even if a stale review payload exists.
        let response = receipt.as_mut().unwrap();
        response.success = false;
        response.error = Some("original diagnostic".into());
        let ReportResponseFailure(original) = native_routing_menu_effect(&receipt) else {
            panic!("failed response must bypass save outcome handling");
        };
        assert!(std::ptr::eq(original, receipt.as_ref().unwrap()));
    }

    let mut receipt = Ok(ApiResponse::ok(SaveOutcome::Saved {
        version: "saved".into(),
        config: serde_json::Value::Null,
        runtime_apply: None,
        saved_offline: false,
    }));
    assert!(matches!(native_routing_menu_effect(&receipt), Silent));
    let response = receipt.as_mut().unwrap();
    response.data = None;
    assert!(matches!(native_routing_menu_effect(&receipt), Silent));
    assert!(matches!(
        native_routing_menu_effect(&Err(())),
        ReportUnknownFailure
    ));
}

#[test]
fn native_routing_receipt_is_consumed_without_a_second_save_or_apply() {
    use crate::commands::guard_scan::top_level_fn_body;
    let source = crate::test_support::crate_code("app_tray.rs");
    let owner = top_level_fn_body(&source, "pub(crate) fn run_menu_action(");
    let routing = owner
        .split_once("MenuAction::Routing(mode) =>")
        .unwrap()
        .1
        .split_once("MenuAction::Takeover(kind) =>")
        .unwrap()
        .0;
    assert_eq!(
        routing
            .matches("commands::config::config_update_mode(")
            .count(),
        1
    );
    assert!(
        routing.find("config_update_mode(").unwrap()
            < routing.find("native_routing_menu_effect(").unwrap()
    );
    assert!(routing.contains("RevealForReview => show_main_window(&app)"));
    assert!(routing
        .split_whitespace()
        .collect::<String>()
        .contains("notify_menu_response_failure(&app,lang,i18n::key::TRAY_GROUP_MODE,response,)"));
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
    use crate::commands::guard_scan::top_level_fn_body;
    let source = crate::test_support::crate_code("app_tray.rs");
    let menu = top_level_fn_body(&source, "pub(crate) fn run_menu_action(");
    let arm = menu
        .split_once("MenuAction::Takeover(kind) => {")
        .unwrap()
        .1
        .split_once("MenuAction::SelectExit(server_id) => {")
        .unwrap()
        .0;
    let serial = arm
        .find("commands::config::TAKEOVER_EDIT_SERIAL.lock().await")
        .unwrap();
    let apply = arm
        .find("Box::pin(commands::config::apply_takeover_edit(")
        .unwrap();
    let feedback = arm
        .find("if native_takeover_requires_review(&response)")
        .unwrap();
    let guards = arm
        .match_indices("if !is_current()")
        .map(|(at, _)| at)
        .collect::<Vec<_>>();
    assert_eq!(guards.len(), 2);
    assert!(serial < guards[0] && guards[0] < apply && apply < guards[1] && guards[1] < feedback);
    assert_eq!(arm.matches("apply_takeover_edit(").count(), 1);
    assert!(arm[feedback..].contains("show_main_window(&app);"));
    assert!(arm[feedback..].contains("notify_menu_response_failure("));
}

#[test]
fn native_update_notice_uses_delivery_language_and_actual_receipt() {
    use crate::response::ApiResponse;
    use i18n::{key, t, Lang};

    for key in [
        key::TRAY_UPDATE_CHECK_FAILED,
        key::NATIVE_UPDATE_INFO_INCOMPLETE,
        key::NATIVE_UPDATE_POPUP_FAILED,
    ] {
        let receipt = ApiResponse::err_with_code(t(Lang::ZhCN, key), key);
        for lang in [Lang::EnUS, Lang::ZhTW, Lang::Ru, Lang::Fa] {
            assert_eq!(native_update_notice(lang, &receipt), Some(t(lang, key)));
        }
    }
    assert_eq!(
        native_update_notice(Lang::EnUS, &ApiResponse::err("upstream diagnostic")),
        Some(t(Lang::EnUS, key::TRAY_UPDATE_CHECK_FAILED)),
    );
    assert_eq!(
        native_update_notice(Lang::EnUS, &ApiResponse::ok(false)),
        Some(t(Lang::EnUS, key::TRAY_NO_UPDATE_AVAILABLE)),
    );
    assert_eq!(
        native_update_notice(Lang::EnUS, &ApiResponse::ok(true)),
        None
    );
}

#[test]
fn tray_icon_has_polling_self_heal_net() {
    let (_, polls) = wired_sources();
    assert_eq!(
        polls.len(),
        1,
        "自愈轮询网必须且只须挂一条；缺它则 restart 失败 / updater 停核 / 休眠唤醒这些\
             **零 emit** 的腿无人兜，图标照样卡死（只补 ERROR 监听是半修）"
    );
    let every = polls[0];
    assert!(!every.is_zero(), "周期 0 = 忙循环，不是自愈网");
    assert!(
        every <= std::time::Duration::from_secs(30),
        "自愈周期不得慢于主窗 App.tsx:210-213 的 30s 网（{every:?}），否则托盘比主窗还晚回正"
    );
}

#[test]
fn tray_reconcile_reads_config_by_projection_not_full_clone() {
    use crate::commands::guard_scan::top_level_fn_body;
    let tray = crate_code("app_tray.rs");
    let i18n = crate_code("i18n.rs");
    let read = top_level_fn_body(&tray, "pub(crate) fn read_native_tray_menu_model(");
    let read_lang = top_level_fn_body(&i18n, "pub(crate) fn runtime_lang(");
    for source in [&read, &read_lang] {
        assert!(!source.contains(".current()"));
        assert!(source.contains(".with_current("));
    }
    assert_eq!(read.matches(".proxy().status()").count(), 1);
    assert_eq!(read.matches("stoppable_speed_test()").count(), 1);
    let observe = top_level_fn_body(&tray, "fn observe_native_tray_menu_model(");
    let positions = [
        "let projection = read_config();",
        "let (running, starting) = read_status();",
        "speed_testing: read_speed_test(),",
        "lang: read_language(),",
    ]
    .map(|marker| observe.find(marker).expect(marker));
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));

    let reconcile = top_level_fn_body(
        &tray,
        "pub(crate) fn reconcile_tray_menu(app: &tauri::AppHandle) {",
    );
    let positions = [
        "app.tray_by_id(",
        "app.try_state::<AppRuntime>()",
        "read_native_tray_menu_model(rt.as_deref(), || i18n::app_lang(app))",
        "TRAY_MENU.lock()",
        "tray.with_inner_tray_icon(",
    ]
    .map(|marker| reconcile.find(marker).expect(marker));
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
    let language_bridge = top_level_fn_body(&i18n, "pub fn app_lang(app: &AppHandle) -> Lang {");
    assert!(language_bridge.contains("runtime_lang(app.try_state::<crate::runtime::AppRuntime>()"));
}

#[test]
fn native_tray_model_projects_the_same_fields_in_the_same_owner_read_order() {
    let order = std::cell::Cell::new(0);
    let lang = i18n::Lang::EnUS;
    let groups = vec![TrayMenuGroup {
        label: TrayMenuGroupLabel::Manual,
        nodes: vec![TrayMenuNode {
            id: "fixture".to_string(),
            name: "Fixture node".to_string(),
        }],
    }];
    let model = observe_native_tray_menu_model(
        || {
            assert_eq!(order.replace(1), 0);
            TrayMenuConfigProjection {
                mode: Some("global".to_string()),
                mode_type: Some("system".to_string()),
                selected_server_id: Some("fixture".to_string()),
                has_real_nodes: true,
                has_more_nodes: true,
                node_groups: groups.clone(),
            }
        },
        || {
            assert_eq!(order.replace(2), 1);
            (true, false)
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
            has_real_nodes: true,
            has_more_nodes: true,
            node_groups: groups,
            lang,
        }
    );
    assert_eq!(order.get(), 4);
}

#[test]
fn native_tray_model_missing_config_preserves_the_defaults_and_other_inputs() {
    let model = observe_native_tray_menu_model(
        TrayMenuConfigProjection::default,
        || (false, true),
        || false,
        || i18n::Lang::ZhCN,
    );
    assert!(!model.running && model.starting && !model.speed_testing);
    assert_eq!(model.mode, "smart");
    assert_eq!(model.mode_type, "tun");
    assert_eq!(model.selected_server_id, None);
    assert!(!model.has_real_nodes && !model.has_more_nodes && model.node_groups.is_empty());
    assert_eq!(model.lang, i18n::Lang::ZhCN);
}

#[test]
fn tray_state_icons_are_all_distinct() {
    // 取材锚在 crate 根（`src-tauri/`），不随本测试文件的深度变。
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
fn tray_icon_reconcile_stays_io_free() {
    let src = crate_code("app_tray.rs");
    let body =
        crate::commands::guard_scan::top_level_fn_body(&src, "pub(crate) fn reconcile_tray_icon(");
    for forbidden in [
        "system_proxy",
        "spawn_blocking",
        "Command::new",
        "block_on",
        ".await",
    ] {
        assert!(
            !body.contains(forbidden),
            "图标汇流点里出现了 `{forbidden}` —— 它被 4 个事件源 + 30s 轮询叫醒，\
                 无 IO 是它能被这样叫醒的前提（补 degraded 态的正确前置是后端先有低成本活态，\
                 见 tray/model.rs 里 `TrayState` 下方的 degraded 决策登记）"
        );
    }
}

#[test]
fn tray_visual_first_paint_always_applies() {
    use crate::i18n::Lang;
    use crate::tray::TrayState;
    // 缓存空（进程刚起）→ 必须画一次，否则托盘停在 conf 里的静态初值。
    let mut cache = None;
    assert!(run(
        &mut cache,
        vis(TrayState::Idle, true, Lang::ZhCN),
        true
    ));
    assert_eq!(
        cache,
        Some(vis(TrayState::Idle, true, Lang::ZhCN)),
        "画完要记下来"
    );
}

#[test]
fn tray_visual_unchanged_state_is_short_circuited() {
    use crate::i18n::Lang;
    use crate::tray::TrayState;
    // 本条就是 B1 的正题：代理长期未运行时，30s 轮询每一轮拿到的都是同一个态。
    let mut cache = None;
    let same = vis(TrayState::Idle, true, Lang::ZhCN);
    assert!(run(&mut cache, same, true), "第一次要画");
    for round in 0..3 {
        assert!(
            !run(&mut cache, same, true),
            "第 {round} 轮轮询：视觉态未变仍重设 = 每 30s 一次 PNG 落盘 + indicator 重载（图标闪）"
        );
    }
}

#[test]
fn tray_visual_every_field_change_repaints() {
    use crate::i18n::Lang;
    use crate::tray::TrayState;
    let base = vis(TrayState::Idle, true, Lang::ZhCN);
    // 逐字段单独翻转：任何一个字段被漏出比较键，对应这条就会因为「该画却短路了」而红。
    for (label, changed) in [
        (
            "state（四态 → 四种图标形态 + tooltip 文案）",
            vis(TrayState::Connected, true, Lang::ZhCN),
        ),
        (
            "dark_bg（任务栏明暗 → 黑/白变体）",
            vis(TrayState::Idle, false, Lang::ZhCN),
        ),
        (
            "lang（tooltip 文案语言）",
            vis(TrayState::Idle, true, Lang::EnUS),
        ),
    ] {
        let mut cache = Some(base);
        assert!(
            run(&mut cache, changed, true),
            "{label} 变了却没重画 —— 短路过度，图标/tooltip 停在旧态"
        );
    }
}

#[test]
fn tray_visual_cache_tracks_latest_applied_state() {
    use crate::i18n::Lang;
    use crate::tray::TrayState;
    // 缓存只在首次写入、之后不更新（一种典型写错法）→ 第三步会误判「变了」而重画，本条转红。
    let mut cache = None;
    let a = vis(TrayState::Idle, true, Lang::ZhCN);
    let b = vis(TrayState::Connected, true, Lang::ZhCN);
    assert!(run(&mut cache, a, true));
    assert!(run(&mut cache, b, true), "a → b 该画");
    assert!(
        !run(&mut cache, b, true),
        "b → b 该短路（缓存必须跟到最新态）"
    );
}

#[test]
fn tray_visual_failed_apply_is_retried_next_round() {
    use crate::i18n::Lang;
    use crate::tray::TrayState;
    // 落盘失败还照存缓存 → 之后每轮自愈都短路，托盘永久停在旧图：自愈网被自己的缓存关掉。
    let mut cache = None;
    let want = vis(TrayState::Connected, false, Lang::EnUS);
    assert!(run(&mut cache, want, false), "第一次尝试");
    assert_eq!(cache, None, "落盘失败不得记成「已落」");
    assert!(
        run(&mut cache, want, true),
        "上次落盘失败 → 下一轮自愈必须重试，而不是被缓存短路掉"
    );
    assert!(!run(&mut cache, want, true), "重试成功后才轮到短路");
}

#[test]
fn tray_icon_events_are_the_proxy_lifecycle_channels() {
    use crate::events::channel as ch;
    // 订的必须是既有通道常量本身（防有人把常量改成拼错的字面量：listen_any 对不存在的
    // 事件名不会报错，只会**静默永不触发**——与本 bug 同型的静默失败）。
    // 逐条列举而非只查前缀：CONFIG_CHANGED 不带 `event:proxy` 前缀，旧的前缀断言会把它误判成非法，
    // 而「只查前缀」本身也放得过 `event:proxyFoo` 这种拼错的近似名。
    assert_eq!(
        TRAY_SYNC_EVENTS,
        [
            ch::EVENT_PROXY_START_STATUS_CHANGED,
            ch::EVENT_PROXY_STARTED,
            ch::EVENT_PROXY_STOPPED,
            ch::EVENT_PROXY_ERROR,
            ch::EVENT_CONFIG_CHANGED,
        ],
    );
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
    // 视觉键同理：TrayVisual 以 state 为键 ⇒ 四态必须产出四个互不相等的键（否则幂等闸门会把
    // 「态变了」误判成「没变」而不重画）。
    let mut keys: Vec<TrayVisual> = states.iter().map(|s| vis(*s, true, Lang::ZhCN)).collect();
    keys.dedup();
    assert_eq!(keys.len(), 4, "四态必须产出四个不同的视觉键");
}

#[test]
fn tray_interaction_mode_is_direct_only_on_mac_and_windows() {
    assert_eq!(
        tray_interaction_mode(Platform::Mac),
        TrayInteractionMode::DirectClicks
    );
    assert_eq!(
        tray_interaction_mode(Platform::Win),
        TrayInteractionMode::DirectClicks
    );
    assert_eq!(
        tray_interaction_mode(Platform::Linux),
        TrayInteractionMode::NativeMenu
    );
    assert_eq!(
        tray_interaction_mode(Platform::Other),
        TrayInteractionMode::NativeMenu
    );
    // Android 不可达（托盘调用点全带 `#[cfg(desktop)]`），但仍逐值钉死 —— 不可达不等于
    // 可以不回答，本次审计的整条教训就是「没人为这个平台答过题」。
    assert_eq!(
        tray_interaction_mode(Platform::Android),
        TrayInteractionMode::NativeMenu
    );
}

#[test]
fn direct_tray_clicks_toggle_overlay_for_left_and_right() {
    use tauri::tray::{MouseButton, MouseButtonState};

    for platform in [Platform::Mac, Platform::Win] {
        assert!(
            tray_click_toggles_overlay(platform, MouseButton::Left, MouseButtonState::Up),
            "{platform:?} 左键抬起必须切换自绘浮层"
        );
        assert!(
            tray_click_toggles_overlay(platform, MouseButton::Right, MouseButtonState::Up),
            "{platform:?} 右键抬起必须切换自绘浮层"
        );
        assert!(
            !tray_click_toggles_overlay(platform, MouseButton::Middle, MouseButtonState::Up),
            "中键没有产品动作，不得猜测"
        );
        for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            assert!(
                !tray_click_toggles_overlay(platform, button, MouseButtonState::Down),
                "按下帧不得执行，避免 down/up 重复触发"
            );
        }
    }
}

#[test]
fn native_menu_platforms_ignore_all_tray_click_events() {
    use tauri::tray::{MouseButton, MouseButtonState};

    // 2026-09-06 K13 补 `Platform::Ios`：生产侧同臂（`app_tray.rs` 的
    // `Linux | Other | Android | Ios`），而本圈是手写子集、加变体不会自曝。
    for platform in [
        Platform::Linux,
        Platform::Other,
        Platform::Android,
        Platform::Ios,
    ] {
        for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            for state in [MouseButtonState::Down, MouseButtonState::Up] {
                assert!(
                    !tray_click_toggles_overlay(platform, button, state),
                    "{platform:?} 点击归原生菜单所有，不得叠开自绘浮层"
                );
            }
        }
    }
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

#[test]
fn native_menu_escapes_user_ampersands() {
    assert_eq!(native_menu_user_text("A&B && C"), "A&&B &&&& C");
    assert_eq!(native_menu_user_text("普通节点"), "普通节点");
}

#[test]
fn linux_node_menu_is_a_native_cascade_without_an_overlay_escape_hatch() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("app_tray.rs"),
        "pub(crate) fn build_tray_menu(",
    );
    assert!(body.contains("for group in &m.node_groups"));
    assert!(body.contains("let group_menu = Submenu::new("));
    assert!(body.contains("nodes.append(&group_menu)"));
    assert!(
        !body.contains("tray_open_nodes") && !body.contains("show_node_picker"),
        "Linux 原生菜单不得再跳进无法取得托盘锚点的自绘窗口"
    );
}

// This materializes the real Linux Muda tree without asking GTK for a tray
// widget, initializing a window, or running any menu action.
#[cfg(target_os = "linux")]
#[test]
fn native_tray_presenter_preserves_dispatch_ids_and_authoritative_checks() {
    let mut model = TrayMenuModel {
        running: true,
        starting: false,
        speed_testing: false,
        mode: "smart".into(),
        mode_type: "systemProxy".into(),
        selected_server_id: Some("test-node".into()),
        has_real_nodes: true,
        has_more_nodes: true,
        node_groups: vec![TrayMenuGroup {
            label: TrayMenuGroupLabel::Manual,
            nodes: vec![TrayMenuNode {
                id: "test-node".into(),
                name: "测试 & Test".into(),
            }],
        }],
        lang: i18n::Lang::ZhCN,
    };
    fn checked_actions(items: &[muda::MenuItemKind]) -> Vec<MenuAction> {
        let mut found = Vec::new();
        for item in items {
            if let Some(group) = item.as_submenu() {
                found.extend(checked_actions(&group.items()));
            } else if item
                .as_check_menuitem()
                .is_some_and(|check| check.is_checked())
            {
                found.push(parse_menu_action(item.id().as_ref()).unwrap());
            }
        }
        found
    }

    let items = build_tray_menu(&model).unwrap().items();
    let leaves = items
        .iter()
        .filter_map(|item| parse_menu_action(item.id().as_ref()));
    assert_eq!(
        leaves.collect::<Vec<_>>(),
        [
            MenuAction::ToggleProxy,
            MenuAction::SpeedTest,
            MenuAction::Show,
            MenuAction::OpenSettings,
            MenuAction::CheckUpdate,
            MenuAction::Lock,
            MenuAction::EnterLightweight,
            MenuAction::Quit,
        ]
    );
    let nodes = items[2].as_submenu().unwrap().items();
    assert!(nodes
        .iter()
        .any(|item| parse_menu_action(item.id().as_ref()) == Some(MenuAction::ManageNodes)));
    assert_eq!(
        checked_actions(&items),
        [
            MenuAction::SelectExit("test-node".into()),
            MenuAction::Routing("smart"),
            MenuAction::Takeover("systemProxy"),
        ]
    );

    model.selected_server_id = None;
    model.mode = "direct".into();
    model.mode_type = "manual".into();
    assert_eq!(
        checked_actions(&build_tray_menu(&model).unwrap().items()),
        [
            MenuAction::Routing("direct"),
            MenuAction::Takeover("manual"),
        ]
    );
}

#[test]
fn native_node_projection_builds_cascading_groups_without_losing_nodes() {
    let projection = tray_menu_config_projection(&serde_json::json!({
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
    }));

    assert_eq!(projection.mode.as_deref(), Some("global"));
    assert_eq!(projection.mode_type.as_deref(), Some("tun"));
    assert_eq!(projection.selected_server_id.as_deref(), Some("sub-node"));
    assert!(projection.has_real_nodes);
    assert_eq!(
        projection.node_groups,
        vec![
            TrayMenuGroup {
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
                label: TrayMenuGroupLabel::Mesh,
                nodes: vec![TrayMenuNode {
                    id: "mesh".into(),
                    name: "企业 VPN".into()
                }],
            },
            TrayMenuGroup {
                label: TrayMenuGroupLabel::Subscription("订阅 A&B".into()),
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

    let mut servers = (0..NATIVE_TRAY_NODE_LIMIT)
        .map(|i| serde_json::json!({ "id": format!("node-{i}") }))
        .collect::<Vec<_>>();
    let at_limit = tray_menu_config_projection(&serde_json::json!({ "servers": servers }));
    assert!(!at_limit.has_more_nodes);
    assert_eq!(at_limit.node_groups[0].nodes.len(), NATIVE_TRAY_NODE_LIMIT);

    servers.push(serde_json::json!({ "id": "selected", "subscriptionId": "sub" }));
    let overflow = tray_menu_config_projection(&serde_json::json!({
        "selectedServerId": "selected",
        "servers": servers,
        "subscriptions": [{ "id": "sub", "name": "Subscription" }]
    }));
    assert!(overflow.has_more_nodes && overflow.has_real_nodes);
    assert_eq!(overflow.selected_server_id.as_deref(), Some("selected"));
    assert_eq!(
        overflow.node_groups,
        vec![TrayMenuGroup {
            label: TrayMenuGroupLabel::Subscription("Subscription".into()),
            nodes: vec![TrayMenuNode {
                id: "selected".into(),
                name: "selected".into(),
            }],
        }]
    );
}

#[test]
fn sentinel_selection_keeps_cascading_node_groups_available() {
    use polaris_config_engine::user_config::dns_constants::DIRECT_SERVER_ID;
    let projection = tray_menu_config_projection(&serde_json::json!({
        "selectedServerId": DIRECT_SERVER_ID,
        "recentServerIds": ["node-a"],
        "servers": [{ "id": "node-a", "name": "节点 A" }]
    }));
    assert!(
        projection.has_real_nodes,
        "测速/启动可用性仍须知道真实节点存在"
    );
    assert_eq!(projection.node_groups.len(), 1);
    assert_eq!(projection.node_groups[0].nodes[0].id, "node-a");

    let servers = (0..=NATIVE_TRAY_NODE_LIMIT)
        .map(|i| serde_json::json!({ "id": format!("node-{i}") }))
        .collect::<Vec<_>>();
    let overflow = tray_menu_config_projection(&serde_json::json!({
        "selectedServerId": DIRECT_SERVER_ID,
        "servers": servers
    }));
    assert!(overflow.has_more_nodes && overflow.has_real_nodes);
    assert_eq!(
        overflow.selected_server_id.as_deref(),
        Some(DIRECT_SERVER_ID)
    );
    assert!(overflow.node_groups.is_empty());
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

#[test]
fn menu_model_gate_repaints_on_every_field_and_only_then() {
    use crate::i18n::Lang;
    let base = TrayMenuModel {
        running: false,
        starting: false,
        speed_testing: false,
        mode: "smart".into(),
        mode_type: "systemProxy".into(),
        selected_server_id: Some("manual".into()),
        has_real_nodes: true,
        has_more_nodes: false,
        node_groups: vec![TrayMenuGroup {
            label: TrayMenuGroupLabel::Manual,
            nodes: vec![TrayMenuNode {
                id: "manual".into(),
                name: "节点".into(),
            }],
        }],
        lang: Lang::ZhCN,
    };
    // 未变 → 不重建（GTK 每次 set_menu 重建整棵 widget 树；菜单开着时重建会闪/收起）。
    let mut cache = Some(base.clone());
    let mut called = false;
    reconcile_tray_menu_model(&mut cache, base.clone(), |_| {
        called = true;
        true
    });
    assert!(!called, "模型未变不得重建菜单");

    // 每个字段逐个变 → 每一个都必须触发重建（漏比某字段 = 菜单显示陈旧且无人发现）。
    for (why, next) in [
        (
            "running（连接项文案）",
            TrayMenuModel {
                running: true,
                ..base.clone()
            },
        ),
        (
            "starting（连接项取消文案）",
            TrayMenuModel {
                starting: true,
                ..base.clone()
            },
        ),
        (
            "speed_testing（测速项停止文案）",
            TrayMenuModel {
                speed_testing: true,
                ..base.clone()
            },
        ),
        (
            "mode（分流勾选）",
            TrayMenuModel {
                mode: "global".into(),
                ..base.clone()
            },
        ),
        (
            "selected_server_id（出口勾选）",
            TrayMenuModel {
                selected_server_id: Some("other".into()),
                ..base.clone()
            },
        ),
        (
            "has_real_nodes（启动与测速可用性）",
            TrayMenuModel {
                has_real_nodes: false,
                ..base.clone()
            },
        ),
        (
            "has_more_nodes（打开主窗节点列表）",
            TrayMenuModel {
                has_more_nodes: true,
                ..base.clone()
            },
        ),
        (
            "node_groups（级联出口菜单内容）",
            TrayMenuModel {
                node_groups: vec![TrayMenuGroup {
                    label: TrayMenuGroupLabel::Mesh,
                    nodes: vec![TrayMenuNode {
                        id: "mesh".into(),
                        name: "组网节点".into(),
                    }],
                }],
                ..base.clone()
            },
        ),
        (
            "mode_type（接管勾选）",
            TrayMenuModel {
                mode_type: "tun".into(),
                ..base.clone()
            },
        ),
        (
            "lang（全部项文案）",
            TrayMenuModel {
                lang: Lang::EnUS,
                ..base.clone()
            },
        ),
    ] {
        let mut cache = Some(base.clone());
        let mut called = false;
        reconcile_tray_menu_model(&mut cache, next, |_| {
            called = true;
            true
        });
        assert!(called, "{why} 变了必须重建菜单");
    }
}

#[test]
fn menu_model_gate_invalidates_cache_when_apply_fails() {
    use crate::i18n::Lang;
    // 失败照存 = 之后每一轮都短路、再也不重试 —— 自愈网被自己的缓存关掉（同 reconcile_tray_visual）。
    let mut cache = None;
    let next = TrayMenuModel {
        running: true,
        starting: false,
        speed_testing: false,
        mode: "smart".into(),
        mode_type: "tun".into(),
        selected_server_id: None,
        has_real_nodes: false,
        has_more_nodes: false,
        node_groups: Vec::new(),
        lang: Lang::EnUS,
    };
    reconcile_tray_menu_model(&mut cache, next.clone(), |_| false);
    assert_eq!(cache, None, "装载失败必须作废缓存，下一轮无条件重建");
    reconcile_tray_menu_model(&mut cache, next.clone(), |_| true);
    assert_eq!(cache, Some(next), "成功才记账");
}
