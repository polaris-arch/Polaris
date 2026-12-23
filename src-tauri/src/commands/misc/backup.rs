use std::collections::BTreeSet;
use std::io::{self, BufReader, Read};
use std::str::FromStr as _;
use std::sync::Arc;

use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State};
#[cfg(not(target_os = "android"))]
use tauri_plugin_dialog::DialogExt;
use tokio::sync::{Mutex, MutexGuard};

use super::support::{node_platform, now_iso8601};
use crate::commands::picked_file::{
    classify, display_of, open_picked_for_read, with_picked_gateway_blocking, write_picked,
    FileGateway, FilePath, PickedTarget,
};
#[cfg(not(target_os = "android"))]
use crate::i18n::{key, t};
use crate::response::ApiResponse;
use crate::runtime::AppRuntime;
use polaris_store::backup::{
    build_backup_info, count_category, detect_categories, mesh_routing_owner_dependencies,
    parse_backup_value, pick_categories, sanitize_unavailable_interface_bindings,
    standalone_tables, BackupCategory, BACKUP_CATEGORIES, BACKUP_FILE_VERSION,
    SHARED_DEPENDENCY_CONFLICT,
};

const MAX_BACKUP_BYTES: u64 = 16 * 1024 * 1024;
static BACKUP_OPERATION: Mutex<()> = Mutex::const_new(());

// The native picker and blocking jobs can outlive their awaiting IPC future.
type BackupOperation = Arc<MutexGuard<'static, ()>>;

fn try_start_backup_operation() -> Option<BackupOperation> {
    BACKUP_OPERATION.try_lock().ok().map(Arc::new)
}

#[cfg(target_os = "android")]
struct AndroidBackupPicker(tauri::plugin::PluginHandle<tauri::Wry>);

#[cfg(target_os = "android")]
pub(crate) fn android_backup_picker_plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new("polaris-backup-picker")
        .setup(|app, api| {
            let picker = api.register_android_plugin("com.polaris2.app", "BackupPickerPlugin")?;
            app.manage(AndroidBackupPicker(picker));
            Ok(())
        })
        .build()
}

#[cfg(any(target_os = "android", test))]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AndroidBackupPicked {
    file: Option<FilePath>,
    display_name: Option<String>,
}

/// Only a successful no-file reply is a picker cancellation. Transport,
/// decoding, and task failures use the existing stable import error.
#[cfg(any(target_os = "android", test))]
fn finish_android_picker<J, E>(
    result: Result<Result<AndroidBackupPicked, E>, J>,
) -> Result<Option<(FilePath, Option<String>)>, &'static str> {
    let picked = result.map_err(|_| "readFailed")?.map_err(|_| "readFailed")?;
    Ok(picked.file.map(|file| (file, picked.display_name)))
}

#[cfg(target_os = "android")]
async fn ask_android_path(
    app: &AppHandle,
    default_name: Option<&str>,
    operation: &BackupOperation,
) -> Result<Option<(FilePath, Option<String>)>, &'static str> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct BackupPickerArgs {
        default_name: Option<String>,
    }

    let picker = app.try_state::<AndroidBackupPicker>().ok_or("readFailed")?.0.clone();
    let default_name = default_name.map(str::to_owned);
    let operation = Arc::clone(operation);
    // Keep the slot through the exact native reply even if the command stops awaiting it.
    let picked = tauri::async_runtime::spawn(async move {
        let _operation = operation;
        picker
            .run_mobile_plugin_async::<AndroidBackupPicked>("pickFile", BackupPickerArgs { default_name })
            .await
    })
    .await;
    finish_android_picker(picked)
}

/// 把前端传来的类别串解析成枚举；空 / None → 全选。
/// 未知类别忽略，以兼容版本差异。
fn parse_categories(raw: Option<Vec<String>>) -> Vec<BackupCategory> {
    let picked: Vec<BackupCategory> = raw
        .unwrap_or_default()
        .iter()
        .filter_map(|s| BackupCategory::from_wire(s))
        .collect();
    if picked.is_empty() {
        BACKUP_CATEGORIES.to_vec()
    } else {
        picked
    }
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

// ── 数据备份 / 恢复 ── 上游 `backup-handlers.ts` ──

/// 弹「保存文件」框，返回用户选定的**目标**（取消 → None）。
///
/// 用**回调式** API + oneshot，而非 `blocking_save_file` —— 后者禁止在主线程调用（会死锁）；
/// 本 command 是 `async fn`，回调式是官方推荐路径。
///
/// 🔴 返回的是 `FilePath` 而不是 `PathBuf`（W-18）：Android SAF 交回的是
/// `FilePath::Url(content://…)`，改动前那句 `.and_then(|p| p.into_path().ok())` 对它恒得 `None`，
/// 于是「选好了保存位置」与「按了取消」在调用方眼里一模一样 —— 用户导出备份，什么都没发生。
/// 两种形态各自怎么读写见 `commands::picked_file`。
#[cfg(not(target_os = "android"))]
async fn ask_save_path(
    app: &AppHandle,
    default_name: &str,
    operation: &BackupOperation,
) -> Option<FilePath> {
    let lang = crate::i18n::app_lang(app);
    let (tx, rx) = tokio::sync::oneshot::channel();
    let operation = Arc::clone(operation);
    app.dialog()
        .file()
        .set_title(t(lang, key::NATIVE_BACKUP_EXPORT_TITLE))
        .set_file_name(default_name)
        .add_filter(t(lang, key::NATIVE_BACKUP_FILE_TYPE), &["polaris-backup"])
        .add_filter(t(lang, key::NATIVE_ALL_FILES), &["*"])
        .save_file(move |p| {
            let _operation = operation;
            let _ = tx.send(p);
        });
    rx.await.ok().flatten()
}

#[cfg(target_os = "android")]
async fn ask_save_path(
    app: &AppHandle,
    default_name: &str,
    operation: &BackupOperation,
) -> Option<FilePath> {
    ask_android_path(app, Some(default_name), operation)
        .await
        .ok()
        .flatten()
        .map(|(file, _)| file)
}

/// 弹「打开文件」框，返回用户选定的**目标**（取消 → None）。理由同 [`ask_save_path`]。
#[cfg(not(target_os = "android"))]
async fn ask_open_path(
    app: &AppHandle,
    operation: &BackupOperation,
) -> Option<(FilePath, Option<String>)> {
    let lang = crate::i18n::app_lang(app);
    let (tx, rx) = tokio::sync::oneshot::channel();
    let operation = Arc::clone(operation);
    app.dialog()
        .file()
        .set_title(t(lang, key::NATIVE_BACKUP_IMPORT_TITLE))
        .add_filter(t(lang, key::NATIVE_BACKUP_FILE_TYPE), &["polaris-backup"])
        .add_filter(t(lang, key::NATIVE_JSON_FILE_TYPE), &["json"])
        .add_filter(t(lang, key::NATIVE_ALL_FILES), &["*"])
        .pick_file(move |p| {
            let _operation = operation;
            let _ = tx.send(p);
        });
    rx.await.ok().flatten().map(|file| (file, None))
}

#[cfg(target_os = "android")]
async fn ask_open_path(
    app: &AppHandle,
    operation: &BackupOperation,
) -> Result<Option<(FilePath, Option<String>)>, &'static str> {
    ask_android_path(app, None, operation).await
}

/// 导出腿的**落盘段** —— 保存框回话之后的全部逻辑。
///
/// 抽出来的唯一理由是**可测**：整条命令带 `AppHandle` / `State<AppRuntime>`，本仓未在 lib 单测里
/// 引 `tauri::test`，单测一行都调不动。有了这道缝，content-URI 往返门才能把
/// `FilePath::Url("content://…")` 真的喂进导出路径，断言它**不落 `cancelled`**、字节真的写出去了；
/// 负侧同理喂 `file:` 目标，断言网关一次都没被碰过（桌面仍走 `std::fs`）。
///
/// `picked` 为 `None` **只在用户真的按了取消时出现** —— 那正是本批修掉的那条歧义。
fn finish_export(gateway: &dyn FileGateway, picked: Option<FilePath>, body: &str) -> Value {
    let Some(target) = picked else {
        return backup_failure("cancelled");
    };
    if let Err(e) = write_backup(gateway, &target, body) {
        log::warn!("[backup] export write failed: {e}");
        return backup_failure("writeFailed");
    }
    json!({
        "success": true,
        "filePath": display_of(&target),
    })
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

/// 导入腿的**读取段**。抽出来的理由与 [`finish_export`] 相同。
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
/// 抽成缝的理由与 [`finish_export`] / [`read_import_source`] 相同，但它多守一件本批别处守不到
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
/// Windows 盘符（`C:\…` ⇒ `Path`，`tauri-plugin-fs-2.5.1/src/file_path.rs:189-196`），
/// Unix 绝对路径则因 `Url::parse` 直接失败而落 `Path`。
///
/// 重读的原始字节摘要须与预览回执一致；不一致即 `changedSincePreview`，调用方据此零写入返回。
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

/// 上游 `BACKUP_EXPORT`：选择性导出（按 categories）。
///
/// `categories` 缺省 / 空 → 全部类别。meshRouting 只导出 portable policy，
/// 仍兼容导入 1.0/1.1 / 裸配置。
/// **clashApiSecret / privacyPassword 恒不入备份**（由 `pick_categories` 的排除表保证，见 store::backup）。
#[tauri::command]
pub async fn backup_export(
    app: AppHandle,
    state: State<'_, AppRuntime>,
    categories: Option<Vec<String>>,
) -> Result<ApiResponse<Value>, ()> {
    let Some(operation) = try_start_backup_operation() else {
        return Ok(ApiResponse::ok(backup_failure("busy")));
    };
    let config = match state.config().load_full() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("[backup] export failed to load config: {e}");
            return Ok(ApiResponse::ok(backup_failure("configLoadFailed")));
        }
    };
    let selected = parse_categories(categories);
    let picked = match pick_checked_categories(&config, &selected) {
        Ok(picked) => picked,
        Err(code) => {
            log::warn!("[backup] managed policy failed portable export validation");
            return Ok(ApiResponse::ok(backup_failure(code)));
        }
    };

    let exported_at = now_iso8601();
    let backup = json!({
        "version": BACKUP_FILE_VERSION,
        "appVersion": app.package_info().version.to_string(),
        "platform": node_platform(),
        "exportedAt": exported_at,
        "config": picked,
    });

    // Android's create-document picker can allocate a destination before it
    // returns. Validate the final bytes first so a failed export leaves no file.
    let encode_operation = Arc::clone(&operation);
    let body = match tauri::async_runtime::spawn_blocking(move || {
        let _operation = encode_operation;
        encode_backup(&backup)
    })
    .await
    {
        Ok(Ok(body)) => body,
        Ok(Err(code)) => return Ok(ApiResponse::ok(backup_failure(code))),
        Err(e) => {
            log::warn!("[backup] export serialization task join failed: {e}");
            return Ok(ApiResponse::ok(backup_failure("serializeFailed")));
        }
    };
    // iOS「保留两者」可能把序号追加到扩展名后，使再次导入时无法选中。
    let stamp = exported_at.replace([':', '.'], "-");
    let default_name = format!("polaris-backup-{stamp}.polaris-backup");
    let target = ask_save_path(&app, &default_name, &operation).await;
    // URI 支的插件 I/O 是同步阻塞的、且上游拿不到 fd 时会 panic ⇒ 经 `with_picked_gateway_blocking`
    // 派线程（桌面路径同样派到阻塞池）。`JoinError` 不许 `unwrap()`：那会把 panic 变回一个永不
    // settle 的 promise，`BackupPage.tsx` 的 `setBusy(false)` 写在 `finally` 里，一起冻住。
    let payload = with_picked_gateway_blocking(&app, target, move |gateway, target| {
        let _operation = operation;
        finish_export(gateway, target, &body)
    })
    .await
    .unwrap_or_else(|e| {
        log::warn!("[backup] export task join failed: {e}");
        backup_failure("writeFailed")
    });
    Ok(ApiResponse::ok(payload))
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

/// 上游 `BACKUP_IMPORT_PICK`：弹文件框 + 解析 → 返回含哪些类 + 各类数量（**不 apply**）。
/// 拖进窗口的文件只有内容、没有路径，由 `content` 传入，不弹文件框。
#[tauri::command]
pub async fn backup_import_pick(
    app: AppHandle,
    content: Option<String>,
    previous_profile: Option<bool>,
) -> Result<ApiResponse<Value>, ()> {
    let Some(operation) = try_start_backup_operation() else {
        return Ok(ApiResponse::ok(
            json!({ "canceled": false, "errorCode": "busy" }),
        ));
    };
    let previous_profile = previous_profile.unwrap_or(false);
    let (picked, display_name) = if content.is_some() || previous_profile {
        (None, None)
    } else {
        #[cfg(target_os = "android")]
        let selected = match ask_open_path(&app, &operation).await {
            Ok(picked) => picked,
            Err(code) => return Ok(ApiResponse::ok(json!({ "canceled": false, "errorCode": code }))),
        };
        #[cfg(not(target_os = "android"))]
        let selected = ask_open_path(&app, &operation).await;
        selected.map_or((None, None), |(file, name)| (Some(file), name))
    };
    // 同 `backup_export`：路径和 URI 均派线程，`JoinError` 收成 readFailed。
    let read_operation = Arc::clone(&operation);
    #[cfg(desktop)]
    let source_app = app.clone();
    let source = with_picked_gateway_blocking(&app, picked, move |gateway, picked| {
        let _operation = read_operation;
        #[cfg(desktop)]
        if previous_profile {
            let Ok(Some(dir)) = crate::desktop_profile_transfer::legacy_profile_source(&source_app)
            else {
                return ImportSource::Failed("readFailed");
            };
            return read_import_source(gateway, Some(FilePath::Path(dir.join("config.json"))));
        }
        match content {
            Some(content) => read_dropped_source(&content),
            None => read_import_source(gateway, picked),
        }
    })
    .await
    .unwrap_or_else(|e| {
        log::warn!("[backup] import pick task join failed: {e}");
        ImportSource::Failed("readFailed")
    });
    let (mut parsed, file_path, preview_digest) = match source {
        ImportSource::Cancelled => return Ok(ApiResponse::ok(json!({ "canceled": true }))),
        ImportSource::Failed(code) => {
            return Ok(ApiResponse::ok(
                json!({ "canceled": false, "errorCode": code }),
            ))
        }
        ImportSource::Loaded {
            parsed,
            file_path,
            preview_digest,
        } => (parsed, file_path, preview_digest),
    };
    let available = detect_categories(&parsed.config);
    let blocked_categories: Vec<BackupCategory> = available
        .iter()
        .copied()
        .filter(|category| *category == BackupCategory::MeshRouting)
        .collect();
    let mesh_routing_owner_server_ids = mesh_routing_owner_dependencies(&parsed.config);
    let interface_names = import_interface_names().await;
    let counts: serde_json::Map<_, _> = available
        .iter()
        .map(|cat| {
            (
                cat.as_str().to_string(),
                json!(count_category(&parsed.config, *cat)),
            )
        })
        .collect();
    let mut unavailable_interface_bindings = serde_json::Map::new();
    if let Some(names) = interface_names {
        // 预览独占这份配置。各类别清理各自的绑定，应用时会重新打开备份。
        for cat in &available {
            let missing = sanitize_unavailable_interface_bindings(
                &mut parsed.config,
                &names,
                std::slice::from_ref(cat),
            );
            if missing > 0 {
                unavailable_interface_bindings.insert(cat.as_str().to_string(), json!(missing));
            }
        }
    }
    let mut preview = json!({
        "canceled": false,
        // 桌面上这仍是路径字符串（逐字不变）；Android 上是 content URI ——
        // 它是那个文档唯一能被二次打开的句柄，`backup_import_apply` 拿的就是它。
        "filePath": file_path,
        // 预览所见原始字节的 SHA-256；apply 必须原样带回，内容变了就拒绝。
        "previewDigest": preview_digest,
        "available": available,
        "standaloneTables": standalone_tables(&parsed.config),
        "blockedCategories": blocked_categories,
        "meshRoutingOwnerServerIds": mesh_routing_owner_server_ids,
        "counts": counts,
        "ruleChanges": parsed.rule_changes,
        "unavailableInterfaceBindings": unavailable_interface_bindings,
    });
    if let Some(name) = display_name {
        preview["displayName"] = json!(name);
    }
    Ok(ApiResponse::ok(preview))
}

/// 上游 `BACKUP_IMPORT_APPLY`：按所选类**整类替换 + 空跳过** + 跨平台 sanitize + 保存。
///
/// 失效 `selectedServerId` 已在 `merge_categories` 末尾归零（`validate_config` 对失效引用是 Err、非归零，
/// 不兜底会令整份导入失败）。保存走 `save_full`（内部再跑 sanitize + validate）。
///
/// 存盘后更新前端及运行态。配对 Core 的规则恢复复用限于本次修订的保存后应用事务。
#[tauri::command]
pub async fn backup_import_apply(
    app: AppHandle,
    state: State<'_, AppRuntime>,
    file_path: String,
    preview_digest: String,
    categories: Vec<String>,
    content: Option<String>,
) -> Result<ApiResponse<Value>, ()> {
    let selected: Vec<BackupCategory> = categories
        .iter()
        .filter_map(|s| BackupCategory::from_wire(s))
        .collect();
    if (file_path.is_empty() && content.is_none()) || selected.is_empty() {
        return Ok(ApiResponse::ok(backup_failure("invalidArgs")));
    }
    let Some(operation) = try_start_backup_operation() else {
        return Ok(ApiResponse::ok(backup_failure("busy")));
    };
    // 前端回传的是 `backup_import_pick` 给出的那个字符串。分流与判据都住在 [`read_apply_source`]；
    // 路径、URI 和配置预检的读取都在同一个阻塞任务里。
    let target = FilePath::from_str(&file_path).expect("FilePath::from_str 是 Infallible");
    let restore_mesh = selected.contains(&BackupCategory::MeshRouting);
    let read_app = app.clone();
    let read_operation = Arc::clone(&operation);
    let parsed = match with_picked_gateway_blocking(&app, Some(target), move |gateway, _| {
        let _operation = read_operation;
        let parsed = match &content {
            Some(content) => parse_backup(content.as_bytes())?.0,
            None => read_apply_source(gateway, &file_path, &preview_digest)?,
        };
        if restore_mesh
            && (parsed.config.get("meshRouting").is_some()
                || parsed.config.get("meshRoutePolicy").is_some())
        {
            return Err("meshRoutingRequiresTrustedRestore");
        }
        // 事务内仍以最新盘值为基准。这里保留已有的配置读取错误码。
        if let Err(e) = read_app.state::<AppRuntime>().config().load_full() {
            log::warn!("[backup] import failed to load config: {e}");
            return Err("configLoadFailed");
        }
        Ok(parsed)
    })
    .await
    {
        Ok(Ok(parsed)) => parsed,
        Ok(Err(code)) => return Ok(ApiResponse::ok(backup_failure(code))),
        Err(e) => {
            log::warn!("[backup] import apply task join failed: {e}");
            return Ok(ApiResponse::ok(backup_failure("readFailed")));
        }
    };
    // 网卡名属于设备本地资源。桌面端用实际库存检查导入绑定；Android
    // 只有当前可绑定的 Network 列表，不能以其缺席清空用户指定的接口。
    // 具体清理在 backup_import_save_core 的事务内、按真正导入类别执行。
    let interface_names = import_interface_names().await;

    // 合并、清洗及落盘前的三条策略收口在 [`config::backup_import_save_core`] 的同一事务中：
    // 回填隐私 hash（备份导出侧脱敏，不回填 = 导入即拆锁）、以本机磁盘回正后端权威字段（外机 MRU /
    // geo 元数据不得灌进本机）、全局 UA 变更时作废受影响订阅的条件 GET 验证器（不清 = 换 UA 后恒 304）。
    let platform = node_platform();
    let Some(serial) = state.proxy.lock_config_write().await else {
        return Ok(ApiResponse::ok(backup_failure("busy")));
    };
    let saved = match crate::commands::config::backup_import_save_core(
        state.config(),
        &parsed.config,
        &selected,
        interface_names.as_ref(),
    ) {
        Ok(saved) => saved,
        Err(e) => {
            let code = backup_save_error_code(&e);
            log::warn!("[backup] import save failed: {code}");
            return Ok(ApiResponse::ok(backup_failure(code)));
        }
    };
    drop(serial);
    if saved.unavailable_interface_bindings > 0 {
        log::warn!(
            "[backup] 导入配置引用了本机不存在的网卡：已将 {} 处绑定回退为自动/继承",
            saved.unavailable_interface_bindings
        );
    }
    // Release the imported tree before reloading and publishing the saved config.
    drop(parsed);
    // Migrate older backups before publishing. The restore owns only the
    // revision it saved, including when a concurrent edit follows a settings-only import.
    use crate::commands::config::{
        broadcast_config_changed, broadcast_saved_edit, emit_config_changed_signal,
    };
    use crate::runtime::proxy::runtime_config::SavedEditScope;
    let proxy = state.proxy();
    let broadcast_cfg = match state.config().load_full_if_saved_revision(saved.revision) {
        Ok(Some((config, revision))) => {
            let rule_restore = saved.desktop_rule_restore_scope(&selected, platform);
            if proxy.has_paired_runtime_graph()
                && (rule_restore.is_some()
                    || saved.restored_traffic_rules
                    || proxy.has_saved_external_rule_debt(&saved.previous))
            {
                let scope = rule_restore.unwrap_or(SavedEditScope::Exact);
                broadcast_saved_edit(&app, &state, saved.previous, &config, revision, scope);
            } else {
                broadcast_config_changed(&app, &config);
            }
            config
        }
        result => {
            if let Err(error) = result {
                log::warn!("[backup] restored config could not be loaded for Apply: {error}");
            }
            emit_config_changed_signal(&app);
            proxy.push_pending_changes();
            saved.config
        }
    };
    crate::commands::config::invalidate_unlock_on_exit_change(
        state.unlock(),
        &crate::runtime::unlock::BroadcastSink::new(&app),
        state.proxy().status().running,
        saved.old_selected.as_deref(),
        broadcast_cfg
            .get("selectedServerId")
            .and_then(Value::as_str),
    );

    let info = build_backup_info(&broadcast_cfg);
    let skipped: Vec<&str> = saved.skipped.iter().map(|c| c.as_str()).collect();
    let mut out = json!({ "success": true, "info": info });
    if saved.unavailable_interface_bindings > 0 {
        out["unavailableInterfaceBindings"] = json!(saved.unavailable_interface_bindings);
    }
    if !skipped.is_empty() {
        out["skipped"] = json!(skipped);
    }
    Ok(ApiResponse::ok(out))
}

/// 备份失败的用户面只带稳定码。原始 OS/路径错误只记日志，不能越过 IPC 变成跨语种 UI 文案。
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

/// 上游 `BACKUP_GET_INFO`：当前配置摘要。
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub fn backup_get_info(state: State<'_, AppRuntime>) -> ApiResponse<Value> {
    match state.config().current() {
        Ok(c) => ApiResponse::ok(json!(build_backup_info(&c))),
        Err(e) => ApiResponse::err(format!("{e}")),
    }
}

#[cfg(test)]
mod tests;
