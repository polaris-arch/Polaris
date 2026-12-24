//! 配置事务、界面投影与原生隐私锁。
//!
//! UI 配置投影不包含隐私密码或密码哈希。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[cfg(any(desktop, test))]
use polaris_config_engine::user_config::ProxyModeType;
use polaris_config_engine::user_config::{
    CustomAppPreset, NetworkProfile, ProxyMode, RuleResource,
};
use polaris_store::backup::{
    merge_categories, sanitize_unavailable_interface_bindings, BackupCategory,
    SHARED_DEPENDENCY_CONFLICT,
};
use polaris_store::fs::StdFs;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::commands::privacy_auth;
use crate::commands::subscription::invalidate_validators_on_global_ua_change;
use crate::response::{ok_void, ApiResponse};
use crate::runtime::config::{
    sync_traffic_rules_projection, ConfigManager, Decision, PreparedConfigEdit,
    PRIVACY_PASSWORD_HASH_KEY, PRIVACY_PASSWORD_KEY,
};
use crate::runtime::proxy::runtime_config::{
    HotConfigEditOutcome, RuntimeApplyReason, SavedEditScope, StagedSaveOwner,
};
use crate::runtime::proxy::{ProxyRuntime, SwitchOutcome};
use crate::runtime::unlock::selected_exit_changed;
use crate::runtime::AppRuntime;
use polaris_config_engine::builder::orchestration::stable_stringify;
use polaris_config_engine::user_config::effective_view::DEFAULT_FAKEIP_FILTER_LIST_VIEW_KEY;
use serde::Serialize;

mod core_log_settings;
pub(crate) use core_log_settings::{
    read_core_log_settings, set_runtime_core_log_file_disabled, set_runtime_core_log_level,
    CoreLogSave, CoreLogSettings, CoreLogStamp, CORE_LOG_LEVELS,
};
mod hot_postcommit;
mod staged_settings;
pub(crate) use crate::runtime::config::{
    StagedSettingsConflict, StagedSettingsDiscard, StagedSettingsError, StagedSettingsResolution,
    StagedSettingsSnapshot,
};
pub(crate) use staged_settings::{
    check_runtime_staged_routing_edit, discard_runtime_staged_settings,
    overlay_runtime_staged_settings, read_runtime_staged_settings, revise_runtime_staged_rule,
    save_runtime_staged_settings, stage_runtime_network_edit, stage_runtime_network_profiles_edit,
    stage_runtime_routing_edit, stage_runtime_server_edit, stage_runtime_settings_edit,
    StagedSettingsSave, StagedSettingsSaveReceipt,
};
#[cfg(desktop)]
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

/// 磁盘配置 → 原生界面与乐观并发版本号共用的投影。
///
/// 隐私凭据与本机账本属于后端；界面可以编辑生效默认值。版本计算也使用这份投影，避免有默认值
/// 或历史私密字段的配置恒返保存冲突。新增生效默认值统一通过 `ensure_effective_config`。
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

pub struct SavedMeshRouteReport {
    pub(crate) report: polaris_config_engine::builder::endpoint_routes::MeshRouteReport,
    pub(crate) matching_saved_config_version: Option<String>,
}

/// 本轮实际生成的 mesh force-route 候选与所引用文件的只读诊断。
/// 没有同代 ready 和加载回执时返回 persistedUnknown。
pub(crate) async fn read_runtime_mesh_route_report(state: &AppRuntime) -> SavedMeshRouteReport {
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
    bound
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

fn prepare_full_save_candidate(current: &Value, next: &mut Value) -> usize {
    preserve_implicit_bypass_lan_list(current, next);
    preserve_server_owned_secrets_from(current, next);
    enforce_backend_authoritative_fields_from(current, next);
    crate::commands::server::prune_recent_server_ids_to_existing(next);
    sync_traffic_rules_projection(next);
    invalidate_validators_on_global_ua_change(current, next)
}

fn prepare_versioned_save_candidate(
    current: &Value,
    mut submitted: Value,
    base_version: Option<&str>,
) -> Result<(Value, usize), String> {
    if let Some(base) = base_version {
        let disk_version = config_version(current);
        if base != disk_version {
            return Err(disk_version);
        }
    }
    let invalidated = prepare_full_save_candidate(current, &mut submitted);
    Ok((submitted, invalidated))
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
    state: &AppRuntime,
    submitted: Value,
    base_version: &str,
) -> ApiResponse<SaveOutcome> {
    let config = state.config();
    let (attempt, edit) = match config.prepare_config_edit(|current| {
        match prepare_versioned_save_candidate(current, submitted, Some(base_version)) {
            Ok((next, invalidated)) => {
                *current = next;
                Decision::Write(Ok(invalidated))
            }
            Err(disk_version) => Decision::Skip(Err(disk_version)),
        }
    }) {
        Ok(prepared) => prepared,
        Err(error) => return config_store_error(error),
    };
    let invalidated = match attempt {
        Ok(count) => count,
        Err(disk_version) => return ApiResponse::ok(SaveOutcome::Conflict { disk_version }),
    };
    let edit = edit.expect("an admitted config has a prepared edit");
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
                || {},
                || {
                    #[cfg(target_os = "android")]
                    crate::android_ui::signal_host();
                },
                || {
                    #[cfg(mobile)]
                    {
                        let proxy = state.proxy.clone();
                        drop(tokio::spawn(async move { proxy.push_pending_changes() }));
                    }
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

/// 即时配置编辑的原子补丁：只替换本次明确提交的顶层字段，未触及字段始终保留锁内最新磁盘值。
///
/// 即时控件只提交变动字段。跨页草稿由 ConfigManager 按其版本集中审查及保存。
fn config_patch_core(
    config: &ConfigManager,
    patch: serde_json::Map<String, Value>,
) -> Result<(Option<String>, Value, bool), polaris_store::StoreError> {
    config_edit_core(config, move |next| {
        if patch.is_empty() {
            return false;
        }
        next.as_object_mut()
            .expect("validated UserConfig root must be an object")
            .extend(patch);
        true
    })
}

pub(crate) enum RuntimeAppearancePatch {
    Language(Option<crate::i18n::Lang>),
    Theme(polaris_application_ui::window_theme::SavedWindowTheme),
}

/// Persist one presentation preference through the normal configuration writer.
/// The native presenter reads the saved projection when the write returns.
pub(crate) async fn patch_runtime_appearance(
    runtime: &AppRuntime,
    preference: RuntimeAppearancePatch,
) -> ApiResponse<()> {
    use polaris_application_ui::window_theme::SavedWindowTheme;
    let (key, value) = match preference {
        RuntimeAppearancePatch::Language(lang) => {
            ("language", lang.map_or("auto", crate::i18n::Lang::code))
        }
        RuntimeAppearancePatch::Theme(theme) => (
            "uiTheme",
            match theme {
                SavedWindowTheme::System => "system",
                SavedWindowTheme::Light => "light",
                SavedWindowTheme::Dark => "dark",
            },
        ),
    };
    patch_runtime_app_preference(runtime, key, Value::from(value)).await
}

/// Commit one application setting through the same latest-revision patch writer.
pub(crate) async fn patch_runtime_app_preference(
    runtime: &AppRuntime,
    key: &'static str,
    value: Value,
) -> ApiResponse<()> {
    if !is_app_patch_key(key) {
        return ApiResponse::err("invalid application preference");
    }
    let Some(_serial) = runtime.proxy.lock_config_write().await else {
        return config_write_pending();
    };
    let patch = [(key.to_owned(), value)].into_iter().collect();
    match config_patch_core(runtime.config(), patch) {
        Ok(_) => ok_void(),
        Err(error) => config_store_error(error),
    }
}

/// Limit native preference writes to application settings.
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
            | "subscriptionUserAgent"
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

#[cfg(any(desktop, test))]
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

#[cfg(any(desktop, test))]
fn write_takeover_config(next: &mut Value, mode: ProxyModeType) -> bool {
    next["proxyModeType"] = json!(mode);
    crate::tray::apply_fake_ip_tun_entry(next)
}

type ConfigEdit = (Option<String>, Value, bool, u64);

fn config_edit_core(
    config: &ConfigManager,
    edit: impl FnOnce(&mut Value) -> bool,
) -> Result<(Option<String>, Value, bool), polaris_store::StoreError> {
    config_edit_with_revision(config, |_| true, edit).map(|committed| {
        let (old_selected, saved, changed, _) = committed.expect("unconditional edit");
        (old_selected, saved, changed)
    })
}

fn config_edit_with_revision(
    config: &ConfigManager,
    admitted: impl FnOnce(&Value) -> bool,
    edit: impl FnOnce(&mut Value) -> bool,
) -> Result<Option<ConfigEdit>, polaris_store::StoreError> {
    let (attempt, saved, revision) = config.update_with_cleanup_revision(true, |current| {
        if !admitted(current) {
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

pub(crate) const MESH_LOGIN_FALLBACK_KEY: &str = "meshLoginFallbackDirect";

pub(crate) enum MeshLoginFallbackWrite {
    Saved { changed: bool },
    RuntimeUnconfirmed,
    Conflict,
    Blocked,
}

/// Save the controller preference against the same publication as the switch.
/// Only this preference is projected to the live exit.
pub(crate) async fn set_runtime_mesh_login_fallback(
    runtime: &AppRuntime,
    enabled: bool,
    revision: u64,
    version: &str,
    generation: u64,
) -> Result<MeshLoginFallbackWrite, polaris_store::StoreError> {
    let config = runtime.config();
    let proxy = &runtime.proxy;
    let Some(serial) = proxy.lock_config_write().await else {
        return Ok(MeshLoginFallbackWrite::Blocked);
    };
    let mut blocked = false;
    let committed = config_edit_with_revision(
        config,
        |current| {
            blocked = config.has_staged_pending();
            !blocked
                && config.saved_revision() == revision
                && config_version(current) == version
                && proxy.core_generation() == generation
        },
        |next| {
            next[MESH_LOGIN_FALLBACK_KEY] = Value::Bool(enabled);
            true
        },
    )?;
    let Some((_, saved, changed, _)) = committed else {
        return Ok(if blocked {
            MeshLoginFallbackWrite::Blocked
        } else {
            MeshLoginFallbackWrite::Conflict
        });
    };
    Ok(
        if proxy
            .apply_saved_login_fallback_patch(&saved, generation, &serial)
            .await
        {
            MeshLoginFallbackWrite::Saved { changed }
        } else {
            MeshLoginFallbackWrite::RuntimeUnconfirmed
        },
    )
}

#[cfg(desktop)]
pub(crate) const CONFIG_TAKEOVER_BLOCKED_BY_PENDING: &str = "CONFIG_TAKEOVER_BLOCKED_BY_PENDING";

// Owns preparation through commit. Runtime admission acquires switch_serial internally.
pub(crate) static TAKEOVER_EDIT_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(desktop)]
fn takeover_conflict() -> ApiResponse<Value> {
    ApiResponse::err_with_code("接管配置已变更，请重新确认", "CONFIG_TAKEOVER_CONFLICT")
}

/// Save a native menu takeover edit through the existing runtime transaction.
#[cfg(desktop)]
pub(crate) async fn apply_native_runtime_takeover_edit(
    state: &AppRuntime,
    mode: ProxyModeType,
    notify: impl FnOnce() + Send,
) -> ApiResponse<Value> {
    if state.config().has_staged_pending() {
        return ApiResponse::err_with_code(
            crate::i18n::t(
                crate::i18n::runtime_lang(Some(state)),
                crate::i18n::key::NATIVE_UNSAVED_CONFIG_CHANGES,
            ),
            CONFIG_TAKEOVER_BLOCKED_BY_PENDING,
        );
    }
    let (corrected, edit) = match prepare_takeover_edit(state.config(), mode) {
        Ok(prepared) => prepared,
        Err(error) => return config_store_error(error),
    };
    let proxy = &state.proxy;
    let owner = StagedSaveOwner::capture(proxy, edit.revision);
    let changed = edit.previous != edit.candidate;
    let mut auto_rebuilt = false;
    let planned = Box::pin(proxy.apply_hot_config_edit_without_restart(&edit)).await;
    let pending_apply = match planned {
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
        notify();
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

/// Exercise the production version check and authoritative projection through
/// a real ConfigManager writer without starting the runtime.
#[cfg(test)]
fn config_save_core(
    config: &ConfigManager,
    incoming: &mut Value,
    base_version: Option<&str>,
    defer_cleanup: bool,
) -> Result<SaveOutcome, polaris_store::StoreError> {
    let submitted = incoming.clone();
    let (attempt, saved) = config.update_with_cleanup(defer_cleanup, |current| {
        let (next, invalidated) =
            match prepare_versioned_save_candidate(current, submitted, base_version) {
                Ok(prepared) => prepared,
                Err(disk_version) => return Decision::Skip(Err(disk_version)),
            };
        log_invalidated_validators(invalidated);
        *current = next;
        Decision::Write(Ok(()))
    })?;

    if let Err(disk_version) = attempt {
        return Ok(SaveOutcome::Conflict { disk_version });
    }
    let saved = saved.expect("Decision::Write 必须返回已落盘配置");
    *incoming = saved.clone();
    let mut frontend = saved.clone();
    apply_frontend_view(&mut frontend);
    Ok(SaveOutcome::Saved {
        version: config_version(&saved),
        config: frontend,
        runtime_apply: None,
        saved_offline: false,
    })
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
pub(crate) async fn config_update_runtime_mode(
    state: &AppRuntime,
    mode: ProxyMode,
) -> ApiResponse<SaveOutcome> {
    let mut candidate = match state.config().current() {
        Ok(current) => current,
        Err(error) => return config_store_error(error),
    };
    let base = config_version(&candidate);
    candidate["proxyMode"] = json!(mode);
    Box::pin(config_save_hot_only(state, candidate, &base)).await
}

/// 读当前选中出口 id（落盘前快照，用于出口变判定）。读不到（首启无文件等）→ None（保守：判不准不误失效）。
#[cfg(test)]
fn current_selected_server_id(config: &ConfigManager) -> Option<String> {
    config.current().ok().and_then(|c| {
        c.get("selectedServerId")
            .and_then(Value::as_str)
            .map(str::to_string)
    })
}

/// A saved selection invalidates the previous exit's results once its identity changes.
fn invalidate_unlock_on_exit_change(
    proxy: &ProxyRuntime,
    old_selected: Option<&str>,
    new_selected: Option<&str>,
) {
    if selected_exit_changed(old_selected, new_selected) {
        proxy.invalidate_unlock_cache(proxy.status().running, false);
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
/// 日志与测速只读它的当前值，直接 `load`，不走 [`read_runtime_privacy_mode`] 的闲置判定。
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
        observe(crate::logging::ui_lease::LogPrivacyStamp::new(
            epoch, locked,
        ))
    })
}

/// Capture the current unlocked view for a later, asynchronous check.
pub(crate) fn unlocked_ui_stamp() -> Option<crate::logging::ui_lease::LogPrivacyStamp> {
    with_ui_view_privacy(|epoch, locked| {
        (!locked).then_some(crate::logging::ui_lease::LogPrivacyStamp::new(
            epoch, locked,
        ))
    })?
}

/// Preserve an existing private projection only over one unlocked privacy
/// incarnation. Never take the privacy guard across the projection's locks
/// or use this as authentication/idle-lock initialization.
pub(crate) fn project_unlocked_ui_view<T, E>(
    project: impl FnOnce() -> Result<Option<T>, E>,
) -> Result<Option<T>, E> {
    let unlocked_epoch =
        || with_ui_view_privacy(|epoch, locked| (!locked).then_some(epoch)).flatten();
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

#[cfg(target_os = "android")]
pub(crate) fn remaining_privacy_idle_time() -> std::time::Duration {
    let idle = crate::runtime::subscription_scheduler::now_ms()
        .saturating_sub(LAST_ACTIVE_MS.load(Ordering::Relaxed));
    std::time::Duration::from_millis(PRIVACY_IDLE_LOCK_MS.saturating_sub(idle).max(1))
}

/// 解锁方式，后端按平台判定；前端只用它决定界面，写类命令各自重新判定。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Method {
    /// 系统认证可用（判据见 平台可用性）。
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

/// 按系统凭据的可用性（平台可用性）定解锁方式。环境性不可用与确无凭据一样不是 `System`：
/// 有 Polaris 密码就是 `Password`（R8 随之放行密码），没有就是 `None`。
pub(crate) fn auth_method(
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

/// Observe the timeout decision and the next deadline from the same timestamp.
fn privacy_idle_observation(
    enabled: bool,
    locked: bool,
    last_active_ms: u64,
    now_ms: u64,
) -> (bool, u64) {
    let due = now_ms.saturating_sub(last_active_ms) >= PRIVACY_IDLE_LOCK_MS;
    let deadline = if due {
        0
    } else {
        last_active_ms.saturating_add(PRIVACY_IDLE_LOCK_MS)
    };
    (enabled && !locked && due, deadline)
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

fn set_runtime_privacy_state(value: bool, authenticated: bool) -> Result<bool, &'static str> {
    let changed = set_privacy_mode_core(&PRIVACY_MODE, value, authenticated)?;
    if changed {
        commit_privacy_transition(value);
    }
    Ok(changed)
}

fn commit_privacy_transition(value: bool) {
    // Callers hold PRIVACY_TRANSITION after a real mode flip. Invalidate log
    // reads admitted before it; saturation fails closed.
    let _ = UI_VIEW_PRIVACY_EPOCH.try_update(Ordering::Relaxed, Ordering::Relaxed, |epoch| {
        epoch.checked_add(1)
    });
    if value {
        privacy_auth::forget_environment();
    }
}

/// 隐私锁独立文件路径（`<userData>/privacy-lock.json`，与 config.json 同目录）。scrypt 新真值源。
fn privacy_lock_path(config: &ConfigManager) -> PathBuf {
    polaris_store::privacy_lock::lock_path(config.dir())
}

/// legacy 隐私键的**单一真值源**：[`strip_privacy_secrets`] 全量出口剥除依赖的唯一列表——
/// 往这里加第三个键即同步生效，不必在别处另抄一份常量用法。
const PRIVACY_KEYS: [&str; 2] = [PRIVACY_PASSWORD_KEY, PRIVACY_PASSWORD_HASH_KEY];

/// 剥除绝不下发前端的隐私密钥键：legacy 明文 `privacyPassword` + legacy salted-SHA256 `privacyPasswordHash`。
/// 原生界面投影与备份恢复共用同一份脱敏规则。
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
/// 与 `gen_salt` 复用系统随机源，获取失败时返回错误。
///
/// 两个消费者、同一形状：持久化的 `clashApiSecret`（本文件 [`backfill_secret_and_privacy`]）与
/// Tailscale 瞬态登录核那条一次性管理 API 的 secret（`runtime::tailscale_login_core`）。
pub(crate) fn generate_local_api_secret() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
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

/// 从系统随机源获取 16 字节密码盐。
fn gen_salt() -> Result<[u8; 16], String> {
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|_| "系统随机源不可用，无法生成密码盐".to_string())?;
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
    let (stored, may_migrate) = config
        .legacy_privacy_verifier()
        .map_err(|e| format!("{e}"))?;
    if stored.is_empty() {
        return Ok(false); // 未设密码 → 没有可校验的凭据，不放行。
    }
    if !verify_password(&stored, password) {
        return Ok(false); // 旧格式密码错——不升级、不删旧键（防锁死）。
    }
    if may_migrate {
        // Only a normally published configuration can run the existing migration.
        if let Err(e) = upgrade_legacy_to_scrypt(config, &path, password) {
            log::warn!("隐私锁 legacy SHA-256 → scrypt 升级失败（不阻断解锁，下次再升）: {e}");
        }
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
pub(crate) fn has_password_core(config: &ConfigManager) -> Result<bool, String> {
    has_password_with_legacy(config, |manager| {
        manager
            .legacy_privacy_verifier()
            .map(|(hash, _)| !hash.is_empty())
    })
}

fn has_password_with_legacy(
    config: &ConfigManager,
    read_legacy: impl FnOnce(&ConfigManager) -> Result<bool, polaris_store::StoreError>,
) -> Result<bool, String> {
    if polaris_store::privacy_lock::has(&StdFs, &privacy_lock_path(config))
        .map_err(|e| format!("{e}"))?
    {
        return Ok(true);
    }
    read_legacy(config).map_err(|error| error.to_string())
}

/// Return the current lock and its next deadline from the same observation.
pub(crate) fn read_runtime_privacy_mode(config: &ConfigManager) -> (ApiResponse<bool>, u64) {
    let enabled = match config.with_shell_preferences(|saved| saved.auto_privacy_mode) {
        Ok(enabled) => enabled,
        Err(e) => return (config_store_error(e), 0),
    };
    let observe = || {
        privacy_idle_observation(
            enabled,
            PRIVACY_MODE.load(Ordering::Relaxed),
            LAST_ACTIVE_MS.load(Ordering::Relaxed),
            crate::runtime::subscription_scheduler::now_ms(),
        )
    };
    let (due, mut deadline) = observe();
    if due {
        let Ok(_transition) = PRIVACY_TRANSITION.lock() else {
            return (
                ApiResponse::err_with_code("隐私锁状态不可用", "PRIVACY_STATE_UNAVAILABLE"),
                0,
            );
        };
        // A touch or unlock while waiting moves both the decision and the deadline.
        let (still_due, current_deadline) = observe();
        deadline = current_deadline;
        if still_due {
            match has_password_core(config) {
                Ok(false) => {}
                Ok(true) => {
                    let _ = set_runtime_privacy_state(true, false);
                }
                Err(e) => {
                    return (
                        ApiResponse::err_with_code(e, "PRIVACY_CREDENTIAL_UNAVAILABLE"),
                        0,
                    )
                }
            }
        }
    }
    (
        ApiResponse::ok(PRIVACY_MODE.load(Ordering::Relaxed)),
        deadline,
    )
}

/// Enter privacy mode only when Polaris has a recovery password. An unlock
/// requires a verified password or a system-authentication receipt.
pub(crate) fn set_runtime_privacy_mode(
    config: &ConfigManager,
    value: bool,
    on_change: impl FnOnce(),
) -> Result<ApiResponse<()>, ()> {
    let Ok(_transition) = PRIVACY_TRANSITION.lock() else {
        return Ok(ApiResponse::err_with_code(
            "隐私锁状态不可用",
            "PRIVACY_STATE_UNAVAILABLE",
        ));
    };
    // 密码在锁内判，与清除密码互斥（K1：已锁 ⇒ 有密码）。
    if value {
        match has_password_core(config) {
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
    match set_runtime_privacy_state(value, false) {
        Ok(true) => on_change(),
        Ok(false) => {}
        Err(code) => return Ok(ApiResponse::err_with_code("请通过密码验证解锁", code)),
    }
    Ok(ok_void())
}

/// Set, replace or clear the private password. Replacement and removal require
/// the current password. The recovery password cannot be cleared while enabled.
pub(crate) async fn set_runtime_privacy_password(
    config: &ConfigManager,
    password: &str,
    current: Option<&str>,
) -> ApiResponse<Value> {
    let result = {
        let Ok(_transition) = PRIVACY_TRANSITION.lock() else {
            return ApiResponse::err_with_code("隐私锁状态不可用", "PRIVACY_STATE_UNAVAILABLE");
        };
        let locked = PRIVACY_MODE.load(Ordering::Relaxed);
        // 锁屏态交 set_password_core 先行拒绝；P-X 只在未锁时判，免得锁屏下多出一条猜密码的入口。
        (|| {
            if !locked
                && has_password_with_legacy(config, |manager| {
                    manager.with_current(config_has_password)
                })
                .map_err(SetPasswordError::Other)?
                && !unlock_core(config, current.unwrap_or("")).map_err(SetPasswordError::Other)?
            {
                return Err(SetPasswordError::WrongPassword);
            }
            set_password_core(config, password, locked)
        })()
    };
    match result {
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
    }
}

/// Wait for the configuration writer before checking the host's authorization.
/// Credential validation and the preference write share the lock used by password removal.
pub(crate) async fn set_runtime_privacy_preference_if(
    runtime: &AppRuntime,
    enabled: bool,
    still_authorized: impl FnOnce() -> bool,
) -> ApiResponse<()> {
    let Some(_serial) = runtime.proxy.lock_config_write().await else {
        return config_write_pending();
    };
    write_runtime_privacy_preference(runtime.config(), enabled, still_authorized)
}

fn write_runtime_privacy_preference(
    config: &ConfigManager,
    enabled: bool,
    still_authorized: impl FnOnce() -> bool,
) -> ApiResponse<()> {
    let Ok(_transition) = PRIVACY_TRANSITION.lock() else {
        return ApiResponse::err_with_code("隐私锁状态不可用", "PRIVACY_STATE_UNAVAILABLE");
    };
    if !still_authorized() {
        return ApiResponse::err_with_code("已取消系统认证", "PRIVACY_AUTH_CANCELED");
    }
    if PRIVACY_MODE.load(Ordering::Relaxed) {
        return ApiResponse::err_with_code("请先解锁后修改设置", "PRIVACY_LOCKED");
    }
    if enabled {
        match has_password_core(config) {
            Ok(true) => {}
            Ok(false) => {
                return ApiResponse::err_with_code(
                    "请先设置 Polaris 密码",
                    "PRIVACY_PASSWORD_REQUIRED",
                );
            }
            Err(error) => {
                return ApiResponse::err_with_code(error, "PRIVACY_CREDENTIAL_UNAVAILABLE")
            }
        }
    }
    let patch = [("autoPrivacyMode".into(), Value::Bool(enabled))]
        .into_iter()
        .collect();
    match config_patch_core(config, patch) {
        Ok(_) => ok_void(),
        Err(error) => config_store_error(error),
    }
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

/// R1 / R8：App 密码解锁只在 `method ≠ System` 时受理；系统认证可用时必须走 [`system_unlock_core`]，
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

/// Verify a Polaris password and commit the new mode under the transition lock.
/// An incorrect password returns `ok: false` with the existing retry delay.
pub(crate) async fn unlock_runtime_with_password(
    config: &ConfigManager,
    availability: privacy_auth::Availability,
    password: &str,
    on_unlock: impl FnOnce(),
) -> ApiResponse<Value> {
    let method = match auth_method(availability, config) {
        Ok(method) => method,
        Err(e) => return ApiResponse::err_with_code(e, "PRIVACY_CREDENTIAL_UNAVAILABLE"),
    };
    let result = (|| {
        let _transition = PRIVACY_TRANSITION.lock().map_err(|_| {
            (
                "隐私锁状态不可用".to_string(),
                "PRIVACY_CREDENTIAL_UNAVAILABLE",
            )
        })?;
        let ok = password_unlock_core(config, method, password)?;
        if ok {
            LAST_ACTIVE_MS.store(
                crate::runtime::subscription_scheduler::now_ms(),
                Ordering::Relaxed,
            );
            if set_runtime_privacy_state(false, true) == Ok(true) {
                on_unlock();
            }
        }
        Ok(ok)
    })();
    match result {
        Ok(ok) => {
            apply_unlock_rate_limit(ok).await;
            ApiResponse::ok(json!({ "ok": ok }))
        }
        Err((message, code)) => ApiResponse::err_with_code(message, code),
    }
}

/// Resolve the active credential policy. Release a lock after confirmed
/// credential removal only once the saved preference is disabled successfully.
pub(crate) fn resolve_runtime_privacy_method(
    config: &ConfigManager,
    availability: privacy_auth::Availability,
    on_config_saved: impl FnOnce(&Value),
    on_unlock: impl FnOnce(),
) -> Result<Method, ApiResponse<Value>> {
    let mut method = match auth_method(availability, config) {
        Ok(method) => method,
        Err(e) => {
            return Err(ApiResponse::err_with_code(
                e,
                "PRIVACY_CREDENTIAL_UNAVAILABLE",
            ))
        }
    };
    if method == Method::None {
        let Ok(_transition) = PRIVACY_TRANSITION.lock() else {
            return Err(ApiResponse::err_with_code(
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
                            on_config_saved(&cfg);
                        }
                    }
                    Err(e) => return Err(config_store_error(e)),
                }
                if set_runtime_privacy_state(false, true) == Ok(true) {
                    on_unlock();
                }
            }
            Ok(false) if !locked => {}
            // 锁内复核出 App 密码（L3）：按 `Password` 返回，遮罩切到密码框。没有密码只剩环境性不可用（K2）：
            // 保持锁定。
            Ok(false) => match has_password_core(config) {
                Ok(true) => method = Method::Password,
                Ok(false) => {
                    return Err(ApiResponse::err_with_code(
                        "系统认证暂不可用，请重新登录或启动认证代理",
                        "PRIVACY_SYSTEM_AUTH_ENVIRONMENT",
                    ))
                }
                Err(e) => {
                    return Err(ApiResponse::err_with_code(
                        e,
                        "PRIVACY_CREDENTIAL_UNAVAILABLE",
                    ))
                }
            },
            Err(e) => {
                return Err(ApiResponse::err_with_code(
                    e,
                    "PRIVACY_CREDENTIAL_UNAVAILABLE",
                ))
            }
        }
    }
    Ok(method)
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

/// Validate a system authentication receipt before releasing the lock.
///
/// 入口先看 `availability`（平台可用性），账户确实没有凭据（`NoCredential`）时直接拒绝：
/// 不调系统认证、不改锁定态。Linux 空密码账户（`passwd -S` 为 `NP`）上 polkit 经 PAM `nullok` 无需输入即放行，
/// 不先判就成了空密码解锁。Windows 空密码账户识别后、移动端与 macOS 没有设备密码时同样落在这一类。
/// 环境性不可用（`Environment`，如上次没有认证代理）照常发起认证：账户有凭据，polkit 只能经代理收密码才放行，
/// 这一次就是重新探测，代理起来了就回到 `Available`（M1）。`authenticate` 只在放行时才被 await；
/// `on_unlock` 在临界区内、锁定态确实翻转后调用。
pub(crate) async fn system_unlock_core(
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
    if set_runtime_privacy_state(false, true) == Ok(true) {
        on_unlock();
    }
    Ok(())
}

/// Record physical interaction, clamped to the current wall clock.
pub(crate) fn privacy_touch(at_ms: u64) {
    LAST_ACTIVE_MS.fetch_max(
        at_ms.min(crate::runtime::subscription_scheduler::now_ms()),
        Ordering::Relaxed,
    );
}

/// Apply a native backup publication under its captured selector intent and settle the actual receipt.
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
