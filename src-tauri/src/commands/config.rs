//! 配置类 command（上游 `config-handlers.ts` + `privacy-handlers.ts`）。
//!
//! 映射 channel：
//! - `config:get` → [`config_get`]
//! - `config:save` → [`config_save`]（落盘 + 广播 event:configChanged）
//! - `config:patch` / `config:mutateEntities` → 原子顶层补丁 / 原子集合实体事务
//! - `config:updateMode` → [`config_update_mode`]
//! - `config:setValue` → [`config_set_value`]
//! - `config:getPrivacyMode` / `config:setPrivacyMode` → [`config_get_privacy_mode`] / [`config_set_privacy_mode`]
//! - `privacy:setPassword` / `privacy:unlock` / `privacy:hasPassword` → [`privacy_set_password`] /
//!   [`privacy_unlock`] / [`privacy_has_password`]（scrypt 独立文件 privacy-lock.json + 存量 SHA-256 平滑迁移）
//!
//! F29：config_get 绝不下发隐私密码（privacyPassword 字段剥除）——对齐 Polaris。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use polaris_config_engine::user_config::{
    CustomAppPreset, NetworkProfile, ProxyMode, ProxyModeType, RuleResource,
};
use polaris_store::backup::{
    merge_categories, sanitize_unavailable_interface_bindings, BackupCategory,
    SHARED_DEPENDENCY_CONFLICT,
};
use polaris_store::fs::StdFs;
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::commands::privacy_auth;
use crate::commands::subscription::invalidate_validators_on_global_ua_change;
use crate::events::channel::{
    EVENT_CONFIG_CHANGED, EVENT_ENTER_PRIVACY_MODE, EVENT_EXIT_PRIVACY_MODE,
};
use crate::response::{ok_void, ApiResponse};
use crate::runtime::config::{ConfigManager, Decision, PreparedConfigEdit};
use crate::runtime::proxy::runtime_config::{
    HotConfigEditOutcome, RuntimeApplyReason, SavedEditScope, StagedSaveOwner, TakeoverApplyOwner,
};
use crate::runtime::proxy::{ProxyRuntime, StagedClassification, SwitchOutcome};
use crate::runtime::unlock::{
    selected_exit_changed, BroadcastSink, UnlockEventSink, UnlockRuntime,
};
use crate::runtime::AppRuntime;
use polaris_config_engine::builder::orchestration::stable_stringify;
use polaris_config_engine::user_config::effective_view::DEFAULT_FAKEIP_FILTER_LIST_VIEW_KEY;
use serde::Serialize;

mod hot_postcommit;
pub(crate) mod takeover_handoff;
use hot_postcommit::HotConfigPostcommit;

pub(crate) fn config_write_pending<T>() -> ApiResponse<T> {
    ApiResponse::err_with_code(
        "Previous configuration change still pending",
        "CONFIG_WRITE_BLOCKED_BY_PENDING",
    )
}

/// DNS dependency diagnostics may contain user-controlled identifiers. IPC gets a stable code only.
pub(crate) fn config_store_error<T>(error: polaris_store::StoreError) -> ApiResponse<T> {
    if let Some(code) = error.code() {
        return ApiResponse::err_with_code("DNS dependency is invalid or still in use", code);
    }
    ApiResponse::err(format!("{error}"))
}

/// 上游 `CONFIG_GET`：加载完整 UserConfig（剥除 privacyPassword）。
///
/// F1：缺省字段在此边界补成**生效值**（`bypassLANList` 的 27 条 `DEFAULT_BYPASS_LAN`、
/// `tunConfig` 的 `TunModeConfig::default()`、`tunConfig.inboundExcludeCidrs` 的 `[]`），
/// 使 UI 的各编辑器永远编辑真实清单 —— 否则首个按键会把前端兜底当用户清单持久化。
/// 语义逐字镜像生成侧生效值，对 builder 透明；机制与守卫见 `user_config::effective_view` 模块头。
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub fn config_get(state: State<'_, AppRuntime>) -> ApiResponse<Value> {
    crate::ui_read::UiReadDispatch::from_owner(state.inner()).config_snapshot()
}

/// 磁盘配置 → **渲染端看到的那一份**的投影。`config_get` 的下发形，也是 [`config_version`] 的定义域。
///
/// # 为什么必须抽出来（而不是让 `config_get` 内联这两步）
///
/// 乐观并发的版本号两侧各算（spec §3.7）：前端对 `config:get` 拿到的 config 算 FNV 短 hash，
/// 后端对磁盘现值算。两边算的若不是**同一份文档**，版本恒不等 ⇒ 每一次带 `base_version` 的保存
/// 都返 conflict，功能整体失效。而 `config_get` 恰好不是原样下发：
///
///  - `strip_privacy_secrets`：设过隐私密码的机器上，磁盘有 `privacyPasswordHash`、前端没有；
///  - `ensure_effective_config`：磁盘缺 `bypassLANList` / `tunConfig` / `tunConfig.inboundExcludeCidrs`
///    时，前端拿到的是补齐后的生效值。
///
/// 两条都足以让「hash 磁盘」与「hash 前端那份」系统性分叉。故版本的定义域**只能**是本投影。
///
/// **新增注入一律加进 `ensure_effective_config`，不要在这里再并列一行** —— 那份表
/// （`INJECTED_FIELD_PATHS`）同时是前端 SoT 守卫的取材面，绕过它注入的字段守卫管不到。
pub(crate) fn apply_frontend_view(cfg: &mut Value) {
    // F29：绝不下发隐私密码（历史残留明文 `privacyPassword` + salted hash `privacyPasswordHash`）。
    strip_privacy_secrets(cfg);
    // 本机 mesh 账本是后端权威状态；排除于前端快照和 configVersion。
    // 策略意图仍可见，供专用预览 UI 读取，但普通保存没有修改权。
    if let Some(object) = cfg.as_object_mut() {
        object.remove(polaris_store::mesh_guard::STATE_KEY);
    }
    // 生效值注入：前端因此一条默认都不必（也不许）自己兜底。根因与机制见该模块头注。
    polaris_config_engine::user_config::effective_view::ensure_effective_config(cfg);
}

/// 「本平台这份配置下，TUN 实际排除了哪些网段」。
///
/// # 为什么是一个 command，而不是在前端算或写几条平台说明
///
/// `bypassLANList` 与 `tunConfig.inboundExcludeCidrs` 两张表长得一样、都叫"排除"，
/// 但**谁在本平台真的进 TUN 是平台相关的**（win32 两张都进、darwin 只进后者、Linux 一张都不进），
/// 而界面上没有任何提示。2026-09-08 的现场就栽在这上面：macOS 用户按外部建议往
/// `bypassLANList` 填自建 tailnet 网段，那张表在 mac 上**根本不喂 TUN**，填了等于没填。
///
/// 补几条"本平台这张表喂给谁"的文案是**表同步型补丁**：手写映射要与 `build_inbounds` 的
/// `if` 分支两处维护，漂了不会红。故这里不解释规则、直接给结果 —— 跑真正的 `build_inbounds`，
/// 把交给内核的那一份读回来（判据由代码持有，没有第二份可漂）。
///
/// 平台与本机网段取 `runtime::proxy::platform_contracts` 的**同一对函数**，不另探一次：
/// darwin 分支要用 `own_lan_cidrs` 做减法，两处各探一次就会出现"预览与实际差几条"。
///
/// 只读、无副作用（不落盘、不起核、不碰运行中的配置）。
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub fn tun_exclusion_preview(state: State<'_, AppRuntime>) -> ApiResponse<Value> {
    let cfg = match state.config().load_full() {
        Ok(c) => c,
        Err(e) => return ApiResponse::err(format!("{e}")),
    };
    let user_config: polaris_config_engine::user_config::UserConfig =
        match serde_json::from_value(cfg.clone()) {
            Ok(c) => c,
            Err(e) => {
                return ApiResponse::err_with_code(
                    format!("配置解析失败: {e}"),
                    "TUN_EXCLUSION_PREVIEW_BAD_CONFIG",
                )
            }
        };
    let preview = polaris_config_engine::builder::tun_exclusion_preview::preview_tun_exclusion(
        &user_config,
        crate::runtime::proxy::platform_contracts::platform_tag(),
        crate::runtime::proxy::platform_contracts::enumerate_own_lan_cidrs(),
        // Filter against saved D, not a naked ID snapshot from running R.
        // Compatible LastKnown planning is preserved without certifying membership.
        state.proxy().observed_tailnet_for_config(&cfg),
    );
    match serde_json::to_value(&preview) {
        Ok(v) => ApiResponse::ok(v),
        Err(e) => ApiResponse::err(format!("预览序列化失败: {e}")),
    }
}

/// 系统 DNS 接管**挤掉了谁**（只读报告）。
///
/// # 为什么需要一条专门的报告
///
/// macOS 的接管是把**所有**网络服务的 DNS 改成受控 IP。于是另一个 VPN 装的解析器
/// （Tailscale 的 `100.100.100.100`、公司 VPN 的内网解析器…）被整个挤掉 —— 用户侧表现是
/// 「tailnet IP 通、域名不通」，而应用内此前**没有任何提示**，日志也要用户会翻才看得到。
///
/// 2026-09-08 的现场就是这个形态，且那台设备不在报障人手里（只有录屏）——
/// 应用内能看见的一句话，是这类远程报障唯一可读的观测面。
///
/// 观测取接管**发生时**的 `scutil --dns` 快照（`networksetup -getdnsservers` 看不见
/// NetworkExtension 装的解析器，用它判会恒空，判据见 `SystemDnsController::set_dns`）。
/// 未接管 / 已还原 / 不接管的平台 ⇒ 空数组。
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub fn dns_takeover_report(state: State<'_, AppRuntime>) -> ApiResponse<Value> {
    ApiResponse::ok(json!({
        "displacedResolvers": state.proxy().displaced_dns_resolvers(),
    }))
}

/// 本机**其它**隧道（Tailscale / 公司 VPN / ZeroTier …）与 Polaris 争不争同一网段（只读报告）。
///
/// # 为什么需要它
///
/// 2026-09-08 的现场：用户跑着自建 Tailscale 控制面（tailnet 前缀 `32.0.0.0/24`），
/// 与 Polaris 的 TUN 冲突 —— 而应用内**没有任何观测面**能看见"本机还有别的隧道"这件事。
/// 探测与判定两个模块当时都写完了，只是生产里一个调用点都没有，对用户而言等于不存在。
///
/// # 返回的是 `status` 分支，不是一个冲突数组
///
/// 「没探成」与「没冲突」必须分得开：本平台无探测实现（macOS/Windows）、探测命令失败、
/// 本次不是 TUN 模式 / 核没起过，三种情形各有独立 `status` 且**不带 `conflicts` 键**。
/// 带一个空数组的话，渲染端最自然的 `conflicts.length === 0` 会把它读成一句自信的
/// 「无冲突」—— 而报障那台恰恰是 macOS，即无探测实现那一支。
///
/// 判据面刻意窄（只认 FakeIP / 组网段 / TUN 地址三类相交，「未被排除」不算冲突）：
/// 理由见 `builder::tunnel_conflict` 模块头注 —— 逢隧道必报的告警会被无视或删掉。
///
/// 只读、无副作用（不落盘、不起核、不碰运行中的配置；探测本身是起核后的后台腿，本命令只取快照）。
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub fn tunnel_conflict_report(state: State<'_, AppRuntime>) -> ApiResponse<Value> {
    ApiResponse::ok(state.proxy().tunnel_conflict_report())
}

/// Polaris **自己的**两个 endpoint 节点争不争同一网段（只读报告）。
///
/// 与 [`tunnel_conflict_report`] 成对、射程不重叠：那条问的是「本机**别的**隧道与我撞不撞」，
/// 本条问的是「我自己配的这几个组网节点之间撞不撞」。两件事的成因、自救动作都不一样。
///
/// # 为什么需要它
///
/// 此前「至多一个 Tailscale 节点」是前端的一道**创建期硬闸**，理由写着「所有 tailnet 共用
/// 100.64.0.0/10」。那个前提已被真控制面实测推翻（自建 headscale 实测把地址发成 `32.0.0.28`，
/// 与官方段不相交）⇒ 闸撤掉。但撤闸不等于冲突不存在：同一个 tailnet 的两个账号仍然真的撞车。
///
/// 而**创建时判不了相交** —— 新建节点还没连上控制面，它的 tailnet 前缀不可知。
/// 判据因此搬到有真值的这一端：运行期观测地址（`ProxyRuntime::observed_tailnet_snapshot`）
/// 一路喂进 `builder::endpoint_routes::endpoint_force_route_report`，按**块 0c 的同一套腿选择 +
/// 同一次结算**算出「谁和谁撞了、撞在哪一段、谁输了、谁因此零覆盖」。
///
/// 生成侧此前只有一个计数 + 一条 warn：它说得出「有 N 段被重复声明」，说不出「哪个节点因此
/// 一条流量都收不到」。而后者才是用户能看见的那个故障 —— 节点活着、engaged、用户以为它在工作。
///
/// # 每条结论都带它的**证据强度**
///
/// 逐节点的 `hasObservation` 位必须消费：Tailscale 的段集恒含两条硬编码默认常量，**没有观测时
/// 两个节点的段必然完全重合**。那不是「账号撞车」的证据，只是两份一样的猜测。把它读成撞车，
/// 就是拿想象中的值当判据 —— 正是本轮要终结的那类错误。
///
/// 只读、无副作用（不落盘、不起核、不碰运行中的配置）。核没起过 ⇒ 观测面为空，报告照常给出，
/// 只是每条 `hasObservation` 都是 `false`。
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub fn endpoint_force_route_report(state: State<'_, AppRuntime>) -> ApiResponse<Value> {
    let cfg = match state.config().load_full() {
        Ok(c) => c,
        Err(e) => return ApiResponse::err(format!("{e}")),
    };
    let user_config: polaris_config_engine::user_config::UserConfig =
        match serde_json::from_value(cfg.clone()) {
            Ok(c) => c,
            Err(e) => {
                return ApiResponse::err_with_code(
                    format!("配置解析失败: {e}"),
                    "ENDPOINT_FORCE_ROUTE_REPORT_BAD_CONFIG",
                )
            }
        };
    #[cfg(target_os = "android")]
    let tailnet_rules_dir = {
        let status = state.proxy().status();
        status
            .running
            .then(|| state.proxy().live_rule_directories(status.main_generation))
            .flatten()
            .map(|(_, tailnet)| tailnet)
            .unwrap_or_default()
    };
    #[cfg(not(target_os = "android"))]
    let tailnet_rules_dir = state
        .config()
        .dir()
        .join(polaris_config_engine::builder::endpoint_routes::TAILNET_RULES_DIR_NAME);
    let report = polaris_config_engine::builder::endpoint_routes::endpoint_force_route_report(
        &user_config,
        // Use the same target-bound planning projection as startup/TUN preview.
        &state.proxy().observed_tailnet_for_config(&cfg),
        &tailnet_rules_dir.to_string_lossy(),
    );
    match serde_json::to_value(&report) {
        Ok(v) => ApiResponse::ok(v),
        Err(e) => ApiResponse::err(format!("报告序列化失败: {e}")),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedMeshRouteReport {
    #[serde(flatten)]
    pub(crate) report: polaris_config_engine::builder::endpoint_routes::MeshRouteReport,
    pub(crate) matching_saved_config_version: Option<String>,
}

/// 本轮实际生成的 mesh force-route 候选与所引用文件的只读诊断。
/// 没有同代 ready+文件加载证据时返回 persistedUnknown；文件写入不等于内核 reload ACK。
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub async fn mesh_route_report(
    state: State<'_, AppRuntime>,
) -> Result<ApiResponse<SavedMeshRouteReport>, ()> {
    use polaris_config_engine::builder::endpoint_routes::{
        resolve_mesh_route_snapshot, MeshRouteConfigSource,
    };
    #[cfg(any(target_os = "android", target_os = "ios"))]
    state.proxy.refresh_mesh_route_sources().await;
    // Keep the lifecycle fence separate from the config that produced the evidence.
    let before = state.proxy().running_config_snapshot();
    let saved_revision = state.config().saved_revision();
    let status_before = state.proxy().status();
    let generation_before = state.proxy().core_generation();
    let saved = state.config().current().ok();
    let mut bound = state.proxy().mesh_route_report(saved.as_ref());
    let status_after = state.proxy().status();
    let generation_after = state.proxy().core_generation();
    if before != state.proxy().running_config_snapshot()
        || saved_revision != state.config().saved_revision()
        || generation_before != generation_after
        || status_before.start_time != status_after.start_time
        || (before.is_none()
            && bound.report.snapshot.config_source == MeshRouteConfigSource::Running)
    {
        let mut report = bound.report;
        let total = report.total_candidate_count;
        let reasons = report.unknown_reasons;
        report.snapshot.snapshot_stale = true;
        bound.report = resolve_mesh_route_snapshot(report.snapshot);
        bound.report.total_candidate_count = total;
        bound.report.unknown_reasons = reasons;
        bound.matching_saved_config_version = None;
    }
    Ok(ApiResponse::ok(bound))
}

/// 配置的**内容版本**（spec §2.3.3）：渲染端投影经 `stable_stringify` 后取 FNV-1a 32 位短 hash。
///
/// 不用 mtime（同秒两次写可能相等），不用自增计数（进程重启即失忆）。
///
/// # 与前端 `configBaseVersion` 的逐字节等价（`ui/src/lib/staged-config.ts`）
///
/// 两侧各算、不走 IPC 往返，故实现必须逐位对齐，三处易错点：
///
///  1. **哈希单元是 UTF-16 code unit**，不是 UTF-8 字节 —— JS 侧是 `text.charCodeAt(i)`。
///     故此处走 `encode_utf16()`；写成 `bytes()` 会在任何非 ASCII 字符串（节点名、备注）上分叉。
///  2. **乘法回绕**：JS 侧 `Math.imul` 是 32 位有符号回绕乘 ⇒ 此处 `wrapping_mul`。
///  3. **序列化必须同源**：`stable_stringify` 键序无关、数组保序，与前端 `stableStringify` 同规。
///
/// 由 `ui/src/contracts/config-version.fixture.json` 的双侧固定 fixture 锁住（值一致性，非表一致性）。
///
/// # 已知边界（不在本轮射程）
///
/// serde_json 把「JSON 字面量带小数点的整数」（`5000.0`）序列化回 `5000.0`，而 JS `JSON.stringify`
/// 输出 `5000` ⇒ 该形态下两侧分叉。config 里唯一的浮点字段是 `dnsConfig.dnsTimeoutMs`，其写入路径
/// （前端提交 / `sanitize_dns_config` 取整成 i64）都产出整数字面量，故只有**手改 config.json 写成
/// `5000.0`** 才够得着。后果是保存恒返 conflict（不丢数据、不误写），不是静默错值。
pub(crate) fn config_version(cfg: &Value) -> String {
    let mut view = cfg.clone();
    apply_frontend_view(&mut view);
    config_content_hash(&view)
}

/// Freeze both identities at the generation gate. The full version is for diagnostics;
/// only generator inputs and the two raw mesh policy/ownership records bind the badges.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct MeshRouteConfigBinding {
    pub(crate) version: String,
    pub(crate) route_digest: String,
}

impl MeshRouteConfigBinding {
    pub(crate) fn new(raw: &Value) -> Self {
        use polaris_config_engine::user_config::UserConfig;
        use polaris_store::mesh_guard::{POLICY_KEY, STATE_KEY};

        let mut view = raw.clone();
        let ledger = view
            .as_object_mut()
            .and_then(|fields| fields.remove(STATE_KEY));
        apply_frontend_view(&mut view);
        let version = config_content_hash(&view);
        if let Some(fields) = view.as_object_mut() {
            fields.retain(|key, _| {
                key == POLICY_KEY || UserConfig::FIELD_NAMES.contains(&key.as_str())
            });
            if let Some(ledger) = ledger {
                fields.insert(STATE_KEY.into(), ledger);
            }
        }
        let route_digest = polaris_updater::sha256_hex(
            polaris_config_engine::builder::orchestration::stable_stringify_owned(view).as_bytes(),
        );
        Self {
            version,
            route_digest,
        }
    }
}

/// 版本函数的**纯哈希那一半**（与前端 `configBaseVersion` 逐位对齐的就是这个函数）。
///
/// 与 [`config_version`] 拆开是为了让跨语言 fixture 锁只锁哈希、不受渲染端投影的干扰：
/// 投影是「哪一份文档」的问题，哈希是「怎么算」的问题，两者各有各的门，混在一起会让
/// fixture 被迫写成「已投影形」，而那个前提读者无从校验。
fn config_content_hash(cfg: &Value) -> String {
    config_content_hash_from_canonical(&stable_stringify(cfg))
}

/// Compute the same content version when the caller already has the stable JSON text.
pub(crate) fn config_content_hash_from_canonical(text: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in text.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

/// `config:save` 的结果（spec §2.3.3）。
///
/// **conflict 不是错误**：它不走 `ApiResponse::err`，因为「磁盘在你编辑期间被别人改了」是一个
/// 正常结局 —— 前端据此走合并腿（Q8-b），而不是弹一个报错。走 err 会让它和「落盘 IO 失败」
/// 挤在同一条通道里，前端只能靠 message 文本区分，那是最脆的一种分派。
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum SaveOutcome {
    /// 已落盘。`config` 是实际写盘规范形的渲染端投影；前端必须拿它而不是提交前 `merged` 刷新
    /// baseline，否则后端归一/派生字段会让下一批编辑基于一份磁盘上从未存在过的对象。
    Saved {
        version: String,
        config: Value,
        #[serde(rename = "runtimeApply", skip_serializing_if = "Option::is_none")]
        runtime_apply: Option<Value>,
        #[serde(rename = "savedOffline", skip_serializing_if = "std::ops::Not::not")]
        saved_offline: bool,
    },
    /// 磁盘现值 ≠ `base_version` ⇒ **一个字节都没写**。`diskVersion` 供前端定位它该基于哪一版重放。
    #[serde(rename_all = "camelCase")]
    Conflict { disk_version: String },
    /// No write occurred. Render or keep the explicit draft for this edit.
    #[serde(rename_all = "camelCase")]
    NeedsManual { reasons: Vec<RuntimeApplyReason> },
    /// Earlier work is awaiting confirmation. This edit has not been classified.
    BlockedByPending,
    /// No write occurred. Retry after authority or native settings are available.
    Retryable {
        #[serde(skip_serializing_if = "Vec::is_empty")]
        reasons: Vec<RuntimeApplyReason>,
    },
    /// The authenticated planner or a native validation rejected the edit before saving.
    Rejected {
        #[serde(skip_serializing_if = "Vec::is_empty")]
        reasons: Vec<RuntimeApplyReason>,
    },
}

const CONFIG_BASE_VERSION_REQUIRED: &str = "CONFIG_BASE_VERSION_REQUIRED";

/// 上游 `CONFIG_SAVE`：保存 UserConfig + 广播 event:configChanged。
///
/// `autoApply` authorizes a safe HOT transaction for this exact staged save. The
/// save preceding an explicit Apply keeps `deferRestart` and does not auto-apply.
///
/// `baseVersion` 是整份保存的必填并发基准。即时控件改走 [`config_patch`]；因此不存在一个合理的
/// “无版本整份覆盖”调用者。缺失时 fail-closed，避免未来入口把旧快照重新接回。
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub async fn config_save(
    app: AppHandle,
    state: State<'_, AppRuntime>,
    config: Value,
    defer_restart: Option<bool>,
    base_version: Option<String>,
    auto_apply: Option<bool>,
    hot_only: Option<bool>,
) -> Result<ApiResponse<SaveOutcome>, ()> {
    if base_version.is_none() {
        log::warn!("config:save 缺少 baseVersion，拒绝无版本整份覆盖");
        return Ok(ApiResponse::err_with_code(
            crate::i18n::t(
                crate::i18n::app_lang(&app),
                crate::i18n::key::NATIVE_UNKNOWN_ERROR,
            ),
            CONFIG_BASE_VERSION_REQUIRED,
        ));
    }
    if let Some(base) = base_version
        .as_deref()
        .filter(|_| hot_only.unwrap_or(false))
    {
        return Ok(config_save_hot_only(&app, &state, config, base).await);
    }
    // 本地转 mut 而非参数上写 `mut config`：check-ipc-args.mjs 的 Rust 形参解析不 strip `mut`，会把
    // 参数名误读成 `mut config` 从而要求前端多传该键（运行期 Tauri 其实 strip 了、无害，但 CI 门会红）。
    let mut config = config;
    let auto_apply = auto_apply.unwrap_or(false);
    // 暂存保存或旧核仍在时不能立即清资源/state。
    // 后者覆盖将来新增的直写入口，避免把安全性押在“前端一定经过暂存层”这一条接线上。
    let defer_cleanup = cfg!(target_os = "ios")
        || auto_apply
        || defer_restart.unwrap_or(false)
        || state.proxy().status().running;
    // Both Save and Apply advance the saved revision. Keep the old receipt
    // bound to its revision and intent until the running baseline is settled.
    let Some(serial) = state.proxy.lock_config_write().await else {
        return Ok(ApiResponse::ok(SaveOutcome::BlockedByPending));
    };
    let (mut outcome, previous) = match config_save_core(
        state.config(),
        &mut config,
        base_version.as_deref(),
        defer_cleanup,
    ) {
        // 冲突腿**不广播、不入核**：磁盘没变，广播出去只会让所有窗口把一份从未落盘的配置当现值。
        Ok((outcome @ SaveOutcome::Conflict { .. }, _)) => return Ok(ApiResponse::ok(outcome)),
        Ok(saved) => saved,
        Err(error) => return Ok(config_store_error(error)),
    };
    // 不清 staged marker。前端回包后按在途新编辑的实况更新；回包丢失时保留跨入口保护。
    let owner = if auto_apply {
        let owner = previous.as_ref().and_then(|save| {
            let owner = StagedSaveOwner::capture(state.proxy(), save.revision);
            state
                .config()
                .try_with_saved_commit(|latest| {
                    (latest == &config && state.config().saved_revision() == save.revision)
                        .then_some(owner)
                })
                .ok()
                .flatten()
        });
        emit_config_changed_signal(&app);
        owner
    } else {
        broadcast_config_changed_with(&app, &config, defer_restart.unwrap_or(false));
        None
    };
    drop(serial);
    invalidate_unlock_on_exit_change(
        state.unlock(),
        &BroadcastSink::new(&app),
        state.proxy().status().running,
        previous
            .as_ref()
            .and_then(|save| save.previous.get("selectedServerId"))
            .and_then(Value::as_str),
        config.get("selectedServerId").and_then(Value::as_str),
    );
    if auto_apply {
        if let (Some(owner), Some(previous), SaveOutcome::Saved { runtime_apply, .. }) =
            (owner, previous, &mut outcome)
        {
            *runtime_apply = Box::pin(state.proxy.apply_staged_save_if_current(
                previous.previous,
                config,
                owner,
                true,
                |current| apply_process_config_projections(&app, current),
            ))
            .await
            .and_then(|receipt| serde_json::to_value(receipt).ok());
        } else {
            state.proxy().push_pending_changes();
        }
    }
    Ok(ApiResponse::ok(outcome))
}

fn prepare_full_save_candidate(current: &Value, next: &mut Value) -> usize {
    preserve_implicit_bypass_lan_list(current, next);
    preserve_server_owned_secrets_from(current, next);
    enforce_backend_authoritative_fields_from(current, next);
    crate::commands::server::prune_recent_server_ids_to_existing(next);
    sync_traffic_rules_projection(next);
    invalidate_validators_on_global_ua_change(current, next)
}

fn preserve_implicit_bypass_lan_list(current: &Value, next: &mut Value) {
    use polaris_config_engine::user_config::system_proxy_bypass::ensure_bypass_lan_list;

    let key = "bypassLANList";
    let stored = current.get(key);
    let Some(next) = next.as_object_mut().filter(|next| {
        stored.is_none_or(Value::is_null) && next.get(key).is_some_and(Value::is_array)
    }) else {
        return;
    };
    // Compare with the previous view. Turning bypass back on must not persist the empty
    // list displayed while it was off, since omission enables the defaults again.
    let mut previous_view = json!({"bypassLAN": current.get("bypassLAN")});
    ensure_bypass_lan_list(&mut previous_view);
    if next.get(key) != previous_view.get(key) {
        return;
    }
    if let Some(value) = stored {
        next.insert(key.to_owned(), value.clone());
    } else {
        next.remove(key);
    }
}

async fn config_save_hot_only(
    app: &AppHandle,
    state: &AppRuntime,
    submitted: Value,
    base_version: &str,
) -> ApiResponse<SaveOutcome> {
    let config = state.config();
    let ((conflict, invalidated), edit) = match config.prepare_config_edit(|current| {
        let disk_version = config_version(current);
        if base_version != disk_version {
            return Decision::Skip((Some(disk_version), 0));
        }
        let mut next = submitted;
        let invalidated = prepare_full_save_candidate(current, &mut next);
        *current = next;
        Decision::Write((None, invalidated))
    }) {
        Ok(prepared) => prepared,
        Err(error) => return config_store_error(error),
    };
    let Some(edit) = edit else {
        let disk_version = conflict.expect("skipped prospective edit has a conflict version");
        return ApiResponse::ok(SaveOutcome::Conflict { disk_version });
    };
    match Box::pin(state.proxy.apply_hot_config_edit(&edit)).await {
        Ok(HotConfigEditOutcome::NeedsManual(reasons)) => {
            ApiResponse::ok(SaveOutcome::NeedsManual { reasons })
        }
        Ok(HotConfigEditOutcome::BlockedByPending) => {
            ApiResponse::ok(SaveOutcome::BlockedByPending)
        }
        Ok(HotConfigEditOutcome::Retryable) => {
            ApiResponse::ok(SaveOutcome::Retryable { reasons: vec![] })
        }
        Ok(HotConfigEditOutcome::HostOwnershipChanged(reasons)) => {
            ApiResponse::ok(SaveOutcome::Retryable { reasons })
        }
        Ok(HotConfigEditOutcome::Rejected(reasons)) => {
            ApiResponse::ok(SaveOutcome::Rejected { reasons })
        }
        Ok(HotConfigEditOutcome::Conflict) => match config.with_current(config_version) {
            Ok(disk_version) => ApiResponse::ok(SaveOutcome::Conflict { disk_version }),
            Err(error) => config_store_error(error),
        },
        Ok(HotConfigEditOutcome::Saved {
            runtime_apply,
            revision,
            saved_offline,
        }) => {
            HotConfigPostcommit::new(revision, edit.previous != edit.candidate).publish(
                |saved_revision| config.saved_revision() == saved_revision,
                || log_invalidated_validators(invalidated),
                || {
                    apply_process_config_projections(app, &edit.candidate);
                    invalidate_unlock_on_exit_change(
                        state.unlock(),
                        &BroadcastSink::new(app),
                        state.proxy().status().running,
                        edit.previous
                            .get("selectedServerId")
                            .and_then(Value::as_str),
                        edit.candidate
                            .get("selectedServerId")
                            .and_then(Value::as_str),
                    );
                },
                || emit_config_changed_event(app),
                || {
                    #[cfg(mobile)]
                    spawn_config_pending_push(&state.proxy);
                },
            );
            let mut frontend = edit.candidate;
            apply_frontend_view(&mut frontend);
            ApiResponse::ok(SaveOutcome::Saved {
                version: config_content_hash(&frontend),
                config: frontend,
                runtime_apply: runtime_apply.and_then(|receipt| serde_json::to_value(receipt).ok()),
                saved_offline: saved_offline && config.saved_revision() == revision,
            })
        }
        Err(error) => config_store_error(error),
    }
}

/// `CONFIG_CLASSIFY_STAGED`（spec §2.3.4）：候选配置**若现在落盘**会走哪条腿。
///
/// **只读、零副作用**：不落盘、不碰核、不 emit。用于暂存层在保存**之前**逐条标注
/// 「已生效 / 保存后待应用」（FR-9），从而解释「5 项待保存 → 保存 → 2 项待应用」这个转移。
///
/// 本地预览复用选择器和结构变更判定。需要运行核协商的变更由保存时的 Core Plan 确认。
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub fn config_classify_staged(
    state: State<'_, AppRuntime>,
    config: Value,
) -> ApiResponse<StagedClassification> {
    ApiResponse::ok(state.proxy().classify_staged(&config))
}

/// 主窗暂存区的跨入口镜像。正文不跨 IPC；后端只记 pending + 节点 id 遮罩，供托盘、自动连接和
/// 自动故障切换在无渲染端参与时 fail-closed。`node_ids=Some([])` 明确表达“草稿存在但未改节点”；
/// `None` 只用于旧调用方，按节点范围未知处理。
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub fn config_set_staged_pending(
    state: State<'_, AppRuntime>,
    pending: bool,
    node_ids: Option<Vec<String>>,
) -> ApiResponse<()> {
    state
        .config()
        .set_staged_pending_snapshot(pending, node_ids);
    ok_void()
}

/// 即时配置编辑的原子补丁：只替换本次明确提交的顶层字段，未触及字段始终保留锁内最新磁盘值。
///
/// 这与 [`config_save`] 的整份快照语义刻意分开：主窗口、托盘、订阅 scheduler 是并发写入者，拿一份
/// 打开页面时的旧快照整份覆盖，即使写锁正确也会“串行地丢更新”。即时控件只需要提交变动字段；需要
/// 整份事务的暂存保存则继续使用 `config_save + baseVersion` 做冲突裁决。
fn config_patch_core(
    config: &ConfigManager,
    patch: serde_json::Map<String, Value>,
) -> Result<(Option<String>, Value, bool), polaris_store::StoreError> {
    config_patch_with_previous(config, patch, None)
}

fn config_patch_with_previous(
    config: &ConfigManager,
    patch: serde_json::Map<String, Value>,
    previous: Option<&mut Value>,
) -> Result<(Option<String>, Value, bool), polaris_store::StoreError> {
    config_edit_core(config, move |next| {
        if patch.is_empty() {
            return false;
        }
        if let Some(previous) = previous {
            *previous = next.clone();
        }
        next.as_object_mut()
            .expect("validated UserConfig root must be an object")
            .extend(patch);
        true
    })
}

// This boundary is local to CONFIG_PATCH. Unknown fields and settings observed
// by the runtime keep the existing path, including legacy controls outside UserConfig.
fn is_app_patch_key(key: &str) -> bool {
    matches!(
        key,
        "language"
            | "uiTheme"
            | "periodicSpeedTestEnabled"
            | "speedTestConcurrency"
            | "speedTestMeteredPolicy"
            | "ruleResourceAutoUpdate"
            | "ruleResourceUpdateIntervalHours"
            | "autoUpdateSubscriptionOnStart"
            | "subscriptionUpdateIntervalHours"
            | "subscriptionProxyPolicy"
            | "desktopNotifications"
            | "autoStart"
            | "silentStart"
            | "autoConnect"
            | "minimizeToTray"
            | "autoLightweightMode"
            | "keepTrayMenuWarm"
            | "rememberWindowSize"
            | "hardwareAcceleration"
            | "windowEffects"
            | "autoCheckUpdate"
            | "autoDownloadUpdate"
            | "appUpdateChannel"
            | "autoSwitchNode"
            | "mainSessionViaProxy"
            | "ghProxyPrefix"
            | "autoPrivacyMode"
    )
}

fn app_only_config_patch(previous: &Value, saved: &Value) -> bool {
    let (Some(previous), Some(saved)) = (previous.as_object(), saved.as_object()) else {
        return false;
    };
    previous
        .keys()
        .chain(saved.keys())
        .all(|key| is_app_patch_key(key) || previous.get(key) == saved.get(key))
}

fn prepare_takeover_edit(
    config: &ConfigManager,
    mode: ProxyModeType,
) -> Result<(bool, PreparedConfigEdit), polaris_store::StoreError> {
    let (corrected, edit) =
        config.prepare_config_edit(|next| Decision::Write(write_takeover_config(next, mode)))?;
    Ok((
        corrected,
        edit.expect("takeover edit always proposes a candidate"),
    ))
}

fn write_takeover_config(next: &mut Value, mode: ProxyModeType) -> bool {
    next["proxyModeType"] = json!(mode);
    crate::tray::apply_fake_ip_tun_entry(next)
}

type ConfigEdit = (Option<String>, Value, bool, u64);

fn config_edit_core(
    config: &ConfigManager,
    edit: impl FnOnce(&mut Value) -> bool,
) -> Result<(Option<String>, Value, bool), polaris_store::StoreError> {
    config_edit_with_revision(config, || true, edit).map(|committed| {
        let (old_selected, saved, changed, _) = committed.expect("unconditional edit");
        (old_selected, saved, changed)
    })
}

fn config_edit_with_revision(
    config: &ConfigManager,
    admitted: impl FnOnce() -> bool,
    edit: impl FnOnce(&mut Value) -> bool,
) -> Result<Option<ConfigEdit>, polaris_store::StoreError> {
    let (attempt, saved, revision) = config.update_with_cleanup_revision(true, |current| {
        if !admitted() {
            return Decision::Skip(None);
        }
        let old_selected = current
            .get("selectedServerId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut next = current.clone();
        if !edit(&mut next) {
            return Decision::Skip(Some((old_selected, false, current.clone())));
        }

        // 补丁入口同样经过全量保存的字段所有权与派生投影规则；否则换一个写入口就能绕过隐私保护、
        // 后端权威字段和 UA 验证器失效语义。
        preserve_server_owned_secrets_from(current, &mut next);
        enforce_backend_authoritative_fields_from(current, &mut next);
        crate::commands::server::prune_recent_server_ids_to_existing(&mut next);
        sync_traffic_rules_projection(&mut next);
        log_invalidated_validators(invalidate_validators_on_global_ua_change(
            current, &mut next,
        ));
        if next == *current {
            Decision::Skip(Some((old_selected, false, current.clone())))
        } else {
            *current = next;
            Decision::Write(Some((old_selected, true, current.clone())))
        }
    })?;

    let Some((old_selected, changed, transaction_view)) = attempt else {
        return Ok(None);
    };
    match (changed, saved) {
        (true, Some(saved)) => Ok(Some((old_selected, saved, true, revision))),
        // Skip 的返回快照与 old_selected 来自同一锁内事务；不要在解锁后再读一次，否则另一 writer
        // 可插入其间，让后续“出口是否变化”拿两份不属于同一时刻的值做比较。
        (false, None) => Ok(Some((old_selected, transaction_view, false, revision))),
        _ => unreachable!("config patch decision and persistence must agree"),
    }
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub async fn config_patch(
    app: AppHandle,
    state: State<'_, AppRuntime>,
    patch: Value,
) -> Result<ApiResponse<Value>, ()> {
    let Some(patch) = patch.as_object().cloned() else {
        return Ok(ApiResponse::err(crate::i18n::t(
            crate::i18n::app_lang(&app),
            crate::i18n::key::NATIVE_UNKNOWN_ERROR,
        )));
    };
    let enabling = patch.get("autoPrivacyMode") == Some(&Value::Bool(true));
    let mut previous = Value::Null;
    let capture_previous = patch.keys().any(|key| is_app_patch_key(key));
    let login_fallback_only = patch.len() == 1
        && patch
            .get("meshLoginFallbackDirect")
            .is_some_and(Value::is_boolean);
    let Some(serial) = state.proxy.lock_config_write().await else {
        return Ok(config_write_pending());
    };
    let fallback_generation = login_fallback_only.then(|| state.proxy().core_generation());
    let result = match privacy_enable_check(state.config(), enabling, || {
        config_patch_with_previous(
            state.config(),
            patch,
            capture_previous.then_some(&mut previous),
        )
    }) {
        Ok(result) => result,
        Err((message, code)) => return Ok(ApiResponse::err_with_code(message, code)),
    };
    if let Some(generation) = fallback_generation {
        let confirmed = match &result {
            Ok((_, saved, _)) => {
                state
                    .proxy()
                    .apply_saved_login_fallback_patch(saved, generation, &serial)
                    .await
            }
            _ => true,
        };
        let response =
            config_edit_response_with(&app, &state, result, |_| emit_config_changed_signal(&app));
        return Ok(if confirmed {
            response
        } else {
            ApiResponse::err_with_code(
                "设置已保存，但尚未确认运行核更新，请重试",
                "RUNTIME_PUBLICATION_UNCONFIRMED",
            )
        });
    }
    Ok(config_edit_response_with(&app, &state, result, |saved| {
        if app_only_config_patch(&previous, saved) {
            emit_config_changed_signal(&app);
            let proxy = state.proxy.clone();
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                proxy
                    .project_latest_saved_config(|current| {
                        apply_process_config_projections(&app, current)
                    })
                    .await;
            });
        } else {
            broadcast_config_changed(&app, saved);
        }
    }))
}

pub(crate) const CONFIG_TAKEOVER_BLOCKED_BY_PENDING: &str = "CONFIG_TAKEOVER_BLOCKED_BY_PENDING";

// Owns preparation through commit. Runtime admission acquires switch_serial internally.
pub(crate) static TAKEOVER_EDIT_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn takeover_conflict() -> ApiResponse<Value> {
    ApiResponse::err_with_code("接管配置已变更，请重新确认", "CONFIG_TAKEOVER_CONFLICT")
}

/// Home retains the confirmed owner path. Both trays use prospective hot admission.
#[allow(clippy::needless_pass_by_value, reason = "Tauri IPC owns its payload")]
#[tauri::command]
pub async fn config_set_takeover(
    app: AppHandle,
    state: State<'_, AppRuntime>,
    mode: ProxyModeType,
    preview: Option<bool>,
    expected_owner: Option<TakeoverApplyOwner>,
    hot_only: Option<bool>,
) -> Result<ApiResponse<Value>, ()> {
    let hot_only = hot_only.unwrap_or(false);
    if hot_only && (preview == Some(true) || expected_owner.is_some()) {
        return Ok(takeover_conflict());
    }
    if preview == Some(true) {
        if expected_owner.is_some() {
            return Ok(takeover_conflict());
        }
        return Ok(state.proxy().takeover_preview().map_or_else(
            takeover_conflict,
            |(owner, pending_apply)| {
                ApiResponse::ok(json!({"owner": owner, "pendingApply": pending_apply}))
            },
        ));
    }
    if let Some(expected) = expected_owner {
        let saved = takeover_handoff::save_after_confirmation(state.inner(), mode, expected);
        return Ok(match saved {
            Ok(Some(takeover_handoff::SavedTakeover {
                old_selected,
                config: mut cfg,
                changed,
                corrected,
                apply_owner,
            })) => {
                if changed {
                    emit_config_changed_signal(&app);
                }
                invalidate_unlock_on_exit_change(
                    state.unlock(),
                    &BroadcastSink::new(&app),
                    state.proxy().status().running,
                    old_selected.as_deref(),
                    cfg.get("selectedServerId").and_then(Value::as_str),
                );
                state.proxy().push_pending_changes();
                apply_frontend_view(&mut cfg);
                ApiResponse::ok(
                    json!({"config": cfg, "corrected": corrected, "owner": apply_owner}),
                )
            }
            Ok(None) => takeover_conflict(),
            Err(error) => config_store_error(error),
        });
    }
    let _serial = TAKEOVER_EDIT_SERIAL.lock().await;
    Ok(Box::pin(apply_takeover_edit(&app, &state, mode, hot_only)).await)
}

/// The caller holds `TAKEOVER_EDIT_SERIAL` before preparing the saved revision.
pub(crate) async fn apply_takeover_edit(
    app: &AppHandle,
    state: &AppRuntime,
    mode: ProxyModeType,
    hot_only: bool,
) -> ApiResponse<Value> {
    let (corrected, edit) = match prepare_takeover_edit(state.config(), mode) {
        Ok(prepared) => prepared,
        Err(error) => return config_store_error(error),
    };
    let proxy = &state.proxy;
    let owner = StagedSaveOwner::capture(proxy, edit.revision);
    let changed = edit.previous != edit.candidate;
    let mut auto_rebuilt = false;
    let pending_apply = match Box::pin(proxy.apply_hot_config_edit(&edit)).await {
        Ok(HotConfigEditOutcome::Saved {
            runtime_apply,
            saved_offline,
            ..
        }) => runtime_apply.map_or_else(
            || !saved_offline && proxy.pending_changes().pending_apply,
            |result| {
                auto_rebuilt = result.auto_rebuilt;
                result.pending_apply
            },
        ),
        Ok(HotConfigEditOutcome::NeedsManual(_)) if hot_only => {
            let mut config = edit.previous;
            apply_frontend_view(&mut config);
            return ApiResponse::ok(
                json!({"status": "needsManual", "config": config, "corrected": false}),
            );
        }
        Ok(HotConfigEditOutcome::NeedsManual(_)) => {
            match proxy.commit_manual_resource_edit(&edit, owner).await {
                Ok(Some(_)) => true,
                Ok(None) => return takeover_conflict(),
                Err(error) => return config_store_error(error),
            }
        }
        Ok(HotConfigEditOutcome::BlockedByPending) => {
            return ApiResponse::err_with_code(
                "请先处理当前待应用配置，再切换接管方式",
                CONFIG_TAKEOVER_BLOCKED_BY_PENDING,
            );
        }
        Ok(HotConfigEditOutcome::Conflict) => return takeover_conflict(),
        Ok(HotConfigEditOutcome::Retryable | HotConfigEditOutcome::HostOwnershipChanged(_)) => {
            return ApiResponse::err("暂时无法切换接管方式，请重试");
        }
        Ok(HotConfigEditOutcome::Rejected(_)) => {
            return ApiResponse::err("内核拒绝了接管方式配置");
        }
        Err(error) => return config_store_error(error),
    };
    if changed {
        emit_config_changed_signal(app);
        if pending_apply {
            proxy.push_pending_changes();
        }
    }
    let mut config = edit.candidate;
    apply_frontend_view(&mut config);
    ApiResponse::ok(
        json!({"status": "saved", "config": config, "changed": changed, "corrected": corrected, "pendingApply": pending_apply, "autoRebuilt": auto_rebuilt}),
    )
}

fn config_edit_response_with(
    app: &AppHandle,
    state: &AppRuntime,
    result: Result<(Option<String>, Value, bool), polaris_store::StoreError>,
    on_changed: impl FnOnce(&Value),
) -> ApiResponse<Value> {
    match result {
        Ok((old_selected, cfg, changed)) => {
            if changed {
                on_changed(&cfg);
            }
            invalidate_unlock_on_exit_change(
                state.unlock(),
                &BroadcastSink::new(app),
                state.proxy().status().running,
                old_selected.as_deref(),
                cfg.get("selectedServerId").and_then(Value::as_str),
            );
            let mut frontend = cfg;
            apply_frontend_view(&mut frontend);
            ApiResponse::ok(frontend)
        }
        Err(e) => config_store_error(e),
    }
}

/// 集合实体级变更。`config_patch` 的粒度是“整个顶层字段”，适合设置项；对 `appRules` 这类数组，
/// 前端拿旧数组做增删再整字段替换仍会串行地丢掉并发实体。实体事务在锁内最新数组上按主键 upsert/delete，
/// 且一次请求可携多条操作（删除自定义应用 + 清关联规则必须全成或全不成）。
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigEntityMutation {
    collection: String,
    entity_id: String,
    /// `null` = 删除；对象 = 按主键整体 upsert。
    value: Value,
}

fn entity_collection_primary_key(collection: &str) -> Option<&'static str> {
    match collection {
        "customAppPresets" => Some("id"),
        "appRules" => Some("appId"),
        _ => None,
    }
}

fn config_mutate_entities_core(
    config: &ConfigManager,
    mutations: &[ConfigEntityMutation],
) -> Result<(Value, bool), polaris_store::StoreError> {
    let (outcome, saved) = config.update_deferred_cleanup(|current| {
        let mut next = current.clone();
        let mut changed = false;
        for mutation in mutations {
            let Some(primary_key) = entity_collection_primary_key(&mutation.collection) else {
                return Decision::Skip(Err(polaris_store::StoreError::validation(
                    "unsupported config entity collection",
                )));
            };
            if mutation.entity_id.is_empty() {
                return Decision::Skip(Err(polaris_store::StoreError::validation(
                    "config entity id must not be empty",
                )));
            }

            let root = next
                .as_object_mut()
                .expect("validated UserConfig root must be an object");
            let collection = root
                .entry(mutation.collection.clone())
                .or_insert_with(|| Value::Array(Vec::new()));
            let Some(items) = collection.as_array_mut() else {
                return Decision::Skip(Err(polaris_store::StoreError::validation(
                    "config entity collection must be an array",
                )));
            };
            let position = items.iter().position(|item| {
                item.get(primary_key).and_then(Value::as_str) == Some(mutation.entity_id.as_str())
            });

            if mutation.value.is_null() {
                if let Some(position) = position {
                    items.remove(position);
                    changed = true;
                }
                continue;
            }
            if mutation.value.get(primary_key).and_then(Value::as_str)
                != Some(mutation.entity_id.as_str())
            {
                return Decision::Skip(Err(polaris_store::StoreError::validation(
                    "config entity value does not match its identity",
                )));
            }
            match position {
                Some(position) if items[position] == mutation.value => {}
                Some(position) => {
                    items[position] = mutation.value.clone();
                    changed = true;
                }
                None => {
                    items.push(mutation.value.clone());
                    changed = true;
                }
            }
        }

        if changed {
            *current = next;
            Decision::Write(Ok((true, current.clone())))
        } else {
            Decision::Skip(Ok((false, current.clone())))
        }
    })?;

    let (changed, transaction_view) = outcome?;
    match (changed, saved) {
        (true, Some(saved)) => Ok((saved, true)),
        (false, None) => Ok((transaction_view, false)),
        _ => unreachable!("entity mutation decision and persistence must agree"),
    }
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub fn config_mutate_entities(
    app: AppHandle,
    state: State<'_, AppRuntime>,
    mutations: Vec<ConfigEntityMutation>,
) -> ApiResponse<Value> {
    match config_mutate_entities_core(state.config(), &mutations) {
        Ok((mut cfg, changed)) => {
            if changed {
                broadcast_config_changed(&app, &cfg);
            }
            apply_frontend_view(&mut cfg);
            ApiResponse::ok(cfg)
        }
        Err(error) => {
            log::warn!("config:mutateEntities rejected: {error}");
            if error.code().is_some() {
                return config_store_error(error);
            }
            ApiResponse::err(crate::i18n::t(
                crate::i18n::app_lang(&app),
                crate::i18n::key::NATIVE_UNKNOWN_ERROR,
            ))
        }
    }
}

struct CommittedSave {
    previous: Value,
    revision: u64,
}

/// `config_save` 的可测核心（剥掉 `AppHandle`/`State`，单测能直接调）。
///
/// **抽出来是为了让测试走生产路径**：若测试自己调 `preserve_server_owned_secrets` 再 `save_full`，
/// 那么删掉生产代码里的回填调用测试照样绿 = 假绿（本仓刚因同类假绿漏掉一个隐私锁失效的洞）。
/// 让二者共用本函数后，回填与落盘的**顺序与配对**才真被测试锁住。
/// # 乐观并发校验为什么钉在**最顶端**（R6）
///
/// 下面三条策略都以「磁盘现值」为输入、并就地改写 `incoming`。校验若排在它们之后：
///  - `incoming` 已被回填/覆盖过 —— 冲突腿本该「一个字节都没动」，实际却交还了一份被改过的入参；
///  - 校验基准与「用户提交的到底是什么」之间多出一层后端自己刚加的东西，判据不再是纯粹的
///    「磁盘变没变」。
///
/// 由 `optimistic_conflict_touches_nothing` 钉住（把这段挪到三条策略之后即转红）。
fn config_save_core(
    config: &ConfigManager,
    incoming: &mut Value,
    base_version: Option<&str>,
    defer_cleanup: bool,
) -> Result<(SaveOutcome, Option<CommittedSave>), polaris_store::StoreError> {
    enum Attempt {
        Conflict { disk_version: String },
        Save { previous: Value },
    }

    let submitted = incoming.clone();
    let (attempt, saved, revision) =
        config.update_with_cleanup_revision(defer_cleanup, |current| {
            if let Some(base) = base_version {
                let disk_version = config_version(current);
                if base != disk_version {
                    return crate::runtime::config::Decision::Skip(Attempt::Conflict {
                        disk_version,
                    });
                }
            }

            // 与版本校验、字段合并取自同一份锁内旧态。命令层若在事务外先 `current()`，
            // 后台 writer 可插在两者之间，让出口缓存失效拿两个不同时刻的值比较。
            let mut next = submitted;
            // 三条基于磁盘真值的策略与版本校验、最终写入处在同一个 ConfigManager 写临界区：
            // 后台订阅/MRU 写不再能插进“校验通过 → 覆盖落盘”的窗口。
            log_invalidated_validators(prepare_full_save_candidate(current, &mut next));
            let previous = std::mem::replace(current, next);
            crate::runtime::config::Decision::Write(Attempt::Save { previous })
        })?;

    match attempt {
        Attempt::Conflict { disk_version } => Ok((SaveOutcome::Conflict { disk_version }, None)),
        Attempt::Save { previous } => {
            let saved = saved.expect("Decision::Write 必须返回已落盘配置");
            *incoming = saved.clone();
            let mut frontend = saved.clone();
            apply_frontend_view(&mut frontend);
            Ok((
                SaveOutcome::Saved {
                    version: config_version(&saved),
                    config: frontend,
                    runtime_apply: None,
                    saved_offline: false,
                },
                Some(CommittedSave { previous, revision }),
            ))
        }
    }
}

fn sync_traffic_rules_projection(config: &mut Value) {
    let traffic = config
        .get("trafficRules")
        .or_else(|| config.get("policyRules"))
        .or_else(|| config.get("customRules"))
        .and_then(Value::as_array)
        .cloned();
    let Some(traffic) = traffic else {
        return;
    };
    if let Some(root) = config.as_object_mut() {
        root.insert("trafficRules".to_string(), Value::Array(traffic.clone()));
        root.insert("policyRules".to_string(), Value::Array(traffic.clone()));
        root.insert("customRules".to_string(), Value::Array(traffic));
        root.insert("configSchemaVersion".to_string(), Value::from(4));
    }
}

// ── 全局订阅 UA 变更 → 条件 GET 验证器作废（config 写入侧的那一半）────────────────────
//
// per-sub UA 那一级由 `commands/subscription.rs` 的 `subscription_update` 收口；全局
// `subscriptionUserAgent` 的交互写入口都汇入本文件的全量保存或 patch 核心；兼容命令
// `config:setValue` 也复用 patch，不再自造第三套逻辑。判据本体（含「带 per-sub 覆盖的订阅不该被牵连」）收在
// `commands/subscription::invalidate_validators_on_global_ua_change` —— UA 的归一与优先级语义只有一份。

/// 全量保存腿：拿盘上旧配置与入参比全局 UA，变了就清受影响订阅的 `etag`/`lastModified`。
///
/// 读不到当前配置（首启无文件等）→ 无旧值可比，跳过（保守：判不准不误清，与同文件
/// `preserve_server_owned_secrets` / `enforce_backend_authoritative_fields` 同款取向）。
/// 备份导入腿的**落盘前收口**（三条策略 + 延迟清理保存），与 [`config_save_core`] 是同一条流水线的第三个入口。
///
/// # 为什么抽出来（理由与 [`config_save_core`] 逐字相同）
///
/// `backup_import_apply` 持 `State<'_, AppRuntime>` + `AppHandle`，单测构造不出 Tauri 运行时 ⇒ 若测试
/// 自己按顺序调那三个函数再 `save_full`，「命令里少挂一条」对测试是**恒绿**的（本仓已因同类假绿漏过
/// 隐私锁与后端权威字段两次）。收口成一个函数后，三条策略的**存在、顺序与落盘配对**才真被测试锁住。
///
/// # 三条策略各自守什么
///
/// 1. `preserve_server_owned_secrets`：备份文件不含隐私 hash（导出侧脱敏）→ 不回填 = 导入即拆锁；
/// 2. `enforce_backend_authoritative_fields`：外机的托盘 MRU / geo 元数据不得覆盖本机真值；
/// 3. [`invalidate_validators_on_global_ua_change`]：**这条腿此前缺失**。`subscriptionUserAgent` 按排除法
///    属 generalSettings 类（既不在 `DATA_FIELDS` 也不在 `EXCLUDED_FROM_BACKUP`，见 `store::backup`）⇒
///    勾了「通用设置」的导入就能改全局 UA，而本机订阅的 `etag`/`lastModified` 原样留着 ⇒ 机场按 UA 下发
///    变体时**恒 304**、新格式永远拿不到（与 `config:save` / `config:setValue` 两腿是同一个洞的第三条腿）。
///
/// 备份导入本身就是一次整类 Apply，但广播触发的旧核退出发生在保存之后。因此资源文件、应用图标、
/// Tailscale state 与 WARP 注销不能在这里立即执行；先写持久 journal，由 restart/start 在旧核消失后消费。
///
/// 文件读取/网卡枚举发生在锁外；按类别合并必须在此事务内以最新配置为基准。
/// 三类节点共用 `servers` 顶层数组，按旧快照的顶层差异重放会覆盖未选节点的并发修改；而备份与
/// 旧快照相同时差异为空，又会漏掉用户明确勾选的恢复。
pub(crate) struct BackupImportSaved {
    pub config: Value,
    pub previous: Value,
    pub restored_traffic_rules: bool,
    pub revision: u64,
    pub old_selected: Option<String>,
    pub skipped: Vec<BackupCategory>,
    pub unavailable_interface_bindings: usize,
}

impl BackupImportSaved {
    pub(crate) fn desktop_rule_restore_scope(
        &self,
        selected: &[BackupCategory],
        current_platform: &str,
    ) -> Option<SavedEditScope> {
        use BackupCategory::{AppRules, CustomRules, DnsResources, DnsRules};
        if !matches!(current_platform, "linux" | "darwin" | "win32") {
            return None;
        }
        let mut categories = Vec::new();
        for &category in selected {
            if self.skipped.contains(&category) {
                continue;
            }
            match category {
                AppRules | CustomRules | DnsRules | DnsResources => categories.push(category),
                _ => return None,
            }
        }
        (!categories.is_empty()).then_some(SavedEditScope::RuleRestore(categories))
    }
}

fn invalid_backup_rows<'a, T: Deserialize<'a>>(backup: &'a Value, key: &str) -> bool {
    backup[key].as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["id"].as_str().is_none_or(|id| id.trim().is_empty()) || T::deserialize(row).is_err()
        })
    })
}

pub(crate) fn backup_import_save_core(
    config: &ConfigManager,
    backup: &Value,
    selected: &[BackupCategory],
    available_interfaces: Option<&BTreeSet<String>>,
) -> Result<BackupImportSaved, polaris_store::StoreError> {
    let (outcome, saved, revision) = config.update_with_cleanup_revision(true, |latest| {
        // A portable policy has serverId references but no local epoch.
        // Restoring it needs a trusted old-owner scope snapshot and S4
        // lifecycle/state receipt. Keep every category unchanged until
        // that transaction exists; never bind foreign intent in this
        // ordinary merge or let a selected policy silently skip.
        if selected.contains(&BackupCategory::MeshRouting)
            && (backup.get("meshRouting").is_some() || backup.get("meshRoutePolicy").is_some())
        {
            return crate::runtime::config::Decision::Skip(Err(
                polaris_store::StoreError::validation(
                    "meshRouting restore requires a trusted owner-scope transaction",
                ),
            ));
        }
        let old_selected = latest
            .get("selectedServerId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let outcome = merge_categories(latest, backup, selected);
        if !outcome.conflicts.is_empty() {
            return Decision::Skip(Err(polaris_store::StoreError::validation(
                SHARED_DEPENDENCY_CONFLICT,
            )));
        }
        let mut next = outcome.config;
        let effective_selected: Vec<BackupCategory> = selected
            .iter()
            .copied()
            .filter(|category| !outcome.skipped.contains(category))
            .collect();
        // These tables can arrive without any rules. The DNS-only store projection
        // does not decode them, so reject unreadable rows before the atomic write.
        let restores_rules = effective_selected
            .iter()
            .any(|cat| matches!(cat, BackupCategory::CustomRules | BackupCategory::DnsRules));
        if restores_rules && invalid_backup_rows::<RuleResource>(backup, "ruleResources") {
            return Decision::Skip(Err(polaris_store::StoreError::validation(
                "invalidRuleResources",
            )));
        }
        if restores_rules && invalid_backup_rows::<NetworkProfile>(backup, "networkProfiles") {
            return Decision::Skip(Err(polaris_store::StoreError::validation(
                "invalidNetworkProfiles",
            )));
        }
        if effective_selected.contains(&BackupCategory::AppRules)
            && invalid_backup_rows::<CustomAppPreset>(backup, "customAppPresets")
        {
            return Decision::Skip(Err(polaris_store::StoreError::validation(
                "invalidCustomAppPresets",
            )));
        }
        let unavailable = available_interfaces.map_or(0, |names| {
            sanitize_unavailable_interface_bindings(&mut next, names, &effective_selected)
        });
        preserve_server_owned_secrets_from(latest, &mut next);
        enforce_backend_authoritative_fields_from(latest, &mut next);
        log_invalidated_validators(invalidate_validators_on_global_ua_change(latest, &mut next));
        let restored_traffic_rules = effective_selected.contains(&BackupCategory::CustomRules)
            && ["trafficRules", "routeRuleOrder"]
                .into_iter()
                .any(|key| latest.get(key) != next.get(key));
        let previous = std::mem::replace(latest, next);
        crate::runtime::config::Decision::Write(Ok((
            old_selected,
            previous,
            restored_traffic_rules,
            outcome.skipped,
            unavailable,
        )))
    })?;
    let (old_selected, previous, restored_traffic_rules, skipped, unavailable) = outcome?;
    Ok(BackupImportSaved {
        config: saved.expect("Decision::Write 必须返回已落盘配置"),
        previous,
        restored_traffic_rules,
        revision,
        old_selected,
        skipped,
        unavailable_interface_bindings: unavailable,
    })
}

/// 作废条数的统一日志（三条写腿共用；0 条不出声，避免每次保存都刷一行）。
fn log_invalidated_validators(n: usize) {
    if n > 0 {
        log::info!(
            "全局订阅 UA 变更 → 已作废 {n} 条订阅的条件 GET 验证器（下次更新走全量 GET，\
             不再因机场按 UA 下发变体而恒 304）"
        );
    }
}

/// 旧 `config:setValue` IPC 的**订阅 UA 感知**兼容腿。
///
/// # 为什么包在命令层而不是改 `ConfigManager::set_value`
///
/// `ConfigManager::set_value` 是与业务语义无关的通用顶层键写入器。把「订阅验证器」
/// 这种领域知识塞进去，等于让配置运行时依赖订阅模块的语义。命令层是既持 `ConfigManager`、
/// 又允许知道订阅语义的那一层，故收口在此。
///
/// 所有键共用 `current → 插键 → save`，使运行核存在时也能生成删除 journal；仅
/// [`SUBSCRIPTION_USER_AGENT_KEY`](super::subscription::SUBSCRIPTION_USER_AGENT_KEY) 在落盘前额外作废验证器（顺序同 [`config_save_core`]）。
fn set_value_with_ua_invalidation(
    config: &ConfigManager,
    key: &str,
    value: Value,
) -> Result<(Option<String>, Value, bool), polaris_store::StoreError> {
    // 兼容旧 IPC 名，但不保留第二套单键写实现：字段所有权、UA validator 失效、MRU 修剪、规则投影、
    // 删除 journal 与规范化终态全部复用 config_patch_core。否则未来把 setValue 用于集合字段时会重新
    // 打开“配置已删、不可逆资产未记账”的旁路。
    let mut patch = serde_json::Map::new();
    patch.insert(key.to_string(), value);
    config_patch_core(config, patch)
}

/// The tray has no configuration draft editor. A mode that needs a restart is
/// rebuilt automatically; one that needs an impact confirmation returns
/// `needsManual` before writing, to be reviewed in the main window.
#[tauri::command]
pub async fn config_update_mode(
    app: AppHandle,
    state: State<'_, AppRuntime>,
    mode: ProxyMode,
) -> Result<ApiResponse<SaveOutcome>, ()> {
    let mut candidate = match state.config().current() {
        Ok(current) => current,
        Err(error) => return Ok(config_store_error(error)),
    };
    let base = config_version(&candidate);
    candidate["proxyMode"] = json!(mode);
    Box::pin(config_save(
        app,
        state,
        candidate,
        None,
        Some(base),
        Some(true),
        Some(true),
    ))
    .await
}

/// 上游 `CONFIG_SET_VALUE`：置单键 + 广播 event:configChanged。
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub fn config_set_value(
    app: AppHandle,
    state: State<'_, AppRuntime>,
    key: String,
    value: Value,
) -> ApiResponse<()> {
    let enabling = key == "autoPrivacyMode" && value == Value::Bool(true);
    // 单键写腿同样能改全局订阅 UA → 经 [`set_value_with_ua_invalidation`] 落盘（其余键零行为变化）。
    let written = match privacy_enable_check(state.config(), enabling, || {
        set_value_with_ua_invalidation(state.config(), &key, value)
    }) {
        Ok(written) => written,
        Err((message, code)) => return ApiResponse::err_with_code(message, code),
    };
    match written {
        Ok((old_selected, cfg, changed)) => {
            if changed {
                broadcast_config_changed(&app, &cfg);
            }
            invalidate_unlock_on_exit_change(
                state.unlock(),
                &BroadcastSink::new(&app),
                state.proxy().status().running,
                old_selected.as_deref(),
                cfg.get("selectedServerId").and_then(Value::as_str),
            );
            ok_void()
        }
        Err(e) => config_store_error(e),
    }
}

// ── A7（R21）：换出口后作废旧解锁探测缓存 ────────────────────────────────────────
//
// server_switch（β 已接，`commands/server.rs`）之外，config 写路径也能改选中出口（`selectedServerId`）
// 而不走 server_switch：`config_save`（前端全量保存 / 备份恢复整份覆盖）与 `config_set_value`（直接置
// `selectedServerId` 键）。换出口后旧出口的解锁角标最长陈旧 30min（缓存 `FRESH_TTL_MS`）。此处按与
// server_switch **同款判准**（出口 identity 变 = 失效）在这两条命令层腿补接线——命令层持 `State<AppRuntime>`
// （可达 `unlock()`/`proxy()`）+ `AppHandle`（建 `BroadcastSink`），是能触达失效契约的正确层
// （`ProxyRuntime` 内部不持 unlock/AppHandle，故失效不在 `runtime/proxy.rs` 内接）。
//
// **守卫「同 id 不失效」**：出口未变（含改无关 config 键）→ 不失效，避免每次设置写都白刷解锁探测。
//
// 判准谓词 `selected_exit_changed` 收敛到 `runtime::unlock`（四写腿共用单一真值源），此处 use 引入。

/// 读当前选中出口 id（落盘前快照，用于出口变判定）。读不到（首启无文件等）→ None（保守：判不准不误失效）。
#[cfg(test)]
fn current_selected_server_id(config: &ConfigManager) -> Option<String> {
    config.current().ok().and_then(|c| {
        c.get("selectedServerId")
            .and_then(Value::as_str)
            .map(str::to_string)
    })
}

/// A7（R21）失效决策**可测核心**（剥掉 `AppHandle`/`State`）：仅当出口 identity 真变时经注入的
/// `UnlockEventSink` 调 `UnlockRuntime::invalidate`。单测注 `UnlockRuntime` + 记录型 sink 摆 old/new
/// 即可断言「变→失效一次 / 不变→零失效」，无需 Tauri 运行时。
///
/// `exit_blocked=false`：切换瞬间尚未探新出口，交前端按 `running` 复位「检测中」并重跑（对齐 invalidate
/// 契约，同 server_switch）。
pub(crate) fn invalidate_unlock_on_exit_change<S: UnlockEventSink>(
    unlock: &UnlockRuntime,
    sink: &S,
    running: bool,
    old_selected: Option<&str>,
    new_selected: Option<&str>,
) {
    if selected_exit_changed(old_selected, new_selected) {
        unlock.invalidate(sink, running, false);
    }
}

// ── 隐私锁状态机（F29；FX-privacy-kdf 升级 scrypt + 独立文件）────────────────────────
//
// 此前三占位是**安全洞**：set_password 空转、unlock 恒 true、has_password 恒 false ——
// 任何人无需密码即可退出隐私模式。现落真状态机（对齐 上游 `main/utils/privacy-lock.ts`）：
//   - **存储（新真值源）**：scrypt 哈希（memory-hard 慢哈希）存**独立文件** `<userData>/privacy-lock.json`
//     （0600，仅属主读写），落盘结构 `{algo,salt,hash,params}`（见 `store::privacy_lock`）。独立文件**永不进
//     config 对象** → 天然免疫「前端全量保存把 config 里的密钥静默抹除」这类洞，也无需在 10+ 个 configChanged
//     广播点脱敏（上游 选独立文件的原始理由）。scrypt 参数逐字对齐 上游 交互档（N=2^14/r=8/p=1/keyLen=32，
//     salt 16B CSPRNG）。
//   - **为何从 salted SHA-256 升级**：早期把 salted SHA-256（**快**哈希，GPU 每秒几十亿次暴力）存进 config.json
//     `privacyPasswordHash`。SHA-256 无 KDF 慢化 → 离线撞库成本极低。scrypt memory-hard 单次 ~50-100ms，
//     抬高暴力成本数个量级。
//   - **存量迁移（不锁死老用户）**：读侧优先 scrypt 文件；文件不存在时回退 config.json 里的 legacy salted-SHA256
//     `privacyPasswordHash`（旧版本存量），**验过即透明升级**到 scrypt 文件并抹掉旧键（见 [`unlock_core`]）；
//     `set` 新密码亦直接落 scrypt 文件 + 抹旧键。旧密码**验败绝不删旧键**（防锁死）。写文件在前、抹旧键在后，
//     任一步失败都不会出现「两者皆无」的锁死窗口。SHA-256 是单向 → 无法在启动期无明文批量转 scrypt，故迁移只能
//     在「拿得到明文」的 unlock/set 时刻惰性做。
//   - **legacy 键防护（过渡期）**：legacy `privacyPasswordHash`（未迁移态）+ 历史明文 `privacyPassword` 仍由
//     [`strip_privacy_secrets`] 在 `config_get`（全量快照的唯一出口）剥除（绝不下发前端；`configChanged`
//     已无载荷，`strip_privacy_secrets` 在那条广播路径上服务的是入核的那份 `cfg`，不是发给前端的）。
//     单键出口 `config_get_value`（曾经以 `is_privacy_key` 短路挡下同一份键）已随 D14 退役——
//     现在整份配置只经这一个出口下发前端。backup / 诊断脱敏亦排除（见 store::backup / stats_engine::redact）。
//     scrypt 独立文件本就不在 config 里，无从经这些出口泄漏。
//   - **校验**：scrypt 与 legacy SHA-256 均**常量时间比较**，仅匹配返 true。
//   - 隐私模式开关：进程内状态（随重启复位，对齐前端 app-store）；enter/exit 状态变更时
//     emit `EVENT_ENTER/EXIT_PRIVACY_MODE`。

/// 隐私模式当前状态（进程内；重启复位——对齐前端 app-store 的 `privacyMode: false` 初值）。
/// 日志与测速只读它的当前值，直接 `load`，不走 [`config_get_privacy_mode`] 的闲置判定。
pub(crate) static PRIVACY_MODE: AtomicBool = AtomicBool::new(false);
// Serializes validation, password replacement, mode transition and its event.
static PRIVACY_TRANSITION: std::sync::Mutex<()> = std::sync::Mutex::new(());

// Invalidation witness for foreground view reads, not a second privacy policy.
// Like the latch itself, this is scoped to the current app process.
static UI_VIEW_PRIVACY_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Observe a coherent mode and revision without triggering an idle-lock action.
/// A busy/poisoned transition is unavailable, not an unlocked default. The
/// callback may only validate in-memory ownership, never emit or perform I/O.
fn with_ui_view_privacy<R>(observe: impl FnOnce(u64, bool) -> R) -> Option<R> {
    let _transition = PRIVACY_TRANSITION.try_lock().ok()?;
    let epoch = UI_VIEW_PRIVACY_EPOCH.load(Ordering::Relaxed);
    (epoch != u64::MAX).then(|| observe(epoch, PRIVACY_MODE.load(Ordering::Relaxed)))
}

pub(crate) fn with_log_view_privacy<R>(
    observe: impl FnOnce(crate::logging::ui_lease::LogPrivacyStamp) -> R,
) -> Option<R> {
    with_ui_view_privacy(|epoch, locked| {
        observe(crate::logging::ui_lease::LogPrivacyStamp::new(epoch, locked))
    })
}

/// Preserve an existing private projection only over one unlocked privacy
/// incarnation. Never take the privacy guard across the projection's locks
/// or use this as authentication/idle-lock initialization.
pub(crate) fn project_unlocked_ui_view<T, E>(
    project: impl FnOnce() -> Result<Option<T>, E>,
) -> Result<Option<T>, E> {
    let unlocked_epoch = || with_ui_view_privacy(|epoch, locked| (!locked).then_some(epoch)).flatten();
    project_at_unlocked_epoch(unlocked_epoch, project)
}

fn project_at_unlocked_epoch<T, E>(
    unlocked_epoch: impl Fn() -> Option<u64>,
    project: impl FnOnce() -> Result<Option<T>, E>,
) -> Result<Option<T>, E> {
    let Some(epoch) = unlocked_epoch() else {
        return Ok(None);
    };
    let result = project();
    if unlocked_epoch() == Some(epoch) {
        result
    } else {
        Ok(None)
    }
}

/// 最后一次用户交互的墙钟时间（Unix 毫秒），闲置上锁据此判定。初值 0：开关已开时五端冷启动第一次判定
/// 即上锁（P-D1）。用 `SystemTime` 不用 `Instant`：后者在设备休眠时停表。
pub(crate) static LAST_ACTIVE_MS: AtomicU64 = AtomicU64::new(0);

/// 闲置上锁阈值，与 `ui/src/domain/privacy.ts` 的 `IDLE_PRIVACY_LOCK_MS` 同值，改一处须同步另一处。
const PRIVACY_IDLE_LOCK_MS: u64 = 10 * 60 * 1000;

/// 解锁方式，后端按平台判定；前端只用它决定界面，写类命令各自重新判定。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Method {
    /// 系统认证可用（判据见 [`privacy_auth::availability`]）。
    System,
    /// 系统认证不可用，但设了 App 密码。
    Password,
    /// 两者都没有：不接受任何解锁。
    None,
}

fn resolve_method(system: bool, has_password: bool) -> Method {
    if system {
        Method::System
    } else if has_password {
        Method::Password
    } else {
        Method::None
    }
}

/// 按系统凭据的可用性（[`privacy_auth::availability`]）定解锁方式。环境性不可用与确无凭据一样不是 `System`：
/// 有 Polaris 密码就是 `Password`（R8 随之放行密码），没有就是 `None`。
fn auth_method(
    availability: privacy_auth::Availability,
    config: &ConfigManager,
) -> Result<Method, String> {
    let system = availability == privacy_auth::Availability::Available;
    // 系统可用时不读密码文件：密码文件损坏不该挡住系统认证。
    Ok(resolve_method(
        system,
        !system && has_password_core(config)?,
    ))
}

/// 闲置上锁条件（不含 `method`，调用方另判 R2）：开关已开、未锁、距最后交互满阈值。
fn idle_lock_due(enabled: bool, locked: bool, last_active_ms: u64, now_ms: u64) -> bool {
    enabled && !locked && now_ms.saturating_sub(last_active_ms) >= PRIVACY_IDLE_LOCK_MS
}

fn set_privacy_mode_core(
    mode: &AtomicBool,
    value: bool,
    authenticated: bool,
) -> Result<bool, &'static str> {
    if !value && mode.load(Ordering::Relaxed) && !authenticated {
        return Err("PRIVACY_LOCKED");
    }
    Ok(mode.swap(value, Ordering::Relaxed) != value)
}

fn emit_privacy_transition(app: &AppHandle, value: bool) {
    // Existing callers hold PRIVACY_TRANSITION after a real mode flip. Keep the
    // old JS privacy event, but invalidate a batch captured before this flip.
    // Saturation fails closed for subsequent log reads instead of wrapping.
    let _ = UI_VIEW_PRIVACY_EPOCH.try_update(Ordering::Relaxed, Ordering::Relaxed, |epoch| {
        epoch.checked_add(1)
    });

    let event = if value {
        privacy_auth::forget_environment();
        EVENT_ENTER_PRIVACY_MODE
    } else {
        EVENT_EXIT_PRIVACY_MODE
    };
    let _ = app.emit(event, ());
}

/// 历史遗留明文密码键（旧版本残留）。由 `store::migrate` 每次 load 清空 + 本层在 `config_get`
/// （全量快照的唯一出口；`configChanged` 已无载荷，不构成全量快照出口）剥除。单键出口
/// `config_get_value` 已随 D14 退役，不再是第二处剥除点。
const PRIVACY_PASSWORD_KEY: &str = "privacyPassword";

/// **legacy** 隐私密码 salted-SHA256 存储键（FX-privacy-kdf 之前的旧真值源）。新真值源已迁至独立
/// `privacy-lock.json`（scrypt）；此键仅为**存量未迁移用户**保留读取/校验 + 迁移完成后清除。
/// `config_get`（全量快照的唯一出口）剥除此键 → 绝不下发前端；`broadcast_config_changed` 里的
/// 剥除服务的是入核那份 `cfg`，`configChanged` 广播本身已无载荷，不构成前端出口。
const PRIVACY_PASSWORD_HASH_KEY: &str = "privacyPasswordHash";

/// 隐私锁独立文件路径（`<userData>/privacy-lock.json`，与 config.json 同目录）。scrypt 新真值源。
fn privacy_lock_path(config: &ConfigManager) -> PathBuf {
    polaris_store::privacy_lock::lock_path(config.dir())
}

/// legacy 隐私键的**单一真值源**：[`strip_privacy_secrets`] 全量出口剥除依赖的唯一列表——
/// 往这里加第三个键即同步生效，不必在别处另抄一份常量用法。
const PRIVACY_KEYS: [&str; 2] = [PRIVACY_PASSWORD_KEY, PRIVACY_PASSWORD_HASH_KEY];

/// 剥除绝不下发前端的隐私密钥键：legacy 明文 `privacyPassword` + legacy salted-SHA256 `privacyPasswordHash`。
/// `config_get`（读出口）与 `broadcast_config_changed`（写广播出口）共用同一份 —— 防任一处漏剥。
/// （scrypt 新真值源在独立文件，本就不在 config 里，无需在此剥除。）
pub(crate) fn strip_privacy_secrets(cfg: &mut Value) {
    if let Some(obj) = cfg.as_object_mut() {
        for key in PRIVACY_KEYS {
            obj.remove(key);
        }
    }
}

/// 回填「服务端独占」的隐私密钥，供**前端来的全量保存**用。
///
/// # 为什么必须有
///
/// `config_get`（全量快照的唯一出口）经 [`strip_privacy_secrets`]（hash 绝不下发；`configChanged`
/// 已无载荷，不构成出口），故前端 store
/// 里的 config **恒无** `privacyPasswordHash`。即时设置如今走锁内 patch，不会碰未提交字段；但暂存保存
/// 与备份恢复仍合法提交整份前端投影，若不在这两个边界回填，任一整份提交都会把 hash 静默抹除，
/// `has_password` 随即把它判成“未设密码”。
///
/// # 为什么不做在 `save_full`（唯一汇流点）里
///
/// `set_password_core` **清除密码用的就是「键缺失」**（`obj.remove(HASH_KEY)`）。若在汇流点无条件回填，
/// 清除密码会永久失效（每次都把旧 hash 填回来）。故只作用于「前端全量提交」的两个入口
/// （config_save / patch / backup）；专用密码 setter 与迁移直接写 ConfigManager，不走此边界。
///
/// 普通提交始终镜像当前隐私凭据，删除调用方注入；专用写入直接使用 ConfigManager。
#[cfg(test)]
pub(crate) fn preserve_server_owned_secrets(config: &ConfigManager, incoming: &mut Value) {
    // 读不到当前配置（首启无文件等）→ 无可回填，原样保存（不猜、不阻断保存）。
    let Ok(current) = config.current() else {
        return;
    };
    preserve_server_owned_secrets_from(&current, incoming);
}

fn preserve_server_owned_secrets_from(current: &Value, incoming: &mut Value) {
    let Some(obj) = incoming.as_object_mut() else {
        return;
    };
    for key in PRIVACY_KEYS {
        match current.get(key) {
            Some(value) => {
                obj.insert(key.to_string(), value.clone());
            }
            None => {
                obj.remove(key);
            }
        }
    }
}

// ── 后端权威字段（前端零写入权）在全量保存边界的强制回正 ────────────────────────────
//
// Both privacy credentials and these fields mirror their backend owner on ordinary writes.
// Privacy values are additionally omitted from renderer snapshots.

/// 「后端权威」配置字段：**前端零写入权**（UI 只读或全仓零引用），真值只由后端写路径产生。
///
/// # 判准是「前端零写入权」，不是「后端写过」
///
/// `clashApiSecret` 后端也写（[`backfill_secret_and_privacy`] 回填），但前端**有**写入权——
/// 设置·网络页有「重新生成」按钮（`ui/src/components/screens/settings/SettingsNetwork.tsx` 的
/// `update({ clashApiSecret: generateSecret() })`）⇒ **不得**收录，否则该按钮会被静默废掉
/// （点了没反应，比现在的 bug 更隐蔽）。收录前必须逐字段实证「ui/ 全仓零写入」，宁缺勿滥。
///
/// `appRulesSeeded` 同样**不收**：它在 `polaris_store::backup` 的 `DATA_FIELDS` 里，随 appRules 类
/// 被备份导入合法写入 ⇒ 所有权有争议，不满足「零写入权」。
const BACKEND_AUTHORITATIVE_KEYS: [&str; 7] = [
    // 托盘「节点·最近」MRU。只由 `server_switch` 写；ui 全仓仅 TrayMenu 读。
    "recentServerIds",
    // 内置 geo 元数据（随包）。只由 geo seed 写；ui 全仓零读零写。
    "builtinGeoMeta",
    // 仅专用后端 revision-CAS mutation 可以修改；普通全量保存/patch/导入按盘上真值镜像。
    polaris_store::mesh_guard::POLICY_KEY,
    polaris_store::mesh_guard::STATE_KEY,
    // 选择意图（自动选择）。只由 `commands/server.rs` 的三处显式选择写：点节点清掉，点某订阅的
    // 「自动选择」置上。前端零写入权：全量保存与补丁带来的值一律以盘上为准，既冲不掉、也造不出
    // 一个意图；指向的订阅在本次事务被删掉时，由权威字段回正边界一并清除。
    polaris_store::SELECTION_INTENT_KEY,
    polaris_store::auto_select::ENABLED_KEY,
    polaris_store::auto_select::PINS_KEY,
    // 曾有第三项 `diagnosticCapture`（诊断采集态）。整条机制已删除（核日志改由 `SubscribeLog` 全级别
    // 送达、级别筛在客户端，不再需要「临时把核提级到 debug」的会话），故该键不再是任何人的权威字段。
    // 旧配置里的残留由 `polaris_store::migrate::migrate_diagnostic_capture` 还原级别后清除。
];

/// 以磁盘当前值**强制回正**入参里的后端权威字段（[`BACKEND_AUTHORITATIVE_KEYS`]）。
///
/// 语义是**镜像磁盘**，两条腿缺一不可：
/// - 磁盘**有**该键 → 覆盖入参（挡掉前端陈旧值）
/// - 磁盘**无**该键 → 从入参**删除**（否则前端携带的陈旧值会把后端刚删掉的键复活）
///
/// 第二条腿不是可选的：只做「有则覆盖」就只实现了「镜像磁盘」的一半 —— 后端一旦**删掉**某个权威键，
/// 任一全量保存都会用前端携带的陈旧值把它复活，而字段所有者对此毫无察觉。
/// （这条腿此前的血证是 `diagnosticCapture` 的「结束采集 = 删该键」；那套机制已随本批删除，
/// 语义本身不变 —— 删除权归字段所有者，缺了这条腿就等于所有者删不掉自己的键。）
///
/// 这也是本组字段的**删除表达**：删除权归字段所有者（后端），前端既无写入权也无需表达删除。
/// 白名单外的键一律不受影响，删除仍靠整份覆盖天然表达（传 `[]` 清空数组 / 缺键删除），与 上游 同构。
#[cfg(test)]
pub(crate) fn enforce_backend_authoritative_fields(config: &ConfigManager, incoming: &mut Value) {
    // 读不到当前配置（首启无文件等）→ 无权威值可依，原样保存（不猜、不阻断保存；
    // 与 `preserve_server_owned_secrets` 同款保守取向）。
    let Ok(current) = config.current() else {
        return;
    };
    enforce_backend_authoritative_fields_from(&current, incoming);
}

fn enforce_backend_authoritative_fields_from(current: &Value, incoming: &mut Value) {
    let Some(obj) = incoming.as_object_mut() else {
        return;
    };
    obj.remove(DEFAULT_FAKEIP_FILTER_LIST_VIEW_KEY);
    for key in BACKEND_AUTHORITATIVE_KEYS {
        match current.get(key) {
            Some(v) => {
                obj.insert(key.to_string(), v.clone());
            }
            None => {
                obj.remove(key);
            }
        }
    }
    // A confirmed subscription deletion owns removal of its selection intent.
    // Loading an already-empty native scope still keeps its explicit reference;
    // a stale frontend snapshot cannot forge or clear an unrelated intent.
    if let Some(id) = polaris_store::selection_intent_subscription(current) {
        let contains = |value: Option<&Value>| {
            value
                .and_then(Value::as_array)
                .is_some_and(|subscriptions| {
                    subscriptions.iter().any(|subscription| {
                        subscription.get("id").and_then(Value::as_str) == Some(id)
                    })
                })
        };
        if contains(current.get("subscriptions")) && !contains(obj.get("subscriptions")) {
            obj.remove(polaris_store::SELECTION_INTENT_KEY);
        }
    }
}

// ── 启动期配置维护（上游 loadConfig 内联步骤的 Polaris 收口点）────────────────────
//
// 上游 在 `loadConfig` 里做了三件启动维护：sweepStaleTmpFiles / 回填 clashApiSecret / F29 旧明文密码
// 迁移为哈希。Polaris 的 `store::ConfigStore::load` 是纯逻辑（load 成功路径绝不写盘，仅返回 migration_delta
// 供调用方决策），故维护由 `config_get` 与 `proxy_start` 共用入口执行；只有成功才记完成。

/// 进程内一次性守卫：启动维护只跑一次（对齐 上游 `tmpSwept` / 首次 loadConfig 语义）。
static STARTUP_MAINTENANCE_DONE: AtomicBool = AtomicBool::new(false);

/// 安全维护成功后才记完成；错误显式返回，后续调用允许重试。
pub(crate) fn run_startup_maintenance_once(config: &ConfigManager) -> Result<(), String> {
    run_startup_maintenance(config, &STARTUP_MAINTENANCE_DONE)
}

fn run_startup_maintenance(config: &ConfigManager, done: &AtomicBool) -> Result<(), String> {
    if done.load(Ordering::SeqCst) {
        return Ok(());
    }
    sweep_stale_tmp_files(config.path());
    backfill_secret_and_privacy(config)?;
    done.store(true, Ordering::SeqCst);
    Ok(())
}

/// 清扫孤儿 tmp（`<config>.<12hex>.tmp` 且 mtime>60s）。上游 `sweepStaleTmpFiles`。
///
/// 决策纯逻辑收在 `store::fs::should_sweep_stale_tmp`（名匹配 + 龄期>60s，变异可验）；本函数只做 FS 遍历/删除。
/// mtime 守卫防误删并发 saveConfig 的在途 tmp。best-effort：任何 FS 失败忽略。
fn sweep_stale_tmp_files(config_path: &Path) {
    let (Some(dir), Some(base_name)) = (
        config_path.parent(),
        config_path.file_name().and_then(|n| n.to_str()),
    ) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let age_secs = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok())
            .map_or(0, |d| d.as_secs());
        if polaris_store::fs::should_sweep_stale_tmp(base_name, name, age_secs) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// 生成本地管理 API 的 secret（CSPRNG 16 字节 → 32 位小写 hex）。上游 `randomBytes(16).toString('hex')`。
/// 复用 `gen_salt` 同源的 ring CSPRNG（rustls 既有依赖），OS 熵源失败 → Err（绝不产弱/空密钥）。
///
/// 两个消费者、同一形状：持久化的 `clashApiSecret`（本文件 [`backfill_secret_and_privacy`]）与
/// Tailscale 瞬态登录核那条一次性管理 API 的 secret（`runtime::tailscale_login_core`）。
pub(crate) fn generate_local_api_secret() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut bytes)
        .map_err(|_| "系统随机源不可用，无法生成本地管理 API secret".to_string())?;
    Ok(hex_encode(&bytes))
}

/// 回填 clashApiSecret（缺失/空 → 随机生成）+ F29 旧明文密码无损迁移（明文 → salted hash）。
///
/// # clashApiSecret（HIGH 安全）
/// 本地管理 API（含默认开的 sing-box dashboard）出厂无鉴权（`proxy.rs` 读侧：空 secret = 免认证）。
/// 新装/存量随机回填 + **持久化**（供 external_ui/外部客户端跨会话复用，故必须落盘稳定，不能每次 load 重生成）。
///
/// # F29 无损迁移（隐私锁 → scrypt 独立文件）
/// `store::migrate::migrate_privacy_password_clear` 每次 load 把旧明文 `privacyPassword` 抹成 ""（防外泄），
/// 但**丢了密码** → 隐私锁静默失效。此处在明文被抹前直读**盘上**明文（in-memory load 已清空，盘上 load 不落盘
/// 仍留），算 **scrypt** 哈希存进独立 `privacy-lock.json`（0600），并触发 config save_full 抹掉盘上残留明文。
/// 仅当盘上有明文 **且** 既无 scrypt 文件 **又** 无 legacy SHA-256 键时执行（不覆盖用户已设的新密码）。
///
/// API secret publication is independent of privacy migration failure; errors remain retryable.
/// Canonical config saves retain a supported legacy verifier before scrubbing plaintext on failure.
fn backfill_secret_and_privacy(config: &ConfigManager) -> Result<(), String> {
    let _transition = PRIVACY_TRANSITION
        .lock()
        .map_err(|_| "隐私锁状态不可用".to_string())?;
    let path = config.path();
    // 盘上旧明文密码：in-memory load 经 migrate 抹成 ""，故直读盘取明文（load 成功不落盘 → 盘上此刻仍留明文）。
    let disk_raw = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    if let Some(raw) = &disk_raw {
        crate::runtime::config::validate_server_identities(raw)
            .map_err(|error| error.to_string())?;
    }
    let disk_plain: Option<String> = disk_raw
        .as_ref()
        .and_then(|v| {
            v.get(PRIVACY_PASSWORD_KEY)
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .filter(|s| !s.is_empty());

    // 直接取 LoadResult 判「是否真从盘加载成功」：损坏回落（error 且非新装）**绝不 save_full**——
    // 否则会用默认配置覆盖损坏原文件 = 破坏 `store::ConfigStore::load` 的「不覆盖损坏磁盘」保护（数据丢失）。
    let loaded = polaris_store::ConfigStore::load(&polaris_store::StdFs, path);
    if loaded.error.is_some() && !loaded.was_missing {
        return Err("配置损坏或不可读取，安全维护未完成；原文件已保留".into());
    }
    let cfg = loaded.config;
    let has_legacy = config_has_password(&cfg);
    let has_secret = cfg
        .get("clashApiSecret")
        .and_then(Value::as_str)
        .is_some_and(|secret| !secret.trim().is_empty());
    let generated_secret = if has_secret {
        None
    } else {
        Some(generate_local_api_secret()?)
    };
    // API authentication must still be published if credential migration fails.
    let privacy_result = (|| {
        let has_scrypt = polaris_store::privacy_lock::has(&StdFs, &privacy_lock_path(config))
            .map_err(|error| error.to_string())?;
        if let Some(plain) = disk_plain.as_deref() {
            if !has_scrypt && !has_legacy {
                let salt = gen_salt()?;
                let record = polaris_store::privacy_lock::hash_password(plain, &salt)
                    .map_err(|error| error.to_string())?;
                polaris_store::privacy_lock::write(&StdFs, &privacy_lock_path(config), &record)
                    .map_err(|error| error.to_string())?;
            }
        }
        Ok::<(), String>(())
    })();
    // Canonicalization scrubs plaintext. Preserve the password using the existing
    // legacy verifier if scrypt migration failed, before publishing the API secret.
    // The damaged scrypt file still fails closed until explicitly repaired.
    let preserved_legacy = if privacy_result.is_err() && !has_legacy {
        disk_plain
            .as_deref()
            .map(|plain| {
                let salt = gen_salt()?;
                Ok::<String, String>(format!(
                    "{}${}",
                    hex_encode(&salt),
                    hash_password(&salt, plain)
                ))
            })
            .transpose()?
    } else {
        None
    };
    if generated_secret.is_some() || disk_plain.is_some() {
        config
            .update(|latest| {
                let Some(obj) = latest.as_object_mut() else {
                    return Decision::Skip(());
                };
                if !obj
                    .get("clashApiSecret")
                    .and_then(Value::as_str)
                    .is_some_and(|secret| !secret.trim().is_empty())
                {
                    if let Some(secret) = generated_secret {
                        obj.insert("clashApiSecret".into(), json!(secret));
                    }
                }
                if !obj
                    .get(PRIVACY_PASSWORD_HASH_KEY)
                    .and_then(Value::as_str)
                    .is_some_and(|hash| !hash.is_empty())
                {
                    if let Some(hash) = preserved_legacy {
                        obj.insert(PRIVACY_PASSWORD_HASH_KEY.into(), json!(hash));
                    }
                }
                Decision::Write(())
            })
            .map_err(|error| error.to_string())?;
    }
    privacy_result?;
    Ok(())
}

/// 生成 16 字节盐（ring CSPRNG，经 rustls 既有依赖的 `crypto::ring` provider 暴露——与
/// `runtime::mesh::generate_warp_seed` 同源，无新依赖）。OS 熵源失败 → Err（绝不产弱/零盐）。
fn gen_salt() -> Result<[u8; 16], String> {
    let mut salt = [0u8; 16];
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut salt)
        .map_err(|_| "系统随机源不可用，无法生成密码盐".to_string())?;
    Ok(salt)
}

/// 字节 → 小写 hex。
fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(char::from_digit(u32::from(b >> 4), 16).unwrap_or('0'));
        s.push(char::from_digit(u32::from(b & 0x0f), 16).unwrap_or('0'));
    }
    s
}

/// hex → 字节。非偶长度/非法字符 → None。
fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// **legacy** salted SHA-256：`sha256(salt || password)` → hex。复用 `polaris_helper::core_hash::sha256_hex`。
/// 新密码已改用 scrypt 独立文件（见 `store::privacy_lock`）；本函数仅供**存量 SHA-256 用户的解锁校验**
/// （经 [`verify_password`] → [`unlock_core`] legacy 分支）复算比对；旧明文迁移失败时也用它保全凭据，
/// 避免独立 API secret 持久化时的明文清理丢失密码。新设密码始终使用 scrypt。
fn hash_password(salt: &[u8], password: &str) -> String {
    let mut data = salt.to_vec();
    data.extend_from_slice(password.as_bytes());
    polaris_helper::core_hash::sha256_hex(&data)
}

/// 常量时间比较（等长逐字节 XOR 累加，无早退时序泄漏）。长度不等直接 false（hash 恒等长，不泄信息）。
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

/// **legacy** 校验：明文是否匹配存储的 `salt_hex$hash_hex`（salted SHA-256）。格式非法 → 不匹配（fail-closed）。
/// 仅存量未迁移用户走此路径；验过后 [`unlock_core`] 会把其升级为 scrypt 文件。
fn verify_password(stored: &str, password: &str) -> bool {
    let Some((salt_hex, hash_hex)) = stored.split_once('$') else {
        return false;
    };
    let Some(salt) = hex_decode(salt_hex) else {
        return false;
    };
    let expected = hash_password(&salt, password);
    constant_time_eq(expected.as_bytes(), hash_hex.as_bytes())
}

/// 清除 config.json 里的 legacy salted-SHA256 `privacyPasswordHash` 键（scrypt 文件已成新真值源）。
///
/// 快路径：当前配置无该键（绝大多数新用户 / 已迁移用户）→ 空操作，不触盘。有该键 → load_full 拿全量 →
/// 移除 → save_full 落盘。留着旧键 = 双真值源 + 多一处泄漏面，故迁移完成即抹。
fn clear_legacy_hash_key(config: &ConfigManager) -> Result<(), polaris_store::StoreError> {
    config
        .update(|cfg| {
            let Some(obj) = cfg.as_object_mut() else {
                return Decision::Skip(());
            };
            if obj.remove(PRIVACY_PASSWORD_HASH_KEY).is_some() {
                Decision::Write(())
            } else {
                Decision::Skip(())
            }
        })
        .map(|_| ())
}

/// config 是否已设隐私密码（`privacyPasswordHash` 存有非空 salted hash）。纯函数，便于单测。
fn config_has_password(cfg: &Value) -> bool {
    cfg.get(PRIVACY_PASSWORD_HASH_KEY)
        .and_then(Value::as_str)
        .map(|s| !s.is_empty())
        .unwrap_or(false)
}

/// `set_password_core` 失败原因：区分「锁屏门控拒绝」（`privacy_set_password` 需转 `err_with_code`
/// 供前端按 code 识别）与其它失败（config 读写 / CSPRNG 出错等，原始 message 透传）。
#[derive(Debug)]
enum SetPasswordError {
    /// 隐私模式（锁屏）中：契约 L141「锁屏禁改/清密码」，无条件拒绝——不读写存储、不生成新盐。
    Locked,
    /// §1.3 K1：隐私锁开关开启期间不能清除 Polaris 密码。
    PasswordRequired,
    /// P-X：已设密码时，修改或清除前校验的当前密码不对。
    WrongPassword,
    /// 非锁屏态下的其它失败。
    Other(String),
}

/// `privacy:setPassword` 核心（注入 `ConfigManager` + 显式 `locked` 态，便于真实 ConfigStore 驱动测试）。
///
/// 非空 → 新盐算 **scrypt** 存独立 `privacy-lock.json`（0600）+ 抹掉 config.json 里的 legacy SHA-256 键；
/// 空串 → 删 scrypt 文件 + 抹 legacy 键（任何人可解锁）。**绝不存明文**。每次 set 都新生成盐（salt 唯一）。
///
/// # 为什么 `locked` 是显式参数而非直接读 `PRIVACY_MODE`
///
/// 同文件其余 `_core` 函数一律不碰进程内 static（纯函数、状态由调用方传入），本函数照此惯例；
/// 且 `cargo test` 默认多线程并行跑，若在此直接读写共享的 `PRIVACY_MODE` static，跑锁屏门控用例时
/// 会与同时跑的其它 `set_password_core` 正常流程用例互相脏读、产生 flaky（该 static 是进程唯一实例，
/// 无法每测试隔离一份）。真实调用方（`privacy_set_password`）在其**唯一**调用处显式读一次 `PRIVACY_MODE`
/// 传入，语义等价，且单测可完全绕开全局态直接摆 `locked: true/false`。
///
/// # 门控做什么
///
/// `locked=true` → 无条件拒绝改 / 清密码（契约 L141），且在**碰存储之前**就返回——这正是此前的洞：
/// 锁屏状态下传空串会走到清密码路径 = 未验证密码即解锁。对「改」与「清」一视同仁
/// （`password` 是否为空不影响门控判定）。
///
/// §1.3 K1：隐私锁开关开启期间必须保留 Polaris 密码兜底，清除返回 `PasswordRequired`，只能修改。
fn set_password_core(
    config: &ConfigManager,
    password: &str,
    locked: bool,
) -> Result<(), SetPasswordError> {
    if locked {
        return Err(SetPasswordError::Locked);
    }
    let path = privacy_lock_path(config);
    if password.is_empty() {
        let enabled = config
            .current()
            .map_err(|e| SetPasswordError::Other(format!("{e}")))?
            .get("autoPrivacyMode")
            .and_then(Value::as_bool)
            == Some(true);
        if enabled {
            return Err(SetPasswordError::PasswordRequired);
        }
        // Clear legacy first: a failed config commit must not resurrect an old password
        // after deleting the authoritative scrypt record.
        clear_legacy_hash_key(config).map_err(|e| SetPasswordError::Other(format!("{e}")))?;
        return polaris_store::privacy_lock::remove(&StdFs, &path)
            .map_err(|e| SetPasswordError::Other(format!("{e}")));
    } else {
        // 新盐 → scrypt 哈希 → 写独立文件（0600）。文件写成功后才抹 legacy 键，避免中途失败致锁死。
        let salt = gen_salt().map_err(SetPasswordError::Other)?;
        let hash = polaris_store::privacy_lock::hash_password(password, &salt)
            .map_err(|e| SetPasswordError::Other(format!("{e}")))?;
        polaris_store::privacy_lock::write(&StdFs, &path, &hash)
            .map_err(|e| SetPasswordError::Other(format!("{e}")))?;
    }
    // 抹掉 config.json 里的 legacy SHA-256 键（若存量用户此前设过）——scrypt 文件已成唯一真值源。
    clear_legacy_hash_key(config).map_err(|e| SetPasswordError::Other(format!("{e}")))
}

/// `privacy:unlock` 核心：已设密码 → 仅匹配返 true；未设 → false（不再有空密码放行）。
///
/// 读侧优先级：**scrypt 独立文件**（新真值源）> config.json legacy SHA-256（存量未迁移）> 未设密码。
/// legacy 分支验过后**透明升级**到 scrypt 文件（拿得到明文的唯一时机）；升级 best-effort，失败不阻断解锁
/// （下次再升）。旧密码**验败绝不删旧键 / 不建文件**（防把老用户锁在外）。
fn unlock_core(config: &ConfigManager, password: &str) -> Result<bool, String> {
    let path = privacy_lock_path(config);
    // ① scrypt 文件存在 → 唯一判据（忽略残留 legacy 键）。
    if let Some(h) = polaris_store::privacy_lock::read(&StdFs, &path).map_err(|e| format!("{e}"))? {
        return Ok(polaris_store::privacy_lock::verify(password, &h));
    }
    // ② 无 scrypt 文件 → 回退 legacy SHA-256。
    let cfg = config.current().map_err(|e| format!("{e}"))?;
    let stored = cfg
        .get(PRIVACY_PASSWORD_HASH_KEY)
        .and_then(Value::as_str)
        .unwrap_or("");
    if stored.is_empty() {
        return Ok(false); // 未设密码 → 没有可校验的凭据，不放行。
    }
    if !verify_password(stored, password) {
        return Ok(false); // 旧格式密码错——不升级、不删旧键（防锁死）。
    }
    // 旧格式验过：升级到 scrypt 文件（写文件在前、抹旧键在后）。best-effort，失败仅记日志、仍放行解锁。
    if let Err(e) = upgrade_legacy_to_scrypt(config, &path, password) {
        log::warn!("隐私锁 legacy SHA-256 → scrypt 升级失败（不阻断解锁，下次再升）: {e}");
    }
    Ok(true)
}

/// 把验过的 legacy SHA-256 密码升级为 scrypt 独立文件：写文件 → 抹 legacy 键。
/// **顺序关键**：先写 scrypt 文件、后抹旧键，任一步失败都不会出现「两者皆无」的锁死窗口。
fn upgrade_legacy_to_scrypt(
    config: &ConfigManager,
    path: &Path,
    password: &str,
) -> Result<(), String> {
    let salt = gen_salt()?;
    let hash =
        polaris_store::privacy_lock::hash_password(password, &salt).map_err(|e| format!("{e}"))?;
    polaris_store::privacy_lock::write(&StdFs, path, &hash).map_err(|e| format!("{e}"))?;
    clear_legacy_hash_key(config).map_err(|e| format!("{e}"))
}

/// `privacy:hasPassword` 核心：scrypt 文件存在 **或** config.json 里有非空 legacy SHA-256 键。
fn has_password_core(config: &ConfigManager) -> Result<bool, String> {
    if polaris_store::privacy_lock::has(&StdFs, &privacy_lock_path(config))
        .map_err(|e| format!("{e}"))?
    {
        return Ok(true);
    }
    let cfg = config.current().map_err(|e| format!("{e}"))?;
    Ok(config_has_password(&cfg))
}

/// 上游 `CONFIG_GET_PRIVACY_MODE`：隐私模式开关状态（进程内状态机实值）。
///
/// **读取带副作用，按此刻的时间求值**：开关已开、未锁、闲置满 [`PRIVACY_IDLE_LOCK_MS`]（后台时间计入）
/// 且有 Polaris 密码（R2，§1.3 K1：没有密码时开关不生效）时，先在 `PRIVACY_TRANSITION` 内上锁并广播，
/// 再返回 `true`。
/// 水合、回前台、WebView 重建、主窗从托盘重开读到的都是判定后的值。
#[tauri::command]
pub async fn config_get_privacy_mode(
    app: AppHandle,
    state: State<'_, AppRuntime>,
) -> Result<ApiResponse<bool>, ()> {
    let config = state.config();
    let enabled = match config.current_snapshot() {
        Ok(cfg) => cfg.get("autoPrivacyMode").and_then(Value::as_bool) == Some(true),
        Err(e) => return Ok(config_store_error(e)),
    };
    let due = || {
        idle_lock_due(
            enabled,
            PRIVACY_MODE.load(Ordering::Relaxed),
            LAST_ACTIVE_MS.load(Ordering::Relaxed),
            crate::runtime::subscription_scheduler::now_ms(),
        )
    };
    if due() {
        let Ok(_transition) = PRIVACY_TRANSITION.lock() else {
            return Ok(ApiResponse::err_with_code(
                "隐私锁状态不可用",
                "PRIVACY_STATE_UNAVAILABLE",
            ));
        };
        // 进锁前可能已解锁并刷新了最后交互时间，临界区内再判一次。密码也在锁内判，与清除密码互斥（K1）。
        if due() {
            match has_password_core(config) {
                Ok(false) => {}
                Ok(true) => {
                    if set_privacy_mode_core(&PRIVACY_MODE, true, false) == Ok(true) {
                        emit_privacy_transition(&app, true);
                    }
                }
                Err(e) => {
                    return Ok(ApiResponse::err_with_code(
                        e,
                        "PRIVACY_CREDENTIAL_UNAVAILABLE",
                    ))
                }
            }
        }
    }
    Ok(ApiResponse::ok(PRIVACY_MODE.load(Ordering::Relaxed)))
}

/// 上游 `CONFIG_SET_PRIVACY_MODE`：切换隐私模式（进/出）+ 状态变更时 emit enter/exit 事件。
///
/// 未验证只能进入隐私模式；退出由 `privacy_unlock` 验证后在后端原子提交并广播。
/// 供 UI（Logs/Connections 脱敏）与 log builder（隐私模式抬日志级别）联动。
///
/// R2（§1.3 K1）：没有 Polaris 密码时返回 `PRIVACY_NEEDS_CREDENTIAL` 不上锁——开启隐私锁必须有密码兜底，
/// 旧版升级上来没有密码的用户先设密码才生效。托盘、闲置计时、立即锁定都经这里。
#[tauri::command]
pub async fn config_set_privacy_mode(
    app: AppHandle,
    state: State<'_, AppRuntime>,
    value: bool,
) -> Result<ApiResponse<()>, ()> {
    let Ok(_transition) = PRIVACY_TRANSITION.lock() else {
        return Ok(ApiResponse::err_with_code(
            "隐私锁状态不可用",
            "PRIVACY_STATE_UNAVAILABLE",
        ));
    };
    // 密码在锁内判，与清除密码互斥（K1：已锁 ⇒ 有密码）。
    if value {
        match has_password_core(state.config()) {
            Ok(false) => {
                return Ok(ApiResponse::err_with_code(
                    "需要设置 Polaris 密码",
                    "PRIVACY_NEEDS_CREDENTIAL",
                ))
            }
            Ok(true) => {}
            Err(e) => {
                return Ok(ApiResponse::err_with_code(
                    e,
                    "PRIVACY_CREDENTIAL_UNAVAILABLE",
                ))
            }
        }
    }
    match set_privacy_mode_core(&PRIVACY_MODE, value, false) {
        Ok(true) => emit_privacy_transition(&app, value),
        Ok(false) => {}
        Err(code) => return Ok(ApiResponse::err_with_code("请通过密码验证解锁", code)),
    }
    Ok(ok_void())
}

/// 上游 `PRIVACY_HAS_PASSWORD`：是否设置了隐私密码（scrypt 文件存在或存量 legacy 键非空）。
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub fn privacy_has_password(state: State<'_, AppRuntime>) -> ApiResponse<bool> {
    match has_password_core(state.config()) {
        Ok(has) => ApiResponse::ok(has),
        Err(e) => ApiResponse::err_with_code(e, "PRIVACY_CREDENTIAL_UNAVAILABLE"),
    }
}

/// 上游 `PRIVACY_SET_PASSWORD`：设置 / 改 / 清隐私密码。
///
/// 非空 → 新盐算 **scrypt** 存独立 `privacy-lock.json`（0600）+ 抹 legacy 键；空串 → 删文件 + 抹 legacy 键。
/// **绝不存明文**。不广播 `config:changed`：密码变更不影响代理配置生成 → 无需热切换（且 scrypt 哈希本就
/// 不入 config → 不经 configChanged 出口）。返回 `{success:true}`（前端契约）。
///
/// 锁屏门控（契约 L141）：`PRIVACY_MODE` 为 true（隐私模式/锁屏中）时无条件拒绝——改密码、清密码皆算，
/// 返 `err_with_code(_, "PRIVACY_LOCKED")` 供前端区分。当前隐私遮罩 UI 尚未接线，此路径暂无 UI 触发
/// （latent），但契约明确点名「不得简化」，故后端闸先落好，UI 落地时直接受益。
///
/// §1.3 K1：系统认证可用时也接受 Polaris 密码（R6 作废）；开关开启期间不能清除（`PRIVACY_PASSWORD_REQUIRED`）。
/// P-X：已设密码时，修改或清除前先校验 `current`，不对返回 `PRIVACY_WRONG_PASSWORD`，并与解锁失败同样限速。
#[tauri::command]
pub async fn privacy_set_password(
    state: State<'_, AppRuntime>,
    password: String,
    current: Option<String>,
) -> Result<ApiResponse<Value>, ()> {
    let config = state.config();
    let result = {
        let Ok(_transition) = PRIVACY_TRANSITION.lock() else {
            return Ok(ApiResponse::err_with_code(
                "隐私锁状态不可用",
                "PRIVACY_STATE_UNAVAILABLE",
            ));
        };
        let locked = PRIVACY_MODE.load(Ordering::Relaxed);
        // 锁屏态交 set_password_core 先行拒绝；P-X 只在未锁时判，免得锁屏下多出一条猜密码的入口。
        (|| {
            if !locked
                && has_password_core(config).map_err(SetPasswordError::Other)?
                && !unlock_core(config, current.as_deref().unwrap_or(""))
                    .map_err(SetPasswordError::Other)?
            {
                return Err(SetPasswordError::WrongPassword);
            }
            set_password_core(config, &password, locked)
        })()
    };
    Ok(match result {
        Ok(()) => ApiResponse::ok(json!({ "success": true })),
        Err(SetPasswordError::Locked) => ApiResponse::err_with_code(
            "锁屏状态下禁止修改或清除隐私密码，请先解锁",
            "PRIVACY_LOCKED",
        ),
        Err(SetPasswordError::PasswordRequired) => ApiResponse::err_with_code(
            "隐私锁开启期间不能清除 Polaris 密码",
            "PRIVACY_PASSWORD_REQUIRED",
        ),
        Err(SetPasswordError::WrongPassword) => {
            apply_unlock_rate_limit(false).await;
            ApiResponse::err_with_code("当前密码不正确", "PRIVACY_WRONG_PASSWORD")
        }
        Err(SetPasswordError::Other(e)) => ApiResponse::err(e),
    })
}

/// 解锁失败弱限速时长（契约 L141「解锁失败 sleep(300) 弱限速」）：抑制单进程高速暴力猜密码
/// （无限速时单进程每秒可猜上万次）。契约给定值，不额外加码。
const UNLOCK_FAIL_DELAY_MS: u64 = 300;

/// 解锁限速：`ok=false`（密码错）才延时 [`UNLOCK_FAIL_DELAY_MS`]；`ok=true`（密码对）
/// 不延时，不拖累正常解锁手感。
///
/// 抽成独立 async helper（不接触 `ConfigManager`/`State`）只为让 300ms 限速本身可单测（`State<'_, AppRuntime>`
/// 无法在 `#[tokio::test]` 里构造，同文件其余 `_core` 拆分也是同一动机）。
async fn apply_unlock_rate_limit(ok: bool) {
    if !ok {
        tokio::time::sleep(std::time::Duration::from_millis(UNLOCK_FAIL_DELAY_MS)).await;
    }
}

/// R1 / R8：App 密码解锁只在 `method ≠ System` 时受理；系统认证可用时必须走 [`privacy_authenticate`]，
/// 免得还能拿 App 密码暴力猜。`None` 时没有密码，[`unlock_core`] 恒不放行。错误带码返回 `(message, code)`。
fn password_unlock_core(
    config: &ConfigManager,
    method: Method,
    password: &str,
) -> Result<bool, (String, &'static str)> {
    if method == Method::System {
        return Err((
            "请通过系统认证解锁".to_string(),
            "PRIVACY_SYSTEM_AUTH_REQUIRED",
        ));
    }
    unlock_core(config, password).map_err(|e| (e, "PRIVACY_CREDENTIAL_UNAVAILABLE"))
}

/// `PRIVACY_UNLOCK` 验证密码并在同一后端临界区退出隐私态、广播事件，返回 `{ok:bool}`。
///
/// 按 [`password_unlock_core`] 判定：已设密码 → 仅哈希匹配返 `true`（scrypt 文件优先，legacy SHA-256
/// 回退+透明升级）；未设密码 → `false`；系统认证可用 → `PRIVACY_SYSTEM_AUTH_REQUIRED`。成功时刷新最后交互时间。
///
/// 契约 L141：解锁失败经 [`apply_unlock_rate_limit`] 弱限速 300ms。`async fn` + `tokio::time::sleep`——
/// **绝不 `std::thread::sleep`**：本 command 跑在 tauri 的 tokio executor 上，`std::thread::sleep`
/// 会硬阻塞该 worker 线程、冻结同线程上其余并发 IPC；`tokio::time::sleep` 只让出当前 task，executor
/// 照常调度其余任务（对齐仓内既有用法，如 `runtime/stats.rs`）。验证包含同步文件读取和 KDF，
/// 限速前先同步跑完拿到 `ok`，临界区不跨随后的 `.await`（本仓 async command 惯例，
/// 见 `commands/proxy::system_proxy_disable`）。
#[tauri::command]
pub async fn privacy_unlock(
    app: AppHandle,
    state: State<'_, AppRuntime>,
    password: String,
) -> Result<ApiResponse<Value>, ()> {
    // tauri 硬性要求：async command 若带引用型入参（`State<'_, _>`），返回值必须是 `Result`
    // （否则宏展开报 `AsyncCommandMustReturnResult` / `'static` 借用期不够）——同 `system_proxy_disable`。
    let method = match auth_method(privacy_auth::availability(&app).await, state.config()) {
        Ok(method) => method,
        Err(e) => {
            return Ok(ApiResponse::err_with_code(
                e,
                "PRIVACY_CREDENTIAL_UNAVAILABLE",
            ))
        }
    };
    let result = (|| {
        let _transition = PRIVACY_TRANSITION.lock().map_err(|_| {
            (
                "隐私锁状态不可用".to_string(),
                "PRIVACY_CREDENTIAL_UNAVAILABLE",
            )
        })?;
        let ok = password_unlock_core(state.config(), method, &password)?;
        if ok {
            LAST_ACTIVE_MS.store(
                crate::runtime::subscription_scheduler::now_ms(),
                Ordering::Relaxed,
            );
            if set_privacy_mode_core(&PRIVACY_MODE, false, true) == Ok(true) {
                emit_privacy_transition(&app, false);
            }
        }
        Ok(ok)
    })();
    Ok(match result {
        Ok(ok) => {
            apply_unlock_rate_limit(ok).await;
            ApiResponse::ok(json!({ "ok": ok }))
        }
        Err((message, code)) => ApiResponse::err_with_code(message, code),
    })
}

/// `PRIVACY_AUTH_METHOD`：返回 `{ method, biometry }`，前端据此画开关行、密码行与锁屏。
///
/// R3（P-R1）：已锁定而 `method` 判为 `None`（锁定期间系统凭据被移除、又没有 App 密码）时，先关闭
/// `autoPrivacyMode` 再解锁并广播。§1.3 K2：只认账户确实没有凭据（[`privacy_auth::Availability::NoCredential`]）；
/// 认证代理缺失等环境性不可用保持锁定，返回 `PRIVACY_SYSTEM_AUTH_ENVIRONMENT`，提示重新登录或启动认证代理。
/// 用户取消、认证失败不会走到这里。配置写失败则保持锁定。
#[tauri::command]
pub async fn privacy_auth_method(
    app: AppHandle,
    state: State<'_, AppRuntime>,
) -> Result<ApiResponse<Value>, ()> {
    let config = state.config();
    let availability = privacy_auth::availability(&app).await;
    let mut method = match auth_method(availability, config) {
        Ok(method) => method,
        Err(e) => {
            return Ok(ApiResponse::err_with_code(
                e,
                "PRIVACY_CREDENTIAL_UNAVAILABLE",
            ))
        }
    };
    if method == Method::None {
        let Ok(_transition) = PRIVACY_TRANSITION.lock() else {
            return Ok(ApiResponse::err_with_code(
                "隐私锁状态不可用",
                "PRIVACY_STATE_UNAVAILABLE",
            ));
        };
        let locked = PRIVACY_MODE.load(Ordering::Relaxed);
        match no_credential_release_due(config, locked, availability) {
            Ok(true) => {
                match set_value_with_ua_invalidation(config, "autoPrivacyMode", json!(false)) {
                    Ok((_, cfg, changed)) => {
                        if changed {
                            broadcast_config_changed(&app, &cfg);
                        }
                    }
                    Err(e) => return Ok(config_store_error(e)),
                }
                if set_privacy_mode_core(&PRIVACY_MODE, false, true) == Ok(true) {
                    emit_privacy_transition(&app, false);
                }
            }
            Ok(false) if !locked => {}
            // 锁内复核出 App 密码（L3）：按 `Password` 返回，遮罩切到密码框。没有密码只剩环境性不可用（K2）：
            // 保持锁定。
            Ok(false) => match has_password_core(config) {
                Ok(true) => method = Method::Password,
                Ok(false) => {
                    return Ok(ApiResponse::err_with_code(
                        "系统认证暂不可用，请重新登录或启动认证代理",
                        "PRIVACY_SYSTEM_AUTH_ENVIRONMENT",
                    ))
                }
                Err(e) => {
                    return Ok(ApiResponse::err_with_code(
                        e,
                        "PRIVACY_CREDENTIAL_UNAVAILABLE",
                    ))
                }
            },
            Err(e) => {
                return Ok(ApiResponse::err_with_code(
                    e,
                    "PRIVACY_CREDENTIAL_UNAVAILABLE",
                ))
            }
        }
    }
    let biometry = if method == Method::System {
        privacy_auth::biometry(&app).await
    } else {
        None
    };
    Ok(ApiResponse::ok(
        json!({ "method": method, "biometry": biometry }),
    ))
}

/// P-R1 在临界区内的判定：已锁、账户确实没有系统凭据（K2：环境性不可用不算），且此刻仍没有 App 密码，
/// 才关开关解锁。`method` 在锁外判定，判定期间用户可能已设了 App 密码并上锁，不复核就会免密解锁一次（L3）。
/// `has_password_core` 只读本地文件，可在锁内调。
fn no_credential_release_due(
    config: &ConfigManager,
    locked: bool,
    availability: privacy_auth::Availability,
) -> Result<bool, String> {
    Ok(locked
        && availability == privacy_auth::Availability::NoCredential
        && !has_password_core(config)?)
}

/// §1.3 K1：把隐私锁开关打开（`autoPrivacyMode` 写 `true`）必须已有 Polaris 密码，否则返回
/// `PRIVACY_PASSWORD_REQUIRED`、不调 `write`。只拦单项写入（`config_patch`、`config_set_value`，即设置页开关）；
/// 整份保存与备份导入带进来的开关由 R2 兜底：没有密码不上锁。
///
/// 打开时判密码与 `write` 都在 `PRIVACY_TRANSITION` 内，与清除密码（读开关、删文件）互斥，不会造出
/// 「开关开而无密码」（F4）。不是打开就直接调 `write`。
fn privacy_enable_check<T>(
    config: &ConfigManager,
    enabling: bool,
    write: impl FnOnce() -> T,
) -> Result<T, (String, &'static str)> {
    if !enabling {
        return Ok(write());
    }
    let _transition = PRIVACY_TRANSITION
        .lock()
        .map_err(|_| ("隐私锁状态不可用".to_string(), "PRIVACY_STATE_UNAVAILABLE"))?;
    match has_password_core(config) {
        Ok(true) => Ok(write()),
        Ok(false) => Err((
            "请先设置 Polaris 密码".to_string(),
            "PRIVACY_PASSWORD_REQUIRED",
        )),
        Err(e) => Err((e, "PRIVACY_CREDENTIAL_UNAVAILABLE")),
    }
}

/// `PRIVACY_AUTHENTICATE`：发起系统认证（锁屏解锁与开关认证共用）。`reason` 只是提示文字，结果由
/// Rust 读系统 API 或插件返回值决定。成功后才在临界区内解锁、刷新最后交互时间；Polaris 密码保留作兜底
/// （§1.3 K1，R7 作废）。
///
/// 失败返回码：`PRIVACY_AUTH_CANCELED`（用户取消，前端不提示）、`PRIVACY_SYSTEM_AUTH_UNAVAILABLE`
/// （确无凭据或环境性不可用，前端重新取 [`privacy_auth_method`]）、`PRIVACY_AUTH_FAILED`。
#[tauri::command]
pub async fn privacy_authenticate(
    app: AppHandle,
    reason: String,
) -> Result<ApiResponse<Value>, ()> {
    let result = system_unlock_core(
        privacy_auth::availability(&app).await,
        privacy_auth::authenticate(&app, &reason),
        || emit_privacy_transition(&app, false),
    )
    .await;
    Ok(match result {
        Ok(()) => ApiResponse::ok(json!({ "ok": true })),
        Err((message, code)) => ApiResponse::err_with_code(message, code),
    })
}

/// [`privacy_authenticate`] 的核心，拆出来便于单测（同 [`password_unlock_core`]）。错误带码返回 `(message, code)`。
///
/// 入口先看 `availability`（[`privacy_auth::availability`]），账户确实没有凭据（`NoCredential`）时直接拒绝：
/// 不调系统认证、不改锁定态。Linux 空密码账户（`passwd -S` 为 `NP`）上 polkit 经 PAM `nullok` 无需输入即放行，
/// 不先判就成了空密码解锁。Windows 空密码账户识别后、移动端与 macOS 没有设备密码时同样落在这一类。
/// 环境性不可用（`Environment`，如上次没有认证代理）照常发起认证：账户有凭据，polkit 只能经代理收密码才放行，
/// 这一次就是重新探测，代理起来了就回到 `Available`（M1）。`authenticate` 只在放行时才被 await；
/// `on_unlock` 在临界区内、锁定态确实翻转后调用。
async fn system_unlock_core(
    availability: privacy_auth::Availability,
    authenticate: impl std::future::Future<Output = Result<(), privacy_auth::AuthError>>,
    on_unlock: impl FnOnce(),
) -> Result<(), (&'static str, &'static str)> {
    if availability == privacy_auth::Availability::NoCredential {
        return Err((
            "系统认证不可用",
            privacy_auth::AuthError::Unavailable.code(),
        ));
    }
    authenticate
        .await
        .map_err(|e| ("系统认证未通过", e.code()))?;
    let _transition = PRIVACY_TRANSITION
        .lock()
        .map_err(|_| ("隐私锁状态不可用", "PRIVACY_STATE_UNAVAILABLE"))?;
    LAST_ACTIVE_MS.store(
        crate::runtime::subscription_scheduler::now_ms(),
        Ordering::Relaxed,
    );
    if set_privacy_mode_core(&PRIVACY_MODE, false, true) == Ok(true) {
        on_unlock();
    }
    Ok(())
}

/// `PRIVACY_TOUCH`：前端上报最后交互时间。写入 `max(旧值, min(at_ms, now))`，不接受未来时间。不打日志。
#[tauri::command]
pub fn privacy_touch(at_ms: u64) -> ApiResponse<()> {
    LAST_ACTIVE_MS.fetch_max(
        at_ms.min(crate::runtime::subscription_scheduler::now_ms()),
        Ordering::Relaxed,
    );
    ok_void()
}

/// `PRIVACY_OPEN_LOCK_SETTINGS`：Android 打开系统安全设置，让用户设锁屏（设计 §4.2）。其它平台没有这一入口。
#[tauri::command]
pub async fn privacy_open_lock_settings() -> ApiResponse<()> {
    #[cfg(target_os = "android")]
    let result = crate::runtime::proxy::android_bridge::open_security_settings().await;
    #[cfg(not(target_os = "android"))]
    let result: Result<(), String> = Err("Lock settings are only available on Android".into());
    match result {
        Ok(()) => ok_void(),
        Err(e) => ApiResponse::err(e),
    }
}

/// 广播 event:configChanged（上游 `ipcEventEmitter.sendToAll('event:configChanged', { newValue })`）
/// **并把变更送进运行核**（上游 `config-change-handler.ts:77` 的 `proxyManager.switchMode(latest)`）。
///
/// # 为什么接线在这里
///
/// 这是本仓所有配置写命令（`config:save` / `config:setValue` / `server:switch` / `rules:*` /
/// `subscription:*` 共 10+ 处）的**唯一汇流点** —— 与 Polaris 把 switchMode 挂在 CONFIG_CHANGED
/// 单一监听器上同构。接在此处 = 每条配置变更路径自动获得热切换判定，无需逐个命令改造，
/// 也不会漏掉将来新增的写命令（§K7.1：门要开在唯一的生产路径上）。
///
/// 此前本函数只 emit 给 UI，**运行核对配置变更一无所知** —— 切节点只改磁盘、核继续跑旧节点，
/// 唯一入核手段是用户手点「应用」触发的全量重启。
///
/// `switch_mode` 是 async 且含 gRPC I/O（最长 ~2s deadline），而本函数被同步 command 调用 →
/// `spawn` 到 tokio 后台，不阻塞 IPC 返回（对齐 Polaris 的 `void switchMode(...)` 即发即忘）。
pub(crate) fn broadcast_config_changed(app: &AppHandle, new_value: &Value) {
    broadcast_config_changed_with(app, new_value, false);
}

/// Publish a committed rule edit or restore under its exact saved revision.
pub(crate) fn broadcast_saved_edit(
    app: &AppHandle,
    state: &AppRuntime,
    previous: Value,
    candidate: &Value,
    revision: u64,
    scope: SavedEditScope,
) {
    let proxy = state.proxy.clone();
    let owner = StagedSaveOwner::capture(&proxy, revision);
    emit_config_changed_signal(app);
    let candidate = candidate.clone();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let receipt = Box::pin(proxy.apply_saved_edit_if_current(
            previous,
            candidate,
            owner,
            scope,
            |current| apply_process_config_projections(&app, current),
        ))
        .await;
        if let Some(receipt) = receipt {
            proxy.report_saved_config_rejection(owner, &receipt);
        }
    });
}

/// 只广播“磁盘配置已变”信号，不把整份 D 送入运行核。自动故障切换已经自行完成了受限的
/// `selectedServerId` 热切事务，必须用本腿刷新各 WebView/托盘；若复用 [`broadcast_config_changed`]
/// 会再次调用普通 `switch_mode`，把 D 中其它已保存未 Apply 的字段夹带重启入核。
pub(crate) fn emit_config_changed_signal(app: &AppHandle) {
    emit_config_changed_event(app);
    #[cfg(mobile)]
    if let Some(state) = app.try_state::<AppRuntime>() {
        spawn_config_pending_push(&state.proxy);
    }
}

fn emit_config_changed_event(app: &AppHandle) {
    let _ = app.emit(EVENT_CONFIG_CHANGED, json!({}));
}

// 磁贴和小组件每次保存后都要重新判断能否沿用上次的配置，而停核时的保存不走差集推送。
// 放进任务里：调用方可能正持有发布锁。
#[cfg(mobile)]
fn spawn_config_pending_push(proxy: &std::sync::Arc<ProxyRuntime>) {
    let proxy = std::sync::Arc::clone(proxy);
    tauri::async_runtime::spawn(async move { proxy.push_pending_changes() });
}

/// 配置落盘后立即生效的 App/窗口投影，调用方在共享的运行时串行门内使用最新配置。
fn apply_process_config_projections(app: &AppHandle, cfg: &Value) {
    if let Some(level) = cfg.get("logLevel").and_then(Value::as_str) {
        crate::logging::set_level(level);
    }
    let native_theme =
        crate::tray::native_theme_override(cfg.get("uiTheme").and_then(Value::as_str));
    // Restore the GTK fallback on its owning thread when clearing an override.
    #[cfg(target_os = "linux")]
    if let Err(error) =
        app.run_on_main_thread(move || crate::apply_linux_native_theme(native_theme))
    {
        log::warn!("Failed to apply the Linux native theme: {error}");
    }
    #[cfg(not(target_os = "linux"))]
    for label in [
        "main",
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        crate::tray::TRAY_LABEL,
    ] {
        if let Some(win) = app.get_webview_window(label) {
            let _ = win.set_theme(native_theme);
        }
    }
    #[cfg(desktop)]
    if let Some(win) = app.get_webview_window(crate::runtime::update_popup::POPUP_LABEL) {
        crate::runtime::update_popup::apply_popup_theme(&win, native_theme);
    }
}

/// [`broadcast_config_changed`] 带「保存不重启」标志的形态（显式「应用」之前的非 `autoApply` 落盘，spec §2.5 Q4）。
///
/// 只有 `config:save` 会传 `true`（且仅当前端显式传了 `deferRestart`）。其余十余个配置写命令
/// （`server:switch` / `rules:*` / `subscription:*` / `config:setValue` …）一律走无参形态 =
/// 今天行为逐字节不变 —— 那些是「用户点了某个具体动作」，不是「用户点了保存」，不该被降级。
pub(crate) fn broadcast_config_changed_with(
    app: &AppHandle,
    new_value: &Value,
    defer_restart: bool,
) {
    broadcast_config_changed_with_completion(app, new_value, defer_restart, |_, _| {});
}

/// Completion is tied to the accepted runtime receipt, never to saving or spawning Apply.
pub(crate) fn broadcast_config_changed_with_completion<F>(
    app: &AppHandle,
    new_value: &Value,
    defer_restart: bool,
    completion: F,
) where
    F: FnOnce(&std::sync::Arc<ProxyRuntime>, Option<SwitchOutcome>) + Send + 'static,
{
    // F29 defense-in-depth：隐私密码（legacy 明文 + salted hash）绝不经**任何**前端可见路径下发。
    // 本事件已不带载荷（见下），故这份剥离服务的是**入核**那一份 —— `cfg` 一路 move 进
    // `switch_mode_with`；剥在源头，将来谁把它接回某条前端可见路径也带不出 hash。
    // （隐私密码不参与代理配置生成，剥除对热切换无影响。）
    let mut cfg = new_value.clone();
    strip_privacy_secrets(&mut cfg);
    // **无载荷信号**。四个消费方一个都不读 payload，收到即各自重拉：`App.tsx` → `loadConfig(true)`、
    // `TrayMenu.tsx` → `hydrate()`、`settings/use-config.ts` → `load(true)`（该处还专门注明「payload 的
    // newValue 不能直接用」——它经脱敏、且没走 `config_get` 那侧的 bypassLANList 补齐，与其契约不同源）、
    // `lib.rs` 的 `listen_any` → `reconcile_tray`（回调签名 `|_|` 直接丢弃）。
    //
    // 而 `cfg` 在这行之后仍要用（logLevel / uiTheme / move 进 `switch_mode_with`）⇒ 载荷里写 `cfg`
    // 只能借用 ⇒ `json!` 展开成 `to_value(&cfg)`，在上面那次 clone 之外**再深拷贝一整棵配置树**，
    // 外加整份 JSON 序列化、按 webview 拼注入脚本、`NSString` 构造与 Rust 侧监听各自一份 —— 全白做。
    emit_config_changed_signal(app);
    // try_state：测试/早期启动期可能尚未 manage(AppRuntime) → 取不到就只广播不入核，不 panic。
    if let Some(state) = app.try_state::<AppRuntime>() {
        let proxy = state.proxy.clone();
        // 配置内容相同也不代表意图相同：用户可再次选择同一目标。独立代次在 spawn 前取得，
        // 后到广播会让排队中的旧 selector 事务在拿锁后自行作废。
        let intent_generation = proxy.register_selector_intent();
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            apply_config_broadcast_core(
                &proxy,
                cfg,
                defer_restart,
                intent_generation,
                move |current| apply_process_config_projections(&app, current),
                completion,
            )
            .await;
        });
    } else {
        // 早期启动/单测没有 AppRuntime，无法做磁盘版本复核；保留历史的 best-effort 投影行为。
        apply_process_config_projections(app, &cfg);
    }
}

/// Subscription publication uses an intent already registered against the exact saved
/// snapshot under the configuration writer. Never register a second intent here: a late
/// old task must not invalidate a newer edit's queued application.
pub(crate) fn broadcast_config_changed_with_registered_intent<F>(
    app: &AppHandle,
    proxy: &std::sync::Arc<ProxyRuntime>,
    new_value: &Value,
    intent_generation: u64,
    completion: F,
) where
    F: FnOnce(&std::sync::Arc<ProxyRuntime>, Option<SwitchOutcome>) + Send + 'static,
{
    let mut cfg = new_value.clone();
    strip_privacy_secrets(&mut cfg);
    emit_config_changed_signal(app);
    let app = app.clone();
    let proxy = std::sync::Arc::clone(proxy);
    tauri::async_runtime::spawn(async move {
        apply_config_broadcast_core(
            &proxy,
            cfg,
            false,
            intent_generation,
            move |current| apply_process_config_projections(&app, current),
            completion,
        )
        .await;
    });
}

/// The production broadcast task and behavior tests share the actual Apply/settle boundary.
pub(crate) async fn apply_config_broadcast_core<F, C>(
    proxy: &std::sync::Arc<ProxyRuntime>,
    cfg: Value,
    defer_restart: bool,
    intent_generation: u64,
    on_current: F,
    completion: C,
) where
    F: FnOnce(&Value) + Send,
    C: FnOnce(&std::sync::Arc<ProxyRuntime>, Option<SwitchOutcome>) + Send,
{
    let starting_generation = proxy.core_generation();
    let outcome = proxy
        .switch_persisted_config_if_current(cfg, defer_restart, intent_generation, on_current)
        .await;
    let accepted =
        proxy.settle_selected_switch_receipt(outcome, starting_generation, intent_generation);
    completion(proxy, accepted);
}

#[cfg(test)]
mod tests;
