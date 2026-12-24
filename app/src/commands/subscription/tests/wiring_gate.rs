use crate::commands::guard_scan::{match_arm_body, top_level_fn_body};
use crate::test_support::{crate_code, literal_face, method_body, module_files};

/// **只扫生产正文的剥注释面**。
///
/// 「只扫生产」不是洁癖，是本门第一版真踩到的**自指假绿**：签名串本身就写在本模块的源码里，
/// `SRC.find(sig)` 会命中**本模块自己**（尤其当真签名带泛型、与所给字面量不逐字相同时）
/// —— 于是把生产代码整段改坏，断言照样在自己的字符串常量里找到那句话、照样绿。
/// 测试实体现已整体外移到 `commands/subscription/tests/`，`commands/subscription.rs` 全文恒为
/// 生产码，自指在结构上不再可能，故**不再截断**：旧的「截到 `mod wiring_gate` 之前」还附带一个
/// 盲区——锚点之后的生产代码本门扫不到。
///
/// 「剥注释面」（[`crate_code`]）治的是同一个缺陷类的第二条腿：本文件的断言全是**正面**
/// `contains` / `find`，针都是单行代码文本，把被守的那行接线整行注释掉，注释里那份副本就替它
/// 作证。字符串字面量原样保留 —— 本门有多条针本身就是字面量（`"phase": "fetching"` /
/// `"etag"` / `"subscriptionId"`），连字符串一起抹会让它们直接消失。
fn production_code() -> String {
    crate_code("commands/subscription.rs")
}

/// 取顶层项（`fn` / `impl` 块）的源码片段，走**共用**取材器
/// [`crate::commands::guard_scan::top_level_fn_body`]。
///
/// 此前这里是本仓第 5 份手写切片器：`rest.find("\n}")` 封顶、锚点缩进不校验、注释不剥。
/// 三条差别都不是风格问题 ——
/// - 不校验缩进：拿它去切 `impl` 方法会一路切到整个 `impl` 块结束（本仓实测过 98 倍超宽切片，
///   `find` 顺延到别处的同名调用，顺序断言仍然全绿）；
/// - `"\n}"` 而非 `"\n}\n"`：少一个换行的封顶谓词在 `\n})` 之类的收尾上会提前截断；
/// - 找不到闭合时 `map_or(rest.len(), ..)` 静默切到文件尾 = 守卫失去判据却不转红。
///
/// 共用器三条都反过来（缩进必断言、`"\n}\n"` 封顶、找不到就 panic）。
fn fn_body(sig: &str) -> String {
    top_level_fn_body(&production_code(), sig)
}

/// **终态必达**由外壳结构保证，不是靠逐条早退各补一句 emit。
#[test]
fn the_update_shell_cannot_return_without_a_terminal_frame() {
    let admission_shell = fn_body("pub(crate) async fn perform_subscription_update(");
    let shell = fn_body("async fn perform_owned_subscription_update(");
    assert!(
        admission_shell
            .find("subscription_refresh.try_admit(subscription_id)")
            .unwrap()
            < admission_shell
                .find("perform_owned_subscription_update(")
                .unwrap()
    );
    assert!(
        shell.contains("terminal_progress_frame(&result)"),
        "变异锁：删掉终态帧 → 订阅信息栏永远挂在「更新中」，且失败无处可见"
    );
    // Rejected overlap has not started progress and must not terminate the active owner.
    let progress = shell
        .find("let sink:")
        .expect("admitted operation owns progress");

    // Once progress has started, every outcome must reach the owner's terminal frame.
    assert!(
        !shell[progress..].contains("return"),
        "变异锁：往外壳里塞早退 = 重新造出「某些结局不发终态帧」这个原始缺陷"
    );
    // 终态只有一个发射者：内层自己再发一份就会与外壳打架（顺序/内容都无从保证）。
    let inner = fn_body("async fn perform_subscription_update_inner(");
    assert!(
        !inner.contains("terminal_progress_frame"),
        "变异锁：内层自发终态帧 → 一次更新两个终态，前端最后收到哪个取决于代码顺序"
    );
}

/// 起手帧必须排在真正开跑之前（否则「点了没反应」这个原始症状原样保留）。
#[test]
fn fetching_frame_precedes_the_real_work() {
    let shell = fn_body("async fn perform_owned_subscription_update(");
    let emit = shell
        .find("\"phase\": \"fetching\"")
        .expect("变异锁：删掉起手帧 → 前 30s 屏幕上什么都不会变");
    let call = shell
        .find("perform_subscription_update_inner(")
        .expect("内层调用仍在（本断言的锚点）");
    assert!(emit < call, "起手帧必须在内层开跑之前发出");
}

#[test]
fn forced_proxy_policy_is_checked_before_fetching() {
    let body = fn_body("async fn perform_subscription_update_inner(");
    let guard = body
        .find("proxy_policy_is_forced(&cfg)")
        .expect("变异锁：删掉强制经代理闸门 → 显式 policy=proxy 时静默明文直连拉订阅");
    let fetch = body
        .find("fetch_parse_resolve(")
        .expect("拉取腿仍在（本断言的锚点）");
    assert!(
        guard < fetch,
        "闸门必须在拉取**之前**：拉完再报错，DNS/SNI 已经泄漏出去了"
    );
}

#[test]
fn every_subscription_fetch_uses_the_guarded_dedicated_inbound() {
    let select = fn_body("async fn select_fetch_client(");
    assert!(select.contains("egress.port()"));
    // Forced callers reject on the witness, not on the inbound `follow` may still use without it.
    let refresh = fn_body("async fn perform_subscription_update_inner(");
    assert!(refresh.contains("if egress.is_none() && forced_at_start {"));
    assert!(crate_code("commands/subscription/create.rs")
        .contains("if forced_proxy && egress.is_none() {"));
    assert!(
        select.contains("want_proxy && route_uses_proxy_d")
            && select.contains("state.proxy().subscription_egress().await"),
        "端口存在不等于实际经代理：D 的判据与运行核见证缺一不可"
    );
    assert!(
        !select.contains("st.update_in_port"),
        "preview/update/create 共用选择器不得退回图标使用的共享 update-in"
    );

    let witness = method_body(
        &crate_code("runtime/proxy/runtime_config.rs"),
        "fn subscription_egress_now(",
    );
    assert!(
        witness.contains("port: status.subscription_update_in_port,"),
        "见证与 token 必须跟踪订阅专用入口的端口，不得换成通用更新入口"
    );

    let create = crate_code("commands/subscription/create.rs");
    // D's route judgment moved from the selector to its callers; every caller must still feed it.
    let feeds_d = |code: &str| {
        let calls: Vec<String> = code
            .match_indices("select_fetch_client(")
            .filter(|(at, _)| !code[..*at].ends_with("fn "))
            .map(|(at, _)| code[at..].lines().take(3).collect())
            .collect();
        !calls.is_empty()
            && calls.iter().all(|call| {
                call.contains("backend_subscription_route_uses_proxy(&")
                    || call.contains("fetch_inputs.route_uses_proxy")
            })
    };
    assert!(feeds_d(&production_code()) && feeds_d(&create));
    assert!(create.contains("route_uses_proxy: backend_subscription_route_uses_proxy(config)"));
    assert!(
        !create.contains("proxy_generation("),
        "提交前复核必须用运行态见证 token，不得退回只看 pid/端口的四元组"
    );
}

/// T5(b)：三条路径拉取中可撤销，拉取后用 token 复核，且复核排在提交之前。
#[test]
fn every_forced_fetch_is_revocable_and_rechecked_before_commit() {
    let create = crate_code("commands/subscription/create.rs");
    let run = top_level_fn_body(&create, "async fn run_create_operation(");
    let revoke = run
        .find("fetch_unless_egress_revoked(")
        .expect("变异锁：创建拉取不可撤销");
    let still = run
        .find("subscription_egress_still(")
        .expect("变异锁：创建提交前不复核 token");
    let commit = run.find("begin_commit(").expect("提交点仍在");
    assert!(revoke < still && still < commit);

    let refresh = fn_body("async fn perform_subscription_update_inner(");
    let revoke = refresh
        .find("fetch_unless_egress_revoked(forced_egress")
        .expect("变异锁：刷新拉取不可撤销");
    let still = refresh
        .find("subscription_egress_still(")
        .expect("变异锁：刷新提交前不复核 token");
    let not_modified = refresh
        .find("refresh_not_modified_metadata(")
        .expect("304 元数据提交仍在");
    let edit = refresh.find("prepare_config_edit(").expect("对账提交仍在");
    assert!(revoke < still && still < not_modified && still < edit);

    let preview = fn_body("pub(crate) async fn preview_native_subscription(");
    let revoke = preview
        .find("fetch_unless_egress_revoked(forced_egress")
        .expect("变异锁：预览拉取不可撤销");
    let still = preview
        .find("subscription_egress_still(")
        .expect("变异锁：预览结果不复核 token");
    let answer = preview.rfind("    result").unwrap();
    assert!(revoke < still && still < answer);

    // Revoked create and preview fetches leave a log line (no URL, node name or IP in it).
    assert!(run.contains("log::warn!(\"订阅创建中止：拉取期间代理出口被改写"));
    assert!(preview.contains("log::warn!(\"订阅预检中止：拉取期间代理出口被改写"));

    // R1-b: the policy is re-read at the commit point, so forcing it mid-fetch also rejects.
    let admits = "forced_policy_admits(cfg, egress_held)";
    assert!(
        refresh[edit..].contains(admits),
        "变异锁：对账提交不复读策略"
    );
    assert!(fn_body("fn refresh_not_modified_metadata(").contains(admits));
    assert!(preview[..answer].contains("refresh_egress_holds(forced_proxy || forced_now,"));
}

#[test]
fn preview_treats_renderer_via_proxy_as_preference_not_effective_fact() {
    let body = fn_body("pub(crate) async fn preview_native_subscription(");
    let load = body
        .find("state.config().load_full()")
        .expect("preview 必须先读取后端配置策略");
    let resolve = body
        .find("want_proxy_for_sub(&cfg, &draft)")
        .expect("preview 必须由后端合并全局 policy 与 draft follow 偏好");
    let select = body
        .find("backend_subscription_route_uses_proxy(&cfg),\n        want_proxy,\n    )")
        .expect("preview 必须让后端配置参与实际 client 选择");
    let forced = body
        .find("forced_proxy && egress.is_none()")
        .expect("preview 强制代理不可用时必须 fail-closed");
    let fetch = body
        .find("preview_core(")
        .expect("preview 真拉取腿仍在（本断言的锚点）");
    assert!(load < resolve && resolve < select && select < forced && forced < fetch);
}

/// T5(a)：会挪动用户出口的写入（selector PUT、clash mode、运行时图发布）都经写栅栏。
///
/// 取材面是 `app/src` 全部生产文件（剔 `tests/`，剥注释、保留字面量）。每个文件里三种调用
/// 的次数逐一登记；新增调用点让登记表对不上即红，逼新写入方在这里说明自己为何安全。
///
/// 经 `ManagementApi` / `RuntimeSelectionApi` trait 对象的调用（热切执行器、登录让位、回滚、
/// 对账、native 包装 selector）不在调用点逐个追来源，而是钉死这两个 trait 在生产里的全部实现：
/// 只有已接栅栏的 `GrpcManagementApi` 和只转发给内层 trait 对象的 `GenerationManagementApi`。
#[test]
fn every_egress_write_passes_the_selector_write_fence() {
    const BEGIN: &str = "SELECTOR_WRITE_FENCE.begin().await";
    // Every egress-moving call site, keyed by file and receiver: a new site, or the same count with
    // a swapped receiver, fails here and must say why it is safe. Why the registered ones are:
    // management_api.rs — inside `GrpcManagementApi`, fenced; hot_switch.rs — trait objects or
    // `GrpcManagementApi`; native_auto.rs — `GrpcManagementApi` and a cfg(test) stub;
    // auto_switch.rs — trait object, probe-graph `proxy-selector` fenced; runtime_config.rs —
    // direct client and graph publication, both fenced; proxy.rs / prerequisite.rs — only the
    // `probe-selector-k` slots; startup.rs — startup self-check before `running`; ts_exit.rs —
    // restores the configured exit node; proxy_carrier.rs — debug + feature verification carrier;
    // Slint dashboard — only local writes enter the fence, on the verified captured transport.
    const WRITES: [&str; 5] = [
        ".select_outbound(",
        ".set_clash_mode(",
        ".select_outbound_on_probe_graph(",
        ".apply_runtime_config(",
        ".set_tailscale_exit_node(",
    ];
    let registered: Vec<(&str, &str, &str)> = vec![
        (
            "native_verification/proxy_carrier.rs",
            ".select_outbound(",
            "client",
        ),
        (
            "native_verification/proxy_carrier.rs",
            ".select_outbound(",
            "client",
        ),
        (
            "native_verification/proxy_carrier.rs",
            ".select_outbound(",
            "client",
        ),
        ("runtime/management_api.rs", ".select_outbound(", "client"),
        ("runtime/management_api.rs", ".set_clash_mode(", "client"),
        ("runtime/proxy.rs", ".select_outbound(", "match client"),
        (
            "runtime/proxy.rs",
            ".select_outbound_on_probe_graph(",
            "generation && scope.client.captured_transport_live() && scope .client",
        ),
        ("runtime/proxy/auto_switch.rs", ".select_outbound(", "api"),
        (
            "runtime/proxy/auto_switch.rs",
            ".select_outbound_on_probe_graph(",
            "match scope .client",
        ),
        (
            "runtime/proxy/auto_switch.rs",
            ".select_outbound_on_probe_graph(",
            "scope .client",
        ),
        (
            "runtime/proxy/hot_switch.rs",
            ".select_outbound(",
            "self.current_api()?",
        ),
        ("runtime/proxy/hot_switch.rs", ".select_outbound(", "api"),
        ("runtime/proxy/hot_switch.rs", ".select_outbound(", "if api"),
        (
            "runtime/proxy/hot_switch.rs",
            ".select_outbound(",
            "self.management_api() .await",
        ),
        ("runtime/proxy/hot_switch.rs", ".set_clash_mode(", "if api"),
        (
            "runtime/proxy/native_auto.rs",
            ".select_outbound(",
            "return sink",
        ),
        ("runtime/proxy/native_auto.rs", ".select_outbound(", "api"),
        ("runtime/proxy/prerequisite.rs", ".select_outbound(", "api"),
        (
            "runtime/proxy/runtime_config.rs",
            ".set_clash_mode(",
            "if dormant_mesh_modes && client",
        ),
        (
            "runtime/proxy/runtime_config.rs",
            ".apply_runtime_config(",
            "client",
        ),
        ("runtime/proxy/startup.rs", ".select_outbound(", "client"),
        ("runtime/proxy/startup.rs", ".set_clash_mode(", "client"),
        (
            "runtime/proxy/ts_exit.rs",
            ".set_tailscale_exit_node(",
            "match client",
        ),
        ("slint_extras/dashboard.rs", ".select_outbound(", "client"),
        ("slint_extras/dashboard.rs", ".set_clash_mode(", "client"),
        (
            "slint_extras/dashboard/management.rs",
            ".select_outbound(",
            "client",
        ),
        (
            "slint_extras/dashboard/management.rs",
            ".set_clash_mode(",
            "client",
        ),
    ];
    // `SingBoxApiClient::connect*` builds a client that can issue any write above. The existing
    // ones are registered; any write made through them is a site above. A new one must show its
    // client cannot move the egress around the fence.
    let registered_connects: Vec<(&str, usize)> = vec![
        ("native_verification/hot_switch.rs", 1),
        ("native_verification/proxy_carrier.rs", 5),
        ("runtime/proxy/management_api.rs", 3),
        ("runtime/proxy/prerequisite.rs", 1),
        ("runtime/proxy/prerequisite/ios_measurement.rs", 1),
        ("runtime/proxy/runtime_config/api_handoff.rs", 1),
        ("runtime/proxy/startup.rs", 2),
        ("runtime/proxy/ts_exit.rs", 1),
        ("runtime/tailscale_login_core.rs", 1),
    ];
    let files: Vec<(String, String)> = module_files("")
        .into_iter()
        .map(|(path, source)| (path, literal_face(&source)))
        .collect();
    let receiver = |code: &str, at: usize| {
        let start = code[..at]
            .rfind([';', '{', '}', '=', ','])
            .map_or(0, |i| i + 1);
        code[start..at]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .trim_start_matches('>')
            .trim()
            .to_owned()
    };
    let mut sites = Vec::new();
    let mut connects = Vec::new();
    for (path, code) in &files {
        for call in WRITES {
            for (at, _) in code.match_indices(call) {
                sites.push((path.clone(), call.to_owned(), receiver(code, at)));
            }
            // UFCS bypasses the receiver registry: `SingBoxApiClient::select_outbound(&c, ..)`.
            let ufcs = format!("::{}", &call[1..]);
            assert!(!code.contains(&ufcs), "{path}：{ufcs} 绕过了调用点登记");
        }
        let count = code.matches("SingBoxApiClient::connect").count();
        if count > 0 {
            connects.push((path.clone(), count));
        }
    }
    let owned = |entries: &[(&str, &str, &str)]| {
        entries
            .iter()
            .map(|(path, call, receiver)| {
                (
                    (*path).to_owned(),
                    (*call).to_owned(),
                    (*receiver).to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(sites, owned(&registered), "出口写入调用点与登记表不符");
    assert_eq!(
        connects,
        registered_connects
            .iter()
            .map(|(path, count)| ((*path).to_owned(), *count))
            .collect::<Vec<_>>(),
        "SingBoxApiClient 构造点与登记表不符"
    );
    let code_of = |rel: &str| {
        files
            .iter()
            .find(|(path, _)| path == rel)
            .map(|(_, code)| code.as_str())
            .unwrap_or_else(|| panic!("{rel} 不在取材面"))
    };
    let lines_from =
        |code: &str, at: usize, n: usize| code[at..].lines().take(n).collect::<String>();
    // A write is fenced when the fence is entered in the same statement block just above it.
    let fenced = |code: &str, call: &str| {
        let at = code
            .find(call)
            .unwrap_or_else(|| panic!("锚点消失: {call}"));
        code[..at]
            .rfind(BEGIN)
            .is_some_and(|begin| !code[begin..at].contains("fn ") && !code[begin..at].contains('}'))
    };

    let api = code_of("runtime/management_api.rs");
    assert!(fenced(api, "client.set_clash_mode(mode)"));
    assert!(fenced(api, "client\n                .select_outbound("));

    // The blocking/authority behavior is tested in the dashboard. These two dispatch arms
    // must use that guard with the fence selected for the local origin only.
    let dashboard = code_of("slint_extras/dashboard.rs");
    let action = top_level_fn_body(dashboard, "async fn run_action(");
    let compact: String = action.split_whitespace().collect();
    assert!(compact.contains(
        "letlocal_egress_fence=authority.source.is_local().then_some(&SELECTOR_WRITE_FENCE);"
    ));
    for (arm, rpc) in [
        (
            "DashboardAction::SelectGroup(group, member) =>",
            "select_outbound(group.clone(),member.clone())",
        ),
        (
            "DashboardAction::SelectMode(mode) =>",
            "set_clash_mode(mode.clone())",
        ),
    ] {
        let arm = match_arm_body(&action, arm, "DashboardAction::");
        let compact: String = arm.split_whitespace().collect();
        assert!(compact.contains(&format!(
            "write_egress_action(local_egress_fence,&current,client.{rpc}"
        )));
    }

    let auto = code_of("runtime/proxy/auto_switch.rs");
    for call in [
        ".select_outbound_on_probe_graph(\"proxy-selector\", &candidate.tag",
        ".select_outbound_on_probe_graph(\"proxy-selector\", &old_tag",
    ] {
        let at = auto
            .find(call)
            .unwrap_or_else(|| panic!("锚点消失: {call}"));
        let begin = auto[..at]
            .rfind(BEGIN)
            .expect("变异锁：探测图上的 proxy-selector 写入未接栅栏");
        // 等到栅栏后还须复核代次。允许中途提前返回，正常写入必须仍在持锁块内。
        let mut depth = 0;
        for ch in auto[begin..at].chars() {
            match ch {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => continue,
            }
            assert!(depth >= 0, "{call} 前已离开持锁块");
        }
    }
    for (path, line) in [
        ("runtime/proxy.rs", "probe-selector-"),
        ("runtime/proxy/prerequisite.rs", "probe-selector-"),
    ] {
        let code = code_of(path);
        let at = code.find(".select_outbound(").unwrap();
        assert!(
            lines_from(code, at, 1).contains(line),
            "{path} 的写入不再只针对测速槽"
        );
    }
    let proxy = code_of("runtime/proxy.rs");
    let at = proxy.find(".select_outbound_on_probe_graph(").unwrap();
    assert!(lines_from(proxy, at, 2).contains("probe-selector-"));

    let runtime_config = code_of("runtime/proxy/runtime_config.rs");
    let at = runtime_config.find("client.set_clash_mode(mode)").unwrap();
    let begin = runtime_config[..at]
        .rfind(BEGIN)
        .expect("变异锁：事务 clash mode 写入未接栅栏");
    assert!(runtime_config[begin..at].lines().count() <= 2);
    let execute = method_body(
        runtime_config,
        "async fn execute_prepared_runtime_candidate(",
    );
    let begin = execute
        .find("let egress_write = SELECTOR_WRITE_FENCE.begin().await;")
        .expect("变异锁：运行时配置事务发布未接栅栏");
    let apply = execute.find(".apply_runtime_config(").unwrap();
    let settle = execute
        .find("settle_runtime_operation_with_physical_verification(")
        .unwrap();
    let release = execute
        .find("drop(egress_write);")
        .expect("事务结算后释放栅栏");
    assert!(begin < apply && apply < settle && settle < release);

    // Trait-object writes: production implementations are exactly the fenced client and the
    // generation wrapper that forwards to another implementation. `ManagementApi` lives in
    // `crates/switch-engine`, so sibling crates are scanned too (their `tests/` excluded).
    let crates_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates");
    let mut crate_files: Vec<(String, String)> = std::fs::read_dir(&crates_dir)
        .expect("crates/ 取材面")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|dir| dir.join("Cargo.toml").is_file() && dir.join("src").is_dir())
        .flat_map(|dir| {
            let name = dir.file_name().unwrap().to_string_lossy().into_owned();
            polaris_source_probe::module_files_in(&dir, "")
                .into_iter()
                .map(move |(path, source)| {
                    (format!("crates/{name}/src/{path}"), literal_face(&source))
                })
        })
        .collect();
    crate_files.sort();
    let impls: Vec<String> = files
        .iter()
        .chain(&crate_files)
        .flat_map(|(path, code)| {
            code.lines()
                .filter(|line| {
                    line.contains("impl")
                        && (line.contains("ManagementApi for")
                            || line.contains("RuntimeSelectionApi for"))
                })
                .map(move |line| format!("{path}: {}", line.trim()))
        })
        .collect();
    assert_eq!(
        impls,
        [
            "runtime/management_api.rs: impl ManagementApi for GrpcManagementApi {",
            "runtime/proxy/hot_switch.rs: impl RuntimeSelectionApi for GrpcManagementApi {",
            "runtime/proxy/hot_switch.rs: impl ManagementApi for GenerationManagementApi<'_> {",
            "runtime/proxy/hot_switch.rs: impl ManagementApi for TestPutSink {",
            "crates/switch-engine/src/executor.rs: impl ManagementApi for MockManagementApi {",
        ]
    );
    let executor = &crate_files
        .iter()
        .find(|(path, _)| path == "crates/switch-engine/src/executor.rs")
        .unwrap()
        .1;
    let mock = executor
        .find("impl ManagementApi for MockManagementApi {")
        .unwrap();
    assert!(
        executor[..mock]
            .lines()
            .rev()
            .take(3)
            .any(|line| line.trim() == "#[cfg(test)]"),
        "MockManagementApi 只能是测试桩"
    );
    let hot = code_of("runtime/proxy/hot_switch.rs");
    let sink = hot.find("impl ManagementApi for TestPutSink {").unwrap();
    assert!(
        hot[..sink]
            .lines()
            .rev()
            .take(2)
            .any(|line| line.trim() == "#[cfg(test)]"),
        "TestPutSink 只能是测试桩"
    );
    // hot_switch.rs:2472 / :3021: both receivers come from the fenced production client.
    assert!(hot.contains("let api = me.management_api().await;"));
    let reconcile = hot.find(".reconcile_persisted_selector_with_api(").unwrap();
    assert!(lines_from(hot, reconcile, 4).contains("&api,"));
    let put = method_body(hot, "async fn put_outbound(");
    assert!(
        put.contains("self.management_api()")
            && put.contains(".select_outbound(selector_tag, member_tag)")
    );
    assert!(code_of("runtime/proxy/management_api.rs")
        .contains("pub(super) async fn management_api(&self) -> GrpcManagementApi {"));
}
