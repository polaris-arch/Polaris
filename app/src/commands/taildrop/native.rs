//! Native file choices and endpoint admission for the shared Taildrop runtime.

use super::*;
use crate::runtime::tailscale_status::TailscaleStatusEvent;

#[cfg(desktop)]
#[path = "drop_review.rs"]
mod drop_review;
#[cfg(desktop)]
pub(crate) use drop_review::DropReview;

pub(crate) enum SendFiles {
    Picker,
    #[cfg(desktop)]
    Dropped(Vec<std::path::PathBuf>),
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) server_id: String,
    generation: u64,
    tag: String,
}

impl Target {
    pub(crate) fn capture(state: &AppRuntime, server_id: &str) -> Option<Self> {
        let proxy = state.proxy();
        let generation = proxy.core_generation();
        let (_, _, tag) = proxy.management_target_for(server_id)?;
        (proxy.core_generation() == generation).then(|| Self {
            server_id: server_id.to_owned(),
            generation,
            tag,
        })
    }

    #[cfg(any(desktop, target_os = "android"))]
    pub(crate) fn matches_origin(&self, generation: u64, tag: Option<&str>) -> bool {
        self.generation == generation && tag.is_none_or(|tag| self.tag == tag)
    }

    pub(crate) fn current(&self, state: &AppRuntime) -> bool {
        Self::capture(state, &self.server_id).as_ref() == Some(self)
    }

    pub(crate) fn status(&self, state: &AppRuntime) -> Option<TailscaleStatusEvent> {
        let snapshot = state.mesh().ts_status_event(&self.server_id)?;
        self.current(state).then_some(snapshot)
    }

    pub(crate) fn authorized(&self, state: &AppRuntime) -> bool {
        self.status(state)
            .is_some_and(|status| status.logged_in && status.can_share_files)
    }

    pub(crate) fn peer_authorized(&self, state: &AppRuntime, peer: &str) -> bool {
        !peer.is_empty()
            && self.status(state).is_some_and(|status| {
                status.logged_in
                    && status.can_share_files
                    && status.peers.iter().any(|row| {
                        row.online
                            && row.details.can_receive_files
                            && row.stable_id.as_deref() == Some(peer)
                    })
            })
    }

    async fn connect(&self, state: &AppRuntime) -> Result<(SingBoxApiClient, String), String> {
        if !self.authorized(state) {
            return Err(ERR_UNAVAILABLE.into());
        }
        let outcome = connect_after_taildrop_dialog(
            state.proxy(),
            &self.server_id,
            self.generation,
            &self.tag,
            std::future::ready(Some(())),
        )
        .await
        .map_err(|(_, code)| code)?;
        let (_, client, tag) = outcome.ok_or(ERR_UNAVAILABLE)?;
        self.authorized(state)
            .then_some((client, tag))
            .ok_or_else(|| ERR_UNAVAILABLE.into())
    }
}

pub(crate) async fn inbox(
    state: &AppRuntime,
    target: &Target,
    mark_read: impl FnOnce() -> bool,
) -> Result<TaildropInbox, String> {
    let (client, tag) = target.connect(state).await?;
    let snapshot = inbox_on(&client, tag.clone()).await;
    let inbox = response(snapshot)?;
    if !target.authorized(state) {
        return Err(ERR_UNAVAILABLE.into());
    }
    if mark_read() {
        client
            .mark_taildrop_inbox_read(tag)
            .await
            .map_err(|_| ERR_CALL)?;
    }
    Ok(inbox)
}

pub(crate) async fn delete(
    state: &AppRuntime,
    target: &Target,
    name: String,
) -> Result<(), String> {
    let (client, tag) = target.connect(state).await?;
    client
        .delete_taildrop_file(tag, name)
        .await
        .map_err(|_| ERR_CALL.into())
}

pub(crate) async fn cancel_receive(
    state: &AppRuntime,
    target: &Target,
    sender_id: String,
    name: String,
) -> Result<(), String> {
    let (client, tag) = target.connect(state).await?;
    client
        .cancel_taildrop_receiving(tag, sender_id, name)
        .await
        .map_err(|_| ERR_CALL.into())
}

// The native surface reads the same bounded Rust registry during its normal refresh.
pub(crate) struct NativeTasks;

impl TaildropTaskEventSink for NativeTasks {
    fn updated(&self, _: &TaildropTaskSnapshot) {}
}

pub(crate) fn cancel_send(
    state: &AppRuntime,
    server_id: &str,
    task_id: &str,
) -> Result<(), String> {
    cancel_scoped_send(state, TaildropTaskScope::Local, server_id, task_id)
}

pub(crate) fn cancel_scoped_send(
    state: &AppRuntime,
    scope: TaildropTaskScope,
    server_id: &str,
    task_id: &str,
) -> Result<(), String> {
    if !state
        .taildrop()
        .snapshots_for_scope(scope, Some(server_id))
        .iter()
        .any(|task| task.task_id == task_id)
    {
        return Err(ERR_TASK_NOT_FOUND.into());
    }
    state
        .taildrop()
        .cancel(task_id, &NativeTasks)
        .map(|_| ())
        .ok_or_else(|| ERR_TASK_NOT_FOUND.into())
}

pub(crate) async fn send(
    state: &AppRuntime,
    target: Target,
    peer: String,
    source: SendFiles,
    still_visible: impl Fn() -> bool,
    #[cfg(target_os = "ios")] attachment: u64,
) -> Result<TaildropSendResult, String> {
    if !target.peer_authorized(state, &peer) {
        return Err(ERR_UNAVAILABLE.into());
    }
    if !state.taildrop().can_start() {
        return Err(ERR_BUSY.into());
    }
    let files = source
        .open(
            state,
            #[cfg(target_os = "ios")]
            attachment,
        )
        .await?;
    if files.is_empty() {
        return Ok(TaildropSendResult {
            canceled: true,
            ..Default::default()
        });
    }
    if !still_visible() || !target.peer_authorized(state, &peer) {
        return Err(ERR_UNAVAILABLE.into());
    }
    let (client, tag) = target.connect(state).await?;
    if !still_visible() || !target.peer_authorized(state, &peer) {
        return Err(ERR_UNAVAILABLE.into());
    }
    response(start_selected_send(
        state,
        target.server_id,
        peer,
        files,
        client,
        tag,
        NativeTasks,
    ))
}

impl SendFiles {
    pub(crate) async fn open(
        &self,
        state: &AppRuntime,
        #[cfg(target_os = "ios")] attachment: u64,
    ) -> Result<Vec<SelectedFile>, String> {
        match self {
            Self::Picker => {
                select_send_files(
                    state,
                    #[cfg(target_os = "ios")]
                    attachment,
                )
                .await
            }
            #[cfg(desktop)]
            Self::Dropped(paths) => {
                let mut options = tokio::fs::OpenOptions::new();
                options.read(true);
                // A dropped filesystem object can be a pipe. The regular-file check runs
                // after opening, so the Unix open must not wait for a writer.
                #[cfg(unix)]
                options.custom_flags(nix::fcntl::OFlag::O_NONBLOCK.bits());
                open_selected_files_with(paths, &options)
                    .await
                    .map_err(|(_, code)| code.into())
            }
        }
    }
}

#[cfg(desktop)]
async fn select_send_files(state: &AppRuntime) -> Result<Vec<SelectedFile>, String> {
    let title = crate::i18n::t(
        crate::i18n::runtime_lang(Some(state)),
        crate::i18n::key::NATIVE_TAILDROP_SEND_TITLE,
    );
    let chosen =
        tokio::task::spawn_blocking(move || rfd::FileDialog::new().set_title(title).pick_files())
            .await
            .map_err(|_| ERR_READ)?
            .unwrap_or_default();
    if chosen.len() > MAX_TAILDROP_FILES_PER_TASK {
        return Err(ERR_TOO_MANY_FILES.into());
    }
    open_selected_files(chosen)
        .await
        .map_err(|(_, code)| code.into())
}

#[cfg(target_os = "android")]
async fn select_send_files(_state: &AppRuntime) -> Result<Vec<SelectedFile>, String> {
    use crate::android_ui::CommandError;
    use crate::commands::picked_file::with_native_picked_gateway_blocking;
    let picked = crate::android_ui::pick_taildrop_files(MAX_TAILDROP_FILES_PER_TASK as i32)
        .await
        .map_err(|error| match error {
            CommandError::Rejected(reply) if reply.code.as_deref() == Some(ERR_TOO_MANY_FILES) => {
                ERR_TOO_MANY_FILES
            }
            _ => ERR_READ,
        })?;
    if picked.len() > MAX_TAILDROP_FILES_PER_TASK {
        return Err(ERR_TOO_MANY_FILES.into());
    }
    with_native_picked_gateway_blocking(None, false, move |gateway, _| {
        picked
            .iter()
            .map(|(target, name)| open_document_for_send(gateway, target, name.as_deref()))
            .collect::<Result<Vec<_>, SendFailure>>()
    })
    .await
    .map_err(|_| ERR_READ)?
    .map_err(|(_, code): SendFailure| code.into())
}

#[cfg(target_os = "ios")]
async fn select_send_files(
    _state: &AppRuntime,
    attachment: u64,
) -> Result<Vec<SelectedFile>, String> {
    let documents =
        crate::slint_ios::pick_taildrop_documents(attachment, MAX_TAILDROP_FILES_PER_TASK)
            .await
            .map_err(|error| {
                if error == ERR_TOO_MANY_FILES {
                    ERR_TOO_MANY_FILES
                } else {
                    ERR_READ
                }
            })?;
    let paths = documents.iter().map(|doc| doc.path().to_owned()).collect();
    let mut files = open_selected_files(paths).await.map_err(|(_, code)| code)?;
    for (file, document) in files.iter_mut().zip(&documents) {
        file.name = document_leaf(document.name()).ok_or(ERR_READ)?.to_owned();
    }
    // Unlinking the staged copies does not invalidate their owned descriptors.
    Ok(files)
}

pub(super) fn document_leaf(name: &str) -> Option<&str> {
    (!name.trim().is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control))
    .then_some(name)
}

#[cfg(desktop)]
pub(crate) async fn select_save_destination(
    state: &AppRuntime,
    remote_name: &str,
) -> Result<Option<std::path::PathBuf>, String> {
    let default_name = document_leaf(remote_name)
        .unwrap_or("taildrop-file")
        .to_owned();
    let dialog = rfd::FileDialog::new().set_title(crate::i18n::t(
        crate::i18n::runtime_lang(Some(state)),
        crate::i18n::key::NATIVE_TAILDROP_SAVE_TITLE,
    ));
    let picked = crate::commands::picked_file::pick_native_file(Some(default_name), dialog, ())
        .await
        .map_err(|_| ERR_WRITE)?;
    match picked.map(|(path, _)| classify(&path)) {
        Some(PickedTarget::Path(path)) => Ok(Some(path)),
        Some(PickedTarget::Uri(_)) => Err(ERR_WRITE.into()),
        None => Ok(None),
    }
}

pub(crate) async fn save(
    state: &AppRuntime,
    target: Target,
    file: TaildropFile,
    still_visible: impl Fn() -> bool,
    #[cfg(target_os = "ios")] attachment: u64,
) -> Result<bool, String> {
    let current = || still_visible() && target.authorized(state);
    if !current() {
        return Err(ERR_UNAVAILABLE.into());
    }
    let size = u64::try_from(file.size).map_err(|_| ERR_READ)?;
    let name = &file.name;
    #[cfg(desktop)]
    {
        let Some(destination) = select_save_destination(state, name).await? else {
            return Ok(false);
        };
        if !current() {
            return Err(ERR_UNAVAILABLE.into());
        }
        let stream = download(state, &target, name).await?;
        publish_download(stream, size, &destination, current).await?;
        Ok(true)
    }
    #[cfg(target_os = "android")]
    {
        use crate::commands::picked_file::pick_native_file;
        let default_name = document_leaf(name).unwrap_or("taildrop-file").to_owned();
        let Some((picked, _)) = pick_native_file(Some(default_name), ())
            .await
            .map_err(|_| ERR_WRITE)?
        else {
            return Ok(false);
        };
        if !current() {
            return Err(ERR_UNAVAILABLE.into());
        }
        let stream = download(state, &target, name).await?;
        match classify(&picked) {
            PickedTarget::Path(destination) => {
                publish_download(stream, size, &destination, current).await?;
            }
            PickedTarget::Uri(uri) => {
                save_android_document(stream, uri, size, file.name.clone(), current).await?;
            }
        }
        Ok(true)
    }
    #[cfg(target_os = "ios")]
    {
        let default_name = document_leaf(name).unwrap_or("taildrop-file");
        let directory = tempfile::Builder::new()
            .prefix("polaris-taildrop-")
            .tempdir()
            .map_err(|_| ERR_WRITE)?;
        let path = directory.path().join(default_name);
        let stream = download(state, &target, name).await?;
        publish_download(stream, size, &path, current).await?;
        crate::slint_ios::export_document(attachment, &path)
            .await
            .map_err(|_| ERR_WRITE.into())
    }
}

async fn publish_download(
    stream: TaildropDownload,
    size: u64,
    destination: &std::path::Path,
    current: impl FnOnce() -> bool,
) -> Result<(), &'static str> {
    let staged = stage_native_download(destination, size, stream)
        .await
        .map_err(|_| ERR_WRITE)?;
    if !current() {
        return Err(ERR_UNAVAILABLE);
    }
    staged.publish(destination).map_err(|_| ERR_WRITE)
}

async fn download(
    state: &AppRuntime,
    target: &Target,
    name: &str,
) -> Result<TaildropDownload, String> {
    let (client, tag) = target.connect(state).await?;
    client
        .download_taildrop_file(tag, name)
        .await
        .map_err(|_| ERR_CALL.into())
}

#[cfg(target_os = "android")]
async fn save_android_document(
    stream: TaildropDownload,
    uri: crate::commands::picked_file::FilePath,
    size: u64,
    name: String,
    current: impl FnOnce() -> bool,
) -> Result<(), String> {
    use crate::commands::picked_file::with_native_picked_gateway_blocking;

    let cache = crate::android_ui::document_cache_dir().map_err(|_| ERR_WRITE)?;
    // The exclusive stage uses a private name independent of the sender's filename.
    let mut staged = stage_native_download(&cache.join("received"), size, stream)
        .await
        .map_err(|_| ERR_WRITE)?;
    if !current() {
        return Err(ERR_UNAVAILABLE.into());
    }
    drop(staged.file.take());
    let result = with_native_picked_gateway_blocking(Some(uri), true, move |gateway, path| {
        let stage = staged;
        let path = path.ok_or(ERR_WRITE)?;
        Ok::<_, &'static str>(commit_staged_into_picked(
            gateway,
            &path,
            &stage.path,
            size,
            &name,
        ))
    })
    .await
    .map_err(|_| ERR_WRITE)??;
    response(result).map(|_| ())
}

fn response<T>(reply: ApiResponse<T>) -> Result<T, String> {
    reply
        .data
        .ok_or_else(|| reply.code.unwrap_or_else(|| ERR_CALL.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(desktop, target_os = "android"))]
    #[test]
    fn pinned_inbox_requires_its_original_generation_and_endpoint() {
        let target = Target {
            server_id: "saved".into(),
            generation: 9,
            tag: "ts-1".into(),
        };
        assert!(target.matches_origin(9, None));
        assert!(target.matches_origin(9, Some("ts-1")));
        assert!(!target.matches_origin(10, Some("ts-1")));
        assert!(!target.matches_origin(9, Some("ts-2")));
    }

    #[test]
    fn selected_provider_name_can_only_be_used_as_a_leaf() {
        assert_eq!(document_leaf("a photo.jpg"), Some("a photo.jpg"));
        for untrusted in ["", ".", "..", "../escape", "a\\b", "a/b", "bad\0name"] {
            assert_eq!(document_leaf(untrusted), None);
        }
    }
}
