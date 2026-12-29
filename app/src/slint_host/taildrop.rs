//! Window-local Taildrop presentation. Transfers and endpoint custody belong to Rust.

use polaris_slint_desktop_surface::{
    pages::TaildropIntent, ApplicationPage, Dashboard, TaildropAction, TaildropModel, TaildropRow,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::{runtime::Handle, sync::oneshot};

#[cfg(desktop)]
use crate::{commands::taildrop::native::DropReview, logging::ui_lease::LogPrivacyStamp};
use crate::{
    commands::{
        config::unlocked_ui_stamp,
        server::mesh_native::MeshProtocol,
        taildrop::{
            native::{self, SendFiles, Target},
            TaildropFile, TaildropInbox,
        },
    },
    i18n::{runtime_lang, Lang},
    runtime::{
        taildrop::{TaildropTaskPhase, TaildropTaskSnapshot},
        tailscale_status::{peer_listing_rank, TailscaleStatusEvent},
        AppRuntime,
    },
};

use super::{
    view::{runtime, Owner},
    words,
};

#[cfg(any(desktop, target_os = "android"))]
pub(crate) fn can_focus_taildrop(ui: &Dashboard) -> bool {
    !ui.get_mesh_editor_open() && super::view::can_focus_tailnet(ui)
}

#[derive(Default)]
pub(super) struct TaildropView {
    server: String,
    target: Option<Target>,
    pinned_target: bool,
    peers: Vec<Peer>,
    peer: String,
    peer_requires_selection: bool,
    inbox: Option<TaildropInbox>,
    inbox_open: bool,
    confirmed: String,
    delete_review: Option<DeleteReview>,
    delete_result: Option<(usize, usize)>,
    feedback: Option<&'static str>,
    pending: Option<oneshot::Receiver<Result<Completion, String>>>,
    #[cfg(desktop)]
    drop_review: DropReview,
    #[cfg(desktop)]
    drop_privacy: Option<LogPrivacyStamp>,
    visible: Arc<AtomicBool>,
    last: Option<Presentation>,
}

#[derive(Clone, PartialEq, Eq)]
struct Peer {
    id: String,
    name: String,
    ip: String,
    online: bool,
    receives: bool,
}

impl Peer {
    fn eligible(&self) -> bool {
        self.online && self.receives
    }
}

#[derive(PartialEq, Eq)]
struct Presentation {
    lang: Lang,
    ready: bool,
    permission: bool,
    busy: bool,
    inbox_open: bool,
    inbox_len: Option<(usize, usize)>,
    selected: String,
    confirm: String,
    delete_review: Vec<String>,
    delete_identity: Option<String>,
    delete_result: Option<(usize, usize)>,
    feedback: Option<&'static str>,
    peers: Vec<Peer>,
    inbox: Option<TaildropInbox>,
    tasks: Vec<TaildropTaskSnapshot>,
    #[cfg(desktop)]
    drop_recipient: String,
    #[cfg(desktop)]
    drop_files: Vec<String>,
    #[cfg(desktop)]
    drop_can_send: bool,
}

struct DeleteReview {
    identity: String,
    #[cfg(desktop)]
    privacy: LogPrivacyStamp,
    files: Vec<TaildropFile>,
}

enum Request {
    Inbox,
    Send(String),
    #[cfg(desktop)]
    SendDrop {
        peer: String,
        files: SendFiles,
        privacy: LogPrivacyStamp,
    },
    Save(TaildropFile),
    Delete(String),
    DeleteAll(DeleteReview),
    CancelReceive {
        sender: String,
        name: String,
    },
}

enum Completion {
    Inbox(TaildropInbox),
    Saved,
    Deleted {
        inbox: Option<TaildropInbox>,
        acknowledged: usize,
        total: usize,
    },
    Ignore,
}

impl Drop for TaildropView {
    fn drop(&mut self) {
        self.visible.store(false, Ordering::Release);
    }
}

impl TaildropView {
    pub(super) fn refresh(&mut self, ui: &Dashboard, owner: &Owner, executor: &Handle) {
        if !ui.get_taildrop_open() || self.server.is_empty() {
            return;
        }
        if ui.get_privacy_covered() || ui.get_page() != ApplicationPage::Nodes {
            self.close(ui);
            return;
        }
        let state = runtime(owner);
        let target = Target::capture(&state, &self.server);
        if self.target != target {
            if self.pinned_target {
                self.close(ui);
                return;
            }
            self.visible.store(false, Ordering::Release);
            self.visible = Arc::new(AtomicBool::new(true));
            self.target = target;
            self.inbox = None;
            self.peer_requires_selection |= !self.peer.is_empty();
            self.peer.clear();
            self.confirmed.clear();
            self.delete_review = None;
            self.delete_result = None;
            self.pending = None;
            #[cfg(desktop)]
            self.clear_drop();
        }
        let status = self
            .target
            .as_ref()
            .and_then(|target| target.status(&state));
        let (ready, permission) = availability(status.as_ref());
        if !ready {
            self.inbox = None;
            self.confirmed.clear();
            self.delete_review = None;
        }
        let identity = status.as_ref().and_then(delete_identity);
        if self
            .delete_review
            .as_ref()
            .is_some_and(|review| Some(review.identity.as_str()) != identity)
        {
            self.delete_review = None;
        }
        self.peers = status.as_ref().map_or_else(Vec::new, peers);
        if !self.peer_requires_selection {
            seed_selection(&mut self.peer, &self.peers);
        }
        #[cfg(desktop)]
        if self.drop_privacy.is_some()
            && (self.drop_privacy != unlocked_ui_stamp() || !eligible(&self.peers, &self.peer))
        {
            self.clear_drop();
        }
        if let Some(receipt) = self.pending.as_mut() {
            match receipt.try_recv() {
                Ok(result) => {
                    self.pending = None;
                    match result {
                        Ok(Completion::Inbox(inbox)) => {
                            if ready {
                                self.inbox = Some(inbox);
                            }
                        }
                        Ok(Completion::Saved) => {
                            ui.invoke_show_toast(
                                words(runtime_lang(Some(&state)), "taildrop", "saved").into(),
                            );
                        }
                        Ok(Completion::Deleted {
                            inbox,
                            acknowledged,
                            total,
                        }) => {
                            self.inbox = if ready { inbox } else { None };
                            if acknowledged == total && self.inbox.is_some() {
                                ui.invoke_show_toast(
                                    words(
                                        runtime_lang(Some(&state)),
                                        "taildrop",
                                        "deleteAllComplete",
                                    )
                                    .replace("{{deleted}}", &acknowledged.to_string())
                                    .replace("{{total}}", &total.to_string())
                                    .into(),
                                );
                            } else {
                                self.delete_result = Some((acknowledged, total));
                            }
                        }
                        Ok(Completion::Ignore) => {}
                        Err(code) => self.feedback = Some(error_key(&code)),
                    }
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.pending = None;
                    self.feedback = Some("errUnknown");
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }
        if ready
            && self.inbox_open
            && self.inbox.is_none()
            && self.feedback.is_none()
            && self.delete_result.is_none()
        {
            self.dispatch(ui, owner, executor, Request::Inbox);
        }
        let snapshot = Presentation {
            lang: runtime_lang(Some(&state)),
            ready,
            permission,
            busy: self.pending.is_some(),
            inbox_open: self.inbox_open,
            inbox_len: self
                .inbox
                .as_ref()
                .map(|inbox| (inbox.files.len(), inbox.receiving.len())),
            selected: self.peer.clone(),
            confirm: self.confirmed.clone(),
            delete_review: self
                .delete_review
                .iter()
                .flat_map(|review| &review.files)
                .map(|file| file.name.clone())
                .collect(),
            delete_identity: identity.map(str::to_owned),
            delete_result: self.delete_result,
            feedback: self.feedback,
            peers: self.peers.clone(),
            inbox: self.inbox.clone(),
            tasks: state.taildrop().snapshots(Some(&self.server)),
            #[cfg(desktop)]
            drop_recipient: self
                .peers
                .iter()
                .find(|peer| self.drop_review.active_for(&peer.id))
                .map_or_else(String::new, |peer| peer.name.clone()),
            #[cfg(desktop)]
            drop_files: self.drop_review.names().map(str::to_owned).collect(),
            #[cfg(desktop)]
            drop_can_send: self.drop_review.error().is_none(),
        };
        if self.last.as_ref() != Some(&snapshot) {
            ui.set_taildrop_model(snapshot.model());
            self.last = Some(snapshot);
        }
    }

    #[cfg(desktop)]
    pub(super) fn drop_file(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        path: &std::path::Path,
    ) {
        let Some(privacy) = unlocked_ui_stamp() else {
            return;
        };
        let model = ui.get_taildrop_model();
        if ui.get_privacy_covered()
            || !ui.window().is_visible()
            || ui.get_page() != ApplicationPage::Nodes
            || ui.get_pending_model().open
            || ui.get_builtin_repair_prompt().open
            || !ui.get_vpn_auth().ticket.is_empty()
            || self.inbox_open
            || self.pending.is_some()
            || !model.ready
            || model.show_inbox
            || !model.can_send
            || model.selected_peer.as_str() != self.peer
            || !self
                .peers
                .iter()
                .any(|peer| peer.id == self.peer && !peer.name.is_empty())
            || !self
                .target
                .as_ref()
                .is_some_and(|target| target.peer_authorized(owner.as_ref(), &self.peer))
        {
            return;
        }
        if self.drop_privacy != Some(privacy) {
            self.clear_drop();
            self.drop_privacy = Some(privacy);
        }
        self.drop_review.add(&self.peer, path);
        self.feedback = self.drop_review.error().map(error_key);
        self.refresh(ui, owner, executor);
    }

    #[cfg(desktop)]
    fn clear_drop(&mut self) {
        if self.drop_review.error().is_some() {
            self.feedback = None;
        }
        self.drop_review = DropReview::default();
        self.drop_privacy = None;
    }

    #[cfg(any(desktop, target_os = "android"))]
    pub(super) fn focus_target(
        &mut self,
        ui: &Dashboard,
        state: &AppRuntime,
        server: &str,
        generation: u64,
        peer: Option<&str>,
        endpoint_tag: Option<&str>,
    ) -> bool {
        if !can_focus_taildrop(ui) || !is_saved_tailscale(state, server) {
            return false;
        }
        let Some(target) = Target::capture(state, server)
            .filter(|target| target.matches_origin(generation, endpoint_tag))
        else {
            return false;
        };
        let authorized = match peer {
            Some(peer) => target.peer_authorized(state, peer),
            None => target.authorized(state),
        };
        if !authorized || state.proxy().core_generation() != generation {
            return false;
        }
        if !self.open_panel(ui, server.into(), peer.is_none()) {
            return false;
        }
        self.target = Some(target);
        self.pinned_target = true;
        if let Some(peer) = peer {
            self.peer = peer.to_owned();
            self.peer_requires_selection = true;
        }
        true
    }

    pub(super) fn intent(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        intent: TaildropIntent,
    ) {
        use TaildropAction::*;
        if ui.get_privacy_covered() || self.pending.is_some() {
            return;
        }
        let state = runtime(owner);
        if intent.action == Open {
            if !is_saved_tailscale(&state, &intent.id) {
                return;
            }
            if self.open_panel(ui, intent.id, true) {
                self.refresh(ui, owner, executor);
            }
            return;
        }
        if !ui.get_taildrop_open() || ui.get_page() != ApplicationPage::Nodes {
            return;
        }
        if !matches!(intent.action, Delete) {
            self.confirmed.clear();
        }
        if !matches!(intent.action, DeleteAll | ConfirmDeleteAll) {
            self.delete_review = None;
        }
        let request = match intent.action {
            Close => {
                self.close(ui);
                return;
            }
            Outgoing => {
                self.inbox_open = false;
                None
            }
            Inbox | Refresh => {
                #[cfg(desktop)]
                self.clear_drop();
                self.inbox_open = true;
                self.feedback = None;
                Some(Request::Inbox)
            }
            SelectPeer
                if self
                    .peers
                    .iter()
                    .any(|peer| peer.id == intent.id && peer.eligible()) =>
            {
                #[cfg(desktop)]
                if self.peer != intent.id {
                    self.clear_drop();
                }
                self.peer = intent.id;
                self.peer_requires_selection = false;
                None
            }
            Send if self.peer == intent.id && eligible(&self.peers, &intent.id) => {
                #[cfg(desktop)]
                if self.drop_review.active_for(&self.peer) {
                    return;
                }
                Some(Request::Send(intent.id))
            }
            #[cfg(desktop)]
            CancelDrop => {
                self.clear_drop();
                None
            }
            #[cfg(desktop)]
            ConfirmDrop
                if !self.inbox_open
                    && self.peer == intent.id
                    && eligible(&self.peers, &intent.id) =>
            {
                if let Some(privacy) = self
                    .drop_privacy
                    .filter(|stamp| unlocked_ui_stamp() == Some(*stamp))
                {
                    let Some(files) = self.drop_review.confirm(&intent.id) else {
                        return;
                    };
                    self.drop_privacy = None;
                    Some(Request::SendDrop {
                        peer: intent.id,
                        files,
                        privacy,
                    })
                } else {
                    self.clear_drop();
                    None
                }
            }
            DeleteAll if cfg!(desktop) && self.inbox_open => {
                self.feedback = None;
                self.delete_result = None;
                self.delete_review = self.last.as_ref().and_then(|view| {
                    let identity = view.delete_identity.clone()?;
                    #[cfg(desktop)]
                    let privacy = unlocked_ui_stamp()?;
                    let inbox = view.inbox.as_ref()?;
                    let files = inbox
                        .files
                        .iter()
                        .filter(|file| !file.name.is_empty() && same_inbox_file(&inbox.files, file))
                        .cloned()
                        .collect::<Vec<_>>();
                    (!files.is_empty()).then_some(DeleteReview {
                        identity,
                        #[cfg(desktop)]
                        privacy,
                        files,
                    })
                });
                if self.delete_review.is_none() {
                    self.feedback = Some("errUnavailable");
                }
                None
            }
            ConfirmDeleteAll if cfg!(desktop) && self.inbox_open => {
                self.delete_review.take().map(Request::DeleteAll)
            }
            CancelDeleteAll => None,
            Save => self.inbox.as_ref().and_then(|inbox| {
                inbox
                    .files
                    .iter()
                    .find(|file| file.name == intent.id && same_inbox_file(&inbox.files, file))
                    .cloned()
                    .map(Request::Save)
            }),
            Delete if self.has_file(&intent.id) => {
                if self.confirmed == intent.id {
                    self.confirmed.clear();
                    Some(Request::Delete(intent.id))
                } else {
                    self.confirmed = intent.id;
                    None
                }
            }
            CancelReceive
                if self.inbox.as_ref().is_some_and(|inbox| {
                    inbox
                        .receiving
                        .iter()
                        .any(|file| file.name == intent.id && file.sender_id == intent.detail)
                }) =>
            {
                Some(Request::CancelReceive {
                    sender: intent.detail,
                    name: intent.id,
                })
            }
            CancelSend => {
                self.feedback = native::cancel_send(&state, &self.server, &intent.id)
                    .err()
                    .map(|code| error_key(&code));
                None
            }
            _ => return,
        };
        if let Some(request) = request {
            self.feedback = None;
            self.delete_result = None;
            self.dispatch(ui, owner, executor, request);
        }
        self.refresh(ui, owner, executor);
    }

    fn has_file(&self, name: &str) -> bool {
        self.inbox
            .as_ref()
            .is_some_and(|inbox| inbox.files.iter().any(|file| file.name == name))
    }

    fn open_panel(&mut self, ui: &Dashboard, server: String, inbox: bool) -> bool {
        if !ui.invoke_navigate_main(ApplicationPage::Nodes) {
            return false;
        }
        self.close(ui);
        self.server = server;
        self.inbox_open = inbox;
        self.visible = Arc::new(AtomicBool::new(true));
        ui.set_taildrop_open(true);
        true
    }

    fn close(&mut self, ui: &Dashboard) {
        *self = Self::default();
        ui.set_taildrop_open(false);
        ui.set_taildrop_model(Default::default());
    }

    fn dispatch(&mut self, ui: &Dashboard, owner: &Owner, executor: &Handle, request: Request) {
        if self.pending.is_some() {
            return;
        }
        let Some(target) = self.target.clone() else {
            return;
        };
        let owner = owner.clone();
        let visible = self.visible.clone();
        let weak = ui.as_weak();
        let (send, receive) = oneshot::channel();
        self.pending = Some(receive);
        #[cfg(target_os = "ios")]
        let attachment = crate::slint_ios::active_attachment();
        executor.spawn(async move {
            let state = runtime(&owner);
            let result = execute(
                &state,
                target,
                request,
                visible,
                #[cfg(target_os = "ios")]
                attachment,
            )
            .await;
            let _ = send.send(result);
            let _ = weak.upgrade_in_event_loop(|ui| ui.window().request_redraw());
        });
    }
}

async fn execute(
    state: &AppRuntime,
    target: Target,
    request: Request,
    visible: Arc<AtomicBool>,
    #[cfg(target_os = "ios")] attachment: u64,
) -> Result<Completion, String> {
    let is_visible = || visible.load(Ordering::Acquire);
    if !is_visible() {
        return Ok(Completion::Ignore);
    }
    match request {
        Request::Inbox => {
            let Some(privacy) = unlocked_ui_stamp() else {
                return Ok(Completion::Ignore);
            };
            let current = || is_visible() && unlocked_ui_stamp() == Some(privacy);
            let inbox = native::inbox(state, &target, current).await?;
            Ok(if current() {
                Completion::Inbox(inbox)
            } else {
                Completion::Ignore
            })
        }
        Request::Send(peer) => native::send(
            state,
            target,
            peer,
            SendFiles::Picker,
            is_visible,
            #[cfg(target_os = "ios")]
            attachment,
        )
        .await
        .map(|_| Completion::Ignore),
        #[cfg(desktop)]
        Request::SendDrop {
            peer,
            files,
            privacy,
        } => {
            let current = || is_visible() && unlocked_ui_stamp() == Some(privacy);
            if !current() {
                return Ok(Completion::Ignore);
            }
            native::send(state, target, peer, files, current)
                .await
                .map(|_| Completion::Ignore)
        }
        Request::Save(file) => {
            if native::save(
                state,
                target,
                file,
                is_visible,
                #[cfg(target_os = "ios")]
                attachment,
            )
            .await?
            {
                Ok(Completion::Saved)
            } else {
                Ok(Completion::Ignore)
            }
        }
        Request::Delete(name) => {
            native::delete(state, &target, name).await?;
            native::inbox(state, &target, || false)
                .await
                .map(Completion::Inbox)
        }
        Request::DeleteAll(review) => {
            let current = || {
                let visible = is_visible();
                #[cfg(desktop)]
                let visible = visible && unlocked_ui_stamp() == Some(review.privacy);
                visible
                    && target.status(state).as_ref().and_then(delete_identity)
                        == Some(review.identity.as_str())
            };
            if !current() {
                return Err("TAILDROP_ENDPOINT_UNAVAILABLE".into());
            }
            let inbox = native::inbox(state, &target, || false).await?;
            let mut acknowledged = 0;
            for file in &review.files {
                if !current() {
                    return Ok(Completion::Ignore);
                }
                if same_inbox_file(&inbox.files, file)
                    && native::delete(state, &target, file.name.clone())
                        .await
                        .is_ok()
                {
                    acknowledged += 1;
                }
            }
            if !current() {
                return Ok(Completion::Ignore);
            }
            let inbox = native::inbox(state, &target, || false).await.ok();
            if !current() {
                return Ok(Completion::Ignore);
            }
            Ok(Completion::Deleted {
                inbox,
                acknowledged,
                total: review.files.len(),
            })
        }
        Request::CancelReceive { sender, name } => {
            native::cancel_receive(state, &target, sender, name).await?;
            native::inbox(state, &target, || false)
                .await
                .map(Completion::Inbox)
        }
    }
}

fn delete_identity(status: &TailscaleStatusEvent) -> Option<&str> {
    if !status.logged_in || !status.can_share_files {
        return None;
    }
    status
        .details
        .self_peer
        .as_ref()?
        .stable_id
        .as_deref()
        .filter(|id| !id.is_empty())
}

fn same_inbox_file(files: &[TaildropFile], expected: &TaildropFile) -> bool {
    let mut matches = files.iter().filter(|file| file.name == expected.name);
    matches.next() == Some(expected) && matches.next().is_none()
}

fn is_saved_tailscale(state: &AppRuntime, id: &str) -> bool {
    !id.is_empty()
        && state
            .config()
            .published_config()
            .is_some_and(|(config, _)| {
                config["servers"].as_array().is_some_and(|rows| {
                    rows.iter().any(|row| {
                        row["id"] == id
                            && MeshProtocol::from_row(row) == Some(MeshProtocol::Tailscale)
                    })
                })
            })
}

fn availability(status: Option<&TailscaleStatusEvent>) -> (bool, bool) {
    status
        .filter(|event| event.logged_in)
        .map_or((false, false), |event| {
            (event.can_share_files, !event.can_share_files)
        })
}

fn peers(status: &TailscaleStatusEvent) -> Vec<Peer> {
    let mut sorted = status.peers.iter().collect::<Vec<_>>();
    sorted.sort_by_cached_key(|peer| peer_listing_rank(peer, peer.details.can_receive_files));
    sorted
        .into_iter()
        .filter_map(|peer| {
            Some(Peer {
                id: peer.stable_id.as_ref().filter(|id| !id.is_empty())?.clone(),
                name: if peer.host_name.is_empty() {
                    peer.ip.clone()
                } else {
                    peer.host_name.clone()
                },
                ip: if peer.host_name.is_empty() {
                    String::new()
                } else {
                    peer.ip.clone()
                },
                online: peer.online,
                receives: peer.details.can_receive_files,
            })
        })
        .collect()
}

fn seed_selection(selected: &mut String, peers: &[Peer]) {
    if selected.is_empty() {
        if let Some(peer) = peers.iter().find(|peer| peer.eligible()) {
            *selected = peer.id.clone();
        }
    }
}

fn eligible(peers: &[Peer], selected: &str) -> bool {
    peers
        .iter()
        .any(|peer| peer.id == selected && peer.eligible())
}

fn error_key(code: &str) -> &'static str {
    match code {
        "TAILDROP_ENDPOINT_UNAVAILABLE" => "errUnavailable",
        "TAILDROP_API_UNREACHABLE" => "errApi",
        "TAILDROP_CALL_FAILED" => "errCall",
        "TAILDROP_READ_FAILED" => "errRead",
        "TAILDROP_WRITE_FAILED" => "errWrite",
        "TAILDROP_BUSY" => "errBusy",
        "TAILDROP_TOO_MANY_FILES" => "errTooManyFiles",
        "TAILDROP_TASK_NOT_FOUND" => "errTaskNotFound",
        _ => "errUnknown",
    }
}

fn rows(values: impl IntoIterator<Item = TaildropRow>) -> ModelRc<TaildropRow> {
    ModelRc::new(VecModel::from(values.into_iter().collect::<Vec<_>>()))
}

fn percentage(value: u64, total: u64) -> i32 {
    if total == 0 {
        0
    } else {
        ((u128::from(value) * 100 + u128::from(total) / 2) / u128::from(total)).min(100) as i32
    }
}

fn amount(bytes: u64) -> String {
    for (unit, divisor) in [("GiB", 1 << 30), ("MiB", 1 << 20), ("KiB", 1 << 10)] {
        if bytes >= divisor {
            return format!("{:.1} {unit}", bytes as f64 / divisor as f64);
        }
    }
    format!("{bytes} B")
}

impl Presentation {
    fn model(&self) -> TaildropModel {
        let t = |key| SharedString::from(words(self.lang, "taildrop", key));
        let c = |key| SharedString::from(words(self.lang, "common", key));
        let from =
            |name: &str| words(self.lang, "taildrop", "fromSender").replace("{{sender}}", name);
        let file_rows = self
            .inbox
            .iter()
            .flat_map(|inbox| &inbox.files)
            .map(|file| TaildropRow {
                id: file.name.as_str().into(),
                name: file.name.as_str().into(),
                enabled: true,
                progress: -1,
                detail: format!(
                    "{} · {}",
                    amount(file.size.max(0) as u64),
                    from(&file.sender_name)
                )
                .into(),
                ..Default::default()
            });
        let inbound = self
            .inbox
            .iter()
            .flat_map(|inbox| &inbox.receiving)
            .map(|file| TaildropRow {
                id: file.name.as_str().into(),
                name: file.name.as_str().into(),
                secondary_id: file.sender_id.as_str().into(),
                enabled: true,
                progress: percentage(file.received_bytes.max(0) as u64, file.size.max(0) as u64),
                detail: format!(
                    "{} · {} / {}",
                    from(&file.sender_name),
                    amount(file.received_bytes.max(0) as u64),
                    amount(file.size.max(0) as u64)
                )
                .into(),
            });
        let model = TaildropModel {
            title: t("title"),
            send_tab: t("send"),
            inbox_tab: t("inbox"),
            peer_label: t("peerLabel"),
            peer_value: self
                .peers
                .iter()
                .find(|peer| peer.id == self.selected)
                .map_or_else(
                    || t("peerPlaceholder"),
                    |peer| {
                        if !peer.online {
                            format!("{} · {}", peer.name, words(self.lang, "ts", "exitOffline"))
                                .into()
                        } else if !peer.receives {
                            format!("{} · {}", peer.name, t("peerCannotReceive")).into()
                        } else {
                            peer.name.as_str().into()
                        }
                    },
                ),
            waiting: t("waiting"),
            receiving: t("receiving"),
            tasks_label: t("outgoing"),
            choose: t("chooseFiles"),
            close: c("close"),
            refresh: c("refresh"),
            save: c("save"),
            delete: c("delete"),
            confirm_delete: c("confirm"),
            delete_all: if cfg!(desktop) && self.delete_identity.is_some() {
                t("deleteAll")
            } else {
                SharedString::new()
            },
            delete_all_review: t("deleteAllReview"),
            confirm_delete_all: t("deleteAllConfirm"),
            delete_all_files: ModelRc::new(VecModel::from(
                self.delete_review
                    .iter()
                    .map(|name| SharedString::from(name.as_str()))
                    .collect::<Vec<_>>(),
            )),
            cancel_receive: t("cancelReceiving"),
            cancel_send: t("cancelSend"),
            selected_peer: self.selected.as_str().into(),
            confirm_id: self.confirm.as_str().into(),
            availability: if self.ready {
                "".into()
            } else if self.permission {
                t("notGranted")
            } else {
                t("offline")
            },
            feedback: if let Some((acknowledged, total)) = self.delete_result {
                words(self.lang, "taildrop", "deleteAllPartial")
                    .replace("{{deleted}}", &acknowledged.to_string())
                    .replace("{{total}}", &total.to_string())
                    .into()
            } else {
                self.feedback.map_or_else(SharedString::new, t)
            },
            status: if self.busy {
                c("loading")
            } else if self.inbox_open && self.inbox_len == Some((0, 0)) {
                t("empty")
            } else if !self.inbox_open && !self.peers.iter().any(Peer::eligible) {
                t("noPeers")
            } else {
                "".into()
            },
            busy: self.busy,
            ready: self.ready,
            show_inbox: self.inbox_open,
            can_send: eligible(&self.peers, &self.selected),
            drop_confirm: c("confirm"),
            drop_cancel: c("cancel"),
            peers: rows(self.peers.iter().map(|peer| {
                TaildropRow {
                    id: peer.id.as_str().into(),
                    name: peer.name.as_str().into(),
                    detail: [
                        peer.ip.as_str(),
                        words(
                            self.lang,
                            "ts",
                            if peer.online {
                                "peerOnline"
                            } else {
                                "exitOffline"
                            },
                        ),
                        words(
                            self.lang,
                            "taildrop",
                            if peer.receives {
                                "peerCanReceive"
                            } else {
                                "peerCannotReceive"
                            },
                        ),
                    ]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ")
                    .into(),
                    enabled: peer.eligible(),
                    progress: -1,
                    ..Default::default()
                }
            })),
            files: rows(file_rows),
            inbound: rows(inbound),
            tasks: rows(self.tasks.iter().map(|task| self.task(task))),
            ..Default::default()
        };
        #[cfg(desktop)]
        let model = TaildropModel {
            drop_recipient: if self.drop_recipient.is_empty() {
                SharedString::new()
            } else {
                words(self.lang, "taildrop", "toPeer")
                    .replace("{{peer}}", &self.drop_recipient)
                    .into()
            },
            drop_files: ModelRc::new(VecModel::from(
                self.drop_files
                    .iter()
                    .map(|name| SharedString::from(name.as_str()))
                    .collect::<Vec<_>>(),
            )),
            drop_can_send: self.drop_can_send,
            ..model
        };
        model
    }

    fn task(&self, task: &TaildropTaskSnapshot) -> TaildropRow {
        use TaildropTaskPhase::*;
        let language = super::locale_catalog(self.lang);
        let phase = match task.phase {
            Connecting => "connecting",
            Sending => "sending",
            Canceling => "canceling",
            Completed => "completed",
            Failed => "failed",
            Canceled => "canceled",
        };
        let status = language["taildrop"]["taskPhase"][phase]
            .as_str()
            .unwrap_or("");
        let peer = self
            .peers
            .iter()
            .find(|peer| peer.id == task.peer_stable_id)
            .map_or_else(
                || words(self.lang, "taildrop", "unknownPeer"),
                |peer| peer.name.as_str(),
            );
        let title = words(self.lang, "taildrop", "toPeer").replace("{{peer}}", peer);
        let progress = words(self.lang, "taildrop", "progressBytes")
            .replace("{{sent}}", &amount(task.sent_bytes))
            .replace("{{total}}", &amount(task.total_bytes));
        let error = task
            .error_code
            .as_deref()
            .map(|code| words(self.lang, "taildrop", error_key(code)));
        let mut details = vec![status.to_owned(), progress];
        if let Some(error) = error {
            details.push(error.to_owned());
        }
        details.extend(task.files.iter().map(|file| {
            format!(
                "{} · {} / {}",
                file.name,
                amount(file.sent_bytes),
                amount(file.size)
            )
        }));
        TaildropRow {
            id: task.task_id.as_str().into(),
            name: title.into(),
            detail: details.join("\n").into(),
            enabled: matches!(task.phase, Connecting | Sending),
            progress: percentage(task.sent_bytes, task.total_bytes),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod recipient_tests {
    use super::*;

    #[test]
    fn a_recipient_who_goes_offline_never_redirects_send_to_another_device() {
        let mut peers = vec![
            Peer {
                id: "laptop".into(),
                name: "office".into(),
                ip: "100.64.0.1".into(),
                online: true,
                receives: true,
            },
            Peer {
                id: "server".into(),
                name: "office".into(),
                ip: "100.64.0.2".into(),
                online: true,
                receives: true,
            },
        ];
        let mut selected = String::new();
        seed_selection(&mut selected, &peers);
        assert_eq!(selected, "laptop");
        peers[0].online = false;
        peers.swap(0, 1);
        seed_selection(&mut selected, &peers);
        assert_eq!(selected, "laptop");
        assert!(!eligible(&peers, &selected));
        assert!(eligible(&peers, "server"));
    }
}
