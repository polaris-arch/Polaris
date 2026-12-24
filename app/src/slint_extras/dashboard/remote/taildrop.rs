//! A visible remote inbox uses the selected server's existing management client.

use std::sync::{Arc, Mutex, Weak};

use polaris_singbox_grpc::{daemon, tonic::Code, SNAPSHOT_TIMEOUT};
use polaris_slint_desktop_update_window::{
    SingBoxDashboard, TaildropAction, TaildropModel, TaildropRow,
};
use slint::{ModelRc, SharedString, VecModel};

use crate::{
    commands::taildrop::{
        native::{cancel_scoped_send, select_save_destination, DropReview, NativeTasks, SendFiles},
        stage_download, start_scoped_send, SendTarget,
    },
    i18n::Lang,
    runtime::{
        taildrop::{TaildropTaskPhase, TaildropTaskScope, TaildropTaskSnapshot},
        AppRuntime,
    },
};

use super::{
    super::{
        byte_text, endpoints, presented, remote_client, tools, unlocked_stamp, words, ActivityView,
        ConnectionAuthority, DashboardHost, DashboardSource, Presentation,
    },
    Client, Error, STREAM_RETRY_DELAY,
};

#[derive(Clone)]
struct Scope {
    authority: ConnectionAuthority,
    visible: Presentation,
    tag: String,
    identity: String,
    tasks: TaildropTaskScope,
}

impl Scope {
    fn same(&self, other: &Self) -> bool {
        self.visible.same_as(&other.visible) && self.visible.is_current()
    }

    fn matches_endpoint(&self, endpoint: &daemon::TailscaleEndpointStatus) -> bool {
        endpoint.endpoint_tag == self.tag
            && matches!(endpoint.backend_state.as_str(), "Starting" | "Running")
            && endpoint.can_share_files
            && endpoint
                .self_
                .as_ref()
                .is_some_and(|node| !node.expired && node.stable_id == self.identity)
    }

    async fn permits(&self, client: &Client, peer: Option<&str>) -> bool {
        self.read_permission(client, peer).await.unwrap_or(false)
    }

    async fn read_permission(&self, client: &Client, peer: Option<&str>) -> Result<bool, Error> {
        let frame = client
            .first::<daemon::TailscaleStatusUpdate>("SubscribeTailscaleStatus", daemon::Empty {})
            .await?;
        Ok(frame.endpoints.iter().any(|endpoint| {
            self.matches_endpoint(endpoint)
                && peer.is_none_or(|peer| {
                    endpoint
                        .user_groups
                        .iter()
                        .flat_map(|group| &group.peers)
                        .any(|entry| {
                            entry.stable_id == peer && entry.online && entry.can_receive_files
                        })
                })
        }))
    }

    fn with_view<T>(
        &self,
        activity: &Mutex<ActivityView>,
        check: impl FnOnce(&mut Inbox) -> T,
    ) -> Option<T> {
        self.with_owner(activity, |inbox| {
            (unlocked_stamp() == Some(self.authority.privacy)).then(|| check(inbox))
        })?
    }

    fn with_owner<T>(
        &self,
        activity: &Mutex<ActivityView>,
        check: impl FnOnce(&mut Inbox) -> T,
    ) -> Option<T> {
        let mut view = activity.lock().ok()?;
        if !view
            .target
            .as_ref()
            .is_some_and(|target| self.authority.authorizes(target))
        {
            return None;
        }
        view.remote_taildrop
            .as_mut()
            .filter(|inbox| self.same(&inbox.scope))
            .map(check)
    }
}

pub(in crate::slint_extras::dashboard) struct Inbox {
    scope: Scope,
    snapshot: Option<daemon::TaildropInbox>,
    confirm: Option<daemon::TaildropFile>,
    displayed_files: Vec<daemon::TaildropFile>,
    delete_review: Vec<daemon::TaildropFile>,
    delete_result: Option<(usize, usize)>,
    loading: bool,
    watching: bool,
    subscription_error: Option<&'static str>,
    marked_read: bool,
    pending: Option<Presentation>,
    saving: bool,
    showing_inbox: bool,
    peer: String,
    peers: Vec<(String, String)>,
    drop_review: DropReview,
    tasks: Vec<TaildropTaskSnapshot>,
    feedback: Option<(&'static str, &'static str)>,
    dirty: bool,
    rendered_lang: Option<Lang>,
}

impl Drop for Inbox {
    fn drop(&mut self) {
        self.scope.visible.revoke();
    }
}

enum Request {
    Save(daemon::TaildropFile),
    Delete(daemon::TaildropFile),
    DeleteAll(Vec<daemon::TaildropFile>),
    Cancel { sender: String, name: String },
    Send(String, SendFiles),
}

impl Request {
    fn offered(&self, snapshot: &daemon::TaildropInbox) -> bool {
        match self {
            Self::Save(file) | Self::Delete(file) => snapshot.files.contains(file),
            Self::DeleteAll(files) => files
                .iter()
                .any(|file| same_inbox_file(&snapshot.files, file)),
            Self::Cancel { sender, name } => snapshot
                .receiving
                .iter()
                .any(|entry| &entry.sender_id == sender && &entry.name == name),
            Self::Send(..) => false,
        }
    }
}

enum Completion {
    Idle,
    Deleted { acknowledged: usize, total: usize },
}

fn same_inbox_file(files: &[daemon::TaildropFile], expected: &daemon::TaildropFile) -> bool {
    let mut matches = files.iter().filter(|file| file.name == expected.name);
    matches.next() == Some(expected) && matches.next().is_none()
}

fn rows(values: impl Iterator<Item = TaildropRow>) -> ModelRc<TaildropRow> {
    ModelRc::new(VecModel::from(values.collect::<Vec<_>>()))
}

impl Inbox {
    fn new(scope: Scope, peer: Option<&str>, peers: Vec<(String, String)>) -> Self {
        Self {
            scope,
            snapshot: None,
            confirm: None,
            displayed_files: Vec::new(),
            delete_review: Vec::new(),
            delete_result: None,
            loading: true,
            watching: true,
            subscription_error: None,
            marked_read: false,
            pending: None,
            saving: false,
            showing_inbox: peer.is_none(),
            peer: peer.unwrap_or_default().into(),
            peers,
            drop_review: DropReview::default(),
            tasks: Vec::new(),
            feedback: None,
            dirty: true,
            rendered_lang: None,
        }
    }

    fn resume_subscription(&mut self) -> bool {
        if self.watching || self.pending.is_some() {
            return false;
        }
        self.loading = true;
        self.watching = true;
        self.subscription_error = None;
        self.dirty = true;
        true
    }

    fn end_subscription(&mut self, retry: bool, error: Option<&'static str>) {
        self.snapshot = None;
        self.confirm = None;
        self.delete_review.clear();
        self.loading = retry;
        self.watching = retry;
        self.subscription_error = error;
        self.dirty = true;
    }

    pub(in crate::slint_extras::dashboard) fn update_endpoint(
        &mut self,
        endpoint: &endpoints::Endpoint,
    ) -> bool {
        if endpoint.tag != self.scope.tag
            || endpoint.ssh_identity.as_deref() != Some(self.scope.identity.as_str())
            || !endpoint.taildrop_available
        {
            return false;
        }
        let peers = offered_peers(endpoint);
        if peers != self.peers {
            self.peers = peers;
            if !self.peer_is_offered(&self.peer) {
                self.clear_drop();
            }
            self.dirty = true;
        }
        true
    }

    pub(in crate::slint_extras::dashboard) fn refresh_tasks(&mut self, state: &AppRuntime) {
        let tasks = state
            .taildrop()
            .snapshots_for_scope(self.scope.tasks, Some(&self.scope.tag));
        if self.tasks != tasks {
            self.tasks = tasks;
            self.dirty = true;
        }
    }

    fn peer_is_offered(&self, id: &str) -> bool {
        self.peers.iter().any(|(peer, _)| peer == id)
    }

    fn clear_drop(&mut self) {
        if self.drop_review.error().is_some() {
            self.feedback = None;
        }
        self.drop_review = DropReview::default();
    }

    pub(in crate::slint_extras::dashboard) fn render(
        &mut self,
        window: &SingBoxDashboard,
        lang: Lang,
    ) {
        if !self.dirty && self.rendered_lang == Some(lang) {
            return;
        }
        self.dirty = false;
        self.rendered_lang = Some(lang);
        self.displayed_files = self
            .snapshot
            .as_ref()
            .map_or_else(Vec::new, |snapshot| snapshot.files.clone());
        let tr = |key| words(lang, "taildrop", key);
        let label = |key| words(lang, "common", key);
        window
            .set_remote_taildrop_cancel_save(if self.saving { label("cancel") } else { "" }.into());
        let file = |name: &str, sender: &str, bytes: i64| TaildropRow {
            id: name.into(),
            name: name.into(),
            detail: match u64::try_from(bytes) {
                Ok(bytes) if sender.is_empty() => byte_text(bytes),
                Ok(bytes) => format!("{sender} · {}", byte_text(bytes)),
                Err(_) => sender.into(),
            }
            .into(),
            enabled: true,
            progress: -1,
            ..TaildropRow::default()
        };
        window.set_remote_taildrop_retry(!self.watching);
        window.set_remote_taildrop(TaildropModel {
            title: format!("{} · {}", tr("title"), self.scope.tag).into(),
            close: label("close").into(),
            refresh: label("refresh").into(),
            send_tab: tr("send").into(),
            inbox_tab: tr("inbox").into(),
            peer_label: tr("peerLabel").into(),
            tasks_label: tr("outgoing").into(),
            choose: tr("chooseFiles").into(),
            cancel_send: tr("cancelSend").into(),
            waiting: tr("waiting").into(),
            receiving: tr("receiving").into(),
            save: label("save").into(),
            delete: label("delete").into(),
            confirm_delete: label("confirm").into(),
            delete_all: tr("deleteAll").into(),
            delete_all_review: tr("deleteAllReview").into(),
            confirm_delete_all: tr("deleteAllConfirm").into(),
            delete_all_files: ModelRc::new(VecModel::from(
                self.delete_review
                    .iter()
                    .map(|file| SharedString::from(file.name.as_str()))
                    .collect::<Vec<_>>(),
            )),
            cancel_receive: tr("cancelReceiving").into(),
            confirm_id: self
                .confirm
                .as_ref()
                .map_or("", |file| file.name.as_str())
                .into(),
            feedback: if let Some((acknowledged, total)) = self.delete_result {
                tr(if acknowledged == total {
                    "deleteAllComplete"
                } else {
                    "deleteAllPartial"
                })
                .replace("{{deleted}}", &acknowledged.to_string())
                .replace("{{total}}", &total.to_string())
                .into()
            } else {
                self.feedback
                    .map_or("", |(section, key)| words(lang, section, key))
                    .into()
            },
            status: if !self.showing_inbox {
                if self.peers.is_empty() {
                    tr("noPeers")
                } else {
                    ""
                }
            } else if let Some(error) = self.subscription_error {
                tr(error)
            } else if self.loading {
                label("loading")
            } else if self
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.files.is_empty() && snapshot.receiving.is_empty())
            {
                tr("empty")
            } else {
                ""
            }
            .into(),
            busy: (self.showing_inbox && self.loading) || self.pending.is_some(),
            ready: true,
            show_inbox: self.showing_inbox,
            selected_peer: self.peer.as_str().into(),
            can_send: self.peer_is_offered(&self.peer),
            drop_recipient: self
                .peers
                .iter()
                .find(|(id, _)| self.drop_review.active_for(id))
                .map_or_else(String::new, |(_, name)| {
                    tr("toPeer").replace("{{peer}}", name)
                })
                .into(),
            drop_files: ModelRc::new(VecModel::from(
                self.drop_review
                    .names()
                    .map(SharedString::from)
                    .collect::<Vec<_>>(),
            )),
            drop_can_send: self.drop_review.error().is_none(),
            drop_confirm: label("confirm").into(),
            drop_cancel: label("cancel").into(),
            peers: rows(self.peers.iter().map(|(id, name)| TaildropRow {
                id: id.as_str().into(),
                name: name.as_str().into(),
                enabled: true,
                ..TaildropRow::default()
            })),
            tasks: rows(self.tasks.iter().map(|task| {
                let phase = match task.phase {
                    TaildropTaskPhase::Connecting => "connecting",
                    TaildropTaskPhase::Sending => "sending",
                    TaildropTaskPhase::Canceling => "canceling",
                    TaildropTaskPhase::Completed => "completed",
                    TaildropTaskPhase::Failed => "failed",
                    TaildropTaskPhase::Canceled => "canceled",
                };
                TaildropRow {
                    id: task.task_id.as_str().into(),
                    name: task
                        .files
                        .iter()
                        .map(|file| file.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                        .into(),
                    detail: format!(
                        "{} · {} / {}",
                        super::super::words_nested(lang, "taildrop", "taskPhase", phase),
                        byte_text(task.sent_bytes),
                        byte_text(task.total_bytes)
                    )
                    .into(),
                    enabled: !task.phase.is_terminal()
                        && task.phase != TaildropTaskPhase::Canceling,
                    progress: if task.total_bytes > 0 {
                        (u128::from(task.sent_bytes) * 100 / u128::from(task.total_bytes)).min(100)
                            as i32
                    } else {
                        -1
                    },
                    ..TaildropRow::default()
                }
            })),
            files: rows(self.snapshot.iter().flat_map(|snapshot| {
                snapshot
                    .files
                    .iter()
                    .map(|entry| file(&entry.name, &entry.sender_name, entry.size))
            })),
            inbound: rows(self.snapshot.iter().flat_map(|snapshot| {
                snapshot.receiving.iter().map(|entry| TaildropRow {
                    secondary_id: entry.sender_id.as_str().into(),
                    progress: if entry.size > 0 {
                        (i128::from(entry.received_bytes) * 100 / i128::from(entry.size))
                            .clamp(0, 100) as i32
                    } else {
                        0
                    },
                    ..file(&entry.name, &entry.sender_name, entry.size)
                })
            })),
            ..TaildropModel::default()
        });
        window.set_remote_taildrop_open(true);
    }

    fn admit(&mut self, action: TaildropAction, name: &str, sender: &str) -> Option<Request> {
        if self.pending.is_some() {
            return None;
        }
        if matches!(
            action,
            TaildropAction::DeleteAll | TaildropAction::ConfirmDeleteAll
        ) {
            if !self.showing_inbox || self.loading || self.snapshot.is_none() {
                return None;
            }
            self.confirm = None;
            if action == TaildropAction::DeleteAll {
                self.delete_result = None;
                self.feedback = None;
                self.delete_review = self
                    .displayed_files
                    .iter()
                    .filter(|file| {
                        !file.name.is_empty() && same_inbox_file(&self.displayed_files, file)
                    })
                    .cloned()
                    .collect();
                if self.delete_review.is_empty() {
                    self.feedback = Some(("taildrop", "errUnavailable"));
                }
                return None;
            }
            let files = std::mem::take(&mut self.delete_review);
            return (!files.is_empty()).then_some(Request::DeleteAll(files));
        }
        self.delete_review.clear();
        if name.is_empty() {
            return None;
        }
        if !self.showing_inbox && self.peer == name && self.peer_is_offered(name) {
            match action {
                TaildropAction::Send if !self.drop_review.active_for(name) => {
                    return Some(Request::Send(name.into(), SendFiles::Picker));
                }
                TaildropAction::ConfirmDrop => {
                    return self
                        .drop_review
                        .confirm(name)
                        .map(|files| Request::Send(name.into(), files));
                }
                _ => {}
            }
        }
        if !self.showing_inbox || self.loading {
            return None;
        }
        let snapshot = self.snapshot.as_ref()?;
        let previously_confirmed = self.confirm.take();
        match action {
            TaildropAction::Save => snapshot
                .files
                .iter()
                .find(|entry| entry.name == name && entry.size >= 0)
                .cloned()
                .map(Request::Save),
            TaildropAction::Delete => {
                let file = snapshot
                    .files
                    .iter()
                    .find(|entry| entry.name == name)?
                    .clone();
                if previously_confirmed.as_ref() == Some(&file) {
                    Some(Request::Delete(file))
                } else {
                    self.confirm = Some(file);
                    None
                }
            }
            TaildropAction::CancelReceive if !sender.is_empty() => {
                let request = Request::Cancel {
                    sender: sender.into(),
                    name: name.into(),
                };
                request.offered(snapshot).then_some(request)
            }
            _ => None,
        }
    }
}

fn offered_peers(endpoint: &endpoints::Endpoint) -> Vec<(String, String)> {
    endpoint
        .peers
        .iter()
        .filter_map(|peer| Some((peer.taildrop_id.clone()?, peer.label.clone())))
        .collect()
}

fn send_file_error(code: &str) -> &'static str {
    if code == "TAILDROP_TOO_MANY_FILES" {
        "errTooManyFiles"
    } else {
        "errRead"
    }
}

impl DashboardHost {
    pub(in crate::slint_extras::dashboard) fn open_remote_taildrop(
        &self,
        window: &SingBoxDashboard,
        activity: &Arc<Mutex<ActivityView>>,
        peer: Option<&str>,
    ) {
        if !presented(window) || window.get_page() != tools::PAGE || window.get_tool_type() != 2 {
            return;
        }
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        let selected = window.get_tool_endpoint();
        let admitted = activity.lock().ok().and_then(|mut view| {
            if view.remote_taildrop.is_some() {
                return None;
            }
            let authority = view.authority.as_ref()?.clone();
            let DashboardSource::Remote(server) = &authority.source else {
                return None;
            };
            if authority.page != tools::PAGE
                || !authority.presentation.is_current()
                || unlocked_stamp() != Some(authority.privacy)
                || view.tool_run.is_some()
            {
                return None;
            }
            let endpoint = view
                .rendered
                .as_ref()?
                .2
                .endpoints
                .iter()
                .find(|endpoint| {
                    endpoint.key == selected.as_str() && endpoint.taildrop_available
                })?;
            let identity = endpoint.ssh_identity.as_ref().filter(|id| !id.is_empty())?;
            let peers = offered_peers(endpoint);
            if peer.is_some_and(|id| !peers.iter().any(|(peer, _)| peer == id)) {
                return None;
            }
            let scope = Scope {
                visible: Presentation::new(),
                authority: authority.clone(),
                tag: endpoint.tag.clone(),
                identity: identity.clone(),
                tasks: runtime.taildrop().dashboard_scope(),
            };
            let client = remote_client(&runtime, server);
            let inbox = view
                .remote_taildrop
                .insert(Inbox::new(scope.clone(), peer, peers));
            inbox.render(window, self.panel_language());
            Some((scope, client))
        });
        if let Some((scope, client)) = admitted {
            self.watch_remote_inbox(scope, client, activity);
        }
    }

    fn watch_remote_inbox(
        &self,
        scope: Scope,
        client: Client,
        activity: &Arc<Mutex<ActivityView>>,
    ) {
        let activity = Arc::downgrade(activity);
        self.executor.spawn(async move {
            let watch = watch_inbox(&scope, &client, &activity);
            scope
                .authority
                .presentation
                .while_current(scope.visible.while_current(watch))
                .await;
        });
    }

    pub(in crate::slint_extras::dashboard) fn remote_taildrop_file_dropped(
        &self,
        window: &SingBoxDashboard,
        activity: &Mutex<ActivityView>,
        path: &std::path::Path,
    ) {
        if !presented(window)
            || window.get_page() != tools::PAGE
            || window.get_tool_type() != 2
            || !window.get_vpn_auth().ticket.is_empty()
        {
            return;
        }
        let Some(privacy) = unlocked_stamp() else {
            return;
        };
        let Ok(mut view) = activity.lock() else {
            return;
        };
        let ActivityView {
            target,
            remote_taildrop,
            ..
        } = &mut *view;
        let Some(inbox) = remote_taildrop.as_mut() else {
            return;
        };
        let model = window.get_remote_taildrop();
        if inbox.scope.authority.privacy != privacy
            || !inbox.scope.visible.is_current()
            || !target
                .as_ref()
                .is_some_and(|target| inbox.scope.authority.authorizes(target))
            || inbox.showing_inbox
            || inbox.pending.is_some()
            || !model.ready
            || model.show_inbox
            || !model.can_send
            || model.selected_peer.as_str() != inbox.peer
            || !inbox
                .peers
                .iter()
                .any(|(id, name)| id == &inbox.peer && !name.is_empty())
        {
            return;
        }
        inbox.drop_review.add(&inbox.peer, path);
        inbox.feedback = inbox
            .drop_review
            .error()
            .map(|code| ("taildrop", send_file_error(code)));
        inbox.dirty = true;
        inbox.render(window, self.panel_language());
    }

    pub(in crate::slint_extras::dashboard) fn remote_inbox_action(
        &self,
        window: &SingBoxDashboard,
        activity: &Arc<Mutex<ActivityView>>,
        action: TaildropAction,
        name: &str,
        sender: &str,
    ) {
        if action == TaildropAction::Close {
            if let Ok(mut view) = activity.lock() {
                view.remote_taildrop = None;
            }
            window.set_remote_taildrop_open(false);
            window.set_remote_taildrop(TaildropModel::default());
            return;
        }
        if !presented(window) || !window.get_remote_taildrop_open() || unlocked_stamp().is_none() {
            return;
        }
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        if action == TaildropAction::Refresh {
            let retry = activity.lock().ok().and_then(|mut view| {
                let target = view.target.clone()?;
                let inbox = view.remote_taildrop.as_mut()?;
                let scope = &inbox.scope;
                let DashboardSource::Remote(server) = &scope.authority.source else {
                    return None;
                };
                if !scope.visible.is_current()
                    || !scope.authority.authorizes(&target)
                    || unlocked_stamp() != Some(scope.authority.privacy)
                {
                    return None;
                }
                let restart = (scope.clone(), remote_client(&runtime, server));
                if !inbox.resume_subscription() {
                    return None;
                }
                inbox.render(window, self.panel_language());
                Some(restart)
            });
            if let Some((scope, client)) = retry {
                self.watch_remote_inbox(scope, client, activity);
            }
            return;
        }
        let admitted = activity.lock().ok().and_then(|mut view| {
            let inbox = view.remote_taildrop.as_mut()?;
            match action {
                TaildropAction::Inbox | TaildropAction::Outgoing => {
                    if action == TaildropAction::Inbox {
                        inbox.clear_drop();
                    }
                    inbox.showing_inbox = action == TaildropAction::Inbox;
                    inbox.feedback = None;
                    inbox.delete_result = None;
                    inbox.confirm = None;
                }
                TaildropAction::SelectPeer
                    if inbox.peer_is_offered(name) && inbox.pending.is_none() =>
                {
                    if inbox.peer != name {
                        inbox.clear_drop();
                    }
                    inbox.peer = name.into();
                }
                TaildropAction::CancelDrop if inbox.pending.is_none() => inbox.clear_drop(),
                TaildropAction::CancelSend => {
                    let _ = cancel_scoped_send(&runtime, inbox.scope.tasks, &inbox.scope.tag, name);
                    inbox.refresh_tasks(&runtime);
                }
                _ => {}
            }
            if action == TaildropAction::CancelSave && inbox.saving {
                if let Some(pending) = inbox.pending.take() {
                    pending.revoke();
                }
                inbox.saving = false;
                inbox.dirty = true;
                inbox.render(window, self.panel_language());
                return None;
            }
            let request = inbox.admit(action, name, sender);
            inbox.dirty = true;
            let flight = Presentation::new();
            if request.is_some() {
                inbox.pending = Some(flight.clone());
                inbox.saving = matches!(request, Some(Request::Save(_)));
                inbox.feedback = None;
                inbox.delete_result = None;
            }
            inbox.render(window, self.panel_language());
            let DashboardSource::Remote(server) = &inbox.scope.authority.source else {
                return None;
            };
            Some((
                inbox.scope.clone(),
                remote_client(&runtime, server),
                request?,
                flight,
            ))
        });
        if let Some((scope, client, request, flight)) = admitted {
            let activity = Arc::downgrade(activity);
            self.executor.spawn(async move {
                let work = run_request(&scope, &activity, &runtime, &client, request, &flight);
                if let Some(Some(result)) = scope
                    .visible
                    .while_current(flight.while_current(work))
                    .await
                {
                    if let Some(activity) = activity.upgrade() {
                        scope.with_view(&activity, |inbox| {
                            if !inbox
                                .pending
                                .as_ref()
                                .is_some_and(|current| flight.same_as(current))
                            {
                                return;
                            }
                            inbox.pending = None;
                            inbox.saving = false;
                            inbox.dirty = true;
                            inbox.feedback = match result {
                                Ok(Completion::Idle) => None,
                                Ok(Completion::Deleted {
                                    acknowledged,
                                    total,
                                }) => {
                                    inbox.delete_result = Some((acknowledged, total));
                                    None
                                }
                                Err(error) => Some(("taildrop", error)),
                            };
                        });
                    }
                }
            });
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum InboxStreamEnd {
    OwnerGone,
    PrivacyUnavailable,
    Eof,
    Failed { message: &'static str, retry: bool },
}

impl InboxStreamEnd {
    fn error(error: Error, message: &'static str) -> Self {
        let retry = match error {
            Error::Address | Error::Credential => false,
            Error::Status(code) => !matches!(
                Code::from_i32(i32::from(code)),
                Code::NotFound
                    | Code::PermissionDenied
                    | Code::Unimplemented
                    | Code::Unauthenticated
            ),
            _ => true,
        };
        Self::Failed { message, retry }
    }
}

async fn watch_inbox(scope: &Scope, client: &Client, activity: &Weak<Mutex<ActivityView>>) {
    loop {
        let end = read_inbox(scope, client, activity).await;
        let (retry, error) = match end {
            InboxStreamEnd::OwnerGone => return,
            InboxStreamEnd::Eof | InboxStreamEnd::PrivacyUnavailable => (true, None),
            InboxStreamEnd::Failed { message, retry } => (retry, Some(message)),
        };
        let updated = activity
            .upgrade()
            .and_then(|view| scope.with_owner(&view, |inbox| inbox.end_subscription(retry, error)));
        if !retry || updated.is_none() {
            return;
        }
        tokio::time::sleep(STREAM_RETRY_DELAY).await;
    }
}

async fn read_inbox(
    scope: &Scope,
    client: &Client,
    activity: &Weak<Mutex<ActivityView>>,
) -> InboxStreamEnd {
    let current = || {
        activity
            .upgrade()
            .is_some_and(|view| scope.with_view(&view, |_| ()).is_some())
    };
    if !current() {
        return InboxStreamEnd::PrivacyUnavailable;
    }
    match scope.read_permission(client, None).await {
        Ok(true) => {}
        Ok(false) => {
            return InboxStreamEnd::Failed {
                message: "errUnavailable",
                retry: false,
            }
        }
        Err(error) => return InboxStreamEnd::error(error, "errApi"),
    }
    if !current() {
        return InboxStreamEnd::PrivacyUnavailable;
    }
    let mut stream = match client
        .open::<daemon::TaildropInbox>(
            "SubscribeTaildropInbox",
            daemon::SubscribeTaildropInboxRequest {
                endpoint_tag: scope.tag.clone(),
            },
        )
        .await
    {
        Ok(stream) => stream,
        Err(error) => return InboxStreamEnd::error(error, "errApi"),
    };
    let mut next = match tokio::time::timeout(SNAPSHOT_TIMEOUT, stream.next()).await {
        Ok(next) => next,
        Err(_) => return InboxStreamEnd::error(Error::Timeout, "errApi"),
    };
    loop {
        let snapshot = match next {
            Ok(Some(snapshot)) => snapshot,
            Ok(None) => return InboxStreamEnd::Eof,
            Err(error) => return InboxStreamEnd::error(error, "errCall"),
        };
        if snapshot.endpoint_tag != scope.tag {
            return InboxStreamEnd::Failed {
                message: "errCall",
                retry: false,
            };
        }
        let Some(view) = activity.upgrade() else {
            return InboxStreamEnd::OwnerGone;
        };
        let Some(mark) = scope.with_view(&view, |inbox| {
            let mark = !inbox.marked_read
                && (!snapshot.files.is_empty() || !snapshot.receiving.is_empty());
            if inbox
                .confirm
                .as_ref()
                .is_some_and(|file| !snapshot.files.contains(file))
            {
                inbox.confirm = None;
            }
            inbox.snapshot = Some(snapshot);
            inbox.loading = false;
            inbox.subscription_error = None;
            inbox.dirty = true;
            mark
        }) else {
            return InboxStreamEnd::PrivacyUnavailable;
        };
        if mark
            && client
                .acknowledge(
                    "MarkTaildropInboxRead",
                    daemon::MarkTaildropInboxReadRequest {
                        endpoint_tag: scope.tag.clone(),
                    },
                )
                .await
                .is_ok()
        {
            let _ = scope.with_view(&view, |inbox| inbox.marked_read = true);
        }
        drop(view);
        next = stream.next().await;
    }
}

async fn run_request(
    scope: &Scope,
    activity: &Weak<Mutex<ActivityView>>,
    runtime: &AppRuntime,
    client: &Client,
    request: Request,
    flight: &Presentation,
) -> Result<Completion, &'static str> {
    let still_offered = |reviewed_file: Option<&daemon::TaildropFile>| {
        activity.upgrade().is_some_and(|activity| {
            scope.with_view(&activity, |view| {
                flight.is_current()
                    && view
                        .pending
                        .as_ref()
                        .is_some_and(|operation| flight.same_as(operation))
                    && match (&request, reviewed_file) {
                        (Request::Send(peer, _), _) => {
                            view.peer == *peer && view.peer_is_offered(peer)
                        }
                        (Request::DeleteAll(_), Some(file)) => {
                            view.showing_inbox
                                && view
                                    .snapshot
                                    .as_ref()
                                    .is_some_and(|snapshot| same_inbox_file(&snapshot.files, file))
                        }
                        (Request::DeleteAll(_), None) => {
                            view.showing_inbox && view.snapshot.is_some()
                        }
                        _ => view
                            .snapshot
                            .as_ref()
                            .is_some_and(|snapshot| request.offered(snapshot)),
                    }
            }) == Some(true)
        })
    };
    let peer = match &request {
        Request::Send(peer, _) => Some(peer.as_str()),
        _ => None,
    };
    if !still_offered(None) || !scope.permits(client, peer).await || !still_offered(None) {
        return Err("errUnavailable");
    }
    let tag = scope.tag.clone();
    match &request {
        Request::Send(peer, selection) => {
            if !runtime.taildrop().can_start() {
                return Err("errBusy");
            }
            let files = selection
                .open(runtime)
                .await
                .map_err(|code| send_file_error(&code))?;
            if files.is_empty() {
                return Ok(Completion::Idle);
            }
            if !still_offered(None)
                || !scope.permits(client, Some(peer)).await
                || !still_offered(None)
            {
                return Err("errUnavailable");
            }
            let activity = activity.upgrade().ok_or("errUnavailable")?;
            let DashboardSource::Remote(server) = &scope.authority.source else {
                return Err("errUnavailable");
            };
            let connection = remote_client(runtime, server);
            let tag = tag.clone();
            scope
                .with_view(&activity, |view| {
                    if !flight.is_current()
                        || !view
                            .pending
                            .as_ref()
                            .is_some_and(|current| flight.same_as(current))
                    {
                        return Err("errUnavailable");
                    }
                    let target = tag.clone();
                    let response = start_scoped_send(
                        runtime,
                        SendTarget {
                            scope: scope.tasks,
                            server_id: tag,
                            peer_stable_id: peer.clone(),
                        },
                        files,
                        move |peer, declarations| async move {
                            connection
                                .server
                                .target
                                .taildrop_send(connection.language, target, peer, declarations)
                                .await
                        },
                        Some(scope.visible.0.subscribe()),
                        NativeTasks,
                    );
                    if response.success {
                        Ok(Completion::Idle)
                    } else if response.code.as_deref() == Some("TAILDROP_BUSY") {
                        Err("errBusy")
                    } else {
                        Err("errCall")
                    }
                })
                .ok_or("errUnavailable")?
        }
        Request::Save(file) => {
            let selected = select_save_destination(runtime, &file.name)
                .await
                .map_err(|_| "errWrite")?;
            let Some(destination) = selected else {
                return Ok(Completion::Idle);
            };
            if !still_offered(None) || !scope.permits(client, None).await || !still_offered(None) {
                return Err("errUnavailable");
            }
            let stream = client
                .open::<daemon::DownloadTaildropFileChunk>(
                    "DownloadTaildropFile",
                    daemon::DownloadTaildropFileRequest {
                        endpoint_tag: tag,
                        name: file.name.clone(),
                    },
                )
                .await
                .map_err(|_| "errCall")?;
            let size = u64::try_from(file.size).map_err(|_| "errCall")?;
            let chunks = futures::stream::unfold(stream, |mut stream| async move {
                match tokio::time::timeout(std::time::Duration::from_secs(30), stream.next()).await
                {
                    Ok(Ok(Some(chunk))) => Some((Ok(chunk), stream)),
                    Ok(Ok(None)) => None,
                    _ => Some((
                        Err(std::io::Error::other(
                            "Taildrop download stream ended incorrectly",
                        )),
                        stream,
                    )),
                }
            });
            let staged = stage_download(&destination, size, chunks)
                .await
                .map_err(|_| "errWrite")?;
            let activity = activity.upgrade().ok_or("errUnavailable")?;
            scope
                .with_view(&activity, |view| {
                    if !flight.is_current()
                        || !view
                            .pending
                            .as_ref()
                            .is_some_and(|current| flight.same_as(current))
                        || !view
                            .snapshot
                            .as_ref()
                            .is_some_and(|snapshot| request.offered(snapshot))
                    {
                        return Err("errUnavailable");
                    }
                    staged.publish(&destination).map_err(|_| "errWrite")?;
                    // Publish the receipt under the same lock that serializes cancellation.
                    view.pending = None;
                    view.saving = false;
                    view.feedback = Some(("taildrop", "saved"));
                    view.dirty = true;
                    Ok(Completion::Idle)
                })
                .ok_or("errUnavailable")?
        }
        Request::Delete(file) => delete_file(client, &tag, file)
            .await
            .map(|_| Completion::Idle),
        Request::DeleteAll(files) => {
            let mut acknowledged = 0;
            for file in files {
                if !still_offered(None) {
                    break;
                }
                if still_offered(Some(file)) && delete_file(client, &tag, file).await.is_ok() {
                    acknowledged += 1;
                    if let Some(activity) = activity.upgrade() {
                        scope.with_view(&activity, |view| {
                            if let Some(snapshot) = view.snapshot.as_mut() {
                                snapshot.files.retain(|candidate| candidate != file);
                                view.dirty = true;
                            }
                        });
                    }
                }
            }
            Ok(Completion::Deleted {
                acknowledged,
                total: files.len(),
            })
        }
        Request::Cancel { sender, name } => client
            .acknowledge(
                "CancelTaildropReceiving",
                daemon::CancelTaildropReceivingRequest {
                    endpoint_tag: tag,
                    sender_id: sender.clone(),
                    name: name.clone(),
                },
            )
            .await
            .map(|_| Completion::Idle)
            .map_err(|_| "errCall"),
    }
}

async fn delete_file(
    client: &Client,
    tag: &str,
    file: &daemon::TaildropFile,
) -> Result<(), &'static str> {
    client
        .acknowledge(
            "DeleteTaildropFile",
            daemon::DeleteTaildropFileRequest {
                endpoint_tag: tag.into(),
                name: file.name.clone(),
            },
        )
        .await
        .map_err(|_| "errCall")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_discards_only_the_inbox_and_does_not_duplicate_the_watcher() {
        use crate::{logging::ui_lease::LogPrivacyStamp, runtime::taildrop::TaildropRuntime};

        let tasks = TaildropRuntime::default();
        let task_scope = tasks.dashboard_scope();
        let server = Arc::new(super::super::Server {
            id: 1,
            name: "Example".into(),
            target: super::super::Target::parse("https://dashboard.example.test", "").unwrap(),
        });
        let scope = Scope {
            authority: ConnectionAuthority {
                source: DashboardSource::Remote(server),
                privacy: LogPrivacyStamp::new(1, false),
                page: tools::PAGE,
                presentation: Presentation::new(),
                log_clock: None,
            },
            visible: Presentation::new(),
            tag: "tailnet".into(),
            identity: "node-one".into(),
            tasks: task_scope,
        };
        let task = tasks
            .start_scoped_task(
                task_scope,
                "tailnet".into(),
                "peer-one".into(),
                vec![("upload.txt".into(), 4)],
            )
            .unwrap();
        let mut inbox = Inbox::new(
            scope.clone(),
            Some("peer-one"),
            vec![("peer-one".into(), "Peer".into())],
        );
        inbox.tasks.push(task.snapshot);
        let old_file = daemon::TaildropFile {
            name: "received.txt".into(),
            ..Default::default()
        };
        inbox.snapshot = Some(daemon::TaildropInbox {
            files: vec![old_file.clone()],
            ..Default::default()
        });
        inbox.confirm = Some(old_file.clone());
        inbox.delete_review.push(old_file);

        inbox.end_subscription(true, None);
        assert!(
            inbox.snapshot.is_none() && inbox.confirm.is_none() && inbox.delete_review.is_empty()
        );
        assert!(!inbox.resume_subscription());

        inbox.end_subscription(false, Some("errApi"));
        assert!(inbox.resume_subscription());
        assert!(!inbox.resume_subscription());
        assert!(inbox.scope.same(&scope));
        assert_eq!(inbox.peer, "peer-one");
        assert_eq!(
            inbox.tasks,
            tasks.snapshots_for_scope(task_scope, Some("tailnet"))
        );
    }

    #[test]
    fn inbox_retries_transport_loss_but_stops_denied_subscriptions() {
        assert_eq!(
            InboxStreamEnd::error(Error::Unreachable, "errCall"),
            InboxStreamEnd::Failed {
                message: "errCall",
                retry: true
            }
        );
        assert_eq!(
            InboxStreamEnd::error(Error::Status(Code::PermissionDenied as u8), "errApi"),
            InboxStreamEnd::Failed {
                message: "errApi",
                retry: false
            }
        );
    }

    #[test]
    fn remote_inbox_mutations_match_sender_and_snapshot_identity() {
        let original = daemon::TaildropFile {
            name: "photo.jpg".into(),
            size: 77,
            modified_at: 10,
            ..Default::default()
        };
        let incoming = daemon::TaildropReceivingFile {
            name: original.name.clone(),
            sender_id: "alice".into(),
            ..Default::default()
        };
        let mut snapshot = daemon::TaildropInbox {
            files: vec![original.clone()],
            receiving: vec![incoming],
            ..Default::default()
        };
        let save = Request::Save(original.clone());
        let delete = Request::Delete(original);
        assert!(save.offered(&snapshot));
        assert!(delete.offered(&snapshot));
        assert!(Request::Cancel {
            name: "photo.jpg".into(),
            sender: "alice".into()
        }
        .offered(&snapshot));
        assert!(!Request::Cancel {
            name: "photo.jpg".into(),
            sender: "bob".into()
        }
        .offered(&snapshot));
        snapshot.files[0].modified_at = 11;
        assert!(!save.offered(&snapshot));
        assert!(!delete.offered(&snapshot));
    }

    #[test]
    fn bulk_delete_matches_reviewed_metadata_without_adopting_new_files() {
        let original = daemon::TaildropFile {
            name: "photo.jpg".into(),
            sender_name: "Alice".into(),
            size: 77,
            modified_at: 10,
        };
        let remaining = daemon::TaildropFile {
            name: "notes".into(),
            ..original.clone()
        };
        let replacement = daemon::TaildropFile {
            modified_at: 12,
            ..original.clone()
        };
        let new_file = daemon::TaildropFile {
            name: "new".into(),
            ..original.clone()
        };
        let reviewed = [original.clone(), remaining.clone()];
        let current = [replacement, new_file, remaining.clone()];
        let selected = reviewed
            .iter()
            .filter(|file| same_inbox_file(&current, file))
            .collect::<Vec<_>>();
        assert_eq!(selected, [&remaining]);
        assert!(!same_inbox_file(
            &[remaining.clone(), remaining.clone()],
            &remaining
        ));
        assert!(!same_inbox_file(&[], &original));
    }
}
