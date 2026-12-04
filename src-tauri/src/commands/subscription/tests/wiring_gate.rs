use crate::commands::guard_scan::top_level_fn_body;
use crate::test_support::crate_code;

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
    let select = fn_body("fn select_fetch_client(");
    assert!(select.contains("st.subscription_update_in_port"));
    assert!(
        select.contains("backend_subscription_route_uses_proxy(cfg)"),
        "端口存在不等于实际经代理：选择器必须消费与 config-engine 路由共源的后端判据"
    );
    assert!(
        !select.contains("st.update_in_port"),
        "preview/update/create 共用选择器不得退回图标使用的共享 update-in"
    );

    let create = crate_code("commands/subscription/create.rs");
    let generation = top_level_fn_body(&create, "fn proxy_generation(");
    assert!(
        generation.contains("status.subscription_update_in_port"),
        "create 提交前的代理世代复核必须跟踪实际使用的订阅专用端口"
    );
}

#[test]
fn preview_treats_renderer_via_proxy_as_preference_not_effective_fact() {
    let body = fn_body("pub async fn subscription_preview(");
    let load = body
        .find("state.config().load_full()")
        .expect("preview 必须先读取后端配置策略");
    let resolve = body
        .find("want_proxy_for_sub(&cfg, &draft)")
        .expect("preview 必须由后端合并全局 policy 与 draft follow 偏好");
    let select = body
        .find("select_fetch_client(state.inner(), &cfg, want_proxy)")
        .expect("preview 必须让后端配置参与实际 client 选择");
    let forced = body
        .find("forced_proxy && !via_effective")
        .expect("preview 强制代理不可用时必须 fail-closed");
    let fetch = body
        .find("preview_core(")
        .expect("preview 真拉取腿仍在（本断言的锚点）");
    assert!(load < resolve && resolve < select && select < forced && forced < fetch);
}
