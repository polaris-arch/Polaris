//! Shared Taildrop inbox, send tasks, and staged file storage.
//!
//! The inbox is read on demand. The existing Tailscale status relay delivers
//! unread, pending, and active receive counts.

use std::future::Future;

use polaris_singbox_grpc::{
    SingBoxApiClient, TaildropDownload, TaildropOutgoingFile, TaildropSendInput,
    TaildropSendOutput, TaildropSendUpdate,
};
use serde::Serialize;
use tokio::io::AsyncReadExt;

#[cfg(not(target_os = "ios"))]
use crate::commands::picked_file::{classify, PickedTarget};
#[cfg(any(target_os = "android", test))]
use crate::commands::picked_file::{file_name_of, open_picked_for_read, stream_into_picked};
use crate::response::ApiResponse;
use crate::runtime::taildrop::{
    TaildropRuntime, TaildropTaskEventSink, TaildropTaskScope, TaildropTaskSnapshot,
    TaildropTaskStartError, MAX_TAILDROP_FILES_PER_TASK,
};
use crate::runtime::AppRuntime;

pub(crate) mod native;

/// 核没在跑，或该节点不在运行核吃进去的那份配置里（刚加未重启 / 已删）。
const ERR_UNAVAILABLE: &str = "TAILDROP_ENDPOINT_UNAVAILABLE";
/// 连管理 API 失败（核刚起还没 bind / 端口被占）。
const ERR_API: &str = "TAILDROP_API_UNREACHABLE";
/// RPC 本身失败（核拒绝 / 超时 / 文件已不在）。
const ERR_CALL: &str = "TAILDROP_CALL_FAILED";
/// 落盘失败（目标路径不可写 / 空间不足）。
const ERR_WRITE: &str = "TAILDROP_WRITE_FAILED";
/// 待读取的本地文件打不开、读取失败或发送期间大小变化。
const ERR_READ: &str = "TAILDROP_READ_FAILED";
/// 同时发送任务已到资源上限。
const ERR_BUSY: &str = "TAILDROP_BUSY";
/// 一次选择的文件数超过有界任务快照上限。
const ERR_TOO_MANY_FILES: &str = "TAILDROP_TOO_MANY_FILES";
/// 取消时 taskId 已被有界终态缓存驱逐，或从未存在。
const ERR_TASK_NOT_FOUND: &str = "TAILDROP_TASK_NOT_FOUND";

/// 单个请求块。64 KiB 足以摊平 IPC/HTTP2 帧开销，又不会让取消/背压响应粗到以 MiB 为单位。
const SEND_CHUNK_SIZE: usize = 64 * 1024;

/// 收件箱里已落盘、等待处理的一个文件（前端 `contracts/taildrop.ts` 镜像）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaildropFile {
    pub name: String,
    pub size: i64,
    pub sender_name: String,
    /// Unix 秒。前端负责按本地时区与语言格式化 —— Rust 侧不产生任何面向用户的时间文案。
    pub modified_at: i64,
}

/// 正在接收中的一个文件。`sender_id` + `name` 是取消操作的定位键（缺一不可：
/// 两个发件人可以同时发同名文件）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaildropReceiving {
    pub name: String,
    pub size: i64,
    pub received_bytes: i64,
    #[serde(rename = "senderID")]
    pub sender_id: String,
    pub sender_name: String,
}

/// 一次收件箱快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TaildropInbox {
    pub files: Vec<TaildropFile>,
    pub receiving: Vec<TaildropReceiving>,
}

async fn inbox_on(client: &SingBoxApiClient, tag: String) -> ApiResponse<TaildropInbox> {
    match client.first_taildrop_inbox_snapshot(tag).await {
        Ok(inbox) => ApiResponse::ok(TaildropInbox {
            files: inbox
                .files
                .into_iter()
                .map(|f| TaildropFile {
                    name: f.name,
                    size: f.size,
                    sender_name: f.sender_name,
                    modified_at: f.modified_at,
                })
                .collect(),
            receiving: inbox
                .receiving
                .into_iter()
                .map(|r| TaildropReceiving {
                    name: r.name,
                    size: r.size,
                    received_bytes: r.received_bytes,
                    sender_id: r.sender_id,
                    sender_name: r.sender_name,
                })
                .collect(),
        }),
        Err(e) => {
            ApiResponse::err_with_code(format!("SubscribeTaildropInbox failed: {e}"), ERR_CALL)
        }
    }
}

pub(crate) struct SelectedFile {
    file: tokio::fs::File,
    name: String,
    size: u64,
}

pub(crate) type SendFailure = (String, &'static str);

pub(crate) trait SendInput: Send {
    fn chunk(&mut self, bytes: Vec<u8>) -> impl Future<Output = Result<(), SendFailure>> + Send;
    fn file_done(&mut self) -> impl Future<Output = Result<(), SendFailure>> + Send;
}

impl SendInput for TaildropSendInput {
    async fn chunk(&mut self, bytes: Vec<u8>) -> Result<(), SendFailure> {
        self.send_chunk(bytes).await.map_err(|error| {
            (
                format!("SendTaildropFiles request failed: {error}"),
                ERR_CALL,
            )
        })
    }

    async fn file_done(&mut self) -> Result<(), SendFailure> {
        self.finish_file().await.map_err(|error| {
            (
                format!("SendTaildropFiles request failed: {error}"),
                ERR_CALL,
            )
        })
    }
}

pub(crate) trait SendOutput: Send {
    fn update(
        &mut self,
    ) -> impl Future<Output = Result<Option<TaildropSendUpdate>, SendFailure>> + Send;
}

impl SendOutput for TaildropSendOutput {
    async fn update(&mut self) -> Result<Option<TaildropSendUpdate>, SendFailure> {
        self.next_update().await.map_err(|error| {
            (
                format!("SendTaildropFiles response failed: {error}"),
                ERR_CALL,
            )
        })
    }
}

/// Taildrop 诊断只保留用户已经会在任务清单里看到的文件名，不记录完整本地目录。
#[cfg(any(desktop, target_os = "ios", test))]
fn selected_file_label(path: &std::path::Path) -> String {
    path.file_name()
        .filter(|name| !name.is_empty())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "<selected-file>".to_owned())
}

#[cfg(any(desktop, target_os = "ios", test))]
async fn open_selected_files(
    paths: Vec<std::path::PathBuf>,
) -> Result<Vec<SelectedFile>, SendFailure> {
    open_selected_files_with(&paths, tokio::fs::OpenOptions::new().read(true)).await
}

#[cfg(any(desktop, target_os = "ios", test))]
async fn open_selected_files_with(
    paths: &[std::path::PathBuf],
    options: &tokio::fs::OpenOptions,
) -> Result<Vec<SelectedFile>, SendFailure> {
    let mut selected = Vec::with_capacity(paths.len());
    for path in paths {
        let label = selected_file_label(path);
        let file = options.open(path).await.map_err(|e| {
            (
                format!("open selected file {label:?} failed: {e}"),
                ERR_READ,
            )
        })?;
        let metadata = file.metadata().await.map_err(|e| {
            (
                format!("stat selected file {label:?} failed: {e}"),
                ERR_READ,
            )
        })?;
        if !metadata.is_file() {
            return Err((
                format!("selected item {label:?} is not a regular file"),
                ERR_READ,
            ));
        }
        let name = path
            .file_name()
            .filter(|name| !name.is_empty())
            .map(|name| name.to_string_lossy().into_owned())
            .ok_or_else(|| (format!("{} has no file name", path.display()), ERR_READ))?;
        if metadata.len() > i64::MAX as u64 {
            return Err((
                format!("selected file {label:?} is too large for Taildrop"),
                ERR_READ,
            ));
        }
        selected.push(SelectedFile {
            file,
            name,
            size: metadata.len(),
        });
    }
    Ok(selected)
}

/// Open a picker-authorized document with a known size. The display name is
/// provided by the native picker. A provider without a name falls back to the
/// URI leaf. Pipes cannot supply a length for the Taildrop declaration.
#[cfg(any(target_os = "android", test))]
fn open_document_for_send(
    gateway: &dyn crate::commands::picked_file::FileGateway,
    uri: &crate::commands::picked_file::FilePath,
    display_name: Option<&str>,
) -> Result<SelectedFile, SendFailure> {
    let label = display_name
        .and_then(native::document_leaf)
        .map(str::to_owned)
        .unwrap_or_else(|| file_name_of(uri));
    let opened = open_picked_for_read(gateway, uri).map_err(|e| {
        (
            format!("open selected document {label:?} failed: {e}"),
            ERR_READ,
        )
    })?;
    let metadata = opened.metadata().map_err(|e| {
        (
            format!("stat selected document {label:?} failed: {e}"),
            ERR_READ,
        )
    })?;
    // 射程边界 2：管道 / 非 regular file 给不出确定长度，而协议要先声明它。
    if !metadata.is_file() {
        return Err((
            format!(
                "selected document {label:?} has no fixed length (not a regular file) \
                 — Taildrop must declare each file's size up front"
            ),
            ERR_READ,
        ));
    }
    if metadata.len() > i64::MAX as u64 {
        return Err((
            format!("selected document {label:?} is too large for Taildrop"),
            ERR_READ,
        ));
    }
    // 射程边界 1：名字退化成 URI 末节。空串会让对端落一个无名文件 ⇒ 兜一个占位。
    let name = if label.is_empty() {
        "taildrop-file".to_owned()
    } else {
        label
    };
    Ok(SelectedFile {
        file: tokio::fs::File::from_std(opened),
        name,
        size: metadata.len(),
    })
}

async fn write_taildrop_input(
    mut input: impl SendInput,
    files: Vec<SelectedFile>,
) -> Result<u64, SendFailure> {
    let mut total = 0u64;
    let mut buffer = vec![0u8; SEND_CHUNK_SIZE];
    for mut selected in files {
        let mut file_bytes = 0u64;
        loop {
            let read = selected.file.read(&mut buffer).await.map_err(|e| {
                (
                    format!(
                        "read {} failed after {file_bytes} bytes: {e}",
                        selected.name
                    ),
                    ERR_READ,
                )
            })?;
            if read == 0 {
                break;
            }
            input.chunk(buffer[..read].to_vec()).await?;
            file_bytes = file_bytes.saturating_add(read as u64);
        }
        // Start 帧先声明了长度；发送途中被别的进程改短/改长时继续提交会让核把下一文件的边界读错。
        if file_bytes != selected.size {
            return Err((
                format!(
                    "{} changed size while sending: declared {}, read {file_bytes}",
                    selected.name, selected.size
                ),
                ERR_READ,
            ));
        }
        input.file_done().await?;
        total = total.saturating_add(file_bytes);
    }
    // input 在返回时 drop，关闭请求流；这是服务端完成本次 RPC 的终止信号。
    Ok(total)
}

async fn drain_taildrop_output(
    mut output: impl SendOutput,
    runtime: &std::sync::Weak<TaildropRuntime>,
    task_id: &str,
    sink: &impl TaildropTaskEventSink,
) -> Result<(), SendFailure> {
    while let Some(update) = output.update().await? {
        let Some(runtime) = runtime.upgrade() else {
            return Ok(());
        };
        match update {
            TaildropSendUpdate::Progress {
                file_index,
                sent_bytes,
                file_completed,
            } => runtime.record_progress(task_id, file_index, sent_bytes, file_completed, sink),
            TaildropSendUpdate::ReceivedBytes(bytes) => {
                runtime.record_acknowledged(task_id, bytes, sink);
            }
        }
    }
    Ok(())
}

async fn perform_managed_send<I: SendInput, O: SendOutput>(
    open: impl Future<Output = Result<(I, O), SendFailure>>,
    files: Vec<SelectedFile>,
    runtime: &std::sync::Weak<TaildropRuntime>,
    task_id: &str,
    sink: &impl TaildropTaskEventSink,
) -> Result<(), SendFailure> {
    let (input, output) = open.await?;
    if let Some(runtime) = runtime.upgrade() {
        runtime.mark_sending(task_id, sink);
    } else {
        return Ok(());
    }

    let send = write_taildrop_input(input, files);
    let receive = drain_taildrop_output(output, runtime, task_id, sink);
    tokio::pin!(send);
    tokio::pin!(receive);

    // 双向流必须并发驱动。任一半先失败就 drop 另一半，取消核侧 RPC；正常先完成的一半等待另一半收尾。
    tokio::select! {
        sent = &mut send => match sent {
            Ok(_) => receive.await,
            Err(error) => Err(error),
        },
        received = &mut receive => match received {
            Ok(()) => send.await.map(drop),
            Err(error) => Err(error),
        },
    }
}

async fn cancellation_requested(cancel: &mut tokio::sync::watch::Receiver<bool>) {
    if *cancel.borrow() {
        return;
    }
    loop {
        // sender 被 AppRuntime Drop 一并释放，也等价于 owner 要求退出。
        if cancel.changed().await.is_err() || *cancel.borrow() {
            return;
        }
    }
}

async fn run_managed_send<I: SendInput, O: SendOutput>(
    open: impl Future<Output = Result<(I, O), SendFailure>>,
    files: Vec<SelectedFile>,
    runtime: std::sync::Weak<TaildropRuntime>,
    task_id: String,
    mut cancel: tokio::sync::watch::Receiver<bool>,
    mut owner_visible: Option<tokio::sync::watch::Receiver<bool>>,
    sink: impl TaildropTaskEventSink,
) {
    let transfer = perform_managed_send(open, files, &runtime, &task_id, &sink);
    let closed = async {
        if let Some(visible) = owner_visible.as_mut() {
            let _ = visible.wait_for(|visible| !*visible).await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    tokio::pin!(transfer);
    let outcome = tokio::select! {
        biased;
        () = cancellation_requested(&mut cancel) => None,
        () = closed => None,
        result = &mut transfer => Some(result),
    };

    let Some(runtime) = runtime.upgrade() else {
        return;
    };
    match outcome {
        None => runtime.canceled(&task_id, &sink),
        Some(Ok(())) => runtime.complete(&task_id, &sink),
        Some(Err((message, code))) => {
            log::warn!("Taildrop send task {task_id} failed [{code}]: {message}");
            runtime.fail(&task_id, code, &sink);
        }
    }
}

/// Taildrop 发件结果。`canceled=true` 仅表示用户关闭了原生文件选择框，不是失败。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TaildropSendResult {
    pub canceled: bool,
    pub file_count: usize,
    /// 声明总字节（任务此刻只是已受理，不代表已经传完）。
    pub bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

fn start_selected_send(
    state: &AppRuntime,
    server_id: String,
    peer_stable_id: String,
    files: Vec<SelectedFile>,
    client: SingBoxApiClient,
    endpoint_tag: String,
    sink: impl TaildropTaskEventSink + 'static,
) -> ApiResponse<TaildropSendResult> {
    start_scoped_send(
        state,
        SendTarget {
            scope: TaildropTaskScope::Local,
            server_id,
            peer_stable_id,
        },
        files,
        move |peer, declarations| async move {
            client
                .start_taildrop_send(endpoint_tag, peer, declarations)
                .await
                .map(|session| session.into_parts())
                .map_err(|error| (format!("SendTaildropFiles failed: {error}"), ERR_CALL))
        },
        None,
        sink,
    )
}

pub(crate) struct SendTarget {
    pub(crate) scope: TaildropTaskScope,
    pub(crate) server_id: String,
    pub(crate) peer_stable_id: String,
}

pub(crate) fn start_scoped_send<I, O, F>(
    state: &AppRuntime,
    target: SendTarget,
    files: Vec<SelectedFile>,
    connect: impl FnOnce(String, Vec<TaildropOutgoingFile>) -> F,
    owner_visible: Option<tokio::sync::watch::Receiver<bool>>,
    sink: impl TaildropTaskEventSink + 'static,
) -> ApiResponse<TaildropSendResult>
where
    I: SendInput + 'static,
    O: SendOutput + 'static,
    F: Future<Output = Result<(I, O), SendFailure>> + Send + 'static,
{
    let declarations = files
        .iter()
        .map(|file| TaildropOutgoingFile {
            name: file.name.clone(),
            size: file.size as i64,
        })
        .collect();
    let file_count = files.len();
    let bytes = files
        .iter()
        .fold(0u64, |sum, file| sum.saturating_add(file.size));
    let task_files = files
        .iter()
        .map(|file| (file.name.clone(), file.size))
        .collect();

    let started = match state.taildrop().start_scoped_task(
        target.scope,
        target.server_id,
        target.peer_stable_id.clone(),
        task_files,
    ) {
        Ok(started) => started,
        Err(TaildropTaskStartError::Busy) => {
            return ApiResponse::err_with_code("too many active Taildrop send tasks", ERR_BUSY);
        }
        Err(TaildropTaskStartError::TooManyFiles) => {
            return ApiResponse::err_with_code(
                format!("too many selected files (max {MAX_TAILDROP_FILES_PER_TASK})"),
                ERR_TOO_MANY_FILES,
            );
        }
    };
    let task_id = started.snapshot.task_id.clone();
    sink.updated(&started.snapshot);
    let runtime = std::sync::Arc::downgrade(state.taildrop());
    tokio::spawn(run_managed_send(
        connect(target.peer_stable_id, declarations),
        files,
        runtime,
        task_id.clone(),
        started.cancel,
        owner_visible,
        sink,
    ));

    ApiResponse::ok(TaildropSendResult {
        canceled: false,
        file_count,
        bytes,
        task_id: Some(task_id),
    })
}

/// Each save owns an exclusively created sibling. Drop closes its handle before cleanup,
/// including when the download future is cancelled or publication fails on Windows.
pub(crate) struct TaildropStagedFile {
    path: std::path::PathBuf,
    file: Option<std::fs::File>,
    published: bool,
}

impl TaildropStagedFile {
    fn create(dest: &std::path::Path) -> std::io::Result<Self> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let parent = dest.parent().unwrap_or_else(|| std::path::Path::new("."));
        loop {
            let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = parent.join(format!(".taildrop-{}-{seq}.part", std::process::id()));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => {
                    return Ok(Self {
                        path,
                        file: Some(file),
                        published: false,
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }

    pub(crate) fn publish(mut self, dest: &std::path::Path) -> std::io::Result<()> {
        drop(self.file.take());
        std::fs::rename(&self.path, dest)?;
        self.published = true;
        Ok(())
    }
}

impl Drop for TaildropStagedFile {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.published {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

async fn stage_native_download(
    destination: &std::path::Path,
    bytes: u64,
    stream: TaildropDownload,
) -> std::io::Result<TaildropStagedFile> {
    let chunks = futures::stream::unfold(stream, |mut stream| async move {
        match stream.message().await {
            Ok(Some(chunk)) => Some((Ok(chunk), stream)),
            Ok(None) => None,
            Err(error) => Some((Err(std::io::Error::other(error)), stream)),
        }
    });
    stage_download(destination, bytes, chunks).await
}

/// Validate the complete transfer before exposing a file at the chosen name.
pub(crate) async fn stage_download(
    destination: &std::path::Path,
    bytes: u64,
    chunks: impl futures::Stream<
            Item = std::io::Result<polaris_singbox_grpc::daemon::DownloadTaildropFileChunk>,
        > + Send,
) -> std::io::Result<TaildropStagedFile> {
    use futures::StreamExt as _;
    use std::io::{Error, ErrorKind, Write};

    let incorrect_size = || Error::new(ErrorKind::InvalidData, "Taildrop download size changed");
    futures::pin_mut!(chunks);
    let mut chunk = chunks
        .next()
        .await
        .transpose()?
        .filter(|chunk| u64::try_from(chunk.size) == Ok(bytes))
        .ok_or_else(incorrect_size)?;
    let mut staged = TaildropStagedFile::create(destination)?;
    let file = staged
        .file
        .as_mut()
        .expect("unpublished stage owns its file");
    let mut written = 0u64;
    loop {
        written = written.saturating_add(chunk.data.len() as u64);
        if written > bytes {
            return Err(incorrect_size());
        }
        file.write_all(&chunk.data)?;
        let Some(following) = chunks.next().await.transpose()? else {
            break;
        };
        chunk = following;
    }
    if written != bytes {
        return Err(incorrect_size());
    }
    file.flush()?;
    Ok(staged)
}

// The native callback may remain pending indefinitely. It owns no API borrow,
// file or stream. Resume only against this Core's unchanged emitted target,
// obtaining the current confirmed API view after the user's selection.
pub(crate) async fn connect_after_taildrop_dialog<Choice>(
    proxy: &crate::runtime::proxy::ProxyRuntime,
    server_id: &str,
    generation: u64,
    original_tag: &str,
    choice: impl std::future::Future<Output = Option<Choice>>,
) -> Result<Option<(Choice, SingBoxApiClient, String)>, (String, &'static str)> {
    let Some(picked) = choice.await else {
        return Ok(None);
    };
    let stale = || {
        (
            "Taildrop Core or endpoint changed while choosing a destination".to_owned(),
            ERR_UNAVAILABLE,
        )
    };
    if proxy.core_generation() != generation {
        return Err(stale());
    }
    let (port, _, tag) = proxy.management_target_for(server_id).ok_or_else(stale)?;
    if tag != original_tag {
        return Err(stale());
    }
    let client = proxy
        .current_management_client(port)
        .await
        .map_err(|e| (format!("management api connect failed: {e}"), ERR_API))?;
    if proxy.core_generation() != generation {
        return Err(stale());
    }
    Ok(Some((picked, client, tag)))
}

/// Copy the complete private stage into the Android document destination.
/// SAF may leave a partial document after an I/O failure. Preserve the
/// actual number of written bytes in that case and clean up the staging file.
#[cfg(any(target_os = "android", test))]
fn commit_staged_into_picked(
    gateway: &dyn crate::commands::picked_file::FileGateway,
    uri: &crate::commands::picked_file::FilePath,
    staged: &std::path::Path,
    staged_bytes: u64,
    name: &str,
) -> ApiResponse<u64> {
    let copied = std::fs::File::open(staged)
        .map_err(|error| crate::commands::picked_file::StreamIntoPickedError { written: 0, error })
        .and_then(|mut file| stream_into_picked(gateway, uri, &mut file));
    if let Err(e) = std::fs::remove_file(staged) {
        log::warn!("remove Taildrop staging file failed: {e}");
    }

    match copied {
        Ok(n) => ApiResponse::ok(n),
        Err(e) => {
            log::warn!(
                "Taildrop document write failed after {} of {staged_bytes} bytes",
                e.written
            );
            ApiResponse::err_with_code(
                format!(
                    "write Taildrop file {name:?} to picked document failed: wrote {} of {staged_bytes} \
                     staged bytes into the document (left partial): {}",
                    e.written, e.error
                ),
                ERR_WRITE,
            )
        }
    }
}

#[cfg(test)]
mod tests;
