use std::path::Path;
#[cfg(any(desktop, test))]
use std::path::PathBuf;
#[cfg(any(desktop, test))]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde_json::Value;

use crate::commands::config::unlocked_ui_stamp;
#[cfg(any(desktop, test))]
use crate::commands::picked_file::{classify, PickedTarget};
use crate::commands::picked_file::{display_of, write_picked, FileGateway, FilePath};
#[cfg(desktop)]
use crate::i18n::{key, t};
use crate::logging::ui_read::ts_ms_to_iso;
use crate::runtime::AppRuntime;
use polaris_stats_engine::redact::collect_node_identifiers;
use polaris_stats_engine::{AppSection, DiagnosticLanguage, RuntimeSection};

fn report_language(language: crate::i18n::Lang) -> DiagnosticLanguage {
    use crate::i18n::Lang;
    match language {
        Lang::ZhCN => DiagnosticLanguage::SimplifiedChinese,
        Lang::ZhTW => DiagnosticLanguage::TraditionalChinese,
        Lang::EnUS | Lang::Ru | Lang::Fa => DiagnosticLanguage::English,
    }
}

const LOG_TAIL_BYTES: u64 = 64 * 1024;
/// W26 前由 sing-box 自己无界追加的历史文件。新版本只读识别，绝不在启动/升级时自动删除。
pub(super) const LEGACY_SINGBOX_LOG: &str = "singbox.log";
/// 新版本由 Polaris sink 掌管的两代有界核日志（位于 `logs/`，避开旧文件句柄/历史资产）。
pub(super) const MANAGED_SINGBOX_LOG: &str = "singbox.log";
pub(super) const STARTUP_SINGBOX_LOG: &str = "singbox-startup.log";
#[cfg(any(desktop, test))]
static ARCHIVE_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

// This only suggests a diagnostic capture. It cannot attribute a failure to a resolver.
fn has_connection_errors(log: &str) -> bool {
    let lower = log.to_ascii_lowercase();
    [
        "servfail",
        "dns error",
        "dns lookup failed",
        "connection refused",
        "connection reset",
        "timeout",
        "timed out",
        "handshake failed",
        "handshake failure",
        "tls: bad certificate",
        "certificate verify failed",
        "x509:",
        "authentication failed",
        "no such host",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// 平台串，**Node `process.platform` 口径**（win32 / darwin / linux）。
///
/// 刻意不用 `std::env::consts::OS`（会给出 windows / macos）：备份文件的 `platform` 字段要与 上游 写出的
/// 备份**互通**（跨平台进程规则 sanitize 靠它比对），词汇表必须同源。
fn node_platform() -> &'static str {
    match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    }
}

/// 读文件尾部最多 `max_bytes` 字节；不存在 / 失败返回占位串（**绝不抛**——诊断导出不该因日志读不到而失败）。
/// 上游 `DiagnosticService.readTail`。
fn read_tail(path: &Path, max_bytes: u64, locale: DiagnosticLanguage) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(meta) = std::fs::metadata(path) else {
        return locale
            .pick("(无日志文件)", "(無日誌檔案)", "(no log file)")
            .to_string();
    };
    let size = meta.len();
    let start = size.saturating_sub(max_bytes);
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            return format!(
                "({}: {e})",
                locale.pick("读取失败", "讀取失敗", "Read failed")
            )
        }
    };
    if f.seek(SeekFrom::Start(start)).is_err() {
        return locale
            .pick(
                "(读取失败: seek)",
                "(讀取失敗: seek)",
                "(read failed: seek)",
            )
            .to_string();
    }
    let mut buf = Vec::new();
    if let Err(e) = f.take(max_bytes).read_to_end(&mut buf) {
        return format!(
            "({}: {e})",
            locale.pick("读取失败", "讀取失敗", "Read failed")
        );
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    // 截断导致首行半截 → 丢弃首个不完整行，保持可读。
    let complete_lines = if start > 0 {
        match text.find('\n') {
            Some(i) => text[i + 1..].to_string(),
            None => text,
        }
    } else {
        text
    };
    // legacy/helper 启动日志不一定经过应用 sink；导出边界再净化一次，覆盖历史文件与 helper 腿。
    polaris_stats_engine::redact_log_secrets(&complete_lines)
}

/// 读取 shared writer 的 current + `.1` 两代尾部。不存在仍沿用 [`read_tail`] 的占位口径。
fn read_managed_tail(path: &Path, max_bytes: u64, locale: DiagnosticLanguage) -> String {
    let Ok(buf) = polaris_log_budget::read_rotated_tail(path, max_bytes) else {
        return locale
            .pick("(无日志文件)", "(無日誌檔案)", "(no log file)")
            .to_string();
    };
    polaris_stats_engine::redact_log_secrets(&String::from_utf8_lossy(&buf))
}

/// 组装核日志最近窗口：历史旧文件（只读）+ helper 起核/FATAL + SubscribeLog 受管落盘。
/// 旧日志和启动日志各用至多三分之一，余量留给当前内核的连接记录。
fn read_core_log_tail(dir: &Path, max_bytes: u64, locale: DiagnosticLanguage) -> String {
    let per_source = (max_bytes / 3).max(1);
    let mut sections = Vec::new();
    let legacy = dir.join(LEGACY_SINGBOX_LOG);
    if legacy.exists() {
        sections.push(format!(
            "===== singbox.log [{}] =====\n{}",
            locale.pick("旧版", "舊版", "legacy"),
            read_tail(&legacy, per_source, locale)
        ));
    }
    let startup = dir.join(STARTUP_SINGBOX_LOG);
    if startup.exists() || polaris_log_budget::rotated_path(&startup).exists() {
        sections.push(format!(
            "===== singbox-startup.log[.1] =====\n{}",
            read_managed_tail(&startup, per_source, locale)
        ));
    }
    let managed = dir.join("logs").join(MANAGED_SINGBOX_LOG);
    if managed.exists() || polaris_log_budget::rotated_path(&managed).exists() {
        let used = sections.iter().map(|s| s.len() as u64 + 2).sum::<u64>();
        let live_budget = max_bytes.saturating_sub(used).max(per_source);
        sections.push(format!(
            "===== logs/singbox.log[.1] =====\n{}",
            read_managed_tail(&managed, live_budget, locale)
        ));
    }
    if sections.is_empty() {
        locale
            .pick("(无日志文件)", "(無日誌檔案)", "(no log file)")
            .to_string()
    } else {
        let joined = sections.join("\n\n");
        let max = usize::try_from(max_bytes).unwrap_or(usize::MAX);
        if joined.len() <= max {
            joined
        } else {
            let mut start = joined.len() - max;
            while !joined.is_char_boundary(start) {
                start += 1;
            }
            joined[start..].to_string()
        }
    }
}

/// 当前时刻 ISO 8601（`YYYY-MM-DDTHH:MM:SS.mmmZ`，对齐 JS `new Date().toISOString()`）。
///
/// 复用 stats-engine 既有的 `created_at_to_rfc3339`（无外部 time 依赖的 civil 算法）——
/// 不为一个时间戳新增 `chrono` / `time` 依赖。取不到系统时间（极端时钟异常）→ 空串，不 panic。
fn now_iso8601() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .and_then(polaris_stats_engine::created_at_to_rfc3339)
        .unwrap_or_default()
}

/// 当天日期 `YYYY-MM-DD`（备份 / 报告的默认文件名用）。取 [`now_iso8601`] 的日期段。
fn today_yyyy_mm_dd() -> String {
    let iso = now_iso8601();
    iso.split('T').next().unwrap_or("").to_string()
}

/// 提权助手近期日志（导出专用，仅用户导出时拉取一次）：行首 13 位 epoch 毫秒 + 空格折成 ISO（续行原样），凭据打码同 app 日志。
async fn helper_log_tail(state: &AppRuntime, locale: DiagnosticLanguage) -> String {
    let helper = Arc::clone(&state.helper);
    let text = tokio::task::spawn_blocking(move || helper.recent_logs(locale))
        .await
        .unwrap_or_else(|e| {
            format!(
                "({}: {e})",
                locale.pick(
                    "读取 Polaris 提权助手日志失败",
                    "讀取 Polaris 提權助手日誌失敗",
                    "Could not read Polaris Privileged Helper logs"
                )
            )
        });
    let text: String = text
        .lines()
        .map(|line| {
            match line
                .split_once(' ')
                .filter(|(ms, _)| ms.len() == 13 && ms.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|(ms, rest)| Some((ms.parse::<u128>().ok()?, rest)))
            {
                Some((ms, rest)) => format!("{} {rest}\n", ts_ms_to_iso(ms)),
                None => format!("{line}\n"),
            }
        })
        .collect();
    polaris_stats_engine::redact_log_secrets(&text)
}

/// 上游 `LOGS_CLEAR`：清日志缓冲 —— **两侧一起清**。
///
/// # 为什么不能只清本地环
///
/// 核自己也留着一份日志环（`SubscribeLog` 的 3000 行历史，`daemon/attached_service.go` 的
/// `defaultAttachedLogMaxLines`）。只清本地的话，核日志 relay 一旦重订阅（断线重连 / 重启后再进
/// 日志页），那份历史又整份回来 —— 用户看到的是「清了又自己长回来」。故本命令在清本地环之后，
/// 再对运行核发一次 `ClearLogs`。
///
/// 核没在跑 / 管理 API 连不上 / 调用失败 → **只 debug 一行，不算失败**：本地环已经清了，那是用户
/// 点这颗按钮的主要诉求；核侧那份历史随核退出本就一起没了。为一个 best-effort 的补充动作把整条
/// 命令判失败，只会让「清空日志」在核未运行时红一个没有意义的错。
pub(crate) async fn clear_runtime_logs(state: &AppRuntime) -> Result<u64, String> {
    let boundary = crate::logging::clear().map_err(str::to_owned)?;
    #[cfg(target_os = "ios")]
    if state
        .proxy()
        .ios_observed_read(state.proxy().core_generation())
        .is_some()
    {
        return Ok(boundary);
    }
    if let Some((port, _secret)) = state.proxy().management_endpoint() {
        match state.proxy().current_management_client(port).await {
            Ok(c) => {
                if let Err(e) = c.clear_logs().await {
                    log::debug!("清空核侧日志环失败（本地已清，不阻断）：{e}");
                }
            }
            Err(e) => log::debug!("清空核侧日志环：管理 API 连接失败（本地已清，不阻断）：{e}"),
        }
    }
    Ok(boundary)
}

// ── 核在跑的真实日志级别（`logs:runtimeLevel`）─────────────────────────────────
//
// # 它回答的问题，以及为什么 `config.logLevel` 回答不了
//
// 日志页的级别分段控件显示的是**「我写下的值」**（`useEffectiveConfig().logLevel`）。那个值与
// 核实际在跑的级别有两条已实证的分叉，**都不是渲染端能自己补偿的**：
//
//  1. 隐私锁开启时，生成侧走 `LogLevel::effective(privacy)` 把 info/debug 抬到 warn
//     （`config-engine/src/builder/log.rs`）——核跑 warn，而 UI 一直显示 info，零补偿。
//  2. 配置暂存态下改级别命中 staged 分支即 `return`，**零 IPC 写、零磁盘写**——分段控件已经高亮了
//     新级别，核仍按旧级别记录。
//
// 日志页的徽标用本命令读回核当前的级别。级别与所选值不一致时，结合已保存值区分暂存改动和读回差异；
// 是否需要重启由运行时应用回执判定。
//
// # 为什么读不到时不回落成某个级别
//
// 核未运行时上游 `GetDefaultLogLevel` 必然报错（先 RLock 检查 `serviceStatus.Status ∈
// {STARTING, STARTED}`，否则 `os.ErrInvalid`）。此时若「兜底」成 `config.logLevel`，
// 显示出来的恰恰又是那个「我写下的值」——自证退化成它本要揭穿的那句谎，只是换了个地方说。
// 故一律回 `level: null` + 一个说明为什么读不到的 `reason`。

/// 读不到时的两种理由（`reason` 取值）。UI 据此分别呈现，**不得压成同一句**：
/// 「核没跑」是常态、无需惊动用户；「读不到」是异常，值得让人看见。
pub(crate) const REASON_NOT_RUNNING: &str = "notRunning";
const REASON_UNAVAILABLE: &str = "unavailable";

/// `daemon::LogLevel` → sing-box 配置里那套小写级别名（`panic`/`fatal`/…/`trace`）。
///
/// 走 prost 生成的 `as_str_name()` 再小写，而不是自己手写一张 match 表：手写表会在上游扩枚举时
/// 静默漏项，而 `as_str_name` 由 proto 生成、与 `proto/started_service.proto` 同步演进。
///
/// 注意这**不是** `config-engine::user_config::LogLevel`（五档、严重度升序）；sing-box 侧七档且
/// 序相反，多出的 `panic`/`trace` 本仓生成侧永不写入，但读侧必须能原样说出来。
fn runtime_level_name(level: polaris_singbox_grpc::daemon::LogLevel) -> String {
    level.as_str_name().to_ascii_lowercase()
}

/// Read the Core's effective capture level for Logs and diagnostic export.
pub(crate) async fn read_runtime_log_level(state: &AppRuntime) -> Result<String, &'static str> {
    let (port, _secret) = state
        .proxy()
        .management_endpoint()
        .ok_or(REASON_NOT_RUNNING)?;
    let client = match state.proxy().current_management_client(port).await {
        Ok(c) => c,
        Err(e) => {
            log::debug!("读核日志级别：管理 API 连接失败：{e}");
            return Err(REASON_UNAVAILABLE);
        }
    };
    match client.default_log_level().await {
        Ok(level) => Ok(runtime_level_name(level).to_string()),
        Err(e) => {
            log::debug!("读核日志级别失败（核可能仍在启动）：{e}");
            Err(REASON_UNAVAILABLE)
        }
    }
}

/// Open the shared parent of current logs and desktop legacy log files.
#[cfg(desktop)]
pub(crate) fn open_runtime_log_dir(state: &AppRuntime) -> Result<(), String> {
    let directory = state.config().dir();
    directory
        .metadata()
        .and_then(|_| open::that_detached(directory))
        .map_err(|error| error.to_string())
}

#[cfg(desktop)]
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ActivityLegacyLog {
    path: PathBuf,
    pub(crate) bytes: u64,
    modified: Option<std::time::SystemTime>,
}

#[cfg(desktop)]
impl ActivityLegacyLog {
    fn read_at(path: PathBuf) -> Option<Self> {
        let metadata = std::fs::symlink_metadata(&path).ok()?;
        metadata.file_type().is_file().then(|| Self {
            path,
            bytes: metadata.len(),
            modified: metadata.modified().ok(),
        })
    }

    pub(crate) fn read(owner: &AppRuntime) -> Option<Self> {
        Self::read_at(owner.config().dir().join(LEGACY_SINGBOX_LOG))
    }

    fn still_current(&self) -> bool {
        Self::read_at(self.path.clone()).as_ref() == Some(self)
    }
}

#[cfg(desktop)]
pub(crate) async fn manage_activity_legacy_log(
    source: ActivityLegacyLog,
    archive: bool,
    lang: crate::i18n::Lang,
    permitted: impl Fn() -> bool + Send + 'static,
) -> Result<bool, String> {
    use crate::commands::picked_file::pick_native_file;

    if !permitted() || !source.still_current() {
        return Err("legacy log changed or is no longer authorized".into());
    }
    let destination = if archive {
        let dialog = rfd::FileDialog::new()
            .set_title(t(lang, key::NATIVE_LEGACY_LOG_ARCHIVE_TITLE))
            .add_filter(t(lang, key::NATIVE_LOG_FILE_TYPE), &["log"])
            .add_filter(t(lang, key::NATIVE_ALL_FILES), &["*"]);
        let default_name = format!("polaris-singbox-legacy-{}.log", today_yyyy_mm_dd());
        let Some((target, _)) = pick_native_file(Some(default_name), dialog, ()).await? else {
            return Ok(false);
        };
        let PickedTarget::Path(path) = classify(&target) else {
            return Err("archive destination must be a local path".into());
        };
        Some(path)
    } else {
        None
    };
    tokio::task::spawn_blocking(move || {
        if !permitted() || !source.still_current() {
            return Err("legacy log changed or is no longer authorized".into());
        }
        if let Some(destination) = destination {
            archive_legacy_log_if(&source.path, &destination, || {
                permitted() && source.still_current()
            })
            .map(|_| true)
        } else {
            delete_legacy_log(&source.path).map(|deleted| deleted.is_some())
        }
    })
    .await
    .map_err(|err| format!("legacy log task failed: {err}"))?
}

#[cfg(any(desktop, test))]
fn delete_legacy_log(source: &Path) -> Result<Option<u64>, String> {
    let metadata = match std::fs::symlink_metadata(source) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("legacy log metadata: {e}")),
    };
    if !metadata.file_type().is_file() {
        return Err("legacy log is not a regular file".to_string());
    }
    match std::fs::remove_file(source) {
        Ok(()) => Ok(Some(metadata.len())),
        // 用户可能在二次确认期间已从文件管理器删掉；目标状态已经达成，按幂等成功处理。
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("delete legacy log: {e}")),
    }
}

#[cfg(test)]
fn archive_legacy_log(source: &Path, destination: &Path) -> Result<u64, String> {
    archive_legacy_log_if(source, destination, || true)
}

#[cfg(any(desktop, test))]
fn archive_legacy_log_if(
    source: &Path,
    destination: &Path,
    may_commit: impl FnOnce() -> bool,
) -> Result<u64, String> {
    if source == destination {
        return Err("archive destination must differ from legacy log".to_string());
    }
    if destination.exists() {
        let source_canonical =
            std::fs::canonicalize(source).map_err(|e| format!("resolve legacy log: {e}"))?;
        let destination_canonical = std::fs::canonicalize(destination)
            .map_err(|e| format!("resolve archive destination: {e}"))?;
        if source_canonical == destination_canonical {
            return Err("archive destination must differ from legacy log".to_string());
        }
    }
    let before = std::fs::metadata(source).map_err(|e| format!("legacy log metadata: {e}"))?;
    let before_modified = before.modified().ok();
    let parent = destination
        .parent()
        .ok_or_else(|| "archive destination has no parent directory".to_string())?;
    std::fs::create_dir_all(parent).map_err(|e| format!("create archive directory: {e}"))?;
    let seq = ARCHIVE_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_name = destination.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(format!(".polaris-partial-{}-{seq}", std::process::id()));
    let temporary = parent.join(tmp_name);
    let _ = std::fs::remove_file(&temporary);
    let copied = match std::fs::copy(source, &temporary) {
        Ok(bytes) => bytes,
        Err(e) => {
            let _ = std::fs::remove_file(&temporary);
            return Err(format!("copy legacy log: {e}"));
        }
    };
    let sync_result = std::fs::OpenOptions::new()
        .write(true)
        .open(&temporary)
        .and_then(|file| file.sync_all());
    if let Err(e) = sync_result {
        let _ = std::fs::remove_file(&temporary);
        return Err(format!("sync archived log: {e}"));
    }
    let after = match std::fs::metadata(source) {
        Ok(metadata) => metadata,
        Err(e) => {
            let _ = std::fs::remove_file(&temporary);
            return Err(format!("recheck legacy log: {e}"));
        }
    };
    if copied != before.len()
        || after.len() != before.len()
        || before_modified.is_some_and(|modified| after.modified().ok() != Some(modified))
    {
        let _ = std::fs::remove_file(&temporary);
        return Err("legacy log changed while archiving; source was kept".to_string());
    }
    if !may_commit() {
        let _ = std::fs::remove_file(&temporary);
        return Err("legacy log archive is no longer authorized".into());
    }
    // `std::fs::rename` 在两端均为同目录提交，并按平台语义替换现有普通文件；不要预删 destination，
    // 否则 rename 失败会把用户原先的同名归档一并弄丢。
    if let Err(e) = std::fs::rename(&temporary, destination) {
        let _ = std::fs::remove_file(&temporary);
        return Err(format!("commit archived log: {e}"));
    }
    std::fs::remove_file(source).map_err(|e| {
        format!("archive was saved, but the legacy source could not be removed: {e}")
    })?;
    Ok(copied)
}

fn with_export_memory(mut app_log: String) -> String {
    // A separate reading survives log rotation and a disabled file sink.
    app_log.push('\n');
    app_log.push_str(&crate::logging::memory::sample());
    app_log.push_str(" event=export");
    app_log
}

async fn diagnostic_markdown(
    state: &AppRuntime,
    locale: DiagnosticLanguage,
    version: &str,
) -> Result<String, String> {
    let config = state
        .config()
        .load_full()
        .map_err(|error| error.to_string())?;

    let dir = state.config().dir().to_path_buf();
    let app_log_tail = read_managed_tail(
        &dir.join("logs").join("polaris.log"),
        LOG_TAIL_BYTES,
        locale,
    );
    #[cfg(all(target_os = "android", debug_assertions))]
    let app_log_tail = {
        let native =
            crate::runtime::proxy::android_bridge::collect_debug_diagnostics(locale.language_tag())
                .await
                .unwrap_or_else(|error| {
                    log::warn!("Android diagnostic collection failed: {error}");
                    locale
                        .pick(
                            "(Android 诊断不可用)",
                            "(Android 診斷無法取得)",
                            "(Android diagnostics unavailable)",
                        )
                        .to_owned()
                });
        // 原生日志与已有应用日志走同一份凭据/节点身份脱敏，不能在最终报告外追加原文。
        format!(
            "{app_log_tail}\n\n--- {} ---\n{}",
            locale.pick(
                "Android 调试诊断",
                "Android 偵錯診斷",
                "Android debug diagnostics"
            ),
            polaris_stats_engine::redact::redact_log_secrets(&native)
        )
    };
    let singbox_log_tail = read_core_log_tail(&dir, LOG_TAIL_BYTES, locale);
    let helper_log_tail = helper_log_tail(state, locale).await;

    let status = state.proxy().status();
    let probe_seq = super::ipinfo::current_ipinfo_schedule_seq();
    // 报告里这一格必须是**核实际在跑的级别**，不是盘上写的那个。
    //
    // 直接报 `config.logLevel` 会在两种常见情形下说谎：隐私锁开着时生成侧把 info/debug 抬到了
    // warn（`config-engine/src/builder/log.rs`），配置暂存态下改的级别根本没落盘。收报告的人
    // 据「当前级别 info」去判断「为什么日志里没有 DNS 明细」，会一路推到错的地方 ——
    // 上游 issue #347 的诊断报告上就实际发生过这件事（头部提示与日志内容对不上）。
    let configured_level = config
        .get("logLevel")
        .and_then(Value::as_str)
        .unwrap_or("info")
        .to_string();
    // 核没跑 / 读不到时**不悄悄回落**成配置值冒充实际值，而是如实标注它的来历。
    let (log_level, level_is_runtime) = match read_runtime_log_level(state).await {
        Ok(level) => (level, true),
        Err(_) => (configured_level.clone(), false),
    };
    // 诊断模式抬高应用与内核实时日志的采集级别，内核上报的默认级别继续在报告中单独保留。
    let wants_deeper = log::max_level() < log::LevelFilter::Debug
        && (has_connection_errors(&app_log_tail) || has_connection_errors(&singbox_log_tail));
    let hint = wants_deeper.then(|| {
        // 级别的来历要写进这句话本身：读回来的是事实，回落的是「我写下的值」，
        // 后者恰恰可能就是与实际不符的那个 —— 不标来历，这句提示会把读报告的人带偏。
        let origin = if level_is_runtime {
            locale.pick("内核上报的默认日志级别为 {level}。", "核心回報的預設日誌層級為 {level}。", "The core reports {level} as its default log level. ")
        } else {
            locale.pick("配置中的日志级别为 {level}，实际级别未能核对。", "設定中的日誌層級為 {level}，無法核對實際層級。", "The configured log level is {level}; the effective level could not be verified. ")
        }.replace("{level}", &log_level);
        let hint = locale.pick(
            "实时采集尚未达到 DEBUG，日志中已出现连接或 DNS 错误。可在日志页开启「诊断模式」，复现后再次导出；无需保存配置或重启内核。",
            "即時擷取尚未達 DEBUG，日誌已有連線或 DNS 錯誤。可在日誌頁開啟「診斷模式」，重現後再匯出，不需儲存設定或重新啟動核心。",
            "Live capture is below DEBUG and the logs contain connection or DNS errors. Enable Diagnostic Mode on the Logs page, reproduce the issue, and export again. No configuration save or core restart is needed.",
        );
        format!("{origin}{hint}")
    });

    let mut source = polaris_stats_engine::DiagnosticReportSource {
        generated_at: now_iso8601(),
        app: AppSection {
            polaris_version: version.to_owned(),
            core_version: format!(
                "{}{}",
                locale.pick(
                    "未确认运行版本，随包版本为 ",
                    "未確認執行版本，隨附版本為 ",
                    "Running version unconfirmed, bundled version "
                ),
                state.updater().bundled_core_version()
            ),
            os: format!("{} {}", node_platform(), std::env::consts::ARCH),
        },
        runtime: RuntimeSection {
            proxy_mode: config
                .get("proxyMode")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            proxy_mode_type: config
                .get("proxyModeType")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            proxy_running: status.running,
            started_via_helper: Some(status.started_via_helper),
            node_domain_resolver: config
                .get("dnsConfig")
                .and_then(|d| d.get("nodeDomainResolver"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            log_level,
            // 两轴计数由 ProxyRuntime 持有并喂数（§O1 喂数缺口已接线）：
            // - 慢起轴 last_start_ready_retries：起核就绪门累计（proxy.rs wait_ready）。
            // - 核崩轴 restart_count：读时从 CrashRecoveryMachine 投影（单一真值，不并行记）。
            counters: state.proxy().diagnostic_counters(),
            ..Default::default()
        },
        user_config: config,
        // #57：节点 outbound.server 恒为域名（不烧 IP）→ 无额外预解析 IP 需补脱敏。
        // 若未来引入 resolve-ahead，预解析出的节点 IP 必须从这里传入，否则明文漏进报告。
        extra_addresses: Vec::new(),
        app_log_tail: with_export_memory(app_log_tail),
        singbox_log_tail,
        helper_log_tail,
        hint,
        ..Default::default()
    };
    if let Err(reason) = state.proxy().diagnostic_runtime(&mut source).await {
        // An old file can still identify nodes in the log. Never print its contents.
        source.runtime_omission = Some(reason);
        source.singbox_config = std::fs::File::open(state.proxy().runtime_config_path())
            .ok()
            .and_then(|file| serde_json::from_reader(std::io::BufReader::new(file)).ok())
            .unwrap_or_default();
    }
    // App 的历史采样独立于 Core 管理回执。iOS 重附只有只读观察权，也能保留同代探测。
    if state.proxy().core_generation() == status.main_generation {
        let observed = state.proxy().ios_measurement_display_context();
        source.exit_probe = super::ipinfo::diagnostic_exit_probe(
            probe_seq,
            observed.as_ref().map(|(_, epoch, ..)| epoch.as_str()),
        );
    }
    Ok(polaris_stats_engine::assemble_diagnostic_report_in(
        &source, locale,
    ))
}

async fn logs_markdown(state: &AppRuntime, locale: DiagnosticLanguage) -> String {
    let dir = state.config().dir().to_path_buf();
    let app_log = read_managed_tail(
        &dir.join("logs").join("polaris.log"),
        LOG_TAIL_BYTES,
        locale,
    );
    let singbox_log = read_core_log_tail(&dir, LOG_TAIL_BYTES, locale);
    let helper_log = helper_log_tail(state, locale).await;

    // 节点身份打码：日志原文含节点域名/IP/节点名 —— 与诊断报告共用同一套标识符收集 + 替换，不另写一份。
    let ids = match state.config().load_full() {
        Ok(cfg) => collect_node_identifiers(&cfg, &[]),
        Err(_) => Vec::new(),
    };
    let title = locale.pick(
        "# Polaris 日志导出",
        "# Polaris 日誌匯出",
        "# Polaris Log Export",
    );
    let warning = locale.pick(
        "> 纯日志（不含配置与版本号）。**认证凭据与节点身份已打码**。要附到公开 issue 请改用「诊断报告」导出。",
        "> 僅含日誌（無設定與版本號）。**驗證憑證與節點身分已遮罩**。如需附在公開 issue，請改用「診斷報告」。",
        "> Logs only (no configuration or version details). **Credentials and node identities are masked**. Use a diagnostic report for a public issue.",
    );
    let generated = locale.pick("生成时间：", "產生時間：", "Generated at: ");
    let mut body = format!("{title}\n\n{warning}\n\n{generated}{}\n", now_iso8601());
    for (name, raw) in [
        ("app.log", app_log),
        ("sing-box logs", singbox_log),
        (
            locale.pick(
                "Polaris 提权助手日志",
                "Polaris 提權助手日誌",
                "Polaris Privileged Helper logs",
            ),
            helper_log,
        ),
    ] {
        let recent = locale.pick("（近期）", "（近期）", " (recent)");
        let content = if raw.is_empty() { locale.empty() } else { &raw };
        body.push_str(&format!("\n## {name}{recent}\n\n```text\n{content}\n```\n"));
    }
    polaris_stats_engine::redact::redact_identifiers(&body, &ids)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ActivityLogExportKind {
    Logs,
    Diagnostic,
}

/// This object carries only the already-redacted document. A picker may
/// settle later, so the originating privacy scope also travels with it.
pub(crate) struct PreparedActivityLogExport {
    #[cfg(desktop)]
    pub(crate) title: String,
    pub(crate) file_name: String,
    markdown: String,
    privacy: crate::logging::ui_lease::LogPrivacyStamp,
}

pub(crate) async fn prepare_activity_log_export(
    owner: &AppRuntime,
    kind: ActivityLogExportKind,
) -> Result<PreparedActivityLogExport, String> {
    let privacy = unlocked_ui_stamp().ok_or("LOG_VIEW_LOCKED")?;
    let lang = crate::i18n::runtime_lang(Some(owner));
    let locale = report_language(lang);
    let (prefix, markdown) = match kind {
        ActivityLogExportKind::Logs => ("polaris-logs", logs_markdown(owner, locale).await),
        ActivityLogExportKind::Diagnostic => (
            "polaris-diagnostic",
            diagnostic_markdown(owner, locale, env!("CARGO_PKG_VERSION")).await?,
        ),
    };
    if unlocked_ui_stamp() != Some(privacy) {
        return Err("LOG_VIEW_LOCKED".into());
    }
    Ok(PreparedActivityLogExport {
        #[cfg(desktop)]
        title: t(
            lang,
            match kind {
                ActivityLogExportKind::Logs => key::NATIVE_LOGS_EXPORT_TITLE,
                ActivityLogExportKind::Diagnostic => key::NATIVE_DIAGNOSTIC_EXPORT_TITLE,
            },
        ),
        file_name: format!("{prefix}-{}.md", today_yyyy_mm_dd()),
        markdown,
        privacy,
    })
}

#[cfg(all(target_os = "android", debug_assertions))]
impl PreparedActivityLogExport {
    pub(crate) async fn share_debug_report(self) -> Result<(), String> {
        if unlocked_ui_stamp() != Some(self.privacy) {
            return Err("LOG_VIEW_LOCKED".into());
        }
        crate::runtime::proxy::android_bridge::share_debug_report(self.markdown).await
    }
}

pub(crate) fn finish_activity_log_export(
    gateway: &dyn FileGateway,
    target: Option<FilePath>,
    prepared: PreparedActivityLogExport,
) -> Result<Option<String>, String> {
    if target.is_some() && unlocked_ui_stamp() != Some(prepared.privacy) {
        return Err("LOG_VIEW_LOCKED".into());
    }
    write_activity_export(gateway, target, &prepared.markdown)
}

fn write_activity_export(
    gateway: &dyn FileGateway,
    target: Option<FilePath>,
    markdown: &str,
) -> Result<Option<String>, String> {
    let Some(target) = target else {
        return Ok(None);
    };
    write_picked(gateway, &target, markdown.as_bytes()).map_err(|error| error.to_string())?;
    Ok(Some(display_of(&target)))
}

#[cfg(test)]
mod tests;
