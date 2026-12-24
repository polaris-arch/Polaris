//! File I/O for native destinations selected by the user.
//!
//! Desktop pickers return filesystem paths. Android's Storage Access Framework
//! returns a URI that the active Activity opens through its ContentResolver.
//! UIKit coordinates access to security-scoped documents and stages copies in
//! the app sandbox before Rust opens a path. A URL always stays in the gateway
//! branch, even when it also describes a convertible local path.

use std::convert::Infallible;
use std::io::Write as _;
use std::path::PathBuf;
use std::str::FromStr;

use reqwest::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilePath {
    Path(PathBuf),
    Url(Url),
}

impl FilePath {
    fn parse_wire(raw: &str) -> Self {
        match Url::parse(raw) {
            // A single letter denotes a Windows drive in a native picker result.
            Ok(url) if url.scheme().len() != 1 => Self::Url(url),
            _ => Self::Path(raw.into()),
        }
    }

    #[cfg(test)]
    pub(crate) fn into_path(self) -> Result<PathBuf, ()> {
        match self {
            Self::Path(path) => Ok(path),
            Self::Url(url) => url.to_file_path(),
        }
    }
}

impl FromStr for FilePath {
    type Err = Infallible;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Ok(Self::parse_wire(raw))
    }
}

impl<'de> serde::Deserialize<'de> for FilePath {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <String as serde::Deserialize>::deserialize(deserializer)?;
        Ok(Self::parse_wire(&raw))
    }
}

impl std::fmt::Display for FilePath {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Path(path) => path.display().fmt(out),
            Self::Url(url) => url.fmt(out),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileAccess {
    Read,
    Overwrite,
}

pub trait FileGateway {
    fn open(&self, target: &FilePath, access: FileAccess) -> std::io::Result<std::fs::File>;

    /// The separate streaming writer lets tests inject partial writes by a provider.
    #[cfg(any(target_os = "android", test))]
    fn open_for_write(&self, target: &FilePath) -> std::io::Result<Box<dyn std::io::Write>> {
        Ok(Box::new(self.open(target, FileAccess::Overwrite)?))
    }
}

/// A path is used directly. URI capabilities are passed to the platform gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickedTarget {
    Path(PathBuf),
    Uri(FilePath),
}

pub fn classify(target: &FilePath) -> PickedTarget {
    match target {
        FilePath::Path(path) => PickedTarget::Path(path.clone()),
        FilePath::Url(_) => PickedTarget::Uri(target.clone()),
    }
}

/// Display a local path or the preserved URI.
pub fn display_of(target: &FilePath) -> String {
    match classify(target) {
        PickedTarget::Path(path) => path.to_string_lossy().into_owned(),
        PickedTarget::Uri(uri) => uri.to_string(),
    }
}

/// 把 `bytes` 写进用户选中的目标。
pub fn write_picked(
    gateway: &dyn FileGateway,
    target: &FilePath,
    bytes: &[u8],
) -> std::io::Result<()> {
    match classify(target) {
        // 桌面原路：与改动前逐字相同的一次 `std::fs::write`。
        PickedTarget::Path(path) => std::fs::write(path, bytes),
        PickedTarget::Uri(uri) => {
            let mut file = gateway.open(&uri, FileAccess::Overwrite)?;
            // 这里**刻意不再 `flush()`**（本批第一版有，注释还写成「显式落盘一次」——那是假的）：
            // `std::fs::File` 不做用户态缓冲，它的 `Write::flush` 在 Unix / Windows 上是**空操作**
            // （std 文档原话：“Since a File structure doesn't contain any buffers, this function is
            // currently a no-op”）；本机 strace 实测 `write_all` 之后到进程下一次输出之间零系统调用。
            // 留着那行只会让下一个读者以为耐久性已经处理过了。
            //
            // 也刻意**不**换成 `sync_all()`：SAF 的 fd 在云盘类 DocumentsProvider 上是
            // `openPipeHelper` 造的管道，对管道 `fsync` 返回 `EINVAL` —— 那会把一次**写成功**的
            // 导出报成失败。真正的交付点是 fd 关闭（`File` drop）时把它交还 provider。
            file.write_all(bytes)
        }
    }
}

/// [`stream_into_picked`] 的失败：**连同失败前已经灌进目标的字节数**一起交回。
///
/// 只回一个 `io::Error` 会把「目标上现在留着多少字节」这件事丢掉，而在没有 rename 的 URI 支上，
/// 那正是调用方唯一能如实告诉用户的东西（目标上留下的是半截，半截有多长）。
#[derive(Debug)]
#[cfg(any(target_os = "android", test))]
pub struct StreamIntoPickedError {
    /// 失败前目标 fd 已经**接收**的字节数（`write` 返回 `Ok(n)` 的累计），不是源里读出的字节数。
    /// 打开目标就失败时为 0。
    pub written: u64,
    pub error: std::io::Error,
}

#[cfg(any(target_os = "android", test))]
impl std::fmt::Display for StreamIntoPickedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (after {} bytes written)", self.error, self.written)
    }
}

/// 给目标写者记账：累计 `write` 真正接收的字节数。
///
/// `std::io::copy` 失败时只交回错误、不交回已拷字节数，故计数必须挂在**目标那一侧** ——
/// 挂在源那一侧数的是「读出来了多少」，读出来的一块可能只写进去一半。
#[cfg(any(target_os = "android", test))]
struct CountingWriter<'a> {
    inner: &'a mut dyn std::io::Write,
    written: u64,
}

#[cfg(any(target_os = "android", test))]
impl std::io::Write for CountingWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// `source` → `dst` 流式拷贝，失败时带回已被 `dst` 接收的字节数。
#[cfg(any(target_os = "android", test))]
fn copy_counted(
    source: &mut dyn std::io::Read,
    dst: &mut dyn std::io::Write,
) -> Result<u64, StreamIntoPickedError> {
    let mut counting = CountingWriter {
        inner: dst,
        written: 0,
    };
    match std::io::copy(source, &mut counting) {
        Ok(_) => Ok(counting.written),
        Err(error) => Err(StreamIntoPickedError {
            written: counting.written,
            error,
        }),
    }
}

/// 把 `source` 里的字节**流式**灌进用户选中的目标，返回写出的字节数。
///
/// # 为什么不用 [`write_picked`]
///
/// 那一支吃 `&[u8]`：备份 JSON 与日志归档都是一次性攒在内存里的整块文本，那个形态是对的。
/// Taildrop 取件不是 —— 收件箱里躺着的可能是几个 GB 的文件，把它整份读进内存再交出去，
/// 峰值内存就等于文件大小，在手机上是一次必然的 OOM。
///
/// 两侧都用 [`std::io::copy`]（64 KiB 缓冲）：
///  · 路径侧：一次 `File::create` + copy —— 与 [`write_picked`] 的桌面支同语义，只是不吞内存；
///  · URI 侧：经网关拿写者（[`FileGateway::open_for_write`]）再 copy，同样**不** `flush()` /
///    `sync_all()`（理由逐字见 [`write_picked`]：`std::fs::File` 无用户态缓冲，而 SAF 的管道 fd
///    对 `fsync` 返 `EINVAL`，会把一次写成功报成失败）。真正的交付点是 fd 关闭时把它交还 provider。
///
/// 返回的字节数（成功与失败两侧）一律是**目标接收的**字节数（见 [`StreamIntoPickedError::written`]）。
///
/// ⚠️ **这条腿不提供「要么没有、要么完整」**：`copy` 中途失败会在目标上留下半截。
/// 需要那条保证的调用方要自己在**本机**侧先落一个完整的临时文件，再拿它喂本函数
/// Android Taildrop 先完整写进私有暂存文件，随后才拷到 SAF 目标。
#[cfg(any(target_os = "android", test))]
pub fn stream_into_picked(
    gateway: &dyn FileGateway,
    target: &FilePath,
    source: &mut dyn std::io::Read,
) -> Result<u64, StreamIntoPickedError> {
    let opened = |error| StreamIntoPickedError { written: 0, error };
    match classify(target) {
        PickedTarget::Path(path) => {
            let mut file = std::fs::File::create(path).map_err(opened)?;
            copy_counted(source, &mut file)
        }
        PickedTarget::Uri(uri) => {
            let mut writer = gateway.open_for_write(&uri).map_err(opened)?;
            copy_counted(source, &mut *writer)
        }
    }
}

/// 打开用户选中的目标供**流式**读取，最多再多读一个字节用于判超限。
///
/// 给 `subscription::local_import_pick_file` 用：它有 10MB 上限、有超时，且明确不肯
/// 相信 `metadata().len()`（元数据会与写者赛跑）。故这里只交句柄，读多少由调用方定。
pub fn open_picked_for_read(
    gateway: &dyn FileGateway,
    target: &FilePath,
) -> std::io::Result<std::fs::File> {
    match classify(target) {
        // 桌面原路：与改动前的 `tokio::fs::File::open` 打开的是同一个东西
        //（调用方随后 `tokio::fs::File::from_std` 包回去，异步读腿一字未改）。
        PickedTarget::Path(path) => std::fs::File::open(path),
        PickedTarget::Uri(uri) => gateway.open(&uri, FileAccess::Read),
    }
}

/// 目标的展示名（basename）。
///
/// 路径侧取文件名 —— 与改动前逐字相同。URI 侧取路径段的最后一节：SAF 的 document id
/// 常常不是人可读的文件名（`…/document/msf%3A42` 这种），故这个值**只当展示用**，
/// 取不到就空串，绝不拿它去拼路径、也不做百分号解码（那需要一个本仓没有的依赖，
/// 而多解一层只会把 `%3A` 变成 `:`，读起来并不更像文件名）。
#[cfg(any(target_os = "android", test))]
pub fn file_name_of(target: &FilePath) -> String {
    match classify(target) {
        PickedTarget::Path(path) => path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        PickedTarget::Uri(FilePath::Url(url)) => url
            .path_segments()
            .and_then(|mut segments| segments.rfind(|segment| !segment.is_empty()))
            .unwrap_or_default()
            .to_owned(),
        // `classify` 判成 URI 的 `Path` 变体**按构造不存在**（它只把 `FilePath::Url` 判成 URI），
        // 这一臂只是把 match 补穷尽，不是一条真实路径。
        PickedTarget::Uri(FilePath::Path(path)) => path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
    }
}

// The shared recording gateway also drives the backup, logs, and Taildrop tests.
#[cfg(test)]
pub(crate) mod tests;

/// Native desktop and staged iOS transfers use local paths. Only the
/// Android document provider needs to open a granted URI here.
struct NativePickedFiles {
    write: bool,
}

impl FileGateway for NativePickedFiles {
    fn open(&self, target: &FilePath, access: FileAccess) -> std::io::Result<std::fs::File> {
        let write = access == FileAccess::Overwrite;
        if write != self.write {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "document access does not match the selected operation",
            ));
        }
        #[cfg(target_os = "android")]
        return crate::android_ui::open_backup_content(target, write);

        #[cfg(not(target_os = "android"))]
        {
            let _ = target;
            Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "document picker requires a local path",
            ))
        }
    }
}

#[cfg(any(target_os = "android", test))]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AndroidPickedDocument {
    file: Option<FilePath>,
    display_name: Option<String>,
}

/// Keep picker cancellation distinct from a rejected, malformed, or undelivered response.
#[cfg(any(target_os = "android", test))]
pub(crate) fn finish_android_picker<J, E>(
    result: Result<Result<AndroidPickedDocument, E>, J>,
    failure: &'static str,
) -> Result<Option<(FilePath, Option<String>)>, &'static str> {
    let picked = result.map_err(|_| failure)?.map_err(|_| failure)?;
    Ok(picked.file.map(|file| (file, picked.display_name)))
}

/// Lean native picker: a missing successful value is a user cancellation;
/// transport/provider failures stay errors. Keep the request owner through the
/// picker reply even if the caller has stopped awaiting it.
#[cfg(any(desktop, target_os = "android"))]
pub(crate) async fn pick_native_file(
    default_name: Option<String>,
    #[cfg(desktop)] dialog: rfd::FileDialog,
    retain: impl Send + 'static,
) -> Result<Option<(FilePath, Option<String>)>, &'static str> {
    let failure = if default_name.is_some() {
        "writeFailed"
    } else {
        "readFailed"
    };

    #[cfg(target_os = "android")]
    return finish_android_picker(
        tokio::spawn(async move {
            let _retain = retain;
            crate::android_ui::pick_backup_file(default_name.as_deref()).await
        })
        .await,
        failure,
    );

    #[cfg(desktop)]
    tokio::task::spawn_blocking(move || {
        let _retain = retain;
        let path = match default_name {
            Some(name) => dialog.set_file_name(name).save_file(),
            None => dialog.pick_file(),
        };
        path.map(|path| (FilePath::Path(path), None))
    })
    .await
    .map_err(|_| failure)
}

pub(crate) async fn with_native_picked_gateway_blocking<T, F>(
    picked: Option<FilePath>,
    write: bool,
    work: F,
) -> Result<T, tokio::task::JoinError>
where
    T: Send + 'static,
    F: FnOnce(&dyn FileGateway, Option<FilePath>) -> T + Send + 'static,
{
    tokio::task::spawn_blocking(move || work(&NativePickedFiles { write }, picked)).await
}

/// The app writes inside its sandbox. UIKit performs a coordinated copy, so
/// callers only get the selected name once Files confirms the copy.
#[cfg(target_os = "ios")]
pub(crate) async fn export_ios_document<F>(
    attachment: u64,
    name: String,
    write: F,
) -> Result<Option<String>, String>
where
    F: FnOnce(&dyn FileGateway, Option<FilePath>) -> Result<Option<String>, String>
        + Send
        + 'static,
{
    let directory = tempfile::Builder::new()
        .prefix("polaris-export-")
        .tempdir()
        .map_err(|_| "writeFailed")?;
    let path = directory.path().join(&name);
    let stored =
        with_native_picked_gateway_blocking(Some(FilePath::Path(path.clone())), true, write)
            .await
            .map_err(|_| "writeFailed")??;
    if stored.is_none() {
        return Ok(None);
    }
    crate::slint_ios::export_document(attachment, &path)
        .await
        .map(|completed| completed.then_some(name))
}
