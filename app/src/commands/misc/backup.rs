use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufReader, Read};
#[cfg(test)]
use std::str::FromStr as _;
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::{Mutex, MutexGuard};

use super::support::{node_platform, now_iso8601};
use crate::commands::picked_file::{
    classify, display_of, open_picked_for_read, with_native_picked_gateway_blocking, write_picked,
    FileGateway, FilePath, PickedTarget,
};
#[cfg(desktop)]
use crate::i18n::{key, t};
use crate::runtime::AppRuntime;
#[cfg(test)]
use polaris_store::backup::BACKUP_CATEGORIES;
use polaris_store::backup::{
    count_category, detect_categories, mesh_routing_owner_dependencies, parse_backup_value,
    pick_categories, sanitize_unavailable_interface_bindings, standalone_app_categories,
    standalone_tables, BackupCategory, BackupRuleChanges, BACKUP_FILE_VERSION,
    SHARED_DEPENDENCY_CONFLICT,
};

const MAX_BACKUP_BYTES: u64 = 16 * 1024 * 1024;
static BACKUP_OPERATION: Mutex<()> = Mutex::const_new(());

// The native picker and blocking jobs can outlive the view awaiting them.
type BackupOperation = Arc<MutexGuard<'static, ()>>;

fn try_start_backup_operation() -> Option<BackupOperation> {
    BACKUP_OPERATION.try_lock().ok().map(Arc::new)
}

/// Refuse an invalid local managed policy before opening a save dialog or
/// reporting a successful backup that silently omits the selected category.
fn pick_checked_categories(
    config: &Value,
    selected: &[BackupCategory],
) -> Result<Value, &'static str> {
    let picked = pick_categories(config, selected);
    if selected.contains(&BackupCategory::MeshRouting)
        && config.get("meshRoutePolicy").is_some()
        && picked.get("meshRouting").is_none()
    {
        return Err("meshRoutingInvalidPolicy");
    }
    Ok(picked)
}

#[cfg(any(desktop, target_os = "android"))]
async fn pick_backup(
    #[cfg(desktop)] runtime: &AppRuntime,
    default_name: Option<&str>,
    operation: &BackupOperation,
) -> Result<Option<(FilePath, Option<String>)>, &'static str> {
    #[cfg(desktop)]
    let dialog = {
        let lang = crate::i18n::runtime_lang(Some(runtime));
        let builder = rfd::FileDialog::new()
            .add_filter(t(lang, key::NATIVE_BACKUP_FILE_TYPE), &["polaris-backup"]);
        let builder = if default_name.is_some() {
            builder.set_title(t(lang, key::NATIVE_BACKUP_EXPORT_TITLE))
        } else {
            builder
                .set_title(t(lang, key::NATIVE_BACKUP_IMPORT_TITLE))
                .add_filter(t(lang, key::NATIVE_JSON_FILE_TYPE), &["json"])
        };
        builder.add_filter(t(lang, key::NATIVE_ALL_FILES), &["*"])
    };
    crate::commands::picked_file::pick_native_file(
        default_name.map(str::to_owned),
        #[cfg(desktop)]
        dialog,
        Arc::clone(operation),
    )
    .await
}

fn save_export(
    gateway: &dyn FileGateway,
    picked: Option<FilePath>,
    body: &str,
) -> Result<Option<String>, &'static str> {
    let Some(target) = picked else {
        return Ok(None);
    };
    if let Err(e) = write_backup(gateway, &target, body) {
        log::warn!("[backup] export write failed: {e}");
        return Err("writeFailed");
    }
    Ok(Some(display_of(&target)))
}

#[cfg(test)]
fn export_payload(result: Result<Option<String>, &'static str>) -> Value {
    match result {
        Ok(Some(file_path)) => json!({ "success": true, "filePath": file_path }),
        Ok(None) => backup_failure("cancelled"),
        Err(code) => backup_failure(code),
    }
}

#[cfg(test)]
fn finish_export(gateway: &dyn FileGateway, picked: Option<FilePath>, body: &str) -> Value {
    export_payload(save_export(gateway, picked, body))
}

struct BackupBuffer(Vec<u8>);

impl io::Write for BackupBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let limit = MAX_BACKUP_BYTES as usize;
        if bytes.len() > limit - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let needed = self.0.len() + bytes.len();
        if needed > self.0.capacity() {
            // Grow geometrically without asking Vec to reserve beyond the limit.
            let capacity = (self.0.capacity() * 2).max(needed).min(limit);
            self.0.reserve_exact(capacity - self.0.len());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode_backup(backup: &Value) -> Result<String, &'static str> {
    let mut output = BackupBuffer(Vec::new());
    serde_json::to_writer_pretty(&mut output, backup)
        .or_else(|error| {
            if error.io_error_kind() != Some(io::ErrorKind::FileTooLarge) {
                return Err(error);
            }
            // Compatibility projections can be much larger when indented.
            output.0.clear();
            serde_json::to_writer(&mut output, backup)
        })
        .map_err(|error| match error.io_error_kind() {
            Some(io::ErrorKind::FileTooLarge) => "fileTooLarge",
            _ => "serializeFailed",
        })?;
    String::from_utf8(output.0).map_err(|_| "serializeFailed")
}

/// Bare-path backups contain credentials: stage privately beside the destination,
/// then publish a complete file. URI targets (including file URLs) keep provider semantics.
fn write_backup(gateway: &dyn FileGateway, target: &FilePath, body: &str) -> Result<(), String> {
    match classify(target) {
        PickedTarget::Path(path) => {
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if !meta.is_file() || meta.file_type().is_symlink() => {
                    return Err("backup destination must be a regular file".into());
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.to_string()),
            }
            polaris_store::fs::durable_atomic_write(
                &path,
                body,
                &polaris_store::fs::random_tmp_suffix(),
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
        }
        PickedTarget::Uri(_) => {
            write_picked(gateway, target, body.as_bytes()).map_err(|error| error.to_string())
        }
    }
}

/// 导入腿**读源文件**那一段的结果。
#[derive(Debug, PartialEq, Eq)]
enum ImportSource {
    /// 用户按了取消。**只有这一种情形**才是取消（改动前 content URI 也会落到这里）。
    Cancelled,
    /// 交给现有备份错误提示的稳定错误码。
    Failed(&'static str),
    /// 已解析备份，外加回给前端的目标标识（`backup_import_apply` 拿它二次打开同一个文档）
    /// 与预览时原始字节的 SHA-256（apply 据此拒绝预览后被替换的内容）。
    Loaded {
        parsed: polaris_store::backup::ParsedBackup,
        file_path: String,
        preview_digest: String,
    },
}

/// 与 [`save_export`] 共用文件网关，区分取消选择、读取失败和可预览的备份。
fn read_import_source(gateway: &dyn FileGateway, picked: Option<FilePath>) -> ImportSource {
    let Some(target) = picked else {
        return ImportSource::Cancelled;
    };
    match read_backup(gateway, &target) {
        Ok((parsed, preview_digest)) => ImportSource::Loaded {
            parsed,
            file_path: display_of(&target),
            preview_digest,
        },
        Err(code) => ImportSource::Failed(code),
    }
}

#[cfg(test)]
fn read_dropped_source(content: &str) -> ImportSource {
    match parse_backup(content.as_bytes()) {
        Ok((parsed, preview_digest)) => ImportSource::Loaded {
            parsed,
            file_path: String::new(),
            preview_digest,
        },
        Err(code) => ImportSource::Failed(code),
    }
}

/// 导入腿的**二次打开段**：`backup_import_apply` 拿前端回传的那个字符串重新打开同一个文档。
///
/// 抽成缝的理由与 [`save_export`] / [`read_import_source`] 相同，但它多守一件本批别处守不到
/// 的事：**`display_of` → 前端 → `FilePath::from_str` 这条往返**。它是五条腿里唯一真正执行
/// 整类替换的那条 —— pick / 预览成功而 apply 失败，用户看到的是「选好了、类目也列出来了、
/// 按恢复没反应」。第一版把这条腿留在命令体里、一条判据都没有：实测把入参改成
/// `file_path.trim_start_matches("content://")` 全仓门**照绿**，而真机上每一次恢复都会 100% 失败
/// （剥掉 scheme 后 `Url::parse` 失败 ⇒ 落 `Path` ⇒ `std::fs::read_to_string` 一个相对路径 ⇒ ENOENT）。
///
/// 入参刻意是 **`&str` 而不是已解析的 [`FilePath`]**：解析本身就是判据的一部分，缝外先解析
/// 一次用于验证路径/URI 的往返，读取均在阻塞线程池执行。
///
/// 这道缝同时钉住桌面侧唯一没被断言过的分流点：`FilePath::from_str` 把**单字母 scheme** 留给
/// Windows 盘符（`C:\…` ⇒ `Path`），
/// Unix 绝对路径则因 `Url::parse` 直接失败而落 `Path`。
///
/// 重读的原始字节摘要须与预览回执一致；不一致即 `changedSincePreview`，调用方据此零写入返回。
#[cfg(test)]
fn read_apply_source(
    gateway: &dyn FileGateway,
    file_path: &str,
    preview_digest: &str,
) -> Result<polaris_store::backup::ParsedBackup, &'static str> {
    let source = FilePath::from_str(file_path).expect("FilePath::from_str 是 Infallible");
    parse_reopened_backup(open_picked_for_read(gateway, &source), preview_digest)
}

/// Verify bytes from a read opened by the existing grant owner; this function
/// cannot choose/reopen a target or acquire an Android permission.
fn parse_reopened_backup(
    source: io::Result<impl Read>,
    preview_digest: &str,
) -> Result<polaris_store::backup::ParsedBackup, &'static str> {
    let (parsed, digest) = parse_backup(source.map_err(|_| "readFailed")?)?;
    if digest != preview_digest {
        return Err("changedSincePreview");
    }
    Ok(parsed)
}

#[cfg(any(desktop, target_os = "android"))]
async fn export_with(
    runtime: &AppRuntime,
    selected: Vec<BackupCategory>,
) -> Result<Option<String>, &'static str> {
    let operation = try_start_backup_operation().ok_or("busy")?;
    let (default_name, body) = export_body(runtime, selected, &operation).await?;
    let target = pick_backup(
        #[cfg(desktop)]
        runtime,
        Some(&default_name),
        &operation,
    )
    .await?
    .map(|(file, _)| file);
    with_native_picked_gateway_blocking(target, true, move |gateway, target| {
        let _operation = operation;
        save_export(gateway, target, &body)
    })
    .await
    .map_err(|error| {
        log::warn!("[backup] export task join failed: {error}");
        "writeFailed"
    })?
}

async fn export_body(
    runtime: &AppRuntime,
    selected: Vec<BackupCategory>,
    operation: &BackupOperation,
) -> Result<(String, String), &'static str> {
    let config = runtime.config().load_full().map_err(|error| {
        log::warn!("[backup] export failed to load config: {error}");
        "configLoadFailed"
    })?;
    let picked = pick_checked_categories(&config, &selected)?;
    let exported_at = now_iso8601();
    let app_version = env!("CARGO_PKG_VERSION");
    let backup = json!({
        "version": BACKUP_FILE_VERSION,
        "appVersion": app_version,
        "platform": node_platform(),
        "exportedAt": exported_at,
        "config": picked,
    });
    drop(config);

    // The picker can allocate the destination before it returns.
    let encode_operation = Arc::clone(operation);
    let body = tokio::task::spawn_blocking(move || {
        let _operation = encode_operation;
        encode_backup(&backup)
    })
    .await
    .map_err(|error| {
        log::warn!("[backup] export serialization task join failed: {error}");
        "serializeFailed"
    })??;

    let stamp = exported_at.replace([':', '.'], "-");
    let default_name = format!("polaris-backup-{stamp}.polaris-backup");
    Ok((default_name, body))
}

/// Android only knows currently available physical Networks, not the full interface inventory.
/// Preserve imported explicit exits when a cellular Network is dormant; native binding fails closed.
async fn import_interface_names() -> Option<BTreeSet<String>> {
    import_interface_names_from(
        polaris_helper_proto::Platform::current(),
        crate::commands::system::list_network_interfaces(),
    )
    .await
}

async fn import_interface_names_from(
    platform: polaris_helper_proto::Platform,
    enumerate: impl std::future::Future<
        Output = Result<Vec<crate::commands::system::NetworkInterfaceInfo>, String>,
    >,
) -> Option<BTreeSet<String>> {
    if platform == polaris_helper_proto::Platform::Android {
        return None;
    }
    match enumerate.await {
        Ok(rows) => Some(rows.into_iter().map(|row| row.name).collect()),
        Err(_) => {
            log::warn!("[backup] interface observation failed; preserving imported bindings");
            None
        }
    }
}

/// Hashes exactly the bytes handed to the parser.
struct DigestReader<R> {
    inner: R,
    hasher: polaris_updater::verify::Sha256Stream,
}

impl<R: Read> Read for DigestReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        self.hasher.update(&buf[..read]);
        Ok(read)
    }
}

// Both import legs run this on the existing blocking dispatcher. Decode from
// the file instead of retaining an additional full UTF-8 input alongside the tree.
// Returns the parsed backup and the SHA-256 of the raw bytes it was parsed from;
// a successful parse has consumed the input through EOF (serde_json rejects trailing data).
fn read_backup(
    gateway: &dyn FileGateway,
    target: &FilePath,
) -> Result<(polaris_store::backup::ParsedBackup, String), &'static str> {
    parse_backup(open_picked_for_read(gateway, target).map_err(|_| "readFailed")?)
}

fn parse_backup(
    source: impl Read,
) -> Result<(polaris_store::backup::ParsedBackup, String), &'static str> {
    // The additional byte detects oversized documents from both files and SAF,
    // even when the provider reports no size or the source grows during parsing.
    let mut input = BufReader::new(DigestReader {
        inner: source.take(MAX_BACKUP_BYTES + 1),
        hasher: polaris_updater::verify::Sha256Stream::new(),
    });
    let value = serde_json::from_reader(&mut input);
    if input.get_ref().inner.limit() == 0 {
        return Err("fileTooLarge");
    }
    let value = value.map_err(|error| {
        if error.is_io() {
            "readFailed"
        } else {
            "invalidFormat"
        }
    })?;
    let digest = input.into_inner().hasher.finish();
    let parsed = parse_backup_value(value).map_err(|_| "invalidFormat")?;
    Ok((parsed, digest))
}

/// Public preview projections carry counts and provenance, never backup credentials.
/// The native confirmation keeps the original file capability in Rust.
#[derive(Clone)]
pub(crate) struct BackupPreview {
    pub(crate) file_path: String,
    pub(crate) display_name: Option<String>,
    preview_digest: String,
    target: Option<FilePath>,
    /// Retain the private, coordinated copy for digest-checked confirmation.
    #[cfg(target_os = "ios")]
    document: Option<Arc<crate::slint_ios::ImportedDocument>>,
    #[cfg(desktop)]
    previous_profile: bool,
    pub(crate) available: Vec<BackupCategory>,
    pub(crate) blocked_categories: Vec<BackupCategory>,
    pub(crate) standalone_tables: BTreeMap<&'static str, Vec<&'static str>>,
    pub(crate) mesh_routing_owner_server_ids: Vec<String>,
    pub(crate) counts: BTreeMap<BackupCategory, usize>,
    pub(crate) rule_changes: BackupRuleChanges,
    pub(crate) unavailable_interface_bindings: BTreeMap<BackupCategory, usize>,
}

impl BackupPreview {
    pub(crate) fn is_previous_profile(&self) -> bool {
        #[cfg(desktop)]
        return self.previous_profile;
        #[cfg(not(desktop))]
        false
    }
}

#[cfg(any(desktop, target_os = "android"))]
async fn read_preview(
    operation: BackupOperation,
    target: Option<FilePath>,
    display_name: Option<String>,
) -> Result<Option<BackupPreview>, &'static str> {
    let read_operation = Arc::clone(&operation);
    let source =
        with_native_picked_gateway_blocking(target.clone(), false, move |gateway, picked| {
            let _operation = read_operation;
            read_import_source(gateway, picked)
        })
        .await
        .map_err(|error| {
            log::warn!("[backup] import pick task join failed: {error}");
            "readFailed"
        })?;
    project_preview(source, target, display_name).await
}

async fn project_preview(
    source: ImportSource,
    target: Option<FilePath>,
    display_name: Option<String>,
) -> Result<Option<BackupPreview>, &'static str> {
    let (mut parsed, file_path, preview_digest) = match source {
        ImportSource::Cancelled => return Ok(None),
        ImportSource::Failed(code) => return Err(code),
        ImportSource::Loaded {
            parsed,
            file_path,
            preview_digest,
        } => (parsed, file_path, preview_digest),
    };
    let available = detect_categories(&parsed.config);
    let blocked_categories = available
        .iter()
        .copied()
        .filter(|category| *category == BackupCategory::MeshRouting)
        .collect();
    let mesh_routing_owner_server_ids = mesh_routing_owner_dependencies(&parsed.config);
    let counts = available
        .iter()
        .map(|&category| (category, count_category(&parsed.config, category)))
        .collect();
    let mut unavailable_interface_bindings = BTreeMap::new();
    if let Some(names) = import_interface_names().await {
        for &category in &available {
            let missing = sanitize_unavailable_interface_bindings(
                &mut parsed.config,
                &names,
                std::slice::from_ref(&category),
            );
            if missing > 0 {
                unavailable_interface_bindings.insert(category, missing);
            }
        }
    }
    Ok(Some(BackupPreview {
        file_path,
        display_name,
        preview_digest,
        target,
        #[cfg(target_os = "ios")]
        document: None,
        #[cfg(desktop)]
        previous_profile: false,
        available,
        standalone_tables: standalone_tables(&parsed.config),
        blocked_categories,
        mesh_routing_owner_server_ids,
        counts,
        rule_changes: parsed.rule_changes,
        unavailable_interface_bindings,
    }))
}

enum ConfirmSource {
    Picked {
        target: FilePath,
        preview_digest: String,
        #[cfg(target_os = "ios")]
        document: Option<Arc<crate::slint_ios::ImportedDocument>>,
    },
    #[cfg(desktop)]
    PreviousProfile {
        current_dir: std::path::PathBuf,
        preview_digest: String,
    },
}

pub(crate) struct BackupApplied {
    pub(crate) unavailable_interface_bindings: usize,
    pub(crate) revision: u64,
    pub(crate) exit_changed: bool,
}

async fn apply_with(
    runtime: &AppRuntime,
    source: ConfirmSource,
    selected: Vec<BackupCategory>,
) -> Result<BackupApplied, &'static str> {
    if selected.is_empty() {
        return Err("invalidArgs");
    }
    let operation = try_start_backup_operation().ok_or("busy")?;
    let restore_mesh = selected.contains(&BackupCategory::MeshRouting);
    let config = Arc::clone(&runtime.config);
    let read_operation = Arc::clone(&operation);
    let parsed = with_native_picked_gateway_blocking(None, false, move |gateway, _| {
        let _operation = read_operation;
        let parsed = match source {
            ConfirmSource::Picked {
                target,
                preview_digest,
                #[cfg(target_os = "ios")]
                document,
            } => {
                #[cfg(target_os = "ios")]
                let _document = document;
                parse_reopened_backup(open_picked_for_read(gateway, &target), &preview_digest)?
            }
            #[cfg(desktop)]
            ConfirmSource::PreviousProfile {
                current_dir,
                preview_digest,
            } => parse_reopened_backup(
                crate::desktop_profile_transfer::open_native_legacy_profile(&current_dir)
                    .map(|(_, file)| file),
                &preview_digest,
            )?,
        };
        if restore_mesh
            && (parsed.config.get("meshRouting").is_some()
                || parsed.config.get("meshRoutePolicy").is_some())
        {
            return Err("meshRoutingRequiresTrustedRestore");
        }
        // The transaction still uses the latest disk revision; retain the read error contract.
        if let Err(error) = config.load_full() {
            log::warn!("[backup] import failed to load config: {error}");
            return Err("configLoadFailed");
        }
        Ok(parsed)
    })
    .await
    .map_err(|error| {
        log::warn!("[backup] import apply task join failed: {error}");
        "readFailed"
    })??;
    let interface_names = import_interface_names().await;
    let serial = runtime.proxy.lock_config_write().await.ok_or("busy")?;
    let saved = crate::commands::config::backup_import_save_core(
        runtime.config(),
        &parsed.config,
        &selected,
        interface_names.as_ref(),
    )
    .map_err(|error| {
        let code = backup_save_error_code(&error);
        log::warn!("[backup] import save failed: {code}");
        code
    })?;
    drop(serial);
    if saved.unavailable_interface_bindings > 0 {
        log::warn!(
            "[backup] 导入配置引用了本机不存在的网卡：已将 {} 处绑定回退为自动/继承",
            saved.unavailable_interface_bindings
        );
    }
    let classification_only =
        is_classification_only_restore(&parsed.config, &selected, &saved.previous, &saved.config);
    drop(parsed);
    Ok(publish_restore(
        runtime,
        saved,
        &selected,
        classification_only,
    ))
}

fn is_classification_only_restore(
    backup: &Value,
    selected: &[BackupCategory],
    previous: &Value,
    saved: &Value,
) -> bool {
    if standalone_app_categories(backup, selected).is_none() {
        return false;
    }
    let (Some(previous), Some(saved)) = (previous.as_object(), saved.as_object()) else {
        return false;
    };
    previous
        .keys()
        .chain(saved.keys())
        .filter(|key| key.as_str() != "appCategories")
        .all(|key| previous.get(key) == saved.get(key))
}

fn publish_restore(
    runtime: &AppRuntime,
    saved: crate::commands::config::BackupImportSaved,
    selected: &[BackupCategory],
    classification_only: bool,
) -> BackupApplied {
    use crate::runtime::proxy::runtime_config::{SavedEditScope, StagedSaveOwner};

    // The saved revision already publishes presentation state to the UI.
    if classification_only {
        return BackupApplied {
            unavailable_interface_bindings: saved.unavailable_interface_bindings,
            revision: saved.revision,
            exit_changed: false,
        };
    }
    let proxy = runtime.proxy();
    let rule_restore = saved.desktop_rule_restore_scope(selected, node_platform());
    let scope = (proxy.has_paired_runtime_graph()
        && (rule_restore.is_some()
            || saved.restored_traffic_rules
            || proxy.has_saved_external_rule_debt(&saved.previous)))
    .then(|| rule_restore.unwrap_or(SavedEditScope::Exact));
    let mut owner = StagedSaveOwner::capture(proxy, saved.revision);
    let loaded = runtime
        .config()
        .load_full_if_saved_revision(saved.revision, |revision| {
            owner.revision = revision;
            if scope.is_none() {
                owner.intent = proxy.register_selector_intent();
            }
            owner
        });
    let broadcast_cfg = match loaded {
        Ok(Some((config, owner))) => {
            publish_native(runtime, saved.previous, &config, owner, scope);
            config
        }
        result => {
            if let Err(error) = result {
                log::warn!("[backup] restored config could not be loaded for Apply: {error}");
            }
            proxy.push_pending_changes();
            saved.config
        }
    };
    let new_selected = broadcast_cfg
        .get("selectedServerId")
        .and_then(Value::as_str);
    BackupApplied {
        unavailable_interface_bindings: saved.unavailable_interface_bindings,
        revision: saved.revision,
        exit_changed: crate::runtime::unlock::selected_exit_changed(
            saved.old_selected.as_deref(),
            new_selected,
        ),
    }
}

fn publish_native(
    runtime: &AppRuntime,
    previous: Value,
    candidate: &Value,
    owner: crate::runtime::proxy::runtime_config::StagedSaveOwner,
    scope: Option<crate::runtime::proxy::runtime_config::SavedEditScope>,
) {
    use crate::commands::config::{apply_config_broadcast_core, strip_privacy_secrets};
    let proxy = Arc::clone(&runtime.proxy);
    let mut candidate = candidate.clone();
    #[cfg(mobile)]
    {
        let proxy = Arc::clone(&proxy);
        tokio::spawn(async move { proxy.push_pending_changes() });
    }
    let apply_projection = |config: &Value| {
        if let Some(level) = config.get("logLevel").and_then(Value::as_str) {
            crate::logging::set_level(level);
        }
    };
    if let Some(scope) = scope {
        tokio::spawn(async move {
            let receipt = Box::pin(proxy.apply_saved_edit_if_current(
                previous,
                candidate,
                owner,
                scope,
                apply_projection,
            ))
            .await;
            if let Some(receipt) = receipt {
                proxy.report_saved_config_rejection(owner, &receipt);
            }
        });
    } else {
        strip_privacy_secrets(&mut candidate);
        tokio::spawn(async move {
            apply_config_broadcast_core(
                &proxy,
                candidate,
                false,
                owner.intent,
                apply_projection,
                |_, _| {},
            )
            .await;
        });
    }
}

#[cfg(any(mobile, desktop))]
pub(crate) type NativeBackupOwner = Arc<AppRuntime>;

#[cfg(any(target_os = "ios", test))]
fn ios_backup_pick_error(error: &str) -> &'static str {
    match error {
        "Selected document exceeds its size limit" => "fileTooLarge",
        _ => "readFailed",
    }
}

#[cfg(any(mobile, desktop))]
pub(crate) async fn backup_pick_native(
    _owner: &NativeBackupOwner,
    #[cfg(target_os = "ios")] attachment: u64,
) -> Result<Option<BackupPreview>, &'static str> {
    #[cfg(not(target_os = "ios"))]
    return {
        let operation = try_start_backup_operation().ok_or("busy")?;
        let (target, display_name) = pick_backup(
            #[cfg(desktop)]
            _owner,
            None,
            &operation,
        )
        .await?
        .map_or((None, None), |(file, name)| (Some(file), name));
        read_preview(operation, target, display_name).await
    };

    #[cfg(target_os = "ios")]
    {
        use crate::slint_ios::{pick_document, DocumentKind};
        let operation = try_start_backup_operation().ok_or("busy")?;
        // Keep the request and file copy alive when the UI stops awaiting a picker reply.
        tokio::spawn(async move {
            let Some(document) = pick_document(attachment, DocumentKind::Backup)
                .await
                .map_err(|error| ios_backup_pick_error(&error))?
            else {
                return Ok(None);
            };
            let document = Arc::new(document);
            let read_document = Arc::clone(&document);
            let read_operation = Arc::clone(&operation);
            let path = FilePath::Path(document.path().to_owned());
            let display_name = document.name().to_owned();
            let source = with_native_picked_gateway_blocking(
                Some(path.clone()),
                false,
                move |gateway, picked| {
                    let _operation = read_operation;
                    let _document = read_document;
                    read_import_source(gateway, picked)
                },
            )
            .await
            .map_err(|_| "readFailed")?;
            let mut preview = project_preview(source, Some(path), Some(display_name)).await?;
            if let Some(data) = preview.as_mut() {
                data.document = Some(document);
            }
            Ok(preview)
        })
        .await
        .map_err(|_| "readFailed")?
    }
}

#[cfg(desktop)]
pub(crate) async fn backup_pick_previous_native(
    owner: &NativeBackupOwner,
) -> Result<Option<BackupPreview>, &'static str> {
    let operation = try_start_backup_operation().ok_or("busy")?;
    let read_operation = Arc::clone(&operation);
    let current_dir = owner.config().dir().to_owned();
    let source = tokio::task::spawn_blocking(move || {
        let _operation = read_operation;
        let (path, file) =
            crate::desktop_profile_transfer::open_native_legacy_profile(&current_dir)
                .map_err(|_| "readFailed")?;
        let (parsed, preview_digest) = parse_backup(file)?;
        Ok::<_, &'static str>(ImportSource::Loaded {
            parsed,
            file_path: path.to_string_lossy().into_owned(),
            preview_digest,
        })
    })
    .await
    .map_err(|_| "readFailed")??;
    let mut preview = project_preview(source, None, None).await?;
    if let Some(data) = preview.as_mut() {
        data.previous_profile = true;
    }
    Ok(preview)
}

#[cfg(desktop)]
pub(crate) async fn backup_pick_dropped_native(
    path: std::path::PathBuf,
) -> Result<Option<BackupPreview>, &'static str> {
    if !path.is_absolute() {
        return Err("readFailed");
    }
    let operation = try_start_backup_operation().ok_or("busy")?;
    if !tokio::fs::metadata(&path)
        .await
        .is_ok_and(|metadata| metadata.is_file())
    {
        return Err("readFailed");
    }
    read_preview(operation, Some(FilePath::Path(path)), None).await
}

#[cfg(any(mobile, desktop))]
pub(crate) async fn backup_apply_native(
    owner: &NativeBackupOwner,
    preview: BackupPreview,
    selected: Vec<BackupCategory>,
) -> Result<BackupApplied, &'static str> {
    if selected.iter().any(|category| {
        !preview.available.contains(category) || preview.blocked_categories.contains(category)
    }) {
        return Err("invalidArgs");
    }
    #[cfg(desktop)]
    if preview.previous_profile {
        return apply_with(
            owner,
            ConfirmSource::PreviousProfile {
                current_dir: owner.config().dir().to_owned(),
                preview_digest: preview.preview_digest,
            },
            selected,
        )
        .await;
    }
    let source = ConfirmSource::Picked {
        target: preview.target.ok_or("invalidArgs")?,
        preview_digest: preview.preview_digest,
        #[cfg(target_os = "ios")]
        document: preview.document,
    };
    apply_with(owner, source, selected).await
}

#[cfg(any(mobile, desktop))]
pub(crate) async fn backup_export_native(
    owner: &NativeBackupOwner,
    selected: Vec<BackupCategory>,
    #[cfg(target_os = "ios")] attachment: u64,
) -> Result<Option<String>, &'static str> {
    if selected.is_empty() {
        return Err("invalidArgs");
    }
    #[cfg(not(target_os = "ios"))]
    return export_with(owner, selected).await;

    #[cfg(target_os = "ios")]
    {
        let operation = try_start_backup_operation().ok_or("busy")?;
        let (name, body) = export_body(owner, selected, &operation).await?;
        // The transfer owns its staging file and slot until UIKit actually responds.
        tokio::spawn(async move {
            let _operation = operation;
            crate::commands::picked_file::export_ios_document(
                attachment,
                name,
                move |gateway, path| save_export(gateway, path, &body).map_err(str::to_owned),
            )
            .await
            .map_err(|_| "writeFailed")
        })
        .await
        .map_err(|_| "writeFailed")?
    }
}

/// 备份失败的用户面只带稳定码。原始 OS/路径错误只记日志，不能越过 IPC 变成跨语种 UI 文案。
#[cfg(test)]
fn backup_failure(code: &str) -> Value {
    json!({ "success": false, "errorCode": code })
}

fn backup_save_error_code(error: &polaris_store::StoreError) -> &'static str {
    use polaris_store::StoreError;
    match error {
        StoreError::Validation(code) if code == SHARED_DEPENDENCY_CONFLICT => {
            "sharedDependencyConflict"
        }
        StoreError::Validation(code) if code == crate::runtime::config::IDENTITY_AMBIGUOUS => {
            crate::runtime::config::IDENTITY_AMBIGUOUS
        }
        StoreError::Validation(reason) => match reason.as_str() {
            "invalidRuleResources" => "invalidRuleResources",
            "invalidNetworkProfiles" => "invalidNetworkProfiles",
            "invalidCustomAppPresets" => "invalidCustomAppPresets",
            text if text.starts_with("invalid bypassLANList CIDR:") => "invalidBypassLANList",
            _ => "configValidationFailed",
        },
        StoreError::Parse(_) => "configLoadFailed",
        StoreError::DnsDependency(_) | StoreError::Io(_) => error.code().unwrap_or("saveFailed"),
    }
}

#[cfg(test)]
mod tests;
