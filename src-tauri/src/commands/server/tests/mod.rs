use super::*;
use crate::runtime::auto_select::Hold;
use crate::runtime::config::ConfigManager;
use crate::test_support::{crate_code, TestDir};

mod add_registration_tests;
mod tailscale_session_tests;

fn temp_dir(tag: &str) -> TestDir {
    TestDir::new(&format!("polaris-server-add-{tag}-"))
}

fn seed_switch_nodes(mgr: &ConfigManager) {
    let mut cfg = mgr.load_full().unwrap();
    cfg["servers"] = json!([
        {"id":"n-a","name":"A","protocol":"trojan","address":"1.1.1.1","port":443,"password":"pw"},
        {"id":"n-b","name":"B","protocol":"trojan","address":"2.2.2.2","port":443,"password":"pw"},
        {"id":"n-c","name":"C","protocol":"trojan","address":"3.3.3.3","port":443,"password":"pw"}
    ]);
    cfg["selectedServerId"] = json!("n-a");
    mgr.save_full(&cfg).unwrap();
}

#[test]
fn switch_receipt_distinguishes_scheduled_restart_from_pending_and_applied() {
    assert_eq!(
        ServerSwitchReceipt::from_outcome(Some(SwitchOutcome::Restarting), 7).status(),
        "restarting"
    );
    let queued = ServerSwitchReceipt::from_outcome(Some(SwitchOutcome::Pending), 7);
    assert_eq!(queued.status(), "pending");
    assert!(!queued.tracks_rejection());
    let tracked = ServerSwitchReceipt::from_outcome(Some(SwitchOutcome::PendingReconciliation), 7);
    assert_eq!(tracked.status(), "pending");
    assert_eq!(tracked.selection_intent_generation, Some(7));
    assert_eq!(
        ServerSwitchReceipt::from_outcome(Some(SwitchOutcome::HotSwitched), 7).status(),
        "applied"
    );
}

#[test]
fn server_switch_core_updates_selection_and_mru_in_one_write() {
    let dir = temp_dir("switch-core");
    let mgr = ConfigManager::new(dir.clone());
    seed_switch_nodes(&mgr);

    let (cfg, changed, intent, intent_cleared) =
        server_switch_core(&mgr, "n-b", |_| Ok(()), || 7).expect("切换应成功");
    assert!(!intent_cleared, "本来就是手动意图：没有清掉什么");
    assert!(changed);
    assert_eq!(intent, 7);
    assert_eq!(cfg["selectedServerId"], json!("n-b"));
    assert_eq!(cfg["recentServerIds"], json!(["n-b"]));
    assert_eq!(mgr.load_full().unwrap()["selectedServerId"], json!("n-b"));
}

#[test]
fn server_switch_block_is_a_sentinel_and_does_not_enter_recent_nodes() {
    let dir = temp_dir("switch-block-sentinel");
    let mgr = ConfigManager::new(dir.clone());
    seed_switch_nodes(&mgr);
    let (saved, changed, intent, _) = server_switch_core(&mgr, BLOCK_SERVER_ID, |_| Ok(()), || 8)
        .expect("smart-mode block selection should be saved");
    assert!(changed);
    assert_eq!(intent, 8);
    assert_eq!(saved["selectedServerId"], BLOCK_SERVER_ID);
    assert!(saved.get("recentServerIds").is_none());
    assert_eq!(
        mgr.load_full().unwrap()["selectedServerId"],
        BLOCK_SERVER_ID
    );
}

#[test]
fn server_switch_rejects_block_in_saved_direct_mode_before_intent_or_write() {
    let dir = temp_dir("switch-block-direct");
    let mgr = ConfigManager::new(dir.clone());
    seed_switch_nodes(&mgr);
    let mut before = mgr.load_full().unwrap();
    before["proxyMode"] = json!("direct");
    mgr.save_full(&before).unwrap();

    let error = server_switch_core(
        &mgr,
        BLOCK_SERVER_ID,
        |_| panic!("invalid block candidate must not reach binding preflight"),
        || panic!("invalid block candidate must not claim selector intent"),
    )
    .expect_err("direct mode cannot generate blocking routes");
    assert!(matches!(error, ServerSwitchError::Other(_)));
    assert_eq!(mgr.load_full().unwrap(), before);
}

#[test]
fn server_switch_rejects_binding_preflight_before_persisting() {
    let dir = temp_dir("switch-binding-preflight");
    let mgr = ConfigManager::new(dir.clone());
    seed_switch_nodes(&mgr);

    let error = server_switch_core(
        &mgr,
        "n-b",
        |_| Err("OUTBOUND_INTERFACE_UNAVAILABLE: missing=[en7], down=[]".into()),
        || panic!("被拒绝的 selector 不得取得意图所有权"),
    )
    .expect_err("缺失活跃网卡必须拒绝");
    assert!(matches!(error, ServerSwitchError::InterfaceUnavailable(_)));
    let persisted = mgr.load_full().unwrap();
    assert_eq!(persisted["selectedServerId"], json!("n-a"));
    assert!(persisted.get("recentServerIds").is_none());
}

/// 调用点门：ConfigManager::update 已有强制交错的并发行为测；这里补生产入口接线，避免
/// `server_switch_core` 被改回 load_full → save_full 分离三步后那条底层测试仍然假绿。
///
/// # 取材面是 [`crate_code`]（剥注释面），封顶用共用的 [`top_level_fn_body`]
///
/// 三条正面判据（`.update(|cfg|` 存在 + `register_intent` 早于 `Decision::Write`）在未剥注释的
/// 面上可被一句行尾注释喂饱：把 `.update(|cfg|` 换回 `load_full()`/`save_full(` 三步、行尾补一句
/// `// 仍走 .update(|cfg|`，肯定断言照绿（否定断言那两条则反过来被注释绊成假红）。
/// 旧写法的**终点锚**还是下一项的文档注释 `/// 上游 SERVER_SWITCH` —— 那句话被改一个字，门就
/// 从「封顶到函数末」退化成 panic 或超宽切片。改用列 0 `}` 封顶的共用取材器后两处都消失。
///
/// [`top_level_fn_body`]: crate::commands::guard_scan::top_level_fn_body
#[test]
fn server_switch_core_uses_atomic_config_update() {
    let body = crate::commands::guard_scan::top_level_fn_body(
        &crate_code("commands/server.rs"),
        "fn server_switch_core_with_owner<F, O>(",
    );
    let body = body.as_str();
    assert!(body.contains(".update(|cfg|"), "切节点必须走原子 update");
    let claim = body.rfind("register_intent").expect("selector 意图 claim");
    let write = body.find("Decision::Write").expect("配置写入");
    assert!(
        claim < write,
        "用户 selector 所有权必须在同一写事务内先于落盘取得"
    );
    assert!(!body.contains("load_full()"), "不得退回分离读改写");
    assert!(!body.contains("save_full("), "不得退回分离读改写");
}

/// A7 · 删节点后选中出口的旧→新转换 → `selected_exit_changed` 判失效（server_delete / batch 共用腿的牙）。
/// 打断 `apply_selection_fallback`（不改选中）→「删选中 → 变」断言转红；打断 `selected_exit_changed` → 转红。
/// cfg 传**删后 servers**（viable 校验看删后集）。此腿走哨兵/兜底，不产生 →null（→null 由订阅腿覆盖）。
#[test]
fn delete_selection_transition_signals_exit_change() {
    // 删当前选中 + 有存活兜底 → 选中回落兜底（!= 旧 id）→ 出口变。
    let mut cfg = json!({ "selectedServerId": "a", "servers": [{ "id": "b" }] });
    let old = cfg["selectedServerId"].as_str().map(str::to_string);
    apply_selection_fallback(&mut cfg, true, Some("b"));
    let new = cfg.get("selectedServerId").and_then(Value::as_str);
    assert_eq!(new, Some("b"), "存活兜底 → 采用");
    assert!(
        selected_exit_changed(old.as_deref(), new),
        "删选中 → 出口变（失效）"
    );

    // 删当前选中 + 无存活兜底（删光）→ 回落直连哨兵（!= 旧 id）→ 仍出口变。
    let mut cfg2 = json!({ "selectedServerId": "a", "servers": [] });
    let old2 = cfg2["selectedServerId"].as_str().map(str::to_string);
    apply_selection_fallback(&mut cfg2, true, None);
    let new2 = cfg2.get("selectedServerId").and_then(Value::as_str);
    assert_eq!(new2, Some(DIRECT_SERVER_ID), "无兜底 → 直连哨兵");
    assert!(
        selected_exit_changed(old2.as_deref(), new2),
        "删光选中 → 出口变（失效）"
    );

    // 删非选中节点 → 选中不动 → 出口不变（守卫白刷）。
    let mut cfg3 = json!({ "selectedServerId": "a", "servers": [{ "id": "a" }] });
    let old3 = cfg3["selectedServerId"].as_str().map(str::to_string);
    apply_selection_fallback(&mut cfg3, false, Some("a"));
    let new3 = cfg3.get("selectedServerId").and_then(Value::as_str);
    assert_eq!(new3, Some("a"), "删非选中 → 选中不动");
    assert!(
        !selected_exit_changed(old3.as_deref(), new3),
        "删非选中 → 出口不变（不失效）"
    );
}

#[test]
fn ensure_server_id_mints_when_missing_or_empty_keeps_existing() {
    let minted = ensure_server_id(json!({ "name": "n", "protocol": "vless" }));
    assert!(
        minted["id"].as_str().is_some_and(|s| !s.is_empty()),
        "缺 id → mint"
    );
    let empty = ensure_server_id(json!({ "id": "", "name": "n" }));
    assert!(
        empty["id"].as_str().is_some_and(|s| !s.is_empty()),
        "空 id → mint"
    );
    let kept = ensure_server_id(json!({ "id": "keep-me", "name": "n" }));
    assert_eq!(kept["id"], json!("keep-me"), "已有 id → 保留");
}

/// 真实 ConfigStore 端到端：无 id 的手动节点经 server_add_core → 落盘带新 id 且**存活**（有 id 才不被
/// sanitize 丢弃）。回归到「直接 push 不补 id」→ sanitize 丢弃 → servers.len()==0，此测转红。
#[test]
fn server_add_core_persists_node_with_minted_id() {
    let dir = temp_dir("persist");
    // 完整可过 sanitize/validate 的 trojan 节点，但无 id。
    let node = json!({
        "name": "手动节点",
        "protocol": "trojan",
        "address": "1.2.3.4",
        "port": 443,
        "password": "pw",
    });
    {
        let mgr = ConfigManager::new(dir.clone());
        server_add_core(&mgr, node).expect("server_add_core 应成功");
    }
    // 重 load 自磁盘。
    let mgr2 = ConfigManager::new(dir.clone());
    let cfg = mgr2.load_full().unwrap();
    let servers = cfg["servers"].as_array().unwrap();
    assert_eq!(
        servers.len(),
        1,
        "落盘节点存活（有 id 才不被 sanitize 丢弃）"
    );
    assert!(
        servers[0]["id"].as_str().is_some_and(|s| !s.is_empty()),
        "落盘节点带非空 id"
    );
    assert_eq!(servers[0]["name"], json!("手动节点"));
}

#[test]
fn prepared_tailscale_add_keeps_stable_id_and_exact_saved_revision() {
    let dir = temp_dir("prepared_ts_add");
    let config = ConfigManager::new(dir.clone());
    let node = normalized_add_server(json!({
        "id": "ts-fresh",
        "name": "Tailscale",
        "protocol": "tailscale",
        "tailscaleSettings": {},
    }))
    .unwrap();
    let prepare = || {
        let (result, edit) = config
            .prepare_config_edit(|cfg| append_normalized_server(cfg, &node))
            .unwrap();
        result.unwrap();
        edit
    };
    let stale = prepare().unwrap();
    assert_eq!(config.load_full().unwrap()["servers"], json!([]));
    server_add_core(
        &config,
        json!({"id": "other", "name": "Other", "protocol": "trojan",
               "address": "other.invalid", "port": 443, "password": "pw"}),
    )
    .unwrap();
    assert_eq!(
        config
            .commit_prepared_config_edit(&stale, || true, |_| {})
            .unwrap(),
        None
    );
    let mut current = prepare().unwrap();
    let draft = config
        .bind_provisional_tailscale_edit(&mut current, "ts-fresh", None)
        .unwrap();
    assert!(config
        .commit_prepared_config_edit(&current, || true, |_| {})
        .unwrap()
        .is_some());
    assert_eq!(config.load_full().unwrap()["servers"][1]["id"], "ts-fresh");
    assert!(prepare().is_none());
    let mut corrected = node.clone();
    corrected["name"] = json!("Corrected");
    corrected["tailscaleSettings"]["controlUrl"] = json!("https://headscale.example");
    let (_, edit) = server_update_core(&config, corrected.clone()).unwrap();
    let mut edit = edit.unwrap();
    assert!(config
        .bind_provisional_tailscale_edit(&mut edit, "ts-fresh", Some(&draft))
        .is_some());
    assert!(config
        .commit_prepared_config_edit(&edit, || true, |_| {})
        .unwrap()
        .is_some());
    assert!(draft.load(std::sync::atomic::Ordering::SeqCst));
    config
        .update_deferred_cleanup(|cfg| {
            cfg["mixedPort"] = json!(23456);
            ConfigDecision::Write(())
        })
        .unwrap();
    assert_eq!(config.current().unwrap()["mixedPort"], json!(23456));
    assert!(draft.load(std::sync::atomic::Ordering::SeqCst));
    config
        .update_deferred_cleanup(|cfg| {
            assert!(remove_server_row(cfg, "ts-fresh").is_some());
            ConfigDecision::Write(())
        })
        .unwrap();
    server_add_core(&config, corrected).unwrap();
    assert!(!draft.load(std::sync::atomic::Ordering::SeqCst));
}

#[test]
fn warp_draft_wire_contract_persists_through_the_real_add_command_core() {
    let dir = temp_dir("warp-draft");
    let mgr = ConfigManager::new(dir.clone());
    seed_switch_nodes(&mgr);
    let draft: polaris_mesh::warp::WarpWireGuardDraft = serde_json::from_value(json!({
        "address": "engage.cloudflareclient.com", "port": 2408,
        "private_key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        "peer_public_key": "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=",
        "localAddress": ["172.16.0.2/32", "2606:4700:110:1000::2/128"],
        "reserved": [1, 2, 3],
        "meta": {"deviceId": "device", "accountId": "account", "license": "", "warpPlus": false},
        "warpDevice": {"deviceId": "device", "token": "test-token"}
    }))
    .unwrap();
    // Exact keys consumed by WarpDialog from the serialized IPC draft.
    let wire = serde_json::to_value(draft).unwrap();
    let node = json!({
        "id": "warp-stable", "name": "WARP", "protocol": "wireguard",
        "address": wire["address"], "port": wire["port"],
        "wireguardSettings": {
            "privateKey": wire["privateKey"], "peerPublicKey": wire["peerPublicKey"],
            "localAddress": wire["localAddress"], "reserved": wire["reserved"],
            "warpDevice": wire["warpDevice"], "allowInternet": true
        }
    });
    server_add_core(&mgr, node.clone()).unwrap();
    server_add_core(&mgr, node.clone()).expect("same identity/content retry is idempotent");
    let cfg = ConfigManager::new(dir.clone()).load_full().unwrap();
    assert_eq!(cfg["servers"].as_array().unwrap().len(), 4);
    let persisted = cfg["servers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == "warp-stable")
        .unwrap();
    assert_eq!(persisted, &node);
    assert_eq!(cfg["selectedServerId"], "n-a");
    let typed: UserConfig = serde_json::from_value(cfg).unwrap();
    assert!(typed
        .servers
        .iter()
        .any(|n| n.id == "warp-stable" && n.wireguard_settings.is_some()));
}

#[test]
fn single_add_rejects_invalid_or_conflicting_input_without_changing_config() {
    let dir = temp_dir("add-invalid");
    let mgr = ConfigManager::new(dir.clone());
    seed_switch_nodes(&mgr);
    let before = mgr.load_full().unwrap();
    let disk_before = std::fs::read(mgr.path()).unwrap();
    for node in [
        json!(null),
        json!({"id":"bad","name":"WARP","protocol":"wireguard","address":"engage.cloudflareclient.com","port":2408,
            "wireguardSettings":{"localAddress":["172.16.0.2/32"]}}),
        json!({"id":"bad","name":"WARP","protocol":"wireguard","address":"engage.cloudflareclient.com","port":2408,
            "wireguardSettings":{"privateKey":"key","peerPublicKey":"peer","localAddress":["not-a-cidr"]}}),
        json!({"id":"bad","name":"node","protocol":"trojan","address":"1.2.3.4","port":443,"password":"pw","tlsSettings": "invalid"}),
        json!({"id":"n-a","name":"conflict","protocol":"trojan","address":"1.2.3.4","port":443,"password":"pw"}),
    ] {
        assert!(
            server_add_core(&mgr, node.clone()).is_err(),
            "accepted {node:?}"
        );
        assert_eq!(mgr.load_full().unwrap(), before);
        assert_eq!(std::fs::read(mgr.path()).unwrap(), disk_before);
    }
    server_add_core(&mgr, before["servers"][0].clone()).unwrap();
    assert_eq!(
        std::fs::read(mgr.path()).unwrap(),
        disk_before,
        "idempotent add does not rewrite disk"
    );
}

/// D4 兜底出口的 viable 校验（单删/批删共用）：传入的兜底 id 必须**存活于删除后的 servers**。
/// 回归到「前端传被删节点自身 id」→ 该 id 已不在 servers → 必须落直连哨兵而非把死 id 写回选中。
/// 项2（server:addBulk 返回实际新增数）：核心须返回 `added == 入参 len`（对齐 上游 `added=list.length`），
/// 且节点真落盘。变异牙：回归到硬编码 0（`Ok((cfg, 0))`）→「added==3」断言转红；打断 push/init 落盘 →
/// 重 load 的 servers.len() 断言转红。
#[test]
fn server_add_bulk_core_returns_actual_added_count() {
    let dir = temp_dir("bulk");
    // 3 条可过 sanitize/validate 的 trojan 节点（无 id，addBulk 强制 mint）。
    let nodes = vec![
        json!({"name":"A","protocol":"trojan","address":"1.1.1.1","port":443,"password":"pw"}),
        json!({"name":"B","protocol":"trojan","address":"2.2.2.2","port":443,"password":"pw"}),
        json!({"name":"C","protocol":"trojan","address":"3.3.3.3","port":443,"password":"pw"}),
    ];
    let expected = nodes.len();
    {
        let mgr = ConfigManager::new(dir.clone());
        let (added, edit) = server_add_bulk_core(&mgr, nodes).expect("server_add_bulk_core 应成功");
        assert_eq!(
            added,
            Ok(expected),
            "返回实际新增数（= 入参 len），此前硬编码 0"
        );
        mgr.commit_prepared_config_edit(&edit.unwrap(), || true, |_| {})
            .unwrap();
    }
    // 重 load 自磁盘核实：3 条自建节点存活。
    let cfg = ConfigManager::new(dir.clone()).load_full().unwrap();
    let servers = cfg["servers"].as_array().unwrap();
    assert_eq!(servers.len(), expected, "批量节点全部落盘存活");
    assert!(
        servers
            .iter()
            .all(|s| s["id"].as_str().is_some_and(|i| !i.is_empty())),
        "每个落盘节点带非空 mint id"
    );
}

/// 托盘 MRU 入队（`push_recent_server_id`）：去重插队首 + 上限 3。牙：打断 `retain` 去重 → 重选同一
/// 节点会在列表中重复出现，断言转红；打断 `truncate(3)` → 第 4 项断言转红；打断 `insert(0,..)`
/// （改用 push 到队尾）→ 「最近一次在最前」断言转红。
#[test]
fn push_recent_server_id_dedupes_and_caps_at_three() {
    let mut obj = Map::new();
    push_recent_server_id(&mut obj, "a");
    push_recent_server_id(&mut obj, "b");
    push_recent_server_id(&mut obj, "c");
    assert_eq!(
        obj["recentServerIds"],
        json!(["c", "b", "a"]),
        "最近一次切换的节点在队首"
    );

    // 重选已在历史里的节点（"a"）→ 去重后提到队首，而非重复出现。
    push_recent_server_id(&mut obj, "a");
    assert_eq!(
        obj["recentServerIds"],
        json!(["a", "c", "b"]),
        "重选历史节点 → 去重后提到队首"
    );

    // 第 4 个不同节点 → 最老的一条（"b"）被挤出，上限恒为 3。
    push_recent_server_id(&mut obj, "d");
    assert_eq!(
        obj["recentServerIds"],
        json!(["d", "a", "c"]),
        "上限 3：最老条目被挤出"
    );
}

/// 删节点须把死 id 从 MRU 剔除 —— 否则它永久占住 `truncate(3)` 的一个槽位，
/// 而 `TrayMenu` 反查不到节点即跳过且不回填 ⇒「节点·最近」恒少显示一条。
///
/// 牙：把 `arr.retain(...)` 整条删掉（或把谓词取反）→ 前两个断言转红。
#[test]
fn prune_recent_server_ids_drops_deleted_and_keeps_survivors() {
    // 单删形态：只剔被删的那个，其余保序。
    let mut cfg = json!({ "recentServerIds": ["a", "b", "c"] });
    prune_recent_server_ids(&mut cfg, |id| id == "b");
    assert_eq!(
        cfg["recentServerIds"],
        json!(["a", "c"]),
        "只剔被删 id，其余保序"
    );

    // 批删形态：一次剔多个。
    let mut cfg = json!({ "recentServerIds": ["a", "b", "c"] });
    let removed: std::collections::HashSet<&str> = ["a", "c"].into_iter().collect();
    prune_recent_server_ids(&mut cfg, |id| removed.contains(id));
    assert_eq!(cfg["recentServerIds"], json!(["b"]), "批删一次剔多个");

    // 全删 → 空数组（**不删键**，形状稳定；空数组与缺键对读侧 `?? []` 等价）。
    let mut cfg = json!({ "recentServerIds": ["a"] });
    prune_recent_server_ids(&mut cfg, |_| true);
    assert_eq!(cfg["recentServerIds"], json!([]), "全删 → 空数组而非删键");

    // 存量配置无该键 → 空操作，**不得凭空建键**（否则每次删节点都往 config 里塞一个空数组）。
    let mut cfg = json!({ "servers": [] });
    prune_recent_server_ids(&mut cfg, |_| true);
    assert!(cfg.get("recentServerIds").is_none(), "无该键 → 不凭空建键");

    // 全量保存形态不知道「本次具体删了谁」，按当前 servers 真值裁掉所有死 id，其余保序。
    let mut cfg = json!({
        "servers": [{"id":"a"}, {"id":"c"}],
        "recentServerIds": ["missing", "a", "b", "c"]
    });
    prune_recent_server_ids_to_existing(&mut cfg);
    assert_eq!(cfg["recentServerIds"], json!(["a", "c"]));

    let mut cfg = json!({ "recentServerIds": ["a", "b"] });
    prune_recent_server_ids_to_existing(&mut cfg);
    assert_eq!(
        cfg["recentServerIds"],
        json!(["a", "b"]),
        "servers 缺失 = 节点真值未知，不得当成空集合"
    );
}

/// **调用点守卫**（射程补齐）：上面那条只测纯函数，删掉命令里的**调用**它照样绿 = 门没盖住生产路径。
/// 两个删除命令都持 `State<'_, AppRuntime>`，单测构造不出 Tauri 运行时 ⇒ 改用源码扫描锁调用点，
/// 与 `lib.rs` 既有的 Rust 侧源码扫描守卫同法。
///
/// 牙：删掉 `server_delete` 或 `server_delete_batch` 里任一处
/// `prune_recent_server_ids_to_existing(...)` → 转红。
#[test]
fn both_delete_commands_prune_recent_ids() {
    // 剥注释取材：锚点自检与两条 `prune_…` 正面断言的针都是单行代码文本；本文件的切片器是
    // 手写的 `find` 区间（不经 `guard_scan`），故必须在取材侧净化。
    let src = crate_code("commands/server.rs");
    // 扫描面自检：锚点必须都在，否则函数改名 / 文件漂走会让下面的切片恒空、守卫恒绿。
    for anchor in [
        "pub async fn server_delete(",
        "pub async fn server_delete_batch(",
        "pub async fn server_switch(",
    ] {
        assert!(src.contains(anchor), "锚点消失，守卫已失去判据: {anchor}");
    }

    // 取每个命令的函数体（从其签名到**下一个**命令签名之间）。
    let body_of = |start: &str, end: &str| -> &str {
        let s = src.find(start).expect("起始锚点");
        let e = src[s..].find(end).expect("结束锚点") + s;
        &src[s..e]
    };
    let single = body_of(
        "pub async fn server_delete(",
        "pub async fn server_delete_batch(",
    );
    // D14：`server_get_all`（死 IPC command，D12 已删前端调用点）已退役，`server_delete_batch`
    // 之后紧邻的下一个命令签名改为 `server_switch`。
    let batch = body_of(
        "pub async fn server_delete_batch(",
        "pub async fn server_switch(",
    );

    assert!(
        single.contains("prune_recent_server_ids_to_existing("),
        "server_delete 必须剔除被删节点的 MRU 残留"
    );
    assert!(
        batch.contains("prune_recent_server_ids_to_existing("),
        "server_delete_batch 必须剔除被删节点的 MRU 残留"
    );
    // 反向自检：切片确实各自独立（否则「两段都命中」可能只是因为切成了同一段整文件）。
    assert!(!single.contains("pub async fn server_delete_batch("));
    assert!(!batch.contains("pub async fn server_switch("));
}

#[test]
fn resolve_fallback_selected_requires_surviving_candidate() {
    // 删除已发生：servers 里只剩 keep-1 / keep-2。
    let cfg = json!({ "servers": [{ "id": "keep-1" }, { "id": "keep-2" }] });
    assert_eq!(
        resolve_fallback_selected(&cfg, Some("keep-2")),
        "keep-2",
        "兜底节点存活 → 采用"
    );
    assert_eq!(
        resolve_fallback_selected(&cfg, Some("deleted-1")),
        DIRECT_SERVER_ID,
        "兜底节点已被删（含「传被删节点自身」的旧 bug 形态）→ 落直连哨兵"
    );
    assert_eq!(
        resolve_fallback_selected(&cfg, None),
        DIRECT_SERVER_ID,
        "无兜底候选（删光了）→ 落直连哨兵"
    );
    assert_eq!(
        resolve_fallback_selected(&json!({}), Some("keep-1")),
        DIRECT_SERVER_ID,
        "servers 字段缺失 → 无可校验候选 → 落直连哨兵（不写回未经校验的 id）"
    );
}

// ── Tailcat 客户端密钥对（设计 D5）──
// 向量取自随包核 `resources/linux/sing-box generate tailcat-keypair`（1.15.0-alpha.7，一次性密钥）：
// 同一私钥喂给本实现，公钥必须逐字节等于 sing-box 打印的 PublicKey。
const SING_BOX_TAILCAT_VECTORS: [(&str, &str); 2] = [
    (
        "6FHZ9B+YJrldLRgyXQwnuhJDhPnxUtHoHOq0At8smHQ=",
        "dinJxIQiMsfg+X5vvV6QhuPIaxT4C1Buurk/GDTskCw=",
    ),
    (
        "aHmcg+xCMTDI1u1sVtiBEeOGO+kKXr+I8m8gKGZtm3Q=",
        "SacA1bTwO2c88WnlkNufPAdRjQSdYz+B9jJQUiL+2iA=",
    ),
];

#[test]
fn tailcat_public_key_matches_sing_box_generate() {
    for (private, public) in SING_BOX_TAILCAT_VECTORS {
        let (p, pubkey) = tailcat_keypair_core(Some(private)).expect("合法私钥应能推导");
        assert_eq!(p, private, "推导腿不改写私钥");
        assert_eq!(pubkey, public, "公钥与 sing-box 推导不一致");
    }
}

#[test]
fn tailcat_generated_private_key_is_clamped_and_derivable() {
    let (private, public) = tailcat_keypair_core(None).expect("生成应成功");
    let bytes = decode_tailcat_key(&private).expect("生成的私钥必须是 44 字符标准 base64");
    assert_eq!(
        bytes[0] & 7,
        0,
        "低 3 位须清零（sing-box clampTailcatPrivateKey）"
    );
    assert_eq!(bytes[31] & 0xC0, 0x40, "最高位清零、次高位置 1");
    assert_eq!(
        tailcat_keypair_core(Some(&private)).unwrap().1,
        public,
        "同一私钥两条腿公钥一致"
    );
    let (again, _) = tailcat_keypair_core(Some("  ")).unwrap();
    assert_ne!(again, private, "空白私钥等同未填 ⇒ 生成新私钥");
}

#[test]
fn tailcat_keypair_rejects_malformed_private_key_without_echoing_it() {
    let hex = "e851d9f41f9826b95d2d18325d0c27ba124384f9f152d1e81ceab402df2c9874";
    let url_safe = "6FHZ9B-YJrldLRgyXQwnuhJDhPnxUtHoHOq0At8smHQ=";
    for bad in [
        hex,
        url_safe,
        "6FHZ9B+YJrldLRgyXQwnuhJDhPnxUtHoHOq0At8smHQ",
        "c2hvcnQ=",
    ] {
        let err = tailcat_keypair_core(Some(bad)).expect_err(bad);
        assert!(!err.contains(bad), "错误文案不得回显私钥：{err}");
    }
}

#[test]
fn tailscale_logout_reports_a_leftover_login_core_under_its_own_code() {
    use std::io::ErrorKind;
    assert_eq!(
        tailscale_logout_error_code(ErrorKind::ResourceBusy),
        "TAILSCALE_LOGOUT_STALE_LOGIN_CORE"
    );
    assert_eq!(
        tailscale_logout_error_code(ErrorKind::InvalidInput),
        "TAILSCALE_LOGOUT_INVALID_SERVER_ID"
    );
    assert_eq!(
        tailscale_logout_error_code(ErrorKind::Other),
        "TAILSCALE_LOGOUT_FAILED"
    );
}

// ── 自动选择：选择意图的写入规则 ──────────────────────────────────────────────
//
// 这里只守落盘的规则与被拒的原因。落点往哪落由裁决决定，相关用例在
// `runtime/proxy/tests/hot_switch/auto_select.rs`：那里的裁决是真的、账本读数也是真的。

/// 订阅 `sub` 含 `n-b`、`n-c`，`n-a` 是自建节点；当前出口是 `n-a`。
fn seed_subscription(mgr: &ConfigManager) {
    seed_switch_nodes(mgr);
    let mut cfg = mgr.load_full().unwrap();
    cfg["subscriptions"] = json!([
        { "id": "sub", "name": "S", "url": "https://a.example/x" },
        { "id": "empty", "name": "E", "url": "https://b.example/x" },
    ]);
    cfg["servers"][1]["subscriptionId"] = json!("sub");
    cfg["servers"][2]["subscriptionId"] = json!("sub");
    mgr.save_full(&cfg).unwrap();
}

fn intent_of(cfg: &Value) -> Option<&str> {
    polaris_store::selection_intent_subscription(cfg)
}

/// 裁决没有给出落点（核不在运行时就是这样）。
fn no_target(_: &Value, _: &str) -> Decision {
    Decision::NotEvaluated(Gate::CoreNotRunning)
}

fn enable(mgr: &ConfigManager) {
    auto_select_enable_core(mgr, "sub", None, no_target, |_| Ok(()), || 1).expect("置为自动");
}

/// 用户点任一节点、直连或阻断：意图清回手动，实际出口为所选，两者在同一次写里完成。
/// 盘上留着本版本不认识的意图时同样清掉：用户刚做了一次明确的手动选择。
#[test]
fn a_manual_selection_clears_the_auto_intent_in_the_same_write() {
    for target in ["n-b", "n-a", DIRECT_SERVER_ID, BLOCK_SERVER_ID] {
        let dir = temp_dir("switch-clears-intent");
        let mgr = ConfigManager::new(dir.clone());
        seed_subscription(&mgr);
        enable(&mgr);
        assert_eq!(intent_of(&mgr.load_full().unwrap()), Some("sub"));
        let writes_before = mgr.load_full().unwrap();

        let (saved, _, _, intent_cleared) =
            server_switch_core(&mgr, target, |_| Ok(()), || 2).expect("手动选择");
        assert!(intent_cleared, "{target}");
        assert_eq!(intent_of(&saved), None, "{target}");
        assert_eq!(saved["selectedServerId"], target);
        let persisted = mgr.load_full().unwrap();
        assert_eq!(intent_of(&persisted), None);
        assert_eq!(persisted["selectedServerId"], target);
        assert_ne!(persisted, writes_before);
    }
    let dir = temp_dir("switch-clears-unrecognized-intent");
    let mgr = ConfigManager::new(dir.clone());
    seed_subscription(&mgr);
    let mut cfg = mgr.load_full().unwrap();
    cfg["selectionIntent"] = json!({ "mode": "auto", "scope": "global" });
    mgr.save_full(&cfg).unwrap();
    assert!(polaris_store::selection_intent_unrecognized(
        &mgr.load_full().unwrap()
    ));
    let (saved, _, _, intent_cleared) =
        server_switch_core(&mgr, "n-b", |_| Ok(()), || 2).expect("手动选择");
    assert!(intent_cleared);
    assert!(saved.get("selectionIntent").is_none());
}

/// 被拒的手动选择（节点不存在、网卡不可用）不落盘：意图原样保留。
#[test]
fn a_rejected_manual_selection_leaves_the_intent_alone() {
    let dir = temp_dir("switch-rejected-keeps-intent");
    let mgr = ConfigManager::new(dir.clone());
    seed_subscription(&mgr);
    enable(&mgr);
    let before = mgr.load_full().unwrap();
    assert!(server_switch_core(&mgr, "missing", |_| Ok(()), || 2).is_err());
    assert!(server_switch_core(&mgr, "n-b", |_| Err("down".into()), || 2).is_err());
    assert_eq!(mgr.load_full().unwrap(), before);
    assert_eq!(intent_of(&before), Some("sub"));
}

fn first_placement(target: &'static str) -> impl FnOnce(&Value, &str) -> Decision {
    move |_, _| Decision::Switch {
        target: target.to_string(),
        latency_ms: 80,
        cause: Cause::FirstPlacement,
    }
}

/// 点「自动选择」的落盘规则：裁决没有落点时只写意图、出口不动，也不做候选校验、不取 selector
/// 所有权；裁决给出首次落点时在同一次写里换过去。裁决给的是别的换点原因（当前出口已在订阅内
/// 才会有）时不动出口：点「自动选择」只做首次落点。
#[test]
fn enabling_auto_writes_the_intent_and_places_only_a_first_placement() {
    let dir = temp_dir("auto-enable");
    let mgr = ConfigManager::new(dir.clone());
    seed_subscription(&mgr);

    let (saved, placement) = auto_select_enable_core(
        &mgr,
        "sub",
        None,
        |_, subscription| {
            assert_eq!(subscription, "sub");
            Decision::Hold(Hold::NoCandidates)
        },
        |_| panic!("没有落点就没有候选校验"),
        || panic!("没有落点就不取 selector 所有权"),
    )
    .expect("只写意图");
    assert_eq!(placement, None);
    assert_eq!(intent_of(&saved), Some("sub"));
    assert_eq!(saved["selectedServerId"], "n-a", "出口不动");

    for cause in [Cause::Better, Cause::CurrentFailed, Cause::Requested] {
        let (saved, placement) = auto_select_enable_core(
            &mgr,
            "sub",
            None,
            |_, _| Decision::Switch {
                target: "n-c".to_string(),
                latency_ms: 80,
                cause,
            },
            |_| panic!("不是首次落点就不落点"),
            || panic!("不是首次落点就不取 selector 所有权"),
        )
        .unwrap();
        assert_eq!(placement, None, "{cause:?}");
        assert_eq!(saved["selectedServerId"], "n-a", "{cause:?}");
    }

    let (saved, placement) =
        auto_select_enable_core(&mgr, "sub", None, first_placement("n-c"), |_| Ok(()), || 9)
            .expect("写意图并落点");
    assert_eq!(
        placement,
        Some(Placement {
            from: Some("n-a".to_string()),
            to: "n-c".to_string(),
            latency_ms: 80,
            cause: Cause::FirstPlacement,
            exit_changed: true,
            intent_generation: 9,
        })
    );
    assert_eq!(intent_of(&saved), Some("sub"));
    assert_eq!(saved["selectedServerId"], "n-c");
    assert!(saved.get("recentServerIds").is_none());
    assert_eq!(mgr.load_full().unwrap(), saved);
}

/// 落点过不了选择校验：这次写只带意图，不带改了一半的出口，也不取 selector 所有权。
#[test]
fn a_placement_that_fails_validation_still_writes_the_intent_only() {
    let dir = temp_dir("auto-enable-placement-rejected");
    let mgr = ConfigManager::new(dir.clone());
    seed_subscription(&mgr);
    let (saved, placement) = auto_select_enable_core(
        &mgr,
        "sub",
        None,
        first_placement("n-c"),
        |_| Err("OUTBOUND_INTERFACE_UNAVAILABLE".into()),
        || panic!("被拒的落点不得取得 selector 所有权"),
    )
    .unwrap();
    assert_eq!(placement, None);
    assert_eq!(intent_of(&saved), Some("sub"));
    assert_eq!(saved["selectedServerId"], "n-a");
}

/// 设置意图被拒的各种原因，各带稳定码；被拒时什么都不写，也不问裁决。本平台未开放（iOS）与
/// 总开关关闭先于一切。
#[test]
fn enabling_auto_is_refused_with_a_stable_code_and_writes_nothing() {
    let dir = temp_dir("auto-enable-refused");
    let mgr = ConfigManager::new(dir.clone());
    seed_subscription(&mgr);
    let before = mgr.load_full().unwrap();
    let refused = |subscription: &str, closed: Option<Gate>| {
        auto_select_enable_core(
            &mgr,
            subscription,
            closed,
            |_, _| panic!("被拒时不问裁决"),
            |_| Ok(()),
            || 1,
        )
        .expect_err("应被拒")
    };
    for (error, expected, code) in [
        (
            refused("sub", Some(Gate::PlatformNotOpen)),
            AutoSelectError::PlatformNotOpen,
            "AUTO_SELECT_PLATFORM_NOT_OPEN",
        ),
        (
            refused("sub", Some(Gate::SwitchedOff)),
            AutoSelectError::SwitchedOff,
            "AUTO_SELECT_SWITCHED_OFF",
        ),
        (
            refused("missing", None),
            AutoSelectError::SubscriptionNotFound,
            "AUTO_SELECT_SUBSCRIPTION_NOT_FOUND",
        ),
        (
            refused("empty", None),
            AutoSelectError::SubscriptionEmpty,
            "AUTO_SELECT_SUBSCRIPTION_EMPTY",
        ),
    ] {
        assert_eq!(error, expected);
        assert_eq!(error.code(), code);
        assert_eq!(mgr.load_full().unwrap(), before, "{code}");
    }
    // iOS 已开放意图；拒绝路径仍由上面的注入闸覆盖，前台准入由调度器负责。
    assert_eq!(
        auto_select::closed(
            auto_select::Switches {
                master: true,
                better_leg: true
            },
            polaris_helper_proto::Platform::Ios
        ),
        None
    );
}

/// 「立即切换」的落盘规则：裁决给出落点才换，意图保留；裁决没有落点（不换，或没评估）时拒绝
/// 并带上裁决的原因，不动出口。意图是手动、总开关或平台关着时拒绝且不问裁决。
#[test]
fn switch_now_moves_the_exit_only_to_the_decided_target_and_keeps_the_intent() {
    let dir = temp_dir("auto-switch-now");
    let mgr = ConfigManager::new(dir.clone());
    seed_subscription(&mgr);
    assert_eq!(
        auto_select_switch_now_core(
            &mgr,
            None,
            |_, _| panic!("手动意图下不问裁决"),
            |_| Ok(()),
            || 5
        )
        .unwrap_err(),
        AutoSelectError::NotAuto
    );
    enable(&mgr);
    let before = mgr.load_full().unwrap();
    assert_eq!(
        auto_select_switch_now_core(
            &mgr,
            Some(Gate::PlatformNotOpen),
            |_, _| panic!("被拒时不问裁决"),
            |_| Ok(()),
            || 5
        )
        .unwrap_err(),
        AutoSelectError::PlatformNotOpen
    );
    for (decision, reason) in [
        (Decision::Hold(Hold::Settled), "settled"),
        (Decision::Hold(Hold::NoCandidates), "noCandidates"),
        (
            Decision::Hold(Hold::Pending(auto_select::Lacking::Streak)),
            "challengerPending",
        ),
        (
            Decision::NotEvaluated(Gate::CoreNotRunning),
            "coreNotRunning",
        ),
    ] {
        let error = auto_select_switch_now_core(
            &mgr,
            None,
            |_, subscription| {
                assert_eq!(subscription, "sub");
                decision
            },
            |_| panic!("没有落点就没有候选校验"),
            || panic!("没有落点就不取 selector 所有权"),
        )
        .unwrap_err();
        assert_eq!(error, AutoSelectError::NoTarget(reason));
        assert_eq!(error.code(), "AUTO_SELECT_NO_TARGET");
        assert_eq!(mgr.load_full().unwrap(), before, "{reason}：不动出口");
    }

    let (saved, placement) = auto_select_switch_now_core(
        &mgr,
        None,
        |_, _| Decision::Switch {
            target: "n-b".to_string(),
            latency_ms: 60,
            cause: Cause::Better,
        },
        |_| Ok(()),
        || 5,
    )
    .expect("立即切换");
    assert_eq!(
        (
            placement.to.as_str(),
            placement.cause,
            placement.intent_generation
        ),
        ("n-b", Cause::Better, 5)
    );
    assert_eq!(saved["selectedServerId"], "n-b");
    assert_eq!(
        intent_of(&saved),
        Some("sub"),
        "显式的立即切换不是手动选择：意图保留"
    );
    // 落点过不了选择校验：拒绝，带对应的码，不动出口。
    let error = auto_select_switch_now_core(
        &mgr,
        None,
        first_placement("n-c"),
        |_| Err("down".into()),
        || panic!("被拒的落点不得取得 selector 所有权"),
    )
    .unwrap_err();
    assert_eq!(error.code(), code::OUTBOUND_INTERFACE_UNAVAILABLE);
    assert_eq!(mgr.load_full().unwrap()["selectedServerId"], "n-b");
}

mod batch_source_protection;

#[test]
fn malformed_server_updates_preserve_old_node_and_disk() {
    let dir = temp_dir("invalid-update");
    let mgr = ConfigManager::new(dir.clone());
    seed_switch_nodes(&mgr);
    let before = mgr.load_full().unwrap();
    let disk_before = std::fs::read(mgr.path()).unwrap();
    for field in ["password", "name"] {
        let mut invalid = before["servers"][0].clone();
        invalid[field] = json!("");
        assert!(server_update_core(&mgr, invalid).is_err());
        assert_eq!(mgr.load_full().unwrap(), before);
        assert_eq!(std::fs::read(mgr.path()).unwrap(), disk_before);
    }
    let mut changed = before["servers"][0].clone();
    changed["name"] = json!("Updated");
    let (result, edit) = server_update_core(&mgr, changed).unwrap();
    result.unwrap();
    mgr.commit_prepared_config_edit(&edit.unwrap(), || true, |_| {})
        .unwrap();
    assert_eq!(mgr.load_full().unwrap()["servers"][0]["id"], "n-a");
    assert_eq!(mgr.load_full().unwrap()["servers"][0]["name"], "Updated");
}

#[test]
fn malformed_bulk_import_is_atomic_and_scalar_safe() {
    let dir = temp_dir("invalid-bulk");
    let mgr = ConfigManager::new(dir.clone());
    seed_switch_nodes(&mgr);
    let before = mgr.load_full().unwrap();
    let disk_before = std::fs::read(mgr.path()).unwrap();
    for invalid in [
        json!(7),
        json!(null),
        json!({"name":"bad","protocol":"trojan"}),
    ] {
        assert!(server_add_bulk_core(&mgr, vec![before["servers"][0].clone(), invalid]).is_err());
        assert_eq!(mgr.load_full().unwrap(), before);
        assert_eq!(std::fs::read(mgr.path()).unwrap(), disk_before);
    }
}

#[test]
fn ambiguous_identity_preflight_does_not_register_selector_intent() {
    let mut cfg = json!({"servers":[{"id":"same"},{"id":"same"}],"selectedServerId":"old"});
    let before = cfg.clone();
    let calls = std::cell::Cell::new(0);
    let result = select_in_place(
        &mut cfg,
        "same",
        |_| panic!("must not reach candidate validation"),
        || {
            calls.set(calls.get() + 1);
            1
        },
    );
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("serverIdentityAmbiguous"));
    assert_eq!(calls.get(), 0);
    assert_eq!(cfg, before);
}
