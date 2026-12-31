//! Local node drafts and actions. Only an explicit write passes a saved
//! revision to the existing server transaction. The node catalog never
//! contains credentials, provider URLs, or the original import document.

mod batch;
pub(super) use batch::measurement_ids;
mod form;
mod identity;
mod schema;
mod staged;

pub(super) fn protocol_title(id: &str) -> Option<&'static str> {
    schema::PROTOCOLS
        .iter()
        .find(|protocol| protocol.id == id)
        .map(|protocol| protocol.title.as_str())
}
pub(super) use batch::fallback_options;
pub(super) use form::{
    choice, detour_options, inherited_proxy_interface, interface_options, Options,
};

use super::{
    view::{runtime, Owner},
    words,
};
use crate::{
    commands::{
        config::{project_unlocked_ui_view, with_log_view_privacy},
        proxy::{probe_outbound_for_runtime, OutboundProbeVerdict},
        server::{
            self, merge_manual_fields as merge_fields, mesh_native::MeshProtocol, ManualServerEdit,
            ManualServerEditReceipt, ManualServerEditStatus,
        },
        subscription, system,
    },
    i18n::{self, Lang},
    logging::ui_lease::LogPrivacyStamp,
    response::ApiResponse,
    runtime::{
        config::{ConfigPublicationCursor, ConfigPublicationRead, IdentityConflicts},
        AppRuntime,
    },
};
use form::Form;
use polaris_config_engine::user_config::dns_constants::DIRECT_SERVER_ID;
#[cfg(any(mobile, test))]
use polaris_slint_desktop_surface::ConnectionAction;
use polaris_slint_desktop_surface::{
    pages::{MeshIntent, NodeEditorIntent, PageIntent, SubscriptionIntent, TaildropIntent},
    ApplicationPage, Dashboard, MeshAction, NodeEditorAction as Action, NodeEditorButton as Button,
    NodeEditorModel as Model, SubscriptionAction, SubscriptionDraft, TaildropAction,
};
use schema::label;
use serde_json::Value;
use slint::{Model as _, ModelRc, SharedString, VecModel};
use tokio::runtime::Handle;
use tokio::sync::oneshot;

type Key = &'static str;
const CHANGED: Key = "home.pendingHotConflict";
const SAVE_FAILED: Key = "common.saveFailed";

#[cfg(any(mobile, test))]
fn mobile_connect_hint(action: ConnectionAction, lang: Lang) -> Option<&'static str> {
    match action {
        ConnectionAction::Disconnect | ConnectionAction::Reconnect => None,
        ConnectionAction::Connect => Some(""),
        ConnectionAction::CancelConnect => Some(label(lang, "home.statusStarting")),
        ConnectionAction::Unavailable => Some(label(lang, "prerequisite.readyUnknown")),
    }
}

#[derive(Default)]
pub(super) struct NodeEditor {
    page: Option<Screen>,
    batch: Option<batch::Selection>,
    revision: u64,
    confirm_discard: bool,
    import_format: ImportFormat,
    notice: Option<Key>,
    card_action: bool,
    import_failure: Option<ImportFailure>,
    request: Option<oneshot::Receiver<Result<Completion, Key>>>,
    custom_probe: Option<CustomProbeRequest>,
    interfaces: Option<oneshot::Receiver<Vec<system::NetworkInterfaceInfo>>>,
    language: Option<Lang>,
    identity_entry: identity::IdentityEntry,
    #[cfg(desktop)]
    desktop_add_context: Option<(Lang, bool)>,
}

struct CustomProbeRequest {
    revision: u64,
    privacy: LogPrivacyStamp,
    result: oneshot::Receiver<OutboundProbeVerdict>,
}

enum Screen {
    Add,
    Menu(Selected),
    Form(Box<Form>),
    Remove {
        target: Selected,
        options: Options,
        fallback: String,
    },
    BatchRemove {
        ids: Vec<String>,
        persisted: Vec<String>,
        drafts: Option<staged::Removal>,
        options: Options,
        fallback: String,
    },
    Paste,
    Preview(Preview),
    Identity(identity::IdentityForm),
}

struct Selected {
    id: String,
    name: String,
    mesh: Option<MeshProtocol>,
    subscription_mesh: bool,
    editable: bool,
    removable: bool,
    can_clone: bool,
    draft: Option<staged::Removal>,
}

struct Preview {
    rows: Vec<Value>,
    skipped: usize,
    unsupported: usize,
    warnings: Vec<String>,
}

#[derive(Default, PartialEq, Eq)]
enum ImportFormat {
    #[default]
    Empty,
    Links(usize),
    SubscriptionLink,
    Clash,
    Base64,
    Unknown,
}

impl ImportFormat {
    fn detect(text: &str, allow_subscription_hint: bool) -> Self {
        let text = text.trim();
        if text.is_empty() {
            return Self::Empty;
        }
        let links = text
            .lines()
            .filter(|line| polaris_net_stack::share_link::is_supported_share_url(line.trim()))
            .count();
        // A single bare HTTP(S) URL can also be an anonymous proxy node.
        // Offer the subscription editor without changing local parsing.
        if allow_subscription_hint
            && links == 1
            && !text.contains(['@', '#', '\\'])
            && !text.chars().any(|ch| ch.is_whitespace() || ch.is_control())
            && super::subscriptions::valid_subscription_url(text)
        {
            return Self::SubscriptionLink;
        }
        if links != 0 {
            return Self::Links(links);
        }
        if text.lines().any(|line| {
            line.trim_start()
                .strip_prefix("proxies")
                .is_some_and(|rest| rest.trim_start().starts_with(':'))
        }) {
            return Self::Clash;
        }
        if text.len() >= 24
            && !text.contains('\n')
            && text.chars().all(|ch| {
                ch.is_ascii_alphanumeric() || ch.is_whitespace() || matches!(ch, '+' | '/' | '=')
            })
        {
            return Self::Base64;
        }
        Self::Unknown
    }

    fn hint(&self, lang: Lang, desktop: bool) -> String {
        if let Self::Links(count) = self {
            return words(lang, "import", "detLinks").replace("{{n}}", &count.to_string());
        }
        if !desktop {
            return String::new();
        }
        let key = match self {
            Self::SubscriptionLink => "detSub",
            Self::Clash => "detClash",
            Self::Base64 => "detBase64",
            Self::Unknown => "detUnknown",
            _ => return String::new(),
        };
        words(lang, "import", key).to_owned()
    }
}

enum Completion {
    Preview {
        privacy: LogPrivacyStamp,
        file_source: Option<SharedString>,
        result: Option<Result<Preview, ImportFailure>>,
    },
    Write(ManualServerEditReceipt, Action, Option<String>),
    Reverted {
        count: usize,
    },
    IdentityPreview(u64, IdentityConflicts),
    IdentitySave(Result<identity::IdentitySaved, Key>),
    IdentityReadback(bool),
}

fn button(lang: Lang, action: Action, text: Key, primary: bool) -> Button {
    Button {
        action,
        label: label(lang, text).into(),
        primary,
        ..Default::default()
    }
}

fn add_entries(has_subscriptions: bool) -> impl Iterator<Item = (Action, Key, bool)> {
    [
        (Action::Create, "nodes.manualAdd", true),
        (Action::Mesh, "nodes.meshAddAccess", false),
        (Action::ImportNodes, "nodes.manualImport", false),
        (Action::AddSubscription, "nodes.addSubscription", false),
    ]
    .into_iter()
    .filter(move |(action, _, _)| *action != Action::AddSubscription || has_subscriptions)
}

fn read_at<T>(
    owner: &AppRuntime,
    revision: u64,
    project: impl FnOnce(&Value) -> Option<T>,
) -> Result<T, Key> {
    project_unlocked_ui_view(|| {
        owner.config().with_current(|config| {
            if owner.config().saved_revision() == revision {
                project(config)
            } else {
                None
            }
        })
    })
    .map_err(|_| "common.configLoadFail")?
    .ok_or(CHANGED)
}

fn saved_row<'a>(config: &'a Value, id: &str) -> Option<&'a Value> {
    config["servers"]
        .as_array()?
        .iter()
        .find(|s| s["id"].as_str() == Some(id))
}

impl Selected {
    fn read(config: &Value, id: &str) -> Option<Self> {
        Self::from_row(saved_row(config, id)?)
    }

    fn from_row(row: &Value) -> Option<Self> {
        let name = row["name"].as_str()?.to_owned();
        let manual = row["subscriptionId"].as_str().is_none_or(str::is_empty);
        let protocol = row["protocol"].as_str()?;
        let mesh = MeshProtocol::from_row(row);
        let subscription_mesh = MeshProtocol::from_subscription(row).is_some();
        let ordinary = schema::PROTOCOLS.iter().any(|item| item.id == protocol);
        Some(Self {
            id: row["id"].as_str()?.to_owned(),
            name,
            mesh,
            subscription_mesh,
            editable: mesh.is_some() || subscription_mesh || ordinary,
            removable: manual && ordinary && mesh.is_none(),
            can_clone: server::cloneable_server(row),
            draft: None,
        })
    }

    #[cfg(any(mobile, test))]
    fn account_control(&self, lang: Lang) -> Option<Button> {
        if self.mesh != Some(MeshProtocol::Tailscale) {
            return None;
        }
        let mut control = button(lang, Action::TailscaleAccount, "ts.accountActions", false);
        if self.draft.is_none() {
            control.key = self.id.as_str().into();
        } else {
            control.blocked_reason = label(lang, "home.stagedOnlyBlocked").into();
        }
        Some(control)
    }

    #[cfg(any(mobile, test))]
    fn matches_account_target(&self, id: &str) -> bool {
        self.mesh == Some(MeshProtocol::Tailscale) && self.draft.is_none() && self.id == id
    }
}

#[cfg(desktop)]
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct CardActions {
    pub copy_link: bool,
    pub duplicate: bool,
    pub edit: bool,
    pub more: bool,
}

#[cfg(desktop)]
pub(super) fn card_actions(
    row: &Value,
    kind: Option<polaris_config_engine::user_config::server_config::Protocol>,
) -> CardActions {
    let Some(node) = Selected::from_row(row) else {
        return CardActions::default();
    };
    // The codec decides which protocols have a share URL. Encode only on click.
    let copy_link =
        node.mesh.is_none() && kind.is_some_and(polaris_net_stack::share_link::supports_share_url);
    CardActions {
        copy_link,
        duplicate: node.can_clone,
        edit: node.editable,
        more: node.removable || node.mesh == Some(MeshProtocol::Tailscale),
    }
}

fn unlocked() -> bool {
    project_unlocked_ui_view(|| Ok::<_, ()>(Some(())))
        .ok()
        .flatten()
        .is_some()
}

enum ImportFailure {
    Label(Key),
    NaiveTrust(String),
}

async fn preview(owner: &AppRuntime, lang: Lang, text: String) -> Result<Preview, ImportFailure> {
    if text.trim().is_empty() {
        return Err(ImportFailure::Label("import.errEmpty"));
    }
    import_preview(subscription::parse_native_local_import(owner, text, lang).await)
}

fn import_preview(response: ApiResponse<Value>) -> Result<Preview, ImportFailure> {
    if !response.success {
        // The parser marks its localized, safe trust diagnostic explicitly.
        // Other parse errors can include arbitrary source text.
        return Err(match (response.code.as_deref(), response.error) {
            (Some("IMPORT_NAIVE_TRUST_UNSUPPORTED"), Some(error)) => {
                ImportFailure::NaiveTrust(error)
            }
            _ => ImportFailure::Label("import.failed"),
        });
    }
    let mut parsed = response.data.ok_or(ImportFailure::Label("import.failed"))?;
    let rows = parsed["nodes"]
        .as_array_mut()
        .map(std::mem::take)
        .filter(|rows| !rows.is_empty())
        .ok_or(ImportFailure::Label("import.errNoNodes"))?;
    let count = |key: &str| parsed["stats"][key].as_u64().unwrap_or(0) as usize;
    Ok(Preview {
        rows,
        skipped: count("skipped").saturating_add(count("failed")),
        unsupported: count("unsupported"),
        warnings: parsed["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|warning| warning.as_str().map(str::to_owned))
            .collect(),
    })
}

impl NodeEditor {
    #[cfg(desktop)]
    pub(super) fn drop_file(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        path: &std::path::Path,
    ) -> bool {
        if ui.get_page() != ApplicationPage::Nodes
            || ui.get_privacy_covered()
            || ui.get_node_identity_conflicted()
            || ui.get_pending_model().open
            || !ui.get_node_editor_model().show_paste
            || !matches!(self.page, Some(Screen::Paste))
            || self.request.is_some()
        {
            return false;
        }
        let lang = i18n::runtime_lang(Some(&runtime(owner)));
        if self
            .begin_import_preview(
                owner,
                executor,
                lang,
                true,
                subscription::read_dropped_native_local_import(path.to_owned()),
            )
            .is_err()
        {
            return false;
        }
        self.notice = None;
        self.import_failure = None;
        self.render(ui, lang);
        true
    }

    pub(super) fn clear(&mut self, ui: &Dashboard) {
        *self = Self::default();
        ui.set_node_editor_model(Model::default());
        ui.set_node_batch(Default::default());
    }

    fn finish_card_action(&mut self, ui: &Dashboard, lang: Lang, message: Option<Key>) {
        self.page = None;
        self.card_action = false;
        self.notice = None;
        if let Some(key) = message {
            ui.set_action_feedback(label(lang, key).into());
        }
    }

    pub fn refresh(&mut self, ui: &Dashboard, owner: &Owner, executor: &Handle, visible: bool) {
        if ui.get_privacy_covered() || ui.get_page() != ApplicationPage::Nodes {
            if self.page.is_some() || self.batch.is_some() {
                self.clear(ui);
            } else {
                self.identity_entry = Default::default();
                if !ui.get_node_batch().open_label.is_empty() {
                    ui.set_node_batch(Default::default());
                }
            }
            return;
        }
        if !visible {
            return;
        }
        let state = runtime(owner);
        let lang = i18n::runtime_lang(Some(&state));
        self.publish_batch(ui, &state, lang);
        #[cfg(desktop)]
        {
            let has_subscriptions = ui.get_subscription_editor_available();
            let context = Some((lang, has_subscriptions));
            if self.desktop_add_context != context {
                self.desktop_add_context = context;
                let actions = add_entries(has_subscriptions)
                    .map(|(action, text, primary)| button(lang, action, text, primary))
                    .collect::<Vec<_>>();
                ui.set_node_desktop_add_actions(ModelRc::new(VecModel::from(actions)));
            }
        }
        if !matches!(self.page, Some(Screen::Identity(_))) {
            self.identity_entry.refresh(ui, owner, executor, lang);
        }
        if self.page.is_none() {
            return;
        }
        let mut update = self.language != Some(lang);
        #[cfg(mobile)]
        if matches!(self.page, Some(Screen::Menu(_))) {
            let connect = ui
                .get_node_editor_model()
                .controls
                .iter()
                .find(|button| button.action == Action::Connect);
            update |= connect.as_ref().map(|item| item.blocked_reason.as_str())
                != mobile_connect_hint(ui.get_home_actions().connection, lang);
        }
        if let Some(request) = self.interfaces.as_mut() {
            match request.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => {}
                result => {
                    self.interfaces = None;
                    if let (Ok(interfaces), Some(Screen::Form(editor))) =
                        (result, self.page.as_mut())
                    {
                        editor.interfaces = interfaces;
                        update |= editor.section_visible("advanced");
                    }
                }
            }
        }
        if let Some(probe) = self.custom_probe.as_mut() {
            match probe.result.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => {}
                result => {
                    let revision = probe.revision;
                    let privacy = probe.privacy;
                    self.custom_probe = None;
                    update = true;
                    if with_log_view_privacy(|stamp| stamp) == Some(privacy) {
                        if let Some(Screen::Form(editor)) = self.page.as_mut() {
                            editor.finish_custom_probe(
                                revision,
                                result.unwrap_or(OutboundProbeVerdict::Indeterminate),
                            );
                        }
                    }
                }
            }
        }
        if let Some(request) = self.request.as_mut() {
            match request.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => {}
                result => {
                    self.request = None;
                    update = true;
                    match result.unwrap_or(Err(SAVE_FAILED)) {
                        Err(key) if self.card_action => {
                            self.finish_card_action(ui, lang, Some(key));
                            return;
                        }
                        Err(key) => self.notice = Some(key),
                        Ok(Completion::IdentityPreview(revision, preview)) => {
                            if let Some(Screen::Identity(form)) = self.page.as_mut() {
                                if state.config().saved_revision() == revision {
                                    form.accept(revision, preview);
                                } else {
                                    form.invalidate();
                                    self.notice = Some(identity::STALE);
                                    self.load_identity(owner, executor);
                                }
                            }
                        }
                        Ok(Completion::IdentitySave(result)) => {
                            if let Some(Screen::Identity(form)) = self.page.as_mut() {
                                form.invalidate();
                                match result {
                                    Ok(saved) => self.notice = Some(saved.message()),
                                    Err(key) => self.notice = Some(key),
                                }
                                form.saved = result.ok();
                                if matches!(result, Err(identity::STALE)) {
                                    self.load_identity(owner, executor);
                                }
                            }
                        }
                        Ok(Completion::IdentityReadback(readback)) => {
                            if let Some(Screen::Identity(form)) = self.page.as_mut() {
                                if let Some(saved) = form.saved.as_mut() {
                                    saved.readback = readback;
                                    self.notice = Some(saved.message());
                                }
                            }
                        }
                        Ok(Completion::Preview {
                            privacy,
                            file_source,
                            result,
                        }) => {
                            if with_log_view_privacy(|stamp| stamp) == Some(privacy) {
                                if let Some(source) = file_source {
                                    self.import_format =
                                        ImportFormat::detect(source.as_str(), false);
                                    ui.set_node_import_draft(source);
                                }
                                match result {
                                    Some(Ok(preview)) => self.page = Some(Screen::Preview(preview)),
                                    Some(Err(error)) => self.import_failure = Some(error),
                                    None => {}
                                }
                            }
                        }
                        Ok(Completion::Reverted { count }) => {
                            self.clear(ui);
                            let message = if count == 1 {
                                words(lang, "home", "pendingRevertedOne").to_owned()
                            } else {
                                words(lang, "nodes", "batchDeleteOk")
                                    .replace("{{count}}", &count.to_string())
                            };
                            ui.invoke_show_toast(message.into());
                            return;
                        }
                        Ok(Completion::Write(receipt, action, clone_name)) => {
                            let skipped_warp = receipt
                                .import
                                .as_ref()
                                .map_or(0, |import| import.skipped_warp);
                            if receipt.affected == 0 && skipped_warp != 0 {
                                self.notice = Some("nodes.importSingletonAllSkipped");
                                self.render(ui, lang);
                                return;
                            }
                            let added_scope = if receipt.affected == 0 {
                                None
                            } else if let Some(import) = &receipt.import {
                                Some(match import.endpoints {
                                    0 => "manual",
                                    count if count == receipt.affected => "mesh",
                                    _ => "all",
                                })
                            } else {
                                match (&self.page, action) {
                                    (Some(Screen::Form(form)), Action::Save) => form.added_scope(),
                                    _ => None,
                                }
                            };
                            self.clear(ui);
                            let mut message = match receipt.status {
                                ManualServerEditStatus::NativeCleanupUnknown => {
                                    words(lang, "home", "pendingNativeCleanupUnknown").to_owned()
                                }
                                ManualServerEditStatus::DurabilityPending => {
                                    words(lang, "home", "pendingHotDurabilityPending").to_owned()
                                }
                                ManualServerEditStatus::Pending => {
                                    words(lang, "home", "pendingSavedStillNeedsApply").to_owned()
                                }
                                ManualServerEditStatus::Staged => {
                                    words(lang, "home", "stagedOnlyHint").to_owned()
                                }
                                ManualServerEditStatus::Unchanged => String::new(),
                                _ if action == Action::ConfirmRemove => {
                                    words(lang, "nodes", "deleteSuccess").to_owned()
                                }
                                _ if action == Action::BatchConfirm => {
                                    words(lang, "nodes", "batchDeleteOk")
                                        .replace("{{count}}", &receipt.affected.to_string())
                                }
                                _ if action == Action::CommitImport && skipped_warp == 0 => {
                                    words(lang, "nodes", "importOk")
                                        .replace("{{count}}", &receipt.affected.to_string())
                                }
                                _ if action == Action::CommitImport => String::new(),
                                _ if action == Action::Duplicate => {
                                    words(lang, "nodes", "cloneSuccess").replace(
                                        "{{name}}",
                                        clone_name.as_deref().unwrap_or_default(),
                                    )
                                }
                                _ => words(lang, "common", "saved").to_owned(),
                            };
                            if skipped_warp != 0 {
                                let result = if receipt.status == ManualServerEditStatus::Staged {
                                    "importSingletonStaged"
                                } else {
                                    "importSingletonSkipped"
                                };
                                if !message.is_empty() {
                                    message.push('\n');
                                }
                                message.push_str(
                                    &words(lang, "nodes", result)
                                        .replace("{{count}}", &receipt.affected.to_string())
                                        .replace("{{skipped}}", &skipped_warp.to_string()),
                                );
                            }
                            if let Some(error) = receipt.draft_discard_error {
                                if !message.is_empty() {
                                    message.push('\n');
                                }
                                message.push_str(label(lang, staged::discard_error(error)));
                            }
                            let completed = matches!(
                                receipt.status,
                                ManualServerEditStatus::SavedOffline
                                    | ManualServerEditStatus::Applied
                            ) && skipped_warp == 0
                                && receipt.draft_discard_error.is_none();
                            if completed {
                                ui.invoke_show_toast(message.as_str().into());
                            }
                            if let Some(scope) = added_scope {
                                super::nodes::reveal_added_scope(
                                    ui,
                                    scope.into(),
                                    (!completed).then_some(message),
                                );
                            } else if !completed {
                                ui.set_action_feedback(message.into());
                            }
                            return;
                        }
                    }
                }
            }
        }
        if self.request.is_none() {
            if let Some(Screen::Identity(form)) = self.page.as_mut() {
                if form
                    .revision
                    .is_some_and(|revision| state.config().saved_revision() != revision)
                {
                    form.invalidate();
                    self.notice = Some(identity::STALE);
                    self.load_identity(owner, executor);
                    update = true;
                }
            }
        }
        if update {
            self.render(ui, lang);
        }
    }

    fn show_form(
        &mut self,
        owner: &AppRuntime,
        proto: &str,
        id: &str,
        mobile: bool,
    ) -> Result<(), Key> {
        // Bind the form to the exact publication that supplied its fields and choices.
        let (revision, editor) = project_unlocked_ui_view(|| {
            let snapshot = owner.config().observe_published_projection(
                &mut ConfigPublicationCursor::default(),
                |config| {
                    let base = if id.is_empty() {
                        &Value::Null
                    } else {
                        saved_row(config, id)?
                    };
                    Form::new(
                        config,
                        base,
                        base["protocol"].as_str().unwrap_or(proto),
                        mobile,
                    )
                },
            );
            match snapshot {
                ConfigPublicationRead::Snapshot {
                    revision,
                    value: Some(editor),
                } if id.is_empty() || revision == self.revision => Ok(Some((revision, editor))),
                _ => Err(CHANGED),
            }
        })?
        .ok_or(CHANGED)?;
        self.revision = revision;
        self.custom_probe = None;
        self.page = Some(Screen::Form(Box::new(editor)));
        Ok(())
    }

    fn read_interfaces(&mut self, executor: &Handle) {
        if self.interfaces.is_some() {
            return;
        }
        let (tx, rx) = oneshot::channel();
        self.interfaces = Some(rx);
        executor.spawn(async move {
            let _ = tx.send(system::list_network_interfaces().await.unwrap_or_default());
        });
    }

    pub fn open_tunnel(&mut self, ui: &Dashboard, owner: &Owner, proto: &str) {
        if ui.get_privacy_covered()
            || ui.get_page() != ApplicationPage::Nodes
            || ui.get_node_identity_conflicted()
            || !form::protocol(proto).is_some_and(schema::Protocol::tunnel)
        {
            return;
        }
        let state = runtime(owner);
        let lang = i18n::runtime_lang(Some(&state));
        match self.show_form(&state, proto, "", ui.get_viewport().mobile) {
            Ok(()) => self.render(ui, lang),
            Err(key) => ui.set_action_feedback(label(lang, key).into()),
        }
    }

    pub fn intent(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        displayed: u64,
        intent: NodeEditorIntent,
    ) -> Option<PageIntent> {
        let action = intent.action;
        if action == Action::Discard
            || ui.get_privacy_covered()
            || ui.get_page() != ApplicationPage::Nodes
        {
            self.clear(ui);
            return None;
        }
        if self.request.is_some() {
            return None;
        }
        if ui.get_node_identity_conflicted()
            && !matches!(
                action,
                Action::ReviewIdentity
                    | Action::ReloadIdentity
                    | Action::SaveIdentity
                    | Action::Cancel
                    | Action::Change
            )
        {
            return None;
        }
        let state = runtime(owner);
        let lang = i18n::runtime_lang(Some(&state));
        let mobile = ui.get_viewport().mobile;
        if action != Action::ChooseSection || !mobile {
            self.notice = None;
        }
        self.import_failure = None;
        if matches!(
            action,
            Action::BatchOpen
                | Action::BatchClose
                | Action::BatchToggle
                | Action::BatchAll
                | Action::BatchCopy
                | Action::BatchMeasure
                | Action::BatchDelete
        ) {
            let next = self.apply_batch(ui, owner, lang, displayed, action, &intent.key);
            self.publish_batch(ui, &state, lang);
            self.render(ui, lang);
            return match next {
                Ok(next) => next,
                Err(key) => {
                    ui.set_action_feedback(label(lang, key).into());
                    None
                }
            };
        }
        if action == Action::BatchConfirm {
            if let Some(Screen::BatchRemove { ids, .. }) = self.page.as_ref() {
                let visible = batch::visible_ids(ui);
                if displayed != self.revision || ids.iter().any(|id| !visible.contains(id)) {
                    self.notice = Some(CHANGED);
                    self.render(ui, lang);
                    return None;
                }
            }
        }
        let desktop_card = cfg!(desktop)
            && self.page.is_none()
            && self.batch.is_none()
            && matches!(action, Action::CopyLink | Action::Duplicate | Action::Edit);
        if desktop_card {
            if !ui.get_node_rows().iter().any(|row| {
                row.id.as_str() == intent.key
                    && match action {
                        Action::CopyLink => row.desktop_copy_link,
                        Action::Duplicate => row.desktop_duplicate,
                        Action::Edit => row.desktop_edit,
                        _ => false,
                    }
            }) {
                return None;
            }
            match read_at(&state, displayed, |config| {
                Selected::read(config, &intent.key)
            }) {
                Ok(node) => {
                    // Enter the existing action state without presenting its menu.
                    self.revision = displayed;
                    self.page = Some(Screen::Menu(node));
                    self.card_action = true;
                }
                Err(key) => {
                    ui.set_action_feedback(label(lang, key).into());
                    return None;
                }
            }
        }
        #[cfg(mobile)]
        if action == Action::Connect {
            if matches!(self.page, Some(Screen::Menu(_)))
                && ui.get_home_actions().connection == ConnectionAction::Connect
            {
                let status = state.proxy().status();
                if !status.running && !status.starting && !status.lifecycle_busy {
                    self.clear(ui);
                    return Some(PageIntent::Connect);
                }
            }
            return None;
        }
        #[cfg(mobile)]
        if action == Action::TailscaleAccount {
            let Some(Screen::Menu(node)) = self.page.as_ref() else {
                return None;
            };
            if !node.matches_account_target(&intent.key) || !unlocked() {
                return None;
            }
            if displayed != self.revision || state.config().saved_revision() != self.revision {
                self.notice = Some(CHANGED);
                self.render(ui, lang);
                return None;
            }
            let draft = polaris_slint_desktop_surface::MeshDraft {
                revision: self.revision.to_string().into(),
                ..Default::default()
            };
            self.clear(ui);
            return Some(PageIntent::Mesh(MeshIntent {
                action: MeshAction::OpenTsAccount,
                id: intent.key,
                draft,
            }));
        }
        if action == Action::Cancel {
            if matches!(self.page, Some(Screen::BatchRemove { .. })) {
                self.page = None;
                ui.set_node_editor_model(Model::default());
                self.publish_batch(ui, &state, lang);
                return None;
            }
            if self.confirm_discard {
                self.confirm_discard = false;
            } else if matches!(self.page.as_ref(), Some(Screen::Form(form)) if form.dirty)
                || matches!(self.page, Some(Screen::Preview(_)))
                || self.import_format != ImportFormat::Empty
                    && matches!(self.page, Some(Screen::Paste))
            {
                self.confirm_discard = true;
            } else {
                self.clear(ui);
                return None;
            }
        } else if let Some(Screen::Menu(node)) = &self.page {
            if action == Action::Edit && node.subscription_mesh && node.draft.is_none() {
                let id = node.id.clone();
                self.clear(ui);
                return Some(PageIntent::Mesh(MeshIntent {
                    action: MeshAction::EditSubscription,
                    id,
                    draft: Default::default(),
                }));
            }
            if let Some(protocol) = node.mesh.filter(|_| node.draft.is_none()) {
                let next = match action {
                    Action::Edit => Some(PageIntent::Mesh(MeshIntent {
                        action: if protocol == MeshProtocol::Warp {
                            MeshAction::OpenWarp
                        } else {
                            MeshAction::Edit
                        },
                        id: node.id.clone(),
                        draft: Default::default(),
                    })),
                    Action::Files if protocol == MeshProtocol::Tailscale => {
                        Some(PageIntent::Taildrop(TaildropIntent {
                            action: TaildropAction::Open,
                            id: node.id.clone(),
                            detail: String::new(),
                        }))
                    }
                    #[cfg(target_os = "ios")]
                    Action::TailscaleExit
                        if protocol == MeshProtocol::Tailscale && node.editable =>
                    {
                        Some(PageIntent::Mesh(MeshIntent {
                            action: MeshAction::OpenTsExit,
                            id: node.id.clone(),
                            draft: Default::default(),
                        }))
                    }
                    _ => None,
                };
                if next.is_some() {
                    self.clear(ui);
                    return next;
                }
            }
        }
        // The desktop submenu is presentation only. A direct subscription
        // command must not leave a synthetic Add page behind if it is busy.
        let desktop_add = cfg!(desktop)
            && intent.key == "desktop-add-menu"
            && self.page.is_none()
            && self.batch.is_none()
            && add_entries(ui.get_subscription_editor_available())
                .any(|(offered, _, _)| action == offered);
        if action == Action::AddSubscription
            && (desktop_add
                || matches!(self.page, Some(Screen::Add))
                || (matches!(self.page, Some(Screen::Paste))
                    && !self.confirm_discard
                    && self.import_format == ImportFormat::SubscriptionLink))
            && ui.get_subscription_editor_available()
        {
            // The text may have changed since the URL was first recognized.
            let mut draft = SubscriptionDraft::default();
            if matches!(self.page, Some(Screen::Paste)) {
                draft.url = ui.get_node_import_draft().trim().into();
            }
            return Some(PageIntent::Subscription(SubscriptionIntent {
                action: SubscriptionAction::OpenAdd,
                id: String::new(),
                draft,
                replacement: None,
            }));
        }
        if desktop_add {
            self.page = Some(Screen::Add);
        }
        if action == Action::Mesh && matches!(self.page, Some(Screen::Add)) {
            self.clear(ui);
            return Some(PageIntent::Mesh(MeshIntent {
                action: MeshAction::Open,
                id: String::new(),
                draft: Default::default(),
            }));
        }
        if action == Action::More
            && !ui
                .get_node_rows()
                .iter()
                .any(|row| row.id.as_str() == intent.key)
        {
            return None;
        }
        if action != Action::Cancel {
            match self.apply(owner, executor, lang, displayed, intent, mobile) {
                Ok(true) if action == Action::CopyLink => {
                    ui.invoke_show_toast(label(lang, "nodes.copyLinkOk").into());
                    if desktop_card {
                        self.finish_card_action(ui, lang, None);
                        return None;
                    }
                }
                Ok(false) if desktop_card => {
                    self.finish_card_action(ui, lang, None);
                    return None;
                }
                Ok(false) => return None,
                Ok(true) => {
                    if desktop_card && action == Action::Edit {
                        self.card_action = false;
                    }
                }
                Err(error) if desktop_card => {
                    self.finish_card_action(ui, lang, Some(error));
                    return None;
                }
                Err(error) if self.page.is_none() || desktop_add => {
                    if desktop_add {
                        self.clear(ui);
                    }
                    ui.set_action_feedback(label(lang, error).into());
                    return None;
                }
                Err(error) => {
                    self.notice = Some(error);
                    if action == Action::Save {
                        if let Some(Screen::Form(editor)) = self.page.as_mut() {
                            if editor.reveal_validation_group(error) == Some("advanced") {
                                self.read_interfaces(executor);
                            }
                        }
                    }
                }
            }
        }
        self.render(ui, lang);
        None
    }

    fn apply(
        &mut self,
        owner: &Owner,
        executor: &Handle,
        lang: Lang,
        displayed: u64,
        intent: NodeEditorIntent,
        mobile: bool,
    ) -> Result<bool, Key> {
        let state = &*runtime(owner);
        let NodeEditorIntent { action, key, value } = intent;
        let key = key.as_str();
        match action {
            Action::ReviewIdentity if self.page.is_none() && self.identity_entry.openable() => {
                self.page = Some(Screen::Identity(Default::default()));
                self.load_identity(owner, executor);
            }
            Action::ReloadIdentity => match self.page.as_mut() {
                Some(Screen::Identity(form)) if form.saved.is_some() => {
                    let owner = owner.clone();
                    self.begin_blocking(executor, move || {
                        Ok(Completion::IdentityReadback(identity::read_saved(&owner)))
                    });
                }
                Some(Screen::Identity(form)) => {
                    form.invalidate();
                    self.load_identity(owner, executor);
                }
                _ => return Ok(false),
            },
            Action::SaveIdentity => {
                let Some(Screen::Identity(form)) = &self.page else {
                    return Ok(false);
                };
                let Some(request) = form.request() else {
                    return Ok(false);
                };
                let Some(privacy) = with_log_view_privacy(|stamp| stamp) else {
                    return Ok(false);
                };
                let owner = owner.clone();
                self.begin_blocking(executor, move || {
                    Ok(Completion::IdentitySave(identity::save(
                        &owner, &request, privacy,
                    )))
                });
            }
            Action::Add if self.page.is_none() => {
                self.page = Some(Screen::Add);
            }
            Action::More if self.page.is_none() => {
                let selected =
                    read_at(state, displayed, |config| Some(Selected::read(config, key)))?;
                let node = match selected {
                    Some(saved) => saved,
                    None => staged::only_node(state, displayed, key)?,
                };
                self.revision = displayed;
                self.page = Some(Screen::Menu(node));
            }
            Action::Edit => {
                let Some(Screen::Menu(node)) = &self.page else {
                    return Ok(false);
                };
                if node.draft.is_some() || !node.editable {
                    return Err(CHANGED);
                }
                self.show_form(state, "", &node.id.clone(), mobile)?;
                if matches!(&self.page, Some(Screen::Form(form)) if form.section_visible("advanced"))
                {
                    self.read_interfaces(executor);
                }
            }
            Action::Create if matches!(self.page, Some(Screen::Add)) => {
                self.show_form(state, "vless", "", mobile)?;
            }
            Action::CopyLink => {
                let Some(Screen::Menu(node)) = &self.page else {
                    return Ok(false);
                };
                if node.draft.is_some() {
                    return Err("home.stagedOnlyHint");
                }
                let link = project_unlocked_ui_view(|| {
                    server::export_saved_server_url(state, self.revision, &node.id).map(Some)
                })
                .ok()
                .flatten()
                .ok_or("nodes.copyLinkUnsupported")?;
                super::write_clipboard(&link).map_err(|_| "common.copyFail")?;
            }
            Action::Remove => {
                let Some(Screen::Menu(node)) = &self.page else {
                    return Ok(false);
                };
                let options = if node.draft.is_some() {
                    Vec::new()
                } else {
                    if !node.removable {
                        return Err(CHANGED);
                    }
                    batch::fallback_options(
                        state,
                        self.revision,
                        lang,
                        std::slice::from_ref(&node.id),
                    )?
                };
                let Some(Screen::Menu(target)) = self.page.take() else {
                    unreachable!()
                };
                self.page = Some(Screen::Remove {
                    target,
                    options,
                    fallback: String::new(),
                });
            }
            Action::Change => {
                if self.confirm_discard {
                    return Ok(false);
                }
                match self.page.as_mut() {
                    Some(Screen::Form(editor)) if key == "custom-probe" => {
                        if self.custom_probe.is_some() {
                            return Ok(false);
                        }
                        let privacy = project_unlocked_ui_view(|| {
                            Ok::<_, ()>(with_log_view_privacy(|stamp| stamp))
                        });
                        let Ok(Some(privacy)) = privacy else {
                            return Ok(false);
                        };
                        if let Some((revision, outbound, is_endpoint)) = editor.custom_probe_input()
                        {
                            let owner = owner.clone();
                            let (tx, result) = oneshot::channel();
                            self.custom_probe = Some(CustomProbeRequest {
                                revision,
                                privacy,
                                result,
                            });
                            executor.spawn(async move {
                                if with_log_view_privacy(|stamp| stamp) != Some(privacy) {
                                    return;
                                }
                                let verdict = probe_outbound_for_runtime(
                                    &runtime(&owner),
                                    outbound,
                                    is_endpoint,
                                )
                                .await;
                                let _ = tx.send(verdict);
                            });
                        }
                        return Ok(true);
                    }
                    Some(Screen::Form(editor)) if key == "tailcat-keypair" => {
                        return editor.tailcat_keypair();
                    }
                    Some(Screen::Form(editor)) => return Ok(editor.change(key, &value)),
                    Some(Screen::Paste) if key == "import-draft" => {
                        let format = ImportFormat::detect(&value, true);
                        if self.import_format == format {
                            return Ok(false);
                        }
                        self.import_format = format;
                    }
                    Some(Screen::Identity(form)) => return Ok(form.change(key, &value)),
                    Some(
                        Screen::Remove {
                            options, fallback, ..
                        }
                        | Screen::BatchRemove {
                            options, fallback, ..
                        },
                    ) if key == "fallback"
                        && (value.is_empty() || options.iter().any(|(id, _)| id == &value)) =>
                    {
                        *fallback = value;
                    }
                    _ => {}
                }
            }
            Action::ChooseSection => {
                if self.confirm_discard {
                    return Ok(false);
                }
                let Some(Screen::Form(editor)) = self.page.as_mut() else {
                    return Ok(false);
                };
                if !editor.show_section(key) {
                    return Ok(false);
                }
                if key == "advanced" && editor.section_visible("advanced") {
                    self.read_interfaces(executor);
                }
            }
            Action::ImportNodes if matches!(self.page, Some(Screen::Add | Screen::Preview(_))) => {
                self.page = Some(Screen::Paste);
            }
            Action::ReadFile | Action::Preview if matches!(self.page, Some(Screen::Paste)) => {
                #[cfg(target_os = "ios")]
                let attachment = crate::slint_ios::active_attachment();
                self.begin_import_preview(
                    owner,
                    executor,
                    lang,
                    action == Action::ReadFile,
                    async move {
                        if action == Action::ReadFile {
                            subscription::read_native_local_import(
                                lang,
                                #[cfg(target_os = "ios")]
                                attachment,
                            )
                            .await
                        } else {
                            Ok(Some(value))
                        }
                    },
                )?;
            }
            Action::Save
            | Action::Duplicate
            | Action::ConfirmRemove
            | Action::BatchConfirm
            | Action::CommitImport => {
                let (edit, drafts) = match (&self.page, action) {
                    (Some(Screen::Form(editor)), Action::Save) => (Some(editor.edit()?), None),
                    (Some(Screen::Menu(node)), Action::Duplicate)
                        if node.can_clone && node.draft.is_none() =>
                    {
                        let name =
                            words(lang, "nodes", "cloneName").replace("{{name}}", &node.name);
                        (
                            Some(ManualServerEdit::Duplicate {
                                id: node.id.clone(),
                                name,
                            }),
                            None,
                        )
                    }
                    (
                        Some(Screen::Remove {
                            target,
                            options,
                            fallback,
                        }),
                        Action::ConfirmRemove,
                    ) => {
                        if !options.is_empty() && fallback.is_empty() {
                            return Err("nodes.use");
                        }
                        let edit = target.draft.is_none().then(|| ManualServerEdit::Delete {
                            id: target.id.clone(),
                            fallback: (!fallback.is_empty()).then(|| fallback.clone()),
                        });
                        (edit, target.draft.clone())
                    }
                    (
                        Some(Screen::BatchRemove {
                            persisted,
                            drafts,
                            options,
                            fallback,
                            ..
                        }),
                        Action::BatchConfirm,
                    ) => {
                        if !options.is_empty() && fallback.is_empty() {
                            return Err("nodes.use");
                        }
                        let edit =
                            (!persisted.is_empty()).then(|| ManualServerEdit::DeleteSelected {
                                ids: persisted.clone(),
                                fallback: (!fallback.is_empty()).then(|| fallback.clone()),
                            });
                        (edit, drafts.clone())
                    }
                    (Some(Screen::Preview(parsed)), Action::CommitImport) => {
                        // The preview only parses input. Admission against saved nodes starts here.
                        self.revision = state.config().saved_revision();
                        (Some(ManualServerEdit::Import(parsed.rows.clone())), None)
                    }
                    _ => return Ok(false),
                };
                let owner = owner.clone();
                let revision = self.revision;
                self.begin(executor, async move {
                    let state = runtime(&owner);
                    if !unlocked() || state.config().saved_revision() != revision {
                        return Err(CHANGED);
                    }
                    let Some(edit) = edit else {
                        let count = drafts
                            .map(|drafts| drafts.discard(&state))
                            .transpose()?
                            .unwrap_or(0);
                        return Ok(Completion::Reverted { count });
                    };
                    let clone_name = match &edit {
                        ManualServerEdit::Duplicate { name, .. } => Some(name.clone()),
                        _ => None,
                    };
                    let receipt =
                        Box::pin(server::edit_manual_server(&state, revision, edit, drafts))
                            .await
                            .map_err(|error| {
                                if state.config().saved_revision() != revision
                                    || error == server::NODE_EDIT_CONFLICT
                                {
                                    CHANGED
                                } else if error == server::NODE_EDIT_PENDING {
                                    "home.stagedOnlyHint"
                                } else if matches!(
                                    action,
                                    Action::ConfirmRemove | Action::BatchConfirm
                                ) {
                                    "nodes.deleteFail"
                                } else if action == Action::CommitImport {
                                    "import.failed"
                                } else if action == Action::Duplicate {
                                    "nodes.cloneFail"
                                } else {
                                    super::mesh::inbound::validation_key(&error)
                                        .unwrap_or(SAVE_FAILED)
                                }
                            })?;
                    Ok(Completion::Write(receipt, action, clone_name))
                });
            }
            Action::KeepEditing => self.confirm_discard = false,
            _ => {}
        }
        Ok(true)
    }

    fn begin_import_preview(
        &mut self,
        owner: &Owner,
        executor: &Handle,
        lang: Lang,
        source_is_file: bool,
        input: impl std::future::Future<Output = Result<Option<String>, Key>> + Send + 'static,
    ) -> Result<(), Key> {
        let privacy = with_log_view_privacy(|stamp| stamp).ok_or(CHANGED)?;
        let owner = owner.clone();
        self.begin(executor, async move {
            let input = input.await;
            let (file_source, result) = if with_log_view_privacy(|stamp| stamp) == Some(privacy) {
                match input {
                    Ok(Some(raw)) => {
                        let file_source = source_is_file.then(|| SharedString::from(raw.as_str()));
                        let result = preview(&runtime(&owner), lang, raw).await;
                        (file_source, Some(result))
                    }
                    Ok(None) => (None, None),
                    Err(key) => (None, Some(Err(ImportFailure::Label(key)))),
                }
            } else {
                (None, None)
            };
            Ok(Completion::Preview {
                privacy,
                file_source,
                result,
            })
        });
        Ok(())
    }

    fn begin(
        &mut self,
        executor: &Handle,
        task: impl std::future::Future<Output = Result<Completion, Key>> + Send + 'static,
    ) {
        let (tx, rx) = oneshot::channel();
        self.request = Some(rx);
        executor.spawn(async move {
            let _ = tx.send(task.await);
        });
    }

    fn begin_blocking(
        &mut self,
        executor: &Handle,
        task: impl FnOnce() -> Result<Completion, Key> + Send + 'static,
    ) {
        let (tx, rx) = oneshot::channel();
        self.request = Some(rx);
        executor.spawn_blocking(move || {
            let _ = tx.send(task());
        });
    }

    fn load_identity(&mut self, owner: &Owner, executor: &Handle) {
        let owner = owner.clone();
        self.begin_blocking(executor, move || {
            let revision = runtime(&owner).config().saved_revision();
            identity::read_preview(&owner)
                .map(|preview| Completion::IdentityPreview(revision, preview))
        });
    }

    fn render(&mut self, ui: &Dashboard, lang: Lang) {
        if self.card_action {
            return;
        }
        let Some(page) = self.page.as_ref() else {
            return;
        };
        self.language = Some(lang);
        let tr = |key: &str| SharedString::from(label(lang, key));
        let mut model = Model {
            open: true,
            busy: self.request.is_some(),
            notice: self.notice.map_or_else(SharedString::default, |msg| {
                // Codec details are not an unrestricted channel for endpoint data.
                let text = label(lang, msg);
                if text == msg || text.contains("{{") {
                    tr(SAVE_FAILED)
                } else {
                    text.into()
                }
            }),
            close_label: tr("common.cancel"),
            keep_import_draft: matches!(page, Screen::Paste | Screen::Preview(_)),
            ..Default::default()
        };
        if let Some(failure) = &self.import_failure {
            model.notice = match failure {
                ImportFailure::Label(key) => tr(key),
                ImportFailure::NaiveTrust(message) => message.as_str().into(),
            };
        }
        let mut controls: Vec<Button> = Vec::new();
        let mut add = |action, text, primary| controls.push(button(lang, action, text, primary));
        if self.confirm_discard {
            let importing = matches!(page, Screen::Paste | Screen::Preview(_));
            model.heading = tr(if importing {
                "import.discardTitle"
            } else {
                "node.discardTitle"
            });
            model.instructions = tr(if importing {
                "import.discardMsg"
            } else {
                "node.discardMsg"
            });
            add(Action::KeepEditing, "common.edit", true);
            add(Action::Discard, "node.discard", false);
        } else {
            match page {
                Screen::Add => {
                    model.menu = true;
                    model.heading = tr("nodes.add");
                    for (action, name, primary) in
                        add_entries(ui.get_subscription_editor_available())
                    {
                        add(action, name, primary);
                    }
                }
                Screen::Menu(node) => {
                    model.menu = true;
                    model.heading = node.name.as_str().into();
                    if node.draft.is_some() {
                        model.instructions = tr("home.stagedOnlyHint");
                        add(Action::Remove, "common.delete", false);
                    } else {
                        if node.editable {
                            add(Action::Edit, "common.edit", true);
                        }
                        if node.can_clone {
                            add(Action::Duplicate, "nodes.clone", false);
                        }
                        if node.mesh == Some(MeshProtocol::Tailscale) {
                            add(Action::Files, "meshJoin.taildrop", false);
                            #[cfg(target_os = "ios")]
                            if node.editable {
                                add(Action::TailscaleExit, "home.tsExitPickDevice", false);
                            }
                        }
                        if node.mesh.is_none() {
                            add(Action::CopyLink, "nodes.copyLink", false);
                        }
                        if node.removable {
                            add(Action::Remove, "common.delete", false);
                        }
                    }
                    #[cfg(mobile)]
                    controls.extend(node.account_control(lang));
                    if ui.get_viewport().mobile {
                        #[cfg(any(mobile, test))]
                        if let Some(hint) =
                            mobile_connect_hint(ui.get_home_actions().connection, lang)
                        {
                            let mut connect =
                                button(lang, Action::Connect, "mobileHome.connect", false);
                            connect.blocked_reason = hint.into();
                            controls.push(connect);
                        }
                        controls.sort_by_key(|item| match item.action {
                            Action::Connect => 1,
                            Action::CopyLink => 2,
                            Action::TailscaleAccount => 3,
                            Action::Files | Action::TailscaleExit => 4,
                            Action::Duplicate => 5,
                            Action::Edit => 6,
                            _ => 7,
                        });
                    }
                }
                Screen::Form(editor) => {
                    model.heading = if editor.id.is_empty() {
                        tr("node.addTitle")
                    } else {
                        tr("node.editTitle")
                    };
                    let probing = self.custom_probe.is_some();
                    let mut fields = editor.controls(lang);
                    if let Some(groups) = editor.mobile_groups(lang, probing) {
                        model.groups = ModelRc::new(VecModel::from(groups));
                        model.endpoint_label = words(lang, "node", "serverPort").into();
                    } else {
                        let current = editor.section();
                        let labels = &super::locale_catalog(lang)["node"]["formGroup"];
                        model.section = current.into();
                        model.sections = ModelRc::new(VecModel::from(
                            editor
                                .sections()
                                .into_iter()
                                .map(|section| Button {
                                    action: Action::ChooseSection,
                                    label: labels[section].as_str().unwrap_or("").into(),
                                    key: section.into(),
                                    primary: section == current,
                                    ..Default::default()
                                })
                                .collect::<Vec<_>>(),
                        ));
                        fields.extend(editor.custom_probe_control(lang, probing));
                    }
                    model.fields = ModelRc::new(VecModel::from(fields));
                    add(Action::Save, "common.save", true);
                }
                Screen::Remove {
                    options, fallback, ..
                }
                | Screen::BatchRemove {
                    options, fallback, ..
                } => {
                    model.heading = tr("common.delete");
                    let confirm = match page {
                        Screen::Remove { target, .. } => {
                            model.instructions = words(lang, "nodes", "deleteConfirmMobile")
                                .replace("{{name}}", &target.name)
                                .into();
                            Action::ConfirmRemove
                        }
                        Screen::BatchRemove { ids, .. } => {
                            model.instructions = words(lang, "nodes", "batchDeleteConfirmMobile")
                                .replace("{{count}}", &ids.len().to_string())
                                .into();
                            Action::BatchConfirm
                        }
                        _ => unreachable!(),
                    };
                    if !options.is_empty() {
                        let mut choices =
                            vec![(String::new(), words(lang, "nodes", "use").to_owned())];
                        choices.extend(options.clone());
                        model.fields = ModelRc::new(VecModel::from(vec![form::choice(
                            "fallback",
                            words(lang, "nodes", "currentExit"),
                            fallback,
                            choices,
                        )]));
                    }
                    if options.is_empty() || !fallback.is_empty() {
                        add(confirm, "common.delete", true);
                    }
                }
                Screen::Paste => {
                    model.heading = tr("import.title");
                    model.instructions = tr("import.landHint");
                    model.show_paste = true;
                    model.paste_label = tr("import.pasteLabel");
                    model.paste_placeholder = tr("import.textPlaceholder");
                    model.import_format_hint = self.import_format.hint(lang, cfg!(desktop)).into();
                    add(Action::Preview, "import.parse", true);
                    if self.import_format == ImportFormat::SubscriptionLink
                        && ui.get_subscription_editor_available()
                    {
                        add(Action::AddSubscription, "import.gotoSub", false);
                    }
                    add(
                        Action::ReadFile,
                        if cfg!(desktop) {
                            "import.dropHere"
                        } else {
                            "import.pickFile"
                        },
                        false,
                    );
                }
                Screen::Identity(form) => {
                    model.identity_repair = true;
                    model.heading = tr("identityRepair.title");
                    model.close_label = tr("common.close");
                    model.instructions = tr("identityRepair.explanation");
                    if let Some(saved) = form.saved {
                        model.instructions = "".into();
                        if !saved.readback {
                            add(Action::ReloadIdentity, "identityRepair.reload", true);
                        }
                    } else if let Some(preview) = &form.preview {
                        if preview.groups.is_empty() {
                            model.instructions = tr("identityRepair.none");
                        } else {
                            model.fields = ModelRc::new(VecModel::from(form.render_fields(lang)));
                            model.acknowledge_label = tr("identityRepair.confirmReferences");
                            model.acknowledged = form.acknowledges();
                            model.can_acknowledge = form.can_acknowledge();
                            model.block_primary = form.request().is_none();
                            add(Action::SaveIdentity, "identityRepair.save", true);
                        }
                    } else if !model.busy {
                        add(Action::ReloadIdentity, "identityRepair.reload", true);
                    }
                }
                Screen::Preview(preview) => {
                    model.heading = tr("import.nodesTitle");
                    add(Action::ImportNodes, "common.edit", false);
                    let count = preview.rows.len().to_string();
                    let mut summary = vec![words(lang, "import", "parsed")
                        .replace("{{nodes}}", &count)
                        .replace("{{subs}}", "0")];
                    if preview.skipped > 0 {
                        summary.push(
                            words(lang, "import", "skippedTitle")
                                .replace("{{count}}", &preview.skipped.to_string()),
                        );
                    }
                    if preview.unsupported > 0 {
                        summary.push(
                            words(lang, "import", "resultUnsupported")
                                .replace("{{count}}", &preview.unsupported.to_string()),
                        );
                        summary.push(words(lang, "import", "unsupportedTip").to_owned());
                    }
                    model.instructions = summary.join("\n").into();
                    let mut warnings: Vec<SharedString> = preview
                        .warnings
                        .iter()
                        .map(|warning| warning.as_str().into())
                        .collect();
                    if preview
                        .rows
                        .iter()
                        .any(|row| row["protocol"] == "tailscale")
                    {
                        warnings.push(tr("import.tailscaleJoinHint"));
                    }
                    model.warnings = ModelRc::new(VecModel::from(warnings));
                    model.summary = ModelRc::new(VecModel::from(
                        preview
                            .rows
                            .iter()
                            .filter_map(|row| {
                                let name = row["name"].as_str()?;
                                let protocol = match row["protocol"].as_str() {
                                    Some("custom") => words(lang, "import", "unsupportedBadge"),
                                    Some("masque-client") => "MASQUE",
                                    Some("ikev2-client") => "IKEv2",
                                    Some(protocol) => protocol,
                                    None => return Some(SharedString::from(name)),
                                };
                                Some(SharedString::from(format!("{name} · {protocol}")))
                            })
                            .collect::<Vec<_>>(),
                    ));
                    let mut import = button(lang, Action::CommitImport, "import.submitN", true);
                    import.label = import.label.replace("{{count}}", &count).into();
                    controls.push(import);
                }
            }
        }
        if model.menu && ui.get_viewport().mobile {
            model.close_label = tr("common.close");
        }
        model.controls = ModelRc::new(VecModel::from(controls));
        ui.set_node_editor_model(model);
    }
}

#[cfg(all(test, target_os = "linux"))]
#[tokio::test]
async fn import_reveals_the_group_after_releasing_the_editor() {
    use std::{cell::RefCell, rc::Rc, time::Duration};

    i_slint_backend_testing::init_no_event_loop();
    let ui = Dashboard::new().unwrap();
    ui.set_page(ApplicationPage::Nodes);
    let dir = crate::test_support::TestDir::new("node-import-");
    let owner = Owner::new(AppRuntime::new(dir.to_path_buf()).unwrap());
    owner.config().load_full().unwrap();
    let editor = Rc::new(RefCell::new(NodeEditor::default()));
    let target = editor.clone();
    let scope = Rc::new(RefCell::new(String::new()));
    let selected = scope.clone();
    ui.on_node_scope_requested(move |id| {
        assert!(target.borrow().page.is_none());
        selected.replace(id.to_string());
    });

    let send = |action, key: &str, value: &str| {
        editor.borrow_mut().intent(
            &ui,
            &owner,
            &Handle::current(),
            owner.config().saved_revision(),
            NodeEditorIntent {
                action,
                key: key.into(),
                value: value.into(),
            },
        )
    };
    let save_preference = |silent| {
        let mut config = owner.config().load_full().unwrap();
        config["silentStart"] = Value::Bool(silent);
        owner.config().save_full(&config).unwrap();
    };
    let finish = || async {
        tokio::time::timeout(Duration::from_secs(5), async {
            while editor.borrow().request.is_some() {
                tokio::task::yield_now().await;
                editor
                    .borrow_mut()
                    .refresh(&ui, &owner, &Handle::current(), true);
            }
        })
        .await
        .unwrap();
    };

    send(Action::Add, "", "");
    save_preference(true);
    send(Action::Create, "", "");
    assert!(matches!(editor.borrow().page, Some(Screen::Form(_))));
    for (field, input) in [
        ("protocol", "socks"),
        ("name", "Manual"),
        ("address", "127.0.0.1"),
        ("port", "1081"),
    ] {
        send(Action::Change, field, input);
    }
    send(Action::Save, "", "");
    finish().await;
    assert!(!ui.get_node_editor_model().open);
    assert_eq!(
        owner.config().load_full().unwrap()["servers"][0]["name"],
        "Manual"
    );
    i_slint_backend_testing::mock_elapsed_time(Duration::ZERO);
    assert_eq!(scope.take(), "manual");

    send(Action::Add, "", "");
    send(Action::ImportNodes, "", "");
    send(Action::Preview, "", "socks5://127.0.0.1:1080#local");
    finish().await;
    assert!(matches!(editor.borrow().page, Some(Screen::Preview(_))));
    save_preference(false);
    send(Action::CommitImport, "", "");
    assert!(ui.get_node_editor_model().open);
    finish().await;
    let saved = owner.config().load_full().unwrap();
    assert_eq!(saved["silentStart"], false);
    assert_eq!(saved["servers"].as_array().unwrap().len(), 2);
    assert!(!ui.get_node_editor_model().open);
    assert!(scope.borrow().is_empty());
    i_slint_backend_testing::mock_elapsed_time(Duration::ZERO);
    assert_eq!(scope.borrow().as_str(), "manual");
    // A completed import uses the shared toast, without a persistent feedback row.
    assert!(ui.get_action_feedback().is_empty());

    // A second valid link keeps the same format. Pass the latest text and
    // retain it until the subscription editor accepts the request.
    ui.set_subscription_editor_available(true);
    send(Action::Add, "", "");
    send(Action::ImportNodes, "", "");
    let url = "https://example.test/feed?a=%2B&b=2";
    for value in ["https://example.test/old", &format!("  {url}\r\n")] {
        ui.set_node_import_draft(value.into());
        send(Action::Change, "import-draft", value);
    }
    let Some(PageIntent::Subscription(add)) = send(Action::AddSubscription, "", "") else {
        panic!("missing subscription intent");
    };
    assert_eq!(add.draft.url, url);
    assert!(ui.get_node_editor_model().show_paste);
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn mobile_node_row_menu_keeps_measurement_on_the_inline_lightning_button() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = Dashboard::new().unwrap();
    ui.set_viewport(polaris_slint_desktop_surface::ApplicationViewport {
        mobile: true,
        text_scale: 1.,
        ..Default::default()
    });
    ui.set_page(ApplicationPage::Nodes);
    ui.set_node_measure_enabled(true);
    ui.set_node_measurable_ids(ModelRc::from(["local".into()]));
    let node = Selected::from_row(&serde_json::json!({
        "id":"local","name":"Local","protocol":"socks"
    }))
    .unwrap();
    let mut expected = vec![Action::Connect, Action::CopyLink];
    if node.can_clone {
        expected.push(Action::Duplicate);
    }
    expected.extend([Action::Edit, Action::Remove]);
    let mut editor = NodeEditor {
        page: Some(Screen::Menu(node)),
        ..Default::default()
    };
    editor.render(&ui, Lang::EnUS);
    let menu = ui.get_node_editor_model();
    assert!(menu.menu && ui.get_node_sheet_native_menu());
    assert_eq!(menu.heading, "Local");
    assert!(!menu.controls.row_data(0).unwrap().blocked_reason.is_empty());
    for (state, enabled) in [
        (ConnectionAction::Connect, true),
        (ConnectionAction::CancelConnect, false),
    ] {
        let mut home = ui.get_home_actions();
        home.connection = state;
        ui.set_home_actions(home);
        editor.render(&ui, Lang::EnUS);
        let first = ui.get_node_editor_model().controls.row_data(0).unwrap();
        assert_eq!(first.action, Action::Connect);
        assert_eq!(first.blocked_reason.is_empty(), enabled);
    }
    let mut home = ui.get_home_actions();
    home.connection = ConnectionAction::Disconnect;
    ui.set_home_actions(home);
    editor.render(&ui, Lang::EnUS);
    assert!(!ui
        .get_node_editor_model()
        .controls
        .iter()
        .any(|item| item.action == Action::Connect));
    assert_eq!(
        menu.controls
            .iter()
            .map(|item| item.action)
            .collect::<Vec<_>>(),
        expected
    );
    assert!(ui.get_node_measure_enabled());
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn hosted_node_sheet_leaves_cancel_to_the_live_editor() {
    use polaris_slint_desktop_surface::ApplicationViewport;
    use std::{cell::Cell, rc::Rc};

    i_slint_backend_testing::init_no_event_loop();
    let ui = Dashboard::new().unwrap();
    ui.set_viewport(ApplicationViewport {
        mobile: true,
        ..Default::default()
    });
    ui.set_page(ApplicationPage::Nodes);
    assert_eq!(ui.get_node_sheet_height(), 0.0);

    let requested = Rc::new(Cell::new(None));
    let action = requested.clone();
    ui.on_node_editor_requested(move |kind, _, _| action.set(Some(kind)));
    let mut model = Model {
        open: true,
        busy: true,
        ..Default::default()
    };
    ui.set_node_editor_model(model.clone());
    ui.set_node_sheet_hosted(true);
    assert!(ui.get_node_sheet_active());
    assert!(!ui.invoke_escape_node_dialog());
    assert_eq!(requested.take(), None);

    model.busy = false;
    ui.set_node_editor_model(model);
    assert!(ui.invoke_escape_node_dialog());
    assert_eq!(requested.take(), Some(Action::Cancel));
    assert!(ui.get_node_editor_model().open);

    ui.set_node_sheet_hosted(false);
    assert!(!ui.get_node_sheet_active());
    assert_ne!(ui.get_node_sheet_height(), 0.0);
    ui.set_privacy_covered(true);
    assert_eq!(ui.get_node_sheet_height(), 0.0);
}

#[cfg(test)]
mod import_presentation_tests {
    use super::{import_preview, ApiResponse, ImportFailure, ImportFormat, Lang};
    use serde_json::json;

    #[test]
    fn import_hints_keep_share_links_first_and_match_the_surface() {
        let links = ImportFormat::detect("https://example.test/profile\nVLESS://test", true);
        assert!(matches!(links, ImportFormat::Links(2)));
        assert_eq!(links.hint(Lang::EnUS, false), "Detected 2 share link(s)");

        for scheme in polaris_net_stack::share_link::SUPPORTED_URL_SCHEMES {
            let url = format!("{scheme}://example.test");
            assert!(
                matches!(ImportFormat::detect(&url, false), ImportFormat::Links(1)),
                "原生节点导入未识别解析器支持的协议：{scheme}"
            );
        }

        let clash = ImportFormat::detect("other: value\n  proxies : []", true);
        assert!(matches!(clash, ImportFormat::Clash));
        assert_eq!(clash.hint(Lang::EnUS, true), "Detected a Clash config");
        assert!(clash.hint(Lang::EnUS, false).is_empty());
        assert!(matches!(
            ImportFormat::detect("VGhpcyBpcyBhIGZpeHR1cmU=", true),
            ImportFormat::Base64
        ));
        assert!(matches!(
            ImportFormat::detect("{", true),
            ImportFormat::Unknown
        ));
        assert!(matches!(
            ImportFormat::detect(" \n\t", true),
            ImportFormat::Empty
        ));
    }

    #[test]
    fn paste_offers_subscription_for_a_single_bare_http_url() {
        let url = "  HTTPS://example.test/profile?token=fixture\n";
        let format = ImportFormat::detect(url, true);
        assert!(matches!(format, ImportFormat::SubscriptionLink));
        assert_eq!(
            format.hint(Lang::EnUS, true),
            "This looks like a subscription link"
        );
        assert!(matches!(
            ImportFormat::detect(url, false),
            ImportFormat::Links(1)
        ));
        assert!(matches!(
            ImportFormat::detect("http://proxy.example.test:8080", true),
            ImportFormat::SubscriptionLink
        ));

        for url in [
            "https://user:pass@example.test/path",
            "https://example.test/path#Proxy",
            "https://?token=fixture",
            "https://example.test/white space",
        ] {
            assert!(matches!(
                ImportFormat::detect(url, true),
                ImportFormat::Links(1)
            ));
        }
    }

    #[test]
    fn import_preview_keeps_the_parser_diagnostics_and_admission_counts() {
        let response = ApiResponse::ok(json!({
            "nodes": [{"name": "Local profile", "protocol": "tailscale"}],
            "stats": {"failed": 1, "skipped": 2, "unsupported": 1},
            "warnings": ["First notice", "Second notice"]
        }));
        let Ok(preview) = import_preview(response) else {
            panic!("the parser returned a valid preview");
        };
        assert_eq!(preview.rows.len(), 1);
        assert_eq!(preview.rows[0]["protocol"], "tailscale");
        assert_eq!(preview.skipped, 3);
        assert_eq!(preview.unsupported, 1);
        assert_eq!(preview.warnings, ["First notice", "Second notice"]);
    }

    #[test]
    fn import_errors_only_preserve_the_parser_coded_trust_message() {
        let safe =
            ApiResponse::err_with_code("Localized trust notice", "IMPORT_NAIVE_TRUST_UNSUPPORTED");
        assert!(matches!(
            import_preview(safe),
            Err(ImportFailure::NaiveTrust(message)) if message == "Localized trust notice"
        ));
        let raw = ApiResponse::err("Internal parser detail");
        assert!(matches!(
            import_preview(raw),
            Err(ImportFailure::Label("import.failed"))
        ));
    }
}

#[cfg(test)]
#[test]
fn tailscale_account_menu_targets_only_the_selected_saved_row() {
    use serde_json::json;

    let lang = Lang::EnUS;
    let mut row = json!({ "id": "ts-a", "name": "Tailnet", "protocol": "tailscale" });
    let mut node = Selected::from_row(&row).unwrap();
    let control = node.account_control(lang).unwrap();
    assert_eq!(control.action, Action::TailscaleAccount);
    assert_eq!(control.label, "Account Actions");
    assert!(control.blocked_reason.is_empty());
    assert!(node.matches_account_target(control.key.as_str()));
    assert!(!node.matches_account_target("ts-b"));

    node.draft = Some(staged::Removal {
        revision: 7,
        fields: Vec::new(),
    });
    let staged = node.account_control(lang).unwrap();
    assert_eq!(staged.label, control.label);
    assert_eq!(
        staged.blocked_reason.as_str(),
        label(lang, "home.stagedOnlyBlocked")
    );
    assert!(staged.key.is_empty());
    assert!(!node.matches_account_target("ts-a"));

    row["subscriptionId"] = "managed".into();
    assert!(Selected::from_row(&row)
        .unwrap()
        .account_control(lang)
        .is_none());
    row["protocol"] = "vless".into();
    assert!(Selected::from_row(&row)
        .unwrap()
        .account_control(lang)
        .is_none());
}
