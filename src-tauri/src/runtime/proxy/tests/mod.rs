pub(crate) mod real_core_cleanup;
use real_core_cleanup::RealCoreCleanupGuard;

use super::core_log::*;
use super::lifecycle::StopClaim;
use super::*;
// B4：`process_supervision` / `recovery` 的域内项不经 façade 再导出（façade 不消费它们，
// 导入即 `unused_imports`），故测试 prelude 直接 glob 这两个 owner 模块。
use super::process_supervision::*;
use super::recovery::*;

/// Windows 上测试结束**自己起的**进程用（模拟核崩溃）。生产没有按 pid 结束进程的原语：清扫认的是
/// 扫描时留住的句柄，这里也经它走。
#[cfg(windows)]
fn send_signal(pid: u32, signal: polaris_core_supervisor::Signal) {
    if let Some(process) = polaris_core_supervisor::scan_running_cores()
        .into_iter()
        .find(|process| process.pid == pid)
    {
        NativeStaleCoreIo.end(&process, signal);
    }
}

/// 🔴 **出口 IP 重探腿与 unlock 失效腿必须成对**——起核 / 停核 / 热切三点，一个都不许漏。
///
/// # 为什么必须是源码扫描，而不是行为测试
///
/// 三个触发点里只有**停核**能在单测里真跑（`stop()` 无核也走 `stop_inner`）；起核与热切都要真起核 +
/// 真管理 API，属真机门。而这条不变式恰恰是本轮真机反馈「IP/延迟需手点」的根因所在：上游的触发表
/// 在 Polaris 侧**整列为空**，宿主（`invalidate_unlock_cache` 三点）明明已就位、只是没人接上去。
///
/// 故守的不是「某次调用发生了」，而是**结构性配对**：凡是判定「出口换了一次」而失效解锁快照的地方，
/// 出口 IP 也必然作废（同一个物理事实的两个下游）。将来有人加第四个触发点，本守卫会逼他对出口 IP 这条
/// 腿做一次显式决定，而不是默默漏掉——那正是这次漏掉的方式。
///
/// # ⚠️ 本守卫的逃逸面（已知取舍，别高估它的射程）
///
/// 判据是**文本邻近**（`WINDOW = 6` 行内出现配对调用），**不是同一执行分支**。因此下面这类写法守卫
/// 照样放行，而真机行为已经错了：
///
/// ```text
/// self.invalidate_unlock_cache();
/// if some_condition {
///     self.schedule_exit_ip_refresh(delay);   // 只在部分分支跑 —— 守卫看不出来
/// }
/// ```
///
/// 同理，两者被塞进不同的 `match` 臂、早退 `return` 之后、或相隔 7 行以上（哪怕逻辑正确）都会让守卫
/// 给出错误答案（前两种假绿，后一种假红）。要真正锁住「同一分支必然成对」得做控制流分析，静态文本扫描
/// 够不着，不在本批范围。本守卫只承诺：**触发点的数目**变了必转红（`KNOWN_TRIGGER_SITES` 写死），逼
/// 改动者对新触发点做一次显式决定。
mod exit_ip_wiring_guard;

mod android_takeover;
mod core_log;
mod exit_proxy_restore;
mod hot_switch;
mod lifecycle;
mod login_fallback;
mod loopback_egress;
mod mesh_route_report;
mod module_boundary;
mod network_monitor;
mod network_profile;
mod platform_contracts;
mod process_supervision;
#[cfg(target_os = "linux")]
pub(crate) use process_supervision::helper_terminal::helper_terminal_exit_fixture;
mod recovery;
mod route_replan;
mod startup;
mod tailnet_rules;
mod ts_exit;
mod unlock_refresh;

// B5 搬运批跟随：`route_replan` / `network_monitor` 的生产项已从 façade 外移，测试侧经
// 各自模块的 prelude glob 取用（façade 只再导出它自己仍在消费的那部分，多余的再导出会
// 变成 `unused_imports`）。
use super::network_monitor::*;
use super::route_replan::*;
use crate::test_support::{crate_file, module_code, repo_file, TestDir};
// B6：`ts_exit` 域的自由项（`ts_exit_became_ready` / `ts_all_running` /
// `log_ts_state_transitions` / `TsExitRecoverGuard`）随生产码搬进 `proxy::ts_exit`，
// 顶部那条 `use super::*;` 只覆盖 façade ⇒ 子模块的 `pub(super)` 项要显式再引一次。
use super::ts_exit::*;
// B7：`hot_switch` / `auto_switch` 域的自由项（`SwitchOutcome` / `Stage1Outcome` /
// `SelectorAttestation` / `ReassertOutcome` / `attest_runtime_selection` / `selected_server_present`
// / `RuntimeSelectionApi` / `TestPutSink` / `AutoHotSwitchOutcome`）随生产码搬进两个子模块，
// 顶部那条 `use super::*;` 只覆盖 façade ⇒ 子模块的 `pub(super)` 项要显式再引一次。
use super::auto_switch::*;
use super::hot_switch::*;
// B8：`lifecycle` 域的自由项（`ProxyLifecycleEvent` 的构造腿 / `sleep_unless_superseded_on`
// / `now_ms`）随生产码搬进 `proxy::lifecycle`，顶部那条 `use super::*;` 只覆盖 façade
// ⇒ 子模块的 `pub(super)` 项要显式再引一次。
use super::lifecycle::*;
// B9：`startup` 域的自由项（内核闸门缓存族 / `HelperGateDecision` / `should_start_via_helper`
// / `with_helper_gate_suppressed` / `TEST_CORE_NOT_INJECTED` / `PeelTarget` 一族 / `StartRetryBudget`
// / `ExitAttestation` 一族 / `server_ids` …）随生产码搬进 `proxy::startup`，顶部那条 `use super::*;`
// 只覆盖 façade ⇒ 子模块的 `pub(super)` 项要显式再引一次。
use super::startup::*;
// 同批的另一半：`TsExitWarning` 一族过去经 façade 的 `use` 被 `use super::*;` 带进测试树，
// B6 把它们的唯一生产消费点搬进 `proxy::ts_exit` 后 façade 不再导入（留着即 unused_imports），
// 故测试树改从定义模块直取。
use crate::runtime::tailscale_status::{
    derive_ts_exit_warning, is_definitive_logged_out, TsExitWarning, TsExitWarningInput,
};
// 出口自证测试用的直连哨兵（与 `is_direct_selection` 同源，勿在测试里另写字面量）。
use polaris_config_engine::user_config::dns_constants::DIRECT_SERVER_ID;
use polaris_system_integration::proxy_ops::ProxyEnableRequest;

/// 串行化 env 改动（cargo test 同进程多线程；env 是进程全局态）。
/// `POLARIS_SINGBOX_PATH` 等进程级 env 的测试串行化锁（模块级共享）：`temp_env_var` 与
/// 「驱动真 start 但用 env 逼 resolve_core_binary 失败」的异步测试**必须共用同一把锁**，否则
/// cargo 默认并行跑测时二者对同一 env var 打架 → 偶发假红/假绿。
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn temp_env_var(key: &str, val: &str, f: impl FnOnce()) {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let old = std::env::var(key).ok();
    // SAFETY 说明：本文件 forbid(unsafe_code)；set_var 在 2021 edition 为 safe fn。
    std::env::set_var(key, val);
    f();
    match old {
        Some(v) => std::env::set_var(key, v),
        None => std::env::remove_var(key),
    }
}

/// [`fresh_test_dir`] 的目录名前缀（清扫器按它认领自己的垃圾，勿改成别的模块也在用的前缀）。
const TEST_DIR_PREFIX: &str = "polaris-proxy-test-";
/// 陈旧临时目录清扫（每个测试进程只跑一次）。
///
/// 为什么需要：本 fixture 的目录靠各测试末尾的 `remove_dir_all` 自清，而 `assert!` 失败会 panic
/// 在那行之前 —— 于是每次红都留一份，跨月累积到四位数（实测某台机 `/tmp` 里 1998 个）。
/// 与其给上百处调用点改成 Drop 守卫（返回类型全变），不如在开跑时把**上一轮的**残留扫掉：
/// 稳态从「无限累积」变成「至多一轮的量」。
///
/// 两道安全闸，缺一不可：① 只删 [`TEST_DIR_PREFIX`] 前缀的**目录**（本 fixture 自己造的名字）；
/// ② 只删 mtime 早于 1 小时的 —— 同机并发跑另一个测试进程时，它的目录还是新的，绝不误删。
/// 全程 best-effort：清扫失败不影响任何测试。
fn sweep_stale_test_dirs() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
            return;
        };
        let cutoff = std::time::SystemTime::now() - Duration::from_secs(3600);
        for e in entries.flatten() {
            if !e.file_name().to_string_lossy().starts_with(TEST_DIR_PREFIX) {
                continue;
            }
            let stale = e
                .metadata()
                .is_ok_and(|m| m.is_dir() && m.modified().is_ok_and(|t| t < cutoff));
            if stale {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    });
}

/// 唯一临时目录（进程 + 纳秒时戳 + 原子序号去重）。首次调用顺带清掉上一轮的残留
///（见 [`sweep_stale_test_dirs`]）。时戳不能单独承担唯一性：并行 runner 的墙钟分辨率可能低于
/// `as_nanos()` 展示精度，两个测试会撞进同一目录并互删夹具。
fn fresh_test_dir() -> TestDir {
    sweep_stale_test_dirs();
    let dir = TestDir::new(TEST_DIR_PREFIX);
    // Runtime fixtures begin after App startup has populated the bundled rules.
    crate::runtime::geo_seed::seed_builtin_rule_sets_into(&dir, "test setup", &Default::default());
    dir
}

pub(in crate::runtime::proxy) struct TestDnsFlushExec;

impl polaris_system_integration::dns_flush::FlushExec for TestDnsFlushExec {
    fn windows_flush(&self, _timeout: std::time::Duration) -> Result<(), String> {
        Ok(())
    }
    fn exec(
        &self,
        cmd: &polaris_system_integration::dns_flush::FlushCommand,
        _timeout: std::time::Duration,
    ) -> Result<polaris_system_integration::exec::CommandOutput, String> {
        // Runtime behavior tests simulate a successful flush; command construction,
        // rejection and failures are covered with injected execs in system-integration.
        Ok(polaris_system_integration::exec::CommandOutput {
            stdout: if cmd.args.iter().any(|arg| arg == "NameHasOwner") {
                "b true\n".into()
            } else {
                String::new()
            },
            stderr: String::new(),
        })
    }
}

/// 系统代理清理收口 mock：只**记录调用次数**，不触碰宿主系统代理（本机硬约束：绝不真跑
/// `networksetup`/`gsettings`/`reg`）。用于验「start 真失败 → controller 真被调」这条组合路径。
struct RecordingClearer {
    calls: Arc<std::sync::atomic::AtomicUsize>,
}
impl SystemProxyClearer for RecordingClearer {
    fn ensure_cleared(&mut self) -> bool {
        self.calls.fetch_add(1, Ordering::SeqCst);
        // mock 无真实 marker → 模拟「无需动作」返回 false（幂等 no-op 的对外可见形态）。
        false
    }
    fn detect_foreign_proxy(&self) -> Option<String> {
        None // 默认无残留；要验提示腿的测试用 `ResidualClearer`。
    }
    fn enable_system_proxy(&mut self, _req: &ProxyEnableRequest) -> Result<(), String> {
        Ok(()) // 本 mock 只验清理腿；启用/恢复腿的记录用 `EnableRecordingClearer`。
    }
    fn recover_from_marker(&mut self) -> Result<bool, String> {
        Ok(false)
    }
}

/// 「检测到别人的系统代理」mock：detect 恒返固定 host:port（不触碰宿主系统）。
struct ResidualClearer {
    found: Option<String>,
}
impl SystemProxyClearer for ResidualClearer {
    fn ensure_cleared(&mut self) -> bool {
        false
    }
    fn detect_foreign_proxy(&self) -> Option<String> {
        self.found.clone()
    }
    fn enable_system_proxy(&mut self, _req: &ProxyEnableRequest) -> Result<(), String> {
        Ok(())
    }
    fn recover_from_marker(&mut self) -> Result<bool, String> {
        Ok(false)
    }
}

/// 启用/恢复侧记录 mock：记录 `enable` 收到的 `req` + `recover_from_marker` 调用次数（不触碰宿主
/// 系统代理，本机硬约束）。用于验「systemProxy start 成功腿 → `enable` 真被调、参数正确」+「启动期
/// → `recover_from_marker` 真被调」这两条**组合路径**（§K7.1：光有函数、光有调用点都不够）。
#[derive(Default)]
struct EnableRecordingClearer {
    enable_reqs: Arc<Mutex<Vec<ProxyEnableRequest>>>,
    recover_calls: Arc<std::sync::atomic::AtomicUsize>,
}
impl SystemProxyClearer for EnableRecordingClearer {
    fn ensure_cleared(&mut self) -> bool {
        false
    }
    fn detect_foreign_proxy(&self) -> Option<String> {
        None
    }
    fn enable_system_proxy(&mut self, req: &ProxyEnableRequest) -> Result<(), String> {
        self.enable_reqs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(req.clone());
        Ok(())
    }
    fn recover_from_marker(&mut self) -> Result<bool, String> {
        self.recover_calls.fetch_add(1, Ordering::SeqCst);
        Ok(true) // 模拟「发现残留 marker 并恢复」→ 方法应回传 true。
    }
}

/// 造一个用临时配置目录的 ProxyRuntime（不起核）。
///
/// 系统代理清理收口器用**真实生产控制器** + 临时目录 marker 路径（无 marker → 门控 1 即返、零系统
/// 调用 → 本机安全）。不预置 config.json —— 首次 `current()` 自会建默认配置。
fn test_runtime_in(dir: PathBuf) -> Arc<ProxyRuntime> {
    // 替身 helper（恒未装）：见 `HelperRuntime::never_installed_for_tests` —— 用 `new` 会让
    // 下面所有 helper 门的绿取决于跑测机器装没装过 Polaris，且装了会真连特权 daemon。
    test_runtime_in_on(dir.clone(), HelperRuntime::never_installed_for_tests(dir))
}

/// 同 [`test_runtime_in`]，但把 helper 的**平台**钉成给定值。
///
/// `ProxyRuntime` 的接管方式判据全部经 `self.helper.platform()` 分流（见
/// `HelperRuntime::with_platform_for_tests` 的头注）；不注入平台，「Android 上接管方式恒 TUN」
/// 这条不变式在本机就只有源码级证据。
pub(crate) fn test_runtime_on(platform: Platform) -> (Arc<ProxyRuntime>, TestDir) {
    let dir = fresh_test_dir();
    let rt = test_runtime_in_on(
        dir.clone(),
        HelperRuntime::with_platform_for_tests(dir.clone(), platform),
    );
    (rt, dir)
}

/// 同 [`test_runtime_on`]，但同时注入 [`SystemProxyClearer`] 替身（决不触碰宿主系统代理）。
pub(super) fn test_runtime_with_clearer_on(
    platform: Platform,
    clearer: Box<dyn SystemProxyClearer>,
) -> (Arc<ProxyRuntime>, TestDir) {
    let dir = fresh_test_dir();
    let config = Arc::new(ConfigManager::new(dir.to_path_buf()));
    let helper = Arc::new(HelperRuntime::with_platform_for_tests(
        dir.to_path_buf(),
        platform,
    ));
    let mesh = Arc::new(MeshRuntime::new(dir.to_path_buf()));
    let rt = Arc::new(ProxyRuntime::new(config, helper, mesh, clearer));
    (rt, dir)
}

fn test_runtime_in_on(dir: PathBuf, helper: HelperRuntime) -> Arc<ProxyRuntime> {
    let config = Arc::new(ConfigManager::new(dir.clone()));
    let helper = Arc::new(helper);
    let mesh = Arc::new(MeshRuntime::new(dir.clone()));
    let clearer: Box<dyn SystemProxyClearer> =
        Box::new(polaris_system_integration::production_proxy_controller(
            dir.join(polaris_system_integration::PROXY_MARKER_FILENAME)
                .to_string_lossy()
                .into_owned(),
        ));
    let rt = Arc::new(ProxyRuntime::new(config, helper, mesh, clearer));
    assert!(rt.metadata_validation_admission.lock().unwrap().is_none());
    // This factory supplies no native core. Metadata calls own their admission fixture;
    // a supplied binary still selects the original native settlement/check path.
    *rt.metadata_validation_admission.lock().unwrap() = Some(Ok(()));
    // 本工厂也没有受保护核目录可对账：经替身 helper 起核的用例关心的是 custody 与协议，
    // 配套闸另有专门的用例（它们把这个桩清掉，走真对账）。
    *rt.selected_core_ready_fixture.lock().unwrap() = Some(Ok(()));
    rt
}

fn test_runtime() -> (Arc<ProxyRuntime>, TestDir) {
    let dir = fresh_test_dir();
    (test_runtime_in(dir.clone()), dir)
}

async fn hold_stop_exit_route_lock(
    runtime: Arc<ProxyRuntime>,
    acquired: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
) {
    // Linux confirms the retired Core's routes under scoped_exit. Other
    // platforms still drain the mesh route writer on Stop.
    #[cfg(target_os = "linux")]
    {
        let _guard = runtime.scoped_exit.lock().await;
        acquired.notify_one();
        release.notified().await;
    }
    #[cfg(not(target_os = "linux"))]
    runtime
        .mesh
        .occupy_exit_route_lock_for_test(acquired, release)
        .await;
}

/// 同 [`test_runtime`]，但收口器换成 [`RecordingClearer`] mock，额外返回其调用计数句柄——
/// 用于断言「失败腿是否真调到了 ensure_cleared」。
pub(crate) fn test_runtime_recording() -> (
    Arc<ProxyRuntime>,
    TestDir,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    let dir = fresh_test_dir();
    let config = Arc::new(ConfigManager::new(dir.clone()));
    let helper = Arc::new(HelperRuntime::never_installed_for_tests(dir.clone()));
    let mesh = Arc::new(MeshRuntime::new(dir.clone()));
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let clearer: Box<dyn SystemProxyClearer> = Box::new(RecordingClearer {
        calls: Arc::clone(&calls),
    });
    (
        Arc::new(ProxyRuntime::new(config, helper, mesh, clearer)),
        dir,
        calls,
    )
}

// ══════════════════════════════════════════════════════════════════════════════
// switch_mode 三腿决策（**生产路径**：全部经 `ProxyRuntime::switch_mode` 入口，
// 不直接调 `decide` / `SwitchExecutor` ——§K7.1 的教训是「两扇门之间的缝才是生产路径」，
// 故这里一律从生产入口打，断言它真的落到了预期的腿上。）
// ══════════════════════════════════════════════════════════════════════════════

/// 造一个 shadowsocks 节点（地址指向 127.0.0.1 的死端口：核只需能**生成 outbound**，不需真连）。
fn ss_node(id: &str, name: &str, port: u16) -> Value {
    serde_json::json!({
        "id": id,
        "name": name,
        "protocol": "shadowsocks",
        "address": "127.0.0.1",
        "port": port,
        "shadowsocksSettings": {
            "method": "aes-128-gcm",
            "password": "polaris-test",
        },
    })
}

/// 同 [`two_node_config`]，但两个节点的地址端口可指定（真机验证要把节点指到**我们自己的**
/// 本地监听器上，从而直接观测核到底拨了谁——比读日志可靠得多，也不依赖全局 logger）。
///
/// **两份 config 之间 `pa`/`pb` 必须保持一致**：节点地址进 norm，改了它 norm 就变 →
/// plan_hot_switch 的前提失败 → 退回重启，热切换测试自我拆台。
fn two_node_config_ports(mixed: u16, selected: &str, pa: u16, pb: u16) -> Value {
    let mut cfg = polaris_store::default_config();
    let obj = cfg.as_object_mut().unwrap();
    obj.insert(
        "servers".into(),
        serde_json::json!([
            ss_node("node-a", "Node A", pa),
            ss_node("node-b", "Node B", pb)
        ]),
    );
    obj.insert("selectedServerId".into(), serde_json::json!(selected));
    obj.insert("proxyMode".into(), serde_json::json!("global"));
    // 安全硬约束：绝不可改成 tun/systemProxy（会破坏工作机网络）。
    obj.insert("proxyModeType".into(), serde_json::json!("manual"));
    obj.insert("mixedPort".into(), serde_json::json!(mixed));
    // Every start/switch/restart snapshot uses the same authenticated management API.
    obj.insert(
        "clashApiSecret".into(),
        serde_json::json!(FIXTURE_MANAGEMENT_SECRET),
    );
    cfg
}

#[test]
fn two_node_fixtures_keep_one_secret_across_selection_and_port_changes() {
    let initial = two_node_config_ports(17890, "node-a", 18001, 18002);
    let switched = two_node_config_ports(17890, "node-b", 18001, 18002);
    let restarted = two_node_config_ports(17891, "node-b", 18001, 18002);
    for config in [initial, switched, restarted] {
        assert_eq!(config["clashApiSecret"], FIXTURE_MANAGEMENT_SECRET);
        assert_eq!(
            config["clashApiSecret"],
            local_only_config(17890)["clashApiSecret"]
        );
        assert_eq!(config["proxyModeType"], "manual");
        assert!(config["servers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|node| node["address"] == "127.0.0.1"));
    }
}

/// 两节点 + 指定选中节点的本地安全配置（节点指向本地死端口，纯决策类测试用）。
fn two_node_config(mixed: u16, selected: &str) -> Value {
    two_node_config_ports(mixed, selected, 18001, 18002)
}

// ── TUN 提权引导门（汇流点 / 原地续起核 / 取消终态 / 非交互抑制）────────────────────────
//
// **本机安全**：以下全部在门内就终止（helper 本机恒未装 → 门必命中；mock 绝不真装、绝不弹框），
// 一律走不到 `generate`/`spawn`/`spawn_core_via_helper` —— 不建 TUN、不碰宿主网络、不起真核。

/// 装 mock 门的运行时 + 门调用计数（`test_runtime` 的门控变体）。
fn test_runtime_gated(
    decision: HelperGateDecision,
) -> (
    Arc<ProxyRuntime>,
    TestDir,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    let (rt, dir) = test_runtime();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    rt.set_error_emitter(Box::new(RecordingErrorEmitter {
        helper_gate_calls: Arc::clone(&calls),
        helper_gate_decision: decision,
        ..Default::default()
    }));
    // 起核首次会扫孤儿核（遍历 /proc）——本测与之无关，闸门直接置位跳过。
    rt.stale_sweep_disabled.store(true, Ordering::SeqCst);
    (rt, dir, calls)
}

/// 「helper 已装」的状态快照（`upgradeable` 由入参决定），供 `test_runtime_installed_helper` 注入。
///
/// **本机造不出这一格**：`never_installed_for_tests` 的 `SysOps` 替身恒报未装，而换成真
/// `StdSysOps` 就是让单测去读宿主真实安装态、并连特权 daemon 的 socket。故钉快照。
fn installed_helper_status(upgradeable: bool) -> crate::runtime::helper::HelperStatusSnapshot {
    use polaris_helper_proto::proto_version::{BASELINE, CURRENT};
    crate::runtime::helper::HelperStatusSnapshot {
        supported: true,
        installed: true,
        ready: true,
        upgradeable,
        version: Some(if upgradeable { BASELINE - 1 } else { CURRENT }),
        expected_protocol_version: CURRENT,
        helper_build_id: upgradeable.then(|| "stale-build".to_owned()),
        expected_build_id: polaris_helper_proto::build_identity::current().to_owned(),
        ..Default::default()
    }
}

/// helper **已装**的运行时 + 「可升级提示」弹出次数句柄（`test_runtime_gated` 的已装变体）。
///
/// `upgrade_choice` = mock 里用户按的那个键（`true` = 升级并继续）。生产实现在 `true` 支里会真去
/// `install()`，故 mock 是本测唯一能安全表达「用户点了升级」的地方 —— 它只计数、绝不装。
fn test_runtime_installed_helper(
    upgradeable: bool,
    upgrade_choice: bool,
) -> (
    Arc<ProxyRuntime>,
    TestDir,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    let dir = fresh_test_dir();
    let config = Arc::new(ConfigManager::new(dir.clone()));
    let helper = Arc::new(HelperRuntime::with_forced_status_for_tests(
        dir.clone(),
        installed_helper_status(upgradeable),
    ));
    let mesh = Arc::new(MeshRuntime::new(dir.clone()));
    // 收口器与 `test_runtime_in` 逐字同源（marker 文件驱动，不碰宿主代理设置）。
    let clearer: Box<dyn SystemProxyClearer> =
        Box::new(polaris_system_integration::production_proxy_controller(
            dir.join(polaris_system_integration::PROXY_MARKER_FILENAME)
                .to_string_lossy()
                .into_owned(),
        ));
    let rt = Arc::new(ProxyRuntime::new(config, helper, mesh, clearer));
    let prompts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    rt.set_error_emitter(Box::new(RecordingErrorEmitter {
        helper_upgrade_prompts: Arc::clone(&prompts),
        helper_upgrade_choice: upgrade_choice,
        ..Default::default()
    }));
    rt.stale_sweep_disabled.store(true, Ordering::SeqCst);
    (rt, dir, prompts)
}

/// TUN 配置（门必命中：本机 helper 恒未装）。
fn tun_config() -> Value {
    let mut c = two_node_config(7891, "node-a");
    c["proxyModeType"] = Value::String("tun".into());
    c
}

/// 把状态直接置为「运行中」（不起真核）——测 apply_pending 的判定分支用。
fn mark_running(rt: &ProxyRuntime) {
    *rt.status.write().unwrap() = ProxyStatus {
        running: true,
        pid: 424242,
        start_time: Some(now_ms()),
        mixed_port: 7890,
        clash_api_port: 19090,
        ..ProxyStatus::default()
    };
}

/// Schema-valid, non-gateway configuration that fails the existing raw Auto
/// invariant inside start_inner, after admission but before any product spawn.
/// Duplicate pins deliberately exercise an un-coded validation failure; no host
/// capability is mocked and no early gateway/identity gate is bypassed.
pub(super) fn post_admission_failure_config() -> Value {
    let pin = serde_json::json!({"target":{"scope":"global"},"serverId":"fixture"});
    serde_json::json!({"servers":[],"autoSelectPins":[pin.clone(),pin]})
}

#[test]
fn lifecycle_failure_fixture_passes_schema_and_gateway_but_fails_raw_validation() {
    let config = post_admission_failure_config();
    assert!(
        serde_json::from_value::<polaris_config_engine::user_config::UserConfig>(config.clone())
            .is_ok()
    );
    assert!(polaris_store::auto_select::validate_raw(&config).is_err());
    for platform in ["linux", "darwin", "win32"] {
        assert_eq!(
            super::lan_gateway::check_user_config(&config, platform),
            Ok(())
        );
    }
}

/// Business-only validator dependency. No Prepared, native command or credential
/// can be obtained from this per-runtime fixture; the real factory stays strict.
type BusinessConfigCheck = dyn Fn(&std::path::Path) -> Result<polaris_core_supervisor::ConfigCheckVerdict, String>
    + Send
    + Sync;
pub(super) struct BusinessKernelCheckFixture {
    binary: PathBuf,
    check: Arc<BusinessConfigCheck>,
}
impl ProxyRuntime {
    #[cfg(desktop)]
    pub(super) fn has_business_kernel_check_fixture(&self, binary: &std::path::Path) -> bool {
        self.business_kernel_check_fixture
            .lock()
            .ok()
            .is_some_and(|fixture| {
                fixture
                    .as_ref()
                    .is_some_and(|fixture| fixture.binary == binary)
            })
    }
    pub(super) fn business_kernel_check_result(
        &self,
        binary: &std::path::Path,
        config: &std::path::Path,
    ) -> Option<Result<polaris_core_supervisor::ConfigCheckVerdict, String>> {
        let check = self
            .business_kernel_check_fixture
            .lock()
            .ok()?
            .as_ref()
            .filter(|fixture| fixture.binary == binary)
            .map(|fixture| Arc::clone(&fixture.check))?;
        Some(check(config))
    }
}
#[cfg(unix)]
fn install_business_kernel_checker(
    rt: &ProxyRuntime,
    binary: &std::path::Path,
    check: impl Fn(&std::path::Path) -> Result<polaris_core_supervisor::ConfigCheckVerdict, String>
        + Send
        + Sync
        + 'static,
) {
    *rt.business_kernel_check_fixture.lock().unwrap() = Some(BusinessKernelCheckFixture {
        binary: binary.to_owned(),
        check: Arc::new(move |config| {
            // Consume the exact generated file supplied by the production
            // orchestration; a missing/wrong input is not a mock success.
            let bytes = std::fs::read(config).map_err(|e| e.to_string())?;
            let value: serde_json::Value =
                serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            if !value
                .get("outbounds")
                .is_some_and(serde_json::Value::is_array)
            {
                return Err("business checker requires the actual generated configuration".into());
            }
            check(config)
        }),
    });
}
#[cfg(unix)]
fn install_counting_business_checker(
    rt: &ProxyRuntime,
    binary: &std::path::Path,
    counter: &std::path::Path,
) {
    let counter = counter.to_owned();
    install_business_kernel_checker(rt, binary, move |_| {
        let count = std::fs::read_to_string(&counter)
            .ok()
            .map(|s| s.trim().parse::<u64>().unwrap())
            .unwrap_or(0);
        std::fs::write(&counter, format!("{}\n", count + 1)).map_err(|e| e.to_string())?;
        Ok(polaris_core_supervisor::ConfigCheckVerdict::Accepted)
    });
}

/// Run-only lifecycle stand-in. Check/peeling outcomes come from the explicit
/// per-runtime business checker; actual admitted check custody is exercised in
/// supervisor's crate-private fixture tests, never by admitting this script.
#[cfg(unix)]
fn write_fake_core(
    rt: &ProxyRuntime,
    dir: &std::path::Path,
    name: &str,
    run_body: &str,
) -> PathBuf {
    let p = dir.join(name);
    crate::test_support::write_executable_stand_in(&p, format!("#!/bin/sh\n{run_body}\n"));
    install_business_kernel_checker(rt, &p, |_| {
        Ok(polaris_core_supervisor::ConfigCheckVerdict::Accepted)
    });
    p
}

/// 假核（**立刻死**）：spawn 得起来、起来就退 → 就绪门判 Dead → `kill_core` → 退避重试。
/// ＝真机 FATAL 循环的形状（把「跑 9s 后 FATAL」压成「立刻 FATAL」），不碰宿主网络。
#[cfg(unix)]
fn write_fake_dying_core(rt: &ProxyRuntime, dir: &std::path::Path) -> PathBuf {
    write_fake_core(rt, dir, "fake-dying-sing-box", "exit 1")
}

/// 按**完整命令行**数在跑的假核实例数（`pgrep -f <唯一临时路径>`）。
///
/// 比「记一个 pid 再验它死没死」强的地方：**新** spawn 出来的孤儿也算得到。让位腿若不 return 而是
/// 继续重试、且 spawn 临界区的世代判定被打断，多出来的那个核正是这样一个新 pid —— 只盯旧 pid 的
/// 断言会漏判（这条是变异实测补上的：只验旧 pid 时「continue 而非 return」能活下来）。
#[cfg(unix)]
fn fake_core_proc_count(path: &std::path::Path) -> usize {
    std::process::Command::new("pgrep")
        .args(["-f", &path.to_string_lossy()])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).lines().count())
        .unwrap_or(0)
}

/// 假核（**活着但永不就绪**）：占住进程不退、绝不 bind 管理口 → 就绪门一直轮询。
/// 用来验「取消发生在就绪等待期」时接管方是否真把它收割了（孤儿门要有真进程才有牙）。
#[cfg(unix)]
fn write_fake_hanging_core(rt: &ProxyRuntime, dir: &std::path::Path) -> PathBuf {
    // exec：让 sleep 顶替 shell 成为受管 pid，SIGTERM 直达（否则杀的是 shell、sleep 变孤儿）。
    write_fake_core(rt, dir, "fake-hanging-sing-box", "exec sleep 60")
}

// ══════════════════════════════════════════════════════════════════════════════
// 真机验证（**非 CI 门**）
//
// §K7 教训：「夹具缺失就 return 的门 = 没有门」。故此处不写「env 没设就静默 return」的假门——
// 而是 `#[ignore]`：CI 里它显式显示为 ignored（不冒充通过），由人显式跑：
//   POLARIS_SINGBOX_PATH=<某个可用的 sing-box 二进制路径> \
//     cargo test -p polaris --bin polaris -- --ignored --nocapture
// 前置缺失时**panic 报错**，不跳过。
//
// 安全硬约束：config 恒 `proxyModeType: manual` + 全局直连 + 仅 127.0.0.1 监听
//   → 不接管系统网络、无 TUN、无系统代理。**绝不可改成 tun/systemProxy**（会破坏宿主网络）。
// ══════════════════════════════════════════════════════════════════════════════

fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// 真机验证用最小 config：manual 模式 + 全局直连 + 仅本地混合入站。
// Shared by the proxy and stats real-core fixtures; never compiled into production.
pub(in crate::runtime) const FIXTURE_MANAGEMENT_SECRET: &str = "fixture-management-secret";

pub(in crate::runtime) fn local_only_config(mixed: u16) -> Value {
    serde_json::json!({
        "servers": [],
        "selectedServerId": "__direct__", // DIRECT_SERVER_ID：全局直连，无真实节点
        "proxyMode": "direct",
        "proxyModeType": "manual",        // 安全：不接管系统代理、不建 TUN
        "mixedPort": mixed,
        "clashApiSecret": FIXTURE_MANAGEMENT_SECRET,
    })
}

fn candidate_real_core_selection(
    mode: Option<&std::ffi::OsStr>,
    path_override: Option<&std::ffi::OsStr>,
) -> Result<bool, &'static str> {
    match mode {
        None => Ok(false),
        Some(value) if value == "1" && path_override.is_none() => Ok(true),
        Some(_) => Err("candidate real-core tests require explicit mode and no path override"),
    }
}

#[test]
fn candidate_real_core_selection_rejects_wrong_mode_and_any_override() {
    use std::ffi::OsStr;
    assert_eq!(candidate_real_core_selection(None, None), Ok(false));
    assert_eq!(
        candidate_real_core_selection(None, Some(OsStr::new("fixture"))),
        Ok(false)
    );
    assert_eq!(
        candidate_real_core_selection(Some(OsStr::new("1")), None),
        Ok(true)
    );
    for invalid in ["", "0", "true"] {
        assert!(candidate_real_core_selection(Some(OsStr::new(invalid)), None).is_err());
    }
    for path in ["", "original-candidate", "other-core"] {
        assert!(
            candidate_real_core_selection(Some(OsStr::new("1")), Some(OsStr::new(path))).is_err()
        );
    }
}

fn committed_real_core_default(manifest: &Value, contract_bytes: &str) -> bool {
    let Some(selection) = manifest.get("desktopRelease") else {
        return false;
    };
    let contract: Value = serde_json::from_str(contract_bytes).expect("committed release contract");
    if contract["schema"] != "polaris-upstream-native-release-consumer-v1" {
        return false;
    }
    // Full contract/installation validation belongs to build.rs and the normal
    // compiled carrier resolver. This selector binds the same original bytes.
    assert_eq!(
        selection["contractPath"],
        "scripts/desktop-core/release-contract.json"
    );
    assert_eq!(
        selection["contractSha256"],
        polaris_updater::sha256_hex(contract_bytes.as_bytes())
    );
    true
}

#[test]
fn committed_real_core_default_requires_exact_upstream_bytes() {
    let contract = r#"{"schema":"polaris-upstream-native-release-consumer-v1"}"#;
    let mut manifest = serde_json::json!({"desktopRelease": {
        "contractPath": "scripts/desktop-core/release-contract.json",
        "contractSha256": polaris_updater::sha256_hex(contract.as_bytes())
    }});
    assert!(committed_real_core_default(&manifest, contract));
    assert!(!committed_real_core_default(
        &manifest,
        r#"{"schema":"polaris-box-release-consumer-contract-v1"}"#
    ));
    assert!(!committed_real_core_default(
        &serde_json::json!({}),
        contract
    ));
    manifest["desktopRelease"]["contractSha256"] = "wrong".into();
    assert!(std::panic::catch_unwind(|| committed_real_core_default(&manifest, contract)).is_err());
}

pub(crate) fn require_core() -> PathBuf {
    let manifest = serde_json::from_str::<Value>(&crate_file("core-manifest.json"))
        .expect("committed core selection");
    let committed_default = committed_real_core_default(
        &manifest,
        &repo_file("scripts/desktop-core/release-contract.json"),
    );
    let selected = committed_default.then_some(std::ffi::OsStr::new("1"));
    let candidate = candidate_real_core_selection(
        selected,
        std::env::var_os("POLARIS_SINGBOX_PATH").as_deref(),
    )
    .expect("invalid real-core test selection");
    if candidate {
        // Run the same compiled carrier resolver/content verifier as normal App
        // selection, then use the existing per-instance test spawn admission.
        // No global test fallback is enabled and no runtime path is injected by env.
        let path = resolve_core_binary().expect("compiled candidate carrier must resolve");
        let platform = crate::runtime::core_identity::current_platform().unwrap();
        // The normal resolver has already verified this compiled carrier's
        // content. Bind the fixture assertion to the same compiled directory
        // selector, including LocalDevelopment; no environment path grants Run.
        let formal_dirs = super::platform_contracts::core_platform_dirs(
            std::env::consts::OS,
            std::env::consts::ARCH,
        );
        let compiled_dirs = crate::runtime::core_identity::selected_payload_dirs(&formal_dirs)
            .expect("compiled test carrier directories");
        let directory = if polaris_core_supervisor::selected_core::selection_lane()
            == polaris_core_supervisor::selected_core::SelectionLane::LocalDevelopment
        {
            assert_eq!(compiled_dirs.len(), 1, "one compiled Local carrier");
            compiled_dirs[0].clone()
        } else {
            let expected = platform.to_owned();
            assert!(
                compiled_dirs.contains(&expected),
                "compiled Formal/native carrier differs"
            );
            expected
        };
        let expected = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../resources")
            .join(directory)
            .join(if platform == "win" {
                "sing-box.exe"
            } else {
                "sing-box"
            });
        assert_eq!(
            path, expected,
            "candidate lifecycle must use the compiled carrier"
        );
        println!(
            "[candidate bundled core] path={} core_id={} source={}",
            path.display(),
            crate::runtime::core_identity::selected_id(platform)
                .unwrap()
                .as_str(),
            crate::runtime::core_identity::selected_source_commit(platform).unwrap()
        );
        return path;
    }
    let path = PathBuf::from(std::env::var("POLARIS_SINGBOX_PATH").expect(
        "真机验证需 POLARIS_SINGBOX_PATH 指向真实 sing-box 二进制（前置缺失即失败，不静默跳过）",
    ));
    assert!(
        path.is_file(),
        "POLARIS_SINGBOX_PATH 必须指向真实文件，实得 {}",
        path.display()
    );
    path
}

/// Candidate tests resolve the compiled carrier; historical opt-in tests retain
/// their explicit path override. Both keep the existing per-instance spawn gate.
/// Retain the same cleanup owner across carrier preflight and the whole test.
/// A preflight unwind still fences this actual empty runtime before teardown.
fn real_core_runtime() -> (Arc<ProxyRuntime>, TestDir, PathBuf, RealCoreCleanupGuard) {
    let (rt, dir) = test_runtime();
    let cleanup = RealCoreCleanupGuard::new(&rt);
    let core = require_core();
    rt.inject_real_core_for_test(core.clone());
    (rt, dir, core, cleanup)
}

async fn lock_real_core_tests() -> tokio::sync::MutexGuard<'static, ()> {
    crate::runtime::REAL_CORE_TEST_LOCK.lock().await
}

// Both observers fail the test on unavailable or malformed OS evidence. Windows
// uses native process handles/snapshots; no POSIX tools or runtime status claims.
mod process_observation;
use process_observation::{ps_alive, singbox_proc_count};

/// 等 pid 变化（去抖重启 ~1.5s + 起核就绪）。返回新 pid（超时返 None）。
async fn wait_pid_change(rt: &Arc<ProxyRuntime>, old_pid: u32, secs: u64) -> Option<u32> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    while tokio::time::Instant::now() < deadline {
        let s = rt.status();
        if s.running && s.pid != 0 && s.pid != old_pid {
            return Some(s.pid);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    None
}

// ══════════════════════════════════════════════════════════════════════════════
// 崩溃自愈 + stale-core 清扫 真机验证（**非 CI 门**，本任务核心 gate）
//
// 安全硬约束：全程 manual + 全局直连 + 仅 127.0.0.1 监听 → 不接管系统网络、无 TUN、无系统代理。
// 只杀「自己起的核」：崩溃自愈重启自管句柄；stale 清扫按本 app 二进制路径精确判定。
// ══════════════════════════════════════════════════════════════════════════════

/// 最小合法 sing-box config（裸核直起用）：仅 127.0.0.1 混合入站 + direct 出站，绝不触碰宿主网络。
fn write_bare_singbox_config(path: &std::path::Path, mixed: u16) {
    let cfg = serde_json::json!({
        "log": { "disabled": true },
        "inbounds": [{ "type": "mixed", "listen": "127.0.0.1", "listen_port": mixed }],
        "outbounds": [{ "type": "direct" }]
    });
    std::fs::write(path, serde_json::to_string_pretty(&cfg).unwrap()).expect("写裸核 config");
}

// ══════════════════════════════════════════════════════════════════════════════
// event:proxyError 发射（此前通道两端全死：定义了、全仓零 emit）
// ══════════════════════════════════════════════════════════════════════════════

/// 发射记录：`(message, errorCode)` 逐条。
type ErrorEvents = Arc<Mutex<Vec<(String, String)>>>;

/// 非法节点发射记录：每次 emit 一帧（`Vec<InvalidNode>`）。**逐帧存而非扁平化**——
/// 「发了空数组」与「压根没发」是两个不同事实（前者清标灰，后者是 bug），扁平化会把二者抹平成同一个空。
type InvalidNodeFrames = Arc<Mutex<Vec<Vec<InvalidNode>>>>;

/// 系统代理残留发射记录：每次 emit 一条 proxy 串。
type ResidualEvents = Arc<Mutex<Vec<String>>>;

/// TS 状态发射记录：每次 emit 一条 `TailscaleStatusEvent`（逐 endpoint）。
type TsStatusEvents = Arc<Mutex<Vec<TailscaleStatusEvent>>>;

/// 企业 VPN 两条 rc.2 状态流的发射记录。
type OpenConnectStatusEvents = Arc<Mutex<Vec<OpenConnectStatusEvent>>>;
type OpenVpnStatusEvents = Arc<Mutex<Vec<OpenVpnStatusEvent>>>;

/// A4 让位态变发射记录：每次 emit 一条 `(engaged, serverName?)`。
type MeshLoginFallbackEvents = Arc<Mutex<Vec<(bool, Option<String>)>>>;

/// C3 自动换节点发射记录：每次 emit 一条 payload。
type AutoNodeSwitchedEvents = Arc<Mutex<Vec<AutoNodeSwitchedPayload>>>;

/// unlock 缓存失效发射记录：每次 invalidate 一条 `(running, exitBlocked)`。
type UnlockInvalidations = Arc<Mutex<Vec<(bool, bool)>>>;

/// R2 待应用差集 PUSH 发射记录：每次 emit 一条 `PendingChangesSummary`。
type PendingChangesEvents = Arc<Mutex<Vec<PendingChangesSummary>>>;

/// runtime 生命周期结局发射记录：每次 emit 一条 `ProxyLifecycleEvent`。
/// **逐帧存**（同 `InvalidNodeFrames` 的理由）：「发了 failed」与「压根没发」是两个不同事实。
type LifecycleEvents = Arc<Mutex<Vec<ProxyLifecycleEvent>>>;

/// 出口 IP 重探排程记录：每次排程一条 `running`（起核/热切=true，停核=false）。
type ExitIpRefreshes = Arc<Mutex<Vec<bool>>>;

/// OS 网络变化触发的恢复探测次数。
type NetworkRecoveryRefreshes = Arc<std::sync::atomic::AtomicUsize>;

/// R2 出口无效终态记录：每次 `mark_exit_blocked` 一条 `ProxyExitBlock` 原因串。
type ExitBlockedMarks = Arc<Mutex<Vec<String>>>;

/// 发射记录 mock（不碰 Tauri：`AppHandle` 本机无从构造，且发事件不该是测不了的死角）。
#[derive(Default)]
struct RecordingErrorEmitter {
    events: ErrorEvents,
    error_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    coex_hook: Option<Arc<dyn Fn(Value) + Send + Sync>>,
    invalid_frames: InvalidNodeFrames,
    residual: ResidualEvents,
    ts_status: TsStatusEvents,
    openconnect_status: OpenConnectStatusEvents,
    openvpn_status: OpenVpnStatusEvents,
    mesh_login_fallback: MeshLoginFallbackEvents,
    auto_node_switched: AutoNodeSwitchedEvents,
    auto_select_status: Arc<Mutex<Vec<Value>>>,
    config_changed: Arc<std::sync::atomic::AtomicUsize>,
    unlock_invalidations: UnlockInvalidations,
    unlock_invalidation_hook: Option<Arc<dyn Fn(bool) + Send + Sync>>,
    exit_ip_refreshes: ExitIpRefreshes,
    network_recovery_refreshes: NetworkRecoveryRefreshes,
    exit_blocked_marks: ExitBlockedMarks,
    pending_changes: PendingChangesEvents,
    lifecycle: LifecycleEvents,
    /// 网络场景命中态变更信号次数。
    network_match_changed: Arc<std::sync::atomic::AtomicUsize>,
    network_availability: Arc<Mutex<Vec<bool>>>,
    /// 预置的隐私模式活态（生产侧读 `commands::config` 的进程状态机；mock 直接回放）。
    privacy_mode: bool,
    /// 门被调用的次数（`0` = 这条入口**根本没经过门** → 变异「某入口绕过门」立刻转红）。
    helper_gate_calls: Arc<std::sync::atomic::AtomicUsize>,
    helper_gate_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    /// 预置的用户决策。`Default` 为 `Abort`（见 `prompt_helper_gate` 注释）。
    helper_gate_decision: HelperGateDecision,
    /// 「helper 可升级」提示被弹出的次数。`0` = 这条腿**根本没跑**；`>1` = 一次性闸门失效
    /// （每次 TUN 起核弹一遍原生模态，比它要修的缺陷坏得多）。
    helper_upgrade_prompts: Arc<std::sync::atomic::AtomicUsize>,
    /// 预置的用户选择：`true` = 「升级并继续」，`false`（`Default`）= 「直接继续」。
    ///
    /// **默认必须是 false**：`true` 会让 mock 声称用户点了升级，而生产实现在那一支里会真去调
    /// `install()`（弹系统授权）。默认落在「什么都不做」那一侧，任何要测升级支的用例必须显式置位。
    helper_upgrade_choice: bool,
    /// 每次 `emit_proxy_error` 那一刻观测到的解锁失效次数（= 续延已跑过几轮）。
    ///
    /// 「运行期自证必须排在续延之后」是一条**时序**不变式：只看终态（两件事都发生了）验不出顺序，
    /// 而后台腿里两者相隔可能只有微秒，轮询采样必然 flaky。在告警那一刻给续延拍照才是确定性判据
    /// （同 `TestPutSink::invalidation_probe` 的范式，方向相反）。
    error_seen_invalidations: Arc<Mutex<Vec<usize>>>,
}
impl ProxyErrorEmitter for RecordingErrorEmitter {
    fn emit_proxy_error(&self, message: &str, error_code: &str) {
        if let Some(hook) = &self.error_hook {
            hook();
        }
        let n = self.unlock_invalidations.lock().unwrap().len();
        self.error_seen_invalidations.lock().unwrap().push(n);
        self.events
            .lock()
            .unwrap()
            .push((message.to_string(), error_code.to_string()));
    }
    fn emit_runtime_selection_rejected(
        &self,
        selection_intent_generation: u64,
        source: ExitSelectionSource,
    ) {
        let route = match source {
            ExitSelectionSource::Renderer => super::code::RUNTIME_SELECTION_REJECTED,
            ExitSelectionSource::NativeMenu { action_key } => action_key,
        };
        self.emit_proxy_error(&selection_intent_generation.to_string(), route);
    }
    fn emit_invalid_nodes(&self, nodes: &[InvalidNode]) {
        self.invalid_frames.lock().unwrap().push(nodes.to_vec());
    }
    fn emit_system_proxy_residual(&self, proxy: &str) {
        self.residual.lock().unwrap().push(proxy.to_string());
    }
    fn emit_tailscale_status(&self, event: &TailscaleStatusEvent) {
        self.ts_status.lock().unwrap().push(event.clone());
    }
    fn emit_openconnect_status(&self, event: &OpenConnectStatusEvent) {
        self.openconnect_status.lock().unwrap().push(event.clone());
    }
    fn emit_openvpn_status(&self, event: &OpenVpnStatusEvent) {
        self.openvpn_status.lock().unwrap().push(event.clone());
    }
    fn emit_mesh_login_fallback(&self, engaged: bool, server_name: Option<&str>) {
        self.mesh_login_fallback
            .lock()
            .unwrap()
            .push((engaged, server_name.map(str::to_string)));
    }
    fn emit_auto_node_switched(&self, payload: &AutoNodeSwitchedPayload) {
        self.auto_node_switched
            .lock()
            .unwrap()
            .push(payload.clone());
    }
    fn emit_auto_select_status(&self, status: &Value) {
        self.auto_select_status.lock().unwrap().push(status.clone());
    }
    fn emit_config_changed(&self) {
        self.config_changed.fetch_add(1, Ordering::SeqCst);
    }
    fn invalidate_unlock(&self, running: bool, exit_blocked: bool) {
        self.unlock_invalidations
            .lock()
            .unwrap()
            .push((running, exit_blocked));
        if let Some(hook) = &self.unlock_invalidation_hook {
            hook(running);
        }
    }
    fn schedule_exit_ip_refresh(&self, running: bool) {
        self.exit_ip_refreshes.lock().unwrap().push(running);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn defer_exit_ip_refresh(&self) {}
    fn schedule_network_recovery_refresh(&self) {
        self.network_recovery_refreshes
            .fetch_add(1, Ordering::SeqCst);
    }
    fn mark_exit_blocked(&self, reason: &str) {
        self.exit_blocked_marks
            .lock()
            .unwrap()
            .push(reason.to_string());
    }
    fn privacy_mode(&self) -> bool {
        self.privacy_mode
    }
    fn emit_pending_changes(&self, summary: &PendingChangesSummary) {
        self.pending_changes.lock().unwrap().push(summary.clone());
    }
    fn emit_lifecycle(&self, event: &ProxyLifecycleEvent) {
        self.lifecycle.lock().unwrap().push(event.clone());
    }
    fn emit_coex_state(&self, state: Value) {
        if let Some(hook) = &self.coex_hook {
            hook(state);
        }
    }
    fn emit_network_availability_changed(&self, available: bool) {
        self.network_availability.lock().unwrap().push(available);
    }

    fn emit_network_profile_match_changed(&self) {
        self.network_match_changed.fetch_add(1, Ordering::SeqCst);
    }

    /// 记录一次门调用 + 回放预置决策（默认 `Abort`：mock 绝不代替用户点「安装」）。
    /// **不真装 helper**（本机绝不碰系统路径 / 绝不弹提权框）—— 复检腿因此恒判「仍缺」，
    /// 这正好让「确认后没装上」那条腿可测。
    fn prompt_helper_gate(&self, _status: &HelperStatusSnapshot) -> HelperGateDecision {
        self.helper_gate_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(hook) = &self.helper_gate_hook {
            hook();
        }
        self.helper_gate_decision
    }
    fn prompt_helper_upgrade(&self, _status: &HelperStatusSnapshot) -> bool {
        self.helper_upgrade_prompts.fetch_add(1, Ordering::SeqCst);
        self.helper_upgrade_choice
    }
}

/// 装 mock emitter 的运行时 + 其发射记录句柄。
pub(super) fn test_runtime_recording_errors() -> (Arc<ProxyRuntime>, TestDir, ErrorEvents) {
    let (rt, dir) = test_runtime();
    let events = Arc::new(Mutex::new(Vec::new()));
    rt.set_error_emitter(Box::new(RecordingErrorEmitter {
        events: Arc::clone(&events),
        ..Default::default()
    }));
    (rt, dir, events)
}

/// 装 mock emitter 并同时返回 `event:proxyError` 与 `event:proxyLifecycle` 两路记录句柄。
/// **两路一起取**：本批要证的正是「有一类失败只走后者」，只拿一路证不了那句话。
fn test_runtime_recording_lifecycle() -> (Arc<ProxyRuntime>, TestDir, ErrorEvents, LifecycleEvents)
{
    let (rt, dir) = test_runtime();
    let events: ErrorEvents = Arc::new(Mutex::new(Vec::new()));
    let lifecycle: LifecycleEvents = Arc::new(Mutex::new(Vec::new()));
    rt.set_error_emitter(Box::new(RecordingErrorEmitter {
        events: Arc::clone(&events),
        lifecycle: Arc::clone(&lifecycle),
        ..Default::default()
    }));
    (rt, dir, events, lifecycle)
}

// ══════════════ A4 登录期出口让位：编排面门（emit / 单飞 / eligible raw 读）══════════════

/// 装 mock emitter 并返回让位事件记录句柄。
fn test_runtime_recording_fallback() -> (Arc<ProxyRuntime>, TestDir, MeshLoginFallbackEvents) {
    let (rt, dir) = test_runtime();
    let handle: MeshLoginFallbackEvents = Arc::new(Mutex::new(Vec::new()));
    rt.set_error_emitter(Box::new(RecordingErrorEmitter {
        mesh_login_fallback: Arc::clone(&handle),
        ..Default::default()
    }));
    (rt, dir, handle)
}

/// 让位形态 config：选中账号制 TS 全隧道出口（exitNode 非空 → carries_full_tunnel）+ 非 direct + 无 authKey。
fn ts_fallback_config() -> Value {
    serde_json::json!({
        "servers": [{
            "id": "ts1", "name": "组网出口", "protocol": "tailscale",
            "address": "100.64.0.5", "port": 0,
            "tailscaleSettings": { "exitNode": "peer-x" }
        }],
        "selectedServerId": "ts1",
        "proxyMode": "smart"
    })
}

// ══════════════ H3：起核后 selector 校正（reassert_selector_selection）══════════════
//
// 被测的是**序列**不变式（谁被 PUT 成什么、按什么顺序、续延排在哪），故一律经
// `management_api_stub` 断言 PUT 序列。全程零网络、零进程：核不起，PUT 落在内存桩上。
// 真 gRPC PUT / 真核 cache_file 覆盖行为属真机门（`real_core_hot_switch_keeps_pid`）。

/// 装 PUT 桩的运行时：核状态置「运行中」（不起真核）+ 装 `switch_snapshot` + `current_config`。
#[allow(clippy::type_complexity)]
fn reassert_runtime(
    cfg: &Value,
    id_to_tag: BTreeMap<String, String>,
    rule_target: BTreeMap<String, RuleTargetEntry>,
) -> (
    Arc<ProxyRuntime>,
    TestDir,
    Arc<TestPutSink>,
    UnlockInvalidations,
    ExitIpRefreshes,
    MeshLoginFallbackEvents,
) {
    let (rt, dir) = test_runtime();
    let inval: UnlockInvalidations = Arc::new(Mutex::new(Vec::new()));
    let refreshes: ExitIpRefreshes = Arc::new(Mutex::new(Vec::new()));
    let fallback: MeshLoginFallbackEvents = Arc::new(Mutex::new(Vec::new()));
    rt.set_error_emitter(Box::new(RecordingErrorEmitter {
        unlock_invalidations: Arc::clone(&inval),
        exit_ip_refreshes: Arc::clone(&refreshes),
        mesh_login_fallback: Arc::clone(&fallback),
        ..Default::default()
    }));
    let sink = Arc::new(TestPutSink::default());
    *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
    mark_running(&rt);
    let uc: UserConfig = serde_json::from_value(cfg.clone()).expect("parse UserConfig");
    *rt.switch_snapshot.write().unwrap() = Some(SwitchSnapshot {
        mesh_mode_ready: false,
        dashboard_mode_selector: false,
        id_to_tag,
        rule_target,
        fingerprints: node_fingerprints::modified_table(&uc.servers),
        dirty_fingerprints: node_fingerprints::dirty_table(&uc.servers),
        ..Default::default()
    });
    *rt.current_config.write().unwrap() = Some(cfg.clone());
    (rt, dir, sink, inval, refreshes, fallback)
}

// ══════════ H3 阶段 3：运行期出口自证（attest_runtime_selector）══════════
//
// 被测的轴是「核**实际**指着谁」对「校正腿的意图」——`attest_selected_exit` 对这条轴恒盲
// （它拿生成产物对盘上意图，本 bug 下两边都写着选中节点 ⇒ 必判 Match）。真 gRPC 读回属
// `crates/singbox-grpc/tests/mock_server.rs` 的 wire 门与真机门，此处零网络零进程。

/// 同 `reassert_runtime`，但**额外把 `event:proxyError` 的记录句柄带出来**。
///
/// 不改 `reassert_runtime` 的返回元组是有意的：那会逼既有 7 个 H3 用例逐个加一个 `_` 绑定，
/// 而这个文件此刻有多路改动在飞，无谓的行位移只会制造合并冲突。
fn reassert_runtime_watching_errors(
    cfg: &Value,
    id_to_tag: BTreeMap<String, String>,
    rule_target: BTreeMap<String, RuleTargetEntry>,
) -> (Arc<ProxyRuntime>, TestDir, Arc<TestPutSink>, ErrorEvents) {
    let (rt, dir) = test_runtime();
    let events: ErrorEvents = Arc::new(Mutex::new(Vec::new()));
    rt.set_error_emitter(Box::new(RecordingErrorEmitter {
        events: Arc::clone(&events),
        ..Default::default()
    }));
    let sink = Arc::new(TestPutSink::default());
    *rt.management_api_stub.lock().unwrap() = Some(Arc::clone(&sink));
    mark_running(&rt);
    let uc: UserConfig = serde_json::from_value(cfg.clone()).expect("parse UserConfig");
    *rt.switch_snapshot.write().unwrap() = Some(SwitchSnapshot {
        mesh_mode_ready: false,
        dashboard_mode_selector: false,
        id_to_tag,
        rule_target,
        fingerprints: node_fingerprints::modified_table(&uc.servers),
        dirty_fingerprints: node_fingerprints::dirty_table(&uc.servers),
        ..Default::default()
    });
    *rt.current_config.write().unwrap() = Some(cfg.clone());
    (rt, dir, sink, events)
}

fn applied(member_tag: &str, rule_intents: &[(&str, &str)]) -> ReassertOutcome {
    ReassertOutcome {
        stage1: Stage1Outcome::Applied {
            member_tag: member_tag.to_string(),
        },
        rule_intents: rule_intents
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect(),
    }
}

// ══════════════ R2：TS 出口无效直判翻转对账 + 出口恢复腿 ══════════════

/// 装 mock emitter，同时暴露「解锁失效 / 出口 IP 重探 / 出口无效终态」三类记录句柄
/// —— R2 的每条腿都要同时看这三者（只看一条会漏掉「失效了但没落终态」这类半接线）。
fn test_runtime_r2() -> (
    Arc<ProxyRuntime>,
    TestDir,
    UnlockInvalidations,
    ExitIpRefreshes,
    ExitBlockedMarks,
) {
    let (rt, dir) = test_runtime();
    let inval: UnlockInvalidations = Arc::new(Mutex::new(Vec::new()));
    let refreshes: ExitIpRefreshes = Arc::new(Mutex::new(Vec::new()));
    let marks: ExitBlockedMarks = Arc::new(Mutex::new(Vec::new()));
    rt.set_error_emitter(Box::new(RecordingErrorEmitter {
        unlock_invalidations: Arc::clone(&inval),
        exit_ip_refreshes: Arc::clone(&refreshes),
        exit_blocked_marks: Arc::clone(&marks),
        ..Default::default()
    }));
    (rt, dir, inval, refreshes, marks)
}

/// 本模块所有源码型守卫的取材器 —— 一层转发到共用实现
/// [`crate::commands::guard_scan::impl_method_body`]。
///
/// 保留这个本地名字是因为它有 30+ 调用点；实现只留一份，是因为「同一事实两份实现」在本仓
/// 已经付过账：`top_level_fn_body` 与它只差一个封顶串，用错的那次造成 98 倍超宽 + 可证明的假绿。
fn method_body(src: &str, head: &str) -> String {
    crate::commands::guard_scan::impl_method_body(src, head)
}

/// [`method_body`] 自身的门：**截得准** + **剥得掉整行注释**。
///
/// 取材器是本模块所有源码型守卫的共同判据，它坏了则上面每一条都静默失效（且各自的断言仍是绿的）。
/// 两条属性各对应一种已知假绿：
/// - 不封顶（切到 EOF）⇒ `find` 命中后文别的方法里的同名调用（本仓踩过两次）；
/// - 不剥注释 ⇒ 方法体内注释里的锚点文本给 `count()` / `find()` 充数（NIT：与
///   `commands/misc::ipinfo_epoch_guard::fn_body` 不对称的那一处，现已对齐）。
///
/// **变异锁**：去掉 `method_body` 的整行注释剥除 → 第二条断言（注释里的锚点不得被数到）转红；
/// 把封顶判据 `"\n    }\n"` 删掉（切到 EOF）→ 第三条（不得越界到下一个方法）转红。
#[test]
fn method_body_is_bounded_and_strips_line_comments() {
    const SRC: &str = "impl X {\n    fn a(&self) {\n        real_call();\n\
                           // real_call() 出现在整行注释里\n        let s = \"x\";\n    }\n\
                           \n    fn b(&self) {\n        real_call();\n    }\n}\n";
    let body = method_body(SRC, "    fn a(&self) {");
    assert_eq!(
        body.matches("real_call()").count(),
        1,
        "整行注释里的锚点文本必须被剥掉（否则 count()==N 类断言可被注释充数）：\n{body}"
    );
    assert!(body.contains("let s = \"x\";"), "非注释行必须原样保留");
    assert!(
        !body.contains("fn b"),
        "射程必须封顶在本方法体（切到 EOF 会命中后文同名调用）"
    );
}

/// 装 mock emitter + **可注入的 clearer** 的运行时，暴露全部三类发射记录句柄。
/// 供「走真 start 路径验发射接线」的组合测试用（core 路径靠 POLARIS_SINGBOX_PATH 指向不存在文件
/// 在 spawn 前失败 —— emit 发生在起核之前，本机零进程零网络）。
#[allow(clippy::type_complexity)]
fn test_runtime_recording_full(
    clearer: Box<dyn SystemProxyClearer>,
) -> (
    Arc<ProxyRuntime>,
    TestDir,
    InvalidNodeFrames,
    ResidualEvents,
) {
    let dir = fresh_test_dir();
    let config = Arc::new(ConfigManager::new(dir.clone()));
    let helper = Arc::new(HelperRuntime::never_installed_for_tests(dir.clone()));
    let mesh = Arc::new(MeshRuntime::new(dir.clone()));
    let rt = Arc::new(ProxyRuntime::new(config, helper, mesh, clearer));
    let invalid_frames: InvalidNodeFrames = Arc::new(Mutex::new(Vec::new()));
    let residual: ResidualEvents = Arc::new(Mutex::new(Vec::new()));
    rt.set_error_emitter(Box::new(RecordingErrorEmitter {
        events: Arc::new(Mutex::new(Vec::new())),
        invalid_frames: Arc::clone(&invalid_frames),
        residual: Arc::clone(&residual),
        ..Default::default()
    }));
    (rt, dir, invalid_frames, residual)
}

/// 装 mock emitter + 可注入 clearer，暴露**错误事件**记录句柄（A1 失败腿 / 出口自证共用）。
fn test_runtime_errors_with_clearer(
    clearer: Box<dyn SystemProxyClearer>,
) -> (Arc<ProxyRuntime>, TestDir, ErrorEvents) {
    let dir = fresh_test_dir();
    let config = Arc::new(ConfigManager::new(dir.clone()));
    let helper = Arc::new(HelperRuntime::never_installed_for_tests(dir.clone()));
    let mesh = Arc::new(MeshRuntime::new(dir.clone()));
    let rt = Arc::new(ProxyRuntime::new(config, helper, mesh, clearer));
    let events: ErrorEvents = Arc::new(Mutex::new(Vec::new()));
    rt.set_error_emitter(Box::new(RecordingErrorEmitter {
        events: Arc::clone(&events),
        ..Default::default()
    }));
    (rt, dir, events)
}

/// An explicit business checker rejects one generated outbound once, then
/// accepts. Its durable marker preserves the retry/peeling oracle without
/// promoting this Run stand-in into a native validation credential.
#[cfg(unix)]
fn write_fake_checking_core(
    rt: &ProxyRuntime,
    dir: &std::path::Path,
    reject_index: usize,
) -> PathBuf {
    let binary = dir.join("fake-checking-sing-box");
    crate::test_support::write_executable_stand_in(&binary, "#!/bin/sh\nexit 1\n");
    let marker = dir.join("gate-check-seen");
    install_business_kernel_checker(rt, &binary, move |_| {
        if marker.exists() {
            return Ok(polaris_core_supervisor::ConfigCheckVerdict::Accepted);
        }
        std::fs::write(&marker, b"1").map_err(|e| e.to_string())?;
        let diagnostic = format!("FATAL[0000] decode config at cfg.json: outbounds[{reject_index}]: unknown outbound type: zzz");
        Ok(polaris_core_supervisor::ConfigCheckVerdict::Rejected(
            polaris_core_supervisor::parse_kernel_rejection(&diagnostic).unwrap(),
        ))
    });
    binary
}

/// Business checker calls are counted on disk across runtime restarts; no check child is spawned.
#[cfg(unix)]
fn write_fake_accepting_core(rt: &ProxyRuntime, dir: &std::path::Path) -> (PathBuf, PathBuf) {
    let binary = dir.join("fake-accepting-sing-box");
    let counter = dir.join("gate-check-count");
    crate::test_support::write_executable_stand_in(&binary, "#!/bin/sh\nexit 1\n");
    install_counting_business_checker(rt, &binary, &counter);
    (binary, counter)
}

/// Real DNS controller + durable temp marker, injected only at the OS-operation boundary.
/// Used by proxy and the actual desktop ExitCleanupState preparation regressions.
pub(crate) struct DnsRecoveryFixture {
    pub fail_restore: Arc<AtomicBool>,
    pub marker: PathBuf,
    pub original_marker: Vec<u8>,
    pub writes: Arc<std::sync::atomic::AtomicUsize>,
}

pub(crate) fn install_dns_recovery_fixture(rt: &ProxyRuntime) -> DnsRecoveryFixture {
    use polaris_system_integration::dns_ops::{DnsMarker, SystemDnsController, SystemDnsOps};
    struct DnsOps {
        fail: Arc<AtomicBool>,
        state: Mutex<Vec<String>>,
        writes: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl SystemDnsOps for DnsOps {
        fn takeover_supported(&self) -> bool {
            true
        }
        fn list_targets(
            &self,
        ) -> Result<Vec<String>, polaris_system_integration::error::SystemIntegrationError>
        {
            Ok(vec!["fixture-service".into()])
        }
        fn read_dns(
            &self,
            _: &str,
        ) -> Result<Vec<String>, polaris_system_integration::error::SystemIntegrationError>
        {
            Ok(self.state.lock().unwrap().clone())
        }
        fn read_effective_resolvers(
            &self,
        ) -> Result<Vec<String>, polaris_system_integration::error::SystemIntegrationError>
        {
            Ok(self.state.lock().unwrap().clone())
        }
        fn apply_dns(
            &self,
            _: &str,
            ips: &[String],
        ) -> Result<(), polaris_system_integration::error::SystemIntegrationError> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            if self.fail.load(Ordering::SeqCst) && ips == ["192.0.2.53".to_owned()] {
                return Err(
                    polaris_system_integration::error::SystemIntegrationError::dns(
                        "injected restore failure",
                    ),
                );
            }
            *self.state.lock().unwrap() = ips.to_vec();
            Ok(())
        }
    }
    let fail_restore = Arc::new(AtomicBool::new(true));
    let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let marker = rt.config.dir().join("system-dns.marker.json");
    let mut controller = SystemDnsController::new(
        DnsOps {
            fail: Arc::clone(&fail_restore),
            state: Mutex::new(vec!["192.0.2.53".into()]),
            writes: Arc::clone(&writes),
        },
        DnsMarker::new(
            polaris_system_integration::StdMarkerFs,
            marker.to_string_lossy().into_owned(),
        ),
    );
    controller.set_dns();
    let original_marker = std::fs::read(&marker).unwrap();
    let controller = Arc::new(Mutex::new(controller));
    rt.set_test_dns_restore(Arc::new(move || {
        let mut controller = controller
            .lock()
            .map_err(|_| "fixture DNS controller poisoned")?;
        controller.restore_dns();
        if controller.has_marker() {
            Err("DNS restoration retained its original marker".into())
        } else {
            Ok(())
        }
    }));
    DnsRecoveryFixture {
        fail_restore,
        marker,
        original_marker,
        writes,
    }
}

#[cfg(desktop)]
#[test]
fn inventory_candidate_selection_is_data_only_and_rejects_priority_namespace_changes() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let dir = fresh_test_dir();
    let preferred = dir.join("preferred");
    let existing = dir.join("existing");
    std::fs::write(&existing, b"foreign candidate data; not executable").unwrap();
    let selection =
        super::core_binary::candidate_observation(vec![preferred.clone(), existing.clone()])
            .unwrap();
    assert_eq!(selection.path(), existing);
    assert!(selection.is_current());
    // A data lookup neither needs CheckConfig nor admits these foreign bytes.
    assert!(crate::runtime::core_identity::acquire_at(
        selection.path(),
        crate::runtime::core_identity::ExecPurpose::TlsInventory
    )
    .is_err());
    std::fs::write(&preferred, b"higher-priority foreign data").unwrap();
    assert!(!selection.is_current());
}

mod native_carrier;
