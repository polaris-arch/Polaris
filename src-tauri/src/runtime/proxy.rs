//! 代理运行时：sing-box 进程编排（上游 `ProxyManager` 等价物）。
//!
//! 装配既有 domain crate（本层只做**接线**，状态机/门控逻辑一律不在此重写）：
//! - [`polaris_core_supervisor`]：`TokioSpawner`（真 spawn）+ `LifecycleGate`（起停竞态单飞）
//!   + `wait_for_core_ready`（就绪门）+ `ProcessKiller`（SIGTERM→宽限→SIGKILL）+ `PortAllocator`（端口簿记）。
//! - [`polaris_switch_engine`]：`DebouncedRestart`（去抖重启 timer + 世代守卫，内部复用 LifecycleGate）。
//! - [`polaris_config_engine`]：`generate_sing_box_config`（config 生成）+ `proxy_ports`（端口单一真值）。
//!
//! 状态：运行标志 + sing-box 子进程句柄 + 管理 API 端点。
//! 启动/停止语义对齐 上游 ProxyManager.start/stop。
//!
//! # 管理 API 是 gRPC，不是 clash REST（实测结论）
//!
//! 上游 `ProxyManager.ts:2360` 明载「clash_api 已移除」；1.14 起管理面走 `services:[{type:'api'}]`
//! 的 **h2c gRPC**（daemon.StartedService），由 [`polaris_singbox_grpc`] 客户端消费。本机对真核
//! 实测（取证于 1.14.0-alpha.44，结论按 1.14 带记，非随包版本号）：该端口对 HTTP/1.1 GET 返回 404，对 HTTP/2 prior-knowledge 返回 h2 帧
//! —— 故就绪判据只能是「TCP 可连」（`core-readiness.ts` 原义），不能是「REST 200」。
//!
//! # 端口三轴（勿混）
//! - `mixed_port`：混合入站（HTTP/SOCKS），`local_proxy_port` 解析。
//! - `control_api_port`：历史 clash 控制端口（9090），仅作端口排除项，**核不再监听它**。
//! - `api_port`：1.14 管理 API 实际监听端口，`PortAllocator` 每次 start 动态解析（对齐 上游
//!   `resolveTailscaleApiPort`：排除 control/http/socks/mixed，fallback = control+1）。

#![forbid(unsafe_code)]

pub(crate) mod android_bridge;
pub(crate) mod android_capacity;
#[cfg(any(target_os = "android", test))]
mod android_rule_assets;
// Read-only proof shape for a future Android managed handoff. It cannot release
// legacy custody or publish NoOldCore until every native owner is wired.
#[allow(dead_code)]
mod android_drain;
mod auto_switch;
mod core_binary;
pub(crate) mod native_auto;
mod tls_capabilities;
// `pub(crate)`：`pipe_to_log` 是全 app 唯一一份子进程排空实现，瞬态登录核
// （`runtime::tailscale_login_core`）与测速临时核（`runtime::speedtest`）都用它。
pub(crate) mod core_log;
mod dns_takeover;
mod hot_switch;
mod lan_gateway;
mod lifecycle;
mod login_fallback;
mod management_api;
use management_api::select_local_http_proxy;
pub(crate) use management_api::{ApiReadbackBinding, UpdateProxyTarget};
pub use management_api::{LocalHttpProxy, LocalInbound};
pub(crate) mod coex_observer;
mod mesh_route_report;
mod network_canary;
#[cfg(any(desktop, test))]
mod network_monitor;
mod network_settle;
mod pending_action;
mod pending_changes;
mod prerequisite;
pub(crate) mod runtime_config;
pub(crate) use prerequisite::{
    ActionBinding, ActionRequirement, MainPrerequisiteError, NormalMainAction, ObservedPool,
    ReadyMainTicket, StartupAdmission,
};
// `pub(crate)`：`commands::config` 的排除面预览要用同一份 `platform_tag` /
// `enumerate_own_lan_cidrs` —— 预览若自己另探一次平台或网卡，就成了第二真值源。
pub(crate) mod platform_contracts;
mod process_supervision;
#[cfg(any(target_os = "android", target_os = "ios", test))]
mod quick_connect;
mod recovery;
mod route_replan;
mod rule_names;
mod selector_reconcile;
mod startup;
pub(crate) mod system_takeover;
mod tailnet_rules;
mod third_party_vpn;
mod ts_exit;
mod tunnel_conflict;
mod unlock_refresh;

pub(crate) use core_binary::{
    bundle_resource_candidates, dev_manifest_dir, first_existing_bundle_candidate,
    resolve_core_binary, resolve_core_candidate,
};
// B9 跟随面：`resolve_dashboard_serve_dir` 的**唯一**消费者是 `start_inner`，本批随它进
// `startup.rs`（改走 `super::core_binary::` 直取）⇒ façade 侧再导出零命中。§B.3 把它列进「必须
// 原样保住」的 7 个跨模块自由函数（`commands/misc/dashboard.rs`），但全仓实测该消费点今天不存在
// （见回报「登记缺陷」）⇒ 保留再导出以守住 §B.3 的路径承诺，用 allow 标注它现在没有 crate 内命中。
#[allow(unused_imports)]
pub(crate) use core_binary::resolve_dashboard_serve_dir;
// B9 跟随面：`dns_takeover_enabled` 的生产消费点是 `start_inner` 的起核 DNS 接管闸，随本批进
// `startup.rs`；façade 只剩 `proxy/tests/` 经 `use super::*;` 取用 —— 不 gate 即非测试编译单元的
// `unused_imports`（同 B4 / B7 / B8 的既有形态，下同）。
#[cfg(test)]
use dns_takeover::dns_takeover_enabled;
// B7：`hot_switch` 域搬出后，façade 侧仍在消费的三项——`StagedClassification` 是
// `commands::config` 经 `crate::runtime::proxy::StagedClassification` 取用的公开契约面（§B.3 零
// 调用方改动），`SwitchSnapshot` / `TestPutSink` 是 `ProxyRuntime` 的字段类型（结构体定义按
// §A.5 钉死在 façade）。
use android_bridge::AndroidRequestBirth;
#[cfg(test)]
use hot_switch::TestPutSink;
use hot_switch::{PendingSwitch, SwitchSnapshot};
pub use hot_switch::{StagedClassification, SwitchOutcome};
// B8：`ProxyLifecycleEvent` 是 `ProxyErrorEmitter::emit_lifecycle` 的载荷类型（trait 定义按
// §C 例外② 钉死在 façade），按 §A.3 由 façade `pub use` 再导出。
// B9：同批注释里的 `now_ms` / `sleep_unless_superseded_on` 随 `start_inner` / `wait_ready`
// 进 `startup.rs`，façade 侧已如期下线。
pub use lifecycle::{
    ExpectedCoreStopRequest, ExpectedCoreStopResult, OwnedStopContext, ProxyLifecycleEvent,
};
use login_fallback::LoginFallbackState;
use mesh_route_report::MeshRouteRunEvidence;
use network_settle::NetworkSettleGate;
pub(crate) use pending_action::PendingApplyRequest;
#[cfg(feature = "slint-desktop-host")]
pub use pending_action::{PendingRestartExpectation, PendingRestartState};
pub use pending_changes::PendingChangesSummary;
#[cfg(test)]
use platform_contracts::enumerate_own_lan_cidrs;
use platform_contracts::platform_tag;
#[cfg(target_os = "ios")]
pub(crate) use prerequisite::ColdIosMeasurement;
#[cfg(target_os = "ios")]
pub use prerequisite::IosMeasurementStatus;
pub(crate) use process_supervision::pid_alive;
#[cfg(unix)]
pub(crate) use process_supervision::send_signal;
#[cfg(test)]
use process_supervision::DirectCoreRun;
pub(crate) use process_supervision::DirectCoreSlot;
#[cfg(target_os = "ios")]
pub use process_supervision::IosSystemVpnPhase;
#[cfg(mobile)]
pub(crate) use quick_connect::quick_controls_ready;
#[cfg(target_os = "ios")]
pub(crate) use quick_connect::set_quick_mode_once_launched;
#[cfg(windows)]
pub(crate) use route_replan::ManagedTunAliases;
use route_replan::RuntimeBindingState;
// B7 跟随面：生产消费点随本批搬进 `hot_switch`/`auto_switch`，façade 只剩 `proxy/tests/` 用它
// 构造期望值/输入 —— 不 gate 即非测试编译单元的 `unused_imports`（同 `RoutePrefix` 的既有形态）。
#[cfg(test)]
use route_replan::runtime_binding_roots_covered;
pub use selector_reconcile::ExitSelectionSource;
use selector_reconcile::SelectorReconcileOwner;
// B7 跟随面：同上，仅 `proxy/tests/` 消费。
#[cfg(test)]
use selector_reconcile::SelectorReconcileOutcome;
// B9：`startup` 域搬出后 façade 侧仍在消费的六项——`HelperGateDecision` 是
// `ProxyErrorEmitter::prompt_helper_gate` 的返回类型（trait 定义按 §C 例外② 钉死在 façade），
// 按 §A.3 由 façade `pub use` 再导出；`KernelGateCacheRecord` 是
// `ProxyRuntime` 的字段类型、`load_kernel_gate_cache` / `KERNEL_GATE_CACHE_FILE` / `cronet_available`
// 供仍留在 façade 的 `new` / `core_build_env` 使用（结构体与这 6 个方法按 §A.5 钉死在 façade）。
pub use startup::HelperGateDecision;
use startup::{
    cronet_available, load_kernel_gate_cache, KernelGateCacheRecord, KERNEL_GATE_CACHE_FILE,
};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::Ordering;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize};
use std::sync::{Arc, Mutex, RwLock};
#[cfg(test)]
use std::time::Duration;
use system_takeover::{SystemProxyClearer, SystemProxyTakeover};

use tokio::sync::{Mutex as AsyncMutex, Notify};

// B7 跟随面：同上，仅 `proxy/tests/` 消费。
#[cfg(test)]
use polaris_config_engine::builder::hotswitch::RuleTargetEntry;
// B7 跟随面：同上，仅 `proxy/tests/` 消费。
// 本项的消费者全在 `proxy/tests/startup.rs` 的 `#[cfg(unix)]` 测试里（`generate_and_gate` 本身就是
// `#[cfg(all(test, unix))]`）⇒ 只 gate `test` 会在 win-gnu 腿变成 `unused_imports`。
#[cfg(all(test, unix))]
use polaris_config_engine::builder::build_id_to_tag_map;
#[cfg(test)]
use polaris_config_engine::builder::custom_rule_files::build_custom_rule_files;
#[cfg(test)]
use polaris_config_engine::builder::orchestration::config_generation_norm;
use polaris_config_engine::builder::InvalidNode;
use polaris_config_engine::singbox::InboundUser;
// B7 跟随面：同上，仅 `proxy/tests/` 消费。
#[cfg(test)]
use polaris_config_engine::singbox::SingBoxConfig;
#[cfg(test)]
use polaris_config_engine::user_config::app_config::UserConfig;
use polaris_config_engine::user_config::dns_constants::DIRECT_TAG;
#[cfg(test)]
use polaris_config_engine::user_config::dns_constants::PROXY_SELECTOR_TAG;
#[cfg(test)]
use polaris_config_engine::user_config::proxy_mode::ProxyMode;
#[cfg(test)]
use polaris_config_engine::user_config::server_config::ServerConfig;
use polaris_config_engine::user_config::ProxyModeType;
// B8 跟随面：`LifecycleEndResult` / `LifecycleKind` 的生产消费点（`finish_lifecycle` 等）随本批
// 搬进 `proxy::lifecycle`（它自己 `use` 了这两个），façade 只剩 `proxy/tests/` 经 `use super::*;`
// 取用 —— 不 gate 即非测试编译单元的 `unused_imports`（同 `RoutePrefix` / B4 / B7 的既有形态）。
// `LifecycleEndResult` 未在 crate root 再导出（其兄弟类型 LifecycleGate/LifecycleKind 有）→ 走模块路径。
#[cfg(test)]
use polaris_core_supervisor::lifecycle_gate::LifecycleEndResult;
#[cfg(test)]
use polaris_core_supervisor::LifecycleKind;
// B4：这五个只被 `proxy/tests/` 用作期望值/输入构造器（被测对象 `spawn_crash_monitor` /
// `drive_crash_decision` / `send_signal` 等已随 B4 搬进 `recovery` / `process_supervision`，
// 生产侧本文件不再消费），故降为 cfg(test)——同 `RoutePrefix` 的既有形态。
#[cfg(test)]
use polaris_core_supervisor::{
    AutoRestartOutcome, ChildObservation, CoreReadyOutcome, ExitClassification, KernelRejection,
    RejectedArray, RestartFate, Signal,
};
// 同上：`INVALID_REASON_KERNEL_REJECTED` 只被 `#[cfg(unix)]` 的内核剥除测试消费。
#[cfg(test)]
use polaris_core_supervisor::CrashRecoveryMachine;
use polaris_core_supervisor::LifecycleGate;
#[cfg(all(test, unix))]
use polaris_core_supervisor::INVALID_REASON_KERNEL_REJECTED;
// 双侧搬出跟随面：façade 的最后消费者（TS/核日志 relay）随 B6 搬进 `ts_exit.rs`/`core_log.rs`，
// 仅 `proxy/tests/hot_switch.rs` 经 `use super::*` 仍用这两名；`ReconnectConfig` 已无消费者。
#[cfg(test)]
use polaris_singbox_grpc::{Endpoint, SingBoxApiClient};
use polaris_stats_engine::DiagnosticCounters;
use polaris_stats_engine::RuleIdentity;
use polaris_switch_engine::DebouncedRestart;
// B7 跟随面：同上，仅 `proxy/tests/` 消费。
#[cfg(test)]
use polaris_switch_engine::{ManagementApi, ManagementError};
use serde_json::Value;

use crate::runtime::auto_switch::AutoNodeSwitchedPayload;
// B7 跟随面：同上，仅 `proxy/tests/` 消费。
#[cfg(test)]
use crate::runtime::auto_switch::RuntimeCandidate;
use crate::runtime::config::ConfigManager;
// B7 跟随面：同上，仅 `proxy/tests/` 消费。
#[cfg(test)]
use crate::runtime::config::Decision;
#[cfg(test)]
use crate::runtime::helper::HelperStopOps;
use crate::runtime::helper::{
    HelperActionErrorCode, HelperInstallMode, HelperLinuxResolvedOps, HelperRuntime,
    HelperStatusSnapshot,
};
// B7 跟随面：同上，仅 `proxy/tests/` 消费。
#[cfg(test)]
use crate::runtime::management_api::GroupSelection;
use crate::runtime::mesh::MeshRuntime;
// B7 跟随面：同上，仅 `proxy/tests/` 消费。
#[cfg(test)]
use crate::runtime::node_fingerprints;
// `RoutePrefix` 只被留在本文件的 `runtime_binding_replan_matrix_filters_noise_and_keeps_failover_safe`
// 用作期望值构造器（被测对象 `inferred_binding_replan_needed` 留在 src-tauri），故仍是 cfg(test)。
#[cfg(test)]
use polaris_helper_proto::Platform;
#[cfg(test)]
use polaris_platform_events::NetworkChangeImpact;
#[cfg(test)]
use polaris_platform_events::RoutePrefix;
// `RuntimeBindingPlan` 同理：生产侧的消费点随 `inferred_binding_replan_needed` 一起进了
// `proxy/route_replan.rs`（B5），façade 只剩 `proxy/tests/route_replan.rs` 用它构造期望值，
// 故与上一条同款 cfg(test) 收窄——不 gate 就是非测试编译单元里的 `unused_imports`。
#[cfg(test)]
use polaris_platform_events::RuntimeBindingPlan;

use crate::runtime::tailscale_status::TailscaleStatusEvent;
use crate::runtime::vpn_status::{OpenConnectStatusEvent, OpenVpnStatusEvent};

/// **§15 主核测速探测池槽数 K**（上游 `shared/speed-test.ts PROBE_POOL_SIZE`）。
///
/// 起核时分配 K 个空闲回环端口注入 `probe_pool_ports` → config-engine 据此建 K 个 `probe-in-k`（http 入站）
/// `probe-selector-k`（成员=全量 nodeTags）、`probe-in-k→probe-selector-k` 路由、`dns-probe-exit-k`。
/// 测速时逐节点经 gRPC `select_outbound` 把各槽热切到被测节点、经 `probe-in-k` 端口量 warm-TTFB（同核单会话，
/// 结构性消除 WG/WARP 双会话超时）。**分配失败 → 空池（回退当前活跃出口测速）**，`=0` 为回滚锚点。
///
/// 这是槽位**上限**，起核时定、按平台取值（[`polaris_store::speed_test_slot_cap`]：桌面 64、
/// Android 32、iOS 16）；每轮实际用几个槽由测速侧在上限内另定。
fn probe_pool_size() -> usize {
    polaris_store::speed_test_slot_cap(polaris_helper_proto::Platform::current())
}

/// sing-box 运行态快照（上游 `ProxyStatus` 镜像，序列化字段名与前端一致）。
///
/// 上游 `shared/types/runtime.ts ProxyStatus`：`{ running, pid?, startTime?, uptime?, error?, errorCode? }`。
/// 另携带 mixedPort/clashApiPort（非 上游 ProxyStatus 字段，但 dashboard / 内部端口探测用）。
///
/// # `startTime` 是运行时长的唯一真值，`uptime` 是它的读时投影
///
/// 起核时刻只有后端知道 → `start_time` 由 [`start_inner`](ProxyRuntime::start_inner) 在**就绪后**
/// 落一次（与 `running` 同生共死：`set_error`/`stop` 都经 `..Default::default()` 清回 None）。
/// `uptime` **不存**：存了就会在快照里瞬间过期（快照写于起核那一刻，读可能在几小时后）。
/// 它由 [`status()`](ProxyRuntime::status) **每次读时**从 `start_time` 现算 —— 故存储态恒 `None`，
/// **禁止直接读 `self.status` 里的该字段**，一律经 `status()` 取。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProxyStatus {
    /// 是否运行中。
    pub running: bool,
    /// 桌面端已确认物理默认出口消失。隧道仍在运行，保持可断开。
    #[serde(default, skip_serializing_if = "is_false")]
    pub network_offline: bool,
    /// Runtime-observed TCP default leaf, null when stopped or unverified.
    #[serde(default)]
    pub actual_server_id: Option<String>,
    /// Read-time projection of the shared lifecycle generation for action attribution.
    #[serde(rename = "mainGeneration", default)]
    pub main_generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_stop_context: Option<OwnedStopContext>,
    /// Effective takeover of the ready Core. The saved setting may still be pending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_proxy_mode_type: Option<ProxyModeType>,
    /// **是否有起核腿在飞**（`running:false` 期间也可能正在起核——重试预算内一轮可达数十秒）。
    ///
    /// **读时投影**（同 `uptime`）：存储态恒 `false`，真值是 [`ProxyRuntime::start_inflight`] 计数，
    /// 由 [`status()`](ProxyRuntime::status) 在应答那一刻现算。故 `*status.write() = ProxyStatus{..}`
    /// 的各处赋值不必也不应写它。
    ///
    /// **为什么必须暴露给渲染端**：托盘浮层是独立窗口、不共享主窗 store，只能从本快照得知「此刻正在
    /// 启动」。缺了它，托盘在起核期看到的是 `running:false` ⇒ 点击走 start 分支 ⇒ 在已有起核腿之上
    /// **再叠一次启动**（TrayMenu.tsx 原 :219-236 的缺陷）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub starting: bool,
    /// The public status snapshot projects the Core lifecycle gate, including Stop and Restart.
    #[serde(default, skip_serializing_if = "is_false")]
    pub lifecycle_busy: bool,
    /// Android native dual-mode reload was rejected; the live core remains up,
    /// but the user must reconnect through the app for a fresh API endpoint.
    #[serde(default, skip_serializing_if = "is_false")]
    pub reconnect_required: bool,
    /// Newly discovered peers whose routes need a normal mobile TUN reconnect.
    #[cfg(any(target_os = "android", target_os = "ios"))]
    #[serde(default, skip_serializing_if = "is_false")]
    pub tailnet_reconnect_required: bool,
    /// Changes when mobile mesh source bytes need another report read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_route_source_revision: Option<u64>,
    /// Read-time Android system VPN observation, separate from App-owned readiness.
    #[cfg(target_os = "android")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android_system_vpn: Option<AndroidSystemVpnPhase>,
    /// iOS system session observation, with no host configuration or management readiness.
    #[cfg(target_os = "ios")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ios_system_vpn: Option<IosSystemVpnPhase>,
    /// Read-only eligibility for measurements of a confirmed cold-host session.
    #[cfg(target_os = "ios")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ios_measurement: Option<IosMeasurementStatus>,
    /// sing-box 进程 pid（未运行=0）。
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub pid: u32,
    /// 起核就绪时刻（epoch ms）；未运行 = None。前端「运行时长」的真值源。
    #[serde(rename = "startTime", default, skip_serializing_if = "Option::is_none")]
    pub start_time: Option<u64>,
    /// 已运行秒数 —— `start_time` 的**读时投影**（见结构体文档）。存储态恒 None，勿写。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uptime: Option<u64>,
    /// mixedPort（运行期 HTTP/SOCKS 混合入站；未运行=0）。
    #[serde(rename = "mixedPort", default)]
    pub mixed_port: u16,
    /// 管理 API 端口（sing-box 1.14 `services:[{type:'api'}]` 的 h2c gRPC 监听口；未运行=0）。
    ///
    /// 字段名保留 `clashApiPort` 与前端契约一致（前端仍用此名取 dashboard 端口），但**语义已是
    /// 管理 API 端口**——与 上游 `getTailscaleApiPort()` 同源（:2369），非历史 clash REST 端口。
    #[serde(rename = "clashApiPort", default)]
    pub clash_api_port: u16,
    /// updateInPort（运行期更新链路 update-in socks 入站口；未运行/未分配=0）。
    ///
    /// **C19**：更新链路（App/资源/图标抓取）「经代理」时，流量 pin 到此 loopback socks 口，由 route
    /// 头部按 proxyMode 钉死出站（global/smart→出口 / direct→直连）。消费方经
    /// [`resolve_update_proxy_target`](crate::runtime::http::resolve_update_proxy_target) 决策走此口 vs 直连。
    /// = 上游 `ProxyManager.updateInPort`（allocateProbePorts 产出，UpdateNetwork/icon-protocol 消费）。
    #[serde(rename = "updateInPort", default)]
    pub update_in_port: u16,
    /// Subscription-only SOCKS inbound. Its route resolves through dns-remote,
    /// rejects local address ranges, then pins the reviewed IP to the update exit.
    #[serde(rename = "subscriptionUpdateInPort", default)]
    pub subscription_update_in_port: u16,
    /// 是否经 helper 启动（macOS 提权路径）。
    #[serde(rename = "startedViaHelper", default)]
    pub started_via_helper: bool,
    /// 最近一次错误的诊断消息（启动失败 / 运行期崩溃）。仅供脱敏日志/协议兼容，
    /// **禁止直接展示或用于分类**；用户文案与分类均用 `error_code`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 最近一次错误的结构化码（前端 `ProxyErrorCode`）。与 `error` 同点落值（[`set_error`](ProxyRuntime::set_error)），
    /// 也同点经 `event:proxyError` 推送 —— 快照与事件同源，错过事件的 UI 仍能从状态读到码。
    ///
    /// 值域限于[`code`] 模块的常量：**只用控制流位置能诚实断言的码**（如「起核腿失败」⇒ `STARTUP_FAILED`），
    /// 绝不靠猜 message/退出码反推（本仓尚无核错误分类器，猜=伪造分类）。
    #[serde(rename = "errorCode", default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// Private provenance of a generation-owned terminal write. The public
    /// main_generation is a read-time projection and cannot prove its author.
    #[cfg(all(desktop, feature = "slint-desktop-host"))]
    #[serde(skip)]
    pub(crate) terminal_fault_generation: Option<u64>,
    #[serde(default)]
    pub builtin_rule_tags: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AndroidSystemVpnPhase {
    Starting,
    Ready,
    Closing,
    Unavailable,
}

/// 代理错误码（前端 `ui/src/contracts/types/runtime.ts` 的 `ProxyErrorCode` string enum 子集镜像）。
///
/// **只收录本层能从控制流位置诚实断言的成员**：本仓无「核 stderr / 退出码 → 错误码」分类器，
/// 只收录可由控制流直接证明的分类；未收录的类别需先建立判据，不能靠 message 关键字补全。
pub mod code {
    pub const RUNTIME_APPLY_REJECTED: &str = "RUNTIME_APPLY_REJECTED";
    pub const RUNTIME_SELECTION_REJECTED: &str = "RUNTIME_SELECTION_REJECTED";
    /// This invocation was rejected by Android's permanent process metadata budget.
    pub const ANDROID_NATIVE_LEDGER_CAPACITY_CLOSED: &str = "ANDROID_NATIVE_LEDGER_CAPACITY_CLOSED";
    /// 显式用户态入站策略遇到最终 System endpoint；OS 路径需外部防火墙。
    pub const MESH_INBOUND_SYSTEM_INTERFACE: &str = "MESH_INBOUND_SYSTEM_INTERFACE";
    /// Final generated endpoints request system interfaces without the managed helper runtime.
    #[cfg(any(not(target_os = "android"), test))]
    pub const SYSTEM_INTERFACE_REQUIRES_HELPER: &str = "SYSTEM_INTERFACE_REQUIRES_HELPER";
    /// Android's in-process VPN core cannot own a second endpoint system interface.
    pub const SYSTEM_INTERFACE_UNSUPPORTED: &str = "SYSTEM_INTERFACE_UNSUPPORTED";
    /// 起核腿失败（就绪门判定核已死 / 就绪超时）——「启动失败」轴。
    pub const VISION_TRANSPORT_UNSUPPORTED: &str = "VISION_TRANSPORT_UNSUPPORTED";
    pub const STARTUP_FAILED: &str = "STARTUP_FAILED";
    pub const SPEED_TEST_URL_INVALID: &str = "SPEED_TEST_URL_INVALID";
    pub const NODE_RESOLVER_UNSUPPORTED: &str = "NODE_RESOLVER_UNSUPPORTED";
    #[cfg(target_os = "ios")]
    pub const IOS_SESSION_ACTIVE: &str = "IOS_SESSION_ACTIVE";
    #[cfg(target_os = "ios")]
    pub const IOS_FOREGROUND_REQUIRED: &str = "IOS_FOREGROUND_REQUIRED";
    #[cfg(target_os = "ios")]
    pub const IOS_VPN_PERMISSION_DENIED: &str = "IOS_VPN_PERMISSION_DENIED";
    /// iOS：本进程上一次起核没有证明已退役，后继起核被拒；先断开，仍不行再彻底关闭 App 后重开。
    #[cfg(target_os = "ios")]
    pub const IOS_RETIREMENT_UNKNOWN: &str = "IOS_RETIREMENT_UNKNOWN";
    /// iOS：系统里的 VPN 配置留有未确认完成的上一次操作（`require_idle` 拒绝）；多数可删除该配置后重开 App 解开。
    #[cfg(target_os = "ios")]
    pub const IOS_PREVIOUS_OPERATION_UNCONFIRMED: &str = "IOS_PREVIOUS_OPERATION_UNCONFIRMED";
    #[cfg(target_os = "ios")]
    pub const IOS_STOP_CLEANUP_FAILED: &str = "IOS_STOP_CLEANUP_FAILED";
    #[cfg(target_os = "ios")]
    pub const IOS_LEGACY_RECOVERY_ARMED: &str = "IOS_LEGACY_RECOVERY_ARMED";
    #[cfg(target_os = "ios")]
    pub const IOS_LEGACY_RECOVERY_EXIT_UNPROVEN: &str = "IOS_LEGACY_RECOVERY_EXIT_UNPROVEN";
    #[cfg(target_os = "ios")]
    pub const IOS_LEGACY_RECOVERY_UNAVAILABLE: &str = "IOS_LEGACY_RECOVERY_UNAVAILABLE";
    /// 核**意外**退出且无法自愈（无可用配置重启）——「运行中崩了」轴。
    pub const PROCESS_EXITED: &str = "PROCESS_EXITED";
    /// 崩溃自愈达上限放弃（反复崩溃 / 自愈重启反复失败）——「运行中崩了」轴的终态。
    pub const AUTO_RESTART_FAILED: &str = "AUTO_RESTART_FAILED";
    /// TUN 经提权 helper 起核，但 helper 未安装（起核前置校验拦截）——「权限/环境」轴。控制流位置可
    /// 诚实断言（判定点直接读到 helper 未装），非猜 message；渲染端据此引导去「设置 › Helper」安装。
    ///
    /// 「装着但太旧、起不了核」也落本码（`startup::birth_capability_error_code`）：助手对起核前的
    /// 能力探测明确回了「不认识这条命令」。用户要做的是同一件事（去同一页装 / 升级），重试同样无用。
    pub const HELPER_NOT_INSTALLED: &str = "HELPER_NOT_INSTALLED";
    /// The installed desktop Helper cannot register the selected release Core.
    pub const HELPER_UPGRADE_REQUIRED: &str = "HELPER_UPGRADE_REQUIRED";
    pub const HELPER_USER_REGISTRATION_FAILED: &str = "HELPER_USER_REGISTRATION_FAILED";
    /// **Android**：起核被拒是因为用户没给 VPN 授权（`VpnService.prepare()` 返回非 null）
    /// ——「权限/环境」轴。控制流位置可诚实断言：判定点是 Kotlin 侧起核前的那次 `prepare()`，
    /// 不是猜 message；码经 `invoke.reject(msg, code)` 原样过桥，再经
    /// `android_bridge::map_rejected_code` 的**白名单**落到本常量。
    ///
    /// **为什么不压成 [`STARTUP_FAILED`]**：这是 Android 首次运行最高频的失败路径，而用户的下一步
    /// 动作与「起核失败」完全相反 —— 前者要再次点击连接完成系统授权，后者要去查节点/网络。压成一个码，
    /// 渲染端给出的引导文案就是错的，用户会在网络排查上白花时间。
    pub const VPN_PERMISSION_DENIED: &str = "VPN_PERMISSION_DENIED";
    /// **T3 终态**：上个会话遗留的 **root 孤儿核清不掉**（用户态 EPERM 杀不动，且 helper 不可用/清扫失败）
    /// ——「权限/环境」轴。对齐 上游 `ROOT_ORPHAN_BLOCKED` 语义。
    ///
    /// **为什么必须是一个诚实终态而不是继续起核**：活着的孤儿核一直独占 `cache.db`，此时起任何新核
    /// 都会 `initialize cache-file: timeout` 而失败，且**连切回 systemProxy 模式也起不来**。若在此静默
    /// 放行，用户看到的是一串莫名其妙的启动失败、无从下手；报出本码才能指向真正的动作
    /// （装/修 helper，或手动结束残留 pid）。控制流位置可诚实断言（清扫腿直接观察到
    /// 「杀过了、仍存活、且提权腿不可用」），非猜 message。
    pub const ROOT_ORPHAN_BLOCKED: &str = "ROOT_ORPHAN_BLOCKED";
    /// **A1**：核已就绪，但把 OS 系统代理指向本地 mixed 入站失败（`networksetup`/`gsettings`/`reg` 报错）
    /// ——「流量不经核」轴。控制流位置可诚实断言（`enable_system_proxy` 直接返 `Err`），非猜 message。
    ///
    /// **非终态**：核确在运行，故经 [`set_nonfatal_error`](super::ProxyRuntime::set_nonfatal_error) 落值
    /// （保留 `running/pid/端口`），**绝不**走 `set_error`（那会把活核标成 not-running = 虚报）。
    /// 与前端 `ProxyErrorCode.SYSTEM_PROXY_FAILED` 逐字对齐（已在 `error-handler.ts` 归入 `System` 类）。
    pub const SYSTEM_PROXY_FAILED: &str = "SYSTEM_PROXY_FAILED";
    /// 无法确认系统 DNS 接管或还原。Linux 启动拒绝与运行期降级共用此码，连接状态由生命周期与状态回执确认。
    pub const SYSTEM_DNS_TAKEOVER_FAILED: &str = "SYSTEM_DNS_TAKEOVER_FAILED";
    /// Linux 启动阶段刷新系统 DNS 缓存失败。非终态：保留活核，旧的解析结果可能仍被使用。
    pub const SYSTEM_DNS_CACHE_FLUSH_FAILED: &str = "SYSTEM_DNS_CACHE_FLUSH_FAILED";
    /// **出口自证**：核已就绪，但「实际生效出口」≠「用户选中节点」——「静默直连 / 走错节点」轴。
    ///
    /// 判据是**纯静态**的：拿核实际启动的那份 sing-box config（`route.final` + selector `default`）解出
    /// 实际默认出口，与用户落盘的 `selectedServerId` 对账（见 [`attest_effective_exit`](super::startup::attest_effective_exit)）。
    /// 非终态（核在跑），同走 `set_nonfatal_error`。这是「用户以为走代理、实则明文直连」的唯一告警通道。
    pub const EXIT_MISMATCH: &str = "EXIT_MISMATCH";
    /// The pinned Start/status receipt differs from the selected immutable CoreID.
    /// Runtime version strings are diagnostic and never establish this verdict.
    pub const HELPER_CORE_MISMATCH: &str = "HELPER_CORE_MISMATCH";
    /// Another content id/user or pending native custody occupies the helper.
    pub const HELPER_CORE_OCCUPIED: &str = "HELPER_CORE_OCCUPIED";
    /// The package payload does not match its compiled content identity.
    pub const LAN_GATEWAY_FORWARDING_UNCONFIRMED: &str = "LAN_GATEWAY_FORWARDING_UNCONFIRMED";
    pub const CORE_BUNDLE_MISMATCH: &str = "CORE_BUNDLE_MISMATCH";
    /// The selected content id has not been installed by an administrator.
    pub const HELPER_CORE_ABSENT: &str = "HELPER_CORE_ABSENT";
    pub const HELPER_CORE_REGISTRATION_UNAVAILABLE: &str = "HELPER_CORE_REGISTRATION_UNAVAILABLE";
    /// Installed content failed the protected store's file verification.
    pub const HELPER_CORE_INVALID: &str = "HELPER_CORE_INVALID";
    /// The helper rejected its execution policy independently of storage verification.
    pub const CORE_ADMISSION_EXACT_OBJECT: &str = "CORE_ADMISSION_EXACT_OBJECT";
    pub const CORE_ADMISSION_UNSUPPORTED_CAPABILITY: &str = "CORE_ADMISSION_UNSUPPORTED_CAPABILITY";
    pub const CORE_ADMISSION_LOADER_POLICY: &str = "CORE_ADMISSION_LOADER_POLICY";
    pub const CORE_ADMISSION_BUSY: &str = "CORE_ADMISSION_BUSY";
    pub const CORE_ADMISSION_UNAVAILABLE: &str = "CORE_ADMISSION_UNAVAILABLE";
    /// **随包内核不可执行**：安装包里的内核文件没有可执行权限，应用直起内核前即拒绝。
    ///
    /// 终态（核没起）。单列一个码而不落进 [`STARTUP_FAILED`]：成因是安装包损坏或被改过权限，
    /// 重试无用，要给用户的动作是重新安装；笼统的「启动失败」指不出这一步。
    #[cfg(desktop)]
    pub const CORE_NOT_EXECUTABLE: &str = "CORE_NOT_EXECUTABLE";
    /// **规则资源缺失**：本次生成有 rule_set tag 因本地 `.srs` 缺失/损坏被 fail-closed 剪枝
    /// ——「分流规则整段没了」轴。控制流位置可诚实断言（剪枝点直接交回悬空 tag 清单，见
    /// `RouteConfigOutcome::pruned_rule_set_tags`），非猜 message；**资源齐全时该清单恒空 ⇒ 不发 = 零噪音**。
    ///
    /// 非终态（核确在跑，只是分流退化），同走 `set_nonfatal_error`。渲染端据此引导去「规则资源」页下载。
    pub const RULE_RESOURCES_MISSING: &str = "RULE_RESOURCES_MISSING";
    pub const BUILTIN_RULE_RESOURCES_REPAIR_REQUIRED: &str =
        "BUILTIN_RULE_RESOURCES_REPAIR_REQUIRED";
    /// **网络场景规则未生成**：配置生成时发现无效的 Wi-Fi 场景、不可用的内置 DHCP DNS 解析器
    /// 或无效的 DNS 引用。报告为空时只清除本码。
    ///
    /// 非终态（核确在跑），同走 `set_nonfatal_error`。先例：[`RULE_RESOURCES_MISSING`]。
    pub const NETWORK_PROFILE_RULES_PRUNED: &str = "NETWORK_PROFILE_RULES_PRUNED";
    /// 配置要求绑定的物理网卡在本机不存在或当前未启用。该判据来自起核 / 热切换前的系统接口枚举，
    /// 不依赖解析 sing-box 错误文案。终态起核腿会 fail-closed；运行核热切腿保留旧配置并进入待应用态，
    /// 两者都禁止静默改走其它网卡。
    pub const OUTBOUND_INTERFACE_UNAVAILABLE: &str = "OUTBOUND_INTERFACE_UNAVAILABLE";
    /// **TUN 提权引导被用户取消**：起核汇流点的 helper 引导门弹出后用户选了「取消」——「用户明确
    /// 拒绝」轴。控制流位置可诚实断言（门直接收到 [`HelperGateDecision::Abort`](super::HelperGateDecision)），
    /// 非猜 message。
    ///
    /// **与 [`HELPER_NOT_INSTALLED`] 的分工（别合并）**：后者 = 「没装、也没能装上」→ 用户下一步是
    /// **去装**（可操作引导指向「设置 › Helper」）；本码 = 「用户刚刚亲口说了不装」→ 下一步是**什么都
    /// 不做**，再催一遍等于无视用户的选择。文案与告警等级都不同，合并会把两条相反的指引冲成一条。
    ///
    /// 终态（核未起，走 [`set_error`](super::ProxyRuntime::set_error)）。
    /// [`is_unrecoverable_restart_error`](super::recovery::is_unrecoverable_restart_error) 按**本码本身**判终态
    /// （用户取消不是瞬时故障，崩溃自愈重试它 = 无视用户刚做出的选择）。注意别退回「按码的字面量在
    /// message 里搜关键字」——实际落进错误的是中文文案 [`HELPER_GATE_ABORTED_MSG`](super::HELPER_GATE_ABORTED_MSG)，
    /// 搜 `"helper_gate_aborted"` 恒不命中。
    pub const HELPER_GATE_ABORTED: &str = "HELPER_GATE_ABORTED";
    /// **TUN 出口未夺到**：TUN 模式起核就绪后，post-flight 出口归属判定发现「本应走代理的公网目的」的
    /// 出口接口 grace 内始终未从 baseline 切走（其他 VPN 占着默认路由 / 我方路由装失败）——「假报已连接」轴。
    ///
    /// 控制流位置可诚实断言（[`verify_tun_route_captured`](super::ProxyRuntime::verify_tun_route_captured)
    /// 直接观测到出口自始至终 == baseline），非猜 message。**终态硬闸**（设计 D1）：核已就绪但流量抢不到
    /// 我方 utun，标 connected 是虚报，故 `kill_core` + [`set_error`](super::ProxyRuntime::set_error) 拒绝
    /// 标 running（设计 §4.2 方向①后验；`polaris-tun-conflict-detect-design-2026-07-22.md`）。
    pub const TUN_ROUTE_NOT_CAPTURED: &str = "TUN_ROUTE_NOT_CAPTURED";
    /// **#327 TUN 网卡从未建出来**：TUN@Windows 起核就绪后，逐腿正向验证在整个重试预算内**一次**都没
    /// 枚举到本次配置的 wintun 适配器 —— 「假报已连接」轴的另一半。
    ///
    /// 控制流位置可诚实断言（[`probe_tun_adapter_present`](super::ProxyRuntime::probe_tun_adapter_present)
    /// 经 `GetAdaptersAddresses` 直接枚举到「这张网卡不在」），非猜 message。
    ///
    /// **与 [`TUN_ROUTE_NOT_CAPTURED`] 的分工（别合并）**：那条是「网卡建出来了、但默认路由被别人占着」
    /// → 用户下一步是**断开另一个 VPN**；本码是「网卡压根没建出来」→ 用户下一步是**查 wintun 驱动是否
    /// 被安全软件拦截 / 重启**。判据来源也相反：那条靠路由归属差分（间接，且他方 VPN 一撤就自愈），
    /// 本码靠适配器存在性正向枚举（直接）。合并等于把两条相反的可操作指引冲成一句谁也用不上的话。
    ///
    /// 终态（本腿判失败即 `kill_core` 并计入重试预算，预算耗尽后走
    /// [`set_error`](super::ProxyRuntime::set_error)）。
    pub const TUN_ADAPTER_MISSING: &str = "TUN_ADAPTER_MISSING";
    /// **#332 TUN 地址无法分配**：核自己的 FATAL 行指明失败发生在「给 TUN 网卡装地址」这一步
    /// （地址被残留网卡/他方 VPN 占用，或系统拒绝分配）——「真因不上屏」轴。
    ///
    /// 控制流位置可诚实断言：判据是**核 stderr 的 FATAL 行内容**，经
    /// [`classify_core_fatal_line`](super::core_log::classify_core_fatal_line) 匹配 sing-box/sing-tun 的**源码字面量**
    /// （`configure tun interface` + `set ipv4/ipv6 address` / `add address`），不是猜我方 message 的关键字。
    /// 取证与匹配面（含为什么**不**匹配 errno 文案）见该函数文档。
    ///
    /// **为什么值得一个专属码**：重试预算耗尽后用户此前只看到「sing-box 起核超时/启动期退出」这种
    /// 与现场无关的话，而真正可操作的信息（地址被占了、去断开另一个 VPN 或重启清残留网卡）明明就写在
    /// 核吐出来的那一行里，只是没人读它。
    ///
    /// 终态（核已自行退出，走 [`set_error`](super::ProxyRuntime::set_error)）。
    pub const TUN_ADDRESS_UNAVAILABLE: &str = "TUN_ADDRESS_UNAVAILABLE";
    /// The core's selected library loader failed; this is not a readiness timeout.
    pub const CORE_LIBRARY_LOAD_FAILED: &str = "CORE_LIBRARY_LOAD_FAILED";
}

/// [`code::HELPER_NOT_INSTALLED`] 的用户可见兜底文案（zh）。command 前置拦截与 runtime preflight
/// 共用同一串 → 「点连接」与「托盘/自动连接」两路给出一致提示。渲染端另有 i18n key
/// (`errors.helperNotInstalled*`) 覆写多语，此常量为无 emitter / 极早期失败时的兜底。
///
/// 本码也表示「装着但太旧」（见 [`code::HELPER_NOT_INSTALLED`]），故文案两种情形都要说到，动作
/// 也是两个：安装，或升级。
pub const HELPER_NOT_INSTALLED_MSG: &str =
    "运行当前内核需要 Polaris 提权助手。请到「设置 › 助手」安装或升级后重试。";

/// [`code::HELPER_GATE_ABORTED`] 的用户可见兜底文案（zh）。渲染端另有 i18n key
/// (`errors.helperGateAborted`) 覆写多语，此常量为无 emitter / 极早期失败时的兜底。
pub const HELPER_GATE_ABORTED_MSG: &str = "已取消，本次 TUN 连接未启动。";

/// [`code::TUN_ROUTE_NOT_CAPTURED`] 的用户可见兜底文案（zh）。渲染端另有 i18n key
/// (`errors.tunRouteNotCaptured`) 覆写多语，此常量为无 emitter / 极早期失败时的兜底。
pub const TUN_ROUTE_NOT_CAPTURED_MSG: &str = "检测到其他 VPN 占用默认路由，请先断开后重试。";

/// [`code::TUN_ADAPTER_MISSING`] 的协议兼容诊断（zh）；渲染端只按稳定码取
/// i18n 键 `errors.tunAdapterMissing`，本串只在 Rust 单独出声/旧协议路径上保留。
///
/// 措辞刻意**不**提「其他 VPN」—— 那是 [`TUN_ROUTE_NOT_CAPTURED_MSG`] 的场景。本码的现场是网卡根本没
/// 建出来，最常见成因是 wintun 驱动被安全软件拦/驱动没装上/上一张网卡卡在半释放态。
pub const TUN_ADAPTER_MISSING_MSG: &str =
    "TUN 虚拟网卡未能创建，请检查 wintun 驱动是否被安全软件拦截，或重启系统后重试。";

/// [`code::TUN_ADDRESS_UNAVAILABLE`] 的用户可见兜底文案（zh；渲染端另有 i18n 键
/// `errors.tunAddressUnavailable`）。
///
/// **不逐字转述核的原话**：那一行的尾巴是 OS 的 errno 文案（Windows 上经 `FormatMessage` 出来，
/// 是**系统语言**的 —— 中文系统上是「对象已存在。」），把它拼进面向用户的句子只会得到一句半英半中、
/// 且在不同机器上长得不一样的话。码负责分类、文案负责指路，原始行仍完整落在日志里供导出诊断。
pub const TUN_ADDRESS_UNAVAILABLE_MSG: &str =
    "TUN 虚拟网卡地址无法分配，可能被残留网卡或其他 VPN 占用。请断开其他 VPN，或重启系统后重试。";

/// 起核/重启失败的**类型化错误**：用户可见消息 + 本次失败**自己的**结构化码（[`code`] 常量之一）。
///
/// **为什么必须让错误自带码，而不是让命令层回读 `status().error_code`**（根因）：
/// [`ProxyRuntime::set_error`] 只覆盖一部分失败腿（见其文档「不覆盖的腿及理由」：config 生成 / 写盘 /
/// spawn 前的解析失败一律不经它）。命令层若回读全局状态，拿到的可能是**上一次**失败留下的陈旧码 ——
/// 全局 `error_code` 只有 `stop()` 会清，而「门弹出 → 用户取消」这条路径**根本不经过 stop**。
/// 实际后果：取消后 `HELPER_GATE_ABORTED` 粘在全局，用户装好 helper 再点连接、这次栽在「配置生成失败」
/// 腿上，命令层却把它贴上 `HELPER_GATE_ABORTED` 回给渲染端 → `HomeScreen` 命中「用户取消」分支，弹
/// 中性 info、跳过 `setConnectError`，**真实错误被整条吞掉**。
///
/// 结果与来源在此重新耦合：码随**这一次**的 Err 值一起出栈，不存在「读到别人的码」的物理可能。
/// `code: None` = 本腿没有可诚实断言的分类（不是「忘了填」），命令层照实回落无码错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartError {
    /// 用户可见消息（等价于此前的裸 `String` 错误，`Display`/`Into<String>` 均返回它）。
    pub message: String,
    /// 本次失败的结构化码（[`code`] 模块常量）。`None` = 无可诚实断言的分类。
    pub code: Option<&'static str>,
    /// A rejected admission has not started a replacement. Its caller
    /// must preserve the existing core and its OS proxy state.
    pub(crate) admission_denied: bool,
}

impl StartError {
    /// 带码构造（调用点须与 [`ProxyRuntime::set_error`] 落的码逐字一致：同一次失败对渲染端与对
    /// `event:proxyError` 订阅者必须是同一个分类，两处分叉 = 又一个「结果与来源解耦」）。
    fn coded(message: impl Into<String>, code: &'static str) -> Self {
        Self {
            message: message.into(),
            code: Some(code),
            admission_denied: false,
        }
    }

    fn direct_slot_occupied() -> Self {
        let mut error = Self::coded(
            "direct Child slot is occupied; the previous core still owns custody",
            code::STARTUP_FAILED,
        );
        error.admission_denied = true;
        error
    }

    fn direct_slot_poisoned(error: impl std::fmt::Display) -> Self {
        Self {
            message: format!("direct Child slot lock poisoned: {error}"),
            code: Some(code::STARTUP_FAILED),
            admission_denied: true,
        }
    }

    fn android_global_custody_occupied() -> Self {
        let mut error = Self::coded(
            "Android core request still owns global Start/Stop custody",
            code::STARTUP_FAILED,
        );
        error.admission_denied = true;
        error
    }

    fn android_global_custody_poisoned(error: impl std::fmt::Display) -> Self {
        Self {
            message: format!("Android global core custody lock poisoned: {error}"),
            code: Some(code::STARTUP_FAILED),
            admission_denied: true,
        }
    }
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StartError {}

/// 无码腿的零成本升格：`start_inner` 内既有的 `.map_err(|e| format!(...))?` 经此自动转型，
/// 不必逐条改写（它们本就没有码，`None` 是**诚实**的默认，不是丢信息）。
impl From<String> for StartError {
    fn from(message: String) -> Self {
        Self {
            message,
            code: None,
            admission_denied: false,
        }
    }
}

/// 让 `ApiResponse::err(e)`（`impl Into<String>`）与既有 `format!("{e}")` 调用方零改动继续工作。
impl From<StartError> for String {
    fn from(e: StartError) -> Self {
        e.message
    }
}

/// `event:proxyError` 发射抽象（同 `tailscale_login_core::AuthUrlEmitter` 范式）。
///
/// **为什么是 trait 而非直接持 `AppHandle`**：崩溃自愈跑在后台 task（无 command 上下文、无人 await），
/// 而 `AppHandle` 只在 Tauri `setup` 之后才有 → 运行时必须能「先构造、后接线」。trait 同时让单测能
/// 捕获发射记录断言「这条失败腿真发了事件」——§K7.1 的教训：光测函数、光测失败都不够，要测**组合路径**。
/// **名字为何仍是 `...ErrorEmitter` 而不含后加的两个通道**：接线点在 `lib.rs`
/// （`set_error_emitter(Box::new(AppHandleProxyErrorEmitter{..}))`），改名要动 `lib.rs`——本批次
/// 不碰它。语义上它已是「ProxyRuntime 的事件出口」，重命名留作纯机械的后续项。
pub trait ProxyErrorEmitter: Send + Sync {
    /// 发射一条代理错误事件（payload 对齐前端 `ProxyErrorEvent`）。
    fn emit_proxy_error(&self, message: &str, error_code: &str);

    fn emit_proxy_start_status_changed(&self) {}

    fn emit_proxy_start_failure(&self, message: &str, error_code: &str) {
        self.emit_proxy_error(message, error_code);
    }

    fn emit_builtin_rule_repair_required(&self, message: &str, tags: &[String], _running: bool) {
        if !tags.is_empty() {
            self.emit_proxy_error(message, code::BUILTIN_RULE_RESOURCES_REPAIR_REQUIRED);
        }
    }

    fn emit_runtime_selection_rejected(
        &self,
        selection_intent_generation: u64,
        source: ExitSelectionSource,
    );

    /// 发射启动 gate 剔除的非法节点（payload = `InvalidNodeInfo[]`）。
    ///
    /// **空数组不是「没事发生」**：前端据此清陈旧标灰（上次起核剔了、本次没剔 → 必须让灰掉的节点复原），
    /// 故每次起核都发，调用方不得自行短路空集。
    fn emit_invalid_nodes(&self, nodes: &[InvalidNode]);

    /// 发射「TUN 启动后检测到无 marker 的系统代理残留」提示（payload = `{proxy}`）。
    fn emit_system_proxy_residual(&self, proxy: &str);

    fn emit_helper_core_registered(&self) {}

    /// **A3**：发射一条 Tailscale 端点状态（`event:tailscaleStatus`，逐 endpoint 一条，payload =
    /// 前端 `TailscaleStatusEvent`）。由 STATUS relay 每收一帧对每个在册端点各发一次。
    ///
    /// 未接线（单测 / setup 前）→ relay 侧 `error_emitter.get()` 取不到即静默跳过；本方法只负责「有 emitter
    /// 时怎么发」。之所以复用本 trait（而非新加一个 emitter + lib.rs 接线点）：`AppHandleProxyErrorEmitter`
    /// 已持 `AppHandle`、已在 `lib.rs` setup 期 `set_error_emitter` 一次接线，扩一个方法**无需动 lib.rs**
    /// （本批禁区）；语义上它本就是「ProxyRuntime 的事件出口」（见 trait 头注）。
    fn emit_tailscale_status(&self, event: &TailscaleStatusEvent);

    /// 发射 OpenConnect/OpenVPN 原生端点状态。认证材料仅在事件载荷与提交 RPC 间流转，禁止写日志。
    fn emit_openconnect_status(&self, event: &OpenConnectStatusEvent);
    fn emit_openvpn_status(&self, event: &OpenVpnStatusEvent);

    /// **A4**：发射「组网登录期出口让位」态变（`event:meshLoginFallback`，payload =
    /// `{engaged, serverName?}`）。engage（进入让位）/ disengage（就绪切回 / 关开关 / 停核复位）各发一次。
    ///
    /// 复用本 trait 同 [`emit_tailscale_status`](Self::emit_tailscale_status) 的理由：`AppHandleProxyErrorEmitter` 已持 `AppHandle`、
    /// 已在 `lib.rs` setup 一次接线，扩方法**无需动 lib.rs**（本批禁区）。
    fn emit_mesh_login_fallback(&self, engaged: bool, server_name: Option<&str>);

    /// **C3**：发射「自动换节点成功」通知（`event:autoNodeSwitched`，payload = 前端
    /// `{ reason, newServerName, latency }`）。由自动换节点心跳在 selector 热切并回读自证后发一次。
    ///
    /// 复用本 trait 同 [`emit_tailscale_status`](Self::emit_tailscale_status) / [`emit_mesh_login_fallback`](Self::emit_mesh_login_fallback) 的理由：
    /// `AppHandleProxyErrorEmitter` 已持 `AppHandle`、已在 `lib.rs` setup 一次接线，扩方法**无需动
    /// lib.rs**（本批禁区）；语义上它本就是「ProxyRuntime 的事件出口」（见 trait 头注）。
    fn emit_auto_node_switched(&self, payload: &AutoNodeSwitchedPayload);

    /// 选择状态变了（`event:autoSelectStatus`，载荷与状态命令 `auto_select_status` 的返回同形）。
    fn emit_auto_select_status(&self, status: &serde_json::Value);

    /// 只发“磁盘配置/运行投影需重拉”信号，不再次进入普通 config switch 流水线。用于 selector
    /// 双不自证后的受限对账完成通知；若走普通广播会把 D 中未 Apply 的其它字段夹带入核。
    fn emit_config_changed(&self);

    /// **unlock（核 start/stop 缓存失效）**：核起停即出口隧道换了一次 → 解锁快照必须失效，否则 30min TTL
    /// 内会复用停核前的陈旧解锁快照（对齐 上游 `ProxyManager` start/stop → `unlockService.invalidate()`）。
    ///
    /// 递增 epoch（作废在飞轮）+ 清缓存 + 广播 `EVENT_UNLOCK_INVALIDATED{running,exitBlocked}`。`running`
    /// 带核真态（start=true / stop=false）供渲染端决定「显检测中 vs 复位 idle」。
    ///
    /// 复用本 trait 同 [`emit_tailscale_status`](Self::emit_tailscale_status) / [`emit_auto_node_switched`](Self::emit_auto_node_switched) 的理由：
    /// `AppHandleProxyErrorEmitter` 已持 `AppHandle`、已在 `lib.rs` setup 一次接线，扩方法**无需动
    /// lib.rs**（本批禁区）。`UnlockRuntime` 经 `AppHandle` 的 `State<AppRuntime>` 取（生产接线点，
    /// 单测 emitter 记录参数即可、不触 Tauri）。
    fn invalidate_unlock(&self, running: bool, exit_blocked: bool);

    /// **出口 IP / 延迟自动重探排程**（移植 上游 `IpInfoService` 的事件驱动触发表；上游 **无周期轮询**，
    /// 本腿同样纯事件驱动）。核起停 / 热切 = 出口换了一次 ⇒ 状态栏那格出口 IP、以及它下游的伴测延迟
    /// 都必须重探，否则要么显示上一个出口的陈旧值、要么（冷启动）恒 `—` 直到用户亲手点「网络检测」。
    ///
    /// `running` = 事件语义（起核 / 热切 = true，停核 = false），实现据此决定是否等选路收敛
    /// （上游 `whenSelectorSettled(4000)`）。**与 [`invalidate_unlock`](Self::invalidate_unlock) 同三点触发
    /// 但不合并进它**：那条是「解锁快照作废」，这条是「出口 IP 重探」，两件事的失效语义、下游、延迟策略
    /// 都不同；合成一个方法会让日后任一侧改触发条件时误伤另一侧。
    ///
    /// 复用本 trait 同 [`emit_tailscale_status`](Self::emit_tailscale_status) 等的理由：
    /// `AppHandleProxyErrorEmitter` 已持 `AppHandle`、已在 `lib.rs` setup 一次接线，扩方法**无需动 lib.rs**。
    fn schedule_exit_ip_refresh(&self, running: bool);

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn defer_exit_ip_refresh(&self);

    /// OS 网络变化后的恢复探测：先跑出口探测，成功后再由 command 层按旧快照/能力置信度决定是否补跑
    /// 解锁检测。与起停/热切的普通出口刷新分开，避免所有出口刷新都被误读成「网络恢复」。
    #[cfg(any(desktop, test))]
    fn schedule_network_recovery_refresh(&self);

    /// **R2 出口无效直判终态**（移植 上游 `IpInfoService.markProxyBlocked`）：选中 TS 出口被 API 直判
    /// 无效（未选出口设备 / exit peer 离线 / 在线但未广告出口）时，**不探测**直接把出口 IP 快照落成
    /// 「出口无效」终态并广播 —— 探测在这种形态下必然打空转（重试预算 20s 全耗尽后仍是 null），
    /// 用户看到的是「一直在检测」而不是「出口无效」。
    ///
    /// `reason` = `ui/src/contracts/types/runtime.ts` 的 `ProxyExitBlock` 值域
    /// （`ts-needs-auth` / `ts-no-exit-device` / `ts-exit-device-offline` / `ts-exit-not-advertised`），由
    /// [`ts_exit_block_reason`](ProxyRuntime::ts_exit_block_reason) 从纯谓词 `TsExitWarning` 投影而来（值域单一真值，不在此处重复拼串）。
    ///
    /// **与 [`schedule_exit_ip_refresh`](Self::schedule_exit_ip_refresh) 是同一物理事实的两条互斥出口**：
    /// 出口换了 ⇒ 要么「重探」（出口有效，值待测），要么「落无效终态」（出口已知无效，不必测）。
    /// `exit_ip_wiring_guard` 因此把两者都算作合法的「出口 IP 腿」。
    ///
    /// 复用本 trait 的理由同 [`invalidate_unlock`](Self::invalidate_unlock)（emitter 已持 `AppHandle`，
    /// 扩方法无需动 `lib.rs`）。
    fn mark_exit_blocked(&self, reason: &str);

    /// **R2 待应用差集 PUSH**：发一条差集摘要（`event:proxyPendingChanges`，payload = 前端 `{added, modified}`）。
    /// 由 [`switch_mode_with`](ProxyRuntime::switch_mode_with) 落盘后单点推，前端据此渲染 Home 待应用操作条（「N 项待应用」
    /// +「立即应用」）。契约适配依据见 [`PendingChangesSummary`]。
    ///
    /// 复用本 trait 同 [`emit_auto_node_switched`](Self::emit_auto_node_switched) 等的理由：
    /// `AppHandleProxyErrorEmitter` 已持 `AppHandle`、已在 `lib.rs` setup 一次接线，扩方法**无需动 lib.rs**
    /// （本批禁区）。
    fn emit_pending_changes(&self, summary: &PendingChangesSummary);

    /// **runtime 生命周期结局 PUSH**（`event:proxyLifecycle`，载荷 [`ProxyLifecycleEvent`]）。
    ///
    /// 与 [`emit_pending_changes`](Self::emit_pending_changes) 是**同刻同点的一对**：那条说
    /// 「差集变成什么了」，这条说「核这一次到底起来没起来」。前者判不了后者 —— 起核**失败**时
    /// `startup_snapshot` 同样是 `None`、差集同样为空，拿「差集变空」当成功信号会把失败误报成成功。
    ///
    /// 复用本 trait 的理由同 [`emit_pending_changes`](Self::emit_pending_changes)：
    /// `AppHandleProxyErrorEmitter` 已持 `AppHandle`、已在 `lib.rs` setup 一次接线，扩方法无需动 lib.rs。
    fn emit_lifecycle(&self, event: &ProxyLifecycleEvent);

    fn refresh_dashboard_endpoint(
        &self,
        _confirmed_handoff: Option<Arc<runtime_config::api_handoff::ApiRelayEpoch>>,
    ) {
    }

    fn emit_coex_state(&self, _state: serde_json::Value) {}

    /// **网络场景命中态变更信号**（`event:networkProfileMatchChanged`，**无载荷** `{}`）。
    ///
    /// canary 探针结果变化（起核 / 停核 / 网络变化 / 周期探测翻转）时发；渲染端收到即重拉
    /// `network_profile_resolved_sources`（其 `matched` 字段是真值）。与 [`emit_lifecycle`](Self::emit_lifecycle)
    /// 同一约定：事件是变更信号，payload 不复制易过期的快照。复用本 trait 的理由同上（已持 `AppHandle`，
    /// 扩方法无需动 main.rs）。
    fn emit_network_profile_match_changed(&self);
    #[cfg(any(desktop, test))]
    fn emit_network_availability_changed(&self, available: bool);

    /// **TUN 提权引导门**（移植 上游 `promptHelperGate`，`src/main/index.ts:370-500`）：TUN 起核前
    /// helper 不可用时，**同步**弹一次原生对话框问用户；用户确认 → 在本调用内**就地**执行授权安装
    /// （macOS `SMAppService` / Windows UAC / Linux `pkexec`，各弹一次系统授权框），返回
    /// [`HelperGateDecision::Proceed`] 让起核**原地继续**；用户取消 → [`HelperGateDecision::Abort`]。
    ///
    /// **为什么安装动作在 emitter 内、而不是让 runtime 拿着决策自己去装**：安装要经
    /// `AppRuntime::helper()`，而 runtime 层持有的是 `Arc<HelperRuntime>` —— 两者是同一个实例，
    /// 本可任选。选这里是因为「弹框 → 授权 → 轮询就绪」是**一段不可分割的同步交互**（中途返回
    /// 给异步调用方再回调，会在两次系统弹框之间插入一个可被 lifecycle 抢占的缝）。
    ///
    /// **同步签名**：`blocking_show` 与 `install()`（osascript 可阻塞 30s+）都是阻塞调用，调用方
    /// [`ProxyRuntime::run_helper_gate`] 负责在 `spawn_blocking` 里调它，绝不阻塞 async runtime，
    /// 也绝不在 Tauri 主线程上调（`blocking_show` 在主线程会死锁）。
    ///
    /// 复用本 trait 同 [`emit_tailscale_status`](Self::emit_tailscale_status) 等的理由：
    /// `AppHandleProxyErrorEmitter` 已持 `AppHandle`、已在 `lib.rs` setup 一次接线，扩方法**无需动
    /// lib.rs**（本批禁区）。
    ///
    /// `status` = 弹框时刻的 helper 快照（供文案分流「安装」vs「修复」）。
    fn prompt_helper_gate(&self, status: &HelperStatusSnapshot) -> HelperGateDecision;

    /// **helper「可升级」的温和提示**（TUN 起核汇流点的第二条腿，
    /// [`ProxyRuntime::run_helper_gate`] 调）：helper 已装、能用，但不是随包那一版时，
    /// 弹一次原生框问用户「现在升级还是直接继续」。
    ///
    /// # 为什么**不复用** [`prompt_helper_gate`](Self::prompt_helper_gate)
    ///
    /// 那条的值域里有 [`HelperGateDecision::Abort`]，语义是「**不起核**」；而本腿的既定决策是
    /// **永不阻断** —— 把一个能表达「别起核」的值域接进一条不许阻断的腿，日后任何一次误用都是
    /// 比原缺陷严重得多的回归（原缺陷只是少提示一次，误用是把一次本来能成功的 TUN 启动变成失败）。
    /// 故另起一个只有 bool 的方法：想让它阻断，得先改签名。
    ///
    /// 返回值 = **用户是否选了「升级并继续」**。升级动作本身在实现方内就地完成（理由同
    /// `prompt_helper_gate`：「弹框 → 授权 → 轮询就绪」是一段不可分割的同步交互），
    /// 失败只记日志、**不抛**；调用方无论拿到哪个值都照常继续起核，本返回值只用于日志分流。
    ///
    /// **同步签名**：内含 `blocking_show` 与 `install()`（osascript/UAC/pkexec 可阻塞 30s+），
    /// 调用方负责在 `spawn_blocking` 里调它，绝不在 async worker 或 Tauri 主线程上直调。
    ///
    /// `status` = 弹框时刻的 helper 快照（供日志记录当前 proto / build 身份）。
    fn prompt_helper_upgrade(&self, status: &HelperStatusSnapshot) -> bool;

    /// **B1 隐私模式活态**（`generate_deps` 注入 `GenerateConfigDeps::privacy_mode` 用）。
    ///
    /// # 为什么读它要经 emitter，而不是 `ProxyRuntime` 自己存一份
    ///
    /// 隐私模式的**单一真值**是 `commands::config` 的进程状态机（`PRIVACY_MODE: AtomicBool`，由
    /// `config:setPrivacyMode` 翻转 + emit `EVENT_ENTER/EXIT_PRIVACY_MODE`）。若在 runtime 侧再存一份
    /// 镜像（哪怕靠事件同步），就有了两个真相源 —— 而这条轴的失效方式恰恰是**静默**的：镜像漏更新时
    /// 隐私模式看起来开着、核却继续按用户级别把域名写进 helper stderr，没有任何可见症状。故读取一律
    /// 回到那一份 flag。`AppHandleProxyErrorEmitter` 已持 `AppHandle`（`lib.rs` setup 一次接线，扩方法
    /// **无需动 lib.rs** —— 同 [`invalidate_unlock`](Self::invalidate_unlock) 的既定手法）。
    ///
    /// 未接线（单测 / setup 前极早期）→ 实现方返 `false`：**保守方向正确**——不抬级 = 与本方法接线前
    /// 的行为逐字节一致，绝不会因为「读不到 flag」就误把用户的 debug 日志静默降级掉。
    fn privacy_mode(&self) -> bool;
}

/// 出口 IP 重探的延迟策略（[`ProxyErrorEmitter::schedule_exit_ip_refresh`] 的全部决策，抽成纯函数供单测）。
///
/// - 起核 / 热切（`running=true`）→ 等选路收敛（上游 `whenSelectorSettled(4000)`）：此刻 selector 的 PUT
///   才刚落，出口隧道未必已能跑流量，立刻探会打到旧出口或直接失败。
/// - 停核（`running=false`）→ 出口是**确定性消失**而非切换，没有「收敛」这回事，零延迟直接重探直连出口；
///   白等 4s 只会让状态栏多显示 4s 的陈旧代理出口 IP。
#[must_use]
fn exit_ip_refresh_delay_ms(running: bool) -> u64 {
    if running {
        crate::commands::misc::IPINFO_SETTLE_DELAY_MS
    } else {
        0
    }
}

/// 生产实现：经 [`AppHandle`](tauri::AppHandle) 广播 `event:proxyError`。
pub struct AppHandleProxyErrorEmitter {
    /// Tauri 应用句柄（`setup` 期注入）。
    pub app: tauri::AppHandle,
}

impl ProxyErrorEmitter for AppHandleProxyErrorEmitter {
    fn emit_proxy_start_status_changed(&self) {
        if cfg!(target_os = "linux") {
            crate::events::broadcast(
                &self.app,
                crate::events::channel::EVENT_PROXY_START_STATUS_CHANGED,
                (),
            );
        }
    }

    fn emit_proxy_error(&self, message: &str, error_code: &str) {
        // payload 逐字段对齐前端 `ProxyErrorEvent`：message 必给（兼容旧渲染端），errorCode 结构化分类。
        // errorParams/code/signal/error 不发 —— 本层没有可诚实填充它们的依据，宁缺勿造。
        let mut payload = serde_json::json!({ "message": message, "errorCode": error_code });
        if error_code == code::HELPER_CORE_ABSENT && !startup::helper_gate_interactive() {
            payload["suppressHelperRecovery"] = true.into();
        }
        crate::events::broadcast(
            &self.app,
            crate::events::channel::EVENT_PROXY_ERROR,
            payload,
        );
    }

    fn emit_proxy_start_failure(&self, message: &str, error_code: &str) {
        crate::events::broadcast(
            &self.app,
            crate::events::channel::EVENT_PROXY_ERROR,
            serde_json::json!({
                "message": message, "errorCode": error_code, "startFailed": true,
            }),
        );
    }

    fn emit_builtin_rule_repair_required(&self, message: &str, tags: &[String], running: bool) {
        crate::events::broadcast(
            &self.app,
            crate::events::channel::EVENT_PROXY_ERROR,
            serde_json::json!({
                "message": message, "errorCode": code::BUILTIN_RULE_RESOURCES_REPAIR_REQUIRED,
                "builtinRuleTags": tags, "running": running,
            }),
        );
    }

    fn emit_runtime_selection_rejected(
        &self,
        selection_intent_generation: u64,
        source: ExitSelectionSource,
    ) {
        #[cfg(desktop)]
        if let ExitSelectionSource::NativeMenu { action_key } = source {
            use crate::i18n::{self, key};
            let lang = i18n::app_lang(&self.app);
            crate::app_tray::notify_user(
                &self.app,
                &i18n::t(lang, action_key),
                &i18n::t(lang, key::NATIVE_SWITCH_REJECTED),
            );
            return;
        }
        #[cfg(mobile)]
        let _ = source;
        crate::events::broadcast(
            &self.app,
            crate::events::channel::EVENT_PROXY_ERROR,
            serde_json::json!({
                "message": "runtime exit selection rejected",
                "errorCode": code::RUNTIME_SELECTION_REJECTED,
                "errorParams": { "selectionIntentGeneration": selection_intent_generation },
            }),
        );
    }

    fn emit_invalid_nodes(&self, nodes: &[InvalidNode]) {
        // 直接发数组（前端 `onInvalidNodes` 签名即 `InvalidNodeInfo[]`，不再套一层对象）。
        crate::events::broadcast(
            &self.app,
            crate::events::channel::EVENT_PROXY_INVALID_NODES,
            nodes,
        );
    }

    fn emit_system_proxy_residual(&self, proxy: &str) {
        crate::events::broadcast(
            &self.app,
            crate::events::channel::EVENT_SYSTEM_PROXY_RESIDUAL,
            serde_json::json!({ "proxy": proxy }),
        );
    }

    fn emit_tailscale_status(&self, event: &TailscaleStatusEvent) {
        // 直接发单条事件（前端 `onTailscaleStatus` 签名即 `TailscaleStatusEvent`，serde camelCase 对齐契约）。
        crate::events::broadcast(
            &self.app,
            crate::events::channel::EVENT_TAILSCALE_STATUS,
            event,
        );
    }

    fn emit_openconnect_status(&self, event: &OpenConnectStatusEvent) {
        crate::events::broadcast(
            &self.app,
            crate::events::channel::EVENT_OPENCONNECT_STATUS,
            event,
        );
    }

    fn emit_openvpn_status(&self, event: &OpenVpnStatusEvent) {
        crate::events::broadcast(
            &self.app,
            crate::events::channel::EVENT_OPENVPN_STATUS,
            event,
        );
    }

    fn emit_mesh_login_fallback(&self, engaged: bool, server_name: Option<&str>) {
        // payload 对齐前端 `onMeshLoginFallback` 签名 `{engaged, serverName?}`：serverName 缺省则省略键。
        let mut payload = serde_json::json!({ "engaged": engaged });
        if let Some(name) = server_name {
            payload["serverName"] = serde_json::Value::String(name.to_string());
        }
        crate::events::broadcast(
            &self.app,
            crate::events::channel::EVENT_MESH_LOGIN_FALLBACK,
            payload,
        );
    }

    fn emit_auto_node_switched(&self, payload: &AutoNodeSwitchedPayload) {
        // 自动事务只改了 D.selectedServerId，且已自行完成 R 的热切与回读；这里只发 signal-only 配置
        // 失效通知，让主窗/自绘托盘/原生托盘重拉选中态。不能走普通 broadcast_config_changed：后者
        // 还会把整份 D 送进 switch_mode，可能夹带其它已保存未 Apply 的结构变更触发重启。
        crate::commands::config::emit_config_changed_signal(&self.app);
        // 直接发 payload（前端 `onAutoNodeSwitched` 签名即 `{reason, newServerName, latency}`，
        // serde camelCase 已对齐契约）。
        crate::events::broadcast(
            &self.app,
            crate::events::channel::EVENT_AUTO_NODE_SWITCHED,
            payload,
        );
    }

    fn emit_auto_select_status(&self, status: &serde_json::Value) {
        crate::events::broadcast(
            &self.app,
            crate::events::channel::EVENT_AUTO_SELECT_STATUS,
            status,
        );
    }

    fn emit_config_changed(&self) {
        crate::commands::config::emit_config_changed_signal(&self.app);
    }

    fn invalidate_unlock(&self, running: bool, exit_blocked: bool) {
        use tauri::Manager;
        // `UnlockRuntime` 的失效编排（bump epoch + 清缓存 + 广播）在 `AppRuntime.unlock`；经 `AppHandle` 的
        // managed State 取（manage 之后才有 → `try_state`：setup 前极早期失败取不到即静默跳过，绝不 panic）。
        // 广播出口用 unlock 自己的 `BroadcastSink`（持同一 `AppHandle`），事件键/载荷与 command 层一致。
        if let Some(rt) = self.app.try_state::<crate::runtime::AppRuntime>() {
            let sink = crate::runtime::unlock::BroadcastSink::new(&self.app);
            rt.unlock.invalidate(&sink, running, exit_blocked);
        }
    }

    fn schedule_exit_ip_refresh(&self, running: bool) {
        crate::commands::misc::schedule_ipinfo_refresh(
            &self.app,
            exit_ip_refresh_delay_ms(running),
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn defer_exit_ip_refresh(&self) {
        crate::commands::misc::defer_exit_ip_refresh(&self.app);
    }

    #[cfg(any(desktop, test))]
    fn schedule_network_recovery_refresh(&self) {
        crate::commands::misc::schedule_network_recovery_refresh(&self.app);
    }

    fn mark_exit_blocked(&self, reason: &str) {
        // 上游 `IpInfoService.markProxyBlocked`：不探测、直接落终态 —— 代理出口清空 + `proxyBlocked`
        // 置原因 + `loading:false`（blocked 与 error 互斥语义：blocked = 已知无效、根本没探）。
        //
        // **经 `commands::misc` 的权威缓存写入腿，而不是就地 broadcast**：`EVENT_IP_INFO_UPDATED` 只喂
        // 订阅方（状态栏），而 `ipinfo:get(peek)` 型消费方（托盘浮层 / 窗口重建水合）**不订阅**、只读
        // `IPINFO_CACHE` —— 只广播不写缓存 ⇒ 那两处继续吐上一次探到的（此刻已知无效的）代理出口 IP。
        // 载荷折叠（含 direct 保留、error 删键）与广播都由那一侧单点收口，此处零重复实现。
        crate::commands::misc::mark_ipinfo_proxy_blocked(&self.app, reason);
    }

    fn privacy_mode(&self) -> bool {
        // 直接读单一真值（`commands::config` 的进程状态机），不镜像。只取当前值，不触发
        // `config_get_privacy_mode` 的闲置判定。setup 前该值即初值 false（保守方向）。
        crate::commands::config::PRIVACY_MODE.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn emit_pending_changes(&self, summary: &PendingChangesSummary) {
        // 直接发 payload（前端 `onPendingChanges` 签名即 `{added, modified}`，serde camelCase 已对齐契约）。
        crate::events::broadcast(
            &self.app,
            crate::events::channel::EVENT_PROXY_PENDING_CHANGES,
            summary,
        );
    }

    fn emit_coex_state(&self, state: serde_json::Value) {
        crate::events::emit_to_main(
            &self.app,
            crate::events::channel::EVENT_COEX_RUNTIME_STATE,
            state,
        );
    }

    fn emit_helper_core_registered(&self) {
        crate::events::emit_to_main(
            &self.app,
            crate::events::channel::EVENT_HELPER_CORE_REGISTERED,
            (),
        );
    }

    fn emit_lifecycle(&self, event: &ProxyLifecycleEvent) {
        crate::events::broadcast(
            &self.app,
            crate::events::channel::EVENT_PROXY_LIFECYCLE,
            event,
        );
        // All normal Start consumers receive the same complete-transaction notification.
        if event.phase == "ready" {
            self.refresh_dashboard_endpoint(None);
            crate::events::broadcast(
                &self.app,
                crate::events::channel::EVENT_PROXY_STARTED,
                serde_json::json!({}),
            );
        }
    }

    fn refresh_dashboard_endpoint(
        &self,
        confirmed_handoff: Option<Arc<runtime_config::api_handoff::ApiRelayEpoch>>,
    ) {
        crate::commands::misc::refresh_open_singbox_dashboard(&self.app, confirmed_handoff);
    }

    #[cfg(any(desktop, test))]
    fn emit_network_availability_changed(&self, available: bool) {
        // 窗口可按需创建。没有窗口时 Rust 调度器仍需收到恢复事件。
        use tauri::Emitter;
        let _ = self.app.emit_to(
            tauri::EventTarget::webview_window("main"),
            crate::events::channel::EVENT_NETWORK_AVAILABILITY_CHANGED,
            available,
        );
    }

    fn emit_network_profile_match_changed(&self) {
        crate::events::broadcast(
            &self.app,
            crate::events::channel::EVENT_NETWORK_PROFILE_MATCH_CHANGED,
            serde_json::json!({}),
        );
    }

    fn prompt_helper_gate(&self, status: &HelperStatusSnapshot) -> HelperGateDecision {
        use tauri::Manager;
        use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

        // 上游 `promptHelperGate` 首件事：把主窗拉到前台。门可由**托盘切模式 / 启动自动连接 / 去抖
        // 重启**触发，此时主窗常已收进托盘 —— 不拉前台则原生弹框可能出现在用户看不到的层级，表现为
        // 「点了没反应」（正是本次真机反馈的形态之一）。失败不阻断（无窗口时照样弹应用级模态）。
        if let Some(w) = self.app.get_webview_window("main") {
            let _ = w.show();
            let _ = w.set_focus();
        }

        // 分开说明升级助手、修复和首次安装，授权范围与实际动作一致。
        // **不提供「本次用系统授权启动」**：Polaris 尚无 osascript/UAC/setcap 回退腿，给这个按钮 = 撒谎。
        //
        // 语言从 `config.language` 来（[`crate::i18n::app_lang`]）而**不是**由前端传下来：本门的
        // 发起方包含 `startup_tasks::spawn_auto_connect`（启动 2s 后 Rust 自己调 `proxy_start`）
        // 与托盘原生菜单的 `tray_toggle` —— 两条都没有前端在场，前端手上那份 i18next 递不进来。
        use crate::i18n::{key, t};
        let lang = crate::i18n::app_lang(&self.app);
        let install_mode = if status.installed && status.upgradeable {
            HelperInstallMode::Upgrade
        } else {
            HelperInstallMode::Ordinary
        };
        let (message, detail, confirm) = if install_mode == HelperInstallMode::Upgrade {
            (
                key::NATIVE_HELPER_UPGRADE_TITLE,
                key::NATIVE_HELPER_UPGRADE_BODY,
                key::NATIVE_HELPER_UPGRADE_CONFIRM,
            )
        } else if status.installed {
            (
                key::NATIVE_HELPER_REPAIR_TITLE,
                key::NATIVE_HELPER_REPAIR_BODY,
                key::NATIVE_HELPER_REPAIR_CONFIRM,
            )
        } else {
            (
                key::NATIVE_HELPER_INSTALL_TITLE,
                key::NATIVE_HELPER_INSTALL_BODY,
                key::NATIVE_HELPER_INSTALL_CONFIRM,
            )
        };

        log::info!("TUN 提权引导：已弹出 {message} 确认框，等待用户确认");
        let confirmed = self
            .app
            .dialog()
            .message(t(lang, detail))
            .title(t(lang, message))
            .kind(MessageDialogKind::Info)
            .buttons(MessageDialogButtons::OkCancelCustom(
                t(lang, confirm),
                t(lang, key::NATIVE_CANCEL),
            ))
            .blocking_show();
        if !confirmed {
            log::info!("TUN 提权引导：用户取消 → 本次不起核（HELPER_GATE_ABORTED）");
            return HelperGateDecision::Abort;
        }

        // 就地授权安装（上游 `await helperManager.install().catch(() => {})` —— 失败**不抛**：由调用方
        // 复检 helper 状态统一裁定，装不上就落 HELPER_NOT_INSTALLED，绝不在这里替它决定终态）。
        // The mode presented above also bounds the administrator operation.
        match self.app.try_state::<crate::runtime::AppRuntime>() {
            Some(rt) => {
                let r = rt.helper().install_with_mode(install_mode);
                if r.success {
                    log::info!("TUN 提权引导：已处理安装请求 → 交由起核门复检");
                } else if r.error_code == Some(HelperActionErrorCode::Cancelled) {
                    return HelperGateDecision::Abort;
                } else if r.error_code == Some(HelperActionErrorCode::RegistrationFailed) {
                    return HelperGateDecision::RegistrationFailed;
                } else {
                    log::warn!(
                        "TUN 提权引导：helper 安装未成功（{}）→ 交由起核门复检裁定",
                        r.reason_for_log()
                    );
                }
            }
            // setup 前的极早期（AppRuntime 尚未 manage）：装不了，照样返回 Proceed —— 复检会发现
            // helper 仍未装并落 HELPER_NOT_INSTALLED。此处**不得**返回 Abort：用户明明点了「安装」，
            // 报「用户已取消」是伪造用户意图。
            None => log::warn!("TUN 提权引导：AppRuntime 尚未装配 → 无法安装 helper"),
        }
        HelperGateDecision::Proceed
    }

    fn prompt_helper_upgrade(&self, status: &HelperStatusSnapshot) -> bool {
        use tauri::Manager;
        use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

        // 同 `prompt_helper_gate` 的首件事：先把主窗拉到前台。本腿的发起方同样包含**托盘切模式 /
        // 启动自动连接 / 去抖重启**，此时主窗常已收进托盘 —— 不拉前台则原生弹框可能出现在用户看不到的
        // 层级，表现为「点了没反应」。失败不阻断（无窗口时照样弹应用级模态）。
        if let Some(w) = self.app.get_webview_window("main") {
            let _ = w.show();
            let _ = w.set_focus();
        }
        log::info!(
            "helper 可升级提示：当前 proto {:?} / build {:?}，随包期望 build {}",
            status.version,
            status.helper_build_id,
            status.expected_build_id
        );

        // 文案走 Rust 侧文案表（`crate::i18n`）而**不是**由前端传下来：理由同 `prompt_helper_gate`
        // —— 本门的发起方包含 `startup_tasks::spawn_auto_connect` 与托盘原生菜单的 `tray_toggle`，
        // 两条都没有前端在场，前端手上那份 i18next 递不进来。
        use crate::i18n::{key, t};
        let lang = crate::i18n::app_lang(&self.app);
        let confirmed = self
            .app
            .dialog()
            .message(t(lang, key::NATIVE_HELPER_UPGRADE_BODY))
            .title(t(lang, key::NATIVE_HELPER_UPGRADE_TITLE))
            .kind(MessageDialogKind::Info)
            .buttons(MessageDialogButtons::OkCancelCustom(
                t(lang, key::NATIVE_HELPER_UPGRADE_CONFIRM),
                // 取消键是「直接继续」而**不是**「取消」：本腿不阻断起核，写「取消」会让用户以为
                // 点了就不连接了 —— 按钮文案必须与真实后果一致（见 `NATIVE_HELPER_UPGRADE_SKIP`）。
                t(lang, key::NATIVE_HELPER_UPGRADE_SKIP),
            ))
            .blocking_show();
        if !confirmed {
            log::info!("helper 可升级提示：用户选择直接继续 → 用现有 helper 起核");
            return false;
        }

        // 就地授权升级。**失败不抛、不阻断**：起核照常继续，用户下次仍会在设置页
        // 看到可升级卡片。这与 `prompt_helper_gate` 的未装腿刻意不同 —— 那条装不上就没核可起，
        // 这条装不上还有一个能用的旧 helper。
        match self.app.try_state::<crate::runtime::AppRuntime>() {
            Some(rt) => {
                let r = rt.helper().install_with_mode(HelperInstallMode::Upgrade);
                if r.success {
                    log::info!("Polaris 提权助手版本兼容，继续启动内核");
                } else {
                    log::warn!(
                        "helper 可升级提示：升级未成功（{}）→ 仍用现有 helper 继续起核",
                        r.reason_for_log()
                    );
                }
            }
            // setup 前的极早期（AppRuntime 尚未 manage）：升不了，仍返回 true —— 用户确实选了升级，
            // 谎报成「他选了直接继续」是伪造用户意图（同 `prompt_helper_gate` 的 None 腿）。
            None => log::warn!("helper 可升级提示：AppRuntime 尚未装配 → 无法升级，仍继续起核"),
        }
        true
    }
}

/// serde skip_if 助手：pid=0 时省略（对齐 上游 `pid?`）。
fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

/// `skip_serializing_if` 谓词：false 即省略（`ProxyStatus::starting` 的默认态不占线）。
fn is_false(v: &bool) -> bool {
    !*v
}

/// **核构建环境快照**（[`ProxyRuntime::core_build_env`] 产出，`runtime::speedtest` 的临时核消费）。
///
/// 三项与 [`GenerateConfigDeps`](polaris_config_engine::builder::GenerateConfigDeps) 的同名字段同源：临时核用 config-engine 的**同一批**出站构造函数
/// （`build_proxy_outbound` / `build_wireguard_endpoint`），故必须喂同一套 (platform, arch, cronet)，
/// 否则同一个节点在两个核里被构成不同形状的出站，而测速值却被当作可比。
#[derive(Debug, Clone)]
pub struct CoreBuildEnv {
    /// Node 约定的平台 tag（`darwin` / `win32` / `linux`），见 [`platform_tag`]。
    pub platform: String,
    /// `std::env::consts::ARCH`。
    pub arch: String,
    /// libcronet 是否可用（naive 协议的前置条件；macOS 静态编入 → 恒真）。
    pub has_cronet: bool,
}

/// 测速结果 `binding` 块的静态取材（[`ProxyRuntime::speed_binding_context`] 产出）：全部来自
/// **起核那一刻的生成产物**，不从当前磁盘配置重算。不依赖探针池，池未注入时同样有值。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpeedBindingContext {
    /// 落在 `endpoints[]` 的 tag。
    pub endpoint_tags: std::collections::BTreeSet<String>,
    /// 带前置出站的 tag → 它的 `detour`。
    pub static_detours: BTreeMap<String, String>,
    /// 内核的规则描述 → 用户给规则起的名字。
    pub rule_names: BTreeMap<String, String>,
}

/// **§15**：主核测速探测池目标（[`ProxyRuntime::speed_probe_targets`] 产出，`server_speed_test` 消费）。
///
/// = 上游 `MainCoreProbe` 的 Polaris 最小投影。`pool_ports[k]`（`probe-in-k` 的 http 代理口）与
/// `probe-selector-k`（第 k 槽）1:1；`id_to_tag` 是运行核 `probe-selector-k` 的成员命名空间——`id ∈ id_to_tag`
/// 即「已入运行核池」（`hasTag`），据此分流「可测（逐节点热切）」vs「未入池（notInPool，如实缺席）」。
#[derive(Debug, Clone)]
pub struct SpeedProbeTargets {
    /// K 个 `probe-in-k` 的 http 代理端口（`pool_ports[k] ↔ probe-selector-k`）。
    pub pool_ports: Vec<u16>,
    /// `probe-in-k` 要求的凭据（Android：本次起核的一次性凭据；桌面：`None`）。与端口同源同刻。
    pub auth: Option<InboundUser>,
    /// 运行核 id → outbound tag（`probe-selector-k` 成员）。
    pub id_to_tag: BTreeMap<String, String>,
    /// **起核那一刻**运行核各节点的 **5 维** dirty 判据指纹
    /// （= `SwitchSnapshot::dirty_fingerprints` 的只读投影，**不是**全维的 `SwitchSnapshot::fingerprints`）。
    ///
    /// 供测速侧做 dirty 波前预筛：把当前配置的指纹与本表逐 id 比对，**不等 ⇒ 该节点的连接参数已改、
    /// 而池里那个出口还是旧的**（测它量到的是旧参数出口的 RTT），据此标脏免测。
    ///
    /// ⚠️ **两侧必须是同一个公式**（[`dirty_fingerprint`]，= `commands/speedtest::current_server_fingerprints`
    /// 用的那一个）。收口前这里带出的是全维表、而「新」侧算的是 5 维串 —— 两种串永不相等
    /// ⇒ 凡在快照里的节点一律判 dirty ⇒ **整个波前恒被免测**。现在两侧同源，该失败模式在结构上消失。
    ///
    /// ⚠️ **不可用 `pending_changes()` 的 `modified` 代替**：那条是**全维**判据（回答「核里跑的还是不是
    /// 当前配置」），比 dirty 粗一档 —— 只改了 `name` 的节点该进 `modified`，但它的出口没变、测速值仍准，
    /// 判它 dirty 拒测是白白不测一个本可测的节点。两条判据的包含关系（dirty ⊆ modified）见
    /// [`node_fingerprints`](crate::runtime::node_fingerprints) 模块文档。
    ///
    /// [`dirty_fingerprint`]: crate::runtime::node_fingerprints::dirty_fingerprint
    pub fingerprints: BTreeMap<String, String>,
}

/// 代理运行时（`State`-managed，单实例）。
///
/// 持有 config / helper / mesh 引用（跨运行时协作：启动需读 config + 可能经 helper 提权 + mesh exit route）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ForceRestartSource {
    /// Exact snapshot approved by the restart dialog; never refreshed by later edits.
    Confirmed {
        intent_generation: u64,
        saved_revision: u64,
    },
    /// An explicit Apply or full-config operation owns the snapshot; later selector intents only
    /// update its selected id and must not revoke the authorized full restart.
    Full,
    /// Only the running projection may enter the restarted core. A newer selector intent
    /// supersedes this snapshot unless it refreshes its target and ownership.
    Selected { intent_generation: u64 },
}

#[cfg(target_os = "ios")]
#[derive(Clone)]
enum IosMainOrigin {
    LocalStart(tauri_plugin_polaris_ios::StartSessionCustody),
    Observed(tauri_plugin_polaris_ios::ObservedSessionReceipt),
}

#[cfg(target_os = "ios")]
#[derive(Clone)]
struct IosMainCustody {
    generation: u64,
    origin: IosMainOrigin,
    config_digest: String,
    main_token: Option<crate::runtime::tailscale_login_core::MainBirthToken>,
    runtime_birth: Option<crate::runtime::tailscale_login_core::MainBirthToken>,
    ready: Option<tauri_plugin_polaris_ios::ReadySessionReceipt>,
    stop_target: Option<Arc<tauri_plugin_polaris_ios::StopSessionTarget>>,
    stopped: Option<Arc<tauri_plugin_polaris_ios::StoppedSessionReceipt>>,
    measurement: Option<Arc<prerequisite::ColdIosMeasurement>>,
    observed_read_attempt: prerequisite::ObservedIosReadAttempt,
    observed_log_history_read: bool,
}

#[cfg(target_os = "ios")]
impl IosMainCustody {
    fn runtime_ready(
        &self,
        generation: u64,
    ) -> Option<&tauri_plugin_polaris_ios::ReadySessionReceipt> {
        if self.generation != generation || self.stop_target.is_some() || self.stopped.is_some() {
            return None;
        }
        self.ready
            .as_ref()
            .filter(|ready| ready.has_managed_directory())
    }

    fn has_measurement(&self, proof: &Arc<prerequisite::ColdIosMeasurement>) -> bool {
        self.measurement
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, proof))
    }

    fn live_observed_session(&self) -> Option<&tauri_plugin_polaris_ios::ObservedSessionReceipt> {
        match &self.origin {
            // 接管后（有 ready）按 App 自己的会话处理，不再旁观。
            IosMainOrigin::Observed(session) if self.stopped.is_none() && self.ready.is_none() => {
                Some(session)
            }
            _ => None,
        }
    }

    fn observed(
        generation: u64,
        observed: tauri_plugin_polaris_ios::ObservedSessionReceipt,
    ) -> Self {
        Self {
            generation,
            config_digest: observed.config_digest().to_owned(),
            origin: IosMainOrigin::Observed(observed),
            main_token: None,
            runtime_birth: None,
            ready: None,
            stop_target: None,
            stopped: None,
            measurement: None,
            observed_read_attempt: prerequisite::ObservedIosReadAttempt::default(),
            observed_log_history_read: false,
        }
    }

    fn request_id(&self) -> &str {
        match &self.origin {
            IosMainOrigin::LocalStart(start) => start.request_id(),
            IosMainOrigin::Observed(observed) => observed.request_id(),
        }
    }
    fn allows_successor(&self) -> bool {
        self.main_token.is_none()
            && (self.stopped.is_some()
                || matches!(&self.origin, IosMainOrigin::LocalStart(start)
                if start.no_store_terminal().is_some_and(|receipt| receipt.belongs_to(start))))
    }
    /// NE runs one Polaris session, and its provider reports Ready only after
    /// admission has proven that the previous run retired.
    fn is_replaced_by(&self, session: &tauri_plugin_polaris_ios::TunnelStatus) -> bool {
        session.is_another_ready_run(self.request_id())
            && (self.ready.is_some()
                || self.allows_successor()
                || matches!(self.origin, IosMainOrigin::Observed(_)))
    }
    fn can_yield_to_failed_stop_successor(
        &self,
        session: &tauri_plugin_polaris_ios::TunnelStatus,
    ) -> bool {
        self.main_token.is_none()
            && self.stopped.is_none()
            && matches!((&self.origin, self.stop_target.as_deref()),
                (IosMainOrigin::Observed(observed), Some(target))
                    if observed.can_yield_to_failed_stop_successor(target, session))
    }
    fn same_origin(&self, other: &Self) -> bool {
        self.generation == other.generation
            && self.config_digest == other.config_digest
            && match (&self.origin, &other.origin) {
                (IosMainOrigin::LocalStart(a), IosMainOrigin::LocalStart(b)) => {
                    a.request_id() == b.request_id()
                        && a.native_generation() == b.native_generation()
                }
                (IosMainOrigin::Observed(a), IosMainOrigin::Observed(b)) => {
                    a.request_id() == b.request_id()
                        && a.session_id() == b.session_id()
                        && a.extension_generation() == b.extension_generation()
                }
                _ => false,
            }
    }
}

/// 进程内的单调毫秒（换点冷却、驻留、账本入账共用的时钟）。
pub(crate) fn mono_now_ms() -> u64 {
    lifecycle::monotonic_now_ms()
}

pub struct ProxyRuntime {
    config: Arc<ConfigManager>,
    /// 提权 helper（C6-5 接线）：TUN 模式经它起停 root/SYSTEM 受管核（见 [`should_start_via_helper`](startup::should_start_via_helper)）。
    helper: Arc<HelperRuntime>,
    /// Mesh state and macOS scoped exit routes.
    mesh: Arc<MeshRuntime>,
    /// Keep the physical writer for this Core generation and any cleanup debt.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    scoped_exit: AsyncMutex<Option<mesh_route_report::ScopedExitAttempt>>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    scoped_exit_unconfirmed: Mutex<Option<u64>>,
    status: RwLock<ProxyStatus>,
    builtin_rule_repairs: RwLock<Vec<String>>,
    /// 运行核启动时的配置快照（待应用差集基准，上游 ProxyManager.startupSnapshot）。
    startup_snapshot: RwLock<Option<Value>>,
    /// Only the current normal Start completion and its committed evidence. LifecycleGate owns generations.
    normal_start: Mutex<prerequisite::NormalStarts>,
    ready_main: RwLock<Option<Arc<prerequisite::ReadyMainCore>>>,
    #[cfg(target_os = "ios")]
    ios_ready_session: RwLock<Option<IosMainCustody>>,
    /// Serializes control channel recovery across its wake sources.
    #[cfg(target_os = "ios")]
    ios_api_recovery: AsyncMutex<()>,
    /// 生命周期单飞守卫（core-supervisor 既有状态机；起停竞态/世代/pending 全在其中）。
    gate: Arc<LifecycleGate>,
    /// Nonrecoverable authority for this runtime's reserved direct stops.
    stop_domain: Arc<crate::runtime::config::StopRuntimeDomain>,
    /// **世代变更唤醒边沿**（起核腿的取消信号）。
    ///
    /// **不是第二个真值源**：谁当权仍然只看 `gate.generation()`，本 [`Notify`] 只负责把「世代已变」
    /// 这一事实**立刻推醒**正在 sleep 的起核腿。没有它，让位检查点只在**迭代边界**生效：用户点停止时
    /// 若本腿正卡在退避 sleep（2s/4s）里，取消要静默等睡满才被发现 —— 真机上「点连接锁死 UI ≈35s、
    /// 启动卡死阶段无法关闭启动过程」的后半截成因。
    ///
    /// [`notify_waiters`](Notify::notify_waiters) **不留 permit**（无等待者时通知即丢），故所有等待点
    /// 一律「注册 → 复查世代 → select」三步（见 [`sleep_unless_superseded_on`](lifecycle::sleep_unless_superseded_on)），靠复查覆盖注册前的
    /// bump、靠注册覆盖复查后的 bump，两侧夹住不漏边沿。唯一发信点是
    /// [`bump_generation`](Self::bump_generation)，与世代同点落值 ⇒ 信号与真值不会分叉。
    gen_changed: Arc<Notify>,
    /// 在飞起核腿计数（[`ProxyStatus::starting`] 的读时投影源）。
    ///
    /// 由 [`start`](Self::start) 全程持有（含 `?` 早退——`lifecycle::InflightGuard` 的 `Drop` 兜底），故覆盖
    /// 「stale 清扫 → 提权门 → config 生成 → spawn → 就绪等待 → 重试退避」整条起核腿，而不只是
    /// spawn 之后那一段。计数而非布尔：崩溃自愈/去抖重启也直调 `start`，可与用户发起的腿重叠。
    start_inflight: Arc<AtomicU32>,
    /// Desktop exit admission; lock order crash→admission→Child. Permanent per session.
    desktop_shutdown: Mutex<bool>,
    /// 后台网络任务的起核稳定门：覆盖整个 start，并在 TUN 成功后延续到 selector 校正与单次连接
    /// flush 结束。订阅自动更新复用它，避免自身请求被 post-start flush（快照逐条 `CloseConnection`）误杀。
    network_settle: Arc<NetworkSettleGate>,
    /// 去抖重启调度器（switch-engine 既有 timer + 世代守卫，内部复用同一 `gate`）。
    debounced: DebouncedRestart,
    /// Desktop 直起 Child 的 Empty/Running/Stopping custody。Stopping 保留真实句柄，
    /// 不能被下一次启动覆盖；就绪门的同步 `is_alive` 只观察 Running，guard 绝不跨 await。
    child: Arc<Mutex<DirectCoreSlot>>,
    /// Android has no Child/PID; its TS birth stays here while a bridge request
    /// can outlive the async waiter. An unknown request must retain custody.
    android_main_token: Mutex<Option<AndroidGlobalCustody>>,
    /// spawn 出的 pid（child 被 stop 取走后仍可用于日志/诊断；helper 起核时 = daemon 报告的受管核 pid）。
    pid: Arc<Mutex<Option<u32>>>,
    /// **C6-5**：当前运行核是否经 helper 提权起（TUN 路由）。运行期内部真值源（≠ 面向前端的
    /// `ProxyStatus.started_via_helper`，后者仅就绪成功后落）——驱动 [`kill_core`](Self::kill_core) 走
    /// helper stop（child 恒 None）+ 崩溃监测/就绪门改用 pid 探活（helper 核无本地 [`tokio::process::Child`] 句柄）。
    /// 起核提交时置、停核/直起时清。
    core_via_helper: Arc<AtomicBool>,
    /// H-1 强制重启专用配置快照（`(id, config, source)`）。
    ///
    /// **不可用 currentConfig 替代**：in-flight start 腿会覆盖 currentConfig，drain 必须读本字段
    /// 才能重启到 apply 当时那份 cfg（上游 `pendingForceRestartConfig`，:1729-1730）。
    pending_force_restart: RwLock<Option<(u64, Value, ForceRestartSource)>>,
    /// force-restart 快照 id 发号器（LifecycleGate 只存不透明 id，载荷由本层关联）。
    force_restart_seq: AtomicU64,
    /// 最后**已应用**到运行核的配置（上游 `ProxyManager.currentConfig`）。
    ///
    /// **不可用 `startup_snapshot` 替代**：后者是起核时的快照（待应用差集基准，热切/defer 腿不刷）；
    /// 本字段被热切/no-op/defer 三条非结构腿逐次对账 → 是 `plan_hot_switch` 的 `old` 入参真值。
    /// 也**不可用 `config.current()` 替代**：那是磁盘上的**新**配置（switchMode 的 `new` 入参）。
    current_config: RwLock<Option<Value>>,
    /// 起核时刻的热切换基准（id→tag / rule-sel / 节点指纹）。None = 核未起或快照不可信 → 全部退回重启。
    switch_snapshot: RwLock<Option<SwitchSnapshot>>,
    /// lifecycle 在飞时暂存的 switchMode 配置（上游 `pendingSwitchConfig`，:1753）。
    /// id 与 `LifecycleGate::set_switch_pending` 对齐，排空时按 id 认领。
    ///
    /// **`defer_restart` 必须跟着一起暂存**：它是「本次落盘由谁触发」的意图，不是配置内容的一部分。
    /// 它来自显式「应用」之前的那次落盘，重启由随后的「应用」负责。若排空重放时丢掉它，
    /// 核重启窗口内的这次落盘会在几秒后自己再排一次重启，与「应用」的重启重复，且现象是延迟的、极难归因。
    pending_switch: RwLock<Option<(u64, PendingSwitch)>>,
    /// switch 快照 id 发号器（与 force_restart_seq 同构，各自独立编号）。
    switch_seq: AtomicU64,
    /// 配置入核单飞锁。正常热切换含管理 API I/O；没有这把锁时，快速连续切节点会让多个
    /// `switch_mode` 同时基于同一份 `current_config` 规划，较慢的旧 PUT/commit 可在新请求之后落地，
    /// 表现为最后一次点击被盖回、继而由错误快照触发多余重启。Tokio Mutex 按等待顺序放行，且锁只护
    /// 配置入核流水线，不与同步 [`LifecycleGate`] / 配置写锁混用。
    switch_serial: AsyncMutex<()>,
    runtime_config_baseline: RwLock<Option<runtime_config::RuntimeConfigBaseline>>,
    runtime_config_apply: Mutex<runtime_config::RuntimeConfigApplyState>,
    runtime_apply_events: tokio::sync::watch::Sender<runtime_config::RuntimeApplyObservation>,
    #[cfg(all(desktop, feature = "slint-desktop-host"))]
    slint_pending_publication: AtomicU64,
    native_observation: Mutex<native_auto::NativeObservation>,
    /// selector 意图代次、强制重申脏位与后台单飞交接的唯一 owner。
    /// 它与 `switch_serial` 正交：前者给出跨 await 的所有权事实，后者仍串行真实入核 I/O。
    selector_reconcile: Arc<SelectorReconcileOwner>,
    /// 自动选点的状态槽：决策记忆、上次换点、最近一次评估。进程级，不随核世代清空，不落盘。
    auto_select: std::sync::Mutex<crate::runtime::auto_select::Slot>,
    /// 唤醒心跳任务立即评估一次（意图刚被写入时）。
    auto_select_wake: tokio::sync::Notify,
    /// 最近一次发给前端的选择状态摘要。取状态、比对、发射都在这把锁里：并发播报先后有序。
    auto_select_announced: std::sync::Mutex<Option<String>>,
    /// `defer_restart` 落盘欠下的账：本次运行核起来之后，是否发生过被 `defer_restart` 降级、
    /// 等待显式「应用」的结构性变更。
    ///
    /// # 为什么是一个记账标记而不是现算的差集
    ///
    /// 待应用差集（[`Self::pending_changes`]）是**节点**差集，看不见 `mixedPort` / TUN / DNS 这类
    /// 非节点结构性变更 —— `defer_restart` 落盘把它们降成 Defer 后，条上会显示 0 项待应用，用户看到的是
    /// 「保存了、什么也没发生、也没人说还差一步」。那正是本仓刚收口的「第四类重启」同一种形态。
    ///
    /// 现算的候选判据（`norm(起核快照) != norm(磁盘)`）**不可用**：kind=rules 的热切换会 PUT 掉
    /// 规则目标而不刷起核快照 ⇒ 两侧 norm 从此长期不等 ⇒ 恒真的假阳性。真正知道「这次落盘没进核」
    /// 的只有 switch_mode 自己，所以由它记账。
    ///
    /// 清账点**只有核真正按磁盘配置起来那一刻**（与 `startup_snapshot` 同刻）+ 停核复位。
    /// 后续的 NoOp / 热切腿都**不清**：它们没有把先前欠下的那份配置送进核。
    restart_deferred: AtomicBool,
    /// 网络场景 R4 兜底的会话态：本次起核因 `missing monitor for auto DHCP` 剔除了 dhcp transport。
    /// `start_inner` 入口复位；生成依赖与「本机解析后的探测源」查询都读它（二者同源）。
    netenv_dhcp_suppressed: AtomicBool,
    /// 网络场景命中态（内核 canary 探针，spec §6.3 方案 2）：运行核的 canary 表 + 最近一轮结果。
    /// 起核就绪 arm、停核 / 崩溃 disarm、网络变化 invalidate（见 `network_canary` 模块文档）。
    network_canary: Arc<network_canary::NetworkCanaryState>,
    /// 崩溃自愈状态机（core-supervisor 既有决策机：退避 / 上限 / 让位 / 补发全在其中）。
    ///
    /// 后台崩溃监测任务检测到核**意外**退出时喂它决策，本层只执行「退避 sleep + restart」的 I/O。
    /// 与运行核不同生命周期：跨 start/stop 持久（restart_count 靠 60s 冷却复位，不随每次 start 清零——
    /// 否则崩溃→重启→崩溃 的紧密循环永远达不到上限）。std `Mutex`：决策同步、绝不跨 await 持锁。
    crash_recovery: Mutex<recovery::CrashRecoveryState>,
    /// 诊断分轴计数器（维度7 #11 慢起 vs 核崩，喂给 `diagnostic_export` 报告）。
    ///
    /// **本运行时只在此持有并喂「慢起轴」**（`last_start_ready_retries`）——它是全仓唯一该产生这数的地方
    /// （起核就绪门的重试累计），此前无人喂 → 报告恒零（§O1）。
    ///
    /// **「核崩轴」不在这里并行记**：`restart_count` 的单一真值是上面的
    /// [`polaris_core_supervisor::CrashRecoveryMachine`]
    /// （它已按 上游 :548 计数且自带「诊断用」getter `restart_count()`）。`diagnostic_counters()`
    /// 在**读时**把它投影进快照，而非在 `run_crash_recovery` 里再 `record_restart` 一遍——同一崩溃事件
    /// 绝不记两遍（否则两计数器的复位时机会分叉，报告数与控制数打架）。故 `DiagnosticCounters` 的核崩轴
    /// API（`record_restart`/`reset_if_past_cooldown`）在本运行时不被生产调用，仅由 stats-engine 自测覆盖。
    /// std `Mutex`：慢起轴更新同步、绝不跨 await 持锁。
    diagnostics: Mutex<DiagnosticCounters>,
    /// 上一份已被同一内核真实 `check` 接受的生成配置身份。
    ///
    /// 持久化是为了让 app 重启后的第一次连接也能复用；内存态则避免每次连接都重读小文件。
    /// 它是 fail-open 的性能提示而非信任根：未命中或损坏只会多跑一次 check；真起核后的
    /// readiness / FATAL / 出口自证不依赖此字段。
    kernel_gate_cache: Mutex<Option<KernelGateCacheRecord>>,
    /// 受保护核完整 hash 对账的进程内热缓存。任何 payload 元数据变化即 miss；app 重启后首次连接必重验。
    /// 单测同步屏障：记录就绪探测已经真实失败并进入 `on_retry` 的次数。
    ///
    /// 不能用固定 sleep 代替：Windows hosted runner 上 PowerShell 占位核启动/任务调度可能超过监听延时，
    /// 使监听器先上线、首探即成功，原本要验证的重试接线因此偶发读到 0。生产不携带该字段。
    #[cfg(test)]
    ready_retry_count: Arc<AtomicU32>,
    /// stale-core 清扫**禁用**开关（仅单测置位，用于跳过 `/proc` / `ps` 扫描聚焦被测腿）。
    ///
    /// **原先是「一会话只清一次」的门闩，已废——那个前提是错的**：它假设「孤儿只来自上个 app
    /// 会话崩溃」，而本次真机事故的孤儿恰恰产生于**会话中途**（一次失败的 TUN 起核把 root 核留在了
    /// 后台），于是同一会话的后续 start 全都不再清扫 ⇒ 那个孤儿永远落在清扫射程外，一直占着
    /// `cache.db` 把用户彻底卡死。**清扫缺陷自己就能造出它声称不可能存在的孤儿**，故门闩必须去掉。
    ///
    /// 现语义 = 每次 `start` 都清（对齐 上游 `ProxyManager.ts:700`）。成本：无孤儿时仅一次进程扫描
    /// （Linux 读 `/proc`，macOS 一次 `ps` exec），相对一次用户发起的起核可忽略；有孤儿才进入
    /// SIGTERM/宽限腿。**不选「仅在 start 失败时复位门闩」**：起核成功后核也可能中途崩成孤儿
    /// （正是崩溃自愈路径），那条只覆盖失败腿，仍会漏掉同一类事故。
    stale_sweep_disabled: AtomicBool,
    /// 「helper 可升级」提示的**一次性闸门**（`false` = 本进程尚未提示过）。
    ///
    /// [`run_helper_gate`](Self::run_helper_gate) 是**每次 TUN 起核**都要跑的汇流点（托盘切模式 /
    /// 启动自动连接 / switchMode 去抖重启 / 崩溃自愈重启），而「可升级」是一条**一次性告知**、
    /// 不是状态推送。不去重就是「每次重启弹一次原生模态」，比它要修的缺陷坏得多。
    ///
    /// **挂在运行时实例上而不是写成 `static`**：生产进程里 `AppRuntime` 只造一个 `ProxyRuntime`
    /// （`runtime.rs` 的 `AppRuntime::new`），两者在生产上完全等价；而 `static` 在单测里是
    /// **跨用例共享**的 —— 第一个跑到这条腿的用例把它领走，其余用例观测到的恒是「没弹」，
    /// 于是「只弹一次」这条不变式**反而永远无法被证伪**（反向对照没有对象）。
    helper_upgrade_prompted: AtomicBool,
    /// stale-core 清扫的**实跑次数**（诊断 + 「每次 start 都清」这条不变式的唯一可观测量）。
    ///
    /// 没有它，「门闩有没有退回一次性」只能靠读代码推理——而这正是本次事故里失守的那类推理。
    stale_sweep_runs: AtomicUsize,
    /// 外化自定义规则文件落盘降级标记（上游 `customRuleFilesDegraded`，:423）。
    ///
    /// [`write_custom_rule_files`](Self::write_custom_rule_files)（起核前）逐文件写失败 → 置位（缺文件
    /// 触发 route/DNS ext 分支 `existsSync` 降级走 inline，用内存态值，功能不损）；成功清位。运行中
    /// `switch_mode` 三条非结构腿（热切/no-op/defer）据此决定「值热更（[`sync_custom_rule_files`]）还是
    /// 改走去抖重启重落盘」——降级态文件无消费者，改走重启才能让新值生效（否则「写了没人消费」的值陈旧）。
    ///
    /// [`sync_custom_rule_files`]: Self::sync_custom_rule_files
    custom_rule_files_degraded: AtomicBool,
    rule_content_publication: Mutex<Option<startup::RuleContentPublication>>,
    #[cfg(test)]
    rule_content_api_stub: Mutex<Option<Arc<dyn startup::RuleContentApi>>>,
    /// Active emitted TS writer authority is separate from weak/retained planning hosts.
    /// Stop revokes writing without dropping compatible next-start/TUN history.
    tailnet_routes: Mutex<tailnet_rules::TailnetRouteState>,
    #[cfg(any(target_os = "android", target_os = "ios", test))]
    tailnet_reconnect_config: AtomicU64,
    /// 只读路由审计：仅存本轮实际生成的 CIDR/文件基线，不存凭据或整份 sing-box config。
    mesh_route_run: RwLock<Option<MeshRouteRunEvidence>>,
    #[cfg(any(target_os = "android", target_os = "ios"))]
    mesh_route_source_refresh: Mutex<Option<mesh_route_report::MeshRouteSourceRefresh>>,
    /// 本进程 tailnet 文件成功写入/失败尝试的单调代；变更后不再宣称 startupReady。
    tailnet_file_write_epoch: AtomicU64,
    tailnet_file_write_lock: Mutex<()>,
    /// 网络代次：每处置一次去抖后的网络变化自增一次（见 `network_monitor`）。
    /// 只读面是 [`Self::network_epoch`]。
    network_epoch: AtomicU64,
    coex: Arc<coex_observer::Observer>,
    /// 系统代理 controller + marker 生命周期 + residual 会话门闩的唯一 owner。
    /// 同步 OS 操作的 blocking 隔离与幂等门控全部收敛在 `proxy/system_takeover.rs`。
    system_proxy: SystemProxyTakeover,
    /// **A-1a**：上一次「本机其它隧道 vs 本次发射的配置」探测 + 判定的结果。
    ///
    /// 唯一写入点是 `tunnel_conflict` 域的后台 advisory 腿
    /// （[`spawn_foreign_tunnel_conflict_probe`](Self::spawn_foreign_tunnel_conflict_probe)，
    /// 每次起核表态一次：TUN 模式真探，其余模式写回 `NotProbed`）；唯一读出点是
    /// [`tunnel_conflict_report`](Self::tunnel_conflict_report) → 同名只读 command。
    ///
    /// **初值是 `NotProbed` 而不是「空冲突」**：空冲突是一句断言（看过了，没有冲突），
    /// 而核没起过时我们什么都没看过。两者若共用一个空 `Vec`，界面会把「还没探」
    /// 显示成「无冲突」—— 那正是这条链最要防的失败形态，故由枚举在类型上分开。
    ///
    /// **停核不清**（同 `observed_tailnet` 的取舍）：「本机有另一个隧道在用这段」这件事
    /// 不因 Polaris 停了就不成立，而用户恰恰是在断开之后去处理它的 —— 停核就清等于
    /// 让提示在用户动手那一刻消失。下次起核会整份覆盖。
    tunnel_conflicts: RwLock<tunnel_conflict::TunnelConflictSnapshot>,
    /// `event:proxyError` 发射器（[`set_error`](Self::set_error) 的出口）。
    ///
    /// **`OnceLock` 而非构造参数**：`AppHandle` 要到 Tauri `setup` 才存在，而本运行时在
    /// `AppRuntime::new(config_dir)` 里就得造出来 → 只能「先构造、后接线」（`lib.rs` setup 内
    /// [`set_error_emitter`](Self::set_error_emitter)）。未接线（单测 / setup 前的极早期失败）→
    /// `set_error` 只记日志 + 落状态码，不 panic：**发不出事件绝不能反过来打断错误处理本身**。
    error_emitter: std::sync::OnceLock<Arc<dyn ProxyErrorEmitter>>,
    /// A4 登录期出口让位内存态（上游 `bootstrapFallbackEngaged` + `bootstrapFallbackServerId`）。
    ///
    /// engaged=当前 proxy-selector 是否被临时热切到 direct；server_id=让位所服务的选中出口 id（用户中途
    /// 切走出口时据此判 stale 复位）。仅运行期内存态，随停核/崩溃复位（[`reset_login_fallback_state`]）。
    /// 单锁护 `(engaged, server_id)` 对，杜绝命令读到撕裂态。
    ///
    /// [`reset_login_fallback_state`]: Self::reset_login_fallback_state
    login_fallback: Mutex<LoginFallbackState>,
    /// A4 reconcile 单飞守卫（上游 `loginFallbackReconciling`）。多驱动源（STATUS 帧 / switchMode / 起核预置）
    /// 可重入；在飞对账中丢弃后来者（下一帧/tick 幂等收敛）。`swap(true)` 抢占、`ReconcileGuard` 保证退场必复位。
    login_fallback_reconciling: AtomicBool,
    /// **R2 TS 出口无效直判的翻转对账缓存**（上游 `lastTsExitBlock`）。`Some(reason)` = 上次对账判定
    /// 出口无效及其原因；`None` = 上次判定有效 / 不适用。
    ///
    /// **存的是「上次值」而不是「当前值」**：对账是**跨态**触发（`cur != prev` 才动作），不是每帧 level
    /// 触发 —— STATUS relay 每秒量级推帧，按当前值动作就成了每秒一次的重探 + 每秒一次解锁失效
    /// （与 [`ts_exit_became_ready`](ts_exit::ts_exit_became_ready) 挡住的是同一种轮询退化）。停核复位（见
    /// [`reset_ts_exit_block_state`](Self::reset_ts_exit_block_state)）。
    last_ts_exit_block: Mutex<Option<&'static str>>,
    /// **R2 出口恢复腿单飞守卫**（上游 `tsExitRecovering`）。恢复腿含 gRPC EditPrefs + reassert
    /// （macOS resolveIface 轮询最长 ~18s），必须串行。
    ts_exit_recovering: AtomicBool,
    /// **R2 出口恢复腿的补跑标记**（上游 `tsExitRecoverPending`）。
    ///
    /// **为什么恢复腿要 pending 而登录让位对账不要**：让位对账是 level 触发（每帧都跑，被丢的那次下一帧
    /// 自愈）；恢复腿是**边沿**触发（只有 blocked→none 跨态才调），在飞期间发生的
    /// `none→blocked→none` flap 若被单飞直接丢弃，**下一帧同态早退**（`cur == prev`）⇒ 那条边沿永远
    /// 不会重来 ⇒ 卡在「出口已恢复但没人去重探」直到下一次真跨态或用户手点。故在飞期间记 pending，
    /// 收尾若仍是 `none` 则补跑一轮。
    ts_exit_recover_pending: AtomicBool,
    /// C7 系统 DNS 接管控制器（生产装 `production_dns_controller(<userData>/system-dns.marker.json)`）。
    ///
    /// **装配（本机可验）**：在 `new` 里从 `config.dir()` 构造；该字段负责 macOS/Windows，Linux 由
    /// 紧邻的 `linux_resolved_controller` 负责。
    /// `set_dns`/`restore_dns` 是 `&mut self` 同步 API（mac 会 exec `networksetup`/`scutil`），故 `Mutex` 护、
    /// async 里经 `spawn_blocking` 持锁调用、绝不跨 await。接管/恢复经 [`Self::set_system_dns_locked`] /
    /// [`Self::restore_system_dns_confirmed`]，由 TUN 起核/停核生命周期驱动（marker 单一真值）。
    ///
    /// **真机门**：真正的 mac `networksetup` 与 Linux helper→`resolvectl` 都触碰宿主 DNS，只能在明确
    /// 授权后真机验证；普通 gate 只跑 mock/只读检查。
    dns_controller: Mutex<polaris_system_integration::ProdDnsController>,
    dns_reconcile_failures: Mutex<(u64, BTreeSet<String>)>,
    #[cfg(test)]
    test_dns_restore: Mutex<Option<dns_takeover::TestDnsRestore>>,
    #[cfg(test)]
    test_restart_after_claim: Mutex<Option<lifecycle::TestRestartAfterClaim>>,
    #[cfg(test)]
    test_provider_exited: AtomicBool,
    /// Linux `systemd-resolved` per-link 生命周期；实际 root 写入全部经共享 helper，marker 独立于 macOS
    /// 物理网卡 DNS 快照，避免两种恢复语义互相污染。
    linux_resolved_controller: Mutex<
        polaris_system_integration::linux_resolved::LinuxResolvedController<
            HelperLinuxResolvedOps,
            polaris_system_integration::StdMarkerFs,
        >,
    >,
    /// Actual ready-core bytes, scoped to the generation which observed them.
    captured_core_sha256: Mutex<Option<(u64, String)>>,
    #[cfg(any(target_os = "android", target_os = "ios"))]
    captured_temp_core_sha256: Mutex<Option<String>>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    captured_temp_cli_source: Mutex<
        Option<(
            core_binary::CoreSelectionObservation,
            crate::runtime::tls_fingerprints::CliObservation,
        )>,
    >,
    #[cfg(test)]
    core_binary_resolution_calls: AtomicU32,

    #[cfg(test)]
    test_measurement_core_sha256: Mutex<Option<(u64, String)>>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    captured_cli_run: Mutex<
        Option<(
            u64,
            process_supervision::RunIdentity,
            crate::runtime::tls_fingerprints::CliObservation,
        )>,
    >,
    /// 起核用的核二进制路径覆盖（**仅单测置位**，同 `stale_sweep_disabled` 的先例；生产恒 `None`）。
    ///
    /// 「起核可取消」的门必须有个**真能 spawn 的**假核（起来就死 / 起来但永不就绪），否则退避中断与
    /// 孤儿收割都测不到。唯一的现成注入点（开发态的内核路径环境超驰）是**进程级**的：并发跑的其它单测会
    /// 读到它（`runtime::updater` 那条 `core_binary_path().is_none()` 就被这样打红过），等于把测试间
    /// 耦合做成 flaky 源。故改用 per-runtime 覆盖 —— 作用域随实例，绝不外溢到别的测试。
    #[cfg(test)]
    core_binary_override: Mutex<Option<PathBuf>>,
    /// Per-instance business verdict only; no execution credential or native checker.
    #[cfg(test)]
    business_kernel_check_fixture: Mutex<Option<tests::BusinessKernelCheckFixture>>,
    /// Explicit metadata-only admission fixture. Native checks always use shared custody.
    #[cfg(test)]
    metadata_validation_admission:
        Mutex<Option<Result<(), polaris_core_supervisor::ValidationLifecycleError>>>,
    /// 受保护核对账结论的桩（**仅单测置位**；生产没有这个字段）。经替身 helper 起核的用例没有
    /// 受保护核目录可对账，由测试工厂置成「已确认」；验配套闸本身的用例把它清掉走真对账。
    #[cfg(test)]
    selected_core_ready_fixture: Mutex<Option<Result<(), String>>>,
    /// 管理 API PUT 的落点桩（**仅单测置位**，同 `core_binary_override` 的先例；生产恒 `None`）。
    ///
    /// 生产的 PUT 出口是 [`ProxyRuntime::management_api`] → 真 gRPC；单测里核不起、`clash_api_port` 为 0
    /// ⇒ 恒 `NotReady`，于是「谁被 PUT 成了什么、按什么顺序」这类**序列**不变式全都断言不到 —— H3 校正
    /// 的每一条不变式恰好都是序列不变式。这个桩只替换 [`ProxyRuntime::put_outbound`] 里最末端的那次
    /// 调用，其余（成败→bool 的映射、日志、上层决策）全走生产同一条码路。
    #[cfg(test)]
    management_api_stub: Mutex<Option<Arc<TestPutSink>>>,
    /// 通用网络变化 watcher 任务句柄。
    ///
    /// macOS 复用 `route -n monitor`，Linux 复用 `ip monitor`，Windows 用
    /// `NotifyIpInterfaceChange`。所有接管模式在核就绪后都启动；DNS 重灌仍由 marker + TUN + 用户开关
    /// 独立门控，故 System/manual 只触发出口恢复探测，不会越权修改系统 DNS。
    /// 停核 / 崩溃复位时 `abort`；子进程事件源用 `kill_on_drop` 保证无宿主残留。
    network_watcher: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 当前核会话的逐目的绑定与接口事实。只用于判断网络变化后的降级/重规划，不写回用户配置。
    /// 停核、崩溃及新核接管时整体替换，禁止跨会话沿用陈旧接口名。
    runtime_binding_state: Mutex<RuntimeBindingState>,
}

struct AndroidGlobalCustody {
    birth: AndroidRequestBirth,
    /// Verified Start receipt for this request birth. A run ID alone is not
    /// native-close authority; the Kotlin birth nonce must stay paired with it.
    #[allow(
        dead_code,
        reason = "stored for the later exact Android Stop dispatch slice"
    )]
    exact_target: Option<android_bridge::AndroidExactTarget>,
    stop_only: bool,
    start_confirmed: bool,
    /// Monotone until this entire birth is removed after a certain ACK.
    historic_unknown: bool,
    stop_inflight: Option<Arc<()>>,
    #[cfg(target_os = "android")]
    runtime_tailscale: Option<AndroidRuntimeTailscaleCustody>,
}

#[cfg(target_os = "android")]
struct AndroidRuntimeTailscaleCustody {
    original: android_bridge::tailscale_store::AndroidStoreCustody,
    writers: Vec<Arc<android_bridge::tailscale_store::RuntimeMainWriter>>,
}

/// `RecordingErrorEmitter` 的解锁失效记录句柄（与 tests 模块的 `UnlockInvalidations` 同型）。
#[cfg(test)]
type UnlockInvalidationProbe = Arc<Mutex<Vec<(bool, bool)>>>;

impl ProxyRuntime {
    /// 只读起核时刻的名称映射；与当前磁盘配置隔离。
    pub(crate) fn running_rule_names(&self) -> BTreeMap<String, RuleIdentity> {
        self.switch_snapshot
            .read()
            .ok()
            .and_then(|snapshot| snapshot.as_ref().map(|s| s.named_rule_by_raw.clone()))
            .unwrap_or_default()
    }

    /// 新建（注入 config / helper / mesh 运行时 + 系统代理清理收口器）。
    ///
    /// `proxy_clearer` 生产传 `production_proxy_controller(...)`（见 `runtime.rs`），测试传 mock。
    pub(crate) fn new(
        config: Arc<ConfigManager>,
        helper: Arc<HelperRuntime>,
        mesh: Arc<MeshRuntime>,
        proxy_clearer: Box<dyn SystemProxyClearer>,
    ) -> Self {
        let gate = Arc::new(LifecycleGate::default());
        let stop_domain = crate::runtime::config::StopRuntimeDomain::new();
        let child = Arc::new(Mutex::new(DirectCoreSlot::default()));
        helper
            .bind_core_mutation_fence(Arc::downgrade(&child))
            .expect("new direct slot must accept helper history");
        // C7：DNS marker 路径锚 `<userData>/system-dns.marker.json`（对齐 上游 `SystemDnsBase.getMarkerPath`）。
        // 在构造前算好（`config` 随后被 move 进 Self）。无 marker（fresh start）→ 控制器全惰性。
        let dns_marker_path = config
            .dir()
            .join(polaris_system_integration::DNS_MARKER_FILENAME)
            .to_string_lossy()
            .into_owned();
        let linux_resolved_marker_path = config
            .dir()
            .join(polaris_system_integration::LINUX_RESOLVED_MARKER_FILENAME)
            .to_string_lossy()
            .into_owned();
        let linux_resolved_controller =
            polaris_system_integration::linux_resolved::LinuxResolvedController::new(
                HelperLinuxResolvedOps(Arc::clone(&helper)),
                polaris_system_integration::StdMarkerFs,
                linux_resolved_marker_path,
            );
        let kernel_gate_cache = load_kernel_gate_cache(&config.dir().join(KERNEL_GATE_CACHE_FILE));
        Self {
            config,
            helper,
            mesh,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            scoped_exit: AsyncMutex::new(None),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            scoped_exit_unconfirmed: Mutex::new(None),
            status: RwLock::new(ProxyStatus::default()),
            builtin_rule_repairs: RwLock::default(),
            startup_snapshot: RwLock::new(None),
            normal_start: Mutex::new(prerequisite::NormalStarts::default()),
            ready_main: RwLock::new(None),
            #[cfg(target_os = "ios")]
            ios_ready_session: RwLock::new(None),
            #[cfg(target_os = "ios")]
            ios_api_recovery: AsyncMutex::new(()),
            debounced: DebouncedRestart::new(gate.clone()),
            gate,
            stop_domain,
            gen_changed: Arc::new(Notify::new()),
            start_inflight: Arc::new(AtomicU32::new(0)),
            desktop_shutdown: Mutex::new(false),
            network_settle: Arc::new(NetworkSettleGate::default()),
            child,
            android_main_token: Mutex::new(None),
            pid: Arc::new(Mutex::new(None)),
            core_via_helper: Arc::new(AtomicBool::new(false)),
            pending_force_restart: RwLock::new(None),
            force_restart_seq: AtomicU64::new(1),
            current_config: RwLock::new(None),
            switch_snapshot: RwLock::new(None),
            pending_switch: RwLock::new(None),
            switch_seq: AtomicU64::new(1),
            switch_serial: AsyncMutex::new(()),
            runtime_config_baseline: RwLock::new(None),
            runtime_config_apply: Mutex::new(runtime_config::RuntimeConfigApplyState::default()),
            runtime_apply_events: tokio::sync::watch::Sender::new(Default::default()),
            #[cfg(all(desktop, feature = "slint-desktop-host"))]
            slint_pending_publication: AtomicU64::new(0),
            native_observation: Mutex::new(native_auto::NativeObservation::default()),
            selector_reconcile: Arc::new(SelectorReconcileOwner::default()),
            auto_select: std::sync::Mutex::default(),
            auto_select_wake: tokio::sync::Notify::new(),
            auto_select_announced: std::sync::Mutex::default(),
            restart_deferred: AtomicBool::new(false),
            netenv_dhcp_suppressed: AtomicBool::new(false),
            network_canary: Arc::default(),
            crash_recovery: Mutex::new(recovery::CrashRecoveryState::default()),
            diagnostics: Mutex::new(DiagnosticCounters::new()),
            kernel_gate_cache: Mutex::new(kernel_gate_cache),
            #[cfg(test)]
            ready_retry_count: Arc::new(AtomicU32::new(0)),
            stale_sweep_disabled: AtomicBool::new(false),
            helper_upgrade_prompted: AtomicBool::new(false),
            stale_sweep_runs: AtomicUsize::new(0),
            custom_rule_files_degraded: AtomicBool::new(false),
            rule_content_publication: Mutex::new(None),
            #[cfg(test)]
            rule_content_api_stub: Mutex::new(None),
            tailnet_routes: Mutex::new(tailnet_rules::TailnetRouteState::default()),
            #[cfg(any(target_os = "android", target_os = "ios", test))]
            tailnet_reconnect_config: AtomicU64::new(0),
            mesh_route_run: RwLock::new(None),
            #[cfg(any(target_os = "android", target_os = "ios"))]
            mesh_route_source_refresh: Mutex::new(None),
            tailnet_file_write_epoch: AtomicU64::new(0),
            network_epoch: AtomicU64::new(0),
            coex: Arc::default(),
            tailnet_file_write_lock: Mutex::new(()),
            system_proxy: SystemProxyTakeover::new(proxy_clearer),
            tunnel_conflicts: RwLock::new(tunnel_conflict::TunnelConflictSnapshot::NotProbed),
            error_emitter: std::sync::OnceLock::new(),
            login_fallback: Mutex::new(LoginFallbackState::default()),
            login_fallback_reconciling: AtomicBool::new(false),
            last_ts_exit_block: Mutex::new(None),
            ts_exit_recovering: AtomicBool::new(false),
            ts_exit_recover_pending: AtomicBool::new(false),
            dns_controller: Mutex::new(polaris_system_integration::production_dns_controller(
                dns_marker_path,
            )),
            dns_reconcile_failures: Mutex::default(),
            linux_resolved_controller: Mutex::new(linux_resolved_controller),
            #[cfg(test)]
            test_dns_restore: Mutex::new(None),
            #[cfg(test)]
            test_restart_after_claim: Mutex::new(None),
            #[cfg(test)]
            test_provider_exited: AtomicBool::new(false),
            network_watcher: Mutex::new(None),
            runtime_binding_state: Mutex::new(RuntimeBindingState::default()),
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            captured_cli_run: Mutex::new(None),
            #[cfg(test)]
            test_measurement_core_sha256: Mutex::new(None),
            captured_core_sha256: Mutex::new(None),
            #[cfg(any(target_os = "android", target_os = "ios"))]
            captured_temp_core_sha256: Mutex::new(None),
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            captured_temp_cli_source: Mutex::new(None),
            #[cfg(test)]
            core_binary_resolution_calls: AtomicU32::new(0),
            #[cfg(test)]
            core_binary_override: Mutex::new(None),
            #[cfg(test)]
            business_kernel_check_fixture: Mutex::new(None),
            #[cfg(test)]
            metadata_validation_admission: Mutex::new(None),
            #[cfg(test)]
            selected_core_ready_fixture: Mutex::new(None),
            #[cfg(test)]
            management_api_stub: Mutex::new(None),
        }
    }

    /// 为显式 opt-in 的真核测试注入本次实例使用的二进制。
    ///
    /// 仅在 `cfg(test)` 下存在，且不会读取/修改进程级环境变量；普通单测仍保持
    /// [`Self::core_binary_for_start`] 的 deny-by-default 安全语义。跨模块的 stats 真核测试也经此
    /// 注入，避免为了测试恢复到会意外 spawn 本机真核的全局回落路径。
    #[cfg(test)]
    pub(crate) fn inject_real_core_for_test(&self, binary: PathBuf) {
        // 注入真核 = 此后 start 会真起 `sing-box run`：本机禁起核（POLARIS_NO_KERNEL_RUN=1）时当场红。
        crate::runtime::kernel_run::forbid_kernel_run("ProxyRuntime 注入真核");
        *self
            .core_binary_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(binary);
    }

    // ── 通用网络变化监听（watcher → DNS 门控重灌 + 出口恢复探测）──────────────────────────────
    //
    // 背景：TUN 接管系统 DNS 后，插拔坞站 / 切 WiFi / VPN 上下线会带出**新接口**并把系统解析器改回
    // 物理网卡的 DHCP DNS → DNS 逃逸绕过 TUN（劫持/污染重现）。故长驻 `route -n monitor` 监听链路变化，
    // 去抖后把「新出现 / 仍未受控」的服务重新接管为受控 IP（`reconcile_dns` 幂等，只补未受控项）。

    /// 接线 `event:proxyError` 发射器（`lib.rs` setup 内调用一次，见 [`error_emitter`](Self::error_emitter) 字段文档）。
    ///
    /// 幂等：已接线则忽略重复接线（`OnceLock::set` 的 Err 腿）——重复接线是编程错误而非运行期状况，
    /// 记 warn 让它可见，但不 panic（不为一个诊断通道搭上 App 启动）。
    pub fn set_error_emitter(&self, emitter: Box<dyn ProxyErrorEmitter>) {
        let emitter: Arc<dyn ProxyErrorEmitter> = Arc::from(emitter);
        let coex_emitter = Arc::clone(&emitter);
        if self.error_emitter.set(emitter).is_err() {
            log::warn!("proxy error emitter 重复接线 → 忽略（保留首次）");
        } else {
            self.coex
                .set_sink(Arc::new(move |state| coex_emitter.emit_coex_state(state)));
        }
    }

    pub(crate) fn network_offline(&self) -> bool {
        self.status
            .read()
            .is_ok_and(|s| s.running && s.network_offline)
    }

    /// Stop the original watcher owner; its late receipts cannot enter a replacement.
    fn stop_network_watcher(&self) {
        if let Ok(mut slot) = self.network_watcher.lock() {
            self.coex.watcher_unavailable();
            if let Some(owner) = slot.take() {
                owner.abort();
            }
        } else {
            self.coex.watcher_unavailable();
        }
    }

    fn coex_committed_ready(&self, generation: u64) {
        if self.gate.generation() == generation {
            self.coex.ready(generation);
        }
    }
    #[cfg(any(desktop, test))]
    fn coex_network_receipt(&self, generation: u64, token: u64) {
        self.coex.receipt(generation, token);
    }
    pub(crate) fn coex_state(&self) -> Value {
        self.coex.get()
    }
    pub(crate) fn coex_refresh(&self, revision: u64) -> Value {
        self.coex.manual(revision)
    }
    fn commit_coex_current_config(&self, value: Value) {
        match self.current_config.write() {
            Ok(mut current) => self.coex.commit_config(&mut current, value),
            Err(_) => self.coex.config_unavailable(),
        }
    }

    /// **§15**：主核测速探测池目标快照（`server_speed_test` 消费）——运行核的池端口 + id→tag 映射。
    ///
    /// 返回 `Some` ⟺ 核运行且起核时成功注入了探测池（`probe_pool_ports` 非空）；否则 `None`（测速回退活跃出口）。
    /// 与 `switch_snapshot` 同源（起核就绪置、停核清）→ 池端口与运行核 config 逐槽一致，`id_to_tag` 即
    /// `probe-selector-k` 的成员命名空间（`hasTag(id)` = `id ∈ id_to_tag` = 已入运行核池；新增未重启的节点不在其中）。
    pub(crate) fn remember_temp_core_sha256(
        &self,
        digest: Option<String>,
        _proof: Option<crate::runtime::tls_fingerprints::CliObservation>,
    ) {
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            #[cfg(not(test))]
            let source = core_binary::verified_selection_observation();
            #[cfg(test)]
            let source = self
                .core_binary_override
                .lock()
                .ok()
                .and_then(|path| path.clone())
                .map(core_binary::CoreSelectionObservation::fixture);
            let captured = source.and_then(|source| {
                let cli = _proof?;
                (source.is_current()
                    && cli.matches(source.path())
                    && digest.is_some()
                    && cli.snapshot.binary_sha256 == digest)
                    .then_some((source, cli))
            });
            if let Ok(mut slot) = self.captured_temp_cli_source.lock() {
                *slot = captured;
            }
        }
        #[cfg(any(target_os = "android", target_os = "ios"))]
        if let Ok(mut value) = self.captured_temp_core_sha256.lock() {
            *value = digest;
        }
    }

    pub(crate) fn measurement_core_sha256(&self) -> Option<String> {
        let status = self.status();
        #[cfg(test)]
        if status.running {
            if let Some((generation, digest)) =
                self.test_measurement_core_sha256.lock().ok()?.as_ref()
            {
                if *generation == self.core_generation() {
                    return Some(digest.clone());
                }
            }
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            if status.running {
                // Direct Windows/Mac use the actual retained Child identity and
                // the file proof bracketed around that Child's synchronous birth.
                if !self
                    .core_via_helper
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    return self
                        .direct_tls_snapshot(self.core_generation())
                        .binary_sha256;
                }
                let captured = self.captured_core_sha256.lock().ok()?;
                return captured
                    .as_ref()
                    .filter(|(generation, _)| *generation == self.core_generation())
                    .map(|(_, digest)| digest.clone());
            }
            let observed = self.captured_temp_cli_source.lock().ok()?;
            let (source, cli) = observed.as_ref()?;
            #[cfg(test)]
            if self.core_binary_override.lock().ok()?.as_deref() != Some(source.path()) {
                return None;
            }
            // Metadata/handle checks only. Launch and acquisition still go through
            // the original resolver's full installation content verification.
            (source.is_current() && cli.matches(source.path()))
                .then(|| cli.snapshot.binary_sha256.clone())
                .flatten()
        }
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            if !status.running {
                return self.captured_temp_core_sha256.lock().ok()?.clone();
            }
            let captured = self.captured_core_sha256.lock().ok()?;
            let (generation, digest) = captured.as_ref()?;
            (*generation == self.core_generation()).then(|| digest.clone())
        }
    }

    /// Measurement identity is available even when no probe-pool port was allocated.
    pub(crate) fn speed_node_fingerprints(&self) -> BTreeMap<String, String> {
        self.switch_snapshot
            .read()
            .ok()
            .and_then(|guard| {
                guard
                    .as_ref()
                    .map(|snapshot| snapshot.dirty_fingerprints.clone())
            })
            .unwrap_or_default()
    }

    pub(crate) fn speed_measurement_fingerprints(&self) -> BTreeMap<String, String> {
        self.switch_snapshot
            .read()
            .ok()
            .and_then(|guard| {
                guard
                    .as_ref()
                    .map(|snapshot| snapshot.measurement_fingerprints.clone())
            })
            .unwrap_or_default()
    }

    pub fn speed_probe_targets(&self) -> Option<SpeedProbeTargets> {
        if !self.status().running {
            return None;
        }
        let snap = self.switch_snapshot.read().ok()?.clone()?;
        if snap.probe_pool_ports.is_empty() {
            return None;
        }
        Some(SpeedProbeTargets {
            pool_ports: snap.probe_pool_ports,
            auth: snap.loopback_auth,
            id_to_tag: snap.id_to_tag,
            // dirty 波前预筛的唯一诚实判据（见字段文档）：起核那刻的 **5 维**指纹表，与 id_to_tag 同源同刻。
            // **必须是 dirty_fingerprints 而非 fingerprints** —— 后者是全维表（喂重启判据 + pending
            // modified），与测速「新」一侧的 5 维公式不同 ⇒ 恒不等 ⇒ 全员恒 dirty、整个波前恒被免测。
            fingerprints: snap.dirty_fingerprints,
        })
    }

    /// 测速 `binding` 块的静态取材。核未运行或没有快照 → 空。
    #[must_use]
    pub fn speed_binding_context(&self) -> SpeedBindingContext {
        self.switch_snapshot
            .read()
            .ok()
            .and_then(|guard| {
                guard.as_ref().map(|snap| SpeedBindingContext {
                    endpoint_tags: snap.endpoint_tags.clone(),
                    static_detours: snap.static_detours.clone(),
                    rule_names: snap
                        .named_rule_by_raw
                        .iter()
                        .map(|(raw, rule)| (raw.clone(), rule.name.clone()))
                        .collect(),
                })
            })
            .unwrap_or_default()
    }

    /// 当前网络代次。`None` = **未知**（不是「未变」）。
    ///
    /// 只有起了通用网络变化 watcher 的平台才有来源；Android / iOS 的网络变化由原生侧直接喂给进程内
    /// libbox、没有推到 Rust 的腿，故恒为 `None`。测速侧用它判「一次测量有没有跨过网络变化」；
    /// 让本函数恒返 `None` 即关掉那条判据。
    #[must_use]
    pub fn network_epoch(&self) -> Option<u64> {
        cfg!(any(target_os = "macos", target_os = "linux", windows))
            .then(|| self.network_epoch.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// 运行核回环探针/更新入站的一次性凭据（Android：本次起核生成；桌面 / 未运行：`None`）。
    ///
    /// 消费方：经 `update-in` / `subscription-update-in`（socks）出网的更新与订阅链路。与
    /// `ProxyStatus` 里的端口是同一次起核的产物，停核随快照一起清掉。
    #[must_use]
    pub fn loopback_auth(&self) -> Option<InboundUser> {
        self.switch_snapshot
            .read()
            .ok()?
            .as_ref()
            .and_then(|snap| snap.loopback_auth.clone())
    }

    /// 进程内「经本机 **http** 代理入站走当前代理出口」的目标（端口 + 该入站要求的凭据）。
    ///
    /// 解锁检测 / 测速回退腿 / warm RTT 伴测的取址处。判据在纯函数
    /// `select_local_http_proxy`：有 `mixed-in` 用它，没有（Android / iOS）用 `probe-proxy-in`。
    /// 核未运行 → `None`。
    #[must_use]
    pub fn local_http_proxy(&self) -> Option<LocalHttpProxy> {
        let status = self.status();
        if !status.running {
            return None;
        }
        let snap = self.switch_snapshot.read().ok()?.clone()?;
        // A Helper core leaves its server-side TIME_WAIT on mixed-in under its own
        // account; macOS then refuses the next user-owned core that port, so the
        // App's own probes stay on probe-proxy-in while the core runs via Helper.
        let mixed_port = if self
            .core_via_helper
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            0
        } else {
            status.mixed_port
        };
        select_local_http_proxy(mixed_port, snap.probe_proxy_port, snap.loopback_auth)
    }

    /// **临时测速核**的构建环境快照（platform / arch / cronet 可用性）。
    ///
    /// 三项与 [`generate_deps`](Self::generate_deps) 喂给主核 config 生成的**同名字段逐字同源**（同一个
    /// `platform_tag()` / `std::env::consts::ARCH` / `cronet_available(...)`）。抽这个只读面而不是让
    /// `runtime::speedtest` 自己再算一遍：三项里任一算法漂了，表现都是**静默**的 —— 临时核按另一套
    /// 平台/架构判定构出的出站与主核不同（如 macOS 的 cronet 静态编入判定漂了 ⇒ naive 节点被临时核
    /// 无谓剔掉、或反过来进核 FATAL 拖垮整批），而两边都「能跑」。
    #[must_use]
    pub fn core_build_env(&self) -> CoreBuildEnv {
        CoreBuildEnv {
            platform: platform_tag().to_string(),
            arch: std::env::consts::ARCH.to_string(),
            has_cronet: cronet_available(
                self.cronet_lib_exists_for_start(),
                platform_tag(),
                std::env::consts::ARCH,
            ),
        }
    }

    pub(crate) async fn probe_select_slot_on_graph(
        &self,
        scope: &crate::commands::speedtest::CapturedPoolGraph,
        generation: u64,
        slot: usize,
        member_tag: &str,
    ) -> bool {
        self.core_generation() == generation
            && scope.client.captured_transport_live()
            && scope
                .client
                .select_outbound_on_probe_graph(
                    &format!("probe-selector-{slot}"),
                    member_tag,
                    &scope.graph,
                )
                .await
                .unwrap_or(false)
    }

    /// Select a node or release the probe slot to `direct` on the round's Core.
    pub async fn probe_select_slot(&self, generation: u64, slot: usize, member_tag: &str) -> bool {
        let status = self.status();
        if !status.running || self.core_generation() != generation {
            return false;
        }
        // Only use the captured carrier. A lazy connection could reach a replacement
        // Core that reuses the local port after the generation check.
        let Ok(Some((client, lease))) = self.managed_api_call(status.clash_api_port) else {
            log::warn!("换选测速槽 {slot} → {member_tag} 失败：管理连接不可用");
            return false;
        };
        if self.core_generation() != generation || lease.is_closed() {
            return false;
        }
        match client
            .select_outbound(&format!("probe-selector-{slot}"), member_tag)
            .await
        {
            Ok(()) => {
                if member_tag != DIRECT_TAG {
                    log::info!("已热切换 probe-selector-{slot} → {member_tag}（管理 API，无重启）");
                }
                true
            }
            Err(error) => {
                log::warn!("换选测速槽 {slot} → {member_tag} 失败：{error}");
                false
            }
        }
    }

    /// A prerequisite action writes only to its ticket's management endpoint. Current
    /// generation changes can reject this write, but cannot select a successor's transport.
    pub(crate) async fn probe_select_slot_bound(
        &self,
        ticket: &ReadyMainTicket,
        k: usize,
        member_tag: &str,
    ) -> bool {
        use crate::runtime::management_api::GrpcManagementApi;
        prerequisite::select_ticket_probe(
            ticket,
            k,
            member_tag,
            || self.check_ready_main(ticket).is_ok(),
            |port, _secret| async move {
                match self.current_management_client(port).await {
                    Ok(client) => GrpcManagementApi::new(client),
                    Err(_) => GrpcManagementApi::not_ready(),
                }
            },
        )
        .await
    }
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(target_os = "android")]
pub(crate) async fn temp_tls_fingerprint_capabilities() -> crate::runtime::tls_fingerprints::Snapshot
{
    android_bridge::tls_fingerprint_capabilities().await
}

#[cfg(desktop)]
#[cfg(feature = "native-production-verification")]
#[cfg(debug_assertions)]
#[path = "../native_verification/proxy_carrier.rs"]
pub(crate) mod native_verification;
