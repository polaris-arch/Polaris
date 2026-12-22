//! 起核编排（`proxy.rs` §A 拆分的 `startup` 域，L4 顶层）。
//!
//! 收纳「从用户配置到一个跑起来的 sing-box 进程」这条链的全部编排：内核闸门缓存、config 生成与
//! `sing-box check` 剥除、端口解析、helper 提权门、spawn 与就绪等待、起核后的状态提交与后台腿挂载、
//! 出口自证。本模块只是**换了个文件**——B9 批的验收判据是逐行内容与拆分前一致（§E-R5）。

use super::code;
use super::core_binary::resolve_dashboard_serve_dir;
use crate::runtime::core_execution::TokioSpawner;
#[cfg(not(test))]
use polaris_core_supervisor::SingBoxSpawner;
// `resolve_core_binary` 只被 `core_binary_for_start` 的 `cfg(not(test))` 腿消费（单测态那腿刻意
// deny-by-default，不回落解析器）⇒ 不 gate 即测试编译单元的 `unused_imports`。
#[cfg(not(test))]
use super::core_binary::resolve_core_binary;
use super::core_log::{
    config_log, config_on_degraded, initial_rule_source_ordinal, legacy_rule_source_ordinal,
    log_axes_from_config, pipe_to_log, settle_start_failure, CoreFatalKind, CoreFatalSlot,
    CoreLogHandoff,
};
use super::dns_takeover::dns_takeover_enabled;
use super::lifecycle::{now_ms, sleep_unless_superseded_on};
use super::platform_contracts::{enumerate_own_lan_cidrs, platform_tag};
use super::probe_pool_size;
use super::process_supervision::{pid_alive, DirectCoreSlot, HelperStartToken, HelperStopPermit};
use super::route_replan::{
    classify_tun_adapter_leg, inferred_binding_replan_needed, interface_availability,
    interface_fingerprints_differ, managed_tun_interface_for_session,
    required_interfaces_unavailable, tun_route_probe_mark, ExitInterfaceId, InterfaceFingerprint,
    ManagedTunAliases, RuntimeBindingState, TunAdapterObservation, TunAdapterVerdict,
};
use super::tunnel_conflict::own_tunnel_interfaces;
use super::{ProxyRuntime, ProxyStatus, StartError};
use super::{HELPER_GATE_ABORTED_MSG, HELPER_NOT_INSTALLED_MSG, TUN_ADAPTER_MISSING_MSG};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use polaris_config_engine::builder::custom_rule_files::build_custom_rule_files;
#[cfg(any(not(target_os = "android"), test))]
use polaris_config_engine::builder::custom_rule_files::is_custom_rule_orphan_file;
use polaris_config_engine::builder::endpoint_routes::{
    mesh_system_supported_on_platform, mesh_uses_system_interface,
};
use polaris_config_engine::builder::generate::dashboard_enabled_on;
use polaris_config_engine::builder::helpers::ServerLike;
use polaris_config_engine::builder::inbounds::{
    emits_mixed_inbound, loopback_inbounds_require_auth,
};
use polaris_config_engine::builder::mesh_mode::{dashboard_mode_selector, DASHBOARD_SELECTOR};
use polaris_config_engine::builder::network_env::{
    builtin_dhcp_status, effective_ssids, has_effective_ssids, resolved_probe, BuiltinDhcpStatus,
    NetworkCanaryPlan, ProbeFacts, PrunedEnvRule, ResolvedProbe,
};
use polaris_config_engine::builder::outbounds::required_bind_interfaces;
use polaris_config_engine::builder::system_interfaces::endpoint_requests_system_interface;
#[cfg(target_os = "android")]
use polaris_config_engine::builder::system_interfaces::{
    ensure_android_supported_endpoints, INVALID_REASON_SYSTEM_INTERFACE_UNSUPPORTED_PLATFORM,
};
#[cfg(not(target_os = "android"))]
use polaris_config_engine::builder::system_interfaces::{
    ensure_managed_system_interfaces, managed_system_interfaces,
    INVALID_REASON_SYSTEM_INTERFACE_REQUIRES_HELPER,
};
use polaris_config_engine::builder::{
    build_id_to_tag_map, generate_sing_box_config_with_report_and_runtime_bindings,
    GenerateConfigDeps, GenerateOutcome, InvalidNode,
};
use polaris_config_engine::singbox::{InboundUser, RouteRule, RuleSet, SingBoxConfig};
use polaris_config_engine::user_config::app_config::UserConfig;
use polaris_config_engine::user_config::dns_constants::{
    is_block_selection, is_direct_selection, BLOCK_TAG, DIRECT_TAG, PROXY_SELECTOR_TAG,
};
use polaris_config_engine::user_config::proxy_mode::ProxyMode;
use polaris_config_engine::user_config::proxy_ports::{control_api_port, local_proxy_port};
use polaris_config_engine::user_config::server_config::ServerConfig;
use polaris_config_engine::user_config::tun_config::resolve_win_tun_interface_name;
use polaris_config_engine::user_config::ProxyModeType;
use polaris_core_supervisor::port_bookkeeping::{
    FreePortProvider, PrimaryApiPortLedger, ResolvedPort, TokioPortProvider,
};
use polaris_core_supervisor::run_config_check;
use polaris_core_supervisor::{
    core_ready_budget_ms, core_startup_estimate_ms, decide_peel, wait_for_core_ready,
    ConfigCheckVerdict, CoreReadyDeps, CoreReadyOutcome, KernelRejection, PeelStep, PortAllocator,
    PortExclusions, RejectedArray, StdioPolicy, WaitForCoreReadyOptions, CORE_STARTUP_PER_NAIVE_MS,
    INVALID_REASON_KERNEL_REJECTED, PEEL_TIME_BUDGET,
};
use polaris_helper_proto::Platform;
use polaris_platform_events::NetworkChangeImpact;
use polaris_singbox_grpc::{Endpoint as ManagementEndpoint, SingBoxApiClient};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::logging::SING_BOX_TARGET;
use crate::runtime::helper::{
    HelperInstallMode, HelperStartResult, HelperStatusSnapshot, HelperStopOps, HelperStopTarget,
    SelectedCoreState,
};
use crate::runtime::route_binding::{plan_runtime_bindings, reprobe_unresolved_roots};

/// Lives inside spawn_blocking. If its async waiter is cancelled, the worker
/// still publishes its exact result; panic leaves an unconfirmed attempt.
pub(in crate::runtime::proxy) struct HelperStartCompletion {
    child: Arc<Mutex<DirectCoreSlot>>,
    pid: Arc<Mutex<Option<u32>>>,
    token: HelperStartToken,
    published: bool,
}

impl HelperStartCompletion {
    #[cfg(test)]
    pub(in crate::runtime::proxy) fn for_test(
        runtime: &ProxyRuntime,
        token: HelperStartToken,
    ) -> Self {
        Self {
            child: Arc::clone(&runtime.child),
            pid: Arc::clone(&runtime.pid),
            token,
            published: false,
        }
    }

    pub(in crate::runtime::proxy) fn publish(
        &mut self,
        result: &Result<HelperStartResult, String>,
    ) -> Result<(), String> {
        let mut child = self
            .child
            .lock()
            .map_err(|_| "helper Start child lock poisoned".to_string())?;
        if !child.helper_start_inflight(&self.token) {
            return Err("helper Start attempt was replaced before completion".to_string());
        }
        let known = match result {
            Ok(HelperStartResult::Started(pid)) => Some(*pid),
            Ok(
                HelperStartResult::BirthStarted(target, _)
                | HelperStartResult::BirthRejected(target),
            ) => Some(target.pid.get()),
            Ok(
                HelperStartResult::NotAdmitted(_)
                | HelperStartResult::BirthAlready(_)
                | HelperStartResult::BirthNotAdmitted { .. },
            )
            | Err(_) => None,
        };
        let mut pid_guard = if known.is_some() {
            Some(
                self.pid
                    .lock()
                    .map_err(|_| "helper Start pid lock poisoned".to_string())?,
            )
        } else {
            None
        };
        let published = match result {
            Ok(HelperStartResult::NotAdmitted(blocker)) => {
                child.finish_helper_start_not_admitted(&self.token, *blocker)
            }
            Ok(HelperStartResult::BirthNotAdmitted { target, .. }) => {
                child.finish_helper_birth_not_admitted(&self.token, *target)
            }
            Ok(HelperStartResult::BirthAlready(target)) => {
                child.finish_helper_birth_not_admitted(&self.token, Some(*target))
            }
            // Only a matching receipt records its CoreId; Rejected keeps Stop custody only.
            Ok(HelperStartResult::BirthStarted(target, core)) => {
                child.finish_helper_birth_start(&self.token, *target, Some(core.clone()))
            }
            Ok(HelperStartResult::BirthRejected(target)) => {
                child.finish_helper_birth_start(&self.token, *target, None)
            }
            Ok(HelperStartResult::Started(_)) => child.finish_helper_start(&self.token, known),
            Err(_) => child.finish_helper_start(&self.token, None),
        };
        if !published {
            return Err("helper Start attempt changed during completion".to_string());
        }
        if let (Some(pid), Some(slot)) = (known, pid_guard.as_mut()) {
            **slot = Some(pid);
        }
        self.published = true;
        Ok(())
    }
}

impl Drop for HelperStartCompletion {
    fn drop(&mut self) {
        if !self.published {
            if let Ok(mut child) = self.child.lock() {
                child.finish_helper_start(&self.token, None);
            }
        }
    }
}

/// Android 起核腿的核二进制**占位串**（不指向任何文件）。
///
/// 核是进程内 `.so`（libbox），Android 上根本没有核可执行文件，而起核腿的 `binary` 是一个
/// `PathBuf`。占位串只出现在两处：起核日志的 `bin=` 字段（写明「核在进程内」比写一个假路径诚实），
/// 以及被带出重试循环的那个元组。**真正会拿它去碰盘的内核自证在 Android 上整条不挂**（见调用点）。
#[cfg(any(target_os = "android", target_os = "ios"))]
pub(super) const IN_PROCESS_CORE_PLACEHOLDER: &str = "<in-process libbox>";

/// 回环探针/更新入站凭据的用户名。**不是秘密**：sing-box 在连接日志里会打出认证用户名，
/// 凭据的全部强度在口令上（[`loopback_auth_for`]）。
pub(super) const LOOPBACK_AUTH_USERNAME: &str = "polaris";

/// 为本次起核生成回环探针/更新入站的一次性凭据（只在 [`loopback_inbounds_require_auth`] 为真的平台）。
///
/// - 口令 = CSPRNG 16 字节（128 bit）→ 32 位 hex，与 `clashApiSecret` 同一个生成器
///   （[`crate::commands::config::generate_local_api_secret`]，ring `SecureRandom`，熵源失败即 Err）。
/// - **只存内存**：经 `GenerateConfigDeps` 写进内核配置（`<configDir>/singbox-runtime.json`，应用私有目录），
///   经 `SwitchSnapshot` 给进程内消费方；不进 `ProxyStatus`、不进日志（`InboundUser` 的 `Debug` 抹口令）。
/// - 熵源失败 → `None` + error 日志：生成侧对「要求凭据却没有」**整批不发射**这批入站（fail-closed），
///   测速池 / 自动换节点 / 经代理更新订阅随之不可用，但绝不开出零认证口。
pub(super) fn loopback_auth_for(platform: Platform) -> Option<InboundUser> {
    if !loopback_inbounds_require_auth(platform) {
        return None;
    }
    match crate::commands::config::generate_local_api_secret() {
        Ok(password) => Some(InboundUser {
            username: LOOPBACK_AUTH_USERNAME.to_string(),
            password,
        }),
        Err(e) => {
            log::error!("回环入站凭据生成失败（{e}）→ 探针/更新入站本次整批不发射");
            None
        }
    }
}

/// `ProxyStatus.mixed_port` 的取值：本平台发射了 `mixed-in` 才报配置的端口，否则报 0。
///
/// 纯函数，与生成侧共用 [`emits_mixed_inbound`] —— 「状态里报的口，生成出来的配置里确有监听」
/// 由 `proxy/tests/loopback_egress.rs` 的逐平台对拍门钉住。
pub(super) fn exposed_mixed_port(platform: Platform, configured: u16) -> u16 {
    if emits_mixed_inbound(platform) {
        configured
    } else {
        0
    }
}

/// 就绪等待预算的**下限**（ms）——上游 `ProxyManager.CORE_READY_TIMEOUT_MS`（:524）那个固定门的原值。
///
/// # 它从「总超时」降级成「下限」，但**这个数一格都不许动**
///
/// 真正的总超时现在由 [`main_core_ready_timeout_ms`] 按本次下发配置的规模算（naive 出站每个都是一个
/// 独立 Cronet Engine，内核在 bind 入站之前串行创建 ⇒ 起核时间随 naive 数线性涨）。本值退化成那条
/// 公式的下限，职责变了、**语义没变**：它仍然是「慢机器上核到底还起不起得来」的容忍度，调小仍然会
/// 把冷启动 / 杀软扫描拖慢的正常起核误判成失败。轮询间隔只决定「就绪后多久发现」，与本值正交
/// （见 [`CORE_READY_POLL_MS`]）。
///
/// # 它是「今天能连上的订阅不受影响」这条承诺的**唯一**锚点
///
/// 本改动在时间维度上的空操作性完全由它承载：只要它还是那个已发布、已在真机上跑过的值，任何今天能
/// 在 12s 内就绪的起核在本改动之后拿到的门都 ≥ 12s ⇒ 等待行为逐字不变。把它调小 = 在没有任何新证据
/// 的前提下把门收窄到一个从未跑过的取值上，而收窄的失败面正是本改动要消灭的那个（正在正常启动的核
/// 被判死 ⇒ 用户点连接直接连不上 ⇒ 报错指向网络/端口）。
pub(super) const CORE_READY_TIMEOUT_FLOOR_MS: u64 = 12_000;

/// 主核起核耗时估算的**固定项**（ms）：与本次下发规模无关的那一段。
///
/// # 为什么不能用 `polaris_core_supervisor::CORE_STARTUP_BASELINE_FIXED_MS`（90ms）
///
/// 那 90ms 是「缓存已热、0 naive、什么资源都不加载」的核**自报**值（`sing-box started (0.09s)`），
/// 只覆盖核自己 bind 完成前的那一段。主核这条腿上，就绪窗口里还压着 rule_set / geo 资源加载、
/// 可能的 TUN 网卡创建、以及经 helper 提权起核的 IPC 往返 —— 一项都不在那 90ms 里。照抄 = 把门收窄
/// 到一个**从未验证过**的取值上。（`sing-box check` 不在窗口内：它跑在 spawn 之前，不能重复计。）
///
/// # 4000ms 怎么来的：一个区间里的保守取值，**不是**回归拟合值
///
/// 取值被两侧夹住，4000 落在区间中偏下、朝安全方向：
///
/// · **下界 = 3200ms**，来自主核真机样本里 0 naive 时最慢的那一档：Windows TUN 端到端 p50 3002ms /
///   50 次连续启停 p95 3562ms，其中「剩余约 2.0–3.2s 是内核/TUN ready」；同批样本里 macOS TUN p50
///   953ms、Windows System ready p50 635ms、macOS 冷启动 spawn→ready 1510ms 都更小。
///   固定项必须盖住这一档最慢的，否则公式一上来就低估。
///   （旧 Windows 包那条 `wait_ready=9831ms` **不计入**：同一会话核自报 `started (1.59s)`，
///   9831ms 是当时探活每轮同步起 `tasklist` 造成的应用侧阻塞，已被 Win32 原生探活修掉，
///   它不是核的启动耗时。）
/// · **上界 = 6000ms**，由 `CORE_READY_SAFETY_FACTOR × 本值 ≤ [`CORE_READY_TIMEOUT_FLOOR_MS`]` 定：
///   只要满足它，固定项在 m = 0 时被下限整个吸收 ⇒ **这个常量在结构上不可能把门收得比今天窄**，
///   无论它取多大都只会放宽。这条比「取值准不准」重要得多，故它是硬边界。
///
/// # 保守取值，未经隔离实测（如实记账）
///
/// 上面那些是**端到端 p50/p95 样本**，不是「固定项」这一项的隔离测量 —— 本仓从未做过
/// 「主核 0 naive、逐项拆分 spawn→ready」的多点实测。故 4000 是按「宁可偏大」的方向取的保守值，
/// 不是拟合值。补测法：同一台机器上固定 m = 0，分别在 systemProxy / TUN、冷 / 热态各取若干次
/// `起核耗时：就绪等待=` 日志值，取上分位数回来改本常量。
///
/// # 交叉点（改本值前先算一遍）
///
/// 门 = `max(12000, 2 × (4000 + 0.105·n + 41·m))` ⇒ m ≤ 48 时门恒为 12000ms（与今天逐字一致），
/// m = 49 起才开始放宽。本值取得越大，开始放宽的 m 越小 —— 那是安全方向。
pub(super) const MAIN_CORE_STARTUP_FIXED_MS: u64 = 4_000;

/// 本次**下发给核的那一份** config 里的 naive 出站数（= Cronet Engine 数）。
///
/// # 为什么从生成产物的 `outbounds[].type` 数，而不是从用户节点列表推
///
/// 建 engine 的判据在**核**那边，它看的就是这份 JSON 的 `type` 字段。而节点列表到下发配置之间隔着
/// 协议开关、订阅筛选、内核闸门剥离（`generate_and_gate_with_runtime_bindings` 会把内核拒收的节点
/// 摘掉后重新生成）、以及 endpoint 归类 —— 从节点列表推必然与核实际拿到的那份漂移，而漂移的表现
/// 正是最难归因的那一种（门算小 ⇒ 正在正常启动的核被判死 ⇒ 报错指向网络）。
///
/// 传进来的 `config` 就是 `GateOutcome::config`，即 `generate_and_gate_with_runtime_bindings` 序列化后
/// 写进 `config_path`、随即交给内核的那一份，两侧同源。
///
/// # 三条不进计数的（都不是疏漏）
///
/// · `selector` / `urltest` 的成员只是 tag 字符串数组，不是 `outbounds[]` 的条目 ⇒ 天然不计
///   （本函数数的是条目，不是引用）；
/// · WireGuard / Tailscale 走顶层 `endpoints[]`，不建 engine ⇒ 不计入本函数（但计入
///   [`main_core_parse_unit_count`]，且其同步初始化成本属已登记的模型盲区，见
///   [`core_startup_estimate_ms`]）；
/// · `direct` / `block` / ShadowTLS 外层等附属出站同理不建 engine。
pub(super) fn main_core_naive_count(config: &SingBoxConfig) -> usize {
    config
        .outbounds
        .iter()
        .filter(|o| o.type_field == "naive")
        .count()
}

/// 本次下发配置的**解析单元数**（[`core_startup_estimate_ms`] 的 `n`）= 出站数 + 端点数。
///
/// 每节点项量级只有 0.105ms（2000 个也才 210ms），相对下限可忽略；计它是为了让公式在超大订阅上
/// 仍朝偏大的方向走，而不是为了精度。入站不计：主核的入站是固定的那几个（mixed / TUN / 管理口），
/// 不随订阅规模变化。
pub(super) fn main_core_parse_unit_count(config: &SingBoxConfig) -> usize {
    config.outbounds.len() + config.endpoints.as_ref().map_or(0, Vec::len)
}

/// 本次下发配置 → 主核就绪等待预算（ms）。
///
/// = `max(CORE_READY_TIMEOUT_FLOOR_MS, 安全系数 × (固定项 + 每节点项 + 每 naive 项))`，
/// 公式与系数的单一真值在 [`core_ready_budget_ms`]。
///
/// # 主核**没有**上界，也没有「规模超限就不起核」那条腿（与测速临时核的**刻意分歧**）
///
/// 测速临时核给预算加了 60s 硬上限，越界当场 `Err`、一个端口都不烧。那条腿在本处是**错的**：
///
/// · 测速被拒可以重试，用户损失的是一批测速结果；**连接被拒 = 不让用户上网**，而拒绝的理由还是
///   一个由推导系数算出来的估算值。用一个未经多点实测的公式去否决用户的连接请求，代价与置信度
///   完全不匹配；
/// · 临时核那条上限的判据是「等一个可能永远不会 bind 的核，且这段时间里进程级单飞闸挡住一切后续
///   测速请求，而僵核形态没有取消按钮」。主核这三条**都不成立**：核崩掉由 `CoreReadyDeps::observe_process`
///   当场接住；用户中途点停止/重连由 `is_superseded` 接住，且轮询 sleep 本身可被世代变化打断
///   （见 [`ProxyRuntime::wait_ready`]）⇒ 等待随时可取消，用户不需要一个替他做主的上限。
///
/// 于是主核这条腿上「预算大」的唯一代价是：一个真起不来的核多等一会儿才被判死，而那次判死的报错
/// 会**指名道姓说清是规模**（见 [`main_core_ready_timeout_message`]）。这是可接受的，静默失败不是。
///
/// 算术全程 `saturating_*`（在 [`core_ready_budget_ms`] 内），故不存在「订阅大到把预算算回一个小数」
/// 的回绕面。
pub(super) fn main_core_ready_timeout_ms(config: &SingBoxConfig) -> u64 {
    core_ready_budget_ms(
        MAIN_CORE_STARTUP_FIXED_MS,
        CORE_READY_TIMEOUT_FLOOR_MS,
        main_core_parse_unit_count(config),
        main_core_naive_count(config),
    )
}

/// 就绪等待走满预算仍未就绪时的报错原文。
///
/// # 这句话里每一段都不是装饰
///
/// 原样保留「管理 API 未就绪」= 把一个**规模**问题报成一个**网络/端口**问题，那正是本改动要消灭的
/// 误诊。故原文按「结论 → 推导输入 → 机制 → 可执行的数 → 下一步」排，缺任何一段用户要么不知道是
/// 自己 naive 节点太多，要么知道了也只能二分猜要砍到多少。
///
/// 分两支而不是一句话套模板：naive 为 0 时规模**确实不是**成因（门就等于下限），此时还谈规模是
/// 把用户往错误的下一步引 —— 与只报「未就绪」是同一类错误，只是方向相反。
pub(super) fn main_core_ready_timeout_message(
    api_port: u16,
    config: &SingBoxConfig,
    budget_ms: u64,
) -> String {
    let naive = main_core_naive_count(config);
    let units = main_core_parse_unit_count(config);
    if naive == 0 {
        return format!(
            "sing-box 起核超时：管理 API {api_port} 在 {budget_ms}ms 内未就绪。\
             本次下发 {units} 个出站/端点、其中 naive 出站 0 个 ⇒ 就绪门就是最低的 \
             {CORE_READY_TIMEOUT_FLOOR_MS}ms，与订阅规模无关。\
             请转查端口占用、TUN 网卡/提权，以及内核日志里的启动错误。"
        );
    }
    let estimate_ms = core_startup_estimate_ms(MAIN_CORE_STARTUP_FIXED_MS, units, naive);
    let engine_ms = (naive as u64).saturating_mul(CORE_STARTUP_PER_NAIVE_MS);
    format!(
        "sing-box 起核超时：管理 API {api_port} 在 {budget_ms}ms 内未就绪。\
         本次下发 {units} 个出站/端点，其中 {naive} 个是 naive —— 每个 naive 出站都是一个独立 \
         Cronet Engine，内核在绑定入站之前逐个串行创建，估算本次起核需 {estimate_ms}ms\
         （其中 naive 一项就占 {engine_ms}ms），故就绪门已按本次规模从 \
         {CORE_READY_TIMEOUT_FLOOR_MS}ms 放宽到 {budget_ms}ms，仍未等到。\
         naive 节点每少一个省约 {CORE_STARTUP_PER_NAIVE_MS}ms：请减少本次启用的 naive 节点数、\
         或改选其他协议的节点后重试；若 naive 节点本就不多，再转查端口占用、TUN 网卡/提权与内核日志。"
    )
}

/// One retry leg's independently allocated loopback listeners. Keeping the
/// names here prevents the API/update/probe ports from being transposed by a
/// positional return value when a retry regenerates the core configuration.
pub(super) struct StartPorts {
    pub(super) api: u16,
    pub(super) update_in: u16,
    pub(super) subscription_update_in: u16,
    pub(super) probe_proxy: Option<u16>,
    pub(super) probe_pool: Vec<u16>,
}

/// Primary endpoints stay retired until this app process exits. No failure or
/// cancellation may return a port to a later main's lazy controller transport.
pub(super) fn allocate_primary_api_port<P: FreePortProvider>(
    ledger: &PrimaryApiPortLedger,
    allocator: &PortAllocator<P>,
    exclusions: &PortExclusions,
) -> Result<ResolvedPort, String> {
    ledger
        .allocate(allocator, exclusions)
        .map_err(|_| "管理 API 端口已耗尽；请完全退出应用后重试".to_string())
}

/// Adds one exclusion to the fixed-size core-supervisor port book without
/// changing its public contract. Used only for the optional probe pool after
/// the essential subscription port has already been allocated.
struct PortProviderExcluding {
    excluded: u16,
}

impl FreePortProvider for PortProviderExcluding {
    fn try_allocate(&self) -> Option<u16> {
        let port = FreePortProvider::try_allocate(&TokioPortProvider)?;
        (port != self.excluded).then_some(port)
    }
}

/// 槽位上限拿不到那么多端口时退到的池大小（槽位上限按平台取值之前的固定值）。
const PROBE_POOL_FALLBACK_SIZE: usize = 16;

/// 申请「出口探针口 + 测速池」共 `slots + 1` 个互异回环口。整批申请是「任何一个拿不到就全部放弃」，
/// 槽位上限越高越容易撞上；所以按上限失败时再按 [`PROBE_POOL_FALLBACK_SIZE`] 要一次，仍失败才是空池。
pub(super) fn allocate_probe_ports<P: FreePortProvider>(
    allocator: &PortAllocator<P>,
    exclusions: &PortExclusions,
    slots: usize,
) -> Vec<u16> {
    let ports = allocator.resolve_distinct_free_ports(exclusions, slots + 1);
    if !ports.is_empty() || slots <= PROBE_POOL_FALLBACK_SIZE {
        return ports;
    }
    let ports = allocator.resolve_distinct_free_ports(exclusions, PROBE_POOL_FALLBACK_SIZE + 1);
    if !ports.is_empty() {
        log::warn!("测速池按 {slots} 个槽申请端口失败，降到 {PROBE_POOL_FALLBACK_SIZE} 个槽");
    }
    ports
}

/// 网络场景 canary 入站只听 UDP：候选口按 **UDP** 可绑来取（TCP 口空闲说明不了 UDP 口空闲），
/// 其余同 [`PortProviderExcluding`]。
struct UdpPortProviderExcluding {
    excluded: u16,
}

impl FreePortProvider for UdpPortProviderExcluding {
    fn try_allocate(&self) -> Option<u16> {
        let port = std::net::UdpSocket::bind(("127.0.0.1", 0))
            .and_then(|s| s.local_addr())
            .ok()?
            .port();
        (port != self.excluded).then_some(port)
    }
}
/// 就绪轮询间隔。
///
/// # 为什么是 50 而非 上游的 500（**刻意分歧**，非移植疏漏）
///
/// 本值只决定**发现就绪的延迟**，不决定能等多久（那是 [`CORE_READY_TIMEOUT_FLOOR_MS`] 起算的
/// [`main_core_ready_timeout_ms`]）。实测管理 API 口
/// 在 97–221ms 就已 listen，而 500ms 的栅格把「已经就绪」的事实压到下一个刻度才发现 → 平均白等
/// ~250ms、最坏 ~500ms，纯粹是采样精度造成的启动延迟。每次探测未就绪后，轮询休眠现为 50ms。
///
/// 每轮只做一次 loopback TCP connect，一旦可连即返回。若连接未立即失败（如 Windows），发现延迟还会
/// 包含当前探测的剩余时间，见 [`READY_PROBE_TIMEOUT`]。
///
/// 等待总时长由单调时钟上的截止时间控制。下限为 12s，配置规模较大时会延长。
pub(super) const CORE_READY_POLL_MS: u64 = 50;
/// 单次 loopback TCP 就绪探测超时。
///
/// Windows 端口尚未监听时，connect 可能一直挂到超时，即使下一次拨号已经能连上。Win180 的隔离回环
/// 对照验证了 80ms 可更快发现新监听。总等待仍由 [`main_core_ready_timeout_ms`] 决定。
pub(super) const READY_PROBE_TIMEOUT: Duration = if cfg!(target_os = "windows") {
    Duration::from_millis(80)
} else {
    Duration::from_millis(250)
};
/// **C6-5**：helper 起核时 daemon 侧 sing-box 早期 stdout/stderr 重定向的日志文件名（app 无法捕获 root
/// 受管核的管道，故经 helper 落文件；对齐 上游 `singbox_startup.log`）。落 `<configDir>/`。
pub(super) const SINGBOX_STARTUP_LOG: &str = "singbox-startup.log";
/// `sing-box check` 成功缓存。只缓存“同一核二进制 + 除运行期随机端口外完全相同的生成配置”；
/// 任一结构字段或核身份变化都重新真跑 check。
pub(super) const KERNEL_GATE_CACHE_FILE: &str = "singbox-check-cache.json";
pub(super) const KERNEL_GATE_CACHE_SCHEMA: u32 = 3;

/// 一次已成功 `sing-box check` 的可持久身份。
///
/// 缓存是纯性能提示，不是信任根：缺失、损坏、元数据读不到一律 miss；真正起核仍保留既有
/// readiness / FATAL / 出口自证链。`config_sha256` 来自**最终生成配置**，只抹去每轮必变、但不改变
/// schema 接受性的本地随机端口，避免用过宽的用户配置投影冒充内核实际收下的 JSON。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct KernelGateCacheRecord {
    pub(super) schema: u32,
    pub(super) binary_path: String,
    pub(super) binary_len: u64,
    pub(super) binary_sha256: String,
    pub(super) config_sha256: String,
}

/// [`code::HELPER_CORE_MISMATCH`] 的诊断文案（zh）；渲染端按稳定码取 i18n 键
/// `errors.helperCoreMismatch`，本串进日志与无 emitter 时的状态。
pub(super) fn helper_core_mismatch_message(why: &str) -> String {
    format!(
        "无法确认 Polaris 提权助手将要运行的内核就是本应用配套的内核，已拒绝以 TUN 模式启动：{why}。\
         请前往「设置 › Polaris 提权助手」检查受保护内核和服务状态。"
    )
}

fn helper_core_admission_code(detail: &str) -> Option<&'static str> {
    // The Start reply carries the enum's diagnostic form. Normalize its
    // leading marker to the same bounded kind parser used for CoreStatus.
    let marker = detail.strip_prefix("CORE_ADMISSION_")?.split_once(':')?.0;
    core_admission_marker_code(marker)
}

fn core_admission_marker_code(marker: &str) -> Option<&'static str> {
    use polaris_core_supervisor::admitted_payload::AdmissionErrorKind as Kind;

    let mut token = String::from("admission");
    for character in marker.chars() {
        if character.is_ascii_uppercase() {
            token.push('-');
        }
        token.push(character.to_ascii_lowercase());
    }
    Some(match Kind::from_status_token(&token)? {
        Kind::UnsupportedExactObject => code::CORE_ADMISSION_EXACT_OBJECT,
        Kind::UnsupportedCapability => code::CORE_ADMISSION_UNSUPPORTED_CAPABILITY,
        Kind::LoaderPolicy => code::CORE_ADMISSION_LOADER_POLICY,
        Kind::Busy => code::CORE_ADMISSION_BUSY,
        Kind::Unknown | Kind::Io => code::CORE_ADMISSION_UNAVAILABLE,
        Kind::Missing | Kind::Mismatch | Kind::Changed => return None,
    })
}

/// 抹去每轮起核必重新分配的本地端口；其余字段（含用户 mixed 端口、节点、规则、路径、secret）全保留。
pub(super) fn normalize_kernel_gate_config(value: &mut Value) {
    if let Some(inbounds) = value.get_mut("inbounds").and_then(Value::as_array_mut) {
        for inbound in inbounds {
            let dynamic = inbound
                .get("tag")
                .and_then(Value::as_str)
                .is_some_and(|tag| {
                    tag == "update-in"
                        || tag == "subscription-update-in"
                        || tag == polaris_config_engine::builder::helpers::PROBE_PROXY_INBOUND_TAG
                        || tag.starts_with("probe-in-")
                });
            if dynamic {
                if let Some(obj) = inbound.as_object_mut() {
                    obj.insert("listen_port".into(), Value::from(0));
                }
            }
        }
    }
    if let Some(services) = value.get_mut("services").and_then(Value::as_array_mut) {
        for service in services {
            if service.get("type").and_then(Value::as_str) == Some("api") {
                if let Some(obj) = service.as_object_mut() {
                    obj.insert("listen_port".into(), Value::from(0));
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) fn kernel_gate_cache_record(
    binary: &Path,
    config: &SingBoxConfig,
) -> Option<KernelGateCacheRecord> {
    let digest = crate::runtime::tls_fingerprints::binary_digest(binary).ok()?;
    kernel_gate_cache_record_with_digest(binary, serde_json::to_value(config).ok()?, &digest, &[])
}

fn kernel_gate_cache_record_with_digest(
    binary: &Path,
    mut normalized: Value,
    digest: &str,
    builtin_source_digests: &[String],
) -> Option<KernelGateCacheRecord> {
    let metadata = std::fs::metadata(binary).ok()?;
    let binary_path = binary
        .canonicalize()
        .unwrap_or_else(|_| binary.to_path_buf())
        .to_string_lossy()
        .into_owned();
    normalize_kernel_gate_config(&mut normalized);
    let normalized = serde_json::to_vec(&(normalized, builtin_source_digests)).ok()?;
    Some(KernelGateCacheRecord {
        schema: KERNEL_GATE_CACHE_SCHEMA,
        binary_path,
        binary_len: metadata.len(),
        binary_sha256: digest.to_owned(),
        config_sha256: polaris_updater::verify::sha256_hex(&normalized),
    })
}

fn canonical_builtin_source<'a>(source: &'a RuleSet, rules_dir: &str) -> Option<&'a str> {
    let builtin =
        polaris_config_engine::user_config::builtin_geo_rulesets::find_builtin(&source.tag)?;
    let path = source.path.as_deref()?;
    (source.type_field == "local"
        && source.format == "binary"
        && path == format!("{rules_dir}/{}", builtin.file_name))
    .then_some(path)
}

pub(super) fn rejected_builtin_source(
    config: &SingBoxConfig,
    rules_dir: &str,
    ordinal: usize,
) -> Option<String> {
    let source = config.route.as_ref()?.rule_set.as_ref()?.get(ordinal)?;
    canonical_builtin_source(source, rules_dir)?;
    Some(source.tag.clone())
}

pub(super) fn builtin_source_digests(
    config: &SingBoxConfig,
    rules_dir: &str,
) -> Option<Vec<String>> {
    use polaris_config_engine::user_config::rule::RULE_RESOURCE_MAX_BYTES;
    use std::io::Read as _;

    config
        .route
        .iter()
        .flat_map(|route| route.rule_set.iter().flatten())
        .filter_map(|source| canonical_builtin_source(source, rules_dir))
        .map(|path| {
            let meta = std::fs::metadata(path).ok()?;
            let limit = RULE_RESOURCE_MAX_BYTES as u64;
            (meta.is_file() && meta.len() <= limit).then_some(())?;
            let file = std::fs::File::open(path).ok()?;
            polaris_updater::verify::sha256_reader_hex(file.take(limit + 1)).ok()
        })
        .collect()
}

#[cfg(any(desktop, target_os = "ios", test))]
pub(super) fn builtin_rule_check_config(
    tags: impl IntoIterator<Item = String>,
    rules_dir: &str,
) -> Option<SingBoxConfig> {
    use polaris_config_engine::user_config::{
        builtin_geo_rulesets::find_builtin,
        rule::{resource_file_usable, RuleResourceFormat},
    };

    // Only construct the given factory rule sources. The probe has no
    // listeners, DNS transport, or node credentials.
    let sources: Vec<_> = tags
        .into_iter()
        .filter_map(|tag| {
            let builtin = find_builtin(&tag)?;
            let path = format!("{rules_dir}/{}", builtin.file_name);
            resource_file_usable(Path::new(&path), RuleResourceFormat::Binary).then(|| {
                serde_json::json!({"tag": tag, "type": "local", "format": "binary", "path": path})
            })
        })
        .collect();
    if sources.is_empty() {
        return None;
    }
    serde_json::from_value(serde_json::json!({
        "log": { "level": "warn", "timestamp": false },
        "inbounds": [],
        "outbounds": [{ "tag": "direct", "type": "direct" }],
        "route": { "rule_set": sources, "rules": [], "final": "direct" }
    }))
    .ok()
}

/// One check config per built-in source this generation uses: the legacy
/// router stops at its first bad source, so a shared config hides the rest.
#[cfg(any(target_os = "ios", test))]
pub(super) fn ios_rule_check_configs(
    config: &SingBoxConfig,
    rules_dir: &str,
) -> Vec<SingBoxConfig> {
    config
        .route
        .iter()
        .flat_map(|route| route.rule_set.iter().flatten())
        .filter(|source| canonical_builtin_source(source, rules_dir).is_some())
        .filter_map(|source| builtin_rule_check_config([source.tag.clone()], rules_dir))
        .collect()
}

/// Built-ins named by the provider's per-source Libbox checks, in one set so
/// the start regenerates once. Only a decisive `Rejected` attributes; a
/// timeout or internal failure is no conclusion and the start activates as is.
#[cfg(any(target_os = "ios", test))]
pub(super) fn ios_preflight_rejections<'a>(
    checks: &[SingBoxConfig],
    results: impl IntoIterator<Item = (&'a str, &'a str)>,
    rules_dir: &str,
) -> BTreeSet<String> {
    checks
        .iter()
        .zip(results)
        .filter(|(_, (validation, _))| *validation == "Rejected")
        .filter_map(|(check, (_, error))| {
            rejected_builtin_source(check, rules_dir, legacy_rule_source_ordinal(error)?)
        })
        .collect()
}

#[cfg(any(target_os = "ios", test))]
fn ios_required_endpoint_tags(config: &SingBoxConfig) -> BTreeSet<&str> {
    use polaris_config_engine::builder::helpers::PROBE_POOL_SELECTOR_TAG_PREFIX;

    fn collect_routes<'a>(rules: &'a [RouteRule], tags: &mut BTreeSet<&'a str>) {
        for rule in rules {
            tags.extend(rule.outbound.as_deref());
            tags.extend(rule.preferred_by.iter().flatten().map(String::as_str));
            if let Some(children) = &rule.rules {
                collect_routes(children, tags);
            }
        }
    }

    let mut tags = BTreeSet::new();
    if let Some(route) = &config.route {
        tags.extend(route.final_outbound.as_deref());
        collect_routes(&route.rules, &mut tags);
        for source in route.rule_set.iter().flatten() {
            tags.extend(source.http_client.as_ref().map(|http| http.detour.as_str()));
        }
    }
    for server in config.dns.iter().flat_map(|dns| &dns.servers) {
        tags.extend(server.detour.as_deref());
        tags.extend(server.endpoint.as_deref());
    }
    for service in config.services.iter().flatten() {
        if let Some(http) = service
            .dashboard
            .as_ref()
            .and_then(|dashboard| dashboard.http_client.as_ref())
        {
            tags.insert(http.detour.as_str());
        }
    }
    for outbound in &config.outbounds {
        tags.extend(outbound.detour.as_deref());
        tags.extend(outbound.default.as_deref());
        // A generated group's choices are not mandatory edges. Regeneration
        // rejects empty auto scopes, and a pinned default is protected above.
        if outbound.tag != PROXY_SELECTOR_TAG
            && !outbound.tag.starts_with("rule-sel-")
            && !outbound.tag.starts_with(PROBE_POOL_SELECTOR_TAG_PREFIX)
            && !outbound
                .tag
                .starts_with(polaris_config_engine::user_config::auto_select::TAG_PREFIX)
        {
            tags.extend(outbound.outbounds.iter().flatten().map(String::as_str));
        }
    }
    // Any detour points to a surviving client. Protect every edge, including chains.
    tags.extend(
        config
            .endpoints
            .iter()
            .flatten()
            .filter_map(|ep| ep.detour.as_deref()),
    );
    tags
}

#[cfg(any(target_os = "ios", test))]
pub(super) fn ios_ikev2_check_configs(
    config: &SingBoxConfig,
    saved: &UserConfig,
    id_to_tag: &BTreeMap<String, String>,
) -> Vec<SingBoxConfig> {
    use polaris_config_engine::user_config::{
        auto_select,
        server_config::{is_mesh_node, Protocol},
    };

    if id_to_tag.is_empty() {
        return Vec::new();
    }
    // With automatic selection on, the confirmed first choice is a member
    // of URLTest, not the wrapper's default. Protect it just like a manual pin.
    let pins: BTreeSet<_> = auto_select::referenced_targets(saved)
        .iter()
        .filter_map(|target| auto_select::pin(saved, target))
        .collect();
    let candidates: BTreeSet<&str> = saved
        .servers
        .iter()
        .filter(|server| {
            server.protocol == Protocol::Ikev2Client
                && saved.effective_selected_server_id() != Some(server.id.as_str())
                && !pins.contains(server.id.as_str())
                && !is_mesh_node(server)
                && server.mesh_inbound_policy.is_none()
        })
        .filter_map(|server| id_to_tag.get(&server.id).map(String::as_str))
        .collect();
    if candidates.is_empty() {
        return Vec::new();
    }
    let required = ios_required_endpoint_tags(config);
    config
        .endpoints
        .iter()
        .flatten()
        .filter(|endpoint| {
            endpoint.type_field == "ikev2-client"
                && candidates.contains(endpoint.tag.as_str())
                && !required.contains(endpoint.tag.as_str())
                && !endpoint_requests_system_interface(endpoint)
        })
        .filter_map(|endpoint| {
            // Libbox only constructs and disposes this client. Keep the detour
            // dialer branch without loading the real upstream client's settings.
            let mut endpoint = endpoint.clone();
            if endpoint.detour.as_ref().is_some_and(|tag| !tag.is_empty()) {
                endpoint.detour = Some(DIRECT_TAG.to_owned());
            }
            endpoint.domain_resolver = None;
            serde_json::from_value(serde_json::json!({
                "log": { "level": "warn", "timestamp": false, "disabled": true },
                "inbounds": [],
                "outbounds": [{ "tag": DIRECT_TAG, "type": "direct" }],
                "endpoints": [endpoint],
            }))
            .ok()
        })
        .collect()
}

#[cfg(any(target_os = "ios", test))]
pub(super) fn ios_ikev2_preflight_rejections<'a>(
    checks: &[SingBoxConfig],
    results: impl IntoIterator<Item = (&'a str, &'a str)>,
    tag_to_id: &BTreeMap<String, String>,
    selected_server_id: Option<&str>,
) -> BTreeMap<String, InvalidNode> {
    let already_peeled = BTreeSet::new();
    checks
        .iter()
        .zip(results)
        .filter_map(|(check, (validation, error))| {
            let first_line = error.lines().next()?;
            if validation != "Rejected"
                || !(first_line.starts_with("initialize endpoint[")
                    || first_line.starts_with("decode config: endpoints["))
            {
                return None;
            }
            let rejection = polaris_core_supervisor::parse_kernel_rejection(first_line)?;
            if rejection.array != RejectedArray::Endpoints {
                return None;
            }
            let PeelTarget::Peel { id, tag } = classify_peel_target(
                &rejection,
                check,
                tag_to_id,
                selected_server_id,
                &already_peeled,
            ) else {
                return None;
            };
            Some((
                id.clone(),
                InvalidNode {
                    id,
                    tag,
                    reason: INVALID_REASON_KERNEL_REJECTED,
                },
            ))
        })
        .collect()
}

#[cfg(any(target_os = "ios", test))]
pub(super) fn ios_preflight_keeps_other_endpoints(
    original: &SingBoxConfig,
    regenerated: &SingBoxConfig,
    peeled: &BTreeMap<String, InvalidNode>,
) -> bool {
    let tags: BTreeSet<&str> = peeled.values().map(|node| node.tag.as_str()).collect();
    // The original Tailscale reservation also binds the complete configuration of
    // each endpoint it covers. Removing an unused IKEv2 must preserve those bytes.
    original
        .endpoints
        .iter()
        .flatten()
        .filter(|ep| !tags.contains(ep.tag.as_str()))
        .eq(regenerated.endpoints.iter().flatten())
        && regenerated
            .outbounds
            .iter()
            .all(|out| !tags.contains(out.tag.as_str()))
}

pub(super) fn load_kernel_gate_cache(path: &Path) -> Option<KernelGateCacheRecord> {
    let raw = std::fs::read_to_string(path).ok()?;
    let record: KernelGateCacheRecord = serde_json::from_str(&raw).ok()?;
    (record.schema == KERNEL_GATE_CACHE_SCHEMA).then_some(record)
}

pub(super) fn persist_kernel_gate_cache(
    path: &Path,
    record: &KernelGateCacheRecord,
) -> Result<(), String> {
    let content = serde_json::to_string(record)
        .map_err(|e| format!("序列化 sing-box check 缓存失败: {e}"))?;
    let suffix = polaris_store::fs::random_tmp_suffix();
    polaris_store::atomic_write_plan(path, &suffix, &content)
        .execute(&polaris_store::StdFs)
        .map_err(|e| format!("持久化 sing-box check 缓存失败 {}: {e}", path.display()))
}

/// [`ProxyErrorEmitter::prompt_helper_gate`](super::ProxyErrorEmitter::prompt_helper_gate) 的用户决策（移植 上游 `'proceed' | 'abort'`）。
///
/// **刻意只有两值**：上游的第三个选项「本次用系统授权启动」对应 osascript/UAC/setcap 回退路径，
/// Polaris 尚未移植该回退（见交付说明）。给一个点了没用的按钮比不给更糟 —— 值域忠实反映**本仓真有的
/// 能力**，而不是照抄上游的按钮数。
/// `Default` = [`Abort`](HelperGateDecision::Abort)：任何「没能真问到用户」的路径都必须落在
/// **不装、不起核**这一侧。默认 `Proceed` 会让缺省值悄悄替用户按下「安装」（弹系统授权框）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HelperGateDecision {
    /// Keep the installer's user-registration error if readiness is still absent.
    RegistrationFailed,
    /// 用户确认 → 已就地尝试授权安装。**不代表安装成功**：成败由调用方复检 helper 状态裁定
    /// （起核门仍须回读状态，安装失败时不得继续 spawn）。
    Proceed,
    /// 用户取消 → 干净终态 [`code::HELPER_GATE_ABORTED`]，本次不起核。
    #[default]
    Abort,
}

/// **C6-5 起核路由决策（纯函数）**：是否经提权 helper 起核（而非 [`TokioSpawner`] 直起）。
///
/// 判据：三桌面平台只有 TUN 经 helper；系统代理 / 手动由 App 以用户身份直起
/// （Linux 为 sealed-FD，macOS/Windows 为哈希核对后按路径执行）。
/// Mobile/unknown platform behavior remains on its existing direct/libbox route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ExecutionRoute {
    DirectAdmitted,
    PrivilegedHelper,
}
pub(super) fn execution_route(mode: ProxyModeType, platform: Platform) -> ExecutionRoute {
    if mode.effective_on(platform).is_tun()
        && matches!(platform, Platform::Mac | Platform::Win | Platform::Linux)
    {
        ExecutionRoute::PrivilegedHelper
    } else {
        ExecutionRoute::DirectAdmitted
    }
}
pub(super) fn should_start_via_helper(mode: ProxyModeType, platform: Platform) -> bool {
    execution_route(mode, platform) == ExecutionRoute::PrivilegedHelper
}

/// Select the resolved owner before TUN creation. This is intent, not a takeover receipt.
pub(super) fn linux_helper_resolved_owner(platform: Platform, mode: ProxyModeType) -> bool {
    match platform {
        Platform::Linux => should_start_via_helper(mode, platform),
        Platform::Mac | Platform::Win | Platform::Android | Platform::Ios | Platform::Other => {
            false
        }
    }
}

/// **已装 helper「该不该提示升级」的纯判定**（与 [`should_start_via_helper`] 同层）。
///
/// 判据 = 本次执行路由确实需要 helper **且** helper 已装 **且** 可升级。
/// 三个合取项各有各的牙：
/// - 删 `should_start_via_helper` → 不经 helper 的起核路径也弹升级框；
/// - 删 `installed` → 未装时也命中，与 [`ProxyRuntime::run_helper_gate`] 的「去装」腿撞车
///   （用户连点两个框，且第二个框问的是一件此刻无意义的事）；
/// - 删 `upgradeable` → 每次经 helper 起核都弹，已装且最新的绝大多数用户被恒骚扰。
///
#[must_use]
pub(super) fn should_prompt_helper_upgrade(
    mode: ProxyModeType,
    platform: Platform,
    status: &HelperStatusSnapshot,
) -> bool {
    should_start_via_helper(mode, platform) && status.installed && status.upgradeable
}

/// 起核前能力探测没通过时落哪个码（纯函数）。
///
/// 已装的助手明确不认识探测命令 = 它太旧，这台机器上经助手起核不可能成功。用户要做的与
/// 「没装」是同一件事（去「设置 › Helper」装 / 升级），重试同样无用，故落
/// [`code::HELPER_NOT_INSTALLED`]：渲染端据它给出指向助手设置页的引导，崩溃自愈据它立即收手。
/// 落 [`code::STARTUP_FAILED`] 的话用户看到的是「检查服务器配置」，指错了方向。
///
/// 其余情形（通信失败、既有 custody 未清）断言不了「助手太旧」，仍是笼统的启动失败。
pub(super) fn birth_capability_error_code(
    error: &crate::runtime::helper::BirthCapabilityError,
) -> &'static str {
    match error {
        crate::runtime::helper::BirthCapabilityError::HelperOutdated(_) => {
            code::HELPER_NOT_INSTALLED
        }
        crate::runtime::helper::BirthCapabilityError::Unavailable(_) => code::STARTUP_FAILED,
        crate::runtime::helper::BirthCapabilityError::SlotOccupied(_) => code::HELPER_CORE_OCCUPIED,
    }
}

/// 一次性闸门的**领取**动作：`true` = 本次领到（可以做那件只做一次的事），`false` = 已被领走。
///
/// 抽成自由函数而不是就地写 `swap`，是为了让「第二次必须领不到」这条属性能被**直接**证伪 ——
/// 埋在 `maybe_prompt_helper_upgrade` 里的一句 `swap` 只能靠端到端观测间接推断，而
/// 「没弹第二次」与「压根没弹过」在那种观测下长得一样。
pub(super) fn claim_once(flag: &AtomicBool) -> bool {
    !flag.swap(true, Ordering::SeqCst)
}

tokio::task_local! {
    /// **本次起核的交互性**（移植 上游 `start(config, {interactive:false})`，`ProxyManager.ts:1475`）。
    ///
    /// 未设置 ⟺ 交互式（默认）：[`ProxyRuntime::run_helper_gate`] 该弹框就弹框。
    /// 设为 `false` ⟺ 非交互：不弹框，直接报告缺失的前置条件。
    /// **唯一置位者是崩溃自愈重启腿**（[`ProxyRuntime::run_crash_recovery`]）：崩溃循环里凭空弹系统
    /// 授权框（最多连弹 `MAX_RESTART_COUNT` 次）比断流更糟 —— 用户没做任何操作，却被反复索要密码。
    ///
    /// **为什么是 task-local 而不是 runtime 上的 `AtomicBool` 字段**（根因，A2）：交互性是**这一次调用
    /// 的属性**，不是运行时的属性。挂成运行时全局字段有两个必然缺陷：
    /// 1. **跨调用污染**：`LifecycleGate` 只是深度计数器、不是互斥锁，并发 `start` 完全可能同时在飞。
    ///    崩溃自愈的 `restart()`（stop + start + 最多 3 轮重试与就绪等待，可达数十秒）整段置位期间，
    ///    用户**手动点连接**会读到同一个标记 → 门被误抑制、直接落 `HELPER_NOT_INSTALLED`，用户的显式
    ///    交互请求被当成非交互自愈处理（正是本门要消灭的行为）。
    /// 2. **嵌套解除**：字段版用 `Drop` 无条件 `store(false)` 而非计数递减，两个抑制作用域重叠时内层
    ///    退场会提前解除外层。
    ///
    /// task-local 天然随调用链传递、随作用域嵌套、且**不跨任务泄漏** —— 别的任务里的 `start` 读不到，
    /// 上面两条缺陷从物理上不再存在。任意 `tokio::spawn` 不自动继承；normal Start producer
    /// 延续当前起核请求，因此注册时捕获交互性，并在其任务内显式恢复非交互作用域。
    static HELPER_GATE_INTERACTIVE: bool;
}

/// 当前调用链是否为交互式起核。**未设置 = 交互式**（默认放行弹框）：绝大多数入口（IPC / 托盘 /
/// 启动自动连接 / switchMode 去抖重启）都不显式声明，它们全是用户驱动的，默认必须能弹框。
pub(super) fn helper_gate_interactive() -> bool {
    HELPER_GATE_INTERACTIVE.try_with(|v| *v).unwrap_or(true)
}

/// 单测态未注入假核时，[`ProxyRuntime::core_binary_for_start`] 的固定错误文案。
///
/// **必须是固定文案**（而非复用解析器的 "未找到 sing-box 二进制…"）：守这道门的回归测试断言的正是
/// 这句话。若断言只写 `is_err()`，那么在 `resources/` 为空的机器上，门被删掉后测试依然绿
/// （解析器自己也返 Err）—— 门就成了只在装了核的机器上才有牙的门，而那恰恰是最不会被本地跑到的环境。
#[cfg(test)]
pub(super) const TEST_CORE_NOT_INJECTED: &str = "单测态禁止解析真实核二进制：请经 ProxyRuntime::core_binary_override 注入假核（防单测漏出真 sing-box 进程）";

/// 在**非交互**语境下跑一段起核/重启（崩溃自愈专用）：本调用链全程抑制 TUN 提权引导弹框。
///
/// 作用域即 future 本身：`fut` 内（含其 `await` 出去的任意深度）读到 `false`，`fut` 一结束（含中途
/// `return` / panic 展开）作用域随栈销毁 —— 没有「忘了复位 → 标记永久粘住 → 此后所有入口的引导门静默
/// 失效」这类形态可言。嵌套调用天然是栈式的，内层退场绝不会解除外层（旧的 `AtomicBool` + 无条件
/// `Drop::store(false)` 版本会）。
pub(super) async fn with_helper_gate_suppressed<F, T>(fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    HELPER_GATE_INTERACTIVE.scope(false, fut).await
}

pub(super) struct StartupRuntimePairing {
    pairing: super::runtime_config::RuntimePairing,
    pub(super) control: Arc<SingBoxApiClient>,
    pub(super) active: Option<polaris_singbox_grpc::daemon::RuntimeIdentity>,
    control_revision: u64,
}

/// 一次就绪里只有起核腿才知道的几项；接管来的核用默认值。
#[derive(Default)]
pub(super) struct ReadyCoreFacts {
    pub(super) captured_core_sha256: Option<(u64, String)>,
    pub(super) doh_blocked: bool,
    pub(super) restore_applied: bool,
    pub(super) mesh_route: Option<(super::mesh_route_report::MeshRouteRunEvidence, bool)>,
}

pub(super) const fn writes_startup_config_file(platform: Platform) -> bool {
    match platform {
        Platform::Android | Platform::Ios => false,
        Platform::Linux | Platform::Mac | Platform::Win | Platform::Other => true,
    }
}

impl ProxyRuntime {
    pub(super) fn publish_startup_running<Commit: FnOnce()>(
        &self,
        new_status: &ProxyStatus,
        prepare_snapshots: impl FnOnce() -> Commit,
    ) -> Result<(), &'static str> {
        // The caller holds the generation publication lock. Capture the exact
        // binding before waiting on snapshot and status writers.
        let (control, lease) = self
            .managed_api_call(new_status.clash_api_port)?
            .ok_or("runtime baseline unavailable")?;
        let publish_snapshots = prepare_snapshots();
        let new_status = new_status.clone();
        let mut status = self.status.write().map_err(|_| "status unavailable")?;
        // This is the readiness commit point. Keep the status writer until
        // the prepared snapshot assignments are complete.
        lease.publish_startup_if_live(&control, || *status = new_status)?;
        publish_snapshots();
        Ok(())
    }

    pub(super) async fn confirm_startup_runtime_pairing(
        &self,
        generated: &SingBoxConfig,
        generation: u64,
        deadline: std::time::Instant,
    ) -> Result<StartupRuntimePairing, String> {
        use super::runtime_config::{observe_runtime_pairing, RuntimePairingError};
        let failure = || "CORE_BUNDLE_MISMATCH: 配套内核运行协议或实例未确认".to_owned();
        let service = generated
            .services
            .as_ref()
            .and_then(|services| services.iter().find(|service| service.type_field == "api"))
            .ok_or_else(failure)?;
        let secret = service
            .secret
            .as_deref()
            .filter(|secret| !secret.is_empty())
            .ok_or_else(failure)?;
        let admission = async {
            let client = SingBoxApiClient::connect_captured(
                ManagementEndpoint::new("127.0.0.1", service.listen_port),
                secret.to_owned(),
            )
            .await
            .map_err(|_| failure())?;
            loop {
                if self.gate.generation() != generation {
                    return Err(failure());
                }
                let capabilities = client
                    .get_runtime_capabilities()
                    .await
                    .map_err(|_| failure())?;
                match observe_runtime_pairing(&capabilities) {
                    Ok(pairing) => {
                        return Ok(StartupRuntimePairing {
                            pairing,
                            control: Arc::new(client),
                            active: capabilities.active,
                            control_revision: capabilities.control_revision,
                        });
                    }
                    Err(RuntimePairingError::Starting) => {
                        sleep_unless_superseded_on(
                            &self.gate,
                            &self.gen_changed,
                            generation,
                            Duration::from_millis(CORE_READY_POLL_MS),
                        )
                        .await;
                    }
                    Err(RuntimePairingError::Invalid) => return Err(failure()),
                }
            }
        };
        tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), admission)
            .await
            .map_err(|_| failure())?
    }

    fn helper_execution_for_start(&self, mode: ProxyModeType) -> bool {
        should_start_via_helper(mode, self.helper.platform())
    }

    #[cfg(not(test))]
    pub(super) fn core_binary_for_start(&self) -> Result<PathBuf, String> {
        resolve_core_binary()
    }

    /// 本次起核要 spawn 的核二进制（**单测态：注入才给，否则拒**）。
    ///
    /// 单测只认 `core_binary_override` 注入的假核；**未注入即 Err，绝不回落 [`resolve_core_binary`]**。
    /// 根因（本 fn 存在的全部理由）：起核路径是单测里唯一会真 `Command::spawn` 出核进程的地方，而
    /// [`TokioSpawner`] 造出的 `Child` **没有 `kill_on_drop`**（见 `core_supervisor::stale_core` 的边界
    /// 声明：孤儿核靠下次启动的收割器兜，不靠 Drop）。于是「单测解析到真核」必然长成漏进程：
    /// 测试跑完 → tokio runtime 与 `ProxyRuntime` 一起销毁 → 没人调 `stop()` → 真 sing-box 继续跑，
    /// 而它的临时配置目录已被 fixture 删掉（实测形态：`sing-box run -c <已删目录>/singbox-runtime.json`）。
    ///
    /// **为什么必须堵在这里、而不是让 `resolve_core_binary` 测试态返假核**：返假核只是把「漏真核」换成
    /// 「漏假核」，spawn 这一步还在；而这里 deny-by-default 是把「单测起核进程」整类消灭。
    ///
    /// **为什么不是「哪条测试写错了就改哪条」**：那条测试（`helper_gate_never_prompts_for_non_tun_mode`）
    /// 的注释白纸黑字写着「起核会继续往下走并因**本机无核二进制**失败」—— 假设的是开发机 `resources/`
    /// 是空的。装了核的机器（mac 真机 / 跑过 `fetch-core.mjs` 的 CI）上该假设当场失效，而测试**照常全绿**，
    /// 只是多漏一个进程。这类「绿而带副作用」的坑不可能靠逐条 review 兜住，只能靠这道门。
    #[cfg(test)]
    pub(super) fn core_binary_for_start(&self) -> Result<PathBuf, String> {
        self.core_binary_resolution_calls
            .fetch_add(1, Ordering::SeqCst);
        self.core_binary_override
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .ok_or_else(|| TEST_CORE_NOT_INJECTED.to_string())
    }

    fn report_helper_gate_failure(
        &self,
        status: &HelperStatusSnapshot,
        generation: u64,
    ) -> StartError {
        let (message, code) = if status.installed
            && status.upgradeable
            && crate::runtime::helper::uses_trusted_release_registration(self.helper.platform())
        {
            (
                "需要升级 Polaris 提权助手才能登记选定的内核",
                code::HELPER_UPGRADE_REQUIRED,
            )
        } else if !status.installed || status.upgradeable {
            (HELPER_NOT_INSTALLED_MSG, code::HELPER_NOT_INSTALLED)
        } else if HelperInstallMode::for_install_status(status) == HelperInstallMode::CoreOnly {
            ("本应用选定的内核尚未安装", code::HELPER_CORE_ABSENT)
        } else {
            match status.selected_core.as_ref() {
                Some(core) if core.state == SelectedCoreState::Invalid => {
                    ("已安装内核未通过内容核验", code::HELPER_CORE_INVALID)
                }
                core => {
                    let code = core
                        .and_then(|core| core.admission.as_deref())
                        .and_then(core_admission_marker_code)
                        .unwrap_or(code::CORE_ADMISSION_UNAVAILABLE);
                    ("选定内核当前无法用于本次连接", code)
                }
            }
        };
        self.set_error_if_current(generation, message, code);
        StartError::coded(message, code)
    }

    /// **TUN 提权引导门**（起核汇流点；移植 上游 `ProxyManager.maybePromptHelperGate`，:1475-1497）。
    ///
    /// 判定 → 弹框 → 就地授权安装 → **复检** → 原地放行/终态，一次调用走完 上游的第 2/5/6/7/9 步：
    ///
    /// | 情形 | 结果 |
    /// |---|---|
    /// | 非 TUN / 平台无 helper 实现 | `Ok(())` 放行（零弹框、零系统调用） |
    /// | 助手兼容且选定内核已安装 | `Ok(())` 放行（一次 `status()`，零弹框） |
    /// | macOS / Windows 助手已装，新目录缺少客户端凭据且无内核准入错误 | 复用原生修复流程，完成授权后复检 |
    /// | **已装但可升级，选定内核不缺失** | 温和提示腿（[`maybe_prompt_helper_upgrade`](Self::maybe_prompt_helper_upgrade)），**恒 `Ok(())`** |
    /// | 助手已装，但选定内核缺失 | 先由现有助手登记并读回；仅确认助手缺少必要能力时提示升级 |
    /// | 需要门但被非交互抑制（崩溃自愈），或 emitter 未接线 | 报告缺失的前置条件 |
    /// | 用户取消 | `Err` + [`code::HELPER_GATE_ABORTED`] |
    /// | 用户确认 → 装上了 | `Ok(())`，**原地继续起核**（不要求用户再点一次连接） |
    /// | 用户确认 → 仍不可用 | 根据复检快照报告失败 |
    ///
    /// **确认后必须复检、不得直接放行**（这是本方法最容易被写错的一行）：`prompt_helper_gate` 返回
    /// `Proceed` 只代表「用户点了安装」，不代表装成功（授权框可被系统拒绝、脚本可失败）。不复检就直接
    /// 往下走，会拿着仍不存在的 helper 去 `spawn_core_via_helper`，用户拿到的又是裸 socket ENOENT ——
    /// 正是本门当初要消灭的东西。
    ///
    /// **`spawn_blocking`**：`prompt_helper_gate` 内含原生模态 `blocking_show` + osascript 授权
    /// （可阻塞 30s+）。在 async runtime 线程上直调会阻塞整个 worker；在 Tauri 主线程上调
    /// `blocking_show` 会死锁。故整段挪进阻塞线程池。
    ///
    /// **已知边界：本门无超时上限（A3，刻意不做）**。用户把系统模态晾在后台不点 ⇒ 本门不返回 ⇒
    /// `LifecycleGate` 深度长期 >0 ⇒ 此期间 `switch_mode` / 去抖重启只置 pending 不执行（托盘切档位
    /// 表现为「点了排队但不动」）。**不加超时的理由**：`blocking_show` 与 `install()` 的系统授权框都
    /// 无法从别的线程取消，`spawn_blocking` 的任务也不因丢弃 JoinHandle 而中止。加超时只会得到
    /// 「运行时已判 `HELPER_GATE_ABORTED`，模态却还挂在用户屏幕上，点了『安装』照样装、装完却没核起来」
    /// 外加一条永久占用的阻塞池线程 —— 比排队更坏，且最可能命中的正是「用户正在输管理员密码」那一刻。
    /// 死锁风险已排除：`blocking_show` 跑在 tokio 阻塞池线程而非 Tauri 主线程，`panic=unwind` 下守卫的
    /// `Drop` 可靠。故这是**体验降级而非卡死**，等真机确认为高频痛点再动。
    pub(super) async fn run_helper_gate(
        self: &Arc<Self>,
        mode: ProxyModeType,
        generation: u64,
    ) -> Result<(), StartError> {
        // Only direct execution routes bypass the existing helper install/repair gate.
        if !self.helper_execution_for_start(mode) {
            return Ok(());
        }

        // `status()` 是一次系统调用（已装时还会 ping 一次 helper socket）。**只取这一份快照**，
        // 下面两条腿共用：分两次取不仅多付一次调用，还会让两条腿看到不一致的世界
        // （例如「判未装 → 弹安装框」与「判已装 → 弹升级框」同时成立）。
        let helper = Arc::clone(&self.helper);
        let mut status = tokio::task::spawn_blocking(move || helper.status())
            .await
            .map_err(|error| format!("helper readiness task failed: {error}"))?;
        if self.gate.generation() != generation {
            return Ok(());
        }
        // The service can survive an app identity change without a client
        // registration for the new directory. A failed handshake alone is
        // inconclusive when a credential is already present.
        if self.helper.platform().has_token_line()
            && status.installed
            && status.needs_repair
            && status.version.is_none()
            && status.selected_core.as_ref().is_some_and(|core| {
                core.state == SelectedCoreState::Unavailable && core.admission.is_none()
            })
            && self.helper.client_token_missing()
        {
            return self.prompt_missing_helper_core(status, generation).await;
        }
        use crate::runtime::helper::{
            can_try_trusted_release_registration, TrustedReleaseCore,
            TrustedReleaseRegistrationError,
        };
        let can_register = can_try_trusted_release_registration(self.helper.platform(), &status);
        if status.selected_core_missing() && can_register {
            let helper = Arc::clone(&self.helper);
            let registration =
                tokio::task::spawn_blocking(move || helper.prepare_trusted_release_core(false))
                    .await
                    .unwrap_or(Err(TrustedReleaseRegistrationError::Unavailable));
            if registration == Ok(TrustedReleaseCore::Registered) {
                if let Some(emitter) = self.error_emitter.get() {
                    emitter.emit_helper_core_registered();
                }
            }
            if self.gate.generation() != generation {
                return Ok(());
            }
            let (message, code) = match registration {
                Ok(TrustedReleaseCore::Ready | TrustedReleaseCore::Registered) => return Ok(()),
                Ok(result @ TrustedReleaseCore::LegacyHelper { .. })
                    if result.confirms_legacy_helper(&status) =>
                {
                    status.upgradeable = true;
                    return self.prompt_missing_helper_core(status, generation).await;
                }
                Err(TrustedReleaseRegistrationError::BundleMismatch) => (
                    "bundled Core does not match the selected release",
                    code::CORE_BUNDLE_MISMATCH,
                ),
                Err(TrustedReleaseRegistrationError::InvalidStoredCore) => (
                    "protected Core has not passed verification",
                    code::HELPER_CORE_INVALID,
                ),
                Ok(TrustedReleaseCore::LegacyHelper { .. })
                | Err(TrustedReleaseRegistrationError::Unavailable) => (
                    "could not verify and register the selected release Core",
                    code::HELPER_CORE_REGISTRATION_UNAVAILABLE,
                ),
            };
            self.set_error_if_current(generation, message, code);
            return Err(StartError::coded(message, code));
        }
        // A helper that can launch the current registered Core can continue
        // using it. Earlier protocol requirements still apply independently.
        if status.installed && !status.selected_core_missing() {
            // A usable registered Core does not require the new registration command.
            if !can_register {
                self.maybe_prompt_helper_upgrade(mode, &status).await;
            }
            return Ok(());
        }
        self.prompt_missing_helper_core(status, generation).await
    }

    async fn prompt_missing_helper_core(
        self: &Arc<Self>,
        status: HelperStatusSnapshot,
        generation: u64,
    ) -> Result<(), StartError> {
        if HelperInstallMode::for_install_status(&status) == HelperInstallMode::CoreOnly {
            return Err(self.report_helper_gate_failure(&status, generation));
        }
        // 首次安装或升级助手：确认 → 授权安装 → 复检。
        // 非交互（崩溃自愈）→ 退回本门引入前的行为：类型化终态，不打扰用户。
        // 读 task-local：只有**当前调用链**被 `with_helper_gate_suppressed` 包住才为真；并发的用户手动
        // 起核跑在另一个任务里，读不到本标记 ⇒ 照常弹引导（A2 修的正是这条）。
        if !helper_gate_interactive() {
            log::info!("TUN 提权引导：非交互启动（崩溃自愈）→ 不弹引导");
            return Err(self.report_helper_gate_failure(&status, generation));
        }

        // emitter 未接线（单测 / setup 前极早期）→ 同上。**绝不因为「没法问用户」就放行去 spawn**。
        if self.error_emitter.get().is_none() {
            log::debug!("TUN 提权引导：emitter 未接线");
            return Err(self.report_helper_gate_failure(&status, generation));
        }

        let me = Arc::clone(self);
        let decision = tokio::task::spawn_blocking(move || {
            me.error_emitter
                .get()
                .map(|e| e.prompt_helper_gate(&status))
                // 上面已判非 None；真取不到时按「用户取消」处理（不装、不起核）比按放行安全。
                .unwrap_or(HelperGateDecision::Abort)
        })
        .await;
        if self.gate.generation() != generation {
            return Ok(());
        }
        let decision = decision.map_err(|e| format!("TUN 提权引导任务 join 失败：{e}"))?;

        if decision == HelperGateDecision::Abort {
            self.set_error_if_current(
                generation,
                HELPER_GATE_ABORTED_MSG,
                code::HELPER_GATE_ABORTED,
            );
            return Err(StartError::coded(
                HELPER_GATE_ABORTED_MSG,
                code::HELPER_GATE_ABORTED,
            ));
        }

        // 确认期间助手和内核状态可能改变，用同一份新快照检查就绪并分类失败。
        let helper = Arc::clone(&self.helper);
        let status = tokio::task::spawn_blocking(move || helper.status())
            .await
            .map_err(|error| format!("helper readiness task failed: {error}"))?;
        if self.gate.generation() != generation {
            return Ok(());
        }
        if !status.ready {
            if decision == HelperGateDecision::RegistrationFailed {
                let message = "Windows helper user registration failed (83)";
                let code = code::HELPER_USER_REGISTRATION_FAILED;
                self.set_error_if_current(generation, message, code);
                return Err(StartError::coded(message, code));
            }
            log::warn!("TUN 提权引导：用户已确认但起核前置条件仍未满足");
            return Err(self.report_helper_gate_failure(&status, generation));
        }
        log::info!("TUN 提权引导：helper 已就位 → 原地继续起核（无需用户重新点连接）");
        Ok(())
    }

    /// **「helper 已装但可升级」的温和提示腿**（[`run_helper_gate`](Self::run_helper_gate) 的腿 2）。
    ///
    /// # 修的是什么（根因）
    ///
    /// 普通启动静默准备。只有实际依赖 Helper 的连接与助手设置页需要呈现升级要求。
    ///
    /// # 返回 `()` 是判据本身，不是省事
    ///
    /// 既定决策：**永不阻断**。用户选「直接继续」、或选了升级但升级失败，起核都照常继续 ——
    /// 把一次本来能成功的 TUN 启动变成失败，比原缺陷严重得多。用 `()` 而不是
    /// `Result<(), StartError>`，这条约束就由**类型**兜住：想让它阻断必须先改签名，改不动就漏不出去。
    ///
    /// # 四道闸的顺序（每一道都必须在，且顺序不可换）
    ///
    /// 1. [`should_prompt_helper_upgrade`]：非 TUN / 未装 / 已是随包版 → 不弹；
    /// 2. [`helper_gate_interactive`]：崩溃自愈重启腿一律不弹（用户没做任何操作却被凭空索要授权，
    ///    且崩溃循环里最多连弹 `MAX_RESTART_COUNT` 次）；
    /// 3. emitter 未接线（单测 / setup 前极早期）→ 静默（没法问用户，也不该假装问过）；
    /// 4. **一次性闸门**（[`claim_once`] + [`helper_upgrade_prompted`](ProxyRuntime::helper_upgrade_prompted)）：
    ///    本方法挂在**每次 TUN 起核**都跑的汇流点上（托盘切模式 / 启动自动连接 / switchMode 去抖重启 /
    ///    崩溃自愈重启），不去重 = 每次重启弹一次原生模态。
    ///
    /// 闸 4 **必须最后领**：前三道任一不过就不该消耗掉这唯一一次机会 —— 否则崩溃自愈腿（闸 2 拦下的
    /// 那条）会把名额领走，用户随后手动起核时反而一个字都看不到。
    async fn maybe_prompt_helper_upgrade(
        self: &Arc<Self>,
        mode: ProxyModeType,
        status: &HelperStatusSnapshot,
    ) {
        if !should_prompt_helper_upgrade(mode, self.helper.platform(), status) {
            return;
        }
        if !helper_gate_interactive() {
            log::info!("helper 可升级提示：非交互启动（崩溃自愈）→ 不打扰用户");
            return;
        }
        if self.error_emitter.get().is_none() {
            log::debug!("helper 可升级提示：emitter 未接线 → 静默跳过");
            return;
        }
        if !claim_once(&self.helper_upgrade_prompted) {
            log::debug!("helper 可升级提示：本进程已提示过一次 → 不重复打扰");
            return;
        }

        let snapshot = status.clone();
        let me = Arc::clone(self);
        // `spawn_blocking` 的理由与 `run_helper_gate` 的未装腿逐字相同：`prompt_helper_upgrade` 内含
        // 原生模态 `blocking_show` + 可能的系统授权安装（可阻塞 30s+）。在 async worker 上直调会阻塞
        // 整个 worker；在 Tauri 主线程上调 `blocking_show` 会死锁。
        let upgraded = tokio::task::spawn_blocking(move || {
            me.error_emitter
                .get()
                .is_some_and(|e| e.prompt_helper_upgrade(&snapshot))
        })
        .await
        // join 失败**照样不阻断**（本腿的全部约束）：记一句就继续起核。这里刻意不用 `?` ——
        // 本方法压根没有 `Err` 可返回，那正是「永不阻断」由类型兜住的意思。
        .unwrap_or_else(|e| {
            log::warn!("helper 可升级提示任务 join 失败：{e} → 照常继续起核");
            false
        });
        if upgraded {
            log::info!("helper 可升级提示：用户选择升级并继续 → 继续起核");
        } else {
            log::info!("helper 可升级提示：用户选择直接继续 → 继续起核");
        }
    }

    /// Verify the native core's mode before publishing `running=true`. A cached selector may
    /// also override the dashboard detour; reconcile that control-plane selector synchronously.
    async fn confirm_startup_mesh_mode(
        &self,
        generated: &SingBoxConfig,
        api_port: u16,
        secret: &str,
    ) -> Result<(), String> {
        let Some(expected) = generated
            .experimental
            .as_ref()
            .and_then(|x| x.clash_api.as_ref())
            .map(|x| x.default_mode.as_str())
        else {
            return Ok(());
        };
        let client =
            SingBoxApiClient::connect(ManagementEndpoint::new("127.0.0.1", api_port), secret)
                .await
                .map_err(|e| format!("TS mode 管理 API 连接失败: {e}"))?;
        let status = client
            .get_clash_mode_status()
            .await
            .map_err(|e| format!("TS mode 状态读取失败: {e}"))?;
        if status.mode_list.len() != 2
            || !["normal", "mesh-direct"]
                .iter()
                .all(|want| status.mode_list.iter().any(|mode| mode == want))
        {
            return Err("TS 内核模式列表并非预编译的双模式".into());
        }
        if status.current_mode != expected {
            client
                .set_clash_mode(expected)
                .await
                .map_err(|e| format!("TS mode 启动校正失败: {e}"))?;
        }
        if client
            .get_clash_mode_status()
            .await
            .map_err(|e| format!("TS mode 校正读回失败: {e}"))?
            .current_mode
            != expected
        {
            return Err("TS mode 启动校正读回不符".into());
        }
        if let Some(dashboard) = dashboard_mode_selector(generated) {
            let Some(want) = dashboard.default.as_deref() else {
                return Err("仪表盘出口 selector 缺少默认成员".into());
            };
            let selected = || async {
                client
                    .first_groups_snapshot()
                    .await
                    .ok()
                    .and_then(|groups| {
                        groups
                            .into_iter()
                            .find(|group| group.tag == DASHBOARD_SELECTOR)
                            .map(|group| group.selected)
                    })
            };
            if selected().await.as_deref() != Some(want) {
                client
                    .select_outbound(DASHBOARD_SELECTOR, want)
                    .await
                    .map_err(|e| format!("仪表盘出口校正失败: {e}"))?;
            }
            if selected().await.as_deref() != Some(want) {
                return Err("仪表盘出口校正读回不符".into());
            }
        }
        Ok(())
    }

    /// start 主体（错误路径统一由 [`Self::start`] 收口 `end`）。
    /// Production startup and harmless local fixtures share this exact protected
    /// synchronous factory/attachment seam. The captured opaque producer is never
    /// rediscovered through current while Child/check/desktop locks are held.
    pub(super) fn spawn_direct_native(
        &self,
        producer: Option<&Arc<super::process_supervision::owner_proof::ProducerCell>>,
        birth_generation: u64,
        factory_call: impl FnOnce() -> Result<
            crate::runtime::core_child::Child,
            polaris_core_supervisor::SpawnError,
        >,
        main_token: Option<crate::runtime::tailscale_login_core::MainBirthToken>,
        before_factory: impl FnOnce(),
    ) -> Result<Option<(u32, super::process_supervision::RunIdentity)>, StartError> {
        let closing = self
            .desktop_shutdown
            .lock()
            .map_err(|_| StartError::from("proxy shutdown admission poisoned".to_owned()))?;
        if *closing {
            return Err(StartError::from("proxy is shutting down".to_owned()));
        }
        polaris_core_supervisor::with_check_admission(|| {
            let mut slot = self
                .child
                .lock()
                .map_err(StartError::direct_slot_poisoned)?;
            if self.gate.generation() != birth_generation {
                return Ok(None);
            }
            if slot.has_helper_start() || self.core_via_helper.load(Ordering::SeqCst) {
                return Err(StartError::direct_slot_occupied());
            }
            let empty = slot
                .empty_for_install()
                .ok_or_else(StartError::direct_slot_occupied)?;
            let producer = producer
                .filter(|producer| producer.belongs_to(&self.stop_domain, birth_generation))
                .ok_or_else(|| {
                    StartError::from("direct native producer binding is missing".to_owned())
                })?;
            self.core_via_helper.store(false, Ordering::SeqCst);
            empty
                .spawn_native(
                    producer,
                    birth_generation,
                    factory_call,
                    main_token,
                    before_factory,
                )
                .map(Some)
        })
        .map_err(|error| StartError::from(error.to_string()))?
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub(super) fn capture_direct_startup_cli_proof(
        &self,
        binary: &Path,
        proof: Option<&crate::runtime::tls_fingerprints::CliObservation>,
        generation: u64,
        identity: &super::process_supervision::RunIdentity,
    ) -> Result<(), String> {
        let mut captured = self
            .captured_cli_run
            .lock()
            .map_err(|_| "Core byte proof custody is unavailable".to_owned())?;
        let proof = require_direct_startup_cli_proof(binary, proof)?;
        *captured = Some((generation, identity.clone(), proof.clone()));
        Ok(())
    }

    /// Spawn has already returned and installed the Child. A rejected proof
    /// cannot turn that birth into a no-writer result or drop its custody.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    async fn reject_direct_startup_cli_proof(
        &self,
        generation: u64,
        identity: &super::process_supervision::RunIdentity,
        ts_gate: &tokio::sync::MutexGuard<'_, ()>,
        reason: String,
    ) -> Result<ProxyStatus, StartError> {
        if self.gate.generation() != generation {
            return Ok(self.status());
        }
        let original_child = self
            .child
            .lock()
            .map(|slot| slot.running_matches(identity))
            .unwrap_or(false);
        if !original_child {
            return Err(StartError::coded(
                format!("{reason}; original direct Child custody is unavailable"),
                code::CORE_BUNDLE_MISMATCH,
            ));
        }
        // The caller still holds the original TS gate: no successor main Start
        // can replace this Child between the identity check and Stop booking.
        // Concurrent Stop can only claim this same birth; its existing nonce
        // exclusion preserves custody if cleanup cannot be confirmed.
        let message = match self.kill_core_and_release_main(ts_gate).await {
            Ok(()) => reason,
            Err(error) => format!("{reason}; direct core cleanup unconfirmed: {error}"),
        };
        if self.gate.generation() != generation {
            return Ok(self.status());
        }
        self.set_error(&message, code::CORE_BUNDLE_MISMATCH);
        Err(StartError::coded(message, code::CORE_BUNDLE_MISMATCH))
    }

    pub(super) async fn start_inner(
        self: &Arc<Self>,
        config: Value,
        my_gen: u64,
        ts_gate: &tokio::sync::MutexGuard<'_, ()>,
        passive_android: bool,
        android_preparation: &mut Option<super::android_bridge::AndroidMainPreparation>,
        restore_applied: bool,
    ) -> Result<ProxyStatus, StartError> {
        // 早退让位（#176）：入口即被更新的 start/stop 接管 → 别白做 config 生成/写盘/端口解析。
        // 这只是省功，**不是**孤儿防线——真正的防线是下方 spawn 临界区内的持锁判世代。
        if self.gate.generation() != my_gen {
            log::info!("起核入口即被接管（世代 {my_gen}）→ 让位");
            return Ok(self.status());
        }
        {
            let _publication = self.gate.lock_generation_publication();
            if self.gate.generation() != my_gen {
                return Ok(self.status());
            }
            self.revoke_tailnet_context();
        }
        // Snapshot under normal_start before any desktop/check/Child/live lock.
        // This is the recorded final admission, not the watch's requested generation.
        let native_producer = self.admitted_native_producer(my_gen)?;
        let request_attempt = self.normal_start_attempt(my_gen)?;
        if request_attempt
            .as_ref()
            .is_some_and(|attempt| attempt.cancelled())
        {
            return Err(StartError::from("cancelled".to_owned()));
        }
        if let Ok(mut route) = self.mesh_route_run.write() {
            *route = None;
        }

        // 分段耗时测量（仅测量，不影响任何判定/控制流）：入口墙钟 + 各段累加器。
        // 重试轮内的段按**所有尝试累计**，否则总计在发生重试时会漏掉前腿的真实成本。
        let t_total = std::time::Instant::now();
        let mut config_gen_ms: u128 = 0;
        let mut spawn_ms: u128 = 0;
        let mut ready_ms: u128 = 0;
        let mut tun_adapter_ms: u128 = 0;
        let mut retry_backoff_ms: u128 = 0;

        let t_preflight = std::time::Instant::now();
        polaris_store::auto_select::validate_raw(&config)
            .map_err(|error| StartError::from(error.to_string()))?;
        let user_config: UserConfig = serde_json::from_value(config.clone())
            .map_err(|e| format!("配置解析失败（UserConfig）: {e}"))?;
        // Keep missing or damaged dependencies visible before helper authorization or VPN reservation.
        let seed_options = crate::runtime::geo_seed::SeedOptions {
            required_tags: crate::runtime::geo_seed::required_builtin_rule_tags(&user_config),
            ..Default::default()
        };
        crate::runtime::geo_seed::seed_builtin_rule_sets_into(
            self.config.dir(),
            "起核前",
            &seed_options,
        );
        let missing = crate::runtime::geo_seed::missing_required_builtin_rule_tags(
            &user_config,
            &self.config.dir().join("rules"),
        );
        let damaged = self
            .damaged_builtin_streams(seed_options.required_tags)
            .await;
        // An unusable built-in keeps its repair notice and only pauses the rules
        // that use it: a missing file is pruned by the generator, a damaged one
        // is isolated, and the file reconcile applies it once it is usable.
        self.require_builtin_rule_repair(missing.into_iter().chain(damaged.clone()).collect());
        let mut isolated_builtins: BTreeSet<String> = damaged.into_iter().collect();

        if let Err(message) = polaris_config_engine::user_config::auto_select::validate_test_url(
            user_config.speed_test_url.as_deref(),
        ) {
            self.set_error(message, code::SPEED_TEST_URL_INVALID);
            return Err(StartError::coded(
                message.to_owned(),
                code::SPEED_TEST_URL_INVALID,
            ));
        }
        if let Err(message) = polaris_config_engine::node_dns::upstream::validate_selected_upstreams(
            user_config.dns_config.as_ref(),
        ) {
            self.set_error(&message, code::NODE_RESOLVER_UNSUPPORTED);
            return Err(StartError::coded(message, code::NODE_RESOLVER_UNSUPPORTED));
        }
        if let Err(message) = self.validate_required_bind_interfaces(&user_config).await {
            self.set_error(&message, code::OUTBOUND_INTERFACE_UNAVAILABLE);
            return Err(StartError::coded(
                message,
                code::OUTBOUND_INTERFACE_UNAVAILABLE,
            ));
        }
        // C7 门的第二条轴：`dnsConfig.takeoverSystemDns` 用户开关（**必须在此取**——`config` 在就绪段
        // 会被 move 进 `startup_snapshot`）。三态：`Some(false)` = 用户显式关，其余（缺省 / true / 非布尔）
        // 一律视作开（对齐 上游 `takeoverSystemDns !== false` 与 `validateConfig` 的布尔口径）。
        let dns_takeover = dns_takeover_enabled(&config);
        // R4 兜底的会话态每次起核复位：上一次会话剔除过 dhcp，不代表这一次也会失败。
        self.netenv_dhcp_suppressed.store(false, Ordering::SeqCst);
        let preflight_ms = t_preflight.elapsed().as_millis();
        log::info!("起核耗时：配置解析+网卡绑定前置校验={preflight_ms}ms");
        // Bootstrap DoH 阻断探测：TUN 尚未建立，App socket 走物理网卡，与提权门/配置生成并行；首次 spawn
        // 前收割。只把 RST/拒绝/超时算阻断，其它错误（无网等）算未知，免得与断网混淆。
        let mut doh_probe = user_config
            .dns_servers
            .iter()
            .find(|server| {
                server.id == polaris_config_engine::user_config::BUILTIN_BOOTSTRAP_DNS_ID
                    && polaris_config_engine::user_config::is_valid_bootstrap_dns_resource(server)
            })
            .and_then(|server| {
                use polaris_config_engine::user_config::DnsServerKind;
                let port = match server.kind {
                    DnsServerKind::Https => 443,
                    DnsServerKind::Tls => 853,
                    _ => return None,
                };
                let endpoint = server.endpoint.as_ref()?;
                let ip: std::net::IpAddr =
                    endpoint.host.trim().trim_matches(['[', ']']).parse().ok()?;
                let target = (ip, endpoint.port.unwrap_or(port));
                Some(tokio::spawn(async move {
                    match tokio::time::timeout(
                        Duration::from_millis(1_500),
                        tokio::net::TcpStream::connect(target),
                    )
                    .await
                    {
                        Err(_) => true,
                        Ok(Err(error)) => matches!(
                            error.kind(),
                            std::io::ErrorKind::ConnectionRefused
                                | std::io::ErrorKind::ConnectionReset
                        ),
                        Ok(Ok(_)) => false,
                    }
                }))
            });
        let mut doh_blocked = false;

        // ── C6-5 TUN 提权引导门（**全入口唯一汇流点**，移植 上游 `maybePromptHelperGate`）──────
        // 置于 config 生成/写盘/端口解析之前（最早 bail，未装时零副作用）。**必须在此、不可在命令层**：
        // 起核入口不止 IPC —— 托盘切模式 / 启动自动连接 / switchMode 去抖重启 / 崩溃自愈 全部直调
        // `self.start`，门开在 `commands::proxy_start` 就只守住了「点连接按钮」一条腿（§K7「门开在别处
        // 却当全域门」）。这也是 systemProxy→TUN 切档位会静默停在停止态的直接成因：重启腿的 stop 跑完，
        // start 腿撞上无人值守的 preflight 直接 bail。
        let t_helper_gate = std::time::Instant::now();
        let helper_gate = self
            .run_helper_gate(user_config.proxy_mode_type, my_gen)
            .await;
        if self.gate.generation() != my_gen {
            return Ok(self.status());
        }
        helper_gate?;
        if self.helper_execution_for_start(user_config.proxy_mode_type) {
            let helper = Arc::clone(&self.helper);
            let capability = tokio::task::spawn_blocking(move || {
                if helper.platform() == Platform::Linux {
                    helper.require_linux_birth_capability()
                } else {
                    helper.require_native_birth_capability()
                }
            })
            .await
            .map_err(|error| {
                StartError::coded(
                    format!("Linux helper exact birth 能力探测任务失败：{error}"),
                    code::STARTUP_FAILED,
                )
            })?;
            if self.gate.generation() != my_gen {
                return Ok(self.status());
            }
            if let Err(error) = capability {
                let error_code = birth_capability_error_code(&error);
                let message = error.into_message();
                self.set_error(&message, error_code);
                return Err(StartError::coded(message, error_code));
            }
        }
        let helper_gate_ms = t_helper_gate.elapsed().as_millis();
        log::info!("起核耗时：helper提权门={helper_gate_ms}ms");

        // 授权必须早于配置生成与起核，且不持 child 锁：等待系统弹窗时 stop 仍能执行。
        // Kotlin 回调仅结算授权；这里复核世代，阻止取消/接管后的迟到授权继续起核。
        #[cfg(target_os = "android")]
        {
            let permission = super::android_bridge::request_vpn_permission().await;
            if self.gate.generation() != my_gen {
                return Ok(self.status());
            }
            if let Err((message, code)) = permission {
                self.set_error(&message, code);
                return Err(StartError::coded(message, code));
            }
            let reservation = super::android_bridge::reserve_main_start().await;
            if self.gate.generation() != my_gen {
                return Ok(self.status());
            }
            match reservation {
                Ok(reservation) => *android_preparation = Some(reservation),
                Err((_, super::android_bridge::MAIN_BUSY_NO_BIRTH)) if passive_android => {
                    return Ok(self.status());
                }
                Err((message, error_code)) => {
                    let error_code = if error_code == super::android_bridge::MAIN_BUSY_NO_BIRTH {
                        code::STARTUP_FAILED
                    } else {
                        error_code
                    };
                    self.set_error(&message, error_code);
                    return Err(StartError::coded(message, error_code));
                }
            }
            if self.gate.generation() != my_gen {
                return Ok(self.status());
            }
        }

        // ── 端口两轴常量（单一真值复用 config-engine::proxy_ports）。mixed/control 由 config 决定、
        //    跨重试不变；管理 API / update-in 是动态空闲口，每次尝试重解析（见 resolve_start_ports）──
        let mixed_port = local_proxy_port(&user_config);
        let control_port = control_api_port(&user_config);

        // 3.1 起核前落盘外化自定义规则文件 + 孤儿对账清扫（**必须在 generate 前**：generate 的 route/DNS
        //     ext 分支按文件真存在性 `ext_rule_file_exists` 决定走 ext 引用还是 inline 降级；文件不在 →
        //     ext 分支 100% 不可达）。移植 上游 start :750 `writeCustomRuleFiles`。一次（重试腿不重清孤儿）。
        let t_rules_prep = std::time::Instant::now();
        #[cfg(not(target_os = "android"))]
        self.write_custom_rule_files(&user_config).await;

        // 3.2 起核前落盘 tailnet rule-set 文件（**同样必须在 generate 前**：块 0c 按
        //     `ext_rule_file_exists` 决定走 rule_set 引用还是回落 inline）。内容 = 上次已知的
        //     观测集（盘上文件即持久层）+ 配置期已知段；首次运行无观测 ⇒ 官方默认两段，
        //     **不写空文件**（空 rule-set 会让该节点整段 tailnet 不可路由）。见 `tailnet_rules`。
        //     这一趟同时把盘上的观测面读回内存，供下面 `generate_deps` 注入 TUN 排除面。
        #[cfg(not(target_os = "android"))]
        self.write_tailnet_rule_files_for_generation(&user_config, &config, my_gen)
            .await
            .map_err(StartError::from)?;

        let config_path = self.runtime_config_path();
        #[cfg(target_os = "android")]
        let mut android_rule_assets = self.stage_android_rule_assets(
            &user_config,
            &config,
            my_gen,
            &config_path,
            android_preparation
                .as_ref()
                .expect("reserved before preparing Android rules"),
        )?;

        if let Some(parent) = config_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建配置目录失败 {}: {e}", parent.display()))?;
        }
        let rules_prep_ms = t_rules_prep.elapsed().as_millis();
        log::info!("起核耗时：规则文件+内置规则集预置={rules_prep_ms}ms");
        // C6-5 起核路由：TUN + 有 helper 的平台 → 经提权 helper 起 root/SYSTEM 受管核；
        // Execution issuer is independent of manual/systemProxy/TUN network takeover.
        let via_helper = self.helper_execution_for_start(user_config.proxy_mode_type);

        // ── #159/#176 起核外层重试预算（移植 上游 `runStartWithRetry`，:859）──
        // 起核期未就绪/退出（wintun 适配器未释放 / 双 utun 抢占 / 管理口慢绑）→ 单次即终态太脆。按预算
        // 重试：**每次尝试重解析空闲端口 + 重生成配置 = 端口重分配自愈**（osascript 授权窗口/竞态被抢占 →
        // 换口重写盘，对齐 上游 onRetry allocateProbePorts）；退避给内核留足异步回收适配器的时间。
        // system_interface（reverseMesh）节点建第二张内核 TUN → 双 TUN 释放慢，预算放宽（见 resolve_start_retry_budget）。
        //
        // DESIGN-REVIEW(fx-proxy-a-runstart-retry-partial)：**不含** 上游 onRetry 的两条增强腿——(a) run 阶段
        //   `dependency[X] not found` 的 pruneTagsClosure 幽灵引用修正（需 config-engine gate-invalid-node 内部机制，
        //   属 config-engine 只读禁区）；(b) libcronet 缺库 strong-heal 重拷闭环（需 resourceManager.ensureCronetHealthy
        //   子系统）。二者靠现有「generate 期 invalid-node 剔除 + has_cronet 生成期报错」部分覆盖；完整移植列 review-queue。
        // 接管方式取**本平台生效值**（[`ProxyModeType::effective_on`]）。Android 上零行为差：
        // 合取项 `mesh_system_supported_on_platform` 是 mac/linux 允许清单，Android 不在其中 ⇒
        // 两条腿都落默认预算。接上是为了不留需要人工复核的例外。
        let budget = resolve_start_retry_budget(
            user_config
                .proxy_mode_type
                .effective_on(self.helper.platform())
                .is_tun(),
            &user_config.servers,
            platform_tag(),
        );
        let mut attempt: u32 = 0;
        let mut retired_endpoint_retries: u32 = 0;
        // 内核闸门累计剥掉的节点 id。**必须在重试循环之外**：内核对某个节点的拒收是确定性的
        //（同一节点、同一个核，判定不会变），第 2 腿起沿用即可；再叠加已接受配置缓存后，
        // 同一核/配置的就绪重试腿连确认 check 也无需重复起进程。
        let mut kernel_peeled: BTreeMap<String, InvalidNode> = BTreeMap::new();
        // C-tun-conflict：起核**前**抓「应走代理的公网目的」出口 baseline（仅 TUN 模式；post-flight 差分锚点）。
        // 必须在任何 spawn 之前 —— 我方 utun 尚未上线，此刻查到的是「Polaris 起核前」的出口（物理网卡或
        // 他方 VPN 的 utun）。重试腿间 `kill_core` 会让路由回落 baseline，故只在进循环前抓一次即准。
        let t_tun_baseline = std::time::Instant::now();
        let tun_route_baseline = self
            .capture_tun_route_baseline(user_config.proxy_mode_type)
            .await;
        let tun_baseline_ms = t_tun_baseline.elapsed().as_millis();
        log::info!("起核耗时：TUN路由基线采集={tun_baseline_ms}ms");

        // #327：本次起核**期望**的 TUN 接口名（起核后逐腿正向验证适配器存在性的比对目标）。
        // 经 config-engine 同一个 `resolve_win_tun_interface_name` 解出 —— 生成侧
        //（`builder/inbounds.rs` win32 分支）烧进 config 的就是它，两侧同源 ⇒ 不可能出现「验的名字
        // 与核实际用的名字不是一个」。在循环外算一次即可：接口名不随重试腿变化（变的只有端口）。
        let tun_adapter_name = resolve_win_tun_interface_name(
            user_config
                .tun_config
                .as_ref()
                .and_then(|t| t.interface_name.as_deref()),
        );
        // #327：**跨腿累积**的事实——整个起核过程里是否**曾经**见过该适配器。终态诊断按它分岔：
        // 一次都没见过 = wintun 建不出来（TUN_ADAPTER_MISSING）；见过又没了 = 抖动，不冒充前者。
        let mut tun_adapter_ever_seen = false;

        // stderr 转发腿 ⇄ `SubscribeLog` 流的交接闸（见 [`CoreLogHandoff`] / [`pipe_to_log`]）。
        // **`None` = 经 helper 起核、根本没有管道**（helper 把核 stdout/stderr 重定向进启动日志文件），
        // 此时核日志 relay 要把首帧那份历史收下——那是起核到订阅之间唯一的日志来源。
        // 直起腿在下面置成 `Some`，relay 据此改为「置位交接 + 丢弃首帧历史」。
        //
        // **声明在重试循环之外**：循环是个 `let (…) = loop { … break (…) }` 表达式，就绪处的接线点在它
        // 之外。`via_helper` 在进循环前就定了（上方），故不存在「某腿直起、某腿 helper 起」的混合形态；
        // 直起时每腿都会覆写成本腿的新闸（上一腿的核已被 kill，其管道任务随之结束）。
        let mut log_pipe_handoff: Option<CoreLogHandoff> = None;
        // Captured from the same Child slot as the actual spawn, then carried to
        // its monitor. A later start cannot make the old monitor adopt its Child.
        let mut direct_run_identity = None;

        // DNS candidates are native core transports; App prestart only plans
        // the node socket's physical interface binding.
        let prestart = std::time::Instant::now();
        let mut protected_physical_root = if self.helper.platform() == Platform::Linux
            && user_config
                .proxy_mode_type
                .effective_on(self.helper.platform())
                .is_tun()
        {
            match self.network_epoch() {
                Some(epoch) => {
                    crate::runtime::route_binding::capture_protected_physical_root(my_gen, epoch)
                        .await
                        .ok()
                }
                None => None,
            }
        } else {
            None
        };
        let mut runtime_binding_plan = plan_runtime_bindings(&user_config).await;
        let route_binding_ms = prestart.elapsed().as_millis();
        let parallel_prestart_ms = route_binding_ms;
        let mut runtime_binding_fingerprint: Option<InterfaceFingerprint> = None;
        log::info!("起核耗时：节点逐目的网卡规划={route_binding_ms}ms");

        let (
            pid,
            api_port,
            update_in_port,
            subscription_update_in_port,
            singbox_config,
            deps,
            pruned_rule_set_tags,
            pruned_env_rules,
            network_canary,
            effective_user_config,
            mesh_route_prepared,
            ready_deadline,
        ) = loop {
            attempt += 1;
            if attempt > 1 {
                // A failed native start cannot lend its pre-TUN source to a retry.
                if let Some(owner) = protected_physical_root.take() {
                    owner.revoke();
                }
            }
            // 轮首让位：退避已可中断，但被唤醒的腿仍会走到这里 —— 在**重新生成配置 / 写盘 / 重解析端口**
            // 之前就退场，别拿已被接管的世代去动共享的 runtime config 文件。这是「省功 + 早退」，
            // **不是**取消的实现（真正的取消在退避与就绪等待的 select 里）：只留这一条、把等待改回裸
            // sleep，就退回「等本轮走完才生效」的老形态。
            if self.gate.generation() != my_gen {
                log::info!(
                    "起核重试轮首被接管（世代 {my_gen} → {}）→ 让位，不再重生成/重起",
                    self.gate.generation()
                );
                return Ok(self.status());
            }

            #[cfg(target_os = "android")]
            if android_preparation.is_none() {
                // Returning to this loop after native Ready requires a confirmed exact
                // Stop. A pre-birth retired endpoint leaves the original permit here.
                let result = super::android_bridge::reserve_main_start().await;
                if self.gate.generation() != my_gen {
                    return Ok(self.status());
                }
                let reservation = result.map_err(|(message, error_code)| {
                    let error_code = if error_code == super::android_bridge::MAIN_BUSY_NO_BIRTH {
                        code::STARTUP_FAILED
                    } else {
                        error_code
                    };
                    self.set_error(&message, error_code);
                    StartError::coded(message, error_code)
                })?;
                *android_preparation = Some(reservation);
                android_rule_assets = self.stage_android_rule_assets(
                    &user_config,
                    &config,
                    my_gen,
                    &config_path,
                    android_preparation.as_ref().expect("new reservation"),
                )?;
            }

            // 每次尝试重解析空闲端口（端口重分配自愈）+ 重生成配置（端口嵌入 config，必须同刷写盘）。
            let t_config_gen = std::time::Instant::now();
            let StartPorts {
                api: api_port,
                update_in: update_in_port,
                subscription_update_in: subscription_update_in_port,
                probe_proxy: probe_proxy_port,
                probe_pool: pool_ports,
            } = self
                .resolve_start_ports(&user_config, control_port)
                .map_err(|error| StartError::coded(error, code::STARTUP_FAILED))?;
            let mut deps = self.generate_deps(
                api_port,
                update_in_port,
                subscription_update_in_port,
                probe_proxy_port,
                &pool_ports,
                &config,
            );
            if user_config
                .proxy_mode_type
                .effective_on(self.helper.platform())
                .is_tun()
            {
                use crate::runtime::core_identity;
                let fields = core_identity::selected_runtime_capabilities().unwrap_or_default();
                deps.neighbor_dns_fallback = cfg!(any(target_os = "linux", target_os = "macos"))
                    && fields
                        .iter()
                        .any(|entry| entry == core_identity::PREDEFINED_NEIGHBOR_SERVER);
                deps.proxy_dns_by_route = fields
                    .iter()
                    .any(|entry| entry == core_identity::TUN_PROXY_IPV4_ONLY);
            }
            if dashboard_enabled_on(
                Platform::parse(&deps.platform),
                user_config.singbox_dashboard,
            ) {
                deps.dashboard_serve_dir = resolve_dashboard_serve_dir(self.config.dir());
            }
            #[cfg(target_os = "android")]
            {
                deps.custom_rules_dir = android_rule_assets.custom.to_string_lossy().into_owned();
                deps.tailnet_rules_dir = android_rule_assets.tailnet.to_string_lossy().into_owned();
            }
            // Reuse the validated startup mode instead of decoding the full config again.
            deps.linux_resolved_external =
                linux_helper_resolved_owner(self.helper.platform(), user_config.proxy_mode_type);
            // 网络场景 canary 探针口：与上面几个口同轮分配（重试腿换口自愈）；无场景不分配。
            deps.network_canary_port = self.resolve_network_canary_port(
                &user_config,
                control_port,
                api_port,
                update_in_port,
                subscription_update_in_port,
            );
            // 核二进制解析（**移到闸门之前**：闸门要拿它跑 `sing-box check`）。**此处刻意不 `?`** ——
            // 保住既有次序不变式「解析失败是终态 Err，但 gate 剔除结果须已推给渲染端」：先把 Result
            // 拿在手上，闸门按 `Ok` 与否决定跑不跑（解析不到 ⇒ 无核可问 ⇒ failOpen 跳过闸门），
            // emit 之后才在下面 `?`。每尝试解析（字面路径，成本极低）；解析不到 = 终态，不重试（非竞态失败）。
            let binary_res = self.core_binary_for_start();
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            let startup_cli_proof = if via_helper && !cfg!(windows) {
                None
            } else if let Ok(path) = &binary_res {
                // The gate below reuses this observation. Keep the same proof
                // across every await; a later menu refresh cannot substitute it.
                self.startup_cli_observation(path).await.ok()
            } else {
                None
            };

            // 起核前的内核闸门：生成 → 写盘 → check → 剥掉内核点名拒收的节点 → 重来，直到内核收下。
            // 首次/结构变更仍真跑 check；同一核 + 同一最终生成配置命中已接受身份时为 0 次。
            let gate = match Box::pin(self.generate_and_gate_with_runtime_bindings(
                &user_config,
                &deps,
                &config_path,
                binary_res.as_deref().ok(),
                &mut kernel_peeled,
                &mut isolated_builtins,
                &runtime_binding_plan.bindings,
            ))
            .await
            {
                Ok(g) => g,
                // 🔴 生成失败也要先把「闸门此前剥掉了谁」推给渲染端，再走终态。
                //
                // 这条腿真会被走到：`PeelTarget::Blocked` 只挡「被拒的**就是**选中节点」，挡不住
                // 「剥掉的那个是选中节点代理链上的一跳」—— 后者剥完，下一轮 generate 直接 Err。
                // 裸 `?` 的话 `emit_invalid_nodes` 永远发不出去，用户拿到的是一句「配置生成失败」，
                // 而**完全不知道有节点被摘掉了**，更无从知道是哪个。这正是本闸门反复在防的
                // 「节点消失而不告知」，只是发生在失败路径上。
                Err(e) => {
                    if !kernel_peeled.is_empty() {
                        let peeled_so_far: Vec<InvalidNode> =
                            kernel_peeled.values().cloned().collect();
                        log::error!(
                            "起核内核闸门剥掉 {} 个节点后配置生成失败（很可能剥到了选中节点代理链上的一跳）：{e}",
                            peeled_so_far.len()
                        );
                        self.emit_invalid_nodes(&peeled_so_far);
                    }
                    if e.strip_prefix("sing-box 配置生成失败: ")
                        == Some("INVALID_ROUTE_TARGET: vision-transport-unsupported")
                    {
                        self.set_error(&e, code::VISION_TRANSPORT_UNSUPPORTED);
                        return Err(StartError::coded(e, code::VISION_TRANSPORT_UNSUPPORTED));
                    }
                    if e.strip_prefix("sing-box 配置生成失败: ")
                        == Some(polaris_config_engine::builder::mesh_inbound::SYSTEM_INTERFACE_POLICY_ERROR)
                    {
                        self.set_error(&e, code::MESH_INBOUND_SYSTEM_INTERFACE);
                        return Err(StartError::coded(e, code::MESH_INBOUND_SYSTEM_INTERFACE));
                    }
                    if e == code::LAN_GATEWAY_FORWARDING_UNCONFIRMED {
                        self.set_error(&e, code::LAN_GATEWAY_FORWARDING_UNCONFIRMED);
                        return Err(StartError::coded(
                            e,
                            code::LAN_GATEWAY_FORWARDING_UNCONFIRMED,
                        ));
                    }
                    return Err(e.into());
                }
            };
            // 内核拒的正是用户选中的节点 → 终态，不 spawn（理由见 `classify_peel_target`）。
            // **emit 必须在本判定之前**：这条腿要 `return Err`，emit 排在后面就永远发不出去，
            // 于是恰恰是「唯一让起核失败的那个节点」拿不到标灰 —— 最需要可视标记的一次反而没有。
            // 用户由此同时拿到：持久标灰的那张卡 + 一句指名道姓的错误，而不是今天那句无从下手的「启动失败」。
            if let Some((blocked, detail)) = &gate.blocked {
                self.emit_invalid_nodes(&gate.invalid_nodes);
                let msg = format!(
                    "选中的节点「{}」被 sing-box 内核拒收，已跳过起核（请修正该节点或改选其他节点）：{detail}",
                    blocked.tag
                );
                self.set_error(&msg, code::STARTUP_FAILED);
                return Err(StartError::coded(msg, code::STARTUP_FAILED));
            }
            // The first generation reports before it is consumed: a later
            // consume error must not swallow the greying and repair prompt.
            self.publish_gate_effects(&gate.invalid_nodes, &gate.pruned_rule_set_tags);
            let GateRun {
                singbox_config,
                gate_config_json,
                effective_user_config,
                mesh_route_prepared,
                pruned_rule_set_tags,
                pruned_env_rules,
                network_canary,
                invalid_nodes,
                checks_run,
            } = self.consume_gate_outcome(
                gate,
                &user_config,
                &config,
                &config_path,
                &deps,
                my_gen,
                #[cfg(windows)]
                startup_cli_proof
                    .as_ref()
                    .is_some_and(|proof| proof.windows_tailscale_v2),
            )?;
            let config_gen_attempt_ms = t_config_gen.elapsed().as_millis();
            config_gen_ms += config_gen_attempt_ms;
            log::info!(
                "起核耗时：配置生成+内核闸门={config_gen_attempt_ms}ms（第{attempt}次尝试，check {} 次，累计剥除 {} 个节点）",
                checks_run,
                kernel_peeled.len()
            );

            // 规划与 spawn 之间网卡仍可能被拔除。对推断绑定做一次 JIT 事实复核：陈旧项从 plan
            // 剔除后重新生成配置，降级到 TUN 全局 auto-detect；显式绑定已由前置门 fail-closed，绝不进本表。
            if runtime_binding_plan.candidate_count > 0 {
                if let Some(fingerprint) = self.observe_network_interfaces().await {
                    let removed = runtime_binding_plan
                        .retain_available(&interface_availability(&fingerprint));
                    runtime_binding_fingerprint = Some(fingerprint);
                    if removed > 0 {
                        log::warn!(
                            "起核前发现 {removed} 个推断绑定接口已不可用 → 剔除陈旧绑定并重新生成配置"
                        );
                        // 这不是 spawn 失败，不消耗既有重试预算；plan 只会收缩，故最多按候选数重来。
                        attempt = attempt.saturating_sub(1);
                        continue;
                    }
                }
            }

            // Check the final post-gate endpoints before any mesh ownership or core spawn. An
            // invalid-node report alone must never turn this into a silently running direct exit.
            #[cfg(target_os = "android")]
            let system_guard = ensure_android_supported_endpoints(
                singbox_config.endpoints.as_deref().unwrap_or_default(),
            )
            .map_err(str::to_owned);
            #[cfg(not(target_os = "android"))]
            let system_guard = ensure_managed_system_interfaces(
                singbox_config.endpoints.as_deref().unwrap_or_default(),
                managed_system_interfaces(user_config.proxy_mode_type, self.helper.platform()),
            );
            #[cfg(target_os = "android")]
            let (system_code, system_reason) = (
                code::SYSTEM_INTERFACE_UNSUPPORTED,
                INVALID_REASON_SYSTEM_INTERFACE_UNSUPPORTED_PLATFORM,
            );
            #[cfg(not(target_os = "android"))]
            let (system_code, system_reason) = (
                code::SYSTEM_INTERFACE_REQUIRES_HELPER,
                INVALID_REASON_SYSTEM_INTERFACE_REQUIRES_HELPER,
            );
            if let Err(msg) = system_guard {
                let wrappers: Vec<ServerLikeRef<'_>> = effective_user_config
                    .servers
                    .iter()
                    .map(ServerLikeRef)
                    .collect();
                let tags = build_id_to_tag_map(&wrappers);
                let mut invalid_nodes = invalid_nodes;
                for endpoint in singbox_config
                    .endpoints
                    .iter()
                    .flatten()
                    .filter(|e| endpoint_requests_system_interface(e))
                {
                    if let Some((id, _)) = tags.iter().find(|(_, tag)| **tag == endpoint.tag) {
                        invalid_nodes.push(InvalidNode {
                            id: id.clone(),
                            tag: endpoint.tag.clone(),
                            reason: system_reason,
                        });
                    }
                }
                self.emit_invalid_nodes(&invalid_nodes);
                self.set_error(&msg, system_code);
                return Err(StartError::coded(msg, system_code));
            }

            // Android 上 `core_binary_for_start()` **恒 Err**：核是进程内 `.so`，盘上根本没有可执行
            // 文件（`resolve_core_binary` 按平台目录找 `sing-box`，Android 不在那张表里）。桌面三平台
            // 解析不到核仍是终态 Err —— 这里的分叉是**平台事实**，不是把桌面那条判据放宽。
            #[cfg(any(target_os = "android", target_os = "ios"))]
            let binary = std::path::PathBuf::from(IN_PROCESS_CORE_PLACEHOLDER);
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            let binary = {
                let binary = binary_res.map_err(|error| {
                    let error_code = if error.starts_with("CORE_BUNDLE_MISMATCH:") {
                        code::CORE_BUNDLE_MISMATCH
                    } else {
                        code::STARTUP_FAILED
                    };
                    self.set_error(&error, error_code);
                    StartError::coded(error, error_code)
                })?;
                // 应用直起时执行的就是安装包里的这个文件，没有任何一步会再给它补可执行位。
                // 经提权助手起核时执行的是助手目录里的副本，这个文件的权限位不决定成败，故不拦。
                if !via_helper {
                    if let Err(msg) = super::core_binary::ensure_core_executable(&binary) {
                        // `set_error` 自己记日志、落状态并广播 `event:proxyError`；下面的 `Err` 是给
                        // 等着这次调用结果的发起方的。两个出口都要：托盘与自动连接没有人在等结果。
                        self.set_error(&msg, code::CORE_NOT_EXECUTABLE);
                        return Err(StartError::coded(msg, code::CORE_NOT_EXECUTABLE));
                    }
                }
                binary
            };
            log::info!(
                "起核（第 {attempt} 次尝试）：bin={} config={} mixedPort={mixed_port} apiPort={api_port} viaHelper={via_helper}",
                binary.display(),
                config_path.display()
            );

            // #332：本腿的核 FATAL 真因收集口。**每腿一个新槽**：重试腿之间不共享，否则第 1 腿的地址
            // 冲突会被扣到第 3 腿头上（真因错配比没有真因更糟）。
            let fatal_slot: CoreFatalSlot = Arc::new(Mutex::new(None));
            // helper 起核走的是**文件**而非 app 管道（helper 把核 stdout/stderr 经受管
            // writer 收进 `SINGBOX_STARTUP_LOG`）。新 helper fresh-rotate，旧 helper append：同时记文件身份
            // 与长度，失败时才能只扫本腿，不把上一次会话的 FATAL 误当本次真因。
            let startup_log_cursor = self.startup_log_cursor(via_helper);

            let mut main_reservation = self
                .mesh
                .reserve_tailscale_main_states(
                    &serde_json::to_value(&singbox_config).map_err(|_| {
                        StartError::from("Cannot identify Tailscale endpoint ownership".to_string())
                    })?,
                    ts_gate,
                    self.mesh.mint_tailscale_main_birth(),
                )
                .await
                .map_err(|_| {
                    StartError::coded(
                        "Cannot close transient Tailscale login before starting the main core"
                            .to_string(),
                        code::STARTUP_FAILED,
                    )
                })?;
            // A marker may have appeared during the async preflight. The final
            // shared claim/Stop-to-spawn exclusion is still unsupported; this
            // late fence ensures the legacy path does not intentionally spawn
            // after observing a managed document.
            self.admit_legacy_start()?;
            // 不 abort：探测自带 1.5s 超时，未完成时只等「探测起点 + 1.5s」的剩余时间；正常网络早已
            // 完成，只有黑洞型阻断会多等。
            if let Some(probe) = doh_probe.take() {
                doh_blocked = probe.await.unwrap_or(false);
            }
            let t_spawn = std::time::Instant::now();
            let main_claim_token = main_reservation.claim_token();
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if via_helper
                && startup_cli_proof
                    .as_ref()
                    .is_some_and(|entry| !entry.still_current())
            {
                return Err(StartError::from(
                    "Core bytes changed after preflight; retry startup".to_owned(),
                ));
            }
            // The iOS preflight's single regeneration, once the provider took it.
            #[cfg(target_os = "ios")]
            let mut ios_rebound: Option<GateRun> = None;
            // A failed start after a lost rebind answer names neither run's rule sets.
            #[cfg(target_os = "ios")]
            let mut ios_rebind_undecided = false;
            let pid = if cfg!(target_os = "android") {
                // ── Android 腿（既有 `via_helper` seam 的**第三条腿**）──
                // 不 spawn、无 child、无 pid：核跑在**本进程内**的 libbox 里，由 `VpnService` 承载
                // （tun fd 只能由它 `establish()`，且那个 fd 是进程内才有意义的 int）。
                //
                // **失败是终态、不进重试预算**（与 helper 腿同口径）：桥的失败面是「无 VPN 授权 /
                // 内核拒收这份配置 / 前台没有 Activity」，三者都不是重试能治的竞态；而重试要付的是
                // 用户可见的十几秒空等。真正的瞬态（端口占用）在 Android 上不存在——管理口是进程内
                // 回环，且每腿都会重解析。
                // A bridge that cannot dispatch is still a pre-start failure:
                // the unarmed reservation guard may roll it back under TS gate.
                super::android_bridge::main_start_dispatch_available()
                    .map_err(|(message, error_code)| StartError::coded(message, error_code))?;
                let preparation = android_preparation
                    .as_ref()
                    .ok_or_else(|| StartError::from("Android 起核缺少原生准备准入".to_owned()))?;
                let Some(android_birth) = self
                    .book_android_global_start_for_generation(my_gen, main_claim_token.clone())?
                else {
                    drop(main_reservation);
                    return Ok(self.status());
                };
                main_reservation.arm_external_start();
                #[cfg(target_os = "android")]
                android_rule_assets.set_dispatched(true);
                match super::android_bridge::start_core_with_birth(
                    &gate_config_json,
                    android_birth.clone(),
                    preparation,
                )
                .await
                {
                    Ok(receipt) => {
                        self.confirm_android_global_start(&android_birth, receipt.exact_target())?;
                        android_preparation
                            .take()
                            .expect("native Ready consumed its Start reservation")
                            .confirm_consumed();
                        0
                    }
                    Err((msg, error_code)) => {
                        let busy = error_code == super::android_bridge::MAIN_BUSY_NO_BIRTH;
                        if busy || error_code == super::android_bridge::ENDPOINT_RETIRED_NO_BIRTH {
                            self.abandon_android_global_start_without_birth(&android_birth)
                                .map_err(|e| StartError::coded(e, code::STARTUP_FAILED))?;
                            main_reservation.confirmed_no_external_writer();
                            #[cfg(target_os = "android")]
                            android_rule_assets.set_dispatched(false);
                            if busy {
                                if passive_android {
                                    return Ok(self.status());
                                }
                                self.set_error(&msg, code::STARTUP_FAILED);
                                return Err(StartError::coded(msg, code::STARTUP_FAILED));
                            }
                            retired_endpoint_retries += 1;
                            if retired_endpoint_retries <= 8 {
                                log::warn!(
                                    "Android 旧管理端点预检拒绝；重分配新端口再试（第 {retired_endpoint_retries} 次）"
                                );
                                continue;
                            }
                            let exhausted = "Android 管理端点重分配预算耗尽；请完全退出应用后重试";
                            self.set_error(exhausted, code::STARTUP_FAILED);
                            return Err(StartError::coded(exhausted, code::STARTUP_FAILED));
                        }
                        self.retain_failed_android_start_for_stop(&android_birth);
                        // Close the failed attempt while still holding the TS gate, as the
                        // readiness failure legs do; a certain ACK lets Start run again.
                        if let Err(error) = self.kill_core_and_release_main(ts_gate).await {
                            log::warn!("Android 起核失败后收尾停核未确认：{error}");
                        }
                        if self.gate.generation() == my_gen {
                            if let Some(tag) =
                                initial_rule_source_ordinal(&msg).and_then(|ordinal| {
                                    rejected_builtin_source(
                                        &singbox_config,
                                        &deps.runtime_rules_dir,
                                        ordinal,
                                    )
                                })
                            {
                                return Err(self.builtin_rule_start_error(vec![tag]));
                            }
                        }
                        self.set_error(&msg, error_code);
                        return Err(StartError::coded(msg, error_code));
                    }
                }
            } else if cfg!(target_os = "ios") {
                #[cfg(target_os = "ios")]
                {
                    let rule_checks =
                        ios_rule_check_configs(&singbox_config, &deps.runtime_rules_dir);
                    let id_to_tag = if singbox_config
                        .endpoints
                        .iter()
                        .flatten()
                        .any(|endpoint| endpoint.type_field == "ikev2-client")
                    {
                        build_id_to_tag_map(
                            &effective_user_config
                                .servers
                                .iter()
                                .map(ServerLikeRef)
                                .collect::<Vec<_>>(),
                        )
                    } else {
                        BTreeMap::new()
                    };
                    let ikev2_checks = ios_ikev2_check_configs(
                        &singbox_config,
                        &effective_user_config,
                        &id_to_tag,
                    );
                    let prepare = || {
                        self.gate.with_current_generation(my_gen, |_live| {
                            let mut slot = self.ios_ready_session.write().map_err(|_| {
                                StartError::from("iOS main custody poisoned".to_owned())
                            })?;
                            if slot.as_ref().is_some_and(|owner| !owner.allows_successor()) {
                                return Err(StartError::coded(
                                    "nativeRetirementUnknown",
                                    code::IOS_RETIREMENT_UNKNOWN,
                                ));
                            }
                            let start =
                                tauri_plugin_polaris_ios::prepare_start(&gate_config_json, my_gen)
                                    .map_err(StartError::from)?;
                            *slot = Some(super::IosMainCustody {
                                generation: my_gen,
                                origin: super::IosMainOrigin::LocalStart(start.clone()),
                                config_digest: polaris_updater::sha256_hex(
                                    gate_config_json.as_bytes(),
                                ),
                                main_token: main_claim_token.clone(),
                                runtime_birth: Some(main_reservation.birth_token()),
                                ready: None,
                                stop_target: None,
                                stopped: None,
                                measurement: None,
                                observed_read_attempt:
                                    super::prerequisite::ObservedIosReadAttempt::default(),
                                observed_log_history_read: false,
                            });
                            Ok(start)
                        })
                    };
                    let prepared = match &request_attempt {
                        Some(attempt) => attempt.while_active(prepare).flatten(),
                        None => prepare(),
                    };
                    let Some(start) = prepared else {
                        return Ok(self.status());
                    };
                    let start = start?;
                    // Original native request, full main token/config and callback cell
                    // are retained before the single native dispatcher can submit.
                    main_reservation.arm_external_start();
                    match async {
                        let measurement = probe_proxy_port.and_then(|probe_port| {
                            super::prerequisite::ios_measurement_start_capture(
                                &config,
                                &effective_user_config,
                                &singbox_config,
                                api_port,
                                probe_port,
                                network_canary.as_ref(),
                            )
                        });
                        let (rejected, preflight_rejected) = tokio::sync::oneshot::channel();
                        let preflight = tauri_plugin_polaris_ios::RulePreflight {
                            checks: rule_checks
                                .iter()
                                .chain(&ikev2_checks)
                                .map(serde_json::to_string)
                                .collect::<Result<Vec<_>, _>>()
                                .unwrap_or_default(),
                            rejected,
                        };
                        let started = async {
                            match native_producer
                                .as_ref()
                                .and_then(|producer| producer.legacy_recovery_digest.get())
                            {
                                Some(digest) => {
                                    tauri_plugin_polaris_ios::start_legacy_recovery_prepared(
                                        &start,
                                        digest,
                                        measurement.as_ref(),
                                        preflight,
                                    )
                                    .await
                                }
                                None => {
                                    tauri_plugin_polaris_ios::start_managed_prepared(
                                        &start,
                                        measurement.as_ref(),
                                        preflight,
                                    )
                                    .await
                                }
                            }
                        };
                        tokio::pin!(started);
                        // A decisive rejection arrives while the provider still awaits
                        // activation; this same start regenerates once and rebinds.
                        let ready = tokio::select! {
                            ready = &mut started => ready?,
                            Ok(results) = preflight_rejected => {
                                let results = results.iter().map(|result| {
                                    (result.validation.as_str(), result.validation_error.as_str())
                                });
                                let tags = ios_preflight_rejections(
                                    &rule_checks,
                                    results.clone().take(rule_checks.len()),
                                    &deps.runtime_rules_dir,
                                );
                                let peeled = ios_ikev2_preflight_rejections(
                                    &ikev2_checks,
                                    results.skip(rule_checks.len()),
                                    &id_to_tag.into_iter().map(|(id, tag)| (tag, id)).collect(),
                                    effective_user_config.effective_selected_server_id(),
                                );
                                let mut regenerated = None;
                                let mut staged_peeled = kernel_peeled.clone();
                                let mut staged_builtins = isolated_builtins.clone();
                                if !tags.is_empty() || !peeled.is_empty() {
                                    staged_builtins.extend(tags);
                                    staged_peeled.extend(peeled.clone());
                                    let run = match Box::pin(
                                        self.generate_and_gate_with_runtime_bindings(
                                            &user_config,
                                            &deps,
                                            &config_path,
                                            binary_res.as_deref().ok(),
                                            &mut staged_peeled,
                                            &mut staged_builtins,
                                            &runtime_binding_plan.bindings,
                                        ),
                                    )
                                    .await
                                    {
                                        Ok(gate) => self
                                            .consume_gate_outcome(
                                                gate,
                                                &user_config,
                                                &config,
                                                &config_path,
                                                &deps,
                                                my_gen,
                                            )
                                            .map_err(|error| error.to_string()),
                                        Err(error) => Err(error),
                                    };
                                    match run {
                                        Ok(run)
                                            if ios_preflight_keeps_other_endpoints(
                                                &singbox_config, &run.singbox_config, &peeled,
                                            ) =>
                                        {
                                            regenerated = Some(run)
                                        }
                                        Ok(_) => log::error!(
                                            "iOS 预检后的重新生成改变了 endpoints，不重绑，原配置照常激活"
                                        ),
                                        Err(_) => log::warn!(
                                            "iOS 预检后的重新生成失败，不重绑，原配置照常激活"
                                        ),
                                    }
                                }
                                let rebind_measurement = regenerated.as_ref().and_then(|run| {
                                    probe_proxy_port.and_then(|probe_port| {
                                        super::prerequisite::ios_measurement_start_capture(
                                            &config,
                                            &run.effective_user_config,
                                            &run.singbox_config,
                                            api_port,
                                            probe_port,
                                            run.network_canary.as_ref(),
                                        )
                                    })
                                });
                                let rebind = tauri_plugin_polaris_ios::rebind_start(
                                    &start,
                                    regenerated.as_ref().map(|run| run.gate_config_json.as_str()),
                                    rebind_measurement.as_ref(),
                                )
                                .await;
                                let adopt = |run: &GateRun| {
                                    let digest =
                                        polaris_updater::sha256_hex(run.gate_config_json.as_bytes());
                                    self.gate.with_current_generation(my_gen, |_live| {
                                        if let Ok(mut slot) = self.ios_ready_session.write() {
                                            if let Some(owner) = slot.as_mut().filter(|owner| {
                                                owner.request_id() == start.request_id()
                                            }) {
                                                owner.config_digest = digest;
                                            }
                                        }
                                    });
                                };
                                let ready = match self.settle_ios_rebind(regenerated, rebind) {
                                    IosRebind::Settled(run) => {
                                        ios_rebound = run;
                                        if let Some(run) = &ios_rebound {
                                            adopt(run);
                                        }
                                        started.await?
                                    }
                                    IosRebind::Undecided(run) => {
                                        ios_rebind_undecided = true;
                                        let ready = started.await?;
                                        ios_rebind_undecided = false;
                                        ios_rebound = self.decide_ios_rebind(
                                            run,
                                            &polaris_updater::sha256_hex(
                                                gate_config_json.as_bytes(),
                                            ),
                                            ready.config_digest(),
                                        )?;
                                        if let Some(run) = &ios_rebound {
                                            adopt(run);
                                        }
                                        ready
                                    }
                                };
                                if ios_rebound.is_some() {
                                    kernel_peeled = staged_peeled;
                                    isolated_builtins = staged_builtins;
                                }
                                ready
                            }
                        };
                        // Reload can complete between Ready and host publication.
                        // Keep the same original start while capturing its full history.
                        tauri_plugin_polaris_ios::refresh_ready_session(&ready).await
                    }
                    .await
                    {
                        Ok(receipt) => {
                            if let Some(token) = &main_claim_token {
                                self.mesh
                                    .bind_tailscale_main_ready_scope(token, ts_gate, &receipt)
                                    .map_err(StartError::from)?;
                            }
                            self.gate.with_current_generation(my_gen, |_live| {
                                if let Ok(mut ready) = self.ios_ready_session.write() {
                                    if let Some(owner) = ready
                                        .as_mut()
                                        .filter(|owner| owner.request_id() == start.request_id())
                                    {
                                        owner.ready = Some(receipt);
                                    }
                                }
                            });
                        }
                        Err(msg) => {
                            if start
                                .no_store_terminal()
                                .is_some_and(|receipt| receipt.belongs_to(&start))
                            {
                                main_reservation.confirmed_no_external_writer();
                                if let Ok(mut slot) = self.ios_ready_session.write() {
                                    if let Some(owner) = slot
                                        .as_mut()
                                        .filter(|owner| owner.request_id() == start.request_id())
                                    {
                                        owner.main_token = None;
                                    }
                                }
                            }
                            if self.gate.generation() != my_gen {
                                return Ok(self.status());
                            }
                            if let Some(tag) = initial_rule_source_ordinal(&msg)
                                .filter(|_| !ios_rebind_undecided)
                                .and_then(|ordinal| {
                                    rejected_builtin_source(
                                        ios_rebound
                                            .as_ref()
                                            .map_or(&singbox_config, |run| &run.singbox_config),
                                        &deps.runtime_rules_dir,
                                        ordinal,
                                    )
                                })
                            {
                                return Err(self.builtin_rule_start_error(vec![tag]));
                            }
                            // These exact prefixes are emitted by the native NSError adapter.
                            // Unknown failures remain StartupFailed; no timeout is permission denial.
                            let error_code = match msg.split_once(':').map(|(code, _)| code) {
                                Some("ForegroundRequired") => code::IOS_FOREGROUND_REQUIRED,
                                Some("PermissionDenied") => code::IOS_VPN_PERMISSION_DENIED,
                                _ => code::STARTUP_FAILED,
                            };
                            self.set_error(&msg, error_code);
                            return Err(StartError::coded(msg, error_code));
                        }
                    }
                }
                0
            } else if via_helper {
                // 经 helper 起（阻塞 IPC 挪 spawn_blocking；helper 核无本地 child 句柄）。
                // 让位 → Ok(None) → 静默返回（接管方拥有已提交 pid + core_via_helper 标记，负责收口）。
                match self
                    .spawn_core_via_helper(
                        &binary,
                        &config_path,
                        &user_config,
                        my_gen,
                        &mut main_reservation,
                    )
                    .await
                {
                    Ok(Some(pid)) => pid,
                    Ok(None) => return Ok(self.status()),
                    // helper 起核失败 = R27.3 已决策终态（前端 SettingsHelper 引导先装 helper），**不重试**。
                    // 码随这一次的失败出栈：配套闸落 `HELPER_CORE_MISMATCH`，其余没有专属码的
                    // 一律是笼统的启动失败。
                    Err(e) => {
                        let error_code = e.code.unwrap_or(code::STARTUP_FAILED);
                        self.set_error(&e.message, error_code);
                        return Err(StartError::coded(e.message, error_code));
                    }
                }
            } else {
                #[cfg(not(any(target_os = "android", target_os = "ios")))]
                if let Err(message) =
                    require_direct_startup_cli_proof(&binary, startup_cli_proof.as_ref())
                {
                    if self.gate.generation() != my_gen {
                        return Ok(self.status());
                    }
                    self.set_error(&message, code::CORE_BUNDLE_MISMATCH);
                    return Err(StartError::coded(message, code::CORE_BUNDLE_MISMATCH));
                }
                // ── 直起临界区（与 stop 的「取 child」互斥）──
                // 竞态不变式：stop() 先 bump 世代、再取 child 锁；本处在**持锁期间**判世代。
                //   · 本判定先于 stop 的 bump → 本腿 spawn 并存 child；stop 随后取到 child 并杀 → 无孤儿。
                //   · stop 的 bump 先于本判定 → 本腿直接让位、**根本不 spawn** → 无孤儿。
                // stdout/stderr → 日志 sink（logging.rs 已装 log::Log 实现）。**排空接线写在请求里**：
                // spawner 在返回之前就把两个读端交给这个闭包，核从起来的第一毫秒起就有人读它，
                // 「起了核却忘记排空」在类型上写不出来（见 `StdioPolicy`）。
                // stdout 不接真因收集：sing-box 的 `log.Fatal` 走包级 `std` logger，其 writer 恒是
                // **os.Stderr**（`log/export.go` 的 `init()`；`--disable-color` 分支 `cmd/sing-box/cmd.go:55`
                // 换的也仍是 os.Stderr）。给 stdout 也接一份 = 白扫每一行。
                // 两条腿共用同一个交接闸：核就绪后日志改由 `SubscribeLog` 流承担，本腿只剩起核期与
                // FATAL 分类（见 `pipe_to_log` 文档）。
                let handoff: CoreLogHandoff = Arc::new(AtomicBool::new(false));
                let sink_handoff = Arc::clone(&handoff);
                let sink_fatal = Arc::clone(&fatal_slot);
                let mut req = crate::runtime::core_execution::run_request(
                    &binary,
                    crate::runtime::core_identity::ExecPurpose::RunMain,
                    &config_path,
                    StdioPolicy::drain(move |stdout, stderr| {
                        pipe_to_log(
                            stdout,
                            SING_BOX_TARGET,
                            None,
                            Some(Arc::clone(&sink_handoff)),
                        );
                        pipe_to_log(
                            stderr,
                            SING_BOX_TARGET,
                            Some(sink_fatal),
                            Some(sink_handoff),
                        );
                    }),
                )
                .map_err(|e| e.to_string())?;
                // 核输出恒进日志 sink（非 TTY）；sing-box 不自行关色，不加 flag 会混入 ANSI 转义。
                req.extra_args = vec!["--disable-color".to_string()];
                // The admitted RunMain factory also passes this explicit state directory
                // as Core -D. It is never inferred from config_path or ambient CWD;
                // temporary login/speedtest requests do not acquire a recovery root.
                req.working_dir = Some(self.config.dir().to_path_buf());
                #[cfg(windows)]
                if singbox_config
                    .polaris_windows_directory
                    .as_ref()
                    .and_then(|envelope| envelope["version"].as_u64())
                    == Some(2)
                {
                    req.extra_args.extend([
                        "--resource-directory".into(),
                        self.config.dir().to_string_lossy().into_owned(),
                    ]);
                }
                // Reuse the validated file observation; retain it across synchronous
                // spawn and bind it to the opaque identity returned for that Child.
                #[cfg(not(any(target_os = "android", target_os = "ios")))]
                let launch_tls = startup_cli_proof.clone();
                // The seal and the returned Child share this original birth,
                // including a direct launch that owns no Tailscale directory yet.
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                let main_claim_token = Some(main_reservation.claim_main_birth()?);
                let direct_proof_rejected = std::cell::Cell::new(false);
                let direct_spawn = self.spawn_direct_native(
                    native_producer.as_ref(),
                    my_gen,
                    || {
                        #[cfg(not(any(target_os = "android", target_os = "ios")))]
                        if let Err(message) =
                            require_direct_startup_cli_proof(&binary, launch_tls.as_ref())
                        {
                            direct_proof_rejected.set(true);
                            return Err(polaris_core_supervisor::SpawnError::Spawn {
                                bin: binary.clone(),
                                source: std::io::Error::new(
                                    std::io::ErrorKind::PermissionDenied,
                                    message,
                                ),
                            });
                        }
                        TokioSpawner::new().spawn(req).map(|spawned| spawned.child)
                    },
                    main_claim_token.clone(),
                    || main_reservation.arm_external_start(),
                );
                if direct_spawn.is_err() {
                    // Returned Err means this invocation never returned a live Child;
                    // the protected factory marks its definite spawn Err separately.
                    main_reservation.confirmed_no_external_writer();
                }
                match direct_spawn {
                    Ok(Some((pid, identity))) => {
                        #[cfg(not(any(target_os = "android", target_os = "ios")))]
                        if let Err(reason) = self.capture_direct_startup_cli_proof(
                            &binary,
                            launch_tls.as_ref(),
                            my_gen,
                            &identity,
                        ) {
                            return self
                                .reject_direct_startup_cli_proof(my_gen, &identity, ts_gate, reason)
                                .await;
                        }
                        log_pipe_handoff = Some(handoff);
                        direct_run_identity = Some(identity);
                        pid
                    }
                    Ok(None) => return Ok(self.status()),
                    Err(error) if direct_proof_rejected.get() => {
                        if self.gate.generation() != my_gen {
                            return Ok(self.status());
                        }
                        self.set_error(&error.message, code::CORE_BUNDLE_MISMATCH);
                        return Err(StartError::coded(error.message, code::CORE_BUNDLE_MISMATCH));
                    }
                    Err(error) if error.admission_denied => return Err(error),
                    Err(error) => {
                        let msg = error.message;
                        // Spawn failure releases the child lock before any
                        // retry sleep. No Child was installed on this path.
                        if attempt <= budget.max_retries && is_retryable_start_error(&msg) {
                            log::warn!(
                                "sing-box spawn 失败（第 {attempt} 次，可重试）→ 预算内自动重试：{msg}"
                            );
                            // 退避期被接管 → 让位（本腿 spawn 就没成，无核可孤；不 set_error、不重试）。
                            let t_backoff = std::time::Instant::now();
                            let superseded =
                                self.sleep_start_backoff(&budget, attempt, my_gen).await;
                            retry_backoff_ms += t_backoff.elapsed().as_millis();
                            if superseded {
                                return Ok(self.status());
                            }
                            continue;
                        }
                        self.set_error(&msg, code::STARTUP_FAILED);
                        return Err(StartError::coded(msg, code::STARTUP_FAILED));
                    }
                }
            };
            #[cfg(target_os = "ios")]
            let (
                singbox_config,
                effective_user_config,
                mesh_route_prepared,
                pruned_rule_set_tags,
                pruned_env_rules,
                network_canary,
            ) = match ios_rebound {
                Some(run) => (
                    run.singbox_config,
                    run.effective_user_config,
                    run.mesh_route_prepared,
                    run.pruned_rule_set_tags,
                    run.pruned_env_rules,
                    run.network_canary,
                ),
                None => (
                    singbox_config,
                    effective_user_config,
                    mesh_route_prepared,
                    pruned_rule_set_tags,
                    pruned_env_rules,
                    network_canary,
                ),
            };
            let spawn_attempt_ms = t_spawn.elapsed().as_millis();
            spawn_ms += spawn_attempt_ms;
            log::info!("起核耗时：spawn子进程={spawn_attempt_ms}ms（viaHelper={via_helper}）");
            // helper 腿已经在 IPC 回包后立即提交 pid 并完成存活探测；这里只提交直起腿，避免同一 pid
            // 连续写两次同一把锁。该微段单独记账，验证它是否值得继续优化，而不是凭感觉删安全检查。
            // Android 腿**不提交 pid**：核在本进程内，没有号码可记。写 `Some(0)` 会被
            // `status()`、诊断以及 stale 清扫的「受管 pid 排除表」当成一个真实号码引用
            // ——那等于给 0 号发一张免死金牌。
            if !via_helper && !cfg!(any(target_os = "android", target_os = "ios")) {
                let pid_commit_started = std::time::Instant::now();
                if let Ok(mut g) = self.pid.lock() {
                    *g = Some(pid);
                }
                log::info!(
                    "起核耗时：直起pid提交={}us",
                    pid_commit_started.elapsed().as_micros()
                );
            }
            log::info!("sing-box 已 spawn：pid={pid}（viaHelper={via_helper}）");

            // ── 就绪门（core-supervisor 既有轮询逻辑；本层只注入真实 I/O）──
            //
            // 预算按**本次真正下发给核的那一份 config** 的规模算（naive 出站每个都是一个独立
            // Cronet Engine，内核在 bind 入站之前串行创建）。取材必须是 `singbox_config` 而不是
            // `user_config.servers`：两者之间隔着协议开关、订阅筛选与内核闸门剥离，从后者推必然与核
            // 实际拿到的那份漂移。**每腿重算**：闸门剥离是跨腿累积的，第 2 腿的 naive 数可能更少。
            let ready_budget_ms = main_core_ready_timeout_ms(&singbox_config);
            log::info!(
                "就绪门预算：{ready_budget_ms}ms（下限 {CORE_READY_TIMEOUT_FLOOR_MS}ms，本次下发 {} 个出站/端点、其中 naive {} 个）",
                main_core_parse_unit_count(&singbox_config),
                main_core_naive_count(&singbox_config)
            );
            let t_ready = std::time::Instant::now();
            let ready_outcome = self.wait_ready(api_port, my_gen, ready_budget_ms).await;
            ready_ms += t_ready.elapsed().as_millis();
            match ready_outcome {
                CoreReadyOutcome::Ready => {
                    // #327：就绪 ≠ TUN 网卡建出来了（就绪门只验管理口 + 进程活）。**逐腿**正向验证适配器
                    // 存在性；缺失 = 本腿失败，走重试预算而非直接硬终止 —— 网卡挂载失败多为瞬态，而重试
                    // 腿开头的 kill_core 会把这一次的核连同它半建的网卡一并清掉，下一腿是干净的重来。
                    let t_tun_adapter = std::time::Instant::now();
                    let observation = self
                        .probe_tun_adapter_present(
                            user_config.proxy_mode_type,
                            &tun_adapter_name,
                            attempt,
                        )
                        .await;
                    tun_adapter_ms += t_tun_adapter.elapsed().as_millis();
                    if observation == TunAdapterObservation::Present {
                        tun_adapter_ever_seen = true;
                    }
                    let verdict = classify_tun_adapter_leg(
                        observation,
                        tun_adapter_ever_seen,
                        attempt,
                        budget.max_retries,
                    );
                    if verdict == TunAdapterVerdict::Proceed {
                        break (
                            pid,
                            api_port,
                            update_in_port,
                            subscription_update_in_port,
                            singbox_config,
                            deps,
                            pruned_rule_set_tags,
                            pruned_env_rules,
                            network_canary,
                            // 🔴 内核闸门剥除之后、**真正生成这份 config 的那套 servers**。
                            // 循环外紧接着就用它遮蔽 `user_config`，让出口自证 / 热切快照 / TS 逆表
                            // 三处按 id 反算 tag 时，算的是运行核里真实存在的那套 tag。
                            effective_user_config,
                            mesh_route_prepared,
                            t_ready + Duration::from_millis(ready_budget_ms),
                        );
                    }
                    // 探测最长 3s，期间可能被接管 → 与 Dead/Timeout 两腿同款复查：世代变了就静默让位
                    //（不 kill、不 set_error、不重试；接管方拥有该进程的所有权）。
                    if self.gate.generation() != my_gen {
                        log::info!("TUN 适配器验证期被接管（世代 {my_gen}）→ 让位，不闸");
                        return Ok(self.status());
                    }
                    // 核确实活着（就绪门刚判过），但它没有 TUN ⇒ 标 connected 是虚报，先拆掉再谈重试。
                    self.kill_core_and_release_main(ts_gate).await?;
                    if verdict == TunAdapterVerdict::RetryLeg {
                        log::warn!(
                            "TUN 适配器未建出（第 {attempt} 次，iface={tun_adapter_name}）→ 预算内自动重试"
                        );
                        // 同 Dead/Timeout 腿：已 `kill_core()` → 取消腿无孤儿。
                        let t_backoff = std::time::Instant::now();
                        let superseded = self.sleep_start_backoff(&budget, attempt, my_gen).await;
                        retry_backoff_ms += t_backoff.elapsed().as_millis();
                        if superseded {
                            return Ok(self.status());
                        }
                        continue;
                    }
                    // 预算耗尽的两条终态：**必须分开**（用户的下一步动作不同，见 code 模块该项文档）。
                    let (msg, error_code) = if verdict == TunAdapterVerdict::TerminalNeverAppeared {
                        (
                            TUN_ADAPTER_MISSING_MSG.to_string(),
                            code::TUN_ADAPTER_MISSING,
                        )
                    } else {
                        // 曾见过又消失：wintun 本身建得出来，故不发 TUN_ADAPTER_MISSING（那会把用户
                        // 导向「重装驱动」这条错误的下一步）。message 载明现场，走 STARTUP_FAILED
                        // 的第 2 段原文送达（该码在前端覆盖门里正是按「message 才是诊断」豁免的）。
                        (
                            format!(
                                "TUN 虚拟网卡 {tun_adapter_name} 反复消失（起核期建出后又不见），已重试 {attempt} 次仍失败"
                            ),
                            code::STARTUP_FAILED,
                        )
                    };
                    self.set_error(&msg, error_code);
                    return Err(StartError::coded(msg, error_code));
                }
                CoreReadyOutcome::Superseded => {
                    // #176：被接管 → 静默让位，**绝不清理/绝不重试**（接管方拥有进程/端口所有权）。
                    log::info!("起核就绪等待期被接管（世代 {my_gen}）→ 静默让位，不清理");
                    return Ok(self.status());
                }
                // Dead/Timeout 腿在报错前**必须复查世代**：`wait_for_core_ready` 每轮只在轮首判一次
                // supersede，故存在「本轮已过 supersede 检查 → 用户点停止（bump 世代 + kill_core 取走
                // child）→ 同轮 is_ready 失败、is_alive 见 child=None 判进程死」的窗口 → 返 Dead 而非
                // Superseded。世代不等即等价让位腿：静默返回，不 kill、不 set_error、不重试。
                CoreReadyOutcome::Dead => {
                    if self.gate.generation() != my_gen {
                        log::info!(
                            "起核就绪期被接管（世代 {my_gen}，判定 Dead 系接管方拆核所致）→ 静默让位"
                        );
                        return Ok(self.status());
                    }
                    self.kill_core_and_release_main(ts_gate).await?;
                    let msg = "sing-box 启动期退出".to_string();
                    // #332：核自己吐的 FATAL 才知道**为什么**退出（就绪门只看得到「没了」）。
                    let fatal =
                        self.observe_core_fatal(via_helper, startup_log_cursor, &fatal_slot);
                    if let Some(CoreFatalKind::RuleSourceRejected(ordinal)) = fatal {
                        if let Some(tag) = rejected_builtin_source(
                            &singbox_config,
                            &deps.runtime_rules_dir,
                            ordinal,
                        )
                        .filter(|tag| isolated_builtins.insert(tag.clone()))
                        {
                            // Like the gate: the rejected built-in pauses and the
                            // retry, outside the budget, starts without it.
                            self.require_builtin_rule_repair(vec![tag]);
                            attempt = attempt.saturating_sub(1);
                            continue;
                        }
                    }
                    if self.suppress_netenv_after_fatal(fatal) {
                        // R4：本腿不计入重试预算（失败是配置形态导致的确定性失败，不是资源竞态）。
                        attempt = attempt.saturating_sub(1);
                        continue;
                    }
                    // #159/#176：起核期退出（CoreStartRetryError 等价，恒可重试）→ 预算内静默重起（届时
                    // wintun 适配器/双 utun 已释放，新尝试重解析端口+重生成盘）。上面已 kill_core → 无孤儿核。
                    if attempt <= budget.max_retries {
                        log::warn!("sing-box 起核期退出（第 {attempt} 次）→ 预算内自动重试");
                        // 退避期被接管 → 让位。**此处已 `kill_core()`**（上一行）⇒ 取消腿落的是干净终态：
                        // 无残留进程、无半启动状态（status 仍是上一稳定值，由接管方的 stop 清）。
                        let t_backoff = std::time::Instant::now();
                        let superseded = self.sleep_start_backoff(&budget, attempt, my_gen).await;
                        retry_backoff_ms += t_backoff.elapsed().as_millis();
                        if superseded {
                            return Ok(self.status());
                        }
                        continue;
                    }
                    let (msg, error_code) = settle_start_failure(msg, fatal);
                    self.set_error(&msg, error_code);
                    return Err(StartError::coded(msg, error_code));
                }
                CoreReadyOutcome::Timeout => {
                    if self.gate.generation() != my_gen {
                        log::info!(
                            "起核就绪期被接管（世代 {my_gen}，判定 Timeout 系接管方拆核所致）→ 静默让位"
                        );
                        return Ok(self.status());
                    }
                    self.kill_core_and_release_main(ts_gate).await?;
                    // 文案必须说得清「是不是规模导致的」：门已经按规模放宽过，只报「管理 API 未就绪」
                    // 会把用户导向端口/网络这条错误的下一步（见 `main_core_ready_timeout_message`）。
                    let msg =
                        main_core_ready_timeout_message(api_port, &singbox_config, ready_budget_ms);
                    // #332：超时腿同样可能是核已 FATAL 退出、只是就绪门先走完了预算（真因照样在 stderr 里）。
                    let fatal =
                        self.observe_core_fatal(via_helper, startup_log_cursor, &fatal_slot);
                    if let Some(CoreFatalKind::RuleSourceRejected(ordinal)) = fatal {
                        if let Some(tag) = rejected_builtin_source(
                            &singbox_config,
                            &deps.runtime_rules_dir,
                            ordinal,
                        )
                        .filter(|tag| isolated_builtins.insert(tag.clone()))
                        {
                            // Like the gate: the rejected built-in pauses and the
                            // retry, outside the budget, starts without it.
                            self.require_builtin_rule_repair(vec![tag]);
                            attempt = attempt.saturating_sub(1);
                            continue;
                        }
                    }
                    if self.suppress_netenv_after_fatal(fatal) {
                        attempt = attempt.saturating_sub(1);
                        continue;
                    }
                    if attempt <= budget.max_retries {
                        log::warn!("sing-box 起核超时（第 {attempt} 次）→ 预算内自动重试");
                        // 同 Dead 腿：已 `kill_core()` → 取消腿无孤儿。
                        let t_backoff = std::time::Instant::now();
                        let superseded = self.sleep_start_backoff(&budget, attempt, my_gen).await;
                        retry_backoff_ms += t_backoff.elapsed().as_millis();
                        if superseded {
                            return Ok(self.status());
                        }
                        continue;
                    }
                    let (msg, error_code) = settle_start_failure(msg, fatal);
                    self.set_error(&msg, error_code);
                    return Err(StartError::coded(msg, error_code));
                }
            }
        };

        // 就绪后再判一次世代：轮询末次判定与本处之间仍有窗口，接管方可能已拆核。
        if self.gate.generation() != my_gen {
            log::info!("起核就绪后被接管（世代 {my_gen}）→ 让位");
            return Ok(self.status());
        }

        // TCP readiness is not protocol admission. Query the authenticated API
        // of this exact start before publishing any running/baseline state. This
        // consumes the remaining existing ready budget, never a fresh retry budget.
        let StartupRuntimePairing {
            pairing: runtime_pairing,
            control: runtime_api_control,
            active: runtime_active,
            control_revision: runtime_control_revision,
        } = match self
            .confirm_startup_runtime_pairing(&singbox_config, my_gen, ready_deadline)
            .await
        {
            Ok(pairing) => pairing,
            Err(msg) => {
                if self.gate.generation() != my_gen {
                    return Ok(self.status());
                }
                self.kill_core_and_release_main(ts_gate).await?;
                self.set_error(&msg, code::CORE_BUNDLE_MISMATCH);
                return Err(StartError::coded(msg, code::CORE_BUNDLE_MISMATCH));
            }
        };
        if self.gate.generation() != my_gen {
            return Ok(self.status());
        }

        let mesh_route_submitted_confirmed = self
            .confirm_submitted_mesh_route_start(
                &mesh_route_prepared,
                &singbox_config,
                &runtime_api_control,
                runtime_active.as_ref(),
                ready_deadline,
            )
            .await;
        if let Err(msg) = self
            .confirm_startup_mesh_mode(
                &singbox_config,
                api_port,
                user_config.clash_api_secret.as_deref().unwrap_or_default(),
            )
            .await
        {
            if self.gate.generation() != my_gen {
                return Ok(self.status());
            }
            self.kill_core_and_release_main(ts_gate).await?;
            self.set_error(&msg, code::STARTUP_FAILED);
            return Err(StartError::coded(msg, code::STARTUP_FAILED));
        }

        // C-tun-conflict：post-flight 出口归属硬闸（仅 TUN 模式；设计 §4.2 方向①后验，D1/D2）。就绪 ≠ 夺到
        // 默认路由 —— 他方 VPN 仍占默认出口时我方 utun 抢不到流量，标 connected 是虚报（真机复现 2026-07-22）。
        // grace 内轮询出口接口，仍未从 baseline 切走 → 不标 running：kill_core + 报 TUN_ROUTE_NOT_CAPTURED。
        // 置于 running:true **之前**（D2 延后标，不做「先标再降级」的闪烁）。
        let t_tun_route = std::time::Instant::now();
        let captured_tun_interface = match self
            .verify_tun_route_captured(
                user_config.proxy_mode_type,
                tun_route_baseline,
                tun_route_probe_mark(&singbox_config.inbounds),
            )
            .await
        {
            Ok(interface) => interface,
            Err(msg) => {
                return self.reject_tun_route_start(my_gen, ts_gate, msg).await;
            }
        };
        let tun_route_ms = t_tun_route.elapsed().as_millis();
        log::info!("起核耗时：TUN路由校验={tun_route_ms}ms");

        // 🔴 **自此往下 `user_config` 一律指剥除后的那份。**
        //
        // 下面三处都要按 `serverId` 反算运行核里的 outbound tag：
        //   `build_switch_snapshot`（规则热切 PUT 的目标出站）
        //   `endpoint_tag_to_id`（端点 STATUS 帧的逆映射）
        //   `attest_selected_exit`（出口自证 —— `code::EXIT_MISMATCH` 是「用户以为走代理、实则
        //     明文直连」的唯一告警通道）
        // 而 `build_id_to_tag_map` 按**名字**去重、撞名追加 `(n)` ⇒ tag 是整个集合的函数。
        // 内核闸门剥掉「HK」之后，原本的「HK (1)」在运行核里就叫「HK」；这三处若拿未剥的全量
        // servers 算，得到的 tag 在运行核里根本不存在 —— 后果不是报错而是**静默错**：
        // 出口完全正确却打 EXIT_MISMATCH 假警报（告警一旦有假就会被整体无视），
        // 热切 PUT 打到不存在的出站上无声失败。
        //
        // 用遮蔽而不是逐处换参：遮蔽之后**任何**新增的下游消费点都自动拿到正确的那份，
        // 逐处换参则要求每个后来者都记得这件事。
        let user_config = effective_user_config;

        let new_status = ProxyStatus {
            actual_server_id: None,
            main_generation: my_gen,
            owned_stop_context: None, // IPC read-time context; never a stored selector mirror.
            applied_proxy_mode_type: None,
            running: true,
            network_offline: false,
            // 读时投影字段，存储态恒 false（真值 = `start_inflight` 计数，见字段文档）。
            starting: false,
            lifecycle_busy: false,
            reconnect_required: false,
            #[cfg(any(target_os = "android", target_os = "ios"))]
            tailnet_reconnect_required: false,
            mesh_route_source_revision: None,
            #[cfg(target_os = "android")]
            android_system_vpn: None,
            #[cfg(target_os = "ios")]
            ios_system_vpn: None,
            #[cfg(target_os = "ios")]
            ios_measurement: None,
            pid,
            // 起核就绪时刻 = 运行时长的零点。**取就绪后而非 spawn 时**：就绪前核还没在服务，
            // 把 12s 就绪门算进「已运行」是虚报。与 running 同生共死（stop/set_error 经 Default 清回 None）。
            start_time: Some(now_ms()),
            // 读时投影，存储态恒 None（见 ProxyStatus 文档）。
            uptime: None,
            // 本平台没发射 `mixed-in`（Android / iOS）→ 记 0（「不存在」），不报一个没人监听的口。
            // 判据与生成侧同一个函数、同一个平台串（`deps.platform`），两边不可能漂开。
            // 消费方经 `ProxyRuntime::local_http_proxy` 取址，那里在 0 时改走 `probe-proxy-in`。
            mixed_port: exposed_mixed_port(Platform::parse(&deps.platform), mixed_port),
            clash_api_port: api_port,
            // C19：暴露给更新链路消费方（resolve_update_proxy_target 据此选走 update-in 口 vs 直连）。
            update_in_port,
            subscription_update_in_port,
            // C6-5：据实际走哪条路由落面向前端的标记（helper 提权 vs 直起）。
            started_via_helper: via_helper,
            error: None,
            error_code: None,
            #[cfg(all(desktop, feature = "slint-desktop-host"))]
            terminal_fault_generation: None,
            builtin_rule_tags: Vec::new(),
        };
        // The libbox query now reaches the ready extension on iOS. Old query
        // support stays unknown; it is never promoted to cache-eligible evidence.
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let ready_tls = if !via_helper {
            self.direct_tls_snapshot(my_gen)
        } else {
            self.helper_running_tls_snapshot(my_gen, &runtime_api_control, &runtime_pairing)
                .await
        };
        #[cfg(any(target_os = "android", target_os = "ios"))]
        let ready_tls = self.tls_fingerprint_capabilities().await;
        if self.gate.generation() != my_gen {
            return Ok(self.status());
        }
        let captured_core_sha256 = ready_tls.binary_sha256.map(|digest| (my_gen, digest));
        let Some(management_ready) = self.publish_ready_core(
            my_gen,
            &config,
            &user_config,
            &singbox_config,
            &deps,
            StartupRuntimePairing {
                pairing: runtime_pairing,
                control: runtime_api_control,
                active: runtime_active,
                control_revision: runtime_control_revision,
            },
            ReadyCoreFacts {
                captured_core_sha256,
                doh_blocked,
                restore_applied,
                mesh_route: Some((mesh_route_prepared, mesh_route_submitted_confirmed)),
            },
            &new_status,
        ) else {
            return Ok(self.status());
        };
        if let Err(reason) = management_ready {
            if self.gate.generation() != my_gen {
                return Ok(self.status());
            }
            let msg = format!("启动管理接口未就绪：{reason}");
            if let Err(error) = self.kill_core_and_release_main(ts_gate).await {
                log::warn!("{msg}");
                return Err(error.into());
            }
            {
                let _publication = self.gate.lock_generation_publication();
                if self.gate.generation() != my_gen {
                    return Ok(self.status());
                }
                self.clear_runtime_config_baseline();
            }
            self.set_error_if_current(my_gen, &msg, code::STARTUP_FAILED);
            return Err(StartError::coded(msg, code::STARTUP_FAILED));
        }
        #[cfg(target_os = "android")]
        if self.gate.generation() == my_gen && super::android_bridge::core_started() {
            if let Err(error) = android_rule_assets.reclaim_retired(&config_path) {
                log::warn!("Android 旧规则目录清理失败：{error}");
            }
        }
        // A1：systemProxy 模式把 OS 系统代理指向本地 mixed 入站（127.0.0.1:mixedPort），否则流量不经核
        // = 表现「选直连也没启动」。放在**核已就绪之后**：核未就绪就设代理会把流量导向尚未服务的端口。
        // 与下方 residual 提示互斥（前者只在 systemProxy 生效、后者只在 tun 生效，见各自门控）。
        //
        // **必须早于 ready 生命周期 PUSH**：`App.tsx` 收到 ready 会立即重拉 `running:true`，继而触发
        // `system_proxy_get_status` 活态查询。若先 PUSH 再 await Windows `reg`，渲染端会在这段真实的启动事务
        // 中读到旧注册表、误报「系统代理未生效」，且把误报保留到 15s 后的下一拍。这里等待的是既有系统
        // 代理写入本身，不加延时；失败腿也会先落 `SYSTEM_PROXY_FAILED`，随后 ready 刷到的是诚实降级态。
        let t_system_proxy = std::time::Instant::now();
        self.maybe_enable_system_proxy(&user_config, mixed_port)
            .await;
        let system_proxy_ms = t_system_proxy.elapsed().as_millis();
        log::info!("起核耗时：系统代理设置={system_proxy_ms}ms");
        // 差集分母已换新，但此处**不提前 PUSH**：系统代理/DNS 等接管腿尚未落定，UI 收到同点配对的
        // ready 后会立刻探活。成功 PUSH 统一收在 `start` 包装的终态腿（先归还 `starting` 计数，再相邻发布
        // 差集 + ready）；失败/让位则各走自己的终态，不把“核端口已监听”冒充“接管事务已完成”。
        self.spawn_ready_tasks(
            my_gen,
            api_port,
            &user_config,
            &singbox_config,
            &deps,
            direct_run_identity,
            log_pipe_handoff,
        );
        // A4 触发点③（起核预置）**已折入上面的 selector 校正 stage 1**（上游 同款：`wantDirect` 时 PUT
        // `direct` 而非节点 tag）。此处不再单独预置 —— 两个独立写者对同一个 `proxy-selector` 各写一次，
        // 谁最后落地取决于调度，正是「flag 说已让位、selector 却指着未登录的 TS 出口」这类脱节的来源。
        log::info!("sing-box 已就绪：pid={pid} apiPort={api_port}");
        // **规则资源缺失告知**（T3）：本次生成真有 rule_set 被 fail-closed 剪掉 → 分流规则整段没了，
        // 用户看到的「智能分流」名不副实。放在出口自证**之前**：这是根因，出口自证是后果，后者若也
        // 命中应由它覆写 status（更贴近用户观感的「走错出口」）。两条都各自 emit 事件，互不遮蔽。
        // 空清单（资源齐全）→ 不发，零噪音。
        self.warn_pruned_rule_resources(&pruned_rule_set_tags);
        // 网络场景规则剔除通过独立告警报告，清单为空时只清除该告警。
        self.warn_network_profile_rules(&pruned_env_rules);
        // **网络场景命中态**（spec §6.3 方案 2）：换上本次运行核的 canary 表并挂探测任务（无表 ⇒ 只复位）。
        self.arm_network_canary(my_gen, network_canary);
        // **出口自证**：核已就绪 → 校验「实际生效出口 == 选中节点」，不一致即告警，绝不静默显示「已连接」。
        // 放在 A1 之后：二者是正交的两条降级轴（A1 = OS 没把流量导进核；本检查 = 核内部出口指错了），
        // 各自独立 emit，互不遮蔽。纯静态、零 I/O、微秒级 → 不给已经偏慢的起核路径增加任何延迟。
        self.attest_selected_exit(
            &user_config,
            &singbox_config,
            restore_applied.then_some(&config),
        );
        // TUN 起来了 → 后台查一次「别人设的系统代理」并提示（只读不动手，见下方方法文档）。
        // 这只是 advisory、不是起核成立条件；Windows 真机首次 `reg query` 曾因系统冷态/安全软件扫描
        // 阻塞约 12s，把它 await 在主链会让网卡与路由早已就绪却仍显示「连接中」。后台腿带世代 +
        // running 守卫，停核/重连后不会补发陈旧提示。
        self.spawn_system_proxy_residual_warning(user_config.proxy_mode_type, my_gen);
        // **A-1a**：TUN 起来了 → 后台探一次本机**其它**隧道（Tailscale / 公司 VPN / ZeroTier），
        // 与本次发射的配置对撞判冲突（只读不动手，与上一行同款 advisory 后台腿）。
        //
        // 判据段必须是**这一次**发射的那份，故在此处（而不是探测回来之后）就地取值：
        //  · FakeIP 段与 TUN 地址从 `singbox_config` 读回 —— 那就是内核吃进去的字节；
        //  · 组网段走 `mesh_forced_route_cidrs` + **喂给本次生成的那份观测快照**（`deps` 里的那一份，
        //    不是现取一份）。现取会让它变成「另一份计算」：核起来之后又收到一帧 STATUS，判定
        //    用的段就与内核吃的那份分叉；而传空则更糟 —— 自建 tailnet 的真实前缀（实测
        //    `32.0.0.0/24`）根本进不了 `mesh_cidrs`，`MeshOverlap` 一条都判不出来。
        //
        // `own_interfaces` 两个来源都要：配置里的 `interface_name`（Linux/Windows）+ post-flight
        // 真观测到的出口别名（macOS 的 `utunN` 由内核分配，配置里没有这个名字）。漏了任一条，
        // 我方自己的路由会被当成"别人的隧道"，自指告警与真告警混在一起，整条告警就废了。
        let tunnel_conflict_criteria =
            polaris_config_engine::builder::tunnel_conflict::emitted_conflict_criteria(
                &singbox_config,
                &user_config.servers,
                &deps.observed_tailnet_addresses,
            );
        let own_tunnel_interfaces = own_tunnel_interfaces(
            &singbox_config,
            captured_tun_interface
                .as_ref()
                .and_then(ExitInterfaceId::alias),
        );
        self.spawn_foreign_tunnel_conflict_probe(
            user_config.proxy_mode_type,
            my_gen,
            tunnel_conflict_criteria,
            own_tunnel_interfaces,
        );
        // Reconcile the emitted System Tailscale exit after binding the
        // management channel to this Core generation.
        let t_mesh_route = std::time::Instant::now();
        self.reconcile_emitted_exit_route(my_gen).await;
        let mesh_route_ms = t_mesh_route.elapsed().as_millis();
        log::info!("起核耗时：mesh路由接线={mesh_route_ms}ms");
        // C7：TUN 起核尾接管系统 DNS（mac networksetup；Linux helper→resolved；Windows no-op）。
        // 门 = **TUN 模式 且 用户未关 `dnsConfig.takeoverSystemDns`**（1:1 上游 `ProxyManager.ts:1103`
        // `proxyModeType === 'tun' && config.dnsConfig?.takeoverSystemDns !== false`）。
        //
        // 两条门是**合取而非冲突**：TUN 是「什么时候技术上需要接管」（on-link 的 LAN/ISP DNS 不进 TUN →
        // hijack-dns 看不到），开关是「用户是否同意我们动系统解析器」（企业内网/自管 DNS 的用户会关）。
        // 此前开关在 Rust 侧无消费者 = 装饰开关：用户关掉后系统 DNS 照样被改写，且**关不掉也还不回来**。
        //
        // else 腿（非 TUN / 用户关了）只还原可能残留的受控 DNS（对齐 上游 同处 else 分支）：覆盖
        // 「TUN→其它模式」与「开→关」两种切换。通用网络 watcher 不归 DNS 开关管，见分支后的统一启动。
        let t_dns = std::time::Instant::now();
        //
        // 接管方式取**本平台生效值**（[`ProxyModeType::effective_on`]）。Android 上零行为差：
        // 两条腿最终都落在 `SystemDnsOpsImpl` 的 Android 臂上，而那里 `takeover_supported()`
        // 恒 false ⇒ 控制器在写 marker 之前就早退 ⇒ set/restore 都是诚实的 no-op（该平台的
        // 系统解析器不在链路上，DNS 由核在 tun fd 内自理）。
        if user_config
            .proxy_mode_type
            .effective_on(self.helper.platform())
            .is_tun()
            && dns_takeover != Some(false)
        {
            let dns_applied = self
                .set_system_dns_for_start(deps.linux_resolved_external)
                .await;
            if deps.linux_resolved_external && !dns_applied {
                // The checked controller already persisted its typed receipt and any
                // cleanup debt. Never transfer ownership back to Core on failure.
                return self.reject_linux_dns_start(my_gen, ts_gate).await;
            }
        } else if deps.linux_resolved_external {
            if !self.restore_system_dns_checked().await {
                return self.reject_linux_dns_start(my_gen, ts_gate).await;
            }
        } else {
            self.restore_system_dns_best_effort().await;
        }
        // 会话级绑定事实与 watcher 同刻接管。推断候选为空但存在显式绑定时也补一份快照，保证首次
        // 热插拔就能识别“失效”而不是把当前不可用状态误当基线。
        let explicit_interfaces = required_bind_interfaces(&user_config);
        let managed_tun_interface = managed_tun_interface_for_session(
            &user_config,
            Platform::current(),
            captured_tun_interface,
        );
        if let Some(owner) = protected_physical_root.take() {
            let sealed_epoch = self.network_epoch();
            let sealed = if crate::runtime::route_binding::protected_generated_policy_compatible(
                &singbox_config,
                &singbox_config,
            ) {
                match (
                    managed_tun_interface
                        .as_ref()
                        .and_then(ExitInterfaceId::alias),
                    sealed_epoch,
                ) {
                    (Some(alias), Some(epoch)) => owner.seal(alias, my_gen, epoch).await.is_ok(),
                    _ => false,
                }
            } else {
                false
            };
            if sealed {
                if let Some(epoch) = sealed_epoch {
                    self.attach_protected_physical_root(my_gen, epoch, owner);
                }
            } else {
                owner.revoke();
            }
        }
        let pre_ready_fingerprint = runtime_binding_fingerprint.clone();
        if runtime_binding_plan.candidate_count > 0 || !explicit_interfaces.is_empty() {
            if let Some(latest) = self.observe_network_interfaces().await {
                runtime_binding_fingerprint = Some(latest);
            }
        }
        let managed_tun_alias = managed_tun_interface
            .as_ref()
            .and_then(ExitInterfaceId::alias);
        let mut inferred_binding_changed_while_starting = inferred_binding_replan_needed(
            &NetworkChangeImpact {
                interface: true,
                ..Default::default()
            },
            &runtime_binding_plan,
            pre_ready_fingerprint.as_ref(),
            runtime_binding_fingerprint.as_ref(),
            managed_tun_alias,
        );
        // 网络在起核途中才通：watcher 还没订阅，收不到这次变化，没解析出的根在这里补探。
        if !inferred_binding_changed_while_starting
            && pre_ready_fingerprint
                .as_ref()
                .zip(runtime_binding_fingerprint.as_ref())
                .is_some_and(|(before, after)| {
                    interface_fingerprints_differ(before, after, managed_tun_alias)
                })
        {
            inferred_binding_changed_while_starting =
                reprobe_unresolved_roots(&mut runtime_binding_plan).await;
        }
        let explicit_unavailable = runtime_binding_fingerprint
            .as_ref()
            .map(|fingerprint| required_interfaces_unavailable(&explicit_interfaces, fingerprint))
            .unwrap_or_default();
        if !explicit_unavailable.is_empty() {
            let message = explicit_unavailable.diagnostic();
            log::warn!("起核后显式绑定网卡已不可用：{message}");
            self.set_nonfatal_error(&message, code::OUTBOUND_INTERFACE_UNAVAILABLE);
        }
        if let Ok(mut state) = self.runtime_binding_state.lock() {
            *state = RuntimeBindingState {
                plan: runtime_binding_plan.clone(),
                interface_fingerprint: runtime_binding_fingerprint.clone(),
                #[cfg(desktop)]
                default_interfaces: None,
                explicit_unavailable,
                managed_tun_interface: managed_tun_interface.clone(),
                watcher_tun_aliases: Arc::new(ManagedTunAliases::new(
                    managed_tun_interface
                        .as_ref()
                        .and_then(ExitInterfaceId::alias)
                        .map(str::to_owned),
                )),
            };
        }
        // 网络恢复探测是所有接管模式的公共能力，不能挂在「TUN 且 DNS 接管成功」这个窄门下。
        // DNS 热插拔重灌仍由 handle_network_change → dns_reconcile_should_run 独立门控。
        // watcher 只消费别名：Windows 订阅按别名解 LUID，macOS/Linux 按别名做文本匹配。
        #[cfg(desktop)]
        self.spawn_network_watcher(
            my_gen,
            managed_tun_interface
                .as_ref()
                .and_then(ExitInterfaceId::alias)
                .map(str::to_owned),
        );
        if inferred_binding_changed_while_starting {
            log::warn!("起核就绪前推断绑定接口事实发生变化 → 调度一次受控重启重新规划");
            self.schedule_restart_for_generation(my_gen);
        }
        let dns_ms = t_dns.elapsed().as_millis();
        log::info!("起核耗时：DNS接管={dns_ms}ms");
        // C7：核就绪尾刷 OS DNS 缓存（fire-and-forget，对齐 上游 `flushOsDnsCacheBestEffort('start')`）。
        self.flush_os_dns_cache_best_effort(Some(my_gen));
        // 总计：分段累计 + 未归因墙钟。未归因值把后续仍值得拆分的同步边角直接暴露出来，避免“段和看似
        // 很快、用户却仍等很久”；后台二进制自证不在主链，故不计入本总计。
        let segments_ms = preflight_ms
            + helper_gate_ms
            + rules_prep_ms
            + tun_baseline_ms
            // 预置阶段现在仅有逐目的网卡规划，归因总计保留同一墙钟字段。
            + parallel_prestart_ms
            + config_gen_ms
            + spawn_ms
            + ready_ms
            + tun_adapter_ms
            + retry_backoff_ms
            + tun_route_ms
            + system_proxy_ms
            + mesh_route_ms
            + dns_ms;
        let total_ms = t_total.elapsed().as_millis();
        let unattributed_ms = total_ms.saturating_sub(segments_ms);
        log::info!(
            "起核耗时：总计={total_ms}ms（已归因={segments_ms}ms 未归因={unattributed_ms}ms：\
             前置校验={preflight_ms}ms helper提权门={helper_gate_ms}ms 规则预置={rules_prep_ms}ms \
             TUN基线={tun_baseline_ms}ms 并行预置墙钟={parallel_prestart_ms}ms \
             [节点逐目的网卡={route_binding_ms}ms] 配置生成累计={config_gen_ms}ms \
             spawn累计={spawn_ms}ms 就绪等待累计={ready_ms}ms \
             TUN适配器累计={tun_adapter_ms}ms 重试退避累计={retry_backoff_ms}ms \
             TUN路由校验={tun_route_ms}ms 系统代理设置={system_proxy_ms}ms \
             mesh路由接线={mesh_route_ms}ms DNS接管={dns_ms}ms）"
        );
        self.capture_ready_main(
            my_gen,
            &config,
            &user_config,
            &serde_json::to_value(&singbox_config)
                .map_err(|error| StartError::from(error.to_string()))?,
            &new_status,
        )?;
        Ok(new_status)
    }

    /// 发布一个已确认就绪的核：热应用基线、快照和运行状态在同一个世代围栏里换新。
    /// `None` 表示世代已变，什么都没发布。
    #[allow(clippy::too_many_arguments, reason = "one readiness commit")]
    pub(super) fn publish_ready_core(
        self: &Arc<Self>,
        my_gen: u64,
        config: &Value,
        user_config: &UserConfig,
        singbox_config: &SingBoxConfig,
        deps: &GenerateConfigDeps,
        runtime: StartupRuntimePairing,
        facts: ReadyCoreFacts,
        new_status: &ProxyStatus,
    ) -> Option<Result<(), &'static str>> {
        // Build the selector baseline outside the publication fence, then
        // publish it with the matching running config and startup node set.
        let switch_snapshot = Self::build_switch_snapshot(user_config, singbox_config, deps);
        let tailnet_bindings = self.tailnet_bindings(config, singbox_config);
        let _publication = self.gate.lock_generation_publication();
        if self.gate.generation() != my_gen {
            return None;
        }
        self.capture_runtime_config_baseline(
            my_gen,
            deps.clone(),
            singbox_config.clone(),
            user_config.clone(),
            runtime.pairing,
        );
        if let Some(baseline) = self
            .runtime_config_baseline
            .write()
            .ok()
            .as_deref_mut()
            .and_then(Option::as_mut)
        {
            baseline.doh_blocked = facts.doh_blocked;
            baseline.observed_active = runtime.active;
            baseline.observed_control_revision = runtime.control_revision;
        }
        self.bind_runtime_api_control(my_gen, runtime.control);
        let current_config = config.clone();
        let startup_config = config.clone();
        let mut current = None;
        let ready = self.publish_startup_running(new_status, || {
            // Native exit-status readers acquire the selector before current config.
            let switch = self.switch_snapshot.write().ok();
            current = self.current_config.write().ok();
            let startup = self.startup_snapshot.write().ok();
            let identity = self.captured_core_sha256.lock().ok();
            move || {
                if let Some(mut switch) = switch {
                    *switch = Some(switch_snapshot);
                }
                if let Some(mut startup) = startup {
                    *startup = Some(startup_config);
                }
                if let Some(mut identity) = identity {
                    *identity = facts.captured_core_sha256;
                }
                if !facts.restore_applied {
                    self.restart_deferred.store(false, Ordering::SeqCst);
                }
            }
        });
        if ready.is_ok() {
            // Current-config readers wait for the accepted value. Dispatch
            // COEX with the short readiness locks released.
            match current {
                Some(mut current) => self.coex.commit_config(&mut current, current_config),
                None => self.coex.config_unavailable(),
            }
            // Keep the pre-start endpoint claim continuously through readiness.
            self.activate_tailnet_context(my_gen, tailnet_bindings);
            if let Some((ready_at_ms, (prepared, confirmed))) =
                new_status.start_time.zip(facts.mesh_route)
            {
                self.publish_mesh_route_run(prepared, ready_at_ms, confirmed);
            }
        } else {
            drop(current);
            // Reject new control calls even if native cleanup cannot settle.
            // Full baseline retirement still requires the original Stop ACK.
            self.invalidate_runtime_api_epoch(my_gen);
        }
        Some(ready)
    }

    /// 核就绪后的常驻后台任务，全部按世代退场。
    #[allow(clippy::too_many_arguments, reason = "one readiness handoff")]
    pub(super) fn spawn_ready_tasks(
        self: &Arc<Self>,
        my_gen: u64,
        api_port: u16,
        user_config: &UserConfig,
        singbox_config: &SingBoxConfig,
        deps: &GenerateConfigDeps,
        direct_run_identity: Option<super::process_supervision::RunIdentity>,
        log_pipe_handoff: Option<CoreLogHandoff>,
    ) {
        // selector 缓存可能覆盖本次配置，故就绪后后台校正；解锁和出口 IP 探测等校正结束。
        self.spawn_reassert_selector_selection(user_config.clone(), my_gen);
        // 核就绪 → 挂后台崩溃监测（**唯一**接线点：只在真正 running 后起，让位/失败腿不挂）。
        // 监测「核意外退出」并触发崩溃自愈；直起腿由 Child 绑定的 run 身份区分物理核，
        // helper 腿仍走既有请求世代与进程身份观察（见 `spawn_crash_monitor`）。
        self.spawn_crash_monitor(my_gen, direct_run_identity);
        // 核就绪 → 挂核日志 relay（`SubscribeLog`，同世代范式）。**无条件挂**：这是 TUN/helper 腿上
        // 日志页唯一的核日志来源，也是「改级别立刻生效、不必重启核」的承载（见方法文档）。
        // `log_pipe_handoff` 区分直起（有 stderr 管道，需交接 + 丢首帧历史）与 helper 起（无管道，收历史）。
        self.spawn_core_log_relay(my_gen, api_port, log_pipe_handoff);
        self.spawn_native_auto_relay(my_gen, api_port);
        self.spawn_rule_resource_observer(my_gen);
        // C3：核就绪 → 挂自动换节点心跳（同世代范式）。**无条件挂**，开关在循环内每 tick 读 `autoSwitchNode`
        // 动态判（对齐 上游 运行期 enable/disable）。与崩溃监测解耦：崩溃原地重启同节点，本腿只对「核活着
        // 但代理链不通」换节点。世代守卫退场同 relay。
        //
        // 单态核的停摆判据在此求值；Android 双态核另传无出口 TS id，让心跳从已提交 R
        // 动态判断当前 mode 对应的出口。不能读磁盘 D（保存未 Apply 时与运行核不同）。
        self.spawn_auto_switch_heartbeat(
            my_gen,
            deps.probe_proxy_port,
            deps.loopback_auth.clone(),
            crate::runtime::auto_switch::auto_switch_blocked_for_generation(user_config),
            singbox_config
                .experimental
                .as_ref()
                .and_then(|experimental| experimental.clash_api.as_ref())
                .and_then(|_| {
                    polaris_config_engine::builder::mesh_mode::mode_candidates(user_config)
                        .map(|(_, mesh_id)| mesh_id)
                }),
        );
        // A3：核就绪 → 挂 Tailscale STATUS relay（同世代范式）。tag→id 从**核实际启动的这份配置**构建
        // （核发的 endpointTag 恒是它启动时的 tag）。仅当配置含 tailscale 节点时才起（无 TS 节点 = 无端点帧，
        // 白建订阅纯浪费）。停核/接管由世代守卫退场 + `stop_inner`/崩溃腿清缓存。
        let has_tailscale = user_config.servers.iter().any(|server| {
            server.protocol
                == polaris_config_engine::user_config::server_config::Protocol::Tailscale
        });
        let has_openconnect = user_config.servers.iter().any(|server| {
            server.protocol
                == polaris_config_engine::user_config::server_config::Protocol::Openconnect
        });
        let has_openvpn = user_config.servers.iter().any(|server| {
            server.protocol
                == polaris_config_engine::user_config::server_config::Protocol::OpenvpnClient
        });
        // 三种 endpoint STATUS 共用一次逆映射构建。命令提交时仍会经
        // `management_target_for(serverId)` 重新解出本会话 endpoint tag。
        let endpoint_tag_to_id = (has_tailscale || has_openconnect || has_openvpn)
            .then(|| Arc::new(Self::endpoint_tag_to_id(user_config)));
        if has_tailscale {
            self.spawn_tailscale_status_relay(
                my_gen,
                api_port,
                Arc::new(
                    self.tailnet_context()
                        .map(|context| context.tag_to_id())
                        .unwrap_or_default(),
                ),
            );
        }
        // rc.2 原生端点状态：只为实际存在的协议挂对应流。tag 逆映射与 Tailscale 共用同一份运行配置
        // 真值；命令提交时仍会经 `management_target_for(serverId)` 重新解出本会话 endpoint tag。
        if has_openconnect {
            self.spawn_openconnect_status_relay(
                my_gen,
                api_port,
                Arc::clone(endpoint_tag_to_id.as_ref().expect("endpoint map exists")),
            );
        }
        if has_openvpn {
            self.spawn_openvpn_status_relay(
                my_gen,
                api_port,
                endpoint_tag_to_id.expect("endpoint map exists"),
            );
        }
    }

    /// 落盘的生成输入不含回调，读回后补上 [`Self::generate_deps`] 用的那几个。
    #[cfg(any(target_os = "android", target_os = "ios", test))]
    pub(super) fn restore_generate_callbacks(deps: &mut GenerateConfigDeps) {
        deps.is_valid_srs_fn = is_valid_srs_file;
        deps.log = config_log;
        deps.on_degraded = config_on_degraded;
    }

    /// Fail the same startup generation without erasing retryable controller debt.
    /// Cold DNS receipts currently require core_running(), so this runs after the
    /// internal running publication but before startup can return Ready successfully.
    pub(super) async fn reject_linux_dns_start<'a>(
        self: &Arc<Self>,
        generation: u64,
        ts_gate: &'a tokio::sync::MutexGuard<'a, ()>,
    ) -> Result<ProxyStatus, StartError> {
        if self.gate.generation() != generation {
            return Ok(self.status());
        }
        // DNS runs after mesh route installation. Reuse the complete stop
        // teardown under the already held gate: process-only retirement leaves
        // policy rules, watchers and runtime baselines alive after startup fails.
        let stopped = match self.stop_inner_under_gate(generation, ts_gate).await {
            Ok(Some(_)) => Ok(()),
            Ok(None) => return Ok(self.status()),
            Err(error) => Err(error),
        };
        match self.publish_linux_dns_start_failure(generation, stopped) {
            Some(message) => Err(StartError::coded(message, code::SYSTEM_DNS_TAKEOVER_FAILED)),
            None => Ok(self.status()),
        }
    }

    /// Publish only while the failed start still owns the generation. Do not call
    /// set_error here: it takes the same publication lock recursively.
    pub(super) fn publish_linux_dns_start_failure(
        &self,
        generation: u64,
        stopped: Result<(), String>,
    ) -> Option<String> {
        let _publication = self.gate.lock_generation_publication();
        if self.gate.generation() != generation {
            return None;
        }
        let reason = "Linux Helper DNS takeover was not confirmed";
        let (message, retired) = match stopped {
            Ok(()) => (reason.to_string(), true),
            Err(error) => (
                format!("{reason}; startup cleanup unconfirmed: {error}"),
                false,
            ),
        };
        if retired {
            self.revoke_tailnet_context();
            if let Ok(mut route) = self.mesh_route_run.write() {
                *route = None;
            }
        }
        if let Ok(mut status) = self.status.write() {
            if retired {
                *status = ProxyStatus::default();
            }
            // Failed retirement retains PID/ports/custody for an ordinary Stop.
            status.error = Some(message.clone());
            status.error_code = Some(code::SYSTEM_DNS_TAKEOVER_FAILED.into());
        }
        // The controller's receipt/marker/cleanup debt remains authoritative.
        log::error!("{message}");
        if let Some(emitter) = self.error_emitter.get() {
            emitter.emit_proxy_start_failure(&message, code::SYSTEM_DNS_TAKEOVER_FAILED);
        }
        Some(message)
    }

    /// The post-Ready route-failure transaction. Local helper retirement must
    /// remain retryable by ordinary Stop/desktop exit after this path returns.
    pub(super) async fn reject_tun_route_start(
        self: &Arc<Self>,
        my_gen: u64,
        ts_gate: &tokio::sync::MutexGuard<'_, ()>,
        message: String,
    ) -> Result<ProxyStatus, StartError> {
        if self.gate.generation() != my_gen {
            log::info!("TUN 出口 post-flight 期被接管（世代 {my_gen}）→ 让位，不闸");
            return Ok(self.status());
        }
        self.kill_core_and_release_main(ts_gate).await?;
        self.set_error(&message, code::TUN_ROUTE_NOT_CAPTURED);
        Err(StartError::coded(message, code::TUN_ROUTE_NOT_CAPTURED))
    }

    /// **C6-5**：经提权 helper 起 root/SYSTEM 受管核（TUN 路由）。移植自 上游 `startViaHelper`。
    ///
    /// 返回 `Ok(Some(pid))` = 已起（daemon 报告受管核 pid）；`Ok(None)` = 起核前被接管 → 让位；
    /// `Err` = 通信/起核失败。
    /// This is a legacy-only result: helper Started/Already both collapse to a
    /// PID without plan/run identity, so neither is a managed CoreReceipt.
    ///
    /// DESIGN-REVIEW(c6-5-src-tauri-helper-wiring)：(R27.3) 不实现 上游 #159「helper 起核失败→回退
    /// UAC/osascript 直起重试」增强腿——失败直接报错（前端 SettingsHelper 引导先装 helper）。
    /// (R27.2) 孤儿残余微竞态（stop 的 Stop 与本 Start 在 daemon 单 mu 到达序）= 真机门，与 上游 同形。
    ///
    /// **孤儿不变式**：`core_via_helper` 标记先于 IPC 置、pid 于 `start_core` 返回即提交（对齐 上游 在
    /// `startCore` 返回即置 `singboxPid`，:4430）——这样任何随后 bump 世代的 stop 的 [`kill_core`](ProxyRuntime::kill_core) 都能据
    /// 标记走 helper stop（daemon 摘其受管 child，无需 app 传 pid），封死「app 让位但 root 核残留」。
    /// **残余微竞态**（stop 的 Stop 与本 Start 在 daemon 单 mu 上的到达序）= 真机门（与 上游 同形）。
    pub(super) async fn spawn_core_via_helper(
        self: &Arc<Self>,
        _binary: &Path,
        config_path: &Path,
        _user_config: &UserConfig,
        my_gen: u64,
        main_reservation: &mut crate::runtime::tailscale_login_core::MainReservation<'_, '_>,
    ) -> Result<Option<u32>, StartError> {
        polaris_core_supervisor::assert_check_admission().map_err(|error| error.to_string())?;
        // 让位早退（与直起临界区的「持锁判世代」同义；helper 核无本地 child 锁可持，靠世代 + 标记守）。
        if self.gate.generation() != my_gen {
            log::info!("helper 起核前被接管（世代 {my_gen}）→ 让位");
            return Ok(None);
        }
        if matches!(self.helper.platform(), Platform::Mac | Platform::Win) {
            let helper = Arc::clone(&self.helper);
            tokio::task::spawn_blocking(move || helper.require_native_birth_capability())
                .await
                .map_err(|error| format!("helper native birth capability task failed: {error}"))?
                .map_err(|error| {
                    let code = birth_capability_error_code(&error);
                    StartError::coded(error.into_message(), code)
                })?;
            if self.gate.generation() != my_gen {
                return Ok(None);
            }
        }
        // Content is installed only by the administrator transaction. Runtime
        // status must attest the compiled id before any pinned birth request.
        let helper = Arc::clone(&self.helper);
        #[cfg(test)]
        let fixture = self
            .selected_core_ready_fixture
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        #[cfg(not(test))]
        let fixture: Option<Result<(), String>> = None;
        let selected_ready = match fixture {
            Some(result) => result,
            None => tokio::task::spawn_blocking(move || helper.require_selected_core())
                .await
                .map_err(|error| error.to_string())?,
        };
        if let Err(why) = selected_ready {
            // Prefixes are emitted by our selected-id status adapter, never by
            // parsing a core's version output or arbitrary native diagnostics.
            let error_code = match why.split_once(':').map(|(prefix, _)| prefix) {
                Some("HELPER_CORE_ABSENT") => code::HELPER_CORE_ABSENT,
                Some("HELPER_CORE_INVALID") => code::HELPER_CORE_INVALID,
                Some("CORE_BUNDLE_MISMATCH") => code::CORE_BUNDLE_MISMATCH,
                _ => helper_core_admission_code(&why).unwrap_or(code::HELPER_CORE_MISMATCH),
            };
            let message = if error_code == code::HELPER_CORE_MISMATCH {
                helper_core_mismatch_message(&why)
            } else {
                why
            };
            return Err(StartError::coded(message, error_code));
        }
        // The lease can reject before any helper operation is queued.
        let helper_call_lease = self.lease_legacy_start().map_err(|error| error.message)?;
        // Like a direct birth, a helper birth registers even without Tailscale
        // endpoints so a connected apply can reserve nodes under it.
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let helper_main_token = Some(main_reservation.claim_main_birth()?);
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let helper_main_token = main_reservation.claim_token();
        // Fence and helper flag publish under the same Child mutex.
        let attempt = {
            let closing = self
                .desktop_shutdown
                .lock()
                .map_err(|_| "proxy shutdown admission poisoned".to_owned())?;
            if *closing || self.gate.generation() != my_gen {
                return Err("proxy is shutting down or helper Start was superseded"
                    .to_owned()
                    .into());
            }
            polaris_core_supervisor::with_check_admission(|| {
                let attempt =
                    self.register_helper_start_backend_in_generation(helper_main_token, my_gen)?;
                main_reservation.arm_external_start();
                Ok::<_, String>(attempt)
            })
            .map_err(|error| error.to_string())??
        };
        let log_path = self.config.join(SINGBOX_STARTUP_LOG);
        // Legacy wire field: LAN proxy listening never owns host router state.
        let fwd = false;
        // 父死看护：把 app pid 交 helper，app 崩溃时 helper 收割受管核（防孤儿）。
        let ppid = Some(std::process::id());
        let helper = Arc::clone(&self.helper);
        let config_path = config_path.to_path_buf();
        let completion = HelperStartCompletion {
            child: Arc::clone(&self.child),
            pid: Arc::clone(&self.pid),
            token: attempt.clone(),
            published: false,
        };
        // spawn_blocking continues after its async caller is cancelled. Give
        // the blocking IPC its own lease so opt-in cannot publish a marker
        // while an abandoned helper call is still able to start the old core.
        // HelperClient::send 是同步阻塞 IPC → 挪出 async worker 线程。
        // **不传 bin**：helper 单方面决定跑哪个二进制（见 `HelperRuntime::start_core` 文档），
        // 传了也只会被丢掉——正是本缺陷的成因。
        let start_worker = tokio::task::spawn_blocking(move || {
            let _helper_call_lease = helper_call_lease;
            let mut completion = completion;
            let result = helper.start_core(&config_path, &log_path, fwd, ppid);
            completion.publish(&result)?;
            result
        });
        // Retain observation of this original task even when its async waiter is
        // cancelled. Merely publishing a PID is not proof that its producer returned.
        if !self
            .child
            .lock()
            .map_err(|_| "child lock poisoned".to_owned())?
            .bind_helper_start_worker(&attempt, start_worker.abort_handle())
        {
            return Err("helper Start worker binding changed; custody retained"
                .to_owned()
                .into());
        }
        let started = start_worker
            .await
            .map_err(|e| format!("helper 起核任务 join 失败：{e}"))?;
        let target = match started {
            Ok(HelperStartResult::Started(pid)) => HelperStopTarget::Legacy(pid),
            Ok(HelperStartResult::BirthStarted(target, _)) => HelperStopTarget::Birth(target),
            Ok(HelperStartResult::BirthRejected(target)) => {
                let (diagnostic, _) = self
                    .reject_helper_start_with_result(
                        Arc::clone(&self.helper) as Arc<dyn HelperStopOps>,
                        &attempt,
                        HelperStopTarget::Birth(target),
                        Some(main_reservation),
                    )
                    .await;
                return Err(StartError::coded(
                    format!("helper content identity mismatch; {diagnostic}"),
                    code::HELPER_CORE_MISMATCH,
                ));
            }
            Ok(HelperStartResult::BirthAlready(target)) => {
                return Err(StartError::coded(
                    format!(
                        "existing helper birth {target:?}; this configuration was not admitted"
                    ),
                    code::HELPER_CORE_OCCUPIED,
                ));
            }
            Ok(HelperStartResult::NotAdmitted(blocker)) => {
                return Err(StartError::coded(
                    format!("helper custody still retained: {blocker:?}"),
                    code::HELPER_CORE_OCCUPIED,
                ));
            }
            Ok(HelperStartResult::BirthNotAdmitted { target, pending }) => {
                return Err(StartError::coded(
                    format!("helper custody still retained: {target:?}, pending={pending}"),
                    code::HELPER_CORE_OCCUPIED,
                ));
            }
            Err(error) if error.starts_with("HELPER_CORE_OCCUPIED:") => {
                return Err(StartError::coded(error, code::HELPER_CORE_OCCUPIED));
            }
            Err(error) => {
                return Err(match helper_core_admission_code(&error) {
                    Some(code) => StartError::coded(error, code),
                    None => error.into(),
                });
            }
        };
        let pid = target.pid();
        // The blocking worker already published pid under Child→pid, even if
        // this async waiter was cancelled before observing its response.
        // 上游：helper 报告已启动但进程不存在 → 判失败。
        let pid_probe_started = std::time::Instant::now();
        let alive = pid_alive(pid);
        let pid_probe_us = pid_probe_started.elapsed().as_micros();
        log::info!("起核耗时：helper回包后存活探测={pid_probe_us}us");
        if !alive {
            let (message, confirmed_stopped) = self
                .reject_helper_start_with_result(
                    Arc::clone(&self.helper) as Arc<dyn HelperStopOps>,
                    &attempt,
                    target,
                    Some(main_reservation),
                )
                .await;
            // Native exit and reservation compare-remove committed together.
            // No platform NoOwner was proved.
            let _ = confirmed_stopped;
            return Err(message.into());
        }
        log::info!("helper 已起 sing-box：pid={pid}（TUN 提权路径）");
        Ok(Some(pid))
    }

    /// **规则资源缺失** → 用户可见信号（`RULE_RESOURCES_MISSING`）。
    ///
    /// 入参是剪枝点交回的悬空 tag 清单（[`polaris_config_engine::builder::route::RouteConfigOutcome`]）——
    /// **不是**猜出来的：资源齐全时它恒空，故「只在真的发生剪枝时发」由数据本身保证，无需另加门控。
    ///
    /// 非终态（核确在跑，只是分流退化）→ `set_nonfatal_error`，保留 `running/pid/端口`。
    ///
    /// **文案里的「到「规则资源」页下载」对内置 tag 也成立**，靠的是 `builder/route.rs` 内置注入腿在
    /// `<userData>/rules/` 缺失时回落 `<userData>/rule-resource/`（catalog id 与 builtin tag 同形）。
    /// 那条回落腿若被删，本文案对 `geosite-cn`/`geoip-cn` 就重新变成死路——两者必须一起改。
    pub(super) fn warn_pruned_rule_resources(&self, pruned: &[String]) {
        if pruned.is_empty() {
            return;
        }
        self.set_nonfatal_error(
            &format!(
                "规则资源 {} 缺少本地副本，引用它们的分流规则本次已被跳过（分流将不完整）。请到「规则资源」页下载后重连恢复。",
                pruned.join("、")
            ),
            code::RULE_RESOURCES_MISSING,
        );
    }

    /// **网络场景规则告知** → 用户可见非致命信号（`NETWORK_PROFILE_RULES_PRUNED`）。
    ///
    /// 按 `GenerateOutcome::pruned_env_rules` 汇总本次剔除原因，Core 继续运行。
    /// 报告为空时只清除这条告警，保留其他运行状态。
    pub(super) fn warn_network_profile_rules(&self, report: &[PrunedEnvRule]) {
        if report.is_empty() {
            self.clear_nonfatal_error_if(code::NETWORK_PROFILE_RULES_PRUNED);
            return;
        }
        let mut reasons: Vec<&str> = report.iter().map(|r| r.reason).collect();
        reasons.sort_unstable();
        reasons.dedup();
        self.set_nonfatal_error(
            &format!(
                "网络场景：{} 条规则本次未生成（原因：{}）。请到「规则」页检查网络场景。",
                report.len(),
                reasons.join("、")
            ),
            code::NETWORK_PROFILE_RULES_PRUNED,
        );
    }

    /// **R4 兜底判定**：本腿核 FATAL 真因是 `missing monitor for auto DHCP`（非 TUN 且 network monitor
    /// 建不出来时，dhcp transport 在 Start 阶段整核 FATAL，`check` 拦不住）且本次起核还没剔除过 ⇒
    /// 置会话态「剔除 dhcp transport」并返回 `true`，调用方据此重生成配置再起一次。
    ///
    /// **只重试一次**：剔除后配置里不再有 dhcp transport，同一真因不可能再出现；万一再出现也不再
    /// 进本分支（标志已置），落回常规失败路径。被剔除的规则进生成报告，由
    /// [`Self::warn_network_profile_rules`] 以 `NETWORK_PROFILE_DHCP_MONITOR_MISSING` 告知用户。
    pub(super) fn suppress_netenv_after_fatal(&self, fatal: Option<CoreFatalKind>) -> bool {
        if fatal != Some(CoreFatalKind::DhcpMonitorMissing)
            || self.netenv_dhcp_suppressed.swap(true, Ordering::SeqCst)
        {
            return false;
        }
        log::warn!(
            "sing-box 起核报 missing monitor for auto DHCP → 剔除网络场景 dhcp 探测源（dns-netenv）后重试一次"
        );
        true
    }

    /// **出口自证**：核就绪后校验「实际生效出口 == 用户选中节点」，不一致即经同一 error/warn 通道告警。
    ///
    /// 判据与「为什么不用探针 / 不查 selector」见 [`attest_effective_exit`] 上方的模块级说明。
    ///
    /// **不增启动延迟**：本方法是纯函数 + 一次 `ConfigManager::current()`（命中内存缓存的 RwLock 读，
    /// 不碰磁盘、不碰网络、不 spawn、不 await），耗时微秒量级 → 直接内联在就绪后调用即可，既无需
    /// 放后台也无需超时兜底。这是选静态对账而非探针的**直接收益**：探针要一整个网络 RTT，本检查不要。
    ///
    /// **绝不静默**：`Match` 以外的每个变体都落 `set_nonfatal_error`（非终态——核确在跑），从而
    /// 同时落 `status.error/errorCode` 与广播 `event:proxyError`。
    pub(super) fn attest_selected_exit(
        &self,
        user_config: &UserConfig,
        singbox_config: &SingBoxConfig,
        recovery_source: Option<&Value>,
    ) {
        let saved = recovery_source
            .is_none()
            .then(|| self.config.current().ok())
            .flatten();
        let expected = recovery_source
            .or(saved.as_ref())
            .and_then(|config| config.get("selectedServerId"))
            .and_then(Value::as_str);
        match attest_effective_exit(user_config, singbox_config, expected) {
            ExitAttestation::Match => {
                log::info!("出口自证通过：实际生效出口 == 选中节点");
            }
            other => self.set_nonfatal_error(&other.user_message(), code::EXIT_MISMATCH),
        }
    }

    /// 就绪门接线：把真实 I/O（TCP 探测 / 子进程存活 / sleep / 世代比对）注入 core-supervisor 的
    /// [`wait_for_core_ready`]。**轮询/判定顺序/boundary check 全在 crate 内，本处不重写**。
    ///
    /// `timeout_ms` 由调用方按本次下发配置的规模算（[`main_core_ready_timeout_ms`]），**不在本函数里
    /// 取常量**：本函数拿不到那份 config，就地取一个固定值就等于把「按规模算」这件事悄悄绕过去。
    ///
    /// **诊断慢起轴喂数点**（维度7 #11）：本次 start 的就绪重试经 `on_retry` 逐次
    /// [`StartAttempt::record_retry`](polaris_stats_engine::StartAttempt)，成功（`Ready`）后
    /// [`finish_start`](polaris_stats_engine::diagnostic::DiagnosticCounters::finish_start) 落库到 `last_start_ready_retries`
    /// （上游 :906/:1012）。失败/让位腿不落库 → 保留上次成功值（该字段义为「最近一次成功起核的就绪重试数」）。
    pub(super) async fn wait_ready(
        &self,
        api_port: u16,
        my_gen: u64,
        timeout_ms: u64,
    ) -> CoreReadyOutcome {
        // 分段耗时测量：本函数总耗时 + TCP 探测轮询轮数（`is_ready` 每被调一次计一轮）。
        // 纯观测计数器，不改判定/不改返回值——与下方既有 `on_retry` 诊断喂数点同一手法。
        let t_wait_ready = std::time::Instant::now();
        let ready_poll_count = Arc::new(AtomicU32::new(0));
        let alive_probe_count = Arc::new(AtomicU32::new(0));
        let alive_probe_elapsed_us = Arc::new(AtomicU64::new(0));
        let child = self.child.clone();
        let gate = self.gate.clone();
        // 轮询 sleep 的取消腿：与 `is_superseded` 同一个 gate（同一真值），外加唤醒边沿。
        let gate_for_sleep = self.gate.clone();
        let signal_for_sleep = self.gen_changed.clone();
        // C6-5：helper 起核无本地 child 句柄 → 就绪门探活改用 pid（对齐 上游 `isAlive:()=>isProcessAlive(pid)`）。
        // 直起路径 child.try_wait 不变。pid 已在 spawn（两路径）提交 → 此处读定值。
        let via_helper = self.core_via_helper.load(Ordering::SeqCst);
        let helper_pid = if via_helper {
            self.pid.lock().ok().and_then(|g| *g)
        } else {
            None
        };
        // 慢起轴：本次 start 的就绪重试累计句柄（begin_start → on_retry 累计 → 成功 finish_start 落库）。
        let attempt = Arc::new(Mutex::new(self.diag_lock().begin_start()));
        let attempt_cb = Arc::clone(&attempt);
        #[cfg(test)]
        let ready_retry_count = Arc::clone(&self.ready_retry_count);
        let deps = CoreReadyDeps {
            // 直起保留 try_wait 三态；Stop 已取走 custody 时让位，不折成进程死亡。
            // helper 核走 pid 探活（kill(pid,0)，root 核跨用户 EPERM 亦判活）。
            observe_process: Box::new({
                let alive_probe_count = Arc::clone(&alive_probe_count);
                let alive_probe_elapsed_us = Arc::clone(&alive_probe_elapsed_us);
                move || {
                    let started = std::time::Instant::now();
                    // Android：核在**本进程内**，既无 child 可 `try_wait` 也无 pid 可 `kill(0)`。
                    // 桥的起核回执就是这条腿的真值（语义与射程见 `android_bridge::core_started`）。
                    // 不能问桥要 `BoxService.state`：本闭包是**同步**的（`Fn()->bool`），跨桥往返是
                    // 异步的，塞进来只能 `block_on`，而它本就跑在 async 上下文里 ⇒ 必 panic。
                    use polaris_core_supervisor::ChildObservation;
                    let observed = if cfg!(target_os = "android") {
                        if super::android_bridge::core_started() {
                            ChildObservation::Alive
                        } else {
                            ChildObservation::Exited
                        }
                    } else if cfg!(target_os = "ios") {
                        #[cfg(target_os = "ios")]
                        {
                            if tauri_plugin_polaris_ios::started() {
                                ChildObservation::Alive
                            } else {
                                ChildObservation::Exited
                            }
                        }
                        #[cfg(not(target_os = "ios"))]
                        {
                            ChildObservation::Absent
                        }
                    } else if via_helper {
                        if helper_pid.is_some_and(pid_alive) {
                            ChildObservation::Alive
                        } else {
                            ChildObservation::Exited
                        }
                    } else if let Ok(mut g) = child.lock() {
                        g.startup_observation()
                    } else {
                        ChildObservation::Unknown
                    };
                    alive_probe_count.fetch_add(1, Ordering::Relaxed);
                    alive_probe_elapsed_us.fetch_add(
                        started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64,
                        Ordering::Relaxed,
                    );
                    observed
                }
            }),
            // 就绪信号：管理 API 端口 TCP 可连（core-readiness.ts 原义；该口是 h2c gRPC，无 REST 可判）。
            is_ready: Box::new({
                let ready_poll_count = Arc::clone(&ready_poll_count);
                move || {
                    ready_poll_count.fetch_add(1, Ordering::Relaxed);
                    Box::pin(async move {
                        matches!(
                            tokio::time::timeout(
                                READY_PROBE_TIMEOUT,
                                tokio::net::TcpStream::connect(("127.0.0.1", api_port)),
                            )
                            .await,
                            Ok(Ok(_))
                        )
                    })
                }
            }),
            // 轮询间隔 sleep **可被取消中断**：睡到一半世代变了就立刻醒，下一轮轮首的 `is_superseded`
            // 当场判 Superseded。「等待本身可中断」这条不变式在此处也要成立，不能只守退避那一处。
            //
            // **诚实标注射程**：`CORE_READY_POLL_MS` 现为 50ms，所以这一处今天只省下 ≤50ms —— 变异实测
            // （换回裸 `tokio::time::sleep`）**杀不动任何测试**，本改动是不变式对齐 + 防将来把 poll 调大，
            // 不是当前那 35s 的成因。真正的成因是退避那一处（2s/4s，有测锁死）。
            sleep: Box::new(move |d| {
                let gate = Arc::clone(&gate_for_sleep);
                let signal = Arc::clone(&signal_for_sleep);
                Box::pin(async move {
                    sleep_unless_superseded_on(&gate, &signal, my_gen, d).await;
                })
            }),
            // #176 让位判据：世代变了即被更新的 start/stop 接管。
            is_superseded: Some(Box::new(move || gate.generation() != my_gen)),
            // 慢起轴喂数：每次就绪重试累计一次（上游 onRetry，:906）。纯观测，不改就绪判定。
            on_retry: Some(Box::new(move || {
                if let Ok(mut a) = attempt_cb.lock() {
                    a.record_retry();
                }
                #[cfg(test)]
                ready_retry_count.fetch_add(1, Ordering::SeqCst);
            })),
        };
        let outcome = wait_for_core_ready(
            WaitForCoreReadyOptions {
                timeout_ms,
                poll_ms: CORE_READY_POLL_MS,
            },
            &deps,
        )
        .await;
        // 轮询类段：只记总等待时长 + 轮询轮数，不逐轮打点刷屏。
        log::info!(
            "起核耗时：就绪等待={}ms TCP轮询轮数={} 存活探测次数={} 存活探测累计={}us 结果={outcome:?}",
            t_wait_ready.elapsed().as_millis(),
            ready_poll_count.load(Ordering::Relaxed),
            alive_probe_count.load(Ordering::Relaxed),
            alive_probe_elapsed_us.load(Ordering::Relaxed)
        );
        // 成功起核 → 把本次累计的就绪重试落库（上游 :1012）。失败/让位不落库（保留上次成功值）。
        if outcome == CoreReadyOutcome::Ready {
            if let Ok(a) = attempt.lock() {
                self.diag_lock().finish_start(&a);
            }
        }
        outcome
    }

    /// **起核收口腿**：helper 报了 pid 但本侧探活判死 → **先请 daemon 停掉它自己的受管 child**，
    /// 再返回失败消息。
    ///
    /// **为什么必须 stop（结构保证，不是修当前 bug）**：原实现在此只清 `core_via_helper` 标记和
    /// `pid` 就返回，理由是「进程已死，无需再 stop」——而那个前提**正是被 EPERM 误判打破的那条**。
    /// 一旦探活判错，daemon 手里那个活着的 root 核就此失联：标记已清 ⇒ 之后 `kill_core` 不走 helper 腿，
    /// child 又恒 `None` ⇒ 停核彻底变 no-op，孤儿就此诞生（本次真机事故的成因）。
    ///
    /// 让 daemon 收口它自己的 child，把「不会漏下孤儿」从**对探活正确性的推理**降格成**结构保证**：
    /// 探活对不对，这条腿都不留残留。与 T1 的探活修复是两道独立防线，将来任何探活缺陷都不会
    /// 再复制这次事故。stop 失败不改判（核确实可能真死了）——照实记日志，错误消息原样返回。
    #[cfg(test)]
    pub(super) async fn reject_helper_start(
        &self,
        ops: Arc<dyn HelperStopOps>,
        attempt: &HelperStartToken,
        pid: u32,
    ) -> String {
        self.reject_helper_start_with_result(ops, attempt, HelperStopTarget::Legacy(pid), None)
            .await
            .0
    }

    pub(super) async fn reject_helper_start_with_result(
        &self,
        ops: Arc<dyn HelperStopOps>,
        attempt: &HelperStartToken,
        target: HelperStopTarget,
        mut main_reservation: Option<
            &mut crate::runtime::tailscale_login_core::MainReservation<'_, '_>,
        >,
    ) -> (String, bool) {
        let pid = target.pid();
        if let Err(error) = self.register_helper_backend() {
            return (
                format!(
                    "helper 报告已启动但进程不存在（pid={pid}）；cleanup-unconfirmed: Child custody blocked Stop（{error}）"
                ),
                false,
            );
        }
        let reservation = self
            .child
            .lock()
            .ok()
            .and_then(|mut child| child.begin_exact_helper_stop(attempt, target));
        let Some(nonce) = reservation else {
            return (
                format!(
                    "helper 报告已启动但进程不存在（pid={pid}）；cleanup-unconfirmed: attempt changed or Stop in flight"
                ),
                false,
            );
        };
        let permit = HelperStopPermit::new(Arc::clone(&self.child), attempt.clone(), target, nonce);
        // stop 是同步阻塞 IPC → 挪出 async worker 线程（同 start_core/stop_core/cleanup_cores）。
        // **带上 pid**：本腿要收口的是 daemon 刚报给我们的这一个（helper 报活但探活判死的那个），
        // 不是「daemon 此刻手里的随便哪个」——本方法整段可能与新会话并发。
        let (cleanup, confirmed_stopped) = match tokio::task::spawn_blocking(move || {
            (ops.stop_managed_core(target), permit)
        })
        .await
        {
            Ok((Ok(()), permit)) => {
                match self.clear_helper_core_bookkeeping_with_main(&permit, |token| {
                    main_reservation
                        .as_mut()
                        .ok_or_else(|| "helper startup Stop lacks its main reservation".to_owned())?
                        .release_confirmed_stop_claim(token)
                }) {
                    Ok(true) => {
                        log::info!("起核收口：已请 daemon 停掉其受管 child（pid={pid}）");
                        (String::new(), true)
                    }
                    Ok(false) => (
                        "；cleanup-unconfirmed: Stop 已确认，但 attempt 已改变".to_owned(),
                        false,
                    ),
                    Err(error) => (format!("；{error}"), false),
                }
            }
            Ok((Err(e), _permit)) => {
                log::warn!("起核收口：请 daemon 停核失败（pid={pid}）：{e}");
                (
                    format!("；cleanup-unconfirmed: helper Stop 未确认（{e}）"),
                    false,
                )
            }
            Err(e) => {
                log::error!("起核收口：停核任务 join 失败（pid={pid}）：{e}");
                (
                    format!("；cleanup-unconfirmed: helper Stop join 失败（{e}）"),
                    false,
                )
            }
        };
        (
            format!("helper 报告已启动但进程不存在（pid={pid}）{cleanup}"),
            confirmed_stopped,
        )
    }

    /// sing-box 临时配置文件路径（写 generate_sing_box_config 输出，供 spawner 读）。
    #[must_use]
    #[cfg(target_os = "android")]
    fn stage_android_rule_assets(
        &self,
        user_config: &UserConfig,
        raw: &Value,
        generation: u64,
        config_path: &Path,
        reservation: &super::android_bridge::AndroidMainPreparation,
    ) -> Result<super::android_rule_assets::AndroidRuleAssets, StartError> {
        let assets = super::android_rule_assets::AndroidRuleAssets::new(
            self.config.dir(),
            config_path,
            reservation.run_id(),
        )
        .map_err(|error| StartError::from(error.to_string()))?;
        self.custom_rule_files_degraded
            .store(false, Ordering::SeqCst);
        for (name, content) in build_custom_rule_files(user_config) {
            write_private_runtime_config(&assets.custom.join(name), &content)?;
        }
        self.prepare_tailnet_rule_files(
            user_config,
            raw,
            generation,
            &assets.tailnet,
            |name| assets.tailnet_history_file(name),
            true,
        )?;
        assets
            .sync_directories()
            .map_err(|error| StartError::from(error.to_string()))?;
        Ok(assets)
    }

    pub fn runtime_config_path(&self) -> PathBuf {
        self.config.join("singbox-runtime.json")
    }

    /// 外化规则目录（`<configDir>/custom-rules`）——与 `generate_deps` 的 `custom_rules_dir` 及
    /// config-engine route/DNS ext 分支 `ext_rule_file_exists` 探测路径同源（单一真值）。
    #[cfg(any(not(target_os = "android"), test))]
    pub(super) fn custom_rules_dir(&self) -> PathBuf {
        self.config.dir().join("custom-rules")
    }

    /// 外化自定义规则落盘是否处于降级态（`customRuleFilesDegraded`）。
    pub(super) fn custom_rule_files_degraded(&self) -> bool {
        self.custom_rule_files_degraded.load(Ordering::SeqCst)
    }

    /// 起核期两轴动态空闲端口解析（管理 API + update-in），**每次起核尝试重解析**（端口重分配自愈）。
    ///
    /// 抽出以便 retry 每次拿新口：osascript 授权窗口 / 竞态被抢占 → 换口重生成，对齐 上游 onRetry
    /// `allocateProbePorts`（:913）。`control_port` / `mixed_port` 由 config 决定、跨重试不变，故不在此解析。
    ///
    /// **§15**：额外分配 K 个测速探测池端口（`probe-in-k`）——排除 api/update-in/control/http/mixed 及池内互异；
    /// 专用代理出口探针与 K 个测速槽一次性分配，确保彼此不撞；整批原子失败则两项能力都不注入，
    /// 但不阻断代理本身启动。返回命名的 [`StartPorts`]，防止五个位置相近的端口被调换。
    pub(super) fn resolve_start_ports(
        &self,
        user_config: &UserConfig,
        control_port: u16,
    ) -> Result<StartPorts, String> {
        // 管理 API 端口（上游 resolveTailscaleApiPort，:3006）。
        let exclusions = PortExclusions::for_primary_api(
            Some(control_port),
            user_config.http_port,
            None, // UserConfig 增量子集无 socksPort 字段 → 不排除（与 config-engine 现状一致）
            user_config.mixed_port,
        );
        let allocator = PortAllocator::new(TokioPortProvider);
        // h2c channels dial lazily and may reconnect. Every platform must retire a
        // proposed primary endpoint, including cancelled/failed starts, so a ticket's
        // port and saved secret cannot address a later main in this process.
        static USED_PRIMARY_API_PORTS: OnceLock<PrimaryApiPortLedger> = OnceLock::new();
        let resolved = allocate_primary_api_port(
            USED_PRIMARY_API_PORTS.get_or_init(PrimaryApiPortLedger::default),
            &allocator,
            &exclusions,
        )?;
        let api_port = resolved.port;
        if resolved.used_fallback {
            log::warn!("管理 API 端口 5 次解析无可用新端口 → 回落 {api_port}");
        }
        // C19 update-in 端口：额外排除已占的 api_port，fallback = control_api+3（避与 api/login 的 +1/+2 撞）。
        let update_in_excl = PortExclusions::for_login_api(
            api_port,
            Some(control_port),
            user_config.http_port,
            None,
            user_config.mixed_port,
        );
        let update_in_resolved = PortAllocator::new(TokioPortProvider)
            .resolve_free_local_port(&update_in_excl, control_port.wrapping_add(3));
        let update_in_port = update_in_resolved.port;
        if update_in_resolved.used_fallback {
            log::warn!("update-in 端口 5 次解析均撞排除集 → 回落 {update_in_port}");
        }
        // 独立分配订阅专用入口。它是安全边界，不得与可选测速池共用「整批失败」命运。
        let subscription_excl = PortExclusions::for_login_api(
            api_port,
            Some(control_port),
            user_config.http_port,
            None,
            user_config.mixed_port,
        );
        let subscription_excl = PortExclusions {
            socks: update_in_port,
            ..subscription_excl
        };
        let subscription_resolved = PortAllocator::new(TokioPortProvider)
            .resolve_free_local_port(&subscription_excl, control_port.wrapping_add(4));
        let subscription_update_in_port = subscription_resolved.port;
        if subscription_resolved.used_fallback {
            log::warn!(
                "subscription-update-in 端口 5 次解析均撞排除集 → 回落 {subscription_update_in_port}"
            );
        }

        // §15 可选测速池：固定排除集中用 socks 槽放 subscription 口；额外 provider
        // 再剔除共享 update-in，故 api/update/subscription/control/http/mixed 与池内均互异。
        let pool_excl = PortExclusions {
            socks: subscription_update_in_port,
            ..subscription_excl
        };
        let mut probe_ports = allocate_probe_ports(
            &PortAllocator::new(PortProviderExcluding {
                excluded: update_in_port,
            }),
            &pool_excl,
            probe_pool_size(),
        );
        let probe_proxy_port = (!probe_ports.is_empty()).then(|| probe_ports.remove(0));
        let pool_ports = probe_ports;
        if probe_proxy_port.is_none() {
            log::warn!(
                "代理出口探针 + 测速池共 {} 个端口分配失败 → 自动故障探测停用、测速回退活跃出口",
                PROBE_POOL_FALLBACK_SIZE + 1
            );
        }
        Ok(StartPorts {
            api: api_port,
            update_in: update_in_port,
            subscription_update_in: subscription_update_in_port,
            probe_proxy: probe_proxy_port,
            probe_pool: pool_ports,
        })
    }

    /// 网络场景 canary 探针的回环 UDP 口（spec §6.3 方案 2）。沿用 update-in 的分配路径
    /// （`PortAllocator` + 同一排除集：管理 API / control / http / mixed / 订阅入口，外加 update-in），
    /// provider 换成按 UDP 探测。
    ///
    /// 没有网络场景 ⇒ `None`（不分配）；5 次都撞排除集 ⇒ `None`（不回落固定口：撞口会让整核起不来，
    /// 而少一个命中态只是 UI 显示「未知」）。
    pub(super) fn resolve_network_canary_port(
        &self,
        user_config: &UserConfig,
        control_port: u16,
        api_port: u16,
        update_in_port: u16,
        subscription_update_in_port: u16,
    ) -> Option<u16> {
        if !user_config.network_profiles.iter().any(has_effective_ssids) {
            return None;
        }
        let excl = PortExclusions {
            socks: subscription_update_in_port,
            ..PortExclusions::for_login_api(
                api_port,
                Some(control_port),
                user_config.http_port,
                None,
                user_config.mixed_port,
            )
        };
        let resolved = PortAllocator::new(UdpPortProviderExcluding {
            excluded: update_in_port,
        })
        .resolve_free_local_port(&excl, 0);
        if resolved.used_fallback {
            log::warn!("网络场景 canary 端口 5 次解析均撞排除集 → 本次不生成命中态探针");
            return None;
        }
        Some(resolved.port)
    }

    /// 起核重试退避 sleep（第 `attempt` 次失败后、下一次尝试前）。**可被取消中断**。
    /// 指数：`delay * 2^(attempt-1)`；恒定：`delay`（对齐 上游 retry util `delay * 2^attempt`，其 attempt 0-based）。
    ///
    /// 返回 `true` = 退避期内被接管（用户点停止 / 更新的 start），调用方**必须立即走让位腿、不得
    /// `continue`**：再起一次核就是在接管方的核之上叠第二个进程。返回 `false` = 睡满，照常重试。
    ///
    /// 走 [`sleep_unless_superseded`](Self::sleep_unless_superseded) 而非裸 `tokio::time::sleep`：
    /// 退避是这条腿上**最长的单次阻塞**（TUN 预算下 2s→4s），裸 sleep 会把取消延迟抬到一个退避周期。
    async fn sleep_start_backoff(
        &self,
        budget: &StartRetryBudget,
        attempt: u32,
        my_gen: u64,
    ) -> bool {
        let delay = if budget.exponential_backoff {
            // attempt 1-based → 移位 attempt-1（clamp 上限防溢出，实际预算远不达）。
            budget
                .delay_ms
                .saturating_mul(1u64 << (attempt.saturating_sub(1)).min(16))
        } else {
            budget.delay_ms
        };
        log::info!("起核失败，将在 {delay}ms 后进行第 {} 次尝试", attempt + 1);
        if self
            .sleep_unless_superseded(my_gen, Duration::from_millis(delay))
            .await
        {
            log::info!(
                "起核退避期被接管（世代 {my_gen} → {}）→ 就地中断退避、让位，不等睡满 {delay}ms",
                self.gate.generation()
            );
            return true;
        }
        false
    }

    /// 起核前落盘外化自定义规则文件 + 孤儿对账清扫（`start_inner` 在 generate 前调用）。移植 上游
    /// `writeCustomRuleFiles`（:1636）：① 清降级标记；② mkdir；③ 删孤儿（`is_custom_rule_orphan_file` 命中
    /// 且不在期望集——删规则/禁用/转 inline/改 id/direct 切换的遗留 + 原子写残留 `.tmp`）；④ 期望集内容变才
    /// 原子写。逐文件写失败 → 删旧副本回退 inline + 置降级标记（缺文件触发 route/DNS ext 分支 `existsSync`
    /// 降级走 inline，用内存态值，功能不损），仅 warn 不抛。
    ///
    /// **必须在 generate 前**：generate 的 route/DNS ext 分支按文件真存在性（`ext_rule_file_exists`）决定走
    /// ext 引用还是 inline 降级；文件不在则 ext 分支 100% 不可达。非 smart 模式 `build_custom_rule_files` 返
    /// 空集 → 已存在的外化文件被当孤儿全清（route 侧无消费者）。
    #[cfg(any(not(target_os = "android"), test))]
    pub(super) async fn write_custom_rule_files(&self, config: &UserConfig) {
        let dir = self.custom_rules_dir();
        let expected = build_custom_rule_files(config); // fileName → JSON
        self.custom_rule_files_degraded
            .store(false, Ordering::SeqCst);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.custom_rule_files_degraded
                .store(true, Ordering::SeqCst);
            log::warn!(
                "落盘外化规则文件失败（回退 inline）：创建目录 {} 失败：{e}",
                dir.display()
            );
            return;
        }
        // 孤儿清扫：is_custom_rule_orphan_file 命中且不在期望集 → unlink（含裸 .json + .tmp 变体）。
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if is_custom_rule_orphan_file(&name) && !expected.contains_key(&name) {
                    let _ = std::fs::remove_file(dir.join(&name));
                }
            }
        }
        // 期望集落盘（内容未变跳过）。写失败 → 删旧副本回退 inline + 置降级标记。
        for (name, content) in &expected {
            let file_path = dir.join(name);
            let cur = std::fs::read_to_string(&file_path).ok();
            if cur.as_deref() == Some(content.as_str()) {
                continue;
            }
            if let Err(e) = atomic_write_custom_rule(&file_path, content) {
                let _ = std::fs::remove_file(&file_path);
                self.custom_rule_files_degraded
                    .store(true, Ordering::SeqCst);
                log::warn!("外化规则文件写失败，已删旧副本回退 inline：{name}（{e}）");
            }
        }
    }

    /// 运行中外化规则「值」热更：仅原子替换内容变化的文件（rename-over 触发 sing-box fswatch 热重载），
    /// **绝不删文件**（运行中删被挂载文件会致 sing-box reload 报错；删除只在起核 `write_custom_rule_files`
    /// 清扫）。移植 上游 `syncCustomRuleFiles`（:1688）。返回是否全部成功，由调用方按
    /// Full/SelectedOnly 范围选择重启配置；此处不能自行从磁盘 D 排程。
    pub(super) async fn sync_custom_rule_files(
        self: &Arc<Self>,
        config: &UserConfig,
        generation: u64,
        intent: u64,
    ) -> bool {
        if !self.selector_operation_is_current(generation, intent) {
            return false;
        }
        let update = match self.rule_content_sync_target(config, generation) {
            Ok(Some(update)) => update,
            Ok(None) => return true,
            Err(()) => return false,
        };
        #[cfg(test)]
        {
            let stub = self.rule_content_api_stub.lock().unwrap().clone();
            if let Some(api) = stub {
                return self
                    .publish_rule_content(update, generation, intent, api.as_ref())
                    .await;
            }
        }
        if self.management_endpoint().is_none() {
            return false;
        }
        let api = self.management_api().await;
        self.publish_rule_content(update, generation, intent, &api)
            .await
    }

    // R is the committed projection. Overlay the outstanding side effect rather
    // than assuming equality to R means equality to the running core.
    fn rule_content_sync_target(
        &self,
        config: &UserConfig,
        generation: u64,
    ) -> Result<Option<(String, String)>, ()> {
        let expected = build_custom_rule_files(config);
        let mut actual = self
            .current_config
            .read()
            .map_err(|_| ())?
            .clone()
            .and_then(|v| serde_json::from_value::<UserConfig>(v).ok())
            .map(|v| build_custom_rule_files(&v))
            .ok_or(())?;
        let publication = self
            .rule_content_publication
            .lock()
            .map_err(|_| ())?
            .clone()
            .filter(|p| p.generation == generation);
        if let Some(p) = &publication {
            if !actual.contains_key(&p.name) || !expected.contains_key(&p.name) {
                return Err(());
            }
            actual.insert(p.name.clone(), p.content.clone());
        }
        if actual == expected {
            return Ok(publication.map(|p| (p.name.clone(), expected[&p.name].clone())));
        }
        single_rule_content_update(&actual, &expected)
            .map(|(name, content)| Some((name.to_owned(), content.to_owned())))
            .ok_or(())
    }

    pub(super) fn has_uncommitted_rule_content(&self) -> bool {
        let generation = self.gate.generation();
        let publication = match self.rule_content_publication.lock() {
            Ok(state) => state.clone().filter(|p| p.generation == generation),
            Err(_) => return true,
        };
        let Some(p) = publication else {
            return false;
        };
        if p.acknowledged_instance.is_none() {
            return true;
        }
        let applied = self
            .current_config
            .read()
            .ok()
            .and_then(|v| v.clone())
            .and_then(|v| serde_json::from_value::<UserConfig>(v).ok())
            .map(|v| build_custom_rule_files(&v));
        applied
            .and_then(|files| files.get(&p.name).cloned())
            .as_ref()
            != Some(&p.content)
    }

    async fn publish_rule_content(
        self: &Arc<Self>,
        update: (String, String),
        generation: u64,
        intent: u64,
        api: &dyn RuleContentApi,
    ) -> bool {
        let (name, content) = update;
        let Some(tag) = custom_rule_file_tag(&name) else {
            return false;
        };
        #[cfg(target_os = "android")]
        let Some((directory, _)) = self.live_rule_directories(generation) else {
            return false;
        };
        #[cfg(not(target_os = "android"))]
        let directory = self.custom_rules_dir();
        let Ok(before) = api.status(vec![tag.clone()]).await else {
            return false;
        };
        if !self.selector_operation_is_current(generation, intent)
            || before.instance_started_at_unix_nano == 0
            || !before
                .rule_sets
                .iter()
                .any(|set| set.tag == tag && !set.closed && set.watcher_state == "watching")
        {
            return false;
        }
        let digest = polaris_updater::sha256_hex(content.as_bytes());
        // Unknown BEFORE publication: cancellation/failure cannot erase evidence.
        // Claim covers the synchronous write, never an await. Stale owners do not roll back.
        let wrote = self.selector_reconcile.with_intent_claim(|current_intent| {
            if current_intent != intent {
                return false;
            }
            let _publication = self.gate.lock_generation_publication();
            if !self.selector_operation_is_current(generation, intent) {
                return false;
            }
            let Ok(mut state) = self.rule_content_publication.lock() else {
                return false;
            };
            *state = Some(RuleContentPublication {
                generation,
                name: name.clone(),
                content: content.clone(),
                acknowledged_instance: None,
            });
            atomic_write_custom_rule(&directory.join(&name), &content).is_ok()
        });
        self.push_pending_changes();
        if !wrote {
            return false;
        }
        let expected = BTreeMap::from([(tag, digest)]);
        let instance = wait_rule_content_ack(
            &expected,
            Some(before.instance_started_at_unix_nano),
            false,
            |tags| api.status(tags),
            || self.selector_operation_is_current(generation, intent),
        )
        .await;
        let applied = instance.is_some_and(|instance| {
            let RuleContentAck::Watching(instance) = instance else {
                return false;
            };
            self.selector_reconcile.with_intent_claim(|current_intent| {
                if current_intent != intent {
                    return false;
                }
                let _publication = self.gate.lock_generation_publication();
                if !self.selector_operation_is_current(generation, intent) {
                    return false;
                }
                let Ok(mut state) = self.rule_content_publication.lock() else {
                    return false;
                };
                let Some(p) = state.as_mut() else {
                    return false;
                };
                if p.generation != generation || p.name != name || p.content != content {
                    return false;
                }
                p.acknowledged_instance = Some(instance);
                true
            })
        });
        self.push_pending_changes();
        applied
    }

    /// Read immutable policy input for normal generation, diagnostics and frozen
    /// candidates alike. Parsing/replacement/fallback live in config-engine.
    pub(super) fn node_dns_decoy_override(&self) -> Option<String> {
        read_node_dns_decoy_override(
            &rule_resource_dir(self.config.dir()).join("gfw-decoy-cidr.txt"),
            config_log,
        )
    }

    /// 装配 [`GenerateConfigDeps`]（上游侧所有 `this.*` 实例态的真值注入）。
    ///
    /// **边界（未接线的轴一律取保守值，非静默省略）**：
    /// - `node_dns_decoy_override` captures optional replacement CIDR file text;
    ///   native policy generation has no listener/port/runtime-owner dependency.
    /// - `probe_direct_port` 仍留空；`probe_proxy_port` 是本次起核独占的健康检查入口，路由固定到
    ///   `proxy-selector`，不经过用户规则。端口分配失败时保持空，自动故障切换按 fail-closed 跳过。
    /// - **§15**：`probe_pool_ports` 由 `resolve_start_ports` 分配的 K 个空闲口注入（非空 → config-engine 建
    ///   probe-in-k 入站 + probe-selector-k + 路由 + dns-probe-exit-k；测速经此逐节点热切量延迟）。空 = 分配失败/回滚。
    /// - `has_cronet` 经 [`cronet_available`]：linux/win 按 libcronet 落盘探测；macOS（arm64+x64）cronet
    ///   已静态编入内核（无 dylib）→ 恒可用。缺库 + 选中 naive 节点 → 生成期报错（符合 上游 语义）。
    ///
    /// **C12**：`own_lan_cidrs` 由 [`enumerate_own_lan_cidrs`] 真枚举本机非回环接口（unix getifaddrs，
    /// 只读非破坏性）。**C19**：`update_in_port` 由 `start` 分配的空闲口注入（>0 时生成 update-in 入站+路由）。
    #[allow(
        clippy::too_many_arguments,
        reason = "每个参数都是起核腿本次算出的独立事实；打包成结构体只是把同样 8 个字段换个地方列"
    )]
    pub(super) fn generate_deps(
        &self,
        api_port: u16,
        update_in_port: u16,
        subscription_update_in_port: u16,
        probe_proxy_port: Option<u16>,
        pool_ports: &[u16],
        config: &Value,
    ) -> GenerateConfigDeps {
        let dir = self.config.dir();
        // A2/C13：日志两轴跟随 config（此前硬编码 Info + 不落 disableLogFile）。
        let (log_level, disable_log_file) = log_axes_from_config(config);
        GenerateConfigDeps {
            // Startup supplies ownership from its already validated UserConfig.
            neighbor_dns_fallback: false,
            proxy_dns_by_route: false,
            linux_resolved_external: false,
            platform: platform_tag().to_string(),
            arch: std::env::consts::ARCH.to_string(),
            node_dns_decoy_override: self.node_dns_decoy_override(),
            probe_direct_port: None,
            probe_proxy_port,
            // C19：>0 才注入（0 = 分配失败/未接线，退化为不生成 update-in，对齐 上游 `deps.updateInPort` 真值判定）。
            update_in_port: (update_in_port > 0).then_some(update_in_port),
            subscription_update_in_port: (subscription_update_in_port > 0)
                .then_some(subscription_update_in_port),
            // α：回环探针/更新入站的一次性凭据。**每次调用现生成**（`generate_deps` 每个起核尝试调一次）
            // ⇒ 每次起核、每条重试腿都是新凭据；桌面上恒 `None`（生成侧也不会发射）。
            loopback_auth: loopback_auth_for(Platform::parse(platform_tag())),
            // §15：起核分配的 K 个测速探测池端口（空 = 分配失败/回滚 → 池不注入，测速回退活跃出口）。
            probe_pool_ports: pool_ports.to_vec(),
            lan_resolver_for_dns: match self.dns_controller.lock() {
                Ok(controller) => controller.get_lan_resolver_for_dns(),
                Err(error) => {
                    log::error!("dns_controller 锁中毒: {error} → LAN DNS 失败关闭");
                    None
                }
            },
            // macOS(arm64+x64) cronet 静态编入内核（无 dylib 文件）→ 不能只看落盘，否则误拦所有 naive 节点。
            has_cronet: cronet_available(
                self.cronet_lib_exists_for_start(),
                platform_tag(),
                std::env::consts::ARCH,
            ),
            cronet_copy_failed: false,
            // 随包核恒 pin 在 1.14 带（具体版本见 scripts/desktop-core/release-contract.json 的 version，
            // **勿在此抄具体 alpha/beta 号**：抄一次就漂一次）→ 恒有 services schema。
            // 换核后若允许 <1.14 需按 coreVersionAtLeast 门控（上游 hasManagementApi）——见边界声明。
            has_management_api: true,
            // B1：隐私模式**活态**（读单一真值 = `commands::config` 的 `PRIVACY_MODE` 进程状态机，
            // 经 emitter 的 `privacy_mode()` 取，见该方法文档解释为何走 emitter 而非另存一份）。
            // 下游 `build_log_config` 据此 `effective()` 把核日志级别抬到 ≥warn —— 隐私期 relay 才
            // 不再把连接明细（含用户访问的域名）写进受管核日志。此前硬编码 false ⇒ 隐私模式只在
            // 前端遮蔽，盘上仍是明文域名 —— 而前端遮蔽只管显示，管不到磁盘，那不是防线。
            //
            // ⚠️ **延迟生效口径（与 上游 一致，别当即时开关读）**：活态只在**本函数（config 生成）**
            // 被读一次，而 config 只在起核时写盘 ⇒ 运行中切隐私模式**不改变已在跑的那个核**的日志级别，
            // 要**下次起核**才生效（上游 `main/index.ts:222` 同款注释：「sing-box 连接日志级别在下次
            // 核心重启时按新隐私」；app.log / UI 侧才是即时收敛）。要即时，得走管理 API 改核日志级别，
            // 那是另一件事、不在本注入面。
            privacy_mode: self.privacy_mode_active(),
            log_level,
            disable_log_file,
            dashboard_serve_dir: None,
            tailscale_api_port: api_port,
            cache_path: dir.join("cache.db").to_string_lossy().into_owned(),
            // B3/W26：不再让 sing-box 自己持有固定 output fd。子进程不会响应外部轮转：Unix rename
            // 后继续写旧 inode，Windows 还可能拒绝 rename，均无法形成运行期硬上限。核日志由既有
            // SubscribeLog / 起核 stderr 管道进入 `logging.rs` 的 shared bounded writer；helper 腿的
            // pre-ready/FATAL stderr 则由 helper 同一 writer 收进 `singbox-startup.log`。
            log_file_path: None,
            runtime_rules_dir: dir.join("rules").to_string_lossy().into_owned(),
            rule_resources_path: rule_resource_dir(dir).to_string_lossy().into_owned(),
            custom_rules_dir: dir.join("custom-rules").to_string_lossy().into_owned(),
            // A-0a：tailnet rule-set 文件目录。**刻意不复用 `custom-rules`** —— 那个目录有孤儿
            // 对账清扫（`is_custom_rule_orphan_file` + 起核前 unlink），凡不在本轮期望集里的文件
            // 都会被删；tailnet 文件由另一条腿产出、不在那个期望集里，放进去等于每次起核先被删
            // 一遍，而被挂载文件缺失会让 `NewLocalRuleSet` 首次 reloadFile 失败、整个核起不来。
            //
            // **A-0b 已落盘**：写侧（`tailnet_rules::write_tailnet_rule_files` / `sync_…`）与这里
            // 取**同一个** [`tailnet_rules_dir`](Self::tailnet_rules_dir)，不各拼一次字符串 ——
            // 两边分家的后果是写的和找的是两个目录，而块 0c 那条腿会静默 100% 不可达。
            // 文件仍可能缺席（首次起核前腿写失败 / mkdir 失败），缺席即回落 inline，功能不损。
            tailnet_rules_dir: self.tailnet_rules_dir().to_string_lossy().into_owned(),
            tailscale_state_dir_prefix: dir.join("tailscale").to_string_lossy().into_owned(),
            is_valid_srs_fn: is_valid_srs_file,
            // C12：真枚举本机所有非回环接口 CIDR（连入来源排除 guard / bypassLAN carve guard / mesh 重叠告警）。
            own_lan_cidrs: enumerate_own_lan_cidrs(),
            // R4：本会话 dhcp transport 已被剔除（起核报 `missing monitor for auto DHCP` 后的兜底重试）。
            // 运行时状态，不是配置键；每次 `start_inner` 入口复位。
            netenv_dhcp_suppressed: self.netenv_dhcp_suppressed.load(Ordering::SeqCst),
            // canary 探针口由起核腿按轮分配后覆写（`resolve_network_canary_port`）；本装配体不分配端口。
            network_canary_port: None,
            // Both startup and saved-D previews project planning hosts against
            // this target authority/known logical identity. Legacy disk hosts
            // remain weak LastKnown; this input is not membership or a TUN ACK.
            observed_tailnet_addresses: self.observed_tailnet_for_config(config),
            log: config_log,
            on_degraded: config_on_degraded,
        }
    }

    /// 「本机解析后的探测源」查询（IPC `network_profile_resolved_sources` 的真值，spec §4.4 末条）。
    ///
    /// Report a running observation only for the saved scene's exact SSID set.
    pub(crate) fn network_profile_resolved_sources(
        &self,
        raw: &Value,
    ) -> Result<Vec<ResolvedProbe>, String> {
        let user_config: UserConfig = serde_json::from_value(raw.clone())
            .map_err(|e| format!("配置解析失败（UserConfig）: {e}"))?;
        let matched = |id: &str, ssids: &[String]| self.network_canary.matched(id, ssids);
        #[cfg(target_os = "ios")]
        let matched = {
            let observed = self.ios_observed_read(self.core_generation());
            move |id: &str, ssids: &[String]| match observed.as_ref() {
                Some(proof) => proof.canary_match(self, id, ssids),
                None => matched(id, ssids),
            }
        };
        Ok(user_config
            .network_profiles
            .iter()
            .map(|profile| {
                let mut probe = resolved_probe(profile);
                if probe.available {
                    probe.matched = matched(&profile.id, &effective_ssids(profile));
                }
                probe
            })
            .collect())
    }

    /// 内置解析器 `builtin-netenv-dhcp` 在本机本次是否可用（IPC `network_profile_builtin_dhcp_status`）。
    /// Uses the same DHCP availability check as configuration generation.
    pub(crate) fn network_profile_builtin_dhcp_status(
        &self,
        raw: &Value,
    ) -> Result<BuiltinDhcpStatus, String> {
        let user_config: UserConfig = serde_json::from_value(raw.clone())
            .map_err(|e| format!("配置解析失败（UserConfig）: {e}"))?;
        let platform = Platform::parse(platform_tag());
        let tun = user_config.proxy_mode_type.effective_on(platform).is_tun();
        Ok(builtin_dhcp_status(&ProbeFacts {
            platform,
            tun,
            dhcp_suppressed: self.netenv_dhcp_suppressed.load(Ordering::SeqCst),
        }))
    }

    fn kernel_gate_cache_hit(&self, record: &KernelGateCacheRecord) -> bool {
        self.kernel_gate_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            == Some(record)
    }

    /// 只在真实 `check` 返回 Accepted 后调用。先更新内存态，再原子落盘；落盘失败只影响
    /// 下次 app 重启后的命中率，不能把本次已通过的起核变成失败。
    fn remember_kernel_gate_cache(&self, record: KernelGateCacheRecord) {
        {
            let mut cache = self
                .kernel_gate_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if cache.as_ref() == Some(&record) {
                return;
            }
            *cache = Some(record.clone());
        }
        let path = self.config.dir().join(KERNEL_GATE_CACHE_FILE);
        if let Err(error) = persist_kernel_gate_cache(&path, &record) {
            log::warn!("{error}");
        }
    }

    /// 生成配置 → 写盘 → **内核闸门**（`sing-box check`），把内核点名拒收的节点剥掉后重来一轮，
    /// 直到内核收下这份配置（或按 fail-open 停下来）。返回**已落盘的那一份**。
    ///
    /// # 为什么闸门放在这一层而不是生成侧
    ///
    /// 判据是「**内核**认不认」，取证方式是拿**即将下发的那个文件**问**本次解析出的那个核**——两个
    /// 输入都只在运行时层才存在（config-engine 是纯逻辑 crate，既没有核也没有落盘路径）。放生成侧就
    /// 只能退回静态白名单，而那正是已定口径明确排除的做法（逃生舱不得变回白名单，且必与内核版本漂移）。
    ///
    /// # 剥离靠「重新生成」而不是「从数组里删掉那一项」
    ///
    /// 直接从 `outbounds[]` 里 `remove(index)` 会留下一地悬空引用（selector 成员、`route.rules`、
    /// `dns.rules` 还指着那个 tag），而 `check` **抓不到**悬空引用（实测 selector 指向不存在的 tag
    /// 时 `check` rc=0，真起核才 `dependency[X] not found`）⇒ 剥完照样炸，还炸得更难查。
    /// 改成「把该节点从 `servers` 里去掉后重跑 `generate_sing_box_config_with_report`」，
    /// 选择器成员清理 / detour 级联剪枝 / 死引用修正**全部复用生成侧既有机制**，不新造第二份。
    ///
    /// # 剥掉的集合跨重试腿累积（`peeled` 由调用方持有）
    ///
    /// 外层起核重试（端口重分配自愈）会重跑本函数。内核对某个节点的拒收是**确定性**的（同一个节点、
    /// 同一个核，判定不会变），故第 2 腿起无需重新发现，直接沿用 ⇒ 重试腿恒只付 1 次 check。
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn generate_and_gate_with_runtime_bindings(
        &self,
        user_config: &UserConfig,
        deps: &GenerateConfigDeps,
        config_path: &Path,
        binary: Option<&Path>,
        peeled: &mut BTreeMap<String, InvalidNode>,
        isolated_builtins: &mut BTreeSet<String>,
        runtime_bind_interfaces: &BTreeMap<String, String>,
    ) -> Result<GateOutcome, String> {
        if deps.linux_resolved_external && binary.is_none() {
            return Err(
                "Linux Helper resolved ownership requires a checkable selected Core".into(),
            );
        }
        let t_admission = std::time::Instant::now();
        if cfg!(not(any(target_os = "android", target_os = "ios"))) {
            self.settle_kernel_validation_admission(binary).await?;
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let cli_observation = match binary {
            Some(path) => self.startup_cli_observation(path).await,
            None => Err(Box::new(
                crate::runtime::tls_fingerprints::Snapshot::unavailable("No selected core binary"),
            )),
        };
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let capabilities = match &cli_observation {
            Ok(observation) => &observation.snapshot,
            Err(snapshot) => snapshot.as_ref(),
        };
        #[cfg(any(target_os = "android", target_os = "ios"))]
        let capabilities = self.tls_fingerprint_capabilities().await;
        let started = std::time::Instant::now();
        log::debug!(
            "起核配置准入准备耗时={}ms",
            t_admission.elapsed().as_millis()
        );
        let mut checks_run: u32 = 0;
        let mut effective = user_config.clone();
        effective.servers.retain(|s| !peeled.contains_key(&s.id));
        loop {
            let t_generate = std::time::Instant::now();
            let isolated = isolated_builtins
                .iter()
                .filter_map(|tag| {
                    polaris_config_engine::user_config::builtin_geo_rulesets::find_builtin(tag)
                })
                .map(|builtin| Path::new(&deps.runtime_rules_dir).join(builtin.file_name))
                .collect();
            #[allow(unused_mut)]
            let mut gen_out = super::runtime_config::RejectedRuleSource::isolating_builtins(
                deps,
                isolated,
                |deps| {
                    generate_sing_box_config_with_report_and_runtime_bindings(
                        &effective,
                        &BTreeMap::new(),
                        deps,
                        runtime_bind_interfaces,
                    )
                },
            )
            .map_err(|e| format!("sing-box 配置生成失败: {e}"))?;
            #[cfg(windows)]
            crate::runtime::windows_directory::bind_configuration(
                &mut gen_out.config,
                self.config.dir(),
            )?;
            super::lan_gateway::check(&mut gen_out.config, &deps.platform)
                .map_err(str::to_owned)?;
            let generate_ms = t_generate.elapsed().as_millis();
            let t_render = std::time::Instant::now();
            let config_value = serde_json::to_value(&gen_out.config).map_err(|e| e.to_string())?;
            capabilities.validate_config(&config_value)?;
            // 无缓存身份时立即释放 Value。归一化只用于缓存键，实际下发的 JSON 保持原样。
            let cache_input = binary
                .zip(capabilities.binary_sha256.as_deref())
                .map(|(bin, digest)| (bin, digest, config_value));
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            validate_startup_cli_proof(binary, capabilities, cli_observation.as_ref().ok())?;
            let json = serde_json::to_string(&gen_out.config)
                .map_err(|e| format!("sing-box 配置序列化失败: {e}"))?;
            // Android publishes the restart source only after the exact bridge
            // attempt reaches native readiness. Preflight can lose to SystemStart.
            // iOS likewise stages the logical bytes until provider admission.
            if writes_startup_config_file(Platform::parse(&deps.platform)) {
                write_startup_config(config_path, &json, effective.proxy_mode_type)
                    .map_err(|e| format!("写 sing-box 配置失败 {}: {e}", config_path.display()))?;
            }
            log::debug!(
                "起核配置生成耗时：构建={generate_ms}ms，序列化、指纹校验及写入={}ms",
                t_render.elapsed().as_millis()
            );

            // 核解析不到（首启未落核 / 单测未注入）→ 闸门无从判定，照原样下发（failOpen）。
            //
            // **Android 例外**：核是**进程内 `.so`**（libbox），压根没有二进制可解析 ⇒ `binary`
            // 恒 `None`。照旧早退的话闸门在 Android 上**永不运行**（不是「运行了但归因不到」），
            // 「坏节点被剥掉」这项能力就静默消失了。那条腿改问桥要 `Libbox.checkConfig`。
            if cfg!(target_os = "ios") || (binary.is_none() && !cfg!(target_os = "android")) {
                #[cfg(target_os = "ios")]
                log::debug!("iOS 完整配置交由 PacketTunnel 激活时检查");
                return Ok(GateOutcome::assemble(
                    gen_out, effective, json, peeled, checks_run, None,
                ));
            }
            // 已接受身份缓存以「哪个核 + 哪份配置」为键。Android 上没有核文件可取身份（mtime/size）
            // ⇒ 不进缓存、每次真跑一次 check。这比伪造一个身份诚实：伪造出来的键会在换核（换 aar）
            // 之后仍然命中，等于把闸门静默关掉。
            let t_cache = std::time::Instant::now();
            let source_digests = binary
                .and_then(|_| builtin_source_digests(&gen_out.config, &deps.runtime_rules_dir));
            let cache_record = cache_input.zip(source_digests.as_deref()).and_then(
                |((bin, digest, value), source_digests)| {
                    kernel_gate_cache_record_with_digest(bin, value, digest, source_digests)
                },
            );
            let cache_hit = cache_record
                .as_ref()
                .is_some_and(|record| self.kernel_gate_cache_hit(record));
            log::debug!("起核配置缓存查找耗时={}ms", t_cache.elapsed().as_millis());
            if cache_hit {
                log::info!("起核内核闸门命中已接受的核/配置身份，跳过重复 sing-box check");
                return Ok(GateOutcome::assemble(
                    gen_out, effective, json, peeled, checks_run, None,
                ));
            }
            checks_run += 1;
            let t_check = std::time::Instant::now();
            let verdict = match binary {
                Some(bin) => self.startup_config_check(bin, config_path).await?,
                // 只有 Android 走得到这里（上面的 failOpen 早退挡住了其余平台）。传的是**内存里
                // 那一份字符串**，与刚写下去的盘上那份是同一个 `json` 变量 —— 两者不可能漂。
                None => super::android_bridge::check_config(&json).await,
            };
            log::debug!("起核内核配置校验耗时={}ms", t_check.elapsed().as_millis());
            if let ConfigCheckVerdict::Unattributable(message) = &verdict {
                let ordinal = initial_rule_source_ordinal(message).or_else(|| {
                    (binary.is_none() && cfg!(target_os = "android"))
                        .then(|| legacy_rule_source_ordinal(message))
                        .flatten()
                });
                // Core rejected a built-in: it pauses like a missing one and
                // the next generation runs without it.
                if let Some(tag) = ordinal
                    .and_then(|ordinal| {
                        rejected_builtin_source(&gen_out.config, &deps.runtime_rules_dir, ordinal)
                    })
                    .filter(|tag| isolated_builtins.insert(tag.clone()))
                {
                    self.require_builtin_rule_repair(vec![tag]);
                    continue;
                }
            }
            let rejection = match decide_peel(&verdict, started.elapsed(), PEEL_TIME_BUDGET) {
                PeelStep::Proceed => {
                    if let Some(record) = cache_record {
                        if builtin_source_digests(&gen_out.config, &deps.runtime_rules_dir)
                            == source_digests
                        {
                            self.remember_kernel_gate_cache(record);
                        }
                    }
                    return Ok(GateOutcome::assemble(
                        gen_out, effective, json, peeled, checks_run, None,
                    ));
                }
                PeelStep::Stop(why) => {
                    if deps.linux_resolved_external {
                        return Err(format!(
                            "Linux Helper resolved ownership requires a compatible Core: {why}"
                        ));
                    }
                    log::warn!("起核内核闸门停止剥离（放行到 spawn，由内核自己报错）：{why}");
                    return Ok(GateOutcome::assemble(
                        gen_out, effective, json, peeled, checks_run, None,
                    ));
                }
                PeelStep::Peel(r) => r,
            };

            // 下标 → tag → 节点 id。tag→id 反表必须由**本轮**那份 `effective.servers` 现算：
            // `build_id_to_tag_map` 的撞名去重会让 tag 随集合变化（剥掉「HK」后，原本的「HK (1)」
            // 就变成「HK」），拿上一轮的表查这一轮的 tag 会张冠李戴。
            let wrappers: Vec<ServerLikeRef> =
                effective.servers.iter().map(ServerLikeRef).collect();
            let tag_to_id: BTreeMap<String, String> = build_id_to_tag_map(&wrappers)
                .into_iter()
                .map(|(id, tag)| (tag, id))
                .collect();
            // `classify_peel_target` 是纯函数，刻意只认「哪些 id 已剥」这个最小输入，不认
            // `InvalidNode`——上报形态是编排层的事。这里给它一个由 `peeled` 现导的视图，
            // 而不是在别处另存一份 id 集合（另存的那份迟早与 `peeled` 漂）。
            let already_peeled: BTreeSet<String> = peeled.keys().cloned().collect();
            match classify_peel_target(
                &rejection,
                &gen_out.config,
                &tag_to_id,
                user_config.effective_selected_server_id(),
                &already_peeled,
            ) {
                PeelTarget::Unattributable => {
                    if deps.linux_resolved_external {
                        return Err(format!(
                            "Core rejected Linux Helper resolved ownership configuration: {}",
                            rejection.detail
                        ));
                    }
                    log::warn!(
                        "起核内核闸门：内核拒收但该下标不对应任何节点，放行到 spawn —— {}",
                        rejection.detail
                    );
                    return Ok(GateOutcome::assemble(
                        gen_out, effective, json, peeled, checks_run, None,
                    ));
                }
                PeelTarget::Stalled { tag } => {
                    if deps.linux_resolved_external {
                        return Err(format!(
                            "Core validation stalled for Linux Helper resolved ownership: {}",
                            rejection.detail
                        ));
                    }
                    log::warn!(
                        "起核内核闸门：节点「{tag}」已剥除却仍被内核点名，停止剥离并放行 —— {}",
                        rejection.detail
                    );
                    return Ok(GateOutcome::assemble(
                        gen_out, effective, json, peeled, checks_run, None,
                    ));
                }
                PeelTarget::Blocked { id, tag } => {
                    log::error!(
                        "起核内核闸门：内核拒收的正是选中节点「{tag}」（id={id}）→ 终态，不 spawn —— {}",
                        rejection.detail
                    );
                    let blocked = InvalidNode {
                        id,
                        tag,
                        reason: INVALID_REASON_KERNEL_REJECTED,
                    };
                    return Ok(GateOutcome::assemble(
                        gen_out,
                        effective,
                        json,
                        peeled,
                        checks_run,
                        Some((blocked, rejection.detail)),
                    ));
                }
                PeelTarget::Peel { id, tag } => {
                    log::warn!(
                        "起核内核闸门：内核拒收节点「{tag}」（id={id}），已剔除并上报，其余节点照常起核 —— {}",
                        rejection.detail
                    );
                    // 保留其余节点的顺序，下一轮用这个集合重新生成。
                    // `peeled` 同时记录跨起核尝试的剔除项和上报数据。
                    effective.servers.retain(|s| s.id != id);
                    peeled.insert(
                        id.clone(),
                        InvalidNode {
                            id,
                            tag,
                            reason: INVALID_REASON_KERNEL_REJECTED,
                        },
                    );
                }
            }
        }
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    async fn startup_cli_observation(
        &self,
        binary: &Path,
    ) -> Result<
        crate::runtime::tls_fingerprints::CliObservation,
        Box<crate::runtime::tls_fingerprints::Snapshot>,
    > {
        #[cfg(test)]
        if self.has_business_kernel_check_fixture(binary) {
            // Data-only observations cannot issue PreparedExecution or enter
            // the real native query factory.
            return Ok(crate::runtime::tls_fingerprints::cache_fixture_observation(
                binary,
            ));
        }
        crate::runtime::tls_fingerprints::probe_cli_observation(binary).await
    }

    fn builtin_rule_start_error(&self, tags: Vec<String>) -> StartError {
        let message = format!("请先修复内置规则资源：{}", tags.join("、"));
        self.require_builtin_rule_repair(tags);
        StartError::coded(message, code::BUILTIN_RULE_RESOURCES_REPAIR_REQUIRED)
    }

    /// Consume one gate outcome into the run inputs, without any renderer-visible
    /// effect: a generation is published only once it is the one that runs. A
    /// blocked selection never becomes a run; the first generation reports it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn consume_gate_outcome(
        &self,
        gate: GateOutcome,
        user_config: &UserConfig,
        config: &Value,
        config_path: &Path,
        deps: &GenerateConfigDeps,
        my_gen: u64,
        #[cfg(windows)] windows_tailscale_v2: bool,
    ) -> Result<GateRun, StartError> {
        if gate.blocked.is_some() {
            return Err("selected node rejected by the kernel gate"
                .to_owned()
                .into());
        }
        // 因本地 .srs 缺失被 fail-closed 剪枝的 rule_set tag（空 = 规则集完整）。随本次尝试的
        // config 一起带出循环：出口自证与用户可见信号都必须对账**这一次**生成的产物。
        let pruned_rule_set_tags = gate.pruned_rule_set_tags;
        // 网络场景规则报告（剔除 + 告警）：同上，必须是**这一次**生成的产物（R4 重试腿会变）。
        let pruned_env_rules = gate.pruned_env_rules;
        // 本次写进配置的 canary 表（同上：随**这一次**的配置带出，探测对的是运行核）。
        let network_canary = gate.network_canary;
        // Android 起核腿要把**这一份字节**交给进程内的 libbox（与刚写下去的盘上那份同源）。
        // 桌面腿不消费它（核自己去读 `config_path`）。
        let gate_config_json = gate.config_json;
        let singbox_config = gate.config;
        #[cfg(windows)]
        let (singbox_config, gate_config_json) = {
            let mut config = singbox_config;
            let mut json = gate_config_json;
            if config.polaris_windows_directory.is_none() && windows_tailscale_v2 {
                // The empty envelope belongs to the actual standalone run.
                // The prior config check has no Tailscale writer or run root.
                crate::runtime::windows_directory::bind_empty_startup(
                    &mut config,
                    self.config.dir(),
                );
                if config.polaris_windows_directory.is_some() {
                    json = serde_json::to_string(&config).map_err(|error| error.to_string())?;
                    write_startup_config(config_path, &json, user_config.proxy_mode_type)
                        .map_err(|error| error.to_string())?;
                }
            }
            (config, json)
        };
        require_management_api_auth(&singbox_config)?;
        let effective_user_config = gate.effective_user_config;
        let mesh_route_prepared = self.prepare_mesh_route_run(
            gate.mesh_route_candidates,
            gate.mesh_route_total_candidate_count,
            gate.mesh_route_diagnostics_limited,
            gate.mesh_route_dns_owner_server_id,
            &gate.invalid_nodes,
            user_config,
            config,
            &singbox_config,
            writes_startup_config_file(Platform::parse(&deps.platform)).then_some(config_path),
            &gate_config_json,
            my_gen,
        );
        Ok(GateRun {
            singbox_config,
            gate_config_json,
            effective_user_config,
            mesh_route_prepared,
            pruned_rule_set_tags,
            pruned_env_rules,
            network_canary,
            invalid_nodes: gate.invalid_nodes,
            checks_run: gate.checks_run,
        })
    }

    /// The renderer-visible effects of the generation that runs: node greying
    /// and the built-in repair prompt.
    pub(super) fn publish_gate_effects(
        &self,
        invalid_nodes: &[InvalidNode],
        pruned_rule_set_tags: &[String],
    ) {
        // 起核 gate 剔除结果推渲染端（标灰 + 原因 tooltip）。发在 runtime 而非 command（入口不止 IPC：
        // 托盘/自动连接/restart 直调 self.start/崩溃自愈重启）。恒发（含空数组）：空 = 无非法节点 → 清陈旧标灰。
        self.emit_invalid_nodes(invalid_nodes);
        self.require_builtin_rule_repair(
            pruned_rule_set_tags
                .iter()
                .filter(|tag| {
                    polaris_config_engine::user_config::builtin_geo_rulesets::find_builtin(tag)
                        .is_some()
                })
                .cloned()
                .collect(),
        );
    }

    /// The preflight regeneration replaces the run, and becomes visible, only
    /// once the provider took it. A refused rebind drops it unseen: the original
    /// run stands as already published, and its own start result settles it.
    /// A lost answer keeps it undecided until the start receipt names the
    /// configuration the provider activated.
    #[cfg(any(target_os = "ios", test))]
    pub(super) fn settle_ios_rebind(
        &self,
        regenerated: Option<GateRun>,
        rebind: Result<Result<(), String>, String>,
    ) -> IosRebind {
        match (rebind, regenerated) {
            (Ok(Ok(())), Some(run)) => {
                self.publish_gate_effects(&run.invalid_nodes, &run.pruned_rule_set_tags);
                IosRebind::Settled(Some(run))
            }
            (Ok(Ok(())), None) => IosRebind::Settled(None),
            (Err(error), Some(run)) => {
                log::warn!("iOS 预检重绑结果未知，等启动回执的配置摘要决定：{error}");
                IosRebind::Undecided(run)
            }
            (Ok(Err(error)) | Err(error), _) => {
                log::warn!("iOS 预检重绑未完成，丢弃重新生成的结果：{error}");
                IosRebind::Settled(None)
            }
        }
    }

    /// Settles an undecided rebind by the start receipt's config digest:
    /// matching neither the original nor the regenerated run is ReadyUnknown.
    #[cfg(any(target_os = "ios", test))]
    pub(super) fn decide_ios_rebind(
        &self,
        run: GateRun,
        original_digest: &str,
        receipt_digest: &str,
    ) -> Result<Option<GateRun>, String> {
        if receipt_digest == polaris_updater::sha256_hex(run.gate_config_json.as_bytes()) {
            self.publish_gate_effects(&run.invalid_nodes, &run.pruned_rule_set_tags);
            Ok(Some(run))
        } else if receipt_digest == original_digest {
            Ok(None)
        } else {
            Err("ReadyUnknown: iOS start receipt matches neither preflight configuration".into())
        }
    }

    #[cfg(desktop)]
    pub(crate) async fn check_builtin_rules_on_open(
        &self,
        saved: &UserConfig,
        binary: &Path,
    ) -> Option<()> {
        use std::io::Write as _;

        let generation = self.gate.try_idle_generation()?;
        if self.core_running() {
            return None;
        }
        let rules = self.config.join("rules");
        let rules_dir = rules.to_str()?;
        let config = builtin_rule_check_config(
            crate::runtime::geo_seed::required_builtin_rule_tags(saved),
            rules_dir,
        )?;
        let observed = builtin_source_digests(&config, rules_dir)?;
        let json = serde_json::to_vec(&config).ok()?;
        let path = self.config.join(format!(
            "builtin-rules-check-{}.json",
            polaris_store::fs::random_tmp_suffix(),
        ));
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;

            open.mode(0o600);
        }
        let mut file = open.open(&path).ok()?;
        let written = file.write_all(&json);
        drop(file);
        let verdict = match written {
            Ok(()) => self.startup_config_check(binary, &path).await.ok(),
            Err(_) => None,
        };
        let _ = std::fs::remove_file(path);
        let ConfigCheckVerdict::Unattributable(message) = verdict? else {
            return None;
        };
        let ordinal = initial_rule_source_ordinal(&message)?;
        let tag = rejected_builtin_source(&config, rules_dir, ordinal)?;
        if builtin_source_digests(&config, rules_dir).as_ref() != Some(&observed) {
            return None;
        }
        self.report_required_builtin_damage(generation, vec![tag])
    }

    pub(crate) async fn check_builtin_rule_streams_on_open(
        &self,
        saved: &UserConfig,
    ) -> Option<()> {
        let generation = self.gate.try_idle_generation()?;
        if self.core_running() {
            return None;
        }
        let _publication = self.config.lock_builtin_rule_publication().await;
        let required = crate::runtime::geo_seed::required_builtin_rule_tags(saved);
        let tags = self.damaged_builtin_streams(required).await;
        self.report_required_builtin_damage(generation, tags)
    }

    async fn damaged_builtin_streams(&self, required: BTreeSet<String>) -> Vec<String> {
        let rules = self.config.join("rules");
        tokio::task::spawn_blocking(move || {
            crate::runtime::geo_seed::damaged_builtin_rule_tags(required, &rules)
        })
        .await
        .unwrap_or_default()
    }

    #[cfg(any(desktop, mobile))]
    fn report_required_builtin_damage(&self, generation: u64, mut tags: Vec<String>) -> Option<()> {
        if tags.is_empty() {
            return None;
        }
        let _serial = self.switch_serial.try_lock().ok()?;
        if self.core_running() {
            return None;
        }
        let current: UserConfig = serde_json::from_value(self.config.current().ok()?).ok()?;
        let required = crate::runtime::geo_seed::required_builtin_rule_tags(&current);
        tags.retain(|tag| required.contains(tag));
        if tags.is_empty() {
            return None;
        }
        self.with_idle_core_generation(generation, || self.require_builtin_rule_repair(tags))
    }

    pub(super) async fn startup_config_check(
        &self,
        binary: &Path,
        config: &Path,
    ) -> Result<polaris_core_supervisor::ConfigCheckVerdict, String> {
        #[cfg(test)]
        if let Some(verdict) = self.business_kernel_check_result(binary, config) {
            return verdict;
        }
        // The default in every build still requires the sole real admission
        // factory. A mock verdict is neither a Prepared nor a native birth.
        run_config_check(
            crate::runtime::core_identity::prepare(
                binary,
                crate::runtime::core_identity::ExecPurpose::CheckConfig,
            )
            .map_err(|error| error.to_string())?,
            config,
        )
        .await
        .map_err(|error| error.to_string())
    }

    async fn settle_kernel_validation_admission(
        &self,
        _binary: Option<&Path>,
    ) -> Result<(), String> {
        #[cfg(test)]
        if let Some(result) = self.metadata_validation_admission_fixture(_binary)? {
            return result.map_err(|error| error.to_string());
        }
        polaris_core_supervisor::settle_check_cleanup()
            .await
            .map_err(|error| error.to_string())?;
        polaris_core_supervisor::assert_check_admission().map_err(|error| error.to_string())
    }

    /// A fixture can replace only the admission dependency of a no-binary metadata call.
    /// It never changes the shared registry or supplies a native check verdict.
    #[cfg(test)]
    pub(super) fn metadata_validation_admission_fixture(
        &self,
        binary: Option<&Path>,
    ) -> Result<Option<Result<(), polaris_core_supervisor::ValidationLifecycleError>>, String> {
        if binary.is_some() {
            return Ok(None);
        }
        self.metadata_validation_admission
            .lock()
            .map(|result| result.clone())
            .map_err(|error| error.to_string())
    }

    /// 单测保持既有调用面；生产必须显式给出本次会话的运行时绑定，防止新增调用点悄悄漏接。
    #[cfg(test)]
    pub(super) async fn generate_and_gate(
        &self,
        user_config: &UserConfig,
        deps: &GenerateConfigDeps,
        config_path: &Path,
        binary: Option<&Path>,
        peeled: &mut BTreeMap<String, InvalidNode>,
    ) -> Result<GateOutcome, String> {
        self.generate_and_gate_with_runtime_bindings(
            user_config,
            deps,
            config_path,
            binary,
            peeled,
            &mut BTreeSet::new(),
            &BTreeMap::new(),
        )
        .await
    }

    /// 本次实际要启动的核心旁是否有 cronet 动态库。
    ///
    /// 必须与 [`Self::core_binary_for_start`] 同源：依赖探测跟着实际 spawn 路径走，
    /// 不能固定查某个目录。
    pub(super) fn cronet_lib_exists_for_start(&self) -> bool {
        self.core_binary_for_start()
            .ok()
            .is_some_and(|core| cronet_lib_exists_beside_core(&core, std::env::consts::OS))
    }
}

/// Every direct Start, including injected test candidates, needs an actual
/// retained file observation. A missing TLS document is allowed; missing bytes
/// are not. Script fixtures retain a file hash without executing a TLS query.
/// These checks detect observed replacement; pathname-based execution still has
/// a hash-to-exec window. They are not a cross-platform immutable-image claim.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(super) fn require_direct_startup_cli_proof<'a>(
    binary: &Path,
    proof: Option<&'a crate::runtime::tls_fingerprints::CliObservation>,
) -> Result<&'a crate::runtime::tls_fingerprints::CliObservation, String> {
    proof
        .filter(|proof| proof.snapshot.binary_sha256.is_some() && proof.matches(binary))
        .ok_or_else(|| "Core byte proof is missing or changed during direct startup".to_owned())
}

/// Validate this gate's retained query proof, including after a peel/check await.
/// Shared lookup eviction is unrelated to whether these selected bytes changed.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(super) fn validate_startup_cli_proof(
    binary: Option<&Path>,
    capabilities: &crate::runtime::tls_fingerprints::Snapshot,
    proof: Option<&crate::runtime::tls_fingerprints::CliObservation>,
) -> Result<(), String> {
    if let (Some(binary), Some(expected)) = (binary, capabilities.binary_sha256.as_deref()) {
        if !proof.is_some_and(|proof| {
            proof.matches(binary) && proof.snapshot.binary_sha256.as_deref() == Some(expected)
        }) {
            return Err("Core bytes changed after capability query; retry startup".into());
        }
    }
    Ok(())
}

/// One consumed generation: the inputs the start carries to its core.
pub(super) struct GateRun {
    singbox_config: SingBoxConfig,
    gate_config_json: String,
    effective_user_config: UserConfig,
    mesh_route_prepared: super::mesh_route_report::MeshRouteRunEvidence,
    pruned_rule_set_tags: Vec<String>,
    pruned_env_rules: Vec<PrunedEnvRule>,
    network_canary: Option<NetworkCanaryPlan>,
    invalid_nodes: Vec<InvalidNode>,
    checks_run: u32,
}

/// The host's view of the one iOS preflight rebind before the start receipt.
#[cfg(any(target_os = "ios", test))]
pub(super) enum IosRebind {
    /// The provider runs this regenerated run, or (`None`) the original.
    Settled(Option<GateRun>),
    /// The rebind answer was lost; the start receipt decides.
    Undecided(GateRun),
}

/// `ProxyRuntime::generate_and_gate` 的产物：候选内核配置和本次全部剔除报告。
pub(super) struct GateOutcome {
    pub(super) config: SingBoxConfig,
    pub(super) mesh_route_candidates:
        Vec<polaris_config_engine::builder::endpoint_routes::MeshRouteEmissionCandidate>,
    pub(super) mesh_route_total_candidate_count: usize,
    pub(super) mesh_route_diagnostics_limited: bool,
    pub(super) mesh_route_dns_owner_server_id: Option<String>,
    /// Android 直接把这些字节交给 libbox。只有原生就绪的应用会话才能提交重启源。
    pub(super) config_json: String,
    pub(super) pruned_rule_set_tags: Vec<String>,
    /// 网络场景规则报告（`GenerateOutcome::pruned_env_rules` 原样带出）。
    pub(super) pruned_env_rules: Vec<PrunedEnvRule>,
    /// 本次写进配置的网络场景 canary（`GenerateOutcome::network_canary` 原样带出）。
    pub(super) network_canary: Option<NetworkCanaryPlan>,
    /// 生成侧 gate 剔除的 ∪ 内核闸门剥掉的（走同一条 `EVENT_PROXY_INVALID_NODES` 通道）。
    pub(super) invalid_nodes: Vec<InvalidNode>,
    /// 本次真跑了几次 `sing-box check`（缓存命中 0、首次健康 1、剥除腿可 >1）；
    /// 只用于日志和测试，不参与判定。
    pub(super) checks_run: u32,
    /// `Some` = 被内核拒收的正是用户选中的节点（附内核原话）→ 调用方落终态错误，不 spawn。
    pub(super) blocked: Option<(InvalidNode, String)>,
    /// 🔴 **`config` 真正由哪一份 servers 生成** —— 剥除之后的那份，不是调用方手里的 `user_config`。
    ///
    /// 为什么必须带出来：`build_id_to_tag_map` 按**名字**去重、撞名追加 `(n)` 后缀 ⇒ tag 是
    /// **整个集合**的函数，不是单个节点的函数。剥掉「HK」之后，原本的「HK (1)」在重新生成的配置里
    /// 就叫「HK」。而起核后有三处要按 id 反算 tag：
    ///   `attest_selected_exit`（出口自证，`code::EXIT_MISMATCH` 是「以为走代理、实则明文直连」的
    ///   唯一告警通道）、`build_switch_snapshot`（规则热切的 PUT 目标）、`endpoint_tag_to_id`（端点帧逆映射）。
    /// 这三处若拿未剥的全量 servers 算，得到的 tag 在运行核里**根本不存在** ⇒ 出口完全正确却误报
    /// EXIT_MISMATCH、热切 PUT 打空、TS 端点认不出来。
    ///
    /// 所以「剥后集合」只在这里构造一次、由调用方原样接手，**不给第二处重算的机会** ——
    /// 重算出来的第二份判据迟早与这里漂移，而漂移的表现是静默的假告警。
    pub(super) effective_user_config: UserConfig,
}

impl GateOutcome {
    /// 把「生成侧 gate 的剔除」+「内核闸门剥掉的」+「被拒的选中节点」并成一份上报清单。
    ///
    /// **`blocked` 那一个也必须进 `invalid_nodes`**：它是本次唯一让起核失败的节点，用户最需要看见的
    /// 就是它。只放进 `blocked`（终态错误文案）而不进上报清单，卡片就不会标灰 —— 而 toast 会消失、
    /// 卡片不会，持久的可视标记正是用户回头去修那个节点时唯一还在的线索。
    ///
    /// tooltip 文案（`servers.nodeInvalid`「节点配置无效，已在启动时跳过」）对这一条略有偏差 ——
    /// 本次是**整个没启动**、而非「启动时跳过了它」。取「标灰 + 略偏的后半句」而非「不标灰」：
    /// 前者的错处只在措辞，后者丢的是「哪个节点坏了」这个唯一可行动信息。
    ///
    /// 独立成关联函数而非循环里的闭包：闭包会在整个循环体上按引用捕获 `checks_run` / `peeled`，
    /// 与随后的 `checks_run += 1` / `peeled.insert` 直接借用冲突（编译器实测拦下）。
    ///
    /// `peeled` 直接当上报清单用（而不是另攒一份 `Vec<InvalidNode>`）：二者本就是同一件事的两种
    /// 表示，分开存就会漂 —— 起核重试腿第一次踩的正是这个（剥除集合跨腿累积、上报清单每腿新建
    /// ⇒ 第 2 腿 emit 一份空数组，节点仍被剥出配置而卡片上的标灰被前端整表替换掉了）。
    fn assemble(
        outcome: GenerateOutcome,
        effective_user_config: UserConfig,
        config_json: String,
        peeled: &BTreeMap<String, InvalidNode>,
        checks_run: u32,
        blocked: Option<(InvalidNode, String)>,
    ) -> Self {
        Self {
            config: outcome.config,
            mesh_route_candidates: outcome.mesh_route_candidates,
            mesh_route_total_candidate_count: outcome.mesh_route_total_candidate_count,
            mesh_route_diagnostics_limited: outcome.mesh_route_diagnostics_limited,
            mesh_route_dns_owner_server_id: outcome.mesh_route_dns_owner_server_id,
            config_json,
            pruned_rule_set_tags: outcome.pruned_rule_set_tags,
            pruned_env_rules: outcome.pruned_env_rules,
            network_canary: outcome.network_canary,
            invalid_nodes: outcome
                .invalid_nodes
                .into_iter()
                .chain(peeled.values().cloned())
                .chain(blocked.iter().map(|(n, _)| n.clone()))
                .collect(),
            checks_run,
            blocked,
            effective_user_config,
        }
    }
}

/// `build_id_to_tag_map` 要的最小投影（同 `generate.rs` 内部那份 `SrvLike`：`ServerConfig` 本身没实现
/// `ServerLike`，两处都得薄包一层）。
pub(super) struct ServerLikeRef<'a>(pub(super) &'a ServerConfig);

impl ServerLike for ServerLikeRef<'_> {
    fn id(&self) -> &str {
        &self.0.id
    }
    fn name(&self) -> &str {
        &self.0.name
    }
}

/// 内核点名一项之后，闸门对它的处置。[`classify_peel_target`] 的产物。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PeelTarget {
    /// 剥掉这个节点、上报、再来一轮。
    Peel { id: String, tag: String },
    /// 它是用户**选中**的节点 → 不剥，落终态错误（理由见 [`classify_peel_target`]）。
    Blocked { id: String, tag: String },
    /// 已剥过却又被点名 = 剥了没生效 → 停（推进不变式）。
    Stalled { tag: String },
    /// 下标不对应任何节点 → 停（fail-open）。
    Unattributable,
}

/// 内核点名的下标 → 闸门该拿它怎么办。**纯函数**（不改 `already_peeled`，不碰进程/FS/时钟；
/// 单测直接喂结构体，不需要核也不需要落盘）。
///
/// 三条判据的**顺序是语义的一部分**，不可换：
///
/// 1. **先归因**：连是哪个节点都说不出，后两条无从谈起。
/// 2. **再判选中**：选中节点必须在「剥」之前被拦下 —— 一旦先剥了，`servers` 里就没有它，下一轮
///    `generate_sing_box_config_with_report` 直接返回 `Selected server not found`，用户拿到的又是
///    一句和现场无关的话。
/// 3. **最后判推进**：只有确定「该剥、且能剥」了，才问「上一轮是不是已经剥过它」。
///
/// # 为什么选中节点不静默剥掉换一个
///
/// 剥了就等于替用户改出口。而「实际生效出口 ≠ 选中节点」在本仓是**要专门告警**的一类事故
/// （[`code::EXIT_MISMATCH`]，见其文档：「用户以为走代理、实则明文直连」的唯一告警通道）——
/// 闸门自己去制造那个状态是自相矛盾。故落终态：用户看到的是「哪个节点、内核说了什么」，
/// 比今天那句无从下手的「启动失败」严格更好，且他的出口选择没有被人背着改掉。
pub(super) fn classify_peel_target(
    rejection: &KernelRejection,
    config: &SingBoxConfig,
    tag_to_id: &BTreeMap<String, String>,
    selected_server_id: Option<&str>,
    already_peeled: &BTreeSet<String>,
) -> PeelTarget {
    let Some((id, tag)) = attribute_rejected_node(rejection, config, tag_to_id) else {
        return PeelTarget::Unattributable;
    };
    if selected_server_id == Some(id.as_str()) {
        return PeelTarget::Blocked { id, tag };
    }
    if already_peeled.contains(&id) {
        return PeelTarget::Stalled { tag };
    }
    PeelTarget::Peel { id, tag }
}

/// 把内核点名的「第几项」翻回「哪个节点」。**纯函数**。
///
/// 返回 `None` 的三种情形，调用方一律 fail-open：
/// 1. 下标越界（内核与我方对同一份 JSON 的编号不该错位，真错位了说明前提已失效 —— 此时猜比不猜坏）；
/// 2. 该项是内置出站（`direct` / `block` / `proxy-selector`）—— 它们不在 `id_to_tag` 里，也没有节点可剥；
/// 3. 该项是**由节点派生但不等于节点**的出站，典型是 shadowTLS 后处理造出的外层 `stls-out-<id>`。
///    刻意**不**按 `stls-out-` 前缀反解：那等于把 `outbounds.rs` 的命名约定抄第二份，命名一改这里就
///    悄悄失效（而且是「静默剥错节点」这种最难查的失效），不如老实归到「归因不到」。
fn attribute_rejected_node(
    rejection: &KernelRejection,
    config: &SingBoxConfig,
    tag_to_id: &BTreeMap<String, String>,
) -> Option<(String, String)> {
    let tag = match rejection.array {
        RejectedArray::Outbounds => &config.outbounds.get(rejection.index)?.tag,
        RejectedArray::Endpoints => &config.endpoints.as_ref()?.get(rejection.index)?.tag,
    };
    Some((tag_to_id.get(tag)?.clone(), tag.clone()))
}

/// Missing overrides are normal; other read failures get a redacted bounded warning.
pub(super) fn read_node_dns_decoy_override(
    path: &Path,
    log: fn(polaris_config_engine::user_config::LogLevel, &str),
) -> Option<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            // Do not expose local paths or file contents; missing is the normal default.
            log(
                polaris_config_engine::user_config::LogLevel::Warn,
                &format!(
                    "Node DNS decoy override read failed ({:?}); using built-in prefixes",
                    error.kind()
                ),
            );
            None
        }
    }
}

/// 规则资源目录（`<data>/rule-resource/`）。**目录名的唯一定义点** —— config 生成侧的
/// `rule_resources_path` 与 decoy 覆盖清单都取这里，各写一遍字面量就是第二份真值源。
pub(super) fn rule_resource_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("rule-resource")
}

// ── 曾经的「C9 诊断采集会话」（`diagnosticCapture`）已整体删除 ───────────────────────
//
// 它做的事是：临时把 `config.logLevel` 拉到 `debug`（快照原级别）→ 落盘 → 广播 → 重启运行核，
// 事后还原，外加一条启动期崩溃自愈。**存在的唯一理由**是「想看核的 debug 行就必须让核以 debug 跑」。
//
// 这个前提是错的：核的 `SubscribeLog` 流恒是全级别（喂它的 platform writer 分发不受 `log.level`
// 过滤，见 crate `polaris-singbox-grpc` 的 `subscribe_logs` 文档），级别筛在客户端。接上该流之后
// （[`ProxyRuntime::spawn_core_log_relay`]），把日志页级别拨到 debug 就**立刻**能看到核的 debug 行 ——
// 零磁盘写、零核重启、也就无所谓「还原」与「崩溃自愈」。故整条链（两个 command、三个纯函数、
// `BACKEND_AUTHORITATIVE_KEYS` 特例、备份排除位、前端采集条与按钮）一并撤掉；旧配置里残留的键由
// `polaris_store::migrate::migrate_diagnostic_capture` 还原级别后清除，不留孤儿键。

/// `.srs` 规则集有效性（上游 `isValidSrsFile`，builtin-geo-rulesets.ts:142）：
/// 读头 3 字节判魔数 `SRS`。任何 IO 失败 → false（fail-closed，缺文件时 builder 自行降级）。
pub(super) fn is_valid_srs_file(path: &str) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 3];
    f.read_exact(&mut buf).is_ok() && &buf == b"SRS"
}

/// 随包核**自身是否已把 cronet 静态编入**（与「核旁有没有动态库」互补的另一条证据）。
///
/// 谓词名刻意问「核里有没有」而不是「平台叫什么」：平台串只是当前唯一可得的观测量 —— 打包矩阵
/// 是我们自己定的，每个平台的核用哪套 build tag 是已知事实，故按平台查表即可回答。逐平台取证：
///
/// | 平台 | 核的形态 | cronet | 取证 |
/// |---|---|---|---|
/// | `darwin` | 独立可执行文件（arm64 / x64 两份） | **静态编入** | 二进制 strings：tags 含 `with_naive_outbound`，cronet 符号计数均 1588，体积 73/78MB 远大于走动态库的 linux 70 / win 71MB |
/// | `android` | **进程内 `.so`**（`libbox.aar` 的 `jni/<abi>/libbox.so`） | **静态编入** | 用上游 `cmd/internal/build_libbox` 从 v1.14.0 tag 自建：四 ABI 齐全，`arm64-v8a/libbox.so` strings 命中 `cronet` 1641 / `naive` 245，sharedTags 默认含 `with_naive_outbound` |
/// | `linux` / `win32` | 独立可执行文件 | 走动态库 | 随包 `libcronet.so` / `libcronet.dll`，版本由 `core-manifest.json` 的 `cronetLibrarySha256` 钉 |
///
/// **`cronetLibrarySha256` 不描述 Android 产物**：那条钉的是桌面那份动态库；Android 是第三种形态
/// （静态在 `.so` 里），拿它当 Android 判据只会得到一个恒假的答案。
///
/// [不选 B：`platform == "darwin" || platform == "android"` 直接串在调用处]
/// 两个平台的核形态完全不同（独立可执行 vs 进程内库），压成一串平台串比较，读者无从知道它们
/// 为什么在一起；下一个平台进来时只会继续接 `||`，取证也没地方写。
///
/// [不选 C：从核的形态推断（「进程内库 ⇒ 静态编入」）]
/// 形态与 cronet 编不编进去**没有因果关系** —— linux 的核也是独立可执行文件却走动态库，macOS
/// 同样是独立可执行文件却静态编入。用形态推是伪相关，第一个反例就静默判错。
///
/// iOS: the pinned six-patch source build verifies naive/cronet in device and simulator slices.
/// Its static framework is linked only into the Packet Tunnel extension.
pub(super) fn core_has_builtin_cronet(platform: &str) -> bool {
    matches!(platform, "darwin" | "android" | "ios")
}

/// NaiveProxy 可用性判定（抽纯函数便于单测 + 变异验证）。`generate_deps` 的 `has_cronet` 经此。
///
/// 判的是**「本次要跑的那个核里有没有 cronet」**，两条证据取并集：核旁有动态库（`lib_exists`），
/// 或核自身静态编入（[`core_has_builtin_cronet`]）。
///
/// **为什么不能只看 libcronet 落盘**（两个真机 bug 的同一个根因）：
/// - macOS：核静态编入、盘上没有 `libcronet.dylib` ⇒ `lib_exists=false`。
/// - Android：核是进程内 `.so`，**根本没有核二进制** ⇒ `core_binary_for_start()` 解析失败，
///   `cronet_lib_exists_for_start()` 也恒 false。
///
/// 两者都会让 `has_cronet=false` → `generate.rs` 的 `is_node_usable` 丢弃**全部** naive 节点，
/// 用户看到的是「节点无效」而不是「本构建不含 naive」—— 静默且归因错误。
///
/// `arch` 目前不参与判定（macOS 两架构一致、Android 四 ABI 同一份 aar），保留入参把
/// 「(platform, arch)」两轴显式带进单测矩阵，并为将来若某架构的核回退动态库时收窄留 seam。
pub(super) fn cronet_available(lib_exists: bool, platform: &str, arch: &str) -> bool {
    let _ = arch;
    lib_exists || core_has_builtin_cronet(platform)
}

/// 指定核心旁是否存在本平台的 cronet 动态库（路径纯函数在 `core_paths`，这里仅做 FS 探测）。
pub(super) fn cronet_lib_exists_beside_core(core: &Path, os: &str) -> bool {
    crate::runtime::core_paths::core_sidecar_path_for(core, os).is_some_and(|p| p.is_file())
}

/// 起核重试预算（上游 start-retry-policy.ts `resolveStartRetryBudget`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StartRetryBudget {
    /// retry 次数（总尝试 = max_retries + 1）。
    pub(super) max_retries: u32,
    /// 基础退避（ms）。
    pub(super) delay_ms: u64,
    /// 指数退避 vs 恒定间隔。
    pub(super) exponential_backoff: bool,
}

/// 起核重试预算（移植 上游 `resolveStartRetryBudget`，start-retry-policy.ts:26）。
///
/// system_interface（reverseMesh）节点在 TUN 下建第二张内核 TUN，双 TUN 同时 stop→start 时旧接口内核侧
/// 释放慢 → 起核撞「TUN 初始化未完成」退出（macOS 双 utun 抢占）。默认 2 次+指数退避（~6s）打不过释放 →
/// 放宽为 10 次+恒定 3s（给内核留足异步回收双 utun/适配器的时间）。Windows 禁 System（`mesh_system_
/// supported_on_platform` false）→ reverseMesh 强制 gVisor 不建第二张 TUN、无竞态 → 沿用默认。
pub(super) fn resolve_start_retry_budget(
    is_tun: bool,
    servers: &[ServerConfig],
    platform: &str,
) -> StartRetryBudget {
    let has_system_interface_node = is_tun
        && mesh_system_supported_on_platform(platform)
        && servers.iter().any(mesh_uses_system_interface);
    if has_system_interface_node {
        StartRetryBudget {
            max_retries: 10,
            delay_ms: 3000,
            exponential_backoff: false,
        }
    } else {
        StartRetryBudget {
            max_retries: 2,
            delay_ms: 2000,
            exponential_backoff: true,
        }
    }
}

/// 起核 spawn **launch** 失败是否可重试（移植 上游 retry `shouldRetry` 的 `nonRetryableErrors` 反面，:882）。
///
/// 权限/找不到/enoent/eacces/eperm/配置无效 → 确定性失败，不重试；其余（端口/资源竞态）→ 可重试。
/// 起核期**就绪**失败（Dead/Timeout = CoreStartRetryError 等价）恒可重试、不经本谓词（其文案本不含关键词）。
pub(super) fn is_retryable_start_error(message: &str) -> bool {
    let m = message.to_lowercase();
    const NON_RETRYABLE: &[&str] = &[
        "找不到",
        "权限",
        "permission",
        "enoent",
        "eacces",
        "eperm",
        "配置文件格式错误",
        "invalid config",
    ];
    !NON_RETRYABLE.iter().any(|&p| m.contains(p))
}

/// 外化规则文件原子写（tmp→rename，rename-over 触发 sing-box fswatch 热重载）。
///
/// 复用 store 的 `<base>.<12hex>.tmp` 唯一后缀命名——其形态被 `is_custom_rule_orphan_file` 的 `.tmp` 分支
/// 识别，故起核清扫能回收断电/强杀留下的半写 tmp（对齐 上游 atomicWrite 用 `writeFileAtomic`，:1711）。
///
/// **A-0b 起 tailnet rule-set 文件也走它**（`tailnet_rules` 域的两条腿）：两类文件都是「rename-over
/// 触发 sing-box fswatch 热重载」这一个语义，各写一份原子写就会在 tmp 命名/错误口径上分家。
pub(super) fn atomic_write_custom_rule(path: &Path, content: &str) -> Result<(), String> {
    polaris_store::fs::atomic_write_plan(path, &polaris_store::fs::random_tmp_suffix(), content)
        .execute(&polaris_store::fs::StdFs)
        .map_err(|e| format!("{e:?}"))
}

// ════════════════ 出口自证：「实际生效出口 == 选中节点」的静态对账 ════════════════
//
// **根因**：从「用户选中节点」到「实际出口」之间，此前没有任何一处校验二者相等。起核的成功判据只有
// 「进程起来了 + 管理 API 可连」，不含「流量真的从选中节点出去」。于是 selector 降级、`route.final=direct`、
// mesh 出口回落、渲染端传错 `selectedServerId` —— 多条互不相关的路径，用户看到的都是同一个「已连接」绿灯，
// 实则明文直连。**安全定级**：用户以为流量加密走代理、实则未加密，且无任何信号。
//
// **为什么走静态对账，而不是探针 / 管理 API 查 selector**（两条备选都实测过，均不可行）：
//  1. **复用 `probe_proxy_connectivity`/`probe_through_proxy`**：二者自陈「真机门：需真起核 + 碰网络」，
//     每次探测是一趟**真实外网往返**（`CONNECTIVITY_TIMEOUT_MS` 量级）。挂进起核路径 = 直接给已经偏慢的
//     启动再加一个网络 RTT；且它只能答「通不通」，答不出「从**哪个**节点出去」——对本不变式根本不是判据。
//  2. **查管理 API 的 selector 实际 `selected`**：本仓的核是 sing-box 1.14，**`clash_api` 已移除**
//     （见 `singbox/config.rs` `services` 字段注释），管理面只剩 `daemon.StartedService` gRPC，而该 proto
//     **只有 `SelectOutbound`（写），没有任何读 selector 状态的 RPC**（见 `started_service.proto`）。
//     即「查 selector 实际值」这条路在当前核上**不存在可调的接口**，要走得先给核加 RPC + grpcurl 反射核对。
//
// **本实现取的判据**：核实际启动用的那份 sing-box config 就是出口的**权威真值**——`route.final` 与 selector
// `default` 决定了第一个包从哪出去。把它与用户**落盘**的 `selectedServerId` 对账，即可静态拆穿全部降级路径。
//
// **零启动延迟**：整条链是纯函数 + 一次内存缓存读（`ConfigManager::current()` 命中 RwLock 缓存，不碰磁盘），
// 无 I/O、无网络、无 spawn、无 await —— 耗时在微秒量级，故直接内联在就绪后调用，既不阻塞也不需要超时。
// 这也**强于**任何探针：探针只在探测那一刻采样，静态对账覆盖的是「核启动时装的是什么」这一确定事实。

/// 出口自证判定结果。`Match` 以外的每个变体都对应一条**用户必须知道**的降级路径。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ExitAttestation {
    /// 实际生效出口 == 用户意图（含「用户自己选了直连」「模式语义本就直连」两种放行）。
    Match,
    /// 用户选中真实节点，实际默认出口却是 `direct` —— **明文直连**，最高危。
    SilentDirect { expected_tag: String },
    /// 实际默认出口是**另一个** tag（走错节点）。仍加密，但不是用户选的出口。
    WrongExit {
        expected_tag: String,
        actual_tag: String,
    },
    /// 核实际启动用的选中节点 ≠ 用户落盘意图（渲染端传了陈旧 config 快照）。
    StaleSelection {
        persisted: String,
        started_with: String,
    },
    /// 选中 id 在本次 tag 映射里查无对应（generate 侧本应已拦，留作兜底可见性）。
    UnknownSelection { selected_id: String },
    /// 配置里解不出默认出口（无 `route.final`）→ 无法自证，按「不确定即告警」处理。
    UnresolvedExit { expected_tag: String },
}

impl ExitAttestation {
    /// 用户可见文案。**统一以「流量未按预期走选中节点」开头**——用户要的第一信息是「我不安全」，
    /// 而不是内部 tag 名；tag/id 作为定位细节跟在后面。
    pub(super) fn user_message(&self) -> String {
        match self {
            Self::Match => String::new(),
            Self::SilentDirect { expected_tag } => format!(
                "流量未走选中节点「{expected_tag}」，实际出口为直连（未加密）。请检查该节点配置或重新选择节点。"
            ),
            Self::WrongExit {
                expected_tag,
                actual_tag,
            } => format!("流量未走选中节点「{expected_tag}」，实际出口为「{actual_tag}」。"),
            Self::StaleSelection {
                persisted,
                started_with,
            } => format!(
                "启动用的节点（{started_with}）与当前选中节点（{persisted}）不一致，流量可能未走选中节点。请重新连接。"
            ),
            Self::UnknownSelection { selected_id } => {
                format!("选中节点（{selected_id}）不在本次启动的节点表中，流量可能未走该节点。")
            }
            Self::UnresolvedExit { expected_tag } => {
                format!("无法确认流量是否走选中节点「{expected_tag}」（配置未指定默认出口）。")
            }
        }
    }
}

/// 从**核实际启动的那份** sing-box config 解出「实际默认出口 tag」。
///
/// `route.final` 是第一跳：它要么直接是某个出站 tag，要么指向 selector —— 后者的实际出口是其 `default`
/// 成员（热切换发生前，`default` 就是核启动时选中的那个）。两级都解开才是真正的出口。
fn effective_exit_tag(singbox_config: &SingBoxConfig) -> Option<String> {
    let route = singbox_config.route.as_ref()?;
    let final_tag = if let Some(mode) = singbox_config
        .experimental
        .as_ref()
        .and_then(|x| x.clash_api.as_ref())
        .map(|x| x.default_mode.as_str())
    {
        // Dual-policy configs deliberately use a fail-safe static final. The effective
        // catch-all is the last mode-guarded route rule, not `route.final`.
        route
            .rules
            .iter()
            .rev()
            .find(|rule| {
                rule.clash_mode.as_deref() == Some(mode)
                    && rule.action.as_deref() == Some("route")
                    && rule.outbound.is_some()
            })?
            .outbound
            .as_deref()?
    } else {
        route.final_outbound.as_deref()?
    };
    if final_tag == DIRECT_TAG {
        return Some(DIRECT_TAG.to_string());
    }
    // final 指向 selector → 实际出口 = 它的 default；非 selector（无 default）→ final 自身即出口。
    Some(
        singbox_config
            .outbounds
            .iter()
            .find(|o| o.tag == final_tag)
            .and_then(|o| o.default.clone())
            .unwrap_or_else(|| final_tag.to_string()),
    )
}

/// 出口自证（**纯函数、零 I/O**）：对账「核实际启动的配置解出的出口」与「用户落盘的选中节点」。
///
/// `persisted_selected_id` = 用户**已提交**的意图（`config.json` 的 `selectedServerId`）。之所以以它为准
/// 而非只看 `user_config`：`user_config` 来自渲染端传来的 config 快照，**它本身就可能是错的**（陈旧快照 →
/// 起核按旧值落直连，而 UI 已显示新节点）。落盘值才是用户点过的那一下——`server:switch` 与自动换节点
/// 都是**先 `save_full` 再入核**，故「落盘值 ≠ 起核值」⟺ 渲染端传了陈旧快照，不存在合法的第三种解释。
/// 门② 的前置条件：**地区反向（回国）模式的「→代理」腿真的还在**。
///
/// 纯函数、零 I/O：判据全部取自「核实际启动的这份 config」——本地地区 geo tag（`region_local_geo`，
/// cn = `geosite-cn`/`geoip-cn`）是否仍有 `route.rule_set` 定义。定义在 ⟺ 引用它的规则没被
/// [`apply_rule_set_prune`](polaris_config_engine::builder::helpers::apply_rule_set_prune) 剪掉
/// ⟺ 国内流量确实还会被送去代理。
///
/// **为什么查 rule_set 定义而不是查规则条目**：剪枝是「定义缺失 → 连规则一起剪」，定义是因、规则是果，
/// 查因不会被规则形态的后续改动带偏。越界 region（手改 JSON）→ `region_local_geo` 返 None → 判定不完整
/// → 不放行（fail-safe：判不准就告警，不静默放行）。
pub(super) fn region_reverse_rule_sets_intact(
    user_config: &UserConfig,
    singbox_config: &SingBoxConfig,
) -> bool {
    use polaris_config_engine::user_config::region_local_geo;
    let Some(rr) = user_config.region_routing.as_ref() else {
        return false;
    };
    let Some(local) = region_local_geo(&rr.region) else {
        return false;
    };
    let defined: BTreeSet<&str> = singbox_config
        .route
        .as_ref()
        .and_then(|r| r.rule_set.as_deref())
        .unwrap_or(&[])
        .iter()
        .map(|rs| rs.tag.as_str())
        .collect();
    local
        .geosite
        .iter()
        .chain(local.geoip.iter())
        .all(|t| defined.contains(t.as_str()))
}

/// Block is a routing shape, not a legacy outbound tag. Keep every matcher in
/// the Default comparison so new RouteRule fields cannot silently widen proof.
fn block_route_shape_matches(singbox_config: &SingBoxConfig) -> bool {
    fn references_selected_exit(rule: &RouteRule) -> bool {
        rule.outbound.as_deref() == Some(PROXY_SELECTOR_TAG)
            || rule
                .rules
                .as_ref()
                .is_some_and(|children| children.iter().any(references_selected_exit))
    }

    enum ScopeProof {
        Unconditional,
        Scoped(BTreeSet<String>),
        Unknown,
    }

    fn finite_strings(value: &Value) -> Option<Vec<String>> {
        let mut values = match value {
            Value::String(value) => vec![value.clone()],
            Value::Array(values) => values
                .iter()
                .map(|value| value.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()?,
            _ => return None,
        };
        if values.is_empty()
            || values.len() > 1024
            || values
                .iter()
                .any(|value| value.trim().is_empty() || value.chars().any(char::is_control))
        {
            return None;
        }
        values.sort();
        values.dedup();
        Some(values)
    }

    // An upper bound on covered addresses, not a CIDR evaluator or expansion.
    // IPv6 prefixes beyond /64 round upward by one unit, never to a false proof.
    fn bounded_cidrs(values: &[String]) -> bool {
        let mut covered = [0u128; 2];
        for value in values {
            let (address, prefix) = value
                .split_once('/')
                .map_or((value.as_str(), None), |(address, prefix)| {
                    (address, Some(prefix))
                });
            let Ok(address) = address.parse::<std::net::IpAddr>() else {
                return false;
            };
            let (family, bits, precision) = if address.is_ipv4() {
                (0, 32u32, 32u32)
            } else {
                (1, 128u32, 64u32)
            };
            let prefix = match prefix {
                Some(prefix) => match prefix.parse::<u32>() {
                    Ok(prefix) => prefix,
                    Err(_) => return false,
                },
                None => bits,
            };
            if prefix > bits {
                return false;
            }
            covered[family] += 1u128 << precision.saturating_sub(prefix);
            if covered[family] >= 1u128 << precision {
                return false;
            }
        }
        true
    }

    // This proves only supported positive shapes. Each atom is an entire leaf,
    // not an assumed AND of its fields (domain/address fields may be grouped OR).
    fn prove_scope(node: &Value, depth: usize, remaining: &mut usize) -> ScopeProof {
        if depth > 8 || *remaining == 0 {
            return ScopeProof::Unknown;
        }
        *remaining -= 1;
        let Some(mut fields) = node.as_object().cloned() else {
            return ScopeProof::Unknown;
        };
        let invert = fields
            .remove("invert")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        // Mode alone can cover the whole active branch; it never proves scope.
        fields.remove("clash_mode");
        let kind = fields
            .remove("type")
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default();
        if kind == "logical" {
            let mode = fields
                .remove("mode")
                .and_then(|value| value.as_str().map(str::to_owned));
            let children = fields.remove("rules");
            let Some(children) = children.as_ref().and_then(Value::as_array) else {
                return ScopeProof::Unknown;
            };
            if invert || !fields.is_empty() || children.is_empty() || children.len() > 64 {
                return ScopeProof::Unknown;
            }
            match mode.as_deref() {
                Some("and") => {
                    let mut bounds = BTreeSet::new();
                    let mut unknown = false;
                    for child in children {
                        match prove_scope(child, depth + 1, remaining) {
                            ScopeProof::Scoped(atoms) => bounds.extend(atoms),
                            ScopeProof::Unknown => unknown = true,
                            ScopeProof::Unconditional => {}
                        }
                    }
                    if !bounds.is_empty() {
                        ScopeProof::Scoped(bounds)
                    } else if unknown {
                        ScopeProof::Unknown
                    } else {
                        ScopeProof::Unconditional
                    }
                }
                Some("or") => {
                    let mut common: Option<BTreeSet<String>> = None;
                    for child in children {
                        match prove_scope(child, depth + 1, remaining) {
                            ScopeProof::Unconditional => return ScopeProof::Unconditional,
                            ScopeProof::Unknown => return ScopeProof::Unknown,
                            ScopeProof::Scoped(atoms) => {
                                common = Some(match common {
                                    Some(previous) => {
                                        previous.intersection(&atoms).cloned().collect()
                                    }
                                    None => atoms,
                                });
                            }
                        }
                    }
                    match common {
                        Some(bounds) if !bounds.is_empty() => ScopeProof::Scoped(bounds),
                        _ => ScopeProof::Unknown,
                    }
                }
                _ => ScopeProof::Unknown,
            }
        } else {
            if !kind.is_empty() && kind != "default" {
                return ScopeProof::Unknown;
            }
            // Normalize every current empty collection/Listable or empty scalar
            // matcher; an unknown future field is retained and fails closed.
            fields.retain(|key, value| {
                let known = matches!(
                    key.as_str(),
                    "protocol"
                        | "network"
                        | "rule_set"
                        | "domain"
                        | "domain_suffix"
                        | "domain_keyword"
                        | "domain_regex"
                        | "geosite"
                        | "ip_cidr"
                        | "source_ip_cidr"
                        | "port"
                        | "port_range"
                        | "source_port"
                        | "source_port_range"
                        | "source_mac_address"
                        | "source_hostname"
                        | "process_name"
                        | "process_path"
                        | "package_name"
                        | "process_name_not"
                        | "inbound"
                        | "preferred_by"
                        | "dns_server_address"
                        | "dns_search_domain"
                );
                !known
                    || !(value.is_null()
                        || value.as_array().is_some_and(Vec::is_empty)
                        || value.as_object().is_some_and(serde_json::Map::is_empty)
                        || value.as_str() == Some(""))
            });
            // The pinned engine matches an empty leaf before applying invert.
            if fields.is_empty() {
                return ScopeProof::Unconditional;
            }
            if invert {
                return ScopeProof::Unknown;
            }
            let mut positive = false;
            let mut destination_family = None;
            for (key, value) in &mut fields {
                let family = match key.as_str() {
                    "domain" | "domain_suffix" => Some("names"),
                    "domain_keyword" => Some("keywords"),
                    "ip_cidr" => Some("addresses"),
                    "rule_set" => Some("builtin-set"),
                    _ => None,
                };
                if let Some(family) = family {
                    if destination_family.is_some_and(|previous| previous != family) {
                        return ScopeProof::Unknown;
                    }
                    destination_family = Some(family);
                }
                if matches!(key.as_str(), "port" | "source_port") {
                    let ports = value
                        .as_array()
                        .cloned()
                        .unwrap_or_else(|| vec![value.clone()]);
                    if ports.is_empty()
                        || ports.len() > 1024
                        || ports
                            .iter()
                            .any(|port| !port.as_u64().is_some_and(|port| port <= 65535))
                    {
                        return ScopeProof::Unknown;
                    }
                    positive = true;
                    *value = Value::Array(ports);
                    continue;
                }
                let Some(values) = finite_strings(value) else {
                    return ScopeProof::Unknown;
                };
                let bounded = match key.as_str() {
                    "domain" => values.iter().all(|value| !matches!(value.as_str(), "." | "*")),
                    "domain_suffix" => values.iter().all(|value| value.trim_matches('.').contains('.') && !value.contains('*')),
                    "domain_keyword" => values.iter().all(|value| value.chars().count() >= 2 && !value.contains('*')),
                    "ip_cidr" | "source_ip_cidr" => bounded_cidrs(&values),
                    "rule_set" => values.len() == 1 && (values[0] == polaris_config_engine::user_config::builtin_geo_rulesets::PRIVATE_DOMAIN_DIRECT_TAG || polaris_config_engine::user_config::builtin_geo_rulesets::is_bundled_geo_tag(&values[0])),
                    "protocol" | "inbound" | "process_name" | "process_path" | "package_name" | "source_mac_address" | "source_hostname" => values.iter().all(|value| value != "*"),
                    "network" => {
                        if values.iter().any(|value| !matches!(value.as_str(), "tcp" | "udp" | "icmp")) { return ScopeProof::Unknown; }
                        values.len() == 1
                    }
                    _ => return ScopeProof::Unknown,
                };
                if !bounded && key != "network" {
                    return ScopeProof::Unknown;
                }
                positive |= bounded;
                *value = Value::Array(values.into_iter().map(Value::String).collect());
            }
            if positive {
                ScopeProof::Scoped(BTreeSet::from([Value::Object(fields).to_string()]))
            } else {
                ScopeProof::Unknown
            }
        }
    }

    fn terminates_before_block(rule: &RouteRule) -> bool {
        let terminal_route = rule.action.as_deref() == Some("route")
            || (rule.action.is_none() && rule.outbound.is_some());
        if !terminal_route {
            return false;
        }
        // Action options do not constrain matching. Keep all matcher fields,
        // including future fields, for the explicit bounded proof above.
        let matcher = RouteRule {
            action: None,
            outbound: None,
            server: None,
            no_drop: None,
            sniffer: None,
            rewrite_target: None,
            timeout: None,
            domain_resolver: None,
            override_address: None,
            tls_spoof: None,
            tls_spoof_method: None,
            ..rule.clone()
        };
        let Ok(node) = serde_json::to_value(matcher) else {
            return true;
        };
        let mut remaining = 64;
        !matches!(prove_scope(&node, 0, &mut remaining), ScopeProof::Scoped(_))
    }

    let Some(route) = singbox_config.route.as_ref() else {
        return false;
    };
    if route.final_outbound.as_deref() != Some(DIRECT_TAG) {
        return false;
    }
    let Some((last, preceding)) = route.rules.split_last() else {
        return false;
    };
    let reject = RouteRule {
        action: Some("reject".to_string()),
        // no_drop changes the rejection method, not its matching scope.
        no_drop: last.no_drop,
        ..RouteRule::default()
    };
    last == &reject
        && !route.rules.iter().any(references_selected_exit)
        && !preceding.iter().any(terminates_before_block)
}

pub(super) fn attest_effective_exit(
    user_config: &UserConfig,
    singbox_config: &SingBoxConfig,
    persisted_selected_id: Option<&str>,
) -> ExitAttestation {
    // 门①：用户显式选「全直连」模式 → `final=direct` 是设计语义，不是降级。
    if user_config.proxy_mode == ProxyMode::Direct {
        return ExitAttestation::Match;
    }
    if let Some(intent) = user_config
        .selection_intent
        .as_ref()
        .filter(|intent| intent.mode == "auto")
    {
        // Legacy selectedServerId is only a startup seed for a reference. Attest
        // the generated wrapper, then let native readback prove the actual leaf.
        let expected = polaris_config_engine::user_config::auto_select::wrapper_tag(&intent.target);
        let selected = singbox_config
            .outbounds
            .iter()
            .find(|outbound| outbound.tag == PROXY_SELECTOR_TAG)
            .and_then(|outbound| outbound.default.as_deref());
        if selected != Some(expected.as_str()) {
            return ExitAttestation::UnresolvedExit {
                expected_tag: expected,
            };
        }
        if user_config.proxy_mode == ProxyMode::Smart
            && user_config
                .region_routing
                .as_ref()
                .is_some_and(|r| r.enabled && r.reverse)
            && region_reverse_rule_sets_intact(user_config, singbox_config)
        {
            return ExitAttestation::Match;
        }
        return match effective_exit_tag(singbox_config) {
            Some(actual) if actual == expected => ExitAttestation::Match,
            Some(actual) => ExitAttestation::WrongExit {
                expected_tag: expected,
                actual_tag: actual,
            },
            None => ExitAttestation::UnresolvedExit {
                expected_tag: expected,
            },
        };
    }
    // Block must precede reverse/mesh exemptions, and stale persisted selection
    // must precede its success. Non-block and explicit direct-mode gates retain
    // their existing order and meaning.
    if is_block_selection(user_config.selected_server_id.as_deref()) {
        let started_with = user_config.selected_server_id.as_deref();
        if let Some(persisted) = persisted_selected_id {
            if started_with != Some(persisted) {
                return ExitAttestation::StaleSelection {
                    persisted: persisted.to_string(),
                    started_with: started_with.unwrap_or("<none>").to_string(),
                };
            }
        }
        if block_route_shape_matches(singbox_config) {
            return ExitAttestation::Match;
        }
        return match effective_exit_tag(singbox_config) {
            Some(actual) if actual != BLOCK_TAG => ExitAttestation::WrongExit {
                expected_tag: BLOCK_TAG.to_string(),
                actual_tag: actual,
            },
            _ => ExitAttestation::UnresolvedExit {
                expected_tag: BLOCK_TAG.to_string(),
            },
        };
    }
    // 门②：smart + 地区反向（回国：本地走代理·海外直连）→ `final=direct` 同为设计语义。
    // 这两门不放行就会对**用户自己选的模式**天天误报，告警一旦有假就会被整体无视。
    //
    // **但白名单的是「reverse 且规则集完整」，不是「reverse」**：reverse 下唯一把流量送去代理的就是
    // 本地地区 geo 那两条 rule_set 规则（`geosite-cn`/`geoip-cn`），它们的 rule_set 定义若因本地 `.srs`
    // 缺失被 fail-closed 剪掉，「回国」就已经退化成全量明文直连——那是**真故障**，不是设计语义。
    // 旧粒度把这个故障一并放行，于是真机全量直连时零告警、日志还打「出口自证通过」。
    //
    // ⚠️ **不可达性登记（别照着它设计真机验收）**：这条收紧在**当前生产链路上已构造不出来**。
    // 同一场景下 `builder/route.rs` 的 T2 fail-safe 先一步把 `final` 从 direct 翻成 `proxy-selector`，
    // `effective_exit_tag` 解到 selector 的 `default` = 选中节点 ⇒ 本函数拿到的从来不是 `direct`，
    // 结论恒 `Match`。**曾经**还剩一条能让生产 config 带着 `final=direct` 走到这里的路 —— D4/D7
    // 组网出口回退（`user_exit_tag == "direct"`，T2 明确不改写）—— 但那条路现在由**下方的门③**
    // 提前放行了：它不再落到本条判据上，也不再需要靠「回落成 SilentDirect」被间接观测到。
    // 故：「手删 `<userData>/rules/*.srs` 后起核应出现 `EXIT_MISMATCH`」这类真机门**依旧不可能达成**
    // （现在是零条路径，而非一条误报路径），谁再提出来请先读这段。本收紧与下面三条测试保留的理由
    // 是 defense-in-depth（T2 若被改坏 / 未来新增绕过 T2 的 config 来源时，这里仍是最后一道），
    // **不是**因为它当前会触发。同类登记见 golden_config_snapshot.rs 对偶用例里的 mesh-exit-fallback 边界。
    if user_config.proxy_mode == ProxyMode::Smart
        && user_config
            .region_routing
            .as_ref()
            .is_some_and(|r| r.enabled && r.reverse)
        && region_reverse_rule_sets_intact(user_config, singbox_config)
    {
        return ExitAttestation::Match;
    }
    // 门③：选中的组网节点关外网（D4/D7）→ `builder/route.rs` 把 `user_exit_tag` 整体兜底成
    // `direct`，`final=direct` 同样是**设计语义**，不是「流量未按预期经代理」。
    //
    // 不放行的后果是一条**必然发生**的假警报：兜底态下门①②都不命中 ⇒ `effective_exit_tag` 解到
    // direct ⇒ `SilentDirect` ⇒ `set_nonfatal_error(EXIT_MISMATCH)` ⇒ 用户每次起核都收到
    // toast.warning + 桌面通知。而这正是他自己在节点上关掉「允许访问外网」换来的行为，且起核时
    // `route.rs` 已经用一条 Warn 日志说明过（「外网流量已回退直连」）。
    //
    // 判据**直接复用 route 侧兜底的同一个谓词**，不在这里重写：兜底与放行同真同假，天然单一真源。
    // 2026-09 该谓词从协议字面量白名单换成 `is_mesh_node`（OpenVPN 也进兜底）⇒ 假警报的触发面随之
    // 扩大，本门必须与那次扩面同批落地。
    if polaris_config_engine::builder::route::mesh_selected_exit_falls_back_to_direct(user_config) {
        return ExitAttestation::Match;
    }

    let started_with = user_config.selected_server_id.as_deref();

    // 轴①（渲染端竞态）：起核用的选中节点 ≠ 落盘意图。**必须先判**——此腿下 `user_config` 整体不可信，
    // 再拿它去推「期望 tag」只会得出「配置自洽」的假绿（配置确实自洽，只是自洽于一个错的意图）。
    if let Some(persisted) = persisted_selected_id {
        if started_with != Some(persisted) {
            return ExitAttestation::StaleSelection {
                persisted: persisted.to_string(),
                started_with: started_with.unwrap_or("<none>").to_string(),
            };
        }
    }

    // 轴②：用户选了直连哨兵 → 出口本就该是 direct。
    if is_direct_selection(started_with) {
        return ExitAttestation::Match;
    }
    // 未选中任何节点 → 无可对账的意图（generate 侧另有校验）。
    let Some(selected_id) = started_with else {
        return ExitAttestation::Match;
    };

    // 期望 tag：复用 outbounds/selector 构建用的**同一个** `build_id_to_tag_map`（撞名去重规则一致），
    // 不另写一份——自己算一遍 tag 就等于用一份可能不同的规则去校验，撞名场景必假。
    struct SrvLike<'a>(&'a ServerConfig);
    impl ServerLike for SrvLike<'_> {
        fn id(&self) -> &str {
            &self.0.id
        }
        fn name(&self) -> &str {
            &self.0.name
        }
    }
    let wrappers: Vec<SrvLike> = user_config.servers.iter().map(SrvLike).collect();
    let id_to_tag = build_id_to_tag_map(&wrappers);
    let Some(expected_tag) = id_to_tag.get(selected_id) else {
        return ExitAttestation::UnknownSelection {
            selected_id: selected_id.to_string(),
        };
    };

    match effective_exit_tag(singbox_config) {
        Some(actual) if actual == *expected_tag => ExitAttestation::Match,
        Some(actual) if actual == DIRECT_TAG => ExitAttestation::SilentDirect {
            expected_tag: expected_tag.clone(),
        },
        Some(actual) => ExitAttestation::WrongExit {
            expected_tag: expected_tag.clone(),
            actual_tag: actual,
        },
        None => ExitAttestation::UnresolvedExit {
            expected_tag: expected_tag.clone(),
        },
    }
}

/// 从 config Value 抽 server id 集（差集用）。
pub(super) fn server_ids(config: &Value) -> std::collections::HashSet<String> {
    let mut set = std::collections::HashSet::new();
    if let Some(servers) = config.get("servers").and_then(Value::as_array) {
        for s in servers {
            if let Some(id) = s.get("id").and_then(Value::as_str) {
                set.insert(id.to_string());
            }
        }
    }
    set
}

#[derive(Clone)]
pub(super) struct RuleContentPublication {
    generation: u64,
    name: String,
    content: String,
    acknowledged_instance: Option<i64>,
}
pub(super) trait RuleContentApi: Send + Sync {
    fn status(
        &self,
        tags: Vec<String>,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<
                        polaris_singbox_grpc::daemon::RuleSetStatusResponse,
                        polaris_switch_engine::ManagementError,
                    >,
                > + Send
                + '_,
        >,
    >;
}
impl RuleContentApi for crate::runtime::management_api::GrpcManagementApi {
    fn status(
        &self,
        tags: Vec<String>,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<
                        polaris_singbox_grpc::daemon::RuleSetStatusResponse,
                        polaris_switch_engine::ManagementError,
                    >,
                > + Send
                + '_,
        >,
    > {
        Box::pin(self.rule_set_status(tags))
    }
}
fn single_rule_content_update<'a>(
    previous: &BTreeMap<String, String>,
    expected: &'a BTreeMap<String, String>,
) -> Option<(&'a str, &'a str)> {
    if previous.keys().ne(expected.keys()) {
        return None;
    }
    let mut changed = expected
        .iter()
        .filter(|(name, content)| previous.get(*name) != Some(*content));
    let (name, content) = changed.next()?;
    if changed.next().is_some() {
        return None;
    }
    Some((name.as_str(), content.as_str()))
}
fn custom_rule_file_tag(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".json")?;
    if !stem.starts_with("custom-rule-") || stem.contains('/') || stem.contains('\\') {
        return None;
    }
    Some(stem.replace(".dns", "-dns"))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RuleContentAck {
    Watching(i64),
    ManagedSource { instance: i64, revision: u64 },
}

pub(super) const RULE_CONTENT_ACK_TIMEOUT: Duration = Duration::from_secs(3);

pub(super) enum RuleContentProgress {
    Acknowledged(RuleContentAck),
    Pending { instance: i64, revision: u64 },
    Unavailable,
}

pub(super) async fn wait_rule_content_ack<F, Fut, E>(
    expected: &BTreeMap<String, String>,
    instance: Option<i64>,
    allow_managed_source: bool,
    status: F,
    is_current: impl Fn() -> bool,
) -> Option<RuleContentAck>
where
    F: Fn(Vec<String>) -> Fut,
    Fut: std::future::Future<
        Output = Result<polaris_singbox_grpc::daemon::RuleSetStatusResponse, E>,
    >,
{
    match poll_rule_content_ack(
        expected,
        instance,
        allow_managed_source,
        status,
        is_current,
        Duration::from_millis(50),
    )
    .await
    {
        RuleContentProgress::Acknowledged(receipt) => Some(receipt),
        RuleContentProgress::Pending { instance, revision } => {
            debug_assert!(allow_managed_source && instance != 0 && revision > 0);
            None
        }
        RuleContentProgress::Unavailable => None,
    }
}

pub(super) async fn poll_rule_content_ack<F, Fut, E>(
    expected: &BTreeMap<String, String>,
    mut instance: Option<i64>,
    allow_managed_source: bool,
    status: F,
    is_current: impl Fn() -> bool,
    interval: Duration,
) -> RuleContentProgress
where
    F: Fn(Vec<String>) -> Fut,
    Fut: std::future::Future<
        Output = Result<polaris_singbox_grpc::daemon::RuleSetStatusResponse, E>,
    >,
{
    let tags = expected.keys().cloned().collect::<Vec<_>>();
    let mut managed_revision = None;
    let polled = tokio::time::timeout(RULE_CONTENT_ACK_TIMEOUT, async {
        while is_current() {
            let status = status(tags.clone()).await.ok()?;
            let instance = *instance.get_or_insert(status.instance_started_at_unix_nano);
            if !is_current() || instance == 0 || status.instance_started_at_unix_nano != instance {
                return None;
            }
            if let Some(receipt) =
                rule_content_ack_response(expected, &status, instance, allow_managed_source)
            {
                return Some(receipt);
            }
            managed_revision = allow_managed_source
                .then(|| managed_rule_source_revision(expected, &status))
                .flatten();
            if managed_revision.is_none()
                && status
                    .rule_sets
                    .iter()
                    .any(|set| set.closed || set.watcher_state != "watching")
            {
                return None;
            }
            tokio::time::sleep(interval).await;
        }
        None
    })
    .await;
    match polled {
        Ok(Some(receipt)) => RuleContentProgress::Acknowledged(receipt),
        Err(_) if is_current() => match instance.zip(managed_revision) {
            Some((instance, revision)) => RuleContentProgress::Pending { instance, revision },
            None => RuleContentProgress::Unavailable,
        },
        _ => RuleContentProgress::Unavailable,
    }
}

fn managed_rule_source_revision(
    expected: &BTreeMap<String, String>,
    status: &polaris_singbox_grpc::daemon::RuleSetStatusResponse,
) -> Option<u64> {
    let revision = status.rule_sets.first()?.revision;
    (revision > 0
        && status.rule_sets.len() == expected.len()
        && expected.keys().all(|tag| {
            status.rule_sets.iter().any(|set| {
                set.tag == *tag
                    && set.revision == revision
                    && set.watcher_state == "managed-source"
                    && !set.closed
                    && !set.active_digest.is_empty()
            })
        }))
    .then_some(revision)
}

pub(super) fn rule_content_ack_response(
    expected: &BTreeMap<String, String>,
    status: &polaris_singbox_grpc::daemon::RuleSetStatusResponse,
    instance: i64,
    allow_managed_source: bool,
) -> Option<RuleContentAck> {
    if expected.is_empty() || instance == 0 || status.instance_started_at_unix_nano != instance {
        return None;
    }
    if expected
        .iter()
        .all(|(tag, digest)| rule_content_acknowledged(status, tag, digest, instance))
    {
        return Some(RuleContentAck::Watching(instance));
    }
    if !allow_managed_source || status.rule_sets.len() != expected.len() {
        return None;
    }
    let revision = status.rule_sets.first()?.revision;
    (revision > 0
        && expected.iter().all(|(tag, digest)| {
            !digest.is_empty()
                && status.rule_sets.iter().any(|set| {
                    set.tag == *tag
                        && set.active_digest == *digest
                        && set.revision == revision
                        && set.watcher_state == "managed-source"
                        && !set.closed
                })
        }))
    .then_some(RuleContentAck::ManagedSource { instance, revision })
}

fn rule_content_acknowledged(
    status: &polaris_singbox_grpc::daemon::RuleSetStatusResponse,
    tag: &str,
    digest: &str,
    instance: i64,
) -> bool {
    instance != 0
        && status.instance_started_at_unix_nano == instance
        && status.rule_sets.iter().any(|s| {
            s.tag == tag
                && s.active_digest == digest
                && s.revision > 0
                && !s.closed
                && s.watcher_state == "watching"
        })
}
fn write_startup_config(path: &Path, text: &str, _mode: ProxyModeType) -> Result<(), String> {
    #[cfg(windows)]
    if should_start_via_helper(_mode, Platform::Win)
        && polaris_helper::platform::windows::native_caller::process_is_elevated()
            .map_err(|e| e.to_string())?
    {
        // The Helper checks the file owner as well as the registered directory.
        return polaris_store::fs::durable_atomic_write_with_creator(
            path,
            text,
            &polaris_store::fs::random_tmp_suffix(),
            |tmp| polaris_helper::platform::windows::create_profile_entry(tmp, false),
        )
        .map(|_| ())
        .map_err(|e| e.to_string());
    }
    write_private_runtime_config(path, text)
}

pub(super) fn write_private_runtime_config(path: &Path, text: &str) -> Result<(), String> {
    let parent = path.parent().ok_or("runtime config has no parent")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let metadata = std::fs::symlink_metadata(parent).map_err(|e| e.to_string())?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err("runtime config parent must be a real directory".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
    }
    polaris_store::fs::durable_atomic_write(path, text, &polaris_store::fs::random_tmp_suffix())
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;

/// Only actual generated API services require a credential. Platforms/configurations
/// that omit the service remain valid; internal restarts share this admission check.
fn require_management_api_auth(config: &SingBoxConfig) -> Result<(), StartError> {
    if config
        .services
        .as_deref()
        .unwrap_or_default()
        .iter()
        .any(|service| {
            service.type_field == "api"
                && service
                    .secret
                    .as_deref()
                    .is_none_or(|secret| secret.trim().is_empty())
        })
    {
        return Err(StartError::coded(
            "本地管理 API 缺少密钥，请重试配置加载".to_string(),
            "CONFIG_SECURITY_MAINTENANCE_FAILED",
        ));
    }
    Ok(())
}
