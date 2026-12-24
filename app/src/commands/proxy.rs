//! Proxy admission, observed runtime state and live control operations.

use serde_json::{json, Value};

use polaris_core_supervisor::config_gate::ConfigCheckVerdict;
use polaris_core_supervisor::{run_check_raw, RawCheck};
use polaris_switch_engine::ManagementError;

use crate::response::{ok_void, ApiResponse};
use crate::runtime::management_api::{close_live_connections, CloseLiveOutcome, GrpcManagementApi};
#[cfg(target_os = "ios")]
use crate::runtime::proxy::code;
use crate::runtime::proxy::StartError;
use crate::runtime::AppRuntime;

const UNSAVED_CONFIG_CHANGES: &str = "UNSAVED_CONFIG_CHANGES";

/// 只有“准备从停止态消费磁盘配置起核”才受草稿门控。运行中的 restart/apply 只重放已保存配置，
/// 不会把草稿误当运行真值，故不能被一个正在编辑的页面阻断。
fn should_block_unsaved_start(running: bool, staged_pending: bool) -> bool {
    !running && staged_pending
}

/// Native hosts may request a normal explicit start, not a privileged mode.
/// Automatic starts require the startup owner's prior admission. The iOS
/// legacy recovery route remains internal to its verified platform adapter.
/// No host can provide its own copy of the configuration.
pub(crate) struct RuntimeProxyStartIntent(ProxyStartMode);

enum ProxyStartMode {
    Explicit,
    Automatic(crate::runtime::proxy::StartupAdmission),
    #[cfg(target_os = "ios")]
    IosLegacyRecovery,
}

impl RuntimeProxyStartIntent {
    pub(crate) const EXPLICIT: Self = Self(ProxyStartMode::Explicit);

    #[cfg(target_os = "ios")]
    pub(crate) const IOS_LEGACY_RECOVERY: Self = Self(ProxyStartMode::IosLegacyRecovery);

    pub(crate) fn automatic(admission: crate::runtime::proxy::StartupAdmission) -> Self {
        Self(ProxyStartMode::Automatic(admission))
    }
}

/// Use the application's existing runtime, including its own admission and
/// platform authorization. The host supplies only the unsaved-draft message.
pub(crate) async fn start_runtime_proxy(
    state: &AppRuntime,
    intent: RuntimeProxyStartIntent,
    unsaved_message: impl FnOnce() -> String,
) -> ApiResponse<()> {
    // 主窗连接会先复用 staged save；托盘与 2s 自动连接没有冲突裁决 UI，只能 fail-closed。
    // 不设这道门会让界面显示草稿新值、内核却按旧磁盘值启动，形成最危险的双真值。
    if should_block_unsaved_start(
        state.proxy().status().running,
        state.config().has_staged_pending(),
    ) {
        log::info!("proxy:start 被未保存配置草稿拦截");
        return ApiResponse::err_with_code(unsaved_message(), UNSAVED_CONFIG_CHANGES);
    }
    if let Err(error) = crate::commands::config::run_startup_maintenance_once(state.config()) {
        log::warn!("proxy:start 安全配置维护未完成，未启动: {error}");
        return ApiResponse::err_with_code(error, "CONFIG_SECURITY_MAINTENANCE_FAILED");
    }
    // 盘是单一真值（`current()` = 进程内权威缓存，每次 `save_full` 同刻刷新；缓存冷则读盘）。
    let config = match state.config().current() {
        Ok(c) => c,
        Err(e) => {
            // 诊断收口在此：调用方里有 `let _ = …`（托盘原生菜单）会把返回值丢掉，
            // 只靠 ApiResponse 传就等于那条腿读盘失败时全静默。
            log::warn!("proxy:start 读配置失败 → 未启动: {e}");
            return ApiResponse::err(format!("读取配置失败，未启动: {e}"));
        }
    };
    // Arc clone：start 需 `&Arc<Self>`（去抖重启回调要把运行时移进 spawn 的 task）。
    let proxy = state.proxy.clone();
    // **此处刻意不再前置拦截 helper 未装**（此前有一份 `tun_helper_missing_for_config` 早退）：
    // 那道门只守住「点连接按钮」一条腿，托盘切模式 / 启动自动连接 / switchMode 去抖重启全绕过它；
    // 更糟的是它**先于** `start()` 返回，使 `start()` 内新增的 TUN 提权引导门（弹框 → 就地授权安装 →
    // 原地续起核）在这条最主要的入口上永远跑不到 —— 用户点「安装」只会跳设置页。门已下沉到
    // `ProxyRuntime::start_inner` 的唯一汇流点，这里放行即可。
    let started = match intent.0 {
        ProxyStartMode::Automatic(admission) => proxy.start_automatic(config, admission).await,
        #[cfg(target_os = "ios")]
        ProxyStartMode::IosLegacyRecovery => proxy.start_ios_legacy_recovery(config).await,
        ProxyStartMode::Explicit => proxy.start(config).await,
    };
    match started {
        // **只在核真起来了才广播 proxyStarted**。让位腿（本次起核被 stop 取消 / 被更新的 start 接管）
        // 也返 `Ok`，但返回的是 `status()` 快照、`running:false` —— 此前一律 emit，等于告诉渲染端和托盘
        // 「已连接」，而核根本没起：用户点取消后会看到一次「已连接」提示、托盘也会翻成运行态，随后才被
        // 真实状态刷回去。取消腿的收口信号由那次 `proxy_stop` 的 `proxyStopped` 负责，此处**沉默**才是
        // 诚实的（本腿没有任何可断言的成功事实）。
        Ok(status) if status.running => {
            // The complete shared producer emitted the lifecycle/started pair once.
            ok_void()
        }
        Ok(_yielded) => {
            log::info!("proxy:start 让位/取消腿（核未运行）→ 不广播 proxyStarted");
            ok_void()
        }
        Err(e) => start_err_response(e),
    }
}

/// 起核失败 → 渲染端信封：把**本次失败自带的**结构化码带回去。
///
/// 分类（HELPER_NOT_INSTALLED / HELPER_GATE_ABORTED / STARTUP_FAILED）随 [`StartError`] 一起出栈；
/// 不带回来前端就只能拿 message 猜分类 = 伪造分类，可操作引导（去装 helper vs 用户已取消）无从分流。
/// `code: None` = 本腿没有可诚实断言的分类 → 回落无码错误，**绝不**替它编一个。
///
/// **为什么是独立函数、且不持有 `ProxyRuntime`**（A1 根因）：此前这里回读 `proxy.status().error_code`。
/// 全局 `error_code` 只有 `stop()` 会清，而 `start` 有多条 Err 腿根本不经 `set_error`（config 解析 /
/// 生成 / 建目录 / 写盘，见 `ProxyRuntime::set_error` 文档「不覆盖的腿」）。回读全局 ⇒「门弹出 → 用户
/// 取消（留下 HELPER_GATE_ABORTED，本路径无 stop 可清）→ 去设置页装好 helper → 再点连接 → 这次栽在
/// 配置生成腿」会被贴上 HELPER_GATE_ABORTED 回给渲染端，`HomeScreen` 命中「用户取消」分支弹中性 info
/// 并 `return`，`setConnectError(true)` 被跳过、真实错误整条吞掉。
/// 签名里拿不到运行时 ⇒ **回读全局在此处物理上不可能**，不是靠纪律守。
fn start_err_response(e: StartError) -> ApiResponse<()> {
    match e.code {
        Some(code) => ApiResponse::err_with_code(e.message, code),
        None => ApiResponse::err(e.message),
    }
}

/// Stop or cancel the session held by the active runtime.
pub(crate) async fn stop_runtime_proxy(state: &AppRuntime) -> ApiResponse<()> {
    let proxy = state.proxy.clone();
    // Stop the session that is running, not one it has already replaced.
    #[cfg(target_os = "ios")]
    proxy.retire_replaced_ios_session().await;
    #[cfg(target_os = "android")]
    proxy.retire_closed_android_core().await;
    match proxy.stop().await {
        Ok(()) => ok_void(),
        Err(e) => ApiResponse::err(e),
    }
}

#[cfg(target_os = "ios")]
pub(crate) async fn remove_runtime_ios_vpn_profile(
    owner: &AppRuntime,
    expected_generation: Option<u64>,
) -> ApiResponse<()> {
    match owner
        .proxy()
        .remove_ios_vpn_profile(expected_generation)
        .await
    {
        Ok(()) => ok_void(),
        Err(error) => {
            log::warn!("iOS VPN profile removal did not complete: {error}");
            // The plugin rejection carries the adapter's message. Classify
            // only the explicit refusals from this command's own path.
            let reason = match error.as_str() {
                "A VPN operation is already in progress"
                | "Another VPN preference write is pending" => Some(code::CORE_ADMISSION_BUSY),
                "Disconnect Polaris in iOS Settings before removing its VPN profile." => {
                    Some(code::IOS_SESSION_ACTIVE)
                }
                "The previous VPN session still has unresolved cleanup"
                | "A previous VPN preference write has not completed; no new profile mutation can be accepted"
                | "A VPN preference write was submitted without a reconciled completion; no new profile may be created or changed." => {
                    Some(code::IOS_PREVIOUS_OPERATION_UNCONFIRMED)
                }
                message if message.starts_with("ForegroundRequired:") => {
                    Some(code::IOS_FOREGROUND_REQUIRED)
                }
                _ => None,
            };
            match reason {
                Some(code) => ApiResponse::err_with_code(error, code),
                None => ApiResponse::err(error),
            }
        }
    }
}

// ── C10：自定义协议兼容性 probe（上游 `ProxyManager.probeOutbound`，:3749-3818）─────────────
//
// **为何不复用 C3 的 `probe_through_proxy` / `measure_latency`**：C10 与 C3 回答**两个不同问题**，机制不可
// 互换。C10 = **静态内核兼容性**：把用户 JSON 出站包成最小 config（该出站 + direct）跑 `sing-box check`，
// verdict 完全由内核 config 解析器决定（`unknown outbound type: snell` → 不支持、需第三方内核）——
// **不碰网络、不需运行核、不经代理**。C3 = **运行期连通性**：经**在跑**的 mixed 口对节点发真 HTTP / 测 TCP
// 延迟，需真起核 + 真出网。复用 C3 会把「内核是否认得此协议」误变成「此刻能否连通」= 失真。故 C10 忠实
// 复用 **`sing-box check` 子进程**（同 `runtime/tailscale_login_core.rs::SingBoxConfigChecker` 范式），非
// C3 网络 probe。真跑 check 需真核（本机无核 → failOpen indeterminate）；**pure 决策面单测 + failOpen 门**。

/// probe 的 sing-box check 超时（check 是静态校验，通常 <1s；给慢盘留余量）。
const PROBE_CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

/// probe 的 sing-box check 三态结果（**failOpen ≠ 不兼容**）。
enum ProbeCheck {
    /// check 通过 → 内核支持该协议。
    Supported,
    /// 核缺失 / spawn 失败 / 超时（failOpen）→ **无法判定**（中性 indeterminate，非红色「不支持」）。
    Indeterminate,
    /// check 非零退出 → 内核拒绝，透传结构化诊断（[`ProbeDiagnostic`]：键路径 + 消息 + 原始全文），
    /// 取代此前 `raw.chars().take(300)` 的原样截断。
    Unsupported(ProbeDiagnostic),
}

/// C10 诊断结构化提取的结果：从 `sing-box check` 的 stderr（为空则 stdout）里拆出
/// 「哪个键错了 + 错在哪」，见 [`parse_probe_diagnostic`] 的完整解析规则与实测依据。
///
/// `path` 为空 = 没能解析出键路径（如纯 JSON 语法错误、或全然陌生的行）——**绝不编造**，这种情况下
/// `message` 回落为该行的完整原文，前端仍能读到全部信息，只是没有「键」可高亮。
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProbeDiagnostic {
    /// 键路径，如 `outbounds[0].tls.utls.fingerprint`（decode 类，逐级）或 `outbound[0]` / `router`
    /// （initialize 类，粒度天生更粗）。解析不出 → `None`。
    path: Option<String>,
    /// 人类可读消息（go 侧原话，不翻译——第三方内核吐的英文诊断，翻译了反而对不上用户搜到的 issue）。
    message: String,
    /// 完整原始输出（ANSI 转义已剥离、已 trim，未截断）：结构化提取失败或用户想看全貌时的兜底展示。
    raw: String,
}

/// 校验 probe 入参（= 上游 `probeOutbound` 头部守卫）：必须是**对象**且含 string `type`。
/// 非法 → Err（直接 fail，**不触发 check**）。数组 / 标量 / 无 type / type 非串 一律拒。
///
/// **谓词本体在 config-engine**（`user_config::protocol_settings::custom_outbound_type`），本处只负责
/// 把 `None` 翻成给前端的那句英文。此前这里是自成一套的内联判断，与生成路径「窄 struct
/// `from_value`」的判据**互不相干** —— 于是按钮可以报 `{ok:true}`（raw JSON 送 `sing-box check` 过了），
/// 而真正生成运行配置时用户那些没建模的键早被吃掉，两者的结论可以不一致。生成路径改成真透传之后，
/// 剩下的唯一判据就是这个谓词，两边同调它 ⇒ 分叉面为零。
fn validate_probe_outbound(outbound: &Value) -> Result<(), String> {
    match polaris_config_engine::user_config::protocol_settings::custom_outbound_type(outbound) {
        Some(_) => Ok(()),
        None => Err("invalid outbound: must be an object with a string \"type\"".to_string()),
    }
}

/// 组最小 sing-box config（= 上游 `minimal`）：注入 `tag:'probe'`；outbound 路径 outbounds=[probe, direct]；
/// endpoint 路径 endpoints=\[probe\] + outbounds=\[direct\]（无 probe 混入 outbounds）；两者 route.final='direct'
/// + log.level='fatal'。
fn build_probe_config(outbound: &Value, is_endpoint: bool) -> Value {
    let mut probe = outbound.clone();
    if let Some(obj) = probe.as_object_mut() {
        obj.insert("tag".to_string(), Value::String("probe".to_string()));
    }
    let direct = json!({ "type": "direct", "tag": "direct" });
    if is_endpoint {
        json!({
            "log": { "level": "fatal" },
            "endpoints": [probe],
            "outbounds": [direct],
            "route": { "final": "direct" },
        })
    } else {
        json!({
            "log": { "level": "fatal" },
            "outbounds": [probe, direct],
            "route": { "final": "direct" },
        })
    }
}

/// Native form feedback excludes Core stderr and the user's raw JSON.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum OutboundProbeVerdict {
    Supported,
    Indeterminate,
    Rejected(Option<String>),
}

fn probe_verdict(check: ProbeCheck) -> OutboundProbeVerdict {
    match check {
        ProbeCheck::Supported => OutboundProbeVerdict::Supported,
        ProbeCheck::Indeterminate => OutboundProbeVerdict::Indeterminate,
        ProbeCheck::Unsupported(diagnostic) => {
            OutboundProbeVerdict::Rejected(diagnostic.path.filter(|path| {
                !path.is_empty()
                    && path.len() <= 160
                    && path.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric()
                            || matches!(byte, b'_' | b'-' | b'.' | b'[' | b']')
                    })
            }))
        }
    }
}

/// 跑 `sing-box check -c <file>` 并映射三态。**failOpen（spawn 失败 / 超时）→ Indeterminate**（核缺失/慢盘
/// ≠ 不兼容）；非零退出 → `Unsupported(`[`parse_probe_diagnostic`]` 提取的结构化诊断)`，
/// 取代此前 `.chars().take(300)`（= 上游 `.slice(0,300)`）的原样截断——那种截法零结构化，纯靠用户
/// 自己在一坨文本里肉眼找哪个键错了，长键路径 + go 消息经常整段超出 300 字符被腰斩。
///
/// 子进程本身由 [`run_check_raw`] 起 —— 全仓唯一的 `sing-box check` 实现。本处此前自己写了一遍，
/// 写漏的是 `kill_on_drop(true)`：超时腿把 `output()` 的 future 直接丢掉，而 `tokio::process::Child`
/// 的 `kill_on_drop` 默认是 false，于是每次超时都留下一个游离的 `sing-box check`。
async fn run_probe_check(
    binary: &std::path::Path,
    config_path: &std::path::Path,
) -> Result<ProbeCheck, polaris_core_supervisor::ValidationLifecycleError> {
    Ok(probe_check_from_raw(
        run_check_raw(
            crate::runtime::core_identity::prepare(
                binary,
                crate::runtime::core_identity::ExecPurpose::CheckConfig,
            )?,
            config_path,
            PROBE_CHECK_TIMEOUT,
        )
        .await?,
    ))
}

fn probe_check_from_raw(raw: RawCheck) -> ProbeCheck {
    match raw {
        // 超时 / spawn 失败（核缺失 / 无权限）→ failOpen
        RawCheck::TimedOut { .. } | RawCheck::SpawnFailed(_) | RawCheck::OutputFailed(_) => {
            ProbeCheck::Indeterminate
        }
        RawCheck::Done { success: true, .. } => ProbeCheck::Supported,
        RawCheck::Done { stderr, stdout, .. } => {
            // stderr 优先、为空才落回 stdout —— 与此前行为一致（sing-box 恒写 stderr，留 stdout 兜底
            // 给理论上把日志导向 stdout 的变体 / 未来版本）。
            let raw = if stderr.trim().is_empty() {
                stdout.as_str()
            } else {
                stderr.as_str()
            };
            ProbeCheck::Unsupported(parse_probe_diagnostic(raw))
        }
    }
}

/// 剥离 ANSI CSI 转义序列（`ESC '[' … 终止字节`）。
///
/// **不在任务描述里、真跑随包二进制才发现的事实**：`resources/linux/sing-box check` 恒发彩色码
/// （`\x1b[31mFATAL\x1b[0m[0000] …`），且**不看 stdout/stderr 是否为 tty**——用干净的 Python
/// `subprocess.PIPE`（非终端管道，非 shell 继承的 pty）验证过，字节原样吐出，不因非交互环境而关闭
/// 着色。不剥离的话「保留原始文本兜底展示」展示给用户的就是一坨不可打印控制字符（`raw` 进了 JSON
/// 传到前端，渲染成什么取决于前端容器，最好情况也是无意义的方块/空白）。
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            let mut probe = chars.clone();
            if probe.next() == Some('[') {
                chars.next(); // 消费 '['
                              // CSI 终止字节落在 0x40..=0x7E（SGR 彩色码以 'm' 收尾，如本例的 `31m`/`0m`）。
                for p in chars.by_ref() {
                    if ('@'..='~').contains(&p) {
                        break;
                    }
                }
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// 候选串是否形如键路径：点号分节，段名为字母/数字/下划线（首字符非数字），可选尾随 `[数字]` 下标。
///
/// **为什么需要这道判据，而不是「冒号+空格切两刀」就直接采信**：`decode config at <file>: X: Y` 里
/// `X` 不一定是键路径——真机实测过 `decode config at /tmp/psb/e.json: duplicate outbound/endpoint
/// tag: dup`（`X`="duplicate outbound/endpoint tag"，带空格带斜杠，是消息的一部分；`Y`="dup" 是那个
/// 重复的 tag 值，也不构成「消息」）。此判据把这种「凑巧被冒号+空格分开、实际不是键路径」的候选挡
/// 回去——挡住后整段 `X: Y` 原样并回 message，不强行拆分、不编造。
fn looks_like_keypath(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() {
        return false;
    }
    s.split('.').all(|seg| {
        let (name, idx) = seg.find('[').map_or((seg, ""), |i| seg.split_at(i));
        !name.is_empty()
            && name.chars().next().is_some_and(|c| !c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && (idx.is_empty()
                || (idx.len() > 2
                    && idx.ends_with(']')
                    && idx[1..idx.len() - 1].bytes().all(|b| b.is_ascii_digit())))
    })
}

/// 把 [`run_probe_check`] 拿到的原始 stderr/stdout 解析成 [`ProbeDiagnostic`]。**纯函数**，不碰
/// 进程/IO——单测直接喂字符串，样本来自真机跑随包 `resources/linux/sing-box`（`version` 自报
/// `1.14.0-beta.7`）构造的 6 组坏 config（见 `probe_diagnostic_tests` 模块内联注释逐条溯源）；
/// Windows 场景本机无法执行 `.exe`，按已用 Linux 等价场景验证过的分隔符规律手工构造，非拍脑袋瞎写
/// （见下方「文件路径含冒号」小节）。
///
/// # 两类错误形态
///
/// - **decode 类**：`decode config at <file>: <keypath>: <go message>`（JSON 反序列化期）。
/// - **initialize 类**：`initialize <粗粒度 path>: <message>`（语义校验期，如
///   `initialize outbound[0]: uTLS is required by reality client`）。粒度天生比 decode 粗——只切一层
///   就不再往下切：`initialize router: parse rule-set[0]: open …: no such file or directory` 给出
///   `path="router"`，`parse rule-set[0]: open …` 整段留在 message 里。不是没做全，是 observed 到的
///   格式本就只有这一层稳定结构，再往下切（比如把 `parse rule-set[0]` 也拆出来）就是在没有依据的
///   情况下编格式。
///
/// # 文件路径含冒号（Windows `C:\...`）为什么用 `": "`（冒号+空格）切不会切错
///
/// sing-box 的分隔符恒为 `": "`；Windows 盘符冒号后紧跟 `\`，从不跟空格。真机验证过等价场景
/// （Linux 下把探测临时文件放进一个名字本身带冒号的目录 `weird:dir/`）：`decode config at
/// .../weird:dir/t12.json: outbounds[0].bogus_field: …` 用 `split_once(": ")` 精确切在文件名之后，
/// 目录名里的冒号完全不干扰——因为它后面跟的是字母不是空格。本函数并不使用切出来的文件路径
/// （探测用的是我们自己写的临时文件，路径对用户无意义，只会引出「这是我的文件吗」的困惑），
/// 定位它只是为了正确跳过。
///
/// # 完全陌生的行
///
/// 两个 marker 都找不到 → `path=None`，`message` = 整行原文，**不猜**。
///
/// # 多行输出取哪一条
///
/// 取**最后一条非空行**。真机 6 组构造坏 config（decode/initialize 两类、JSON 语法错误、同时触发
/// 两处 decode 错误的复合场景）恒只吐一行——Go `log.Fatal` 语义是记一行立即 `os.Exit`，未观测到
/// 「先若干行 WARN 再一行 FATAL」的样本。取最后一行是防御性选择而非臆测：真正终止进程的诊断永远是
/// 最后一行；若未来版本在 FATAL 前加了 WARN/INFO 前置噪声，取最后一行仍然对，取第一行则会被任何
/// 前置噪声顶替。
fn parse_probe_diagnostic(raw: &str) -> ProbeDiagnostic {
    const NO_OUTPUT_MSG: &str = "check failed"; // 沿用此前的兜底文案（check 非零退出但双流全空的病态腿）。
    let clean = strip_ansi(raw);
    let clean = clean.trim();
    if clean.is_empty() {
        return ProbeDiagnostic {
            path: None,
            message: NO_OUTPUT_MSG.to_string(),
            raw: String::new(),
        };
    }
    let line = clean
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or(clean)
        .trim();

    const DECODE_MARKER: &str = "decode config at ";
    const INIT_MARKER: &str = "initialize ";

    // 两个 marker 都用 `find`（子串搜索，不锚定行首）而非 `strip_prefix`：日志框架前缀
    // `FATAL[0000] `（真机还带 ANSI 色码，见 `strip_ansi` 文档）挡在 marker 前面，锚定行首会
    // 直接错过两类错误。
    let (path, message) = if let Some(after_marker) = line
        .find(DECODE_MARKER)
        .map(|i| &line[i + DECODE_MARKER.len()..])
    {
        // after_marker = "<file>: <keypath>: <msg>" 或 "<file>: <msg 不含 keypath>"。
        match after_marker.split_once(": ") {
            Some((_file, after_file)) => match after_file.split_once(": ") {
                Some((candidate, msg)) if looks_like_keypath(candidate) => {
                    (Some(candidate.trim().to_string()), msg.trim().to_string())
                }
                _ => (None, after_file.trim().to_string()),
            },
            None => (None, after_marker.trim().to_string()),
        }
    } else if let Some(after_marker) = line
        .find(INIT_MARKER)
        .map(|i| &line[i + INIT_MARKER.len()..])
    {
        match after_marker.split_once(": ") {
            Some((candidate, msg)) if looks_like_keypath(candidate) => {
                (Some(candidate.trim().to_string()), msg.trim().to_string())
            }
            _ => (None, after_marker.trim().to_string()),
        }
    } else {
        (None, line.to_string())
    };

    ProbeDiagnostic {
        path,
        message,
        raw: clean.to_string(),
    }
}

/// Android 腿：libbox `CheckConfig` 给出的闸门判定 → 探测三态。
///
/// Android 上核在本进程内（libbox），没有可 spawn 的 `sing-box` 二进制，[`run_probe_check`] 那条腿
/// 在那里恒走「核缺失 ⇒ Indeterminate」。起核闸门在 Android 上早就改问 libbox（`android_bridge::check_config`），
/// 这里复用同一条腿，只做三态翻译：
///  · `Accepted` ⇒ 支持；`Unavailable`（桥不可用 / 超时）⇒ 无法判定（failOpen，**不谎报不支持**）；
///  · `Rejected` ⇒ 用内核点名的那一段（`outbounds[0].x: …`）拆键路径；
///  · `Unattributable` ⇒ 原话照 CLI 那条腿的解析器拆一遍，拆不出键路径就整句当消息（不编造）。
fn probe_check_from_gate(verdict: ConfigCheckVerdict) -> ProbeCheck {
    match verdict {
        ConfigCheckVerdict::Accepted => ProbeCheck::Supported,
        ConfigCheckVerdict::Unavailable(_) => ProbeCheck::Indeterminate,
        ConfigCheckVerdict::Rejected(r) => {
            ProbeCheck::Unsupported(libbox_probe_diagnostic(&r.detail))
        }
        ConfigCheckVerdict::Unattributable(raw) => {
            ProbeCheck::Unsupported(libbox_probe_diagnostic(&raw))
        }
    }
}

/// libbox 的报错不一定带 CLI 那两个 marker（`decode config at` / `initialize`）：先走同一个
/// [`parse_probe_diagnostic`]，拆不出键路径时再认一次「`<键路径>: <消息>`」的裸形态。
fn libbox_probe_diagnostic(raw: &str) -> ProbeDiagnostic {
    let diag = parse_probe_diagnostic(raw);
    if diag.path.is_some() {
        return diag;
    }
    match diag.message.split_once(": ") {
        Some((candidate, msg)) if looks_like_keypath(candidate) => ProbeDiagnostic {
            path: Some(candidate.trim().to_string()),
            message: msg.trim().to_string(),
            raw: diag.raw,
        },
        _ => diag,
    }
}

/// 唯一临时文件名后缀（pid + 单调计数 + 纳秒），避免并发 probe 撞名。
fn probe_tmp_suffix() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{}-{n}-{nanos}", std::process::id())
}

/// Check an explicit, unsaved form against the existing platform validator.
pub(crate) async fn probe_outbound_for_runtime(
    state: &AppRuntime,
    outbound: Value,
    is_endpoint: bool,
) -> OutboundProbeVerdict {
    use std::io::Write as _;
    use OutboundProbeVerdict::{Indeterminate, Rejected};

    if validate_probe_outbound(&outbound).is_err() {
        return Rejected(None);
    }
    if cfg!(target_os = "ios") {
        // The extension owns libbox and its workspace.
        return Indeterminate;
    }
    let config = build_probe_config(&outbound, is_endpoint);
    if cfg!(target_os = "android") {
        let Ok(text) = serde_json::to_string(&config) else {
            return Indeterminate;
        };
        let verdict = crate::runtime::proxy::android_bridge::check_config(&text).await;
        return probe_verdict(probe_check_from_gate(verdict));
    }

    let Ok(binary) = crate::runtime::proxy::resolve_core_binary() else {
        return Indeterminate;
    };
    let Ok(bytes) = serde_json::to_vec(&config) else {
        return Indeterminate;
    };
    let path = state
        .config()
        .dir()
        .join(format!("probe-{}.json", probe_tmp_suffix()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let Ok(mut file) = options.open(&path) else {
        return Indeterminate;
    };
    struct ProbeFile(std::path::PathBuf);
    impl Drop for ProbeFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let temporary = ProbeFile(path);
    let written = file.write_all(&bytes);
    drop(file);
    if written.is_err() {
        return Indeterminate;
    }
    run_probe_check(&binary, &temporary.0)
        .await
        .map_or(Indeterminate, probe_verdict)
}

pub(crate) async fn close_observed_connection(
    state: &AppRuntime,
    id: String,
    generation: u64,
) -> Result<(), String> {
    let current = || state.proxy().core_generation() == generation;
    if !current() {
        return Err("API_VIEW_STALE".into());
    }
    // 端点取法的单点是 `ProxyRuntime::management_endpoint`；核未运行或端口未解析 → clean error。
    let Some((port, _secret)) = state.proxy().management_endpoint() else {
        return Err("核未运行".into());
    };
    let client = state
        .proxy()
        .current_management_client(port)
        .await
        .map_err(|error| format!("管理 API 连接失败: {error}"))?;
    // The Core can be replaced while the existing channel is being acquired.
    if !current() {
        return Err("API_VIEW_STALE".into());
    }
    client
        .close_connection(id)
        .await
        .map_err(|error| format!("关闭连接失败: {error}"))
}

pub(crate) async fn close_all_observed_connections(
    state: &AppRuntime,
    generation: u64,
    admitted: impl Fn() -> bool + Send + Sync,
) -> Result<CloseLiveOutcome, ManagementError> {
    // The management client holds one channel lease. Check only its
    // in-memory ownership while dispatching IDs from the same snapshot.
    let proxy = state.proxy();
    let current = || {
        proxy.core_generation() == generation
            && !proxy.core_lifecycle_busy()
            && proxy.core_running()
            && !proxy.provider_exited()
            && admitted()
    };
    if !current() {
        return Err(ManagementError::NotReady);
    }
    let (port, _) = state
        .proxy()
        .management_endpoint()
        .ok_or(ManagementError::NotReady)?;
    let client = state
        .proxy()
        .current_management_client(port)
        .await
        .map_err(|error| ManagementError::Call(error.to_string()))?;
    close_live_connections(&GrpcManagementApi::new(client), current).await
}

// ── 系统代理活态查询（`systemProxy:getStatus`）─────────────────────────────────────────
//
// # 它回答的问题，以及为什么 `proxy_get_status` 回答不了
//
// 首页/状态栏的连接态在 systemProxy 接管下要分叉判定（契约 L17）：「核在跑」≠「流量经核」。
// 此前渲染端唯一可得的信号是**起核那一刻**落的 `ProxyStatus.error_code = SYSTEM_PROXY_FAILED`。
// 它有两条朝**漏报**（绿灯 + 明文直连）的腿，都不是前端能补的：
//
//  1. **运行期**用户在系统设置里手动关掉 / 改掉代理 —— 起核那一刻是成功的，`error_code` 干净；
//  2. `error_code` 是**单槽**：起核后再来一条非终态错误（如 `RULE_RESOURCES_MISSING`）就把
//     `SYSTEM_PROXY_FAILED` 覆盖掉，降级态提前消失。
//
// 本命令直接读 OS 的代理设置并与本进程 mixed 入站比对 —— 它是**此刻的地面真相**，而不是
// 「历史上某一刻的记录」，故对上面两条是同一个根治。渲染端把它作为 systemProxy 分支的
// 首选判据、`errorCode` 退为「活态未知时」的回落（见 `ui/.../home/connection-state.ts`）。
//
// # 为什么不复用 `ProxyRuntime` 的 `proxy_clearer`
//
// 那条持有接管状态机 + marker（`enable`/`ensure_cleared` 会**写**系统代理），而本查询是
// **纯只读**。经 `production_system_proxy_live_status` 现造一次性 ops：无 marker、无状态、
// 不与接管流程共享锁 —— 轮询它绝不可能因为抢锁而拖住起核/停核。

/// 活态查询应答。`enabled`/`httpProxy`/`httpsProxy`/`socksProxy` 与前端既有 `SystemProxyStatus`
/// 逐字段对齐；`pointsToUs`/`expected` 是本命令新增的**判据本体**。
///
/// **消费方一律读 `pointsToUs`，不要自己拿 `enabled` 判**：`enabled=true` 只说明 OS 层开着代理，
/// 指向的可能是**别人**（第三方代理软件 / 用户手配），那时我们的流量同样没经本地核。
#[cfg(test)]
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemProxyLiveResponse {
    /// OS 层是否启用了系统代理（**不是**「是否指向我们」）。
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_proxy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub https_proxy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub socks_proxy: Option<String>,
    /// **判据本体**：当前 OS 代理是否仍指向本进程的 mixed 入站（`expected`）。
    pub points_to_us: bool,
    /// 比对基准 `127.0.0.1:<mixedPort>`（诊断展示用）。
    pub expected: String,
}

#[cfg(test)]
impl From<polaris_system_integration::proxy_ops::SystemProxyLiveStatus>
    for SystemProxyLiveResponse
{
    fn from(v: polaris_system_integration::proxy_ops::SystemProxyLiveStatus) -> Self {
        Self {
            enabled: v.status.enabled,
            http_proxy: v.status.http_proxy,
            https_proxy: v.status.https_proxy,
            socks_proxy: v.status.socks_proxy,
            points_to_us: v.points_to_us,
            expected: v.expected,
        }
    }
}

#[cfg(test)]
mod tests;

/// Syntax-only input: no copied user config, listeners, endpoints, resources,
/// cache, DNS transports or service start. Only actual-core check may decide.
fn rule_pattern_check_config(patterns: &[String]) -> Value {
    json!({"outbounds":[{"type":"direct","tag":"rule-check-direct"}],
        "route":{"rules":[{"domain_regex":patterns,"outbound":"rule-check-direct"}],
                 "final":"rule-check-direct"}})
}

pub(crate) async fn check_rule_patterns(
    dir: &std::path::Path,
    patterns: &[String],
) -> Option<bool> {
    if patterns.is_empty() {
        return Some(true);
    }
    if patterns.len() > 32 || patterns.iter().any(|p| p.is_empty() || p.len() > 1024) {
        return Some(false);
    }
    if cfg!(target_os = "ios") {
        return None;
    }
    // One low-frequency explicit-submit checker slot. Capacity rejection is
    // unavailable, never syntax failure; there is no queue or hidden retry.
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering;
    if BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return None;
    }
    struct Slot;
    impl Drop for Slot {
        fn drop(&mut self) {
            BUSY.store(false, Ordering::Release);
        }
    }
    let _slot = Slot;
    let cfg = rule_pattern_check_config(patterns);
    if cfg!(target_os = "android") {
        use polaris_core_supervisor::config_gate::ConfigCheckVerdict;
        return match crate::runtime::proxy::android_bridge::check_config_admitted(&cfg.to_string())
            .await
        {
            Ok(ConfigCheckVerdict::Accepted) => Some(true),
            Ok(ConfigCheckVerdict::Rejected(_)) | Ok(ConfigCheckVerdict::Unattributable(_)) => {
                Some(false)
            }
            Ok(ConfigCheckVerdict::Unavailable(_)) | Err(_) => None,
        };
    }
    let binary = crate::runtime::proxy::resolve_core_binary().ok()?;
    let path = dir.join(format!("rule-check-{}.json", probe_tmp_suffix()));
    // Never clobber another file. The existing custody checker makes its own
    // private snapshot; this guard owns only this input file, including cancellation.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .ok()?;
    struct Input(std::path::PathBuf);
    impl Drop for Input {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _input = Input(path.clone());
    use std::io::Write;
    file.write_all(&serde_json::to_vec(&cfg).ok()?).ok()?;
    drop(file);
    match run_probe_check(&binary, &path).await {
        Ok(ProbeCheck::Supported) => Some(true),
        Ok(ProbeCheck::Unsupported(_)) => Some(false),
        Ok(ProbeCheck::Indeterminate) | Err(_) => None,
    }
}
