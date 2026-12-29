//! 配置运行时：`polaris-store` + `polaris-config-engine` 的运行时装配。
//!
//! Polaris 锚点：`main/services/ConfigManager.ts`。
//! - `loadConfig` → [`ConfigManager::load_full`]（read → sanitize → migrate → validate → 填默认 + currentConfig 缓存）
//! - `saveConfig` → `ConfigManager::save_full`（再跑 sanitize+validate + 原子 tmp→rename 写盘 + 刷缓存）
//! - `get(key)` / `set(key, value)` → currentConfig 投影取值 / 原地改 + 异步落盘
//!
//! 纯逻辑纪律：`store::ConfigStore` / `sanitize` / `validate` / `migrate` 全在 domain crate，
//! 本层仅注入 [`StdFs`]（std::fs，0o600）+ 持有 currentConfig 缓存（Polaris ConfigManager.currentConfig）。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};

use polaris_store::fs::{durable_atomic_write, durable_remove, random_tmp_suffix, ConfigFs, StdFs};
use polaris_store::mesh_guard::{self, REQUIRED_MARKER_FILE};
use polaris_store::{ConfigStore, LoadResult, StoreError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::commands::config::config_version;

mod identity_repair;
mod staged_settings;
#[cfg(test)]
pub(crate) use identity_repair::IdentityConflictGroup;
pub(crate) use identity_repair::{validate_server_identities, IDENTITY_AMBIGUOUS};
pub(crate) use identity_repair::{IdentityConflictRecord, IdentityRepairChoice};
pub use identity_repair::{IdentityConflicts, IdentityRepairRequest};
pub(crate) use staged_settings::{
    sync_traffic_rules_projection, RoutingPlacement, StagedNodeAction, StagedRoutingChecks,
    StagedRoutingScope, StagedSettingsCommit, StagedSettingsConflict, StagedSettingsDiscard,
    StagedSettingsError, StagedSettingsField, StagedSettingsResolution, StagedSettingsScope,
    StagedSettingsSnapshot,
};

/// Failure of the nonblocking saved-state fence, never a usable saved snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SavedCommitError {
    WriterBusy,
    CacheBusy,
    WriterPoisoned,
    CachePoisoned,
    Cold,
}

const DEFERRED_DELETIONS_FILE: &str = "pending-config-deletions.json";
const DEFERRED_DELETIONS_VERSION: u8 = 2;
const STAGED_PENDING_FILE: &str = "staged-config.pending";
const STAGED_PENDING_VERSION: u8 = 1;

/// A legacy operation owns admission until its last stop/start/swap effect has
/// completed. The counter is incremented under ConfigManager's write lock;
/// DNS takeover retains an active lease while its blocking helper IPC runs.
/// This guard owns only an Arc, so it can cross async awaits.
#[must_use]
pub(crate) struct LegacyStartLease {
    active: Arc<AtomicUsize>,
}

impl Drop for LegacyStartLease {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum MeshMarkerPhase {
    Preparing,
    Enabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MeshRequiredMarker {
    phase: MeshMarkerPhase,
    local_id: String,
    legacy_config_digest: String,
}

/// One process lifetime's stop authority. A fresh boot identity is fixed by
/// ProxyRuntime construction. A caller-supplied boot string cannot recreate it.
#[derive(Debug)]
pub(crate) struct StopRuntimeDomain {
    boot_id: String,
}

impl StopRuntimeDomain {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            boot_id: uuid::Uuid::new_v4().to_string(),
        })
    }

    #[cfg(test)]
    pub(crate) fn with_boot_for_test(boot_id: &str) -> Arc<Self> {
        Arc::new(Self {
            boot_id: boot_id.into(),
        })
    }

    pub(crate) fn boot_id(&self) -> &str {
        &self.boot_id
    }
}

fn ts_control_authority(server: &Value) -> Result<String, StoreError> {
    polaris_config_engine::user_config::effective_view::tailscale_control_authority(server)
        .map_err(StoreError::validation)
}

/// Ordinary snapshots cannot clear a redacted secret or revive an inactive key. Deleted
/// nodes are deliberately never copied back: credentials live only in their original node.
fn reconcile_tailscale_credentials(
    previous: &Value,
    incoming: &mut Value,
    trusted_target: Option<&str>,
) -> Result<(), StoreError> {
    use polaris_config_engine::user_config::effective_view::{
        park_tailscale_auth_key, retained_tailscale_auth_key, tailscale_credential_revision,
    };
    let Some(nodes) = incoming.get_mut("servers").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    // Keep a duplicate marker instead of silently choosing a credential owner.
    // None is a real key here: absent/non-string IDs matched one another before.
    let mut previous_by_id: std::collections::HashMap<Option<&str>, Option<&Value>> =
        std::collections::HashMap::new();
    for old in previous
        .get("servers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        previous_by_id
            .entry(old.get("id").and_then(Value::as_str))
            .and_modify(|entry| *entry = None)
            .or_insert(Some(old));
    }
    for node in nodes {
        let id = node.get("id").and_then(Value::as_str).map(str::to_owned);
        let intent = node
            .as_object_mut()
            .and_then(|object| object.remove("tailscaleCredentialIntent"));
        if let Some(settings) = node
            .get_mut("tailscaleSettings")
            .and_then(Value::as_object_mut)
        {
            settings.remove("retainedAuthKeyAvailable");
            settings.remove("tailscaleCredentialRevision");
        }
        let current = match previous_by_id.get(&id.as_deref()) {
            Some(Some(current)) => Some(*current),
            None => None,
            Some(None) => {
                return Err(StoreError::validation(if id.is_some() {
                    IDENTITY_AMBIGUOUS
                } else {
                    "credentialRevisionChanged"
                }))
            }
        };
        if let Some(intent) = intent {
            let object = intent
                .as_object()
                .filter(|object| object.len() == 2)
                .ok_or_else(|| StoreError::validation("invalidCredentialIntent"))?;
            if object.get("action").and_then(Value::as_str) != Some("clear") {
                return Err(StoreError::validation("invalidCredentialIntent"));
            }
            let expected = object
                .get("expectedCredentialRevision")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| StoreError::validation("invalidCredentialIntent"))?;
            let current =
                current.ok_or_else(|| StoreError::validation("credentialRevisionChanged"))?;
            if node.get("protocol").and_then(Value::as_str) != Some("tailscale")
                || current.get("protocol") != node.get("protocol")
                || current
                    .get("tailscaleSettings")
                    .and_then(|s| s.get("sourceTag"))
                    != node
                        .get("tailscaleSettings")
                        .and_then(|s| s.get("sourceTag"))
                || tailscale_credential_revision(current).as_deref() != Some(expected)
                || ts_control_authority(current)? != ts_control_authority(node)?
            {
                return Err(StoreError::validation("credentialRevisionChanged"));
            }
            if let Some(settings) = node
                .get_mut("tailscaleSettings")
                .and_then(Value::as_object_mut)
            {
                settings.remove("authKey");
                settings.remove("retainedAuthKey");
            }
            continue;
        }
        if id.as_deref().is_some_and(|id| Some(id) == trusted_target) {
            retained_tailscale_auth_key(node).map_err(StoreError::validation)?;
            continue;
        }
        if node.get("protocol").and_then(Value::as_str) != Some("tailscale") {
            // Changing the original node's purpose removes its credentials. Preserve
            // unrelated settings, but don't leave a secret with no reachable TS clear UI.
            // This does not retire SDK state or provide any session-owner evidence.
            if let Some(previous) = current
                .filter(|old| old.get("protocol").and_then(Value::as_str) == Some("tailscale"))
                .and_then(|old| old.get("tailscaleSettings"))
                .and_then(Value::as_object)
            {
                let object = node
                    .as_object_mut()
                    .ok_or_else(|| StoreError::validation("invalidCredentialIntent"))?;
                if object.get("tailscaleSettings").is_some_and(Value::is_null) {
                    object.remove("tailscaleSettings");
                }
                let settings = object
                    .entry("tailscaleSettings")
                    .or_insert_with(|| serde_json::json!({}))
                    .as_object_mut()
                    .ok_or_else(|| StoreError::validation("invalidCredentialIntent"))?;
                for (name, value) in previous {
                    if !matches!(
                        name.as_str(),
                        "authKey"
                            | "retainedAuthKey"
                            | "retainedAuthKeyAvailable"
                            | "tailscaleCredentialRevision"
                    ) {
                        settings
                            .entry(name.clone())
                            .or_insert_with(|| value.clone());
                    }
                }
                settings.remove("authKey");
                settings.remove("retainedAuthKey");
            }
            continue;
        }
        let authority = ts_control_authority(node)?;
        if let Some(current) =
            current.filter(|old| old.get("protocol").and_then(Value::as_str) == Some("tailscale"))
        {
            let mut retained_current = current.clone();
            let current_record =
                retained_tailscale_auth_key(current).map_err(StoreError::validation)?;
            let issuer_changed = ts_control_authority(current)? != authority;
            if issuer_changed {
                // Even a different incoming ordinary key is not an explicit login at
                // the new issuer. Retain the actual old key at its actual old issuer.
                park_tailscale_auth_key(&mut retained_current).map_err(StoreError::validation)?;
            }
            let old_settings = retained_current.get("tailscaleSettings");
            if node.get("tailscaleSettings").is_none_or(Value::is_null) {
                node.as_object_mut()
                    .ok_or_else(|| StoreError::validation("invalidCredentialIntent"))?
                    .insert("tailscaleSettings".into(), serde_json::json!({}));
            }
            let Some(settings) = node
                .get_mut("tailscaleSettings")
                .and_then(Value::as_object_mut)
            else {
                return Err(StoreError::validation("invalidCredentialIntent"));
            };
            if let Some(previous) = current.get("tailscaleSettings").and_then(Value::as_object) {
                use polaris_config_engine::user_config::server_config::TAILSCALE_CANDIDATE_SETTINGS_FIELDS;
                for (name, value) in previous {
                    if name == "sourceTag"
                        || !TAILSCALE_CANDIDATE_SETTINGS_FIELDS.contains(&name.as_str())
                            && !settings.contains_key(name)
                    {
                        settings.insert(name.clone(), value.clone());
                    }
                }
            }
            let new_key = settings
                .get("authKey")
                .and_then(Value::as_str)
                .filter(|key| !key.trim().is_empty());
            let old_key = current
                .get("tailscaleSettings")
                .and_then(|settings| settings.get("authKey"))
                .and_then(Value::as_str)
                .filter(|key| !key.trim().is_empty());
            if !issuer_changed
                && (old_key.is_some() || current_record.is_some())
                && new_key.is_some_and(|key| {
                    Some(key) != old_key
                        && current_record
                            .as_ref()
                            .map(|record| record.auth_key.as_str())
                            != Some(key)
                })
            {
                // An ordinary edit can retain a newly entered key for manual login, but
                // cannot quietly turn that edit into a new automatic credential.
                settings.insert("retainedAuthKey".into(), serde_json::json!({
                    "authKey":new_key.expect("different nonempty key"), "controlAuthority":authority
                }));
                settings.remove("authKey");
                continue;
            }
            if let Some(record) = old_settings.and_then(|settings| settings.get("retainedAuthKey"))
            {
                settings.insert("retainedAuthKey".into(), record.clone());
                // Preserve only a currently active key, never a stale renderer or
                // imported snapshot's active field in an already parked node.
                match old_settings.and_then(|settings| settings.get("authKey")) {
                    Some(key) if current_record.is_some() => {
                        settings.insert("authKey".into(), key.clone());
                    }
                    _ => {
                        settings.remove("authKey");
                    }
                }
            } else {
                settings.remove("retainedAuthKey");
                // Omission/redaction is not a legacy clear operation either.
                if let Some(key) = old_settings.and_then(|settings| settings.get("authKey")) {
                    if settings.get("authKey").is_none_or(|value| {
                        value.is_null()
                            || value.as_str().is_some_and(|value| value.trim().is_empty())
                    }) {
                        settings.insert("authKey".into(), key.clone());
                    }
                }
            }
        } else if let Some(record) =
            retained_tailscale_auth_key(node).map_err(StoreError::validation)?
        {
            // Explicit backup imports may establish a new node ID, but an old-issuer
            // key must not become automatic input at a different imported authority.
            if record.control_authority != authority {
                if let Some(settings) = node
                    .get_mut("tailscaleSettings")
                    .and_then(Value::as_object_mut)
                {
                    settings.remove("authKey");
                }
            }
        }
    }
    Ok(())
}

/// 未保存草稿对运行态节点选择的最小投影。正文仍只在渲染端；这里不复制配置，只携带自动故障切换
/// 必须知道的节点 id。`scope_known=false` 只会来自升级前的空 marker：此时调用方必须保守地把整个
/// 节点域视为未知，不能猜一份草稿没有改节点。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StagedNodeMask {
    pub pending: bool,
    pub node_ids: BTreeSet<String>,
    pub scope_known: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StagedPendingMarker {
    version: u8,
    node_ids: BTreeSet<String>,
}

/// [`ConfigManager::with_current`] 闭包内的**重入探针**（debug 构型，release 完全编译掉）。
///
/// # 为什么要有牙，而不是只写一行注释
///
/// `with_current` 的闭包跑在 `cache` 的**读锁**里，闭包内再碰 `ConfigManager` 就是死锁面（细节见该
/// 方法文档）。而这个坑的失效形态**极不友好**：
/// - 取写锁那条（`save_full` / `set_value`）是**必然**自死锁 —— 一写就挂，尚算显形；
/// - 取读锁那条（`current` / 嵌套 `with_current`）平时**看起来是好的** —— std 的 `RwLock` 在无写者
///   排队时递归读通常拿得到，只有「恰好有另一条腿在写配置」的那一瞬才永久阻塞。也就是说它能过
///   全部单测、过 code review、过真机冒烟，然后在用户改配置的那一刻挂死。
///
/// 靠文档防这种坑等于没防。故 debug 构型下用一个 thread-local 深度计数把「在闭包里又回来读/写配置」
/// **就地打成 panic**：坏用法在写出来的当天、在单测里就炸，而不是在生产里挂死。
/// release 构型下 [`ReentrancyProbe`] 是零字段 ZST、`enter`/`Drop` 皆空 —— 无 TLS 访问、无分支。
#[cfg(debug_assertions)]
mod reentrancy {
    use std::cell::Cell;

    thread_local! {
        /// 当前线程正处在几层 `with_current` 闭包里（>0 = 读锁在手，禁止再碰 ConfigManager）。
        static DEPTH: Cell<u32> = const { Cell::new(0) };
    }

    /// 进入闭包时 +1、离开（含 panic 展开）时 -1。用 `Drop` 而非手工配对：闭包 panic 时也必须归零，
    /// 否则一个失败测试会把同线程后续所有配置读全打成 panic，故障从一条变成一片。
    pub(super) struct ReentrancyProbe;

    impl ReentrancyProbe {
        pub(super) fn enter() -> Self {
            DEPTH.with(|d| d.set(d.get() + 1));
            Self
        }
    }

    impl Drop for ReentrancyProbe {
        fn drop(&mut self) {
            DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
        }
    }

    /// `ConfigManager` 每个入口开头调一次：若正在 `with_current` 闭包里 → 立刻 panic。
    pub(super) fn deny_inside_projection(entry: &str) {
        assert!(
            DEPTH.with(Cell::get) == 0,
            "ConfigManager::{entry} 在 with_current 闭包内被调用 —— 读锁正持在手上，\
             取写锁必然自死锁、递归读会在有写者排队时永久阻塞。闭包内只做纯投影，\
             把第二次配置读平铺到闭包外面。"
        );
    }
}

#[cfg(not(debug_assertions))]
mod reentrancy {
    pub(super) struct ReentrancyProbe;
    impl ReentrancyProbe {
        #[inline(always)]
        pub(super) fn enter() -> Self {
            Self
        }
    }
    #[inline(always)]
    pub(super) fn deny_inside_projection(_entry: &str) {}
}

use reentrancy::{deny_inside_projection, ReentrancyProbe};

/// [`ConfigManager::update`] 闭包的裁决：写不写盘，以及调用方要 return 的那个值。
///
/// 两个变体**都带 `R`**：「不写」在真实站点上通常是**以另一种方式成功了**
/// （净零序、无命中、内容等价），不是失败 —— 失败走 `Err(StoreError)` 或调用方自己塞进 `R`。
#[derive(Debug)]
pub enum Decision<R> {
    /// 落盘，然后把 `R` 与已落盘的配置一起还给调用方。
    Write(R),
    /// **不落盘、不广播**，直接把 `R` 还给调用方（闭包对 cfg 的改动一律丢弃）。
    Skip(R),
}

/// 「配置已保存、运行态尚未 Apply」期间必须保留的不可逆删除意图。
///
/// 这不是第二份配置：条目只携带执行副作用所需的最小身份。执行前仍会对照最新 config 复核；若实体
/// 已被重新加入，则丢弃意图而不删除。WARP token 只落 0o600 的运行时状态文件，不进入前端快照/备份。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum DeferredConfigDeletion {
    RuleResource {
        file_name: String,
    },
    BuiltinRuleResource {
        tag: String,
        file_name: String,
    },
    AppIcon {
        app_id: String,
    },
    TailscaleState {
        server_id: String,
    },
    TailscaleDirectory {
        intent: polaris_mesh::tailscale_state::directory_retirement::DirectoryDeletionIntent,
    },
    WarpDevice {
        server_id: String,
        device_id: String,
        token: String,
    },
}

// Test assertion diagnostics must not expose any deletion payload fields.
#[cfg(test)]
impl std::fmt::Debug for DeferredConfigDeletion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::RuleResource { .. } => "RuleResource",
            Self::BuiltinRuleResource { .. } => "BuiltinRuleResource",
            Self::AppIcon { .. } => "AppIcon",
            Self::TailscaleState { .. } => "TailscaleState",
            Self::TailscaleDirectory { .. } => "TailscaleDirectory",
            Self::WarpDevice { .. } => "WarpDevice",
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeferredDeletionJournal {
    version: u8,
    entries: Vec<DeferredConfigDeletion>,
    // Exact registrations for saved-settings revert. File names remain the
    // cleanup identity because multiple resources may point to the same file.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    removed_rule_resources: BTreeMap<String, Value>,
}

impl Default for DeferredDeletionJournal {
    fn default() -> Self {
        Self {
            version: DEFERRED_DELETIONS_VERSION,
            entries: Vec::new(),
            removed_rule_resources: BTreeMap::new(),
        }
    }
}

/// 延迟删除消费结果。只暴露计数，绝不把可能含 WARP token 的条目带进日志或 IPC。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct DeferredDeletionSummary {
    pub applied: usize,
    pub cancelled: usize,
    pub retrying: usize,
}

/// Canonical candidate and the exact writer revision it was prepared against.
pub(crate) struct PreparedConfigEdit {
    pub(crate) previous: Value,
    pub(crate) candidate: Value,
    pub(crate) revision: u64,
    provisional_tailscale: Option<(String, Arc<AtomicBool>)>,
}

struct PublishedConfig {
    value: Arc<Value>,
    revision: u64,
    // Volatile row watches exist only for Add dialogs with an unfinished login.
    provisional_tailscale_rows: BTreeMap<String, (Value, Weak<AtomicBool>)>,
}

pub(crate) const PRIVACY_PASSWORD_KEY: &str = "privacyPassword";
pub(crate) const PRIVACY_PASSWORD_HASH_KEY: &str = "privacyPasswordHash";

#[derive(Clone, Copy)]
pub(crate) struct ShellPreferences<'a> {
    pub(crate) language: Option<&'a str>,
    pub(crate) ui_theme: Option<&'a str>,
    pub(crate) auto_privacy_mode: bool,
}

impl<'a> ShellPreferences<'a> {
    fn read(config: &'a Value) -> Self {
        Self {
            language: config["language"].as_str(),
            ui_theme: config["uiTheme"].as_str(),
            auto_privacy_mode: config["autoPrivacyMode"].as_bool().unwrap_or(false),
        }
    }
}

struct IdentityConflictShell {
    preferences: Value,
    legacy_password_hash: Option<String>,
    legacy_plaintext_present: bool,
}

impl IdentityConflictShell {
    fn from_raw(raw: &Value) -> Self {
        let saved = ShellPreferences::read(raw);
        Self {
            preferences: serde_json::json!({
                "language": saved.language,
                "uiTheme": saved.ui_theme,
                "autoPrivacyMode": saved.auto_privacy_mode,
            }),
            legacy_password_hash: raw[PRIVACY_PASSWORD_HASH_KEY]
                .as_str()
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            legacy_plaintext_present: raw[PRIVACY_PASSWORD_KEY]
                .as_str()
                .is_some_and(|value| !value.is_empty()),
        }
    }
}

enum ConfigCacheEntry {
    Published(PublishedConfig),
    IdentityConflict(IdentityConflictShell),
}

impl ConfigCacheEntry {
    fn require_published(&self) -> Result<&PublishedConfig, StoreError> {
        match self {
            Self::Published(saved) => Ok(saved),
            Self::IdentityConflict(_) => Err(StoreError::validation(IDENTITY_AMBIGUOUS)),
        }
    }

    fn published_mut(&mut self) -> Option<&mut PublishedConfig> {
        match self {
            Self::Published(saved) => Some(saved),
            Self::IdentityConflict(_) => None,
        }
    }

    fn shell_read(&self) -> (&Value, Option<&IdentityConflictShell>) {
        match self {
            Self::Published(saved) => (&saved.value, None),
            Self::IdentityConflict(shell) => (&shell.preferences, Some(shell)),
        }
    }
}

fn is_identity_conflict_error(error: &StoreError) -> bool {
    matches!(error, StoreError::Validation(reason) if reason == IDENTITY_AMBIGUOUS)
}

/// Window-local read cursor. A weak pointer retains no private configuration.
#[derive(Default)]
pub(crate) struct ConfigPublicationCursor {
    last: Option<(u64, Weak<Value>)>,
}

pub(crate) enum ConfigPublicationRead<T> {
    Unavailable,
    Unchanged,
    Snapshot { revision: u64, value: T },
}

impl ConfigPublicationCursor {
    fn observe<T>(
        &mut self,
        published: Option<(&Arc<Value>, u64)>,
        project: impl FnOnce(&Value) -> T,
    ) -> ConfigPublicationRead<T> {
        let Some((config, revision)) = published else {
            self.last = None;
            return ConfigPublicationRead::Unavailable;
        };
        let key = Arc::downgrade(config);
        if self
            .last
            .as_ref()
            .is_some_and(|(last_revision, last_config)| {
                *last_revision == revision && last_config.ptr_eq(&key)
            })
        {
            return ConfigPublicationRead::Unchanged;
        }
        let value = project(config);
        self.last = Some((revision, key));
        ConfigPublicationRead::Snapshot { revision, value }
    }
}

#[cfg(test)]
mod published_projection_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn published_cursor_skips_same_identity_but_not_same_revision_reload_or_replacement() {
        let mut cursor = ConfigPublicationCursor::default();
        let reads = Cell::new(0);
        let product = |cfg: &Value| {
            reads.set(reads.get() + 1);
            cfg["value"].as_u64().unwrap()
        };
        let first = Arc::new(serde_json::json!({"value": 7}));
        let reload = Arc::new(serde_json::json!({"value": 8}));
        assert!(matches!(
            cursor.observe(Some((&first, 2)), product),
            ConfigPublicationRead::Snapshot {
                revision: 2,
                value: 7
            }
        ));
        for _ in 0..10 {
            assert!(matches!(
                cursor.observe(Some((&first, 2)), product),
                ConfigPublicationRead::Unchanged
            ));
        }
        assert!(matches!(
            cursor.observe(Some((&reload, 2)), product),
            ConfigPublicationRead::Snapshot {
                revision: 2,
                value: 8
            }
        ));
        assert!(matches!(
            cursor.observe(Some((&reload, 3)), product),
            ConfigPublicationRead::Snapshot {
                revision: 3,
                value: 8
            }
        ));
        assert_eq!(reads.get(), 3);
        assert_eq!(
            Arc::strong_count(&reload),
            1,
            "no private config is retained"
        );
    }

    #[test]
    fn writer_contention_keeps_only_a_previously_displayed_projection() {
        let dir = crate::test_support::TestDir::new("published-projection-");
        let config = ConfigManager::new(dir.to_path_buf());
        config.load_full().unwrap();
        let mut cursor = ConfigPublicationCursor::default();
        let read = |cursor: &mut ConfigPublicationCursor| {
            config.observe_published_projection(cursor, |_| ())
        };
        assert!(matches!(
            read(&mut cursor),
            ConfigPublicationRead::Snapshot { .. }
        ));
        let mut writer = config.cache.write().unwrap();
        assert!(matches!(
            read(&mut cursor),
            ConfigPublicationRead::Unchanged
        ));
        assert!(matches!(
            read(&mut ConfigPublicationCursor::default()),
            ConfigPublicationRead::Unavailable
        ));
        *writer = None;
        drop(writer);
        assert!(matches!(
            read(&mut cursor),
            ConfigPublicationRead::Unavailable
        ));
    }

    #[test]
    fn missing_publication_clears_previous_window_receipt_without_loading() {
        let mut cursor = ConfigPublicationCursor::default();
        let config = Arc::new(serde_json::json!({}));
        assert!(matches!(
            cursor.observe(Some((&config, 0)), |_| ()),
            ConfigPublicationRead::Snapshot { revision: 0, .. }
        ));
        assert!(matches!(
            cursor.observe::<()>(None, |_| panic!("no capture on a cold publication")),
            ConfigPublicationRead::Unavailable
        ));
        assert!(matches!(
            cursor.observe(Some((&config, 0)), |_| ()),
            ConfigPublicationRead::Snapshot { revision: 0, .. }
        ));
    }
}

fn server_row<'a>(config: &'a Value, id: &str) -> Option<&'a Value> {
    config["servers"]
        .as_array()?
        .iter()
        .find(|row| row["id"].as_str() == Some(id))
}

/// Check edited VPN clients before tolerant sanitization can turn a failed
/// save into a deletion. Existing rows may still be repaired or removed.
fn validate_changed_vpn_clients(previous: &Value, incoming: &Value) -> Result<(), StoreError> {
    use polaris_config_engine::builder::endpoints::{
        validate_ikev2_client, validate_masque_client,
    };
    use polaris_config_engine::user_config::server_config::{Protocol, ServerConfig};

    if incoming.get("servers") == previous.get("servers") {
        return Ok(());
    }
    let previous: BTreeMap<&str, &Value> = previous["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| Some((row["id"].as_str()?, row)))
        .collect();
    for row in incoming["servers"].as_array().into_iter().flatten() {
        if !matches!(
            row["protocol"].as_str(),
            Some("ikev2-client" | "masque-client")
        ) || row["id"].as_str().and_then(|id| previous.get(id).copied()) == Some(row)
        {
            continue;
        }
        let server: ServerConfig = serde_json::from_value(row.clone())
            .map_err(|_| StoreError::validation("vpn-client-settings-invalid"))?;
        match server.protocol {
            Protocol::Ikev2Client => validate_ikev2_client(&server),
            Protocol::MasqueClient => validate_masque_client(&server),
            _ => unreachable!("VPN client wire names were checked"),
        }
        .map_err(StoreError::validation)?;
    }
    Ok(())
}

/// 配置运行时（`State`-managed，单实例）。
///
/// 持有配置目录路径 + currentConfig 缓存（`RwLock<Value>`，读多写少）。
/// FS 经 [`StdFs`]（std::fs 实现，写入 0o600）——纯逻辑 crate 的 trait 注入点。
pub struct ConfigManager {
    /// 配置目录（`<app_config_dir>/polaris/`）。
    dir: PathBuf,
    /// config.json 绝对路径。
    path: PathBuf,
    /// currentConfig 缓存（Polaris ConfigManager.currentConfig；首次 load 填充）。
    cache: RwLock<Option<ConfigCacheEntry>>,
    /// **配置文件事务锁** —— 读取时可能发生的首装/迁移落盘、普通保存、原子读改写与删除日志消费
    /// 全部按这把锁串行。这样不只避免两个 writer 丢更新，也避免 `load_full` 的迁移落盘从旁路覆盖
    /// 一次已完成的更新。
    ///
    /// **与 [`Self::cache`] 是两把互不相干的锁**，这一点是本设计成立的前提：临界区内会调
    /// `load_full_under_write_lock`（末尾取 `cache` 写锁）与保存腿（先取读锁拿旧 icon id、末尾取写锁刷缓存），
    /// 若本锁与 `cache` 是同一把，那两次调用就是自死锁。
    write_lock: Mutex<()>,
    builtin_rule_publication: tokio::sync::Mutex<()>,
    saved_revision: AtomicU64,
    legacy_start_leases: Arc<AtomicUsize>,
    /// 配置保存与延迟删除消费的事务锁。所有 save 都经它串行，关掉「journal 已写、config 未写时被
    /// Apply 提前消费」及「消费复核后实体又被并发加入」两类竞态；与 `write_lock` 分离以免锁层反转。
    deferred_delete_lock: Mutex<()>,
    /// Held configuration edits and their runtime admission mask share one revision.
    staged_settings: RwLock<staged_settings::StagedSettings>,
    /// Test-only pre-publication failure, scoped to this manager. Reads stay
    /// available so update/CAS tests can reach the write leg without changing D.
    #[cfg(test)]
    test_fail_before_config_persist_once: AtomicBool,
}

impl ConfigManager {
    /// Fail only this manager's next config persistence attempt, after the
    /// ordinary read, CAS and validation legs have completed successfully.
    #[cfg(test)]
    pub(crate) fn fail_next_config_persist_for_test(&self) {
        self.test_fail_before_config_persist_once
            .store(true, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn hold_write_lock_for_test(&self) -> std::sync::MutexGuard<'_, ()> {
        self.write_lock.lock().unwrap()
    }

    /// 新建（dir = `<app_config_dir>/polaris/`）。不立即读盘——lazy load（首次命令触发）。
    pub fn new(dir: PathBuf) -> Self {
        let path = dir.join("config.json");
        let clean_exit = StdFs.exists(&dir.join(crate::clean_exit::CLEAN_EXIT_MARKER_FILENAME));
        let staged_settings = staged_settings::StagedSettings::load(&dir, clean_exit);
        Self {
            dir,
            path,
            cache: RwLock::new(None),
            write_lock: Mutex::new(()),
            builtin_rule_publication: tokio::sync::Mutex::new(()),
            saved_revision: AtomicU64::new(0),
            legacy_start_leases: Arc::new(AtomicUsize::new(0)),
            deferred_delete_lock: Mutex::new(()),
            staged_settings: RwLock::new(staged_settings),
            #[cfg(test)]
            test_fail_before_config_persist_once: AtomicBool::new(false),
        }
    }

    /// 配置目录（供其他运行时复用，如 mesh state / helper token）。
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// config.json 路径。
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Legacy start admission reads the raw disk document under the same lock as
    /// marker publication and config writes. A present marker (including a bad
    /// or preparing marker), managed fields without a marker, or unreadable raw
    /// input cannot be interpreted as permission to use the old start path.
    /// This is only a legacy fence; managed starts require the shared Apply
    /// coordinator's persisted claim and are unsupported here.
    #[cfg(any(not(target_os = "android"), test))]
    pub(crate) fn admit_legacy_start(&self) -> Result<(), StoreError> {
        deny_inside_projection("admit_legacy_start");
        let _write_guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.admit_legacy_start_under_write_lock()
    }

    pub(crate) fn lease_legacy_start(&self) -> Result<LegacyStartLease, StoreError> {
        deny_inside_projection("lease_legacy_start");
        let _write_guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.lease_legacy_start_under_write_lock()
    }

    fn lease_legacy_start_under_write_lock(&self) -> Result<LegacyStartLease, StoreError> {
        self.admit_legacy_start_under_write_lock()?;
        self.legacy_start_leases.fetch_add(1, Ordering::SeqCst);
        Ok(LegacyStartLease {
            active: Arc::clone(&self.legacy_start_leases),
        })
    }

    /// Keep an already-admitted legacy operation fenced while its blocking
    /// helper IPC runs after the awaiting future is cancelled. A standalone
    /// Stop has no legacy lease, so it remains usable in managed mode.
    pub(crate) fn retain_active_legacy_start_lease(&self) -> Option<LegacyStartLease> {
        deny_inside_projection("retain_active_legacy_start_lease");
        let _write_guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.legacy_start_leases.load(Ordering::SeqCst) == 0 {
            return None;
        }
        self.legacy_start_leases.fetch_add(1, Ordering::SeqCst);
        Some(LegacyStartLease {
            active: Arc::clone(&self.legacy_start_leases),
        })
    }

    fn admit_legacy_start_under_write_lock(&self) -> Result<(), StoreError> {
        match std::fs::symlink_metadata(self.mesh_marker_path()) {
            Ok(_) => {
                return Err(StoreError::validation(
                    "managed mesh route requires a coordinated start (unsupported)",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(StoreError::Io(error.to_string())),
        }
        let metadata = match std::fs::symlink_metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(StoreError::Io(error.to_string())),
        };
        if !metadata.file_type().is_file() {
            return Err(StoreError::validation(
                "legacy start requires a regular config document",
            ));
        }
        let raw = std::fs::read(&self.path).map_err(|error| StoreError::Io(error.to_string()))?;
        let document: Value = serde_json::from_slice(&raw).map_err(StoreError::from_parse)?;
        if !document.is_object() || mesh_guard::has_managed_fields(&document) {
            return Err(StoreError::validation(
                "legacy start requires an intact unmanaged config document",
            ));
        }
        Ok(())
    }

    /// Shared admission for unsaved edits, including recovered legacy markers.
    #[must_use]
    pub fn has_staged_pending(&self) -> bool {
        self.staged_settings
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pending()
    }

    /// 自动故障切换消费的草稿节点遮罩快照。`pending=false` 时其余字段没有语义；升级前空 marker
    /// 会得到 `pending=true, scope_known=false`，调用方据此 fail-closed。
    #[must_use]
    pub fn staged_node_mask(&self) -> StagedNodeMask {
        self.staged_settings
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .mask()
    }

    /// 更新未保存草稿标记。内存位先更新，确保当前进程里的托盘入口立即看到；持久文件 best-effort，
    /// 失败不会反过来吃掉渲染端草稿，只会让崩溃后的自动连接少一道后端保险（前端恢复后会再次同步）。
    #[cfg(test)]
    pub fn set_staged_pending(&self, pending: bool) {
        self.set_staged_pending_snapshot(pending, None);
    }

    /// Produce a version 1 marker for tests of the migration boundary.
    #[cfg(test)]
    pub fn set_staged_pending_snapshot(&self, pending: bool, node_ids: Option<Vec<String>>) {
        let scope_known = node_ids.is_some();
        let node_ids: BTreeSet<String> = node_ids.unwrap_or_default().into_iter().collect();
        let mut guard = self
            .staged_settings
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !guard.set_legacy(pending.then(|| StagedNodeMask {
            pending,
            node_ids: node_ids.clone(),
            scope_known,
        })) {
            return;
        }
        let path = self.dir.join(STAGED_PENDING_FILE);
        let result = if pending {
            let marker = StagedPendingMarker {
                version: STAGED_PENDING_VERSION,
                node_ids,
            };
            serde_json::to_string(&marker)
                .map_err(StoreError::from)
                .and_then(|content| {
                    StdFs
                        .create_dir_all(&self.dir)
                        .and_then(|()| StdFs.write(&path, &content))
                })
        } else {
            StdFs.remove(&path)
        };
        if let Err(error) = result {
            log::warn!("同步未保存草稿标记失败（pending={pending}）: {error}");
        }
    }

    /// 加载配置（read → sanitize → migrate → validate + 填默认），刷新 currentConfig 缓存。
    ///
    /// 维度7 #7：坏 JSON/坏字段绝不崩溃，回落默认配置；损坏的磁盘真实文件绝不覆盖。仅新装默认值
    /// 与迁移链已确认的改写会在本层 best-effort 落盘，保证带标记迁移真正一次完成。
    pub fn load_full(&self) -> Result<Value, StoreError> {
        deny_inside_projection("load_full");
        let _write_guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.load_full_under_write_lock()
    }

    /// Reload an imported document for migration only while it is still the
    /// saved revision. A successful migration may give that document a new revision.
    /// Claim the publication before releasing the writer, so a later node
    /// selection cannot be superseded by a delayed restore notification.
    pub(crate) fn load_full_if_saved_revision<T>(
        &self,
        revision: u64,
        claim: impl FnOnce(u64) -> T,
    ) -> Result<Option<(Value, T)>, StoreError> {
        deny_inside_projection("load_full_if_saved_revision");
        let _writer = self
            .write_lock
            .lock()
            .map_err(|_| StoreError::validation("config writer unavailable"))?;
        if self.saved_revision() != revision {
            return Ok(None);
        }
        let config = self.load_full_under_write_lock()?;
        Ok(Some((config, claim(self.saved_revision()))))
    }

    /// 调用方已持有 [`Self::write_lock`] 的加载腿。加载本身可能因首装或迁移而写盘，所以不能当成
    /// 普通只读操作从事务锁旁路执行。
    fn load_full_under_write_lock(&self) -> Result<Value, StoreError> {
        let loaded = self.read_and_publish_config();
        if loaded
            .as_ref()
            .is_err_and(|error| !is_identity_conflict_error(error))
        {
            if let Ok(mut cache) = self.cache.write() {
                if matches!(&*cache, Some(ConfigCacheEntry::IdentityConflict(_))) {
                    *cache = None;
                }
            }
        }
        loaded
    }

    fn read_and_publish_config(&self) -> Result<Value, StoreError> {
        let marker = self.mesh_required_marker()?;
        if marker
            .as_ref()
            .is_some_and(|marker| marker.phase == MeshMarkerPhase::Preparing)
        {
            return Err(StoreError::validation(
                "mesh route migration is preparing; explicit recovery is required",
            ));
        }
        // Identity recovery is a separate capability. Check disk identities before
        // load-time sanitization or migration can rewrite the ambiguous document.
        // Read/parse failures still belong to the existing load/fallback handling.
        if let Ok(raw) = self.raw_disk_for_mesh_under_write_lock() {
            if let Err(error) = validate_server_identities(&raw) {
                if is_identity_conflict_error(&error) {
                    if let Ok(mut cache) = self.cache.write() {
                        *cache = Some(ConfigCacheEntry::IdentityConflict(
                            IdentityConflictShell::from_raw(&raw),
                        ));
                    }
                }
                return Err(error);
            }
        }
        let LoadResult {
            mut config,
            loaded_from_disk,
            migration_delta,
            was_missing,
            error,
            protected_error,
        } = ConfigStore::load(&StdFs, &self.path);
        if let Some(error) = protected_error {
            return Err(error);
        }
        Self::validate_mesh_profile(marker.as_ref(), &config, !was_missing && error.is_none())?;
        // ConfigStore::load has already sanitized/migrated the document. Protect the
        // actual result before either publishing it or warming the runtime cache,
        // including loads whose sanitizer changed servers without a migration delta.
        if mesh_guard::has_managed_fields(&config) {
            let previous = self.raw_disk_for_mesh_under_write_lock()?;
            mesh_guard::reconcile_untrusted(&previous, &mut config)?;
        }
        // 加载或校验失败 → 回落默认（LoadResult 已处理），但记日志保留 error 上下文。
        if let Some(e) = &error {
            log::warn!("config load fallback (loaded_from_disk={loaded_from_disk}): {e}");
        }
        // 新装（文件本不存在）→ 落盘一次默认配置；迁移有改写 → 同步落盘迁移值与幂等标记。
        // 若只把迁移后的 Value 放进 cache、忽略 migration_delta，重启后还会从旧磁盘形态重复迁移；
        // 更糟的是「用户关闭预热」这类一次性默认纠偏无法证明已经完成。损坏配置的 fallback 同时满足
        // was_missing=false + migration_delta.changed=false，仍保持“不覆盖损坏原件”的安全边界。
        //
        // 第 4 参是**原子写的 12hex tmp 后缀**（`randomBytes(6).toString('hex')` 等价），
        // 不是品牌名/应用名。此处曾误传字面量 `"polaris"` → debug 撞 `tmp_path` 的
        // `debug_assert` **首启即崩**（本行正是 P0 的触发点：config.json 不存在才走到）；
        // release 下则静默产出永不被清扫的 `config.json.polaris.tmp`。
        if was_missing || migration_delta.changed {
            let previous = self.raw_disk_for_mesh_under_write_lock()?;
            mesh_guard::reconcile_untrusted(&previous, &mut config)?;
            let persist = self.persist_canonical_under_write_lock(&config);
            if mesh_guard::has_managed_fields(&config) {
                persist?;
            } else if let Err(e) = persist {
                log::warn!(
                    "config load persist failed (was_missing={was_missing}, migrated={}): {e}",
                    migration_delta.changed
                );
            }
        }
        // 刷缓存（持有写锁）。
        self.publish_config_cache(config.clone());
        Ok(config)
    }

    #[cfg(desktop)]
    pub(crate) fn validate_profile_transfer(dir: &Path, config: &Value) -> Result<(), StoreError> {
        Self::validate_mesh_profile(Self::read_mesh_required_marker(dir)?.as_ref(), config, true)
    }

    fn validate_mesh_profile(
        marker: Option<&MeshRequiredMarker>,
        config: &Value,
        loaded: bool,
    ) -> Result<(), StoreError> {
        match marker {
            Some(marker) => {
                if marker.phase == MeshMarkerPhase::Preparing
                    || !loaded
                    || !mesh_guard::validate_raw(config)?
                {
                    return Err(StoreError::validation(
                        "mesh route marker exists but the managed config is unavailable",
                    ));
                }
                if config[mesh_guard::STATE_KEY]["localId"] != marker.local_id {
                    return Err(StoreError::validation(
                        "mesh route marker localId does not match ledger",
                    ));
                }
            }
            None if mesh_guard::has_managed_fields(config) => {
                return Err(StoreError::validation(
                    "managed mesh route config has no required marker; recovery is required",
                ));
            }
            None => {}
        }
        Ok(())
    }

    fn mesh_required_marker(&self) -> Result<Option<MeshRequiredMarker>, StoreError> {
        Self::read_mesh_required_marker(&self.dir)
    }

    fn read_mesh_required_marker(dir: &Path) -> Result<Option<MeshRequiredMarker>, StoreError> {
        let path = dir.join(REQUIRED_MARKER_FILE);
        if !StdFs.exists(&path) {
            return Ok(None);
        }
        let raw = StdFs.read_to_string(&path)?;
        let marker: MeshRequiredMarker =
            serde_json::from_str(&raw).map_err(StoreError::from_parse)?;
        if marker.local_id.trim().is_empty()
            || marker.legacy_config_digest.len() != 64
            || !marker
                .legacy_config_digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(StoreError::validation(
                "invalid mesh-route-state.required marker",
            ));
        }
        Ok(Some(marker))
    }

    fn publish_config_cache(&self, value: Value) {
        if let Ok(mut guard) = self.cache.write() {
            let provisional_tailscale_rows = guard
                .as_mut()
                .and_then(ConfigCacheEntry::published_mut)
                .map_or_else(BTreeMap::new, |previous| {
                    let mut drafts = std::mem::take(&mut previous.provisional_tailscale_rows);
                    drafts.retain(|id, (expected, watch)| {
                        let Some(watch) = watch.upgrade() else {
                            return false;
                        };
                        if !watch.load(Ordering::SeqCst) {
                            return false;
                        }
                        let matches = server_row(&value, id) == Some(expected);
                        if !matches {
                            watch.store(false, Ordering::SeqCst);
                        }
                        matches
                    });
                    drafts
                });
            let revision = self.saved_revision();
            // Reads can reload the same document while a running observer holds
            // its snapshot. Replace that identity only when the document or revision changes.
            let value = match guard.as_ref() {
                Some(ConfigCacheEntry::Published(previous))
                    if previous.revision == revision && previous.value.as_ref() == &value =>
                {
                    Arc::clone(&previous.value)
                }
                _ => Arc::new(value),
            };
            *guard = Some(ConfigCacheEntry::Published(PublishedConfig {
                value,
                revision,
                provisional_tailscale_rows,
            }));
        }
    }

    /// Bind an actual Add or a same-form correction to the normal prepared CAS.
    pub(crate) fn bind_provisional_tailscale_edit(
        &self,
        edit: &mut PreparedConfigEdit,
        id: &str,
        previous_watch: Option<&Arc<AtomicBool>>,
    ) -> Option<Arc<AtomicBool>> {
        let next = server_row(&edit.candidate, id)?;
        if next["protocol"] != "tailscale" || !next["tailscaleSettings"]["authKey"].is_null() {
            return None;
        }
        let previous = server_row(&edit.previous, id);
        let watch = match (previous_watch, previous) {
            (None, None) => Arc::new(AtomicBool::new(true)),
            (Some(watch), Some(previous)) if watch.load(Ordering::SeqCst) => {
                // Only fields this form edits on the ordinary browser retry may advance the watch.
                let mut corrected = previous.clone();
                corrected["name"] = next["name"].clone();
                let settings = corrected["tailscaleSettings"].as_object_mut()?;
                if let Some(url) = next["tailscaleSettings"].get("controlUrl") {
                    settings.insert("controlUrl".into(), url.clone());
                } else {
                    settings.remove("controlUrl");
                }
                if corrected != *next {
                    return None;
                }
                watch.clone()
            }
            _ => return None,
        };
        edit.provisional_tailscale = Some((id.to_owned(), watch.clone()));
        Some(watch)
    }

    /// Observe one published D revision without I/O or acquiring the writer.
    pub(crate) fn published_config(&self) -> Option<(Value, u64)> {
        deny_inside_projection("published_config");
        let cache = self.cache.read().ok()?;
        let saved = cache.as_ref()?.require_published().ok()?;
        Some((saved.value.as_ref().clone(), saved.revision))
    }

    /// Nonblocking projection of the **published cache**, not the latest
    /// durable-write counter, which can advance before cache publication.
    /// Never warms the cache or clones the document, and must not reenter
    /// the store. The candidate number alone does not identify a reload.
    pub(crate) fn observe_published_projection<T>(
        &self,
        cursor: &mut ConfigPublicationCursor,
        project: impl FnOnce(&Value) -> T,
    ) -> ConfigPublicationRead<T> {
        deny_inside_projection("observe_published_projection");
        // A writer can hold the cache for one UI tick. Keep an existing
        // projection until the next read, without hiding a missing publication.
        let cache = match self.cache.try_read() {
            Ok(cache) => cache,
            Err(std::sync::TryLockError::WouldBlock) if cursor.last.is_some() => {
                return ConfigPublicationRead::Unchanged;
            }
            Err(_) => return cursor.observe(None, project),
        };
        let published = cache.as_ref().and_then(|entry| {
            entry
                .require_published()
                .ok()
                .map(|saved| (&saved.value, saved.revision))
        });
        let _probe = ReentrancyProbe::enter();
        cursor.observe(published, project)
    }

    fn mesh_marker_path(&self) -> PathBuf {
        self.dir.join(REQUIRED_MARKER_FILE)
    }

    fn raw_mesh_document_digest(raw: &Value) -> Result<String, StoreError> {
        let bytes = serde_json::to_vec(raw).map_err(StoreError::from)?;
        Ok(polaris_updater::sha256_hex(&bytes))
    }

    /// Reads the disk truth while write_lock is held. Legacy malformed files keep
    /// their historical fallback; a marker makes every read/parse error fatal.
    fn raw_disk_for_mesh_under_write_lock(&self) -> Result<Value, StoreError> {
        let marker = self.mesh_required_marker()?;
        if marker
            .as_ref()
            .is_some_and(|marker| marker.phase == MeshMarkerPhase::Preparing)
        {
            return Err(StoreError::validation("mesh route migration is preparing"));
        }
        if !StdFs.exists(&self.path) {
            if marker.is_some() {
                return Err(StoreError::validation("managed config is missing"));
            }
            return Ok(polaris_store::store::default_config());
        }
        let content = StdFs.read_to_string(&self.path)?;
        let raw: Value = match serde_json::from_str(&content) {
            Ok(value) => value,
            Err(error) if marker.is_none() => {
                log::warn!("legacy config parse fallback during save: {error}");
                return Ok(polaris_store::store::default_config());
            }
            Err(error) => return Err(StoreError::from_parse(error)),
        };
        let managed = mesh_guard::validate_raw(&raw)?;
        match marker {
            Some(marker)
                if !managed || raw[mesh_guard::STATE_KEY]["localId"] != marker.local_id =>
            {
                Err(StoreError::validation(
                    "mesh route marker and config do not match",
                ))
            }
            None if managed => Err(StoreError::validation(
                "managed config has no required marker",
            )),
            _ => Ok(raw),
        }
    }

    /// 读 currentConfig 缓存（不触盘）。缓存未暖 → 触发一次 load_full（Polaris getCurrentConfig 懒加载）。
    ///
    /// **恒返回 owned `Value` = 恒一次整份深拷贝**（读锁只护到 clone 为止）。200 节点级配置下这不是
    /// 小数目，故**每帧 / 每 tick 调用的路径一律改用 [`with_current`](Self::with_current) 做投影**；
    /// 本方法留给「确实要整份 owned 配置」的调用点（改完要 `save_full` 的写腿、要跨 `await` 搬运给
    /// 异步任务的腿、要整份 `from_value::<UserConfig>` 的起核腿）—— 那些地方即便换成 `with_current`
    /// 也得在闭包里 clone 出整份，零收益且平白多一条闭包内禁忌。
    pub fn current(&self) -> Result<Value, StoreError> {
        deny_inside_projection("current");
        if let Ok(guard) = self.cache.read() {
            if let Some(c) = guard.as_ref() {
                return Ok(c.require_published()?.value.as_ref().clone());
            }
        }
        self.load_full()
    }

    /// Share one immutable configuration across scheduler ticks and a measurement round.
    pub(crate) fn current_snapshot(&self) -> Result<Arc<Value>, StoreError> {
        deny_inside_projection("current_snapshot");
        if let Ok(guard) = self.cache.read() {
            if let Some(c) = guard.as_ref() {
                return Ok(Arc::clone(&c.require_published()?.value));
            }
        }
        let loaded = self.load_full()?;
        let published = self.cache.read().ok().and_then(|guard| {
            guard
                .as_ref()?
                .require_published()
                .ok()
                .map(|config| Arc::clone(&config.value))
        });
        Ok(published.unwrap_or_else(|| Arc::new(loaded)))
    }

    /// currentConfig 缓存的**持锁投影入口**：读锁一直持到 `f` 返回，`f` 只取它真正要的那几个字段。
    ///
    /// 与 [`current`](Self::current) 的唯一差别是**谁付整份深拷贝的账**：`current()` 恒 clone 整份配置
    /// （含 `servers` 数组与全部规则）再把 owned 值交出去；本方法一次都不 clone。缓存未暖 / 锁中毒 →
    /// 与 `current()` 同款回落：先 `load_full()` 读盘，再对结果跑 `f`（此时读锁已释放，不会撞
    /// `load_full` 内部的写锁）。
    ///
    /// # ⚠️ 闭包内禁忌（唯一、但是硬的）
    ///
    /// `f` 执行期间 `self.cache` 的**读锁是持着的**，故闭包内**禁止再调用 `ConfigManager` 的任何方法**：
    ///
    /// - `save_full` / `set_value` / `load_full` 要 `cache.write()` —— 同线程「持读锁再取写锁」是
    ///   **必然自死锁**：`std::sync::RwLock` 既不可重入也不支持读锁升级，那个 `write()` 永远等不到
    ///   自己手里的读锁释放。
    /// - `current` / `get_value` / `with_current` 只要 `cache.read()`，看似无害，**同样禁止**：std 的
    ///   `RwLock::read` 文档明写「本线程已持有该锁时可能 panic」，且在**有写者排队**时，写者优先的实现
    ///   （Linux futex 版即是）会让这次递归读**永久阻塞**。即：平时怎么测都不复现，只在「恰好有另一条
    ///   腿在写配置」的那一瞬变成死锁 —— 最难查的那类。
    ///
    /// 所以 `f` 只该做**纯投影**：从 `&Value` 取字段 → 转成 owned 值返回。不做 I/O、不回调进运行时的
    /// 其它子系统（那些子系统日后完全可能自己去读配置），也无处 `await`（本方法是同步的）。
    /// 需要「投影 + 再读一次配置」的调用点，把两次读**平铺**成先后两句，不要嵌套。
    ///
    /// 这条禁忌**在 debug 构型下是有牙的**：闭包执行期间挂着 [`reentrancy`] 探针，闭包内再调
    /// `ConfigManager` 任一入口会立刻 panic（而不是等某次「恰好有人在写配置」时挂死）。
    pub fn with_current<T>(&self, f: impl FnOnce(&Value) -> T) -> Result<T, StoreError> {
        deny_inside_projection("with_current");
        if let Ok(guard) = self.cache.read() {
            if let Some(c) = guard.as_ref() {
                let _probe = ReentrancyProbe::enter();
                return Ok(f(&c.require_published()?.value));
            }
        }
        // 缓存未暖 / 锁中毒 → 读盘一次。注意读锁已随上面的 `if let` 作用域释放（`load_full` 要写锁）。
        let cfg = self.load_full()?;
        // 回落腿并不持读锁，探针仍照挂：调用方无从得知本次走了哪条腿，禁忌必须两条腿一致，
        // 否则「冷缓存下能跑、暖起来就死」是更坏的形态。
        let _probe = ReentrancyProbe::enter();
        Ok(f(&cfg))
    }

    /// Project display and lock preferences from the same cache publication,
    /// including while the saved identities require explicit recovery.
    pub(crate) fn with_shell_preferences<T>(
        &self,
        project: impl FnOnce(ShellPreferences<'_>) -> T,
    ) -> Result<T, StoreError> {
        self.with_shell_read(|config, _| project(ShellPreferences::read(config)))
    }

    /// Read the old verifier without making the conflicted document writable.
    /// The flag permits the existing migration only after normal publication.
    pub(crate) fn legacy_privacy_verifier(&self) -> Result<(String, bool), StoreError> {
        self.with_shell_read(|config, recovery| {
            if let Some(recovery) = recovery {
                if recovery.legacy_password_hash.is_none() && recovery.legacy_plaintext_present {
                    return Err(StoreError::validation(IDENTITY_AMBIGUOUS));
                }
                return Ok((
                    recovery.legacy_password_hash.clone().unwrap_or_default(),
                    false,
                ));
            }
            Ok((
                config[PRIVACY_PASSWORD_HASH_KEY]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                true,
            ))
        })?
    }

    fn with_shell_read<T>(
        &self,
        project: impl FnOnce(&Value, Option<&IdentityConflictShell>) -> T,
    ) -> Result<T, StoreError> {
        deny_inside_projection("with_shell_read");
        if let Ok(cache) = self.cache.read() {
            if let Some(entry) = cache.as_ref() {
                let (config, recovery) = entry.shell_read();
                let _probe = ReentrancyProbe::enter();
                return Ok(project(config, recovery));
            }
        }
        match self.load_full() {
            Ok(config) => {
                let _probe = ReentrancyProbe::enter();
                Ok(project(&config, None))
            }
            Err(error) if is_identity_conflict_error(&error) => {
                let cache = self.cache.read().map_err(|_| error.clone())?;
                let entry = cache.as_ref().ok_or(error)?;
                let (config, recovery) = entry.shell_read();
                let _probe = ReentrancyProbe::enter();
                Ok(project(config, recovery))
            }
            Err(error) => Err(error),
        }
    }

    /// Attest the exact saved desired document without allowing a writer between
    /// disk verification and the bounded owner acknowledgement. Call only from a
    /// blocking worker; the closure must not reenter configuration or emit events.
    pub(crate) fn with_durable_runtime_owner<T>(
        &self,
        expected: &Value,
        acknowledge: impl FnOnce(String, String) -> T,
    ) -> Result<T, StoreError> {
        deny_inside_projection("with_durable_runtime_owner");
        let _writer = self
            .write_lock
            .lock()
            .map_err(|_| StoreError::validation("runtime owner writer unavailable"))?;
        let cache = self
            .cache
            .read()
            .map_err(|_| StoreError::validation("runtime owner cache unavailable"))?;
        if cache
            .as_ref()
            .and_then(|c| c.require_published().ok())
            .map(|c| c.value.as_ref())
            != Some(expected)
        {
            return Err(StoreError::validation("runtime desired owner superseded"));
        }
        let (persisted, bytes) = self.read_saved_document()?;
        if &persisted != expected {
            return Err(StoreError::validation(
                "runtime durable desired owner superseded",
            ));
        }
        let _probe = ReentrancyProbe::enter();
        Ok(acknowledge(
            polaris_updater::sha256_hex(&bytes),
            config_version(expected),
        ))
    }

    fn read_saved_document(&self) -> Result<(Value, Vec<u8>), StoreError> {
        let bytes = std::fs::read(&self.path).map_err(|error| StoreError::Io(error.to_string()))?;
        let document = serde_json::from_slice(&bytes).map_err(StoreError::from_parse)?;
        Ok((document, bytes))
    }

    /// Warm saved-state commit fence. This shares the real writer mutex, never loads or
    /// migrates from disk, and fails immediately while a writer is active. The callback
    /// must only commit memory and must not reenter configuration or emit events.
    pub(crate) fn try_with_saved_commit<T>(
        &self,
        commit: impl FnOnce(&Value) -> T,
    ) -> Result<T, StoreError> {
        self.try_with_saved_commit_classified(commit)
            .map_err(|_| StoreError::validation("saved commit unavailable"))
    }

    /// Public observation can distinguish a live writer from corrupted/cold state.
    /// Authority callers above intentionally retain their original refusal contract.
    pub(crate) fn try_with_saved_commit_classified<T>(
        &self,
        commit: impl FnOnce(&Value) -> T,
    ) -> Result<T, SavedCommitError> {
        use std::sync::TryLockError;
        deny_inside_projection("try_with_saved_commit");
        let _writer = self.write_lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => SavedCommitError::WriterBusy,
            TryLockError::Poisoned(_) => SavedCommitError::WriterPoisoned,
        })?;
        let cache = self.cache.try_read().map_err(|error| match error {
            TryLockError::WouldBlock => SavedCommitError::CacheBusy,
            TryLockError::Poisoned(_) => SavedCommitError::CachePoisoned,
        })?;
        let saved = cache.as_ref().ok_or(SavedCommitError::Cold)?;
        let saved = saved
            .require_published()
            .map_err(|_| SavedCommitError::Cold)?;
        let _probe = ReentrancyProbe::enter();
        Ok(commit(&saved.value))
    }

    /// Serialize built-in file and metadata publication with subscription settlement.
    /// Acquire before the saved writer. Rule downloads and the rule update's own Apply run outside it.
    pub(crate) async fn lock_builtin_rule_publication(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.builtin_rule_publication.lock().await
    }

    /// Admit and claim a debounced restart under one nonblocking saved-state fence.
    pub(crate) fn try_with_saved_restart_commit<T>(
        &self,
        commit: impl FnOnce(&Value, Option<LegacyStartLease>) -> Option<T>,
    ) -> Result<Option<T>, SavedCommitError> {
        self.try_with_saved_commit_classified(|desired| {
            let lease = if cfg!(target_os = "android") {
                None
            } else {
                match self.lease_legacy_start_under_write_lock() {
                    Ok(lease) => Some(lease),
                    Err(error) => {
                        log::warn!("去抖重启准入拒绝，保留当前内核: {error}");
                        return None;
                    }
                }
            };
            commit(desired, lease)
        })
    }

    /// 保存配置（再跑 sanitize+validate + 原子写）+ 刷缓存。上游 `saveConfig`。
    ///
    /// 顺带在此唯一汇流点做**图标缓存驱逐 reconcile**：diff 旧/新 `customAppPresets` 的 id 集，
    /// 删掉已移除自定义应用的 `<userData>/icons/<id>.*` 本地缓存。挂在这里（而非某个屏幕调 evict
    /// 命令）覆盖所有令 app id 消失的写路径（删除 / 备份整类替换 / 工厂重置），避免跨文件缝。
    /// best-effort：unlink 失败仅记日志，绝不影响配置保存本身。
    #[cfg(test)]
    pub fn save_full(&self, config: &Value) -> Result<(), StoreError> {
        deny_inside_projection("save_full");
        let _write_guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.save_full_under_write_lock(config).map(drop)
    }

    /// 调用方已持有 `write_lock` 的保存腿；只供 [`Self::update_with_cleanup`] 复用，避免 Mutex 重入。
    fn save_full_under_write_lock(&self, config: &Value) -> Result<Value, StoreError> {
        let _guard = self
            .deferred_delete_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.save_full_with_icon_reconcile(config, true)
    }

    /// 暂存层「保存」专用：先以旧/新配置生成持久删除意图，再落配置；此刻不执行任何不可逆清理。
    ///
    /// 意图采用 write-ahead 顺序。若进程在写意图后、写 config 前崩溃，消费端会看见实体仍在最新配置中，
    /// 将该条判为 cancelled，故不会误删；反过来若先写 config 再写意图，崩溃会永久丢失清理凭据。
    #[cfg(test)]
    pub fn save_full_deferred_cleanup(
        &self,
        current: &Value,
        config: &Value,
    ) -> Result<(), StoreError> {
        let _write_guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.save_full_deferred_cleanup_under_write_lock(current, config)
            .map(drop)
    }

    /// 调用方已持有 `write_lock` 的延迟清理保存腿；与普通保存共享同一条写队列。
    fn save_full_deferred_cleanup_under_write_lock(
        &self,
        current: &Value,
        config: &Value,
    ) -> Result<Value, StoreError> {
        self.save_full_deferred_cleanup_with_explicit_under_write_lock(current, config, &[])
    }

    fn save_full_deferred_cleanup_with_explicit_under_write_lock(
        &self,
        current: &Value,
        config: &Value,
        explicit: &[DeferredConfigDeletion],
    ) -> Result<Value, StoreError> {
        let _guard = self
            .deferred_delete_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // 删除意图必须按**实际会写盘**的规范形求差集。若 sanitize 会剔除一个坏实体，而这里仍拿
        // 清洗前入参求差集，就会出现“磁盘实体没了、删除 journal 却从未记录”的永久资产泄漏。
        let canonical = self.canonicalize_untrusted_under_write_lock(config)?;
        self.save_canonical_deferred_cleanup_locked(current, canonical, explicit, |_| {})
    }

    fn save_canonical_deferred_cleanup_locked(
        &self,
        current: &Value,
        canonical: Value,
        explicit: &[DeferredConfigDeletion],
        before_cache_publication: impl FnOnce(u64),
    ) -> Result<Value, StoreError> {
        let mut additions = derive_deferred_deletions(current, &canonical);
        additions.entries.extend_from_slice(explicit);
        if mesh_guard::has_managed_fields(&canonical) {
            // The legacy deletion record contains only serverId. A managed
            // identity is (serverId, epoch); deleting by the old journal can
            // erase a newly bound epoch after replacement/recovery. S3c owns
            // exact-epoch effects, so this path must not stage TS state work.
            additions.entries.retain(|entry| {
                !matches!(
                    entry,
                    DeferredConfigDeletion::TailscaleState { .. }
                        | DeferredConfigDeletion::TailscaleDirectory { .. }
                )
            });
        }
        self.stage_deferred_deletion_entries_locked(additions)?;
        self.save_canonical_with_publication(canonical, false, before_cache_publication)
    }

    fn save_full_with_icon_reconcile(
        &self,
        config: &Value,
        reconcile_icons: bool,
    ) -> Result<Value, StoreError> {
        deny_inside_projection("save_full");
        let canonical = self.canonicalize_untrusted_under_write_lock(config)?;
        self.save_canonical_with_icon_reconcile(canonical, reconcile_icons)
    }

    /// All ordinary config writers, including full snapshots, patch, setValue,
    /// backup merge and load-time migration, must preserve the disk ledger.
    /// In particular, an old policy snapshot cannot omit an already enabled
    /// dnsPolicy and thereby silently return managed DNS to legacy behavior.
    fn canonicalize_untrusted_under_write_lock(&self, config: &Value) -> Result<Value, StoreError> {
        self.canonicalize_with_tailscale_target_under_write_lock(config, None)
    }

    fn canonicalize_with_tailscale_target_under_write_lock(
        &self,
        config: &Value,
        trusted_target: Option<&str>,
    ) -> Result<Value, StoreError> {
        let previous = self.raw_disk_for_mesh_under_write_lock()?;
        let mut incoming = config.clone();
        validate_server_identities(&incoming)?;
        validate_changed_vpn_clients(&previous, &incoming)?;
        reconcile_tailscale_credentials(&previous, &mut incoming, trusted_target)?;
        mesh_guard::reconcile_untrusted(&previous, &mut incoming)?;
        crate::runtime::proxy::native_auto::invalidate_changed_pins(&previous, &mut incoming);
        let mut canonical = ConfigStore::canonicalize_for_save(&incoming)?;
        // Sanitization can remove a malformed server even when the raw identity passed.
        // Compare the actual publication against the same disk snapshot under write_lock.
        mesh_guard::reconcile_untrusted(&previous, &mut canonical)?;
        Ok(canonical)
    }

    /// Only the original admitted login/logout transaction calls this seam. Full saved
    /// equality is checked under the original lock; it does not itself provide ownership
    /// or cancellation proof. Other nodes keep the ordinary preservation policy.
    pub(crate) fn update_tailscale_credential<R>(
        &self,
        expected: &Value,
        target: &str,
        action: impl FnOnce(&mut Value) -> Decision<R>,
    ) -> Result<(R, Option<Value>), StoreError> {
        deny_inside_projection("update_tailscale_credential");
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut current = self.load_full_under_write_lock()?;
        if current != *expected
            || current
                .get("servers")
                .and_then(Value::as_array)
                .is_none_or(|nodes| {
                    nodes
                        .iter()
                        .filter(|node| node.get("id").and_then(Value::as_str) == Some(target))
                        .count()
                        != 1
                })
        {
            return Err(StoreError::validation("credentialRevisionChanged"));
        }
        match action(&mut current) {
            Decision::Skip(result) => Ok((result, None)),
            Decision::Write(result) => {
                let canonical = self
                    .canonicalize_with_tailscale_target_under_write_lock(&current, Some(target))?;
                let saved = self.save_canonical_with_icon_reconcile(canonical, true)?;
                Ok((result, Some(saved)))
            }
        }
    }

    fn save_canonical_with_icon_reconcile(
        &self,
        canonical: Value,
        reconcile_icons: bool,
    ) -> Result<Value, StoreError> {
        self.save_canonical_with_publication(canonical, reconcile_icons, |_| {})
    }

    fn save_canonical_with_publication(
        &self,
        canonical: Value,
        reconcile_icons: bool,
        before_cache_publication: impl FnOnce(u64),
    ) -> Result<Value, StoreError> {
        // 旧 id 集须在刷缓存前从当前缓存取（此刻仍持旧配置）；缓存未暖则无旧态可 diff（冷启无删除发生）。
        let old_ids = self.cache.read().ok().and_then(|g| {
            g.as_ref()?
                .require_published()
                .ok()
                .map(|saved| crate::icon_cache::custom_app_ids(&saved.value))
        });
        // 同上：第 4 参是随机 12hex tmp 后缀，非品牌名。每次保存都须取新值——
        // 恒定后缀会让并发 saveConfig 撞同一个 tmp 路径，原子写的隔离性即失效。
        self.persist_canonical_under_write_lock(&canonical)?;
        // Register the exact owner before any reader can observe the new cache.
        before_cache_publication(self.saved_revision());
        // LOW-4：只有 `customAppPresets` 的 id 集**实际变化**才跑 read_dir + unlink reconcile。
        // `set_value` 走此汇流点保存**任何**键（mixedPort / 开关 / 规则…），绝大多数与自定义应用无关；
        // 无条件 reconcile 会让每次保存都白遍历一遍 `<userData>/icons/`。先比 id 集，未变即跳过整个
        // 磁盘遍历。变化时行为不变（reconcile 仅删「旧有新无」，共享 / 复用 id 保留，unlink best-effort）。
        if reconcile_icons {
            if let Some(old) = old_ids {
                let new_ids = crate::icon_cache::custom_app_ids(&canonical);
                if old != new_ids {
                    crate::icon_cache::reconcile_removed(
                        &crate::icon_cache::icons_dir(&self.dir),
                        &old,
                        &new_ids,
                    );
                }
            }
        }
        self.publish_config_cache(canonical.clone());
        Ok(canonical)
    }

    /// The managed branch has stronger durability than legacy atomic saves.
    fn persist_canonical_under_write_lock(&self, canonical: &Value) -> Result<(), StoreError> {
        #[cfg(test)]
        if self
            .test_fail_before_config_persist_once
            .swap(false, Ordering::SeqCst)
        {
            return Err(StoreError::Io("injected config persistence failure".into()));
        }
        if !mesh_guard::has_managed_fields(canonical) {
            ConfigStore::save(&StdFs, &self.path, canonical, &random_tmp_suffix())?;
            self.saved_revision.fetch_add(1, Ordering::SeqCst);
            return Ok(());
        }
        let content = serde_json::to_string_pretty(canonical).map_err(StoreError::from)?;
        durable_atomic_write(&self.path, &content, &random_tmp_suffix())?;
        self.saved_revision.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn deferred_deletions_path(&self) -> PathBuf {
        self.dir.join(DEFERRED_DELETIONS_FILE)
    }

    fn load_deferred_deletions_locked(&self) -> Result<DeferredDeletionJournal, StoreError> {
        let path = self.deferred_deletions_path();
        if !StdFs.exists(&path) {
            return Ok(DeferredDeletionJournal::default());
        }
        let text = StdFs.read_to_string(&path)?;
        let journal: DeferredDeletionJournal =
            serde_json::from_str(&text).map_err(StoreError::from_parse)?;
        if journal.version != 1 && journal.version != DEFERRED_DELETIONS_VERSION {
            return Err(StoreError::validation(format!(
                "unsupported deferred deletion journal version: {}",
                journal.version
            )));
        }
        Ok(journal)
    }

    fn save_deferred_deletions_locked(
        &self,
        journal: &DeferredDeletionJournal,
    ) -> Result<(), StoreError> {
        let path = self.deferred_deletions_path();
        if journal.entries.is_empty() {
            match std::fs::symlink_metadata(&path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(StoreError::Io(error.to_string())),
                Ok(_) => return durable_remove(&path).map(|_| ()),
            }
        }
        let content = serde_json::to_string_pretty(journal).map_err(StoreError::from)?;
        durable_atomic_write(&path, &content, &random_tmp_suffix()).map(|_| ())
    }

    #[cfg(test)]
    fn stage_deferred_deletions(
        &self,
        current: &Value,
        incoming: &Value,
    ) -> Result<(), StoreError> {
        let _guard = self
            .deferred_delete_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.stage_deferred_deletion_entries_locked(derive_deferred_deletions(current, incoming))
    }

    fn stage_deferred_deletion_entries_locked(
        &self,
        additions: DeferredDeletionJournal,
    ) -> Result<(), StoreError> {
        if additions.entries.is_empty() {
            return Ok(());
        }
        let mut journal = self.load_deferred_deletions_locked()?;
        journal
            .removed_rule_resources
            .extend(additions.removed_rule_resources);
        for entry in additions.entries {
            // Bind only newly created intents, never upgrade a historical serverId-only
            // journal by guessing which current filesystem object it referred to.
            #[cfg(any(target_os = "ios", windows))]
            let entry = match entry {
                DeferredConfigDeletion::TailscaleState { ref server_id } => {
                    match crate::runtime::tailscale_directory::DirectoryLease::acquire(
                        &self.dir, server_id, false,
                    )
                    .and_then(|lease| lease.snapshot_intent())
                    {
                        Ok(intent) => DeferredConfigDeletion::TailscaleDirectory { intent },
                        Err(_) => entry,
                    }
                }
                other => other,
            };
            let new_ts_id = match &entry {
                DeferredConfigDeletion::TailscaleState { server_id } => Some(server_id.as_str()),
                DeferredConfigDeletion::TailscaleDirectory { intent } => {
                    Some(intent.server_id.as_str())
                }
                _ => None,
            };
            if let Some(id) = new_ts_id {
                // A fresh explicit deletion supersedes older same-ID intent,
                // including delete/re-add/delete before the next Apply boundary.
                // Never reuse the old intent nonce for a new deletion decision.
                journal.entries.retain(|old| match old {
                    DeferredConfigDeletion::TailscaleState { server_id } => server_id != id,
                    DeferredConfigDeletion::TailscaleDirectory { intent } => {
                        if intent.server_id != id {
                            return true;
                        }
                        #[cfg(any(unix, windows))]
                        {
                            // Never erase the durable recovery record of a partially
                            // committed deletion when another same-ID edit arrives.
                            crate::runtime::tailscale_directory::DirectoryLease::acquire_intent(
                                &self.dir, intent,
                            )
                            .and_then(|lease| lease.committed_intent(intent))
                            .unwrap_or(true)
                        }
                        #[cfg(not(any(unix, windows)))]
                        {
                            true
                        }
                    }
                    _ => true,
                });
            }
            if !journal.entries.contains(&entry) {
                journal.entries.push(entry);
            }
        }
        journal.version = DEFERRED_DELETIONS_VERSION;
        self.save_deferred_deletions_locked(&journal)
    }

    /// Capture only journal identities removed by this exact candidate, while
    /// saved D still matches its owner. Never widen this set after Plan.
    pub(crate) fn runtime_deletion_scope(
        &self,
        desired: &Value,
        before: &Value,
        candidate: &Value,
    ) -> Result<Vec<DeferredConfigDeletion>, StoreError> {
        deny_inside_projection("runtime_deletion_scope");
        let _writer = self
            .write_lock
            .lock()
            .map_err(|_| StoreError::validation("deletion scope unavailable"))?;
        let _deletions = self
            .deferred_delete_lock
            .lock()
            .map_err(|_| StoreError::validation("deletion scope unavailable"))?;
        if !self.cache.read().is_ok_and(|cache| {
            cache
                .as_ref()
                .and_then(|entry| entry.require_published().ok())
                .is_some_and(|saved| saved.value.as_ref() == desired)
        }) {
            return Err(StoreError::validation(
                "deletion scope desired owner changed",
            ));
        }
        Ok(self
            .load_deferred_deletions_locked()?
            .entries
            .into_iter()
            .filter(|entry| {
                deferred_deletion_is_cancelled(entry, before)
                    && !deferred_deletion_is_cancelled(entry, candidate)
            })
            .collect())
    }

    /// Apply / 冷启动消费延迟删除。每条先按最新配置复核；执行失败保留在日志中，下一次 Apply/启动重试。
    #[cfg(test)]
    pub(crate) fn process_deferred_deletions(
        &self,
        apply: impl FnMut(&DeferredConfigDeletion, &Value) -> Result<(), String>,
    ) -> Result<DeferredDeletionSummary, StoreError> {
        self.process_deferred_deletions_scoped(None, apply)
    }

    pub(crate) fn process_deferred_deletions_scoped(
        &self,
        scope: Option<&[DeferredConfigDeletion]>,
        mut apply: impl FnMut(&DeferredConfigDeletion, &Value) -> Result<(), String>,
    ) -> Result<DeferredDeletionSummary, StoreError> {
        deny_inside_projection("process_deferred_deletions_scoped");
        // 锁序与保存腿保持一致：write → deferred-delete。消费期间配置不能被重新加入/删除；否则
        // “复核未取消 → 执行删除”之间仍有竞态。此前反向先拿 deletion 再 cold-current 拿 write，
        // 还会与 save 的 write→deletion 构成冷启动死锁。
        let _write_guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _delete_guard = self
            .deferred_delete_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // 在两把事务锁内重读磁盘真值；不用 cache，外部编辑/迁移同样必须参与取消判定。
        let current = self.load_full_under_write_lock()?;
        let mut journal = self.load_deferred_deletions_locked()?;
        let mut summary = DeferredDeletionSummary::default();
        let mut remaining = Vec::new();
        for entry in journal.entries {
            if scope.is_some_and(|scope| !scope.contains(&entry)) {
                remaining.push(entry);
                continue;
            }
            if mesh_guard::has_managed_fields(&current)
                && matches!(
                    &entry,
                    DeferredConfigDeletion::TailscaleState { .. }
                        | DeferredConfigDeletion::TailscaleDirectory { .. }
                )
            {
                // A pre-opt-in journal may still contain old serverId-only
                // entries. Retain, but never execute them under managed mode.
                summary.retrying += 1;
                remaining.push(entry);
                continue;
            }
            if deferred_deletion_is_cancelled(&entry, &current) {
                // A re-added node cancels an unstarted deletion, but cannot erase
                // the only recovery record for an already quarantined old object.
                // Commit recovery is still bound to the old filesystem identity.
                #[cfg(any(unix, windows))]
                if let DeferredConfigDeletion::TailscaleDirectory { intent } = &entry {
                    match crate::runtime::tailscale_directory::DirectoryLease::acquire_intent(
                        &self.dir, intent,
                    )
                    .and_then(|lease| lease.committed_intent(intent))
                    {
                        Ok(false) => {
                            summary.cancelled += 1;
                            continue;
                        }
                        Ok(true) => {}
                        Err(_) => {
                            summary.retrying += 1;
                            remaining.push(entry);
                            continue;
                        }
                    }
                } else {
                    summary.cancelled += 1;
                    continue;
                }
                #[cfg(not(any(unix, windows)))]
                {
                    summary.cancelled += 1;
                    continue;
                }
            }
            match apply(&entry, &current) {
                Ok(()) => summary.applied += 1,
                Err(error) => {
                    summary.retrying += 1;
                    log::warn!("延迟配置删除执行失败，将在下次 Apply/启动重试: {error}");
                    remaining.push(entry);
                }
            }
        }
        let retained_files: BTreeSet<_> = remaining
            .iter()
            .filter_map(|entry| match entry {
                DeferredConfigDeletion::RuleResource { file_name } => Some(file_name.as_str()),
                _ => None,
            })
            .collect();
        journal.removed_rule_resources.retain(|_, resource| {
            resource
                .get("fileName")
                .and_then(Value::as_str)
                .is_some_and(|file_name| retained_files.contains(file_name))
        });
        journal.version = DEFERRED_DELETIONS_VERSION;
        journal.entries = remaining;
        self.save_deferred_deletions_locked(&journal)?;
        Ok(summary)
    }

    /// Preview under the same nonblocking writer fence used to authorize revert.
    pub(crate) fn try_preview_saved_revert<T>(
        &self,
        expected: &Value,
        running: &Value,
        preview: impl FnOnce(&[(&str, Option<Value>)]) -> Option<T>,
    ) -> Result<Option<T>, SavedCommitError> {
        self.try_with_saved_commit_classified(|saved| {
            if saved != expected {
                return None;
            }
            let removed = self
                .removed_rule_resources_under_write_lock(saved, running)
                .ok()?;
            let candidate = preview(&removed)?;
            (self.read_saved_document().ok()?.0 == *saved).then_some(candidate)
        })
    }

    fn removed_rule_resources_under_write_lock<'a>(
        &self,
        saved: &Value,
        running: &'a Value,
    ) -> Result<Vec<(&'a str, Option<Value>)>, StoreError> {
        if saved.get("ruleResources") == running.get("ruleResources") {
            return Ok(Vec::new());
        }
        let missing = removed_collection_entries(running, saved, "ruleResources");
        if missing.is_empty() {
            return Ok(Vec::new());
        }
        let _deletions = self
            .deferred_delete_lock
            .try_lock()
            .map_err(|_| StoreError::validation("revert deletion proof unavailable"))?;
        let journal = self.load_deferred_deletions_locked()?;
        Ok(missing
            .into_iter()
            .filter_map(|resource| resource.get("id").and_then(Value::as_str))
            .map(|id| (id, journal.removed_rule_resources.get(id).cloned()))
            .collect())
    }

    /// **原子读改写** —— 把「读一份配置 → 改它 → 落盘」变成一个不可分割的动作。
    ///
    /// # 它修的缺陷
    ///
    /// 历史生产写入点曾普遍采用 `load_full()` / `current()` → mutate → `save_full()` 的**分离**三步，
    /// 中间没有任何互斥。于是：
    ///
    /// - 两个写入者交错 ⇒ **丢更新**（后写的那份基于旧读，把前者的改动整份覆盖掉）；
    /// - `config_save` 的 `baseVersion` 乐观并发闸被**架空**：它在第 1 步比对版本、第 3 步才写，
    ///   任何别的写入者落在这两步之间都能让那次比对失去意义。
    ///
    /// 而这确实可达：订阅自动更新写验证器、诊断抓包恢复、热切 commit 都跑在 tokio 任务里，
    /// 与命令处理天然并发。
    ///
    /// # 闭包返回「写不写」+ **调用方自己的返回值**，而不是 `Result`
    ///
    /// 这里的形状是被全仓 30 个站点的普查逼出来的，别按直觉改回 `Result<Option<T>, E>`：
    /// 「不写」这条出口**既不唯一、也不都是错误**。逐站点数下来，读与写之间有 2–4 条不写的出口，
    /// 而其中好几条是**带不同载荷的成功**：
    ///
    /// - `server_delete_batch` 无命中 → `ApiResponse::ok(0u32)`
    /// - `rule_resources_delete` NotFound → `ApiResponse::ok(json!({…}))`
    /// - `rules_reorder` 净零序 → `ok_void()`（**刻意不 save 不广播**）
    /// - `perform_subscription_update` 内容等价 → `update_ok(0,0,0,true,…)`
    /// - `proxy.rs` 热切 commit → `false`
    ///
    /// 一个笼统的 `Ok(None)` 装不下它们；而把它们塞进 `E` 则要么得给共享 crate 加
    /// `From<StoreError> for String`，要么得借 `StoreError::Validation` 转手 —— 后者的 Display 是
    /// `"config validation failed: {0}"`，会把 `"服务器不存在: xxx"` 污染成
    /// `"config validation failed: 服务器不存在: xxx"`，是真的用户可见变化。
    ///
    /// 故：闭包返回 [`Decision<R>`]，`R` 就是调用方要 return 的那个东西（任意类型）。
    /// 读或写失败 ⇒ `Err(StoreError)`，调用方照它今天的写法映射（30 个站点今天都把读失败与写失败
    /// 收敛成同一句 `ApiResponse::err(format!("{e}"))`，故合并不丢信息）。
    ///
    /// `Write` 腿连**已落盘的那份配置**一起返回（`Some(cfg)`）：调用方拿它去
    /// `broadcast_config_changed`，不必再读一次（再读又是一次可被别人插入的窗口）。
    /// `Skip` 腿给 `None` —— **它必须不广播**：净零改动多发一次 `configChanged` 就多一次
    /// `switch_mode` 评估。
    ///
    /// # 整份替换也走这里（不需要第二个原语）
    ///
    /// 闭包拿到的是 `&mut Value`，故「整份替换」就是 `*cfg = next.clone()`
    /// （备份导入、`config_save` 落用户提交的全量配置都是这一形态）。**不要**为它另开一个跳过读的
    /// 入口：那等于又造一条不持锁的写路径，而本方法存在的全部意义就是「只剩一条」。
    ///
    /// # 读的是锁内 `load_full_under_write_lock`，不是 `current`（勿改）
    ///
    /// 本方法自己拥有那次锁内磁盘重读。有人把它改成基于 `current()` 会**偷偷把不变式换成
    /// 「与缓存一致」** —— 而缓存只由本进程的写刷新，外部改动（用户手改 config.json、另一个进程）
    /// 一律看不见，于是「原子读改写」退化成「原子地基于一份可能过期的快照改写」。
    ///
    /// # 锁的边界：到落盘为止，**不含广播**
    ///
    /// 调用方必须在本方法**返回之后**才 `broadcast_config_changed`。那条广播会
    /// `spawn(switch_mode_with(...))`，而 `switch_mode` 有几条腿回读 `config.current()`；把广播圈进
    /// 临界区（或改成同步等待它）就是把一个会回读配置的调用放进持锁区间。这里是后来者最容易
    /// 好心扩大锁范围的地方。
    ///
    /// # 不重入（静态、全构建配置）
    ///
    /// `write_lock` 是私有字段，临界区内只调用显式的 `*_under_write_lock` 腿，任何被调方都不会
    /// 再次获取它。这是构造性结论，不依赖 debug-only 的 [`reentrancy`] 探针。
    ///
    /// 本方法入口直接调用 `deny_inside_projection`；因此在 `with_current` 闭包里调用 `update` 会在
    /// 获取事务锁之前立刻 panic，而不会等到缓存写锁处自死锁。
    ///
    /// # 锁中毒
    ///
    /// 闭包 panic 会毒化 `write_lock`；此处**恢复**而非传播。落盘是原子的（tmp→rename），
    /// 一次 panic 留下的要么是完整旧文件要么是完整新文件，没有撕裂态；而让一次闭包 panic
    /// 永久锁死此后所有配置写入，比那次 panic 本身糟得多。
    pub fn update<R>(
        &self,
        f: impl FnOnce(&mut Value) -> Decision<R>,
    ) -> Result<(R, Option<Value>), StoreError> {
        self.update_with_cleanup(false, f)
    }

    /// An approved replacement targets the exact saved document and must
    /// skip load-time migration. A writer may be waiting for the caller's
    /// runtime claim, so refuse a contended write lock immediately.
    /// The App projection runs after a successful write while the writer is still
    /// held. It must not reenter the store.
    pub(crate) fn try_update_saved<R>(
        &self,
        running: &Value,
        f: impl FnOnce(&mut Value, &[(&str, Option<Value>)]) -> Decision<R>,
        on_saved: impl FnOnce(&R, &Value),
    ) -> Result<(R, Option<Value>), StoreError> {
        deny_inside_projection("try_update_saved");
        let _guard = self
            .write_lock
            .try_lock()
            .map_err(|_| StoreError::validation("saved commit unavailable"))?;
        let (mut saved, _) = self.read_saved_document()?;
        let removed = self.removed_rule_resources_under_write_lock(&saved, running)?;
        match f(&mut saved, &removed) {
            Decision::Skip(result) => Ok((result, None)),
            Decision::Write(result) => {
                let value = self.save_full_under_write_lock(&saved)?;
                on_saved(&result, &value);
                Ok((result, Some(value)))
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn update_subscription_edit<R>(
        &self,
        admission: &crate::runtime::subscription_refresh::SubscriptionRefreshAdmission,
        f: impl FnOnce(&mut Value) -> Decision<(R, Option<String>)>,
    ) -> Result<
        (
            R,
            Option<Value>,
            Option<crate::runtime::subscription_refresh::SubscriptionRefreshOwner>,
        ),
        StoreError,
    > {
        self.update_subscription_edit_with_revision(admission, f)
            .map(|(result, saved, owner, _)| (result, saved, owner))
    }

    /// Subscription metadata edit: save first, then synchronously supersede refresh ownership
    /// before releasing the same writer lock used by refresh commits. This is deliberately a
    /// concrete publication, not an arbitrary post-save callback. Storage failure leaves the
    /// previous refresh owner untouched. No network, broadcast or configuration re-entry occurs.
    pub(crate) fn update_subscription_edit_with_revision<R>(
        &self,
        admission: &crate::runtime::subscription_refresh::SubscriptionRefreshAdmission,
        f: impl FnOnce(&mut Value) -> Decision<(R, Option<String>)>,
    ) -> Result<
        (
            R,
            Option<Value>,
            Option<crate::runtime::subscription_refresh::SubscriptionRefreshOwner>,
            u64,
        ),
        StoreError,
    > {
        deny_inside_projection("update_subscription_edit");
        let started = std::time::Instant::now();
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let writer_wait_ms = started.elapsed().as_millis();
        let load_started = std::time::Instant::now();
        let mut cfg = match self.load_full_under_write_lock() {
            Ok(cfg) => cfg,
            Err(error) => {
                log::info!("subscription edit storage timing: outcome=load_failed writer_wait_ms={writer_wait_ms} load_ms={} total_ms={}", load_started.elapsed().as_millis(), started.elapsed().as_millis());
                return Err(error);
            }
        };
        let load_ms = load_started.elapsed().as_millis();
        match f(&mut cfg) {
            Decision::Skip((result, _)) => Ok((result, None, None, self.saved_revision())),
            Decision::Write((result, refresh_id)) => {
                let persist_started = std::time::Instant::now();
                let saved = match self.save_full_under_write_lock(&cfg) {
                    Ok(saved) => saved,
                    Err(error) => {
                        log::info!("subscription edit storage timing: outcome=save_failed writer_wait_ms={writer_wait_ms} load_ms={load_ms} persist_ms={} total_ms={}", persist_started.elapsed().as_millis(), started.elapsed().as_millis());
                        return Err(error);
                    }
                };
                let persist_ms = persist_started.elapsed().as_millis();
                let owner = refresh_id.map(|id| admission.supersede(&id));
                log::info!("subscription edit storage timing: outcome=saved writer_wait_ms={writer_wait_ms} load_ms={load_ms} persist_ms={persist_ms} total_ms={}", started.elapsed().as_millis());
                Ok((result, Some(saved), owner, self.saved_revision()))
            }
        }
    }

    /// [`Self::update`] 的延迟不可逆清理形态：同一临界区内保留旧配置、生成删除 journal、落新配置。
    pub fn update_deferred_cleanup<R>(
        &self,
        f: impl FnOnce(&mut Value) -> Decision<R>,
    ) -> Result<(R, Option<Value>), StoreError> {
        self.update_with_cleanup(true, f)
    }

    /// 在普通配置差集之外附带显式不可逆动作。用于“重置内置资源”这类配置里没有对应集合实体可供
    /// 自动 diff 的操作；意图与配置仍按同一个 write-ahead 临界区提交，Skip 腿绝不写 journal。
    #[cfg(test)]
    pub(crate) fn update_with_explicit_deletions<R>(
        &self,
        deletions: Vec<DeferredConfigDeletion>,
        f: impl FnOnce(&mut Value) -> Decision<R>,
    ) -> Result<(R, Option<Value>), StoreError> {
        deny_inside_projection("update_with_explicit_deletions");
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut cfg = self.load_full_under_write_lock()?;
        let current = cfg.clone();
        match f(&mut cfg) {
            Decision::Skip(r) => Ok((r, None)),
            Decision::Write(r) => {
                let saved = self.save_full_deferred_cleanup_with_explicit_under_write_lock(
                    &current, &cfg, &deletions,
                )?;
                Ok((r, Some(saved)))
            }
        }
    }

    pub fn update_with_cleanup<R>(
        &self,
        defer_cleanup: bool,
        f: impl FnOnce(&mut Value) -> Decision<R>,
    ) -> Result<(R, Option<Value>), StoreError> {
        self.update_with_cleanup_revision(defer_cleanup, f)
            .map(|(result, saved, _)| (result, saved))
    }

    /// Without a revision, equal bytes produced by a different writer could
    /// inherit a HOT grant from an older successful Save (A → B → A).
    pub(crate) fn saved_revision(&self) -> u64 {
        self.saved_revision.load(Ordering::SeqCst)
    }

    pub(crate) fn update_with_cleanup_revision<R>(
        &self,
        defer_cleanup: bool,
        f: impl FnOnce(&mut Value) -> Decision<R>,
    ) -> Result<(R, Option<Value>, u64), StoreError> {
        self.update_with_cleanup_revision_on_save_error(defer_cleanup, f, |_, error| error)
    }

    /// Handle a failed save before another writer or deferred deletion can run.
    pub(crate) fn update_with_cleanup_revision_on_save_error<R>(
        &self,
        defer_cleanup: bool,
        f: impl FnOnce(&mut Value) -> Decision<R>,
        on_save_error: impl FnOnce(&R, StoreError) -> StoreError,
    ) -> Result<(R, Option<Value>, u64), StoreError> {
        deny_inside_projection("update_with_cleanup");
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut cfg = self.load_full_under_write_lock()?;
        let current = defer_cleanup.then(|| cfg.clone());
        match f(&mut cfg) {
            // 不写：闭包对 `cfg` 的改动一律丢弃（它拿的是本方法的局部副本）。
            Decision::Skip(r) => Ok((r, None, self.saved_revision())),
            Decision::Write(r) => {
                let saved = if let Some(current) = current.as_ref() {
                    self.save_full_deferred_cleanup_under_write_lock(current, &cfg)
                } else {
                    self.save_full_under_write_lock(&cfg)
                }
                .map_err(|error| on_save_error(&r, error))?;
                Ok((r, Some(saved), self.saved_revision()))
            }
        }
    }

    /// Prepare the same normalized document that an ordinary save would write.
    /// Release the writer before RPC. The caller only retains an exact CAS recipe.
    pub(crate) fn prepare_config_edit<R>(
        &self,
        edit: impl FnOnce(&mut Value) -> Decision<R>,
    ) -> Result<(R, Option<PreparedConfigEdit>), StoreError> {
        deny_inside_projection("prepare_config_edit");
        let _writer = self
            .write_lock
            .lock()
            .map_err(|_| StoreError::validation("config edit writer unavailable"))?;
        let previous = self.load_full_under_write_lock()?;
        let mut candidate = previous.clone();
        match edit(&mut candidate) {
            Decision::Skip(result) => Ok((result, None)),
            Decision::Write(result) => Ok((
                result,
                Some(PreparedConfigEdit {
                    previous,
                    candidate: self.canonicalize_untrusted_under_write_lock(&candidate)?,
                    revision: self.saved_revision(),
                    provisional_tailscale: None,
                }),
            )),
        }
    }

    /// Persist only the bytes authorized by Plan against the same writer revision.
    pub(crate) fn commit_prepared_config_edit(
        &self,
        edit: &PreparedConfigEdit,
        admit: impl FnOnce() -> bool,
        before_cache_publication: impl FnOnce(u64),
    ) -> Result<Option<u64>, StoreError> {
        deny_inside_projection("commit_prepared_config_edit");
        let _writer = self
            .write_lock
            .lock()
            .map_err(|_| StoreError::validation("config edit writer unavailable"))?;
        if self.saved_revision() != edit.revision
            || self.load_full_under_write_lock()? != edit.previous
            || self.saved_revision() != edit.revision
            || !admit()
        {
            return Ok(None);
        }
        if edit.previous == edit.candidate {
            return Ok(Some(edit.revision));
        }
        let _deletions = self
            .deferred_delete_lock
            .lock()
            .map_err(|_| StoreError::validation("config edit deletion journal unavailable"))?;
        self.save_canonical_deferred_cleanup_locked(
            &edit.previous,
            edit.candidate.clone(),
            &[],
            |revision| {
                if let Some((id, watch)) = edit
                    .provisional_tailscale
                    .as_ref()
                    .filter(|(_, watch)| watch.load(Ordering::SeqCst))
                {
                    if let Ok(mut cache) = self.cache.write() {
                        if let (Some(saved), Some(row)) = (
                            cache.as_mut().and_then(ConfigCacheEntry::published_mut),
                            server_row(&edit.candidate, id),
                        ) {
                            saved
                                .provisional_tailscale_rows
                                .insert(id.clone(), (row.clone(), Arc::downgrade(watch)));
                        }
                    }
                }
                before_cache_publication(revision);
            },
        )?;
        Ok(Some(self.saved_revision()))
    }

    /// 取单键（currentConfig 投影）。上游 `configManager.get(key)`。
    ///
    /// Polaris 的 get 支持 dotted path（如 'servers'）；此处投影顶层键（与 Polaris ConfigManager.get
    /// 主路径一致，复杂路径交由渲染端处理）。
    pub fn get_value(&self, key: &str) -> Result<Value, StoreError> {
        deny_inside_projection("get_value");
        let cfg = self.current()?;
        Ok(cfg.get(key).cloned().unwrap_or(Value::Null))
    }

    /// 置单键（currentConfig 原地改 + 落盘 + 广播由调用方触发）。上游 `configManager.set(key, value)`。
    #[cfg(test)]
    pub fn set_value(&self, key: &str, value: Value) -> Result<Value, StoreError> {
        deny_inside_projection("set_value");
        let (_, saved) = self.update(|cfg| {
            // 原地替换 / 插入顶层键。
            if let Some(obj) = cfg.as_object_mut() {
                obj.insert(key.to_string(), value);
            }
            Decision::Write(())
        })?;
        saved.ok_or_else(|| StoreError::validation("set_value write unexpectedly skipped"))
    }

    /// 取配置目录下某子路径（mesh state / helper token 等复用）。
    #[must_use]
    pub fn join(&self, relative: impl AsRef<Path>) -> PathBuf {
        self.dir.join(relative)
    }
}

fn collection_ids(config: &Value, key: &str) -> std::collections::HashSet<String> {
    config
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn removed_collection_entries<'a>(
    current: &'a Value,
    incoming: &Value,
    key: &str,
) -> Vec<&'a Value> {
    let next_ids = collection_ids(incoming, key);
    current
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| {
                    item.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| !next_ids.contains(id))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn warp_credentials(server: &Value) -> Option<(&str, &str)> {
    let device = server.get("wireguardSettings")?.get("warpDevice")?;
    Some((
        device.get("deviceId")?.as_str()?,
        device.get("token")?.as_str()?,
    ))
}

fn derive_deferred_deletions(current: &Value, incoming: &Value) -> DeferredDeletionJournal {
    let mut journal = DeferredDeletionJournal::default();
    let out = &mut journal.entries;
    for server in removed_collection_entries(current, incoming, "servers") {
        let Some(server_id) = server.get("id").and_then(Value::as_str) else {
            continue;
        };
        if server
            .get("protocol")
            .and_then(Value::as_str)
            .is_some_and(|protocol| protocol.eq_ignore_ascii_case("tailscale"))
        {
            out.push(DeferredConfigDeletion::TailscaleState {
                server_id: server_id.to_string(),
            });
        }
        if let Some((device_id, token)) = warp_credentials(server) {
            if !device_id.is_empty() && !token.is_empty() {
                out.push(DeferredConfigDeletion::WarpDevice {
                    server_id: server_id.to_string(),
                    device_id: device_id.to_string(),
                    token: token.to_string(),
                });
            }
        }
    }
    for resource in removed_collection_entries(current, incoming, "ruleResources") {
        if let Some(file_name) = resource
            .get("fileName")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
        {
            out.push(DeferredConfigDeletion::RuleResource {
                file_name: file_name.to_string(),
            });
            if let Some(id) = resource.get("id").and_then(Value::as_str) {
                journal
                    .removed_rule_resources
                    .insert(id.to_owned(), resource.clone());
            }
        }
    }
    for preset in removed_collection_entries(current, incoming, "customAppPresets") {
        if let Some(app_id) = preset.get("id").and_then(Value::as_str) {
            out.push(DeferredConfigDeletion::AppIcon {
                app_id: app_id.to_string(),
            });
        }
    }
    journal
}

pub(crate) fn deferred_deletion_is_cancelled(
    entry: &DeferredConfigDeletion,
    current: &Value,
) -> bool {
    match entry {
        DeferredConfigDeletion::RuleResource { file_name } => current
            .get("ruleResources")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items.iter().any(|item| {
                    item.get("fileName").and_then(Value::as_str) == Some(file_name.as_str())
                })
            }),
        DeferredConfigDeletion::BuiltinRuleResource { tag, .. } => current
            .get("builtinGeoMeta")
            .and_then(Value::as_object)
            .is_some_and(|metadata| metadata.contains_key(tag)),
        DeferredConfigDeletion::AppIcon { app_id } => {
            let removed_stem = crate::icon_cache::sanitize_stem(app_id);
            collection_ids(current, "customAppPresets")
                .iter()
                .any(|current_id| crate::icon_cache::sanitize_stem(current_id) == removed_stem)
        }
        DeferredConfigDeletion::TailscaleState { server_id } => current
            .get("servers")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items.iter().any(|server| {
                    server.get("id").and_then(Value::as_str) == Some(server_id.as_str())
                        && server
                            .get("protocol")
                            .and_then(Value::as_str)
                            .is_some_and(|protocol| protocol.eq_ignore_ascii_case("tailscale"))
                })
            }),
        DeferredConfigDeletion::TailscaleDirectory { intent } => {
            collection_ids(current, "servers").contains(&intent.server_id)
        }
        DeferredConfigDeletion::WarpDevice {
            device_id, token, ..
        } => current
            .get("servers")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items
                    .iter()
                    .any(|server| warp_credentials(server) == Some((device_id, token)))
            }),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "config/audit_tests.rs"]
mod audit_tests;
