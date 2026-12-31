//! The Nodes mesh panel reads only saved mesh rows and request-scoped login
//! receipts. Network activity is authorized by an explicit action on one row.
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    },
};

use polaris_slint_desktop_surface::{
    pages::MeshIntent, ApplicationPage, Dashboard, MeshAction, MeshDraft, MeshField, MeshModel,
    MeshRow,
};
use serde_json::Value;
use slint::{ComponentHandle, Model as _, ModelRc, SharedString, VecModel};
use tokio::{runtime::Handle, sync::oneshot};

use super::{
    node_editor::{choice, fallback_options, Options},
    view::{runtime, Owner},
    words,
};
use crate::{
    commands::{
        config::unlocked_ui_stamp,
        server::{
            mesh_native::{self, MeshEdit, MeshProtocol},
            warp_native::{self, Registered, WarpFailure},
            ManualServerEditStatus,
        },
        system::{self, NetworkInterfaceInfo},
    },
    i18n::{self, Lang},
    logging::ui_lease::LogPrivacyStamp,
    response::ApiResponse,
    runtime::{
        config::{ConfigPublicationCursor, ConfigPublicationRead},
        tailscale_login_core::{AuthUrlEmitter, LoginMode, LoginProgressReceipt},
        tailscale_status::validated_tailscale_auth_url,
        AppRuntime,
    },
};

mod form;
pub(super) mod inbound;
mod peer_options;
mod wg_quick;
use form::Form;

type Label = (&'static str, &'static str);

fn retain_editor_models(current: &MeshModel, next: &mut MeshModel) {
    super::retain_rows_by(&current.tunnels, &mut next.tunnels, |a, b| a.id == b.id);
    let (current, next) = (&current.ts_exits, &mut next.ts_exits);
    if current.context == next.context {
        super::retain_rows_by(&current.rows, &mut next.rows, |a, b| a.value == b.value);
        super::retain_rows_by(&current.status_rows, &mut next.status_rows, |a, b| {
            a.label == b.label
        });
    }
}

#[derive(Default)]
pub(super) struct MeshView {
    evidence: super::mesh_evidence::MeshEvidenceView,
    peer_options: peer_options::PeerOptions,
    quick_exit: bool,
    account_entry: bool,
    account_discard: bool,
    catalog: ConfigPublicationCursor,
    rows: ModelRc<MeshRow>,
    warp_slot_free: bool,
    fields: ModelRc<MeshField>,
    field_lang: Option<Lang>,
    form: Option<Form>,
    pending: Option<oneshot::Receiver<Completion>>,
    // The provider can issue its URL before the sign-in future finishes.
    browser: Option<BrowserAttempt>,
    login: Option<Login>,
    logout_stop: Option<mesh_native::LogoutStop>,
    replace_after_stop: Option<LoginMode>,
    removal: Option<Removal>,
    registered_warp: Option<Registered>,
    warp_done: bool,
    warp_discard: bool,
    warp_reregister: bool,
    interfaces: Vec<NetworkInterfaceInfo>,
    interface_request: Option<oneshot::Receiver<Vec<NetworkInterfaceInfo>>>,
    feedback: Option<Label>,
}

struct Removal {
    reregister: bool,
    options: Options,
    fallback: String,
    fields: ModelRc<MeshField>,
}

impl Removal {
    fn rebuild_fields(&mut self, lang: Lang) {
        let mut options = vec![(String::new(), words(lang, "nodes", "use").to_owned())];
        options.extend(self.options.clone());
        self.fields = ModelRc::new(VecModel::from(vec![choice(
            "removalFallback",
            words(lang, "nodes", "currentExit"),
            &self.fallback,
            options,
        )]));
    }
}

struct Login {
    id: String,
    attempt: String,
    draft: bool,
    profile_edit_mode: Option<LoginMode>,
    admission: LogPrivacyStamp,
    browser_urls: HashSet<String>,
    delivery: Arc<BrowserDelivery>,
}

impl Login {
    fn revoke_browser(&self) {
        self.delivery
            .state
            .fetch_or(BrowserDelivery::REVOKED, Ordering::AcqRel);
    }

    fn claim_browser(&mut self, url: &str, automatic: bool) -> bool {
        let first = self.browser_urls.insert(url.to_owned());
        first || !automatic
    }
}

impl Drop for Login {
    fn drop(&mut self) {
        self.revoke_browser();
    }
}

#[derive(Default)]
struct BrowserDelivery {
    state: AtomicU8,
}

impl BrowserDelivery {
    const NOTIFIED: u8 = 1;
    const REVOKED: u8 = 2;

    fn current(&self) -> bool {
        self.state.load(Ordering::Acquire) & Self::REVOKED == 0
    }

    fn claim_notification(&self) -> bool {
        self.state
            .compare_exchange(0, Self::NOTIFIED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}

enum Completion {
    Edit(Result<ManualServerEditStatus, String>),
    Login(ApiResponse<Value>),
    Logout(ApiResponse<Value>),
    Cancel(Result<(), String>, Login),
    WarpRegister(Result<(Registered, Result<(), WarpFailure>), WarpFailure>),
    WarpLicense(Result<bool, WarpFailure>),
}

struct BrowserAttempt {
    id: String,
    attempt: String,
    url: String,
    admission: LogPrivacyStamp,
    result: oneshot::Receiver<Option<bool>>,
}

struct LoginWake(slint::Weak<Dashboard>);

impl AuthUrlEmitter for LoginWake {
    fn emit_auth_url(&self, _id: &str, _name: &str, _url: &str) {
        let _ = self
            .0
            .upgrade_in_event_loop(|ui| ui.window().request_redraw());
    }

    fn progress_receipt(&self, _receipt: &LoginProgressReceipt) {
        let _ = self
            .0
            .upgrade_in_event_loop(|ui| ui.window().request_redraw());
    }
}

impl MeshView {
    pub(super) fn route_evidence(&self) -> &super::mesh_evidence::MeshEvidenceView {
        &self.evidence
    }

    pub(super) fn refresh_observations(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        visible: bool,
    ) -> bool {
        if ui.get_mesh_editor_open() && !ui.get_privacy_covered() && !self.account_discard {
            #[cfg(desktop)]
            self.open_login_browser(owner, executor, true);
            #[cfg(mobile)]
            if visible {
                self.open_login_browser(owner, executor, true);
            }
        }
        let evidence_changed =
            self.evidence
                .refresh(ui, owner, executor, visible && !self.account_entry);
        let active = visible
            && !ui.get_privacy_covered()
            && ui.get_page() == ApplicationPage::Nodes
            && ui.get_mesh_editor_open();
        let form = self.form.as_ref().filter(|_| active && !self.account_entry);
        self.peer_options
            .refresh(&runtime(owner), owner, executor, form);
        #[cfg(target_os = "ios")]
        self.refresh_ts_exit_warning(ui, &runtime(owner), visible);
        evidence_changed
    }

    #[cfg(target_os = "ios")]
    fn refresh_ts_exit_warning(&self, ui: &Dashboard, state: &AppRuntime, visible: bool) {
        let receipt = if visible
            && ui.get_page() == ApplicationPage::Nodes
            && !ui.get_mesh_editor_open()
            && !ui.get_node_editor_model().open
            && !ui.get_subscription_editor_open()
            && !ui.get_taildrop_open()
            && !ui.get_node_identity_conflicted()
        {
            state.proxy().live_actual_ts_exit_warning()
        } else {
            None
        };
        Self::publish_ts_exit_warning(ui, state, receipt);
    }

    #[cfg(any(desktop, target_os = "ios"))]
    pub(super) fn publish_ts_exit_warning(
        ui: &Dashboard,
        state: &AppRuntime,
        receipt: Option<(String, crate::runtime::tailscale_status::TsExitWarning)>,
    ) {
        use crate::runtime::tailscale_status::TsExitWarning;
        let (id, message, label) = match receipt {
            Some((id, warning)) => {
                let key = match warning {
                    TsExitWarning::NeedsAuth => "tsExitNeedsAuthWarn",
                    TsExitWarning::NoExitDevice => "tsExitNoDeviceWarn",
                    TsExitWarning::ExitDeviceOffline => "tsExitDeviceOfflineWarn",
                    TsExitWarning::ExitDeviceNotAdvertised => "tsExitNotAdvertisedWarn",
                    TsExitWarning::None => return,
                };
                let lang = i18n::runtime_lang(Some(state));
                let action = words(
                    lang,
                    "home",
                    if warning == TsExitWarning::NeedsAuth {
                        "tsExitGoAuth"
                    } else {
                        "tsExitPickDevice"
                    },
                );
                #[cfg(desktop)]
                let action = if Self::desktop_warning_editable(state, &id) {
                    action
                } else {
                    ""
                };
                (id, words(lang, "home", key), action)
            }
            None => (String::new(), "", ""),
        };
        ui.set_ts_exit_warning_id(id.into());
        ui.set_ts_exit_warning_message(message.into());
        ui.set_ts_exit_warning_action(label.into());
    }

    #[cfg(desktop)]
    fn desktop_warning_editable(state: &AppRuntime, id: &str) -> bool {
        matches!(
            state.config().observe_published_projection(
                &mut ConfigPublicationCursor::default(),
                |config| mesh_native::find(config, id)
                    .ok()
                    .and_then(MeshProtocol::from_row)
                    == Some(MeshProtocol::Tailscale),
            ),
            ConfigPublicationRead::Snapshot { value: true, .. }
        )
    }

    #[cfg(desktop)]
    pub(super) fn focus_tailscale(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        id: &str,
        generation: u64,
    ) -> bool {
        if id.is_empty()
            || !super::view::can_focus_tailnet(ui)
            || owner.proxy().core_generation() != generation
            || owner.proxy().management_target_for(id).is_none()
            || !owner
                .mesh()
                .with_ts_status(|entries| entries.iter().any(|entry| entry.server_id == id))
        {
            return false;
        }
        let matches = |form: &Form| {
            form.id == id
                && form.protocol == MeshProtocol::Tailscale
                && !form.subscription_managed()
        };
        if ui.get_mesh_editor_open() && self.form.as_ref().is_some_and(matches) {
            return true;
        }
        let state = runtime(owner);
        if self.pending.is_some()
            || self.removal.is_some()
            || self.logout_stop.is_some()
            || self.registered_warp.is_some()
            || self.login_active(&state)
            || self.form.as_ref().is_some_and(Form::dirty)
        {
            return false;
        }
        self.open_form(
            ui,
            &state,
            i18n::runtime_lang(Some(owner)),
            id,
            Some(MeshProtocol::Tailscale),
        );
        if !self.form.as_ref().is_some_and(matches) {
            return false;
        }
        ui.set_mesh_editor_open(true);
        self.request_interfaces(executor);
        self.refresh(ui, owner);
        true
    }

    pub(super) fn refresh(&mut self, ui: &Dashboard, owner: &Owner) {
        if !ui.get_mesh_editor_open() || ui.get_privacy_covered() {
            return;
        }
        let state = runtime(owner);
        let lang = i18n::runtime_lang(Some(&state));
        self.update_catalog(&state);
        if self.field_lang != Some(lang) {
            self.update_fields(lang);
        }
        if let Some(receiver) = self.interface_request.as_mut() {
            match receiver.try_recv() {
                Ok(interfaces) => {
                    self.interface_request = None;
                    self.interfaces = interfaces;
                    self.update_fields(lang);
                }
                Err(oneshot::error::TryRecvError::Closed) => self.interface_request = None,
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }
        if let Some(request) = self.pending.as_mut() {
            match request.try_recv() {
                Ok(result) => {
                    self.pending = None;
                    self.complete(ui, &state, result);
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.pending = None;
                    self.feedback = Some(("common", "saveFailed"));
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }
        let authorized = self
            .login
            .as_ref()
            .is_some_and(|login| login.draft || login.profile_edit_mode.is_some())
            && self
                .receipt(&state)
                .is_some_and(|receipt| receipt.phase == "authorized");
        if authorized {
            if let Some(login) = self.login.as_mut() {
                let added = login.draft;
                login.draft = false;
                login.profile_edit_mode = None;
                let id = login.id.clone();
                self.open_form(ui, &state, lang, &id, Some(MeshProtocol::Tailscale));
                if added && ui.get_page() == ApplicationPage::Nodes {
                    super::nodes::reveal_added_scope(ui, "mesh".into(), None);
                }
            }
        }
        if let Some(browser) = self.browser.as_mut() {
            match browser.result.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => {}
                result => {
                    let still_current = self.login.as_ref().is_some_and(|login| {
                        login.id == browser.id
                            && login.attempt == browser.attempt
                            && state
                                .mesh()
                                .tailscale_login_progress(&login.id, &login.attempt)
                                .as_ref()
                                .and_then(browser_address)
                                .as_deref()
                                == Some(browser.url.as_str())
                    }) && unlocked_ui_stamp() == Some(browser.admission);
                    self.browser = None;
                    if still_current && matches!(result, Ok(Some(false)) | Err(_)) {
                        self.feedback = Some(("ts", "browserOpenFailed"));
                    }
                }
            }
        }
        let current = ui.get_mesh_model();
        let mut next = self.model(&state, lang);
        retain_editor_models(&current, &mut next);
        if current != next {
            ui.set_mesh_model(next);
        }
    }

    pub(super) fn intent(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        intent: MeshIntent,
    ) {
        if intent.action == MeshAction::RefreshRouteEvidence {
            self.evidence.request_refresh();
            return;
        }
        if intent.action == MeshAction::RefreshTsPeers {
            self.peer_options.request_refresh();
            return;
        }
        let intent = if intent.action == MeshAction::OpenTsWarning {
            #[cfg(desktop)]
            {
                let proxy = owner.proxy();
                let generation = proxy.core_generation();
                if ui.get_page() == ApplicationPage::Home
                    && ui.get_home_context_active()
                    && proxy
                        .published_native_home_exit(generation)
                        .and_then(|sample| proxy.desktop_home_ts_exit_warning(generation, &sample))
                        .is_some_and(|(id, _)| id == intent.id)
                {
                    self.focus_tailscale(ui, owner, executor, &intent.id, generation);
                }
                return;
            }
            #[cfg(target_os = "ios")]
            {
                use crate::runtime::tailscale_status::TsExitWarning;
                let Some((id, warning)) = runtime(owner)
                    .proxy()
                    .live_actual_ts_exit_warning()
                    .filter(|(id, _)| !ui.get_privacy_covered() && id == &intent.id)
                else {
                    return;
                };
                MeshIntent {
                    action: if warning == TsExitWarning::NeedsAuth {
                        MeshAction::Edit
                    } else {
                        MeshAction::OpenTsExit
                    },
                    id,
                    draft: intent.draft,
                }
            }
            #[cfg(not(any(desktop, target_os = "ios")))]
            return;
        } else {
            intent
        };
        let warp_form = self
            .form
            .as_ref()
            .is_some_and(|form| form.protocol == MeshProtocol::Warp);
        if warp_form && self.pending.is_some() {
            return;
        }
        if warp_form
            && matches!(
                intent.action,
                MeshAction::AddWireGuard
                    | MeshAction::AddTailscale
                    | MeshAction::Edit
                    | MeshAction::EditSubscription
                    | MeshAction::OpenWarp
                    | MeshAction::OpenTsExit
                    | MeshAction::OpenTsAccount
            )
        {
            return;
        }
        let discard_account = intent.action == MeshAction::DiscardTsAccount;
        if discard_account
            && (!self.account_entry
                || !self.account_discard
                || self.match_form(&intent.draft).is_none())
        {
            return;
        }
        if discard_account || matches!(intent.action, MeshAction::Close | MeshAction::LeaveForm) {
            if !discard_account
                && self.account_entry
                && ui.get_page() == ApplicationPage::Nodes
                && !ui.get_privacy_covered()
                && (self.account_discard || self.form.as_ref().is_some_and(Form::account_dirty))
            {
                self.account_discard = !self.account_discard;
                self.refresh(ui, owner);
                return;
            }
            let state = runtime(owner);
            if warp_form
                && !self.warp_done
                && (self.registered_warp.is_some() || self.form.as_ref().is_some_and(Form::dirty))
            {
                self.warp_discard = true;
                self.refresh(ui, owner);
                return;
            }
            let active = self.login_active(&state);
            let authorized = self
                .receipt(&state)
                .is_some_and(|receipt| receipt.phase == "authorized");
            if let Some(login) = self
                .login
                .take()
                .filter(|login| active || login.draft && !authorized)
            {
                login.revoke_browser();
                self.pending = None;
                let owner = owner.clone();
                executor.spawn(async move {
                    let state = runtime(&owner);
                    if mesh_native::cancel_login(&state, &login.id, &login.attempt, login.draft)
                        .await
                        .is_err()
                    {
                        log::warn!("mesh login cancellation could not be confirmed");
                    }
                });
            }
            let subscription = self.form.as_ref().is_some_and(Form::subscription_managed);
            self.clear_form(ui);
            if intent.action != MeshAction::LeaveForm || subscription {
                ui.set_mesh_editor_open(false);
            } else {
                self.refresh(ui, owner);
            }
            return;
        }
        if ui.get_privacy_covered()
            || intent.action == MeshAction::EditSubscription
                && ui.get_page() != ApplicationPage::Nodes
        {
            return;
        }
        let state = runtime(owner);
        let lang = i18n::runtime_lang(Some(&state));
        if intent.action == MeshAction::OpenTsAccount {
            if !cfg!(mobile) || ui.get_page() != ApplicationPage::Nodes || intent.id.is_empty() {
                return;
            }
            if self.pending.is_some() || ui.get_mesh_editor_open() {
                ui.set_action_feedback(words(lang, "home", "pendingHotConflict").into());
                return;
            }
            let revision = intent.draft.revision.parse::<u64>().ok();
            if revision != Some(state.config().saved_revision())
                || !self.open_account(ui, &state, lang, &intent.id, revision)
            {
                ui.set_action_feedback(words(lang, "home", "pendingHotConflict").into());
                return;
            }
            ui.set_subscription_editor_open(false);
            ui.set_mesh_editor_open(true);
            self.refresh(ui, owner);
            return;
        }
        if matches!(
            intent.action,
            MeshAction::Open
                | MeshAction::Edit
                | MeshAction::EditSubscription
                | MeshAction::OpenWarp
                | MeshAction::OpenTsExit
        ) {
            ui.set_mesh_editor_open(true);
            ui.set_subscription_editor_open(false);
        }
        if !ui.get_mesh_editor_open()
            || self.pending.is_some()
                && !matches!(
                    intent.action,
                    MeshAction::CancelLogin | MeshAction::OpenAuthUrl | MeshAction::CopyAuthUrl
                )
        {
            return;
        }
        if self.quick_exit
            && !matches!(
                intent.action,
                MeshAction::Change | MeshAction::SelectTsExit | MeshAction::Save
            )
        {
            return;
        }
        if self.removal.is_some()
            && !matches!(
                intent.action,
                MeshAction::Change | MeshAction::ConfirmRemove | MeshAction::CancelRemove
            )
        {
            return;
        }
        if !matches!(
            intent.action,
            MeshAction::StopAndLogout | MeshAction::OpenAuthUrl | MeshAction::CopyAuthUrl
        ) {
            self.logout_stop = None;
            self.replace_after_stop = None;
        }
        match intent.action {
            MeshAction::Open => self.feedback = None,
            MeshAction::OpenTsExit => {
                if cfg!(target_os = "ios") && !intent.id.is_empty() {
                    self.open_form(ui, &state, lang, &intent.id, Some(MeshProtocol::Tailscale));
                    self.quick_exit = self.form.as_ref().is_some_and(|form| {
                        form.protocol == MeshProtocol::Tailscale
                            && form.id == intent.id
                            && !form.subscription_managed()
                    });
                    self.update_fields(lang);
                }
            }
            MeshAction::OpenWarp => {
                if intent.id.is_empty()
                    && !(self.warp_slot_free && state.proxy().warp_slot_released())
                {
                    self.feedback = Some(("home", "stagedOnlyBlocked"));
                } else {
                    self.open_form(ui, &state, lang, &intent.id, Some(MeshProtocol::Warp));
                }
                self.request_interfaces(executor);
            }
            MeshAction::AddWireGuard => {
                self.open_form(ui, &state, lang, "", Some(MeshProtocol::WireGuard));
                self.request_interfaces(executor);
            }
            MeshAction::AddTailscale => {
                self.open_form(ui, &state, lang, "", Some(MeshProtocol::Tailscale));
                self.request_interfaces(executor);
            }
            MeshAction::Edit => {
                self.open_form(ui, &state, lang, &intent.id, None);
                self.request_interfaces(executor);
            }
            MeshAction::EditSubscription => {
                let Some((config, revision)) = state.config().published_config() else {
                    self.feedback = Some(("common", "configLoadFail"));
                    self.refresh(ui, owner);
                    return;
                };
                let Some((row, protocol)) = mesh_native::find_subscription(&config, &intent.id)
                else {
                    self.feedback = Some(("common", "configLoadFail"));
                    self.refresh(ui, owner);
                    return;
                };
                let mut form = Form::new(revision, protocol, Some(row));
                form.inherited_interface =
                    super::node_editor::inherited_proxy_interface(&config, row);
                self.install_form(ui, &config, lang, form);
            }
            MeshAction::Change => {
                if let Some(removal) = self.removal.as_mut() {
                    let current = self.form.as_ref().is_some_and(|form| {
                        form.id == intent.draft.id.as_str()
                            && intent.draft.revision.parse::<u64>().ok() == Some(form.revision)
                    });
                    let value = intent.draft.change.as_str();
                    if current
                        && intent.id == "removalFallback"
                        && (value.is_empty() || removal.options.iter().any(|(id, _)| id == value))
                    {
                        removal.fallback = value.to_owned();
                        removal.rebuild_fields(lang);
                    }
                    self.refresh(ui, owner);
                    return;
                }
                if self.quick_exit && intent.id != "exitNode" {
                    return;
                }
                if warp_form
                    && (self.registered_warp.is_some() || self.warp_done || self.warp_discard)
                {
                    return;
                }
                let Some(form) = self.match_form(&intent.draft) else {
                    return;
                };
                form.change(&intent.id, intent.draft.change.as_str());
                if form.rebuild_controls(&intent.id) {
                    self.update_fields(lang);
                }
            }
            MeshAction::SelectTsExit => {
                let value = intent.id.as_str();
                if !self
                    .form
                    .as_ref()
                    .is_some_and(|form| self.peer_options.allows(&state, form, value))
                {
                    return;
                }
                if let Some(form) = self.match_form(&intent.draft) {
                    form.change("exitNode", value);
                    self.update_fields(lang);
                }
            }
            MeshAction::MarkTsCredentialClear => {
                if let Some(form) = self.match_form(&intent.draft) {
                    form.mark_credential_clear();
                }
            }
            MeshAction::PasteConfig => {
                let Some(form) = self.match_form(&intent.draft) else {
                    return;
                };
                if form.protocol != MeshProtocol::WireGuard || form.subscription_managed() {
                    return;
                }
                let Some(parsed) = wg_quick::parse(intent.draft.change.as_str()) else {
                    form.feedback = Some(("wg", "parseErr"));
                    self.refresh(ui, owner);
                    return;
                };
                let clear_preshared_key = parsed
                    .get("preSharedKey")
                    .is_none_or(|value| value.trim().is_empty());
                form.change(
                    "clearPreSharedKey",
                    if clear_preshared_key { "true" } else { "false" },
                );
                for (key, value) in parsed {
                    form.change(key, &value);
                }
                form.feedback = Some(("wg", "parsed"));
                self.update_fields(lang);
            }
            MeshAction::Save => {
                if warp_form && self.warp_done {
                    self.clear_form(ui);
                    self.refresh(ui, owner);
                    return;
                }
                if warp_form && self.warp_discard {
                    return;
                }
                if warp_form && self.match_form(&intent.draft).is_none() {
                    return;
                }
                if let Some(mut registered) = self.registered_warp.take() {
                    self.begin(owner, executor, async move |owner| {
                        let save = registered.save(&runtime(&owner));
                        Completion::WarpRegister(Ok((registered, save)))
                    });
                    self.refresh(ui, owner);
                    return;
                }
                let Some(form) = self.match_form(&intent.draft) else {
                    return;
                };
                let revision = form.revision;
                if form.protocol == MeshProtocol::Warp && form.id.is_empty() {
                    let input = match form.warp_input() {
                        Ok(input) => input,
                        Err(error) => {
                            form.feedback = Some(error);
                            self.refresh(ui, owner);
                            return;
                        }
                    };
                    form.feedback = None;
                    self.feedback = Some(("warp", "registering"));
                    self.begin(owner, executor, async move |owner| {
                        let state = runtime(&owner);
                        let result = warp_native::Registered::create(
                            &state,
                            revision,
                            input.fields,
                            input.settings,
                            input.license,
                        )
                        .await
                        .map(|mut registered| {
                            let save = registered.save(&state);
                            (registered, save)
                        });
                        Completion::WarpRegister(result)
                    });
                    self.refresh(ui, owner);
                    return;
                }
                let edit = match form.edit() {
                    Ok(edit) => edit,
                    Err(error) => {
                        form.feedback = Some(error);
                        self.refresh(ui, owner);
                        return;
                    }
                };
                self.feedback = None;
                self.begin(owner, executor, async move |owner| {
                    let state = runtime(&owner);
                    Completion::Edit(Box::pin(mesh_native::edit(&state, revision, edit)).await)
                });
            }
            MeshAction::Remove | MeshAction::WarpReregister | MeshAction::ConfirmRemove => {
                let reregister = intent.action == MeshAction::WarpReregister;
                let Some(form) = self.match_form(&intent.draft) else {
                    return;
                };
                if form.id.is_empty()
                    || form.subscription_managed()
                    || form.dirty()
                    || reregister && form.protocol != MeshProtocol::Warp
                {
                    return;
                }
                let revision = form.revision;
                let id = form.id.clone();
                let (reregister, fallback) = if intent.action == MeshAction::ConfirmRemove {
                    let Some(removal) = self
                        .removal
                        .as_ref()
                        .filter(|removal| !removal.fallback.is_empty())
                    else {
                        return;
                    };
                    (removal.reregister, Some(removal.fallback.clone()))
                } else {
                    let options =
                        match fallback_options(&state, revision, lang, std::slice::from_ref(&id)) {
                            Ok(options) => options,
                            Err(_) => {
                                self.feedback = Some(("home", "pendingHotConflict"));
                                self.refresh(ui, owner);
                                return;
                            }
                        };
                    if !options.is_empty() {
                        let mut removal = Removal {
                            reregister,
                            options,
                            fallback: String::new(),
                            fields: ModelRc::default(),
                        };
                        removal.rebuild_fields(lang);
                        self.removal = Some(removal);
                        self.feedback = None;
                        self.refresh(ui, owner);
                        return;
                    }
                    (reregister, None)
                };
                self.warp_reregister = reregister;
                self.begin(owner, executor, async move |owner| {
                    let state = runtime(&owner);
                    let result = if reregister {
                        Box::pin(mesh_native::remove_for_warp_reregistration(
                            &state, revision, id, fallback,
                        ))
                        .await
                    } else {
                        Box::pin(mesh_native::edit(
                            &state,
                            revision,
                            MeshEdit::Remove {
                                ids: vec![id],
                                fallback,
                            },
                        ))
                        .await
                    };
                    Completion::Edit(result)
                });
            }
            MeshAction::CancelRemove => {
                self.removal = None;
                self.feedback = None;
                self.update_fields(lang);
            }
            MeshAction::ApplyWarpLicense => {
                let Some(form) = self.match_form(&intent.draft) else {
                    return;
                };
                if form.protocol != MeshProtocol::Warp
                    || !form.warp_credentials
                    || form.id.is_empty()
                {
                    return;
                }
                let license = match form.warp_license() {
                    Ok(license) => license,
                    Err(error) => {
                        form.feedback = Some(error);
                        self.refresh(ui, owner);
                        return;
                    }
                };
                let revision = form.revision;
                let id = form.id.clone();
                form.feedback = None;
                self.feedback = None;
                self.begin(owner, executor, async move |owner| {
                    Completion::WarpLicense(
                        warp_native::apply_license(&runtime(&owner), revision, &id, &license).await,
                    )
                });
            }
            MeshAction::DiscardWarp | MeshAction::KeepWarp => {
                if !warp_form || !self.warp_discard || self.match_form(&intent.draft).is_none() {
                    return;
                }
                self.warp_discard = false;
                if intent.action == MeshAction::DiscardWarp {
                    if self
                        .registered_warp
                        .as_ref()
                        .is_some_and(|attempt| attempt.discard(&state).is_err())
                    {
                        self.feedback = Some(("warp", "deregisterQueueFailed"));
                    } else {
                        self.clear_form(ui);
                    }
                }
            }
            MeshAction::Login | MeshAction::LoginSavedKey => {
                let Some(admission) = unlocked_ui_stamp() else {
                    return;
                };
                if ui.get_page() != ApplicationPage::Nodes
                    || self.login_active(&state)
                    || self.login.as_ref().is_some_and(|login| login.draft)
                {
                    return;
                }
                let use_key = intent.action == MeshAction::LoginSavedKey;
                let mode = if use_key {
                    LoginMode::Authkey
                } else {
                    LoginMode::Browser
                };
                let Some(form) = self.match_form(&intent.draft) else {
                    return;
                };
                if form.protocol != MeshProtocol::Tailscale || form.subscription_managed() {
                    return;
                }
                let adding = form.id.is_empty();
                let profile = form.login_profile_edit(mode);
                if !adding && form.dirty() && profile.is_none()
                    || use_key
                        && !(form.new_tailscale_key_entered()
                            || form.key_available
                            || form.reusable_key
                            || profile.is_some())
                {
                    return;
                }
                let edit = if adding {
                    match form.edit() {
                        Ok(edit) => Some(edit),
                        Err(error) => {
                            form.feedback = Some(error);
                            self.refresh(ui, owner);
                            return;
                        }
                    }
                } else {
                    None
                };
                form.feedback = None;
                let id = if adding {
                    uuid::Uuid::new_v4().to_string()
                } else {
                    form.id.clone()
                };
                let revision = form.revision;
                let attempt = uuid::Uuid::new_v4().to_string();
                self.login = Some(Login {
                    id: id.clone(),
                    attempt: attempt.clone(),
                    draft: adding,
                    profile_edit_mode: profile.as_ref().map(|profile| profile.mode),
                    admission,
                    browser_urls: HashSet::new(),
                    delivery: Arc::new(BrowserDelivery::default()),
                });
                self.feedback = None;
                let emitter = Arc::new(LoginWake(ui.as_weak()));
                self.begin(owner, executor, async move |owner| {
                    if unlocked_ui_stamp() != Some(admission) {
                        return Completion::Login(ApiResponse::err(
                            "Tailscale authorization was cancelled.",
                        ));
                    }
                    let state = runtime(&owner);
                    let response = if let Some(edit) = edit {
                        Box::pin(mesh_native::login_draft(
                            &state,
                            mesh_native::DraftLogin {
                                revision,
                                id: &id,
                                attempt: &attempt,
                                form: &id,
                                mode,
                                edit,
                            },
                            emitter,
                        ))
                        .await
                    } else if let Some(profile) = profile {
                        Box::pin(mesh_native::login_updated_profile(
                            &state, revision, &id, &attempt, profile, emitter,
                        ))
                        .await
                    } else {
                        Box::pin(mesh_native::login(
                            &state, revision, &id, &attempt, mode, emitter,
                        ))
                        .await
                    };
                    if !response.success {
                        // Release an admitted attempt even when setup fails before the
                        // runtime reporter can produce a terminal receipt.
                        let _ = mesh_native::cancel_login(&state, &id, &attempt, false).await;
                    }
                    Completion::Login(response)
                });
            }
            MeshAction::CancelLogin => {
                let Some(login) = self.login.take() else {
                    return;
                };
                login.revoke_browser();
                self.begin(owner, executor, async move |owner| {
                    let state = runtime(&owner);
                    let result =
                        mesh_native::cancel_login(&state, &login.id, &login.attempt, login.draft)
                            .await;
                    Completion::Cancel(result, login)
                });
            }
            MeshAction::OpenAuthUrl => self.open_login_browser(owner, executor, false),
            MeshAction::CopyAuthUrl => {
                let Some(admission) = unlocked_ui_stamp() else {
                    return;
                };
                if let Some(url) = self
                    .auth_url(&state)
                    .filter(|_| unlocked_ui_stamp() == Some(admission))
                {
                    self.feedback = if super::write_clipboard(&url).is_ok() {
                        ui.invoke_show_toast(words(lang, "ts", "authUrlCopied").into());
                        None
                    } else {
                        Some(("common", "copyFail"))
                    };
                }
            }
            MeshAction::Logout => {
                let Some(form) = self.match_form(&intent.draft) else {
                    return;
                };
                if form.protocol != MeshProtocol::Tailscale
                    || form.subscription_managed()
                    || form.id.is_empty()
                    || form.dirty()
                {
                    return;
                }
                let id = form.id.clone();
                let revision = form.revision;
                self.begin(owner, executor, async move |owner| {
                    let state = runtime(&owner);
                    Completion::Logout(Box::pin(mesh_native::logout(&state, revision, id)).await)
                });
            }
            MeshAction::StopAndLogout => {
                let Some(admission) = unlocked_ui_stamp() else {
                    return;
                };
                let switching = self.replace_after_stop;
                let Some(form) = self.match_form(&intent.draft) else {
                    return;
                };
                if form.subscription_managed() || switching.is_none() && form.dirty() {
                    return;
                }
                let profile = switching.and_then(|mode| form.login_profile_edit(mode));
                let id = form.id.clone();
                let Some(target) = self.logout_stop.take() else {
                    return;
                };
                self.replace_after_stop = None;
                if let Some(mode) = switching {
                    let Some(profile) = profile else {
                        return;
                    };
                    let attempt = uuid::Uuid::new_v4().to_string();
                    self.login = Some(Login {
                        id: id.clone(),
                        attempt: attempt.clone(),
                        draft: false,
                        profile_edit_mode: Some(mode),
                        admission,
                        browser_urls: HashSet::new(),
                        delivery: Arc::new(BrowserDelivery::default()),
                    });
                    self.feedback = None;
                    let emitter = Arc::new(LoginWake(ui.as_weak()));
                    self.begin(owner, executor, async move |owner| {
                        if unlocked_ui_stamp() != Some(admission) {
                            return Completion::Login(ApiResponse::err(
                                "Tailscale authorization was cancelled.",
                            ));
                        }
                        let state = runtime(&owner);
                        let response = Box::pin(mesh_native::stop_then_login_updated_profile(
                            &state, target, &attempt, profile, emitter,
                        ))
                        .await;
                        if !response.success {
                            let _ = mesh_native::cancel_login(&state, &id, &attempt, false).await;
                        }
                        Completion::Login(response)
                    });
                } else {
                    self.begin(owner, executor, async move |owner| {
                        if unlocked_ui_stamp() != Some(admission) {
                            return Completion::Logout(ApiResponse::err(
                                "Tailscale logout was cancelled.",
                            ));
                        }
                        let state = runtime(&owner);
                        Completion::Logout(
                            Box::pin(mesh_native::stop_then_logout(&state, target)).await,
                        )
                    });
                }
            }
            MeshAction::RefreshRouteEvidence
            | MeshAction::RefreshTsPeers
            | MeshAction::OpenTsWarning
            | MeshAction::OpenTunnel
            | MeshAction::Close
            | MeshAction::OpenTsAccount
            | MeshAction::DiscardTsAccount
            | MeshAction::LeaveForm => return,
        }
        self.refresh(ui, owner);
    }

    fn begin<F>(&mut self, owner: &Owner, executor: &Handle, action: impl FnOnce(Owner) -> F)
    where
        F: std::future::Future<Output = Completion> + Send + 'static,
    {
        let (send, receive) = oneshot::channel();
        self.pending = Some(receive);
        let owner = owner.clone();
        let execute = action(owner.clone());
        executor.spawn(async move {
            if let Err(Completion::WarpRegister(Ok((registered, _)))) = send.send(execute.await) {
                if registered.discard(&runtime(&owner)).is_err() {
                    log::warn!(
                        "Abandoned WARP registration could not be queued for deregistration"
                    );
                }
            }
        });
    }

    fn request_interfaces(&mut self, executor: &Handle) {
        if self.form.is_none() {
            return;
        }
        let (send, receive) = oneshot::channel();
        self.interface_request = Some(receive);
        executor.spawn(async move {
            if let Ok(interfaces) = system::list_network_interfaces().await {
                let _ = send.send(interfaces);
            }
        });
    }

    fn match_form(&mut self, draft: &MeshDraft) -> Option<&mut Form> {
        self.form.as_mut().filter(|form| {
            form.id == draft.id.as_str()
                && draft.revision.parse::<u64>().ok() == Some(form.revision)
        })
    }

    fn open_account(
        &mut self,
        ui: &Dashboard,
        state: &AppRuntime,
        lang: Lang,
        id: &str,
        revision: Option<u64>,
    ) -> bool {
        self.open_form(ui, state, lang, id, Some(MeshProtocol::Tailscale));
        self.account_entry = self.form.as_ref().is_some_and(|form| {
            form.protocol == MeshProtocol::Tailscale
                && form.id == id
                && Some(form.revision) == revision
        });
        if self.account_entry {
            self.update_fields(lang);
        } else {
            self.clear_form(ui);
        }
        self.account_entry
    }

    fn open_form(
        &mut self,
        ui: &Dashboard,
        state: &AppRuntime,
        lang: Lang,
        id: &str,
        expected: Option<MeshProtocol>,
    ) {
        self.quick_exit = false;
        let Some((config, revision)) = state.config().published_config() else {
            self.feedback = Some(("common", "configLoadFail"));
            return;
        };
        let form = if id.is_empty() {
            let Some(protocol) = expected else {
                return;
            };
            Form::new(revision, protocol, None)
        } else {
            let Ok(row) = mesh_native::find(&config, id) else {
                self.feedback = Some(("common", "configLoadFail"));
                return;
            };
            let Some(protocol) = MeshProtocol::from_row(row) else {
                return;
            };
            if expected.is_some_and(|expected| expected != protocol) {
                self.feedback = Some(("warp", "deviceChanged"));
                return;
            }
            Form::new(revision, protocol, Some(row))
        };
        self.install_form(ui, &config, lang, form);
    }

    fn install_form(&mut self, ui: &Dashboard, config: &Value, lang: Lang, mut form: Form) {
        if self.login.as_ref().is_some_and(|login| login.id != form.id) {
            self.browser = None;
            self.login = None;
        }
        self.quick_exit = false;
        self.account_discard = false;
        self.account_entry &= self
            .form
            .as_ref()
            .is_some_and(|previous| previous.id == form.id && previous.protocol == form.protocol);
        form.set_detours(config);
        ui.set_mesh_draft(MeshDraft {
            id: form.id.as_str().into(),
            revision: form.revision.to_string().into(),
            change: "".into(),
        });
        self.form = Some(form);
        self.peer_options.request_refresh();
        self.logout_stop = None;
        self.replace_after_stop = None;
        self.feedback = None;
        self.update_fields(lang);
    }

    fn clear_form(&mut self, ui: &Dashboard) {
        if self.account_entry {
            // Closing discards only this view's receiver. A submitted logout
            // or cancellation still runs to completion under its original ID.
            self.pending = None;
        }
        self.browser = None;
        self.login = None;
        self.form = None;
        self.quick_exit = false;
        self.account_entry = false;
        self.account_discard = false;
        self.interface_request = None;
        self.registered_warp = None;
        self.warp_done = false;
        self.warp_discard = false;
        self.logout_stop = None;
        self.replace_after_stop = None;
        self.removal = None;
        self.fields = ModelRc::default();
        self.field_lang = None;
        ui.set_mesh_draft(MeshDraft::default());
    }

    fn update_fields(&mut self, lang: Lang) {
        self.field_lang = Some(lang);
        if let Some(removal) = self.removal.as_mut() {
            removal.rebuild_fields(lang);
        }
        self.fields = self
            .form
            .as_ref()
            .map(|form| {
                let fields = form.model(lang, &self.interfaces, self.quick_exit);
                if self.account_entry {
                    let account_fields = fields
                        .iter()
                        .filter(|field| {
                            matches!(
                                field.key.as_str(),
                                "name" | "controlUrl" | "replacementAuthKey"
                            )
                        })
                        .collect::<Vec<_>>();
                    ModelRc::new(VecModel::from(account_fields))
                } else {
                    fields
                }
            })
            .unwrap_or_default();
    }

    fn update_catalog(&mut self, state: &AppRuntime) {
        let projected = state
            .config()
            .observe_published_projection(&mut self.catalog, |config| {
                let rows = config["servers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|row| {
                        let protocol = MeshProtocol::from_row(row)?;
                        Some(MeshRow {
                            id: row["id"].as_str()?.into(),
                            name: row["name"].as_str()?.into(),
                            protocol: match protocol {
                                MeshProtocol::Tailscale => "Tailscale",
                                MeshProtocol::WireGuard => "WireGuard",
                                MeshProtocol::Warp => "Cloudflare WARP",
                            }
                            .into(),
                        })
                    })
                    .collect::<Vec<_>>();
                (rows, warp_native::has_free_slot(config))
            });
        match projected {
            ConfigPublicationRead::Snapshot {
                value: (rows, slot_free),
                ..
            } => {
                self.rows = ModelRc::new(VecModel::from(rows));
                self.warp_slot_free = slot_free;
            }
            ConfigPublicationRead::Unavailable => {
                self.rows = ModelRc::default();
                self.warp_slot_free = false;
            }
            ConfigPublicationRead::Unchanged => {}
        }
    }

    fn complete(&mut self, ui: &Dashboard, state: &AppRuntime, completion: Completion) {
        let reregister = std::mem::take(&mut self.warp_reregister);
        self.feedback = match completion {
            Completion::Edit(Ok(status)) => {
                let quick_exit = self.quick_exit;
                let subscription = self.form.as_ref().is_some_and(Form::subscription_managed);
                let added = !matches!(status, ManualServerEditStatus::Unchanged)
                    && self.form.as_ref().is_some_and(|form| form.id.is_empty());
                self.clear_form(ui);
                if added && ui.get_page() == ApplicationPage::Nodes {
                    super::nodes::reveal_added_scope(ui, "mesh".into(), None);
                }
                if quick_exit || subscription {
                    ui.set_mesh_editor_open(false);
                }
                if reregister && matches!(status, ManualServerEditStatus::SavedOffline) {
                    if !state.proxy().warp_slot_released() {
                        self.feedback = Some(("home", "stagedOnlyBlocked"));
                        return;
                    }
                    self.open_form(
                        ui,
                        state,
                        i18n::runtime_lang(Some(state)),
                        "",
                        Some(MeshProtocol::Warp),
                    );
                    return;
                }
                let lang = i18n::runtime_lang(Some(state));
                let feedback = match status {
                    ManualServerEditStatus::Pending => ("home", "pendingSavedStillNeedsApply"),
                    ManualServerEditStatus::NativeCleanupUnknown => {
                        ("home", "pendingNativeCleanupUnknown")
                    }
                    ManualServerEditStatus::DurabilityPending => {
                        ("home", "pendingHotDurabilityPending")
                    }
                    ManualServerEditStatus::SavedOffline | ManualServerEditStatus::Applied => {
                        ui.invoke_show_toast(words(lang, "common", "saved").into());
                        self.feedback = None;
                        return;
                    }
                    ManualServerEditStatus::Staged => ("home", "stagedOnlyHint"),
                    ManualServerEditStatus::Unchanged => return,
                };
                if subscription || quick_exit {
                    ui.set_action_feedback(words(lang, feedback.0, feedback.1).into());
                    None
                } else {
                    Some(feedback)
                }
            }
            Completion::Edit(Err(error)) => Some(match error.as_str() {
                crate::commands::server::NODE_EDIT_PENDING => ("home", "stagedOnlyHint"),
                "invalidControlUrl" => ("ts", "errControlUrl"),
                "credentialRevisionChanged" => ("ts", "reasonCredentialChanged"),
                "invalidCredentialIntent" => ("ts", "reasonCredentialIntent"),
                "mesh-detour-unavailable" => match self.form.as_ref().map(|form| form.protocol) {
                    Some(MeshProtocol::Tailscale) => ("ts", "detourHint"),
                    Some(MeshProtocol::WireGuard) => ("wg", "detourHint"),
                    Some(MeshProtocol::Warp) => ("warp", "detourHint"),
                    None => ("common", "saveFailed"),
                },
                _ => inbound::validation_key(&error)
                    .and_then(|key| key.split_once('.'))
                    .unwrap_or(("common", "saveFailed")),
            }),
            Completion::Login(response) if response.success => {
                // "started" admits a request. The matching receipt alone proves authorization.
                None
            }
            Completion::Login(response) => {
                let switch_mode = self
                    .login
                    .as_ref()
                    .and_then(|login| login.profile_edit_mode)
                    .filter(|_| {
                        response.code.as_deref() == Some("TAILSCALE_LOGOUT_MAIN_CORE")
                            || response.error.as_deref() == Some("mainCoreInUse")
                    });
                if !self.login.as_ref().is_some_and(|login| login.draft) {
                    self.login = None;
                }
                if let Some(mode) = switch_mode {
                    self.logout_stop = self.form.as_ref().and_then(|form| {
                        mesh_native::capture_logout_stop(state, form.revision, &form.id)
                    });
                    self.replace_after_stop = self.logout_stop.as_ref().map(|_| mode);
                }
                Some(match response.code.as_deref() {
                    _ if self.replace_after_stop.is_some() => ("ts", "switchStopMessage"),
                    Some("TAILSCALE_SWITCH_STOP_CHANGED") => ("ts", "switchStopChanged"),
                    Some("TAILSCALE_SWITCH_STOP_FAILED") => ("ts", "switchStopFailed"),
                    Some("readyUnknown") => ("prerequisite", "readyUnknown"),
                    Some("configurationPending") => ("home", "pendingBarConfigOnly"),
                    Some("TAILSCALE_LOGIN_BAD_SERVER") => ("ts", "reasonConfigurationChanged"),
                    Some("TAILSCALE_CONTROL_URL_INVALID") => ("ts", "errControlUrl"),
                    Some("TAILSCALE_NAME_REQUIRED") => ("node", "errName"),
                    Some("TAILSCALE_STATE_QUERY_FAILED") => ("ts", "reasonStateQuery"),
                    Some("TAILSCALE_LOGOUT_MAIN_CORE") => ("ts", "reasonMainCoreInUse"),
                    _ if response.error.as_deref() == Some("mainCoreInUse") => {
                        ("ts", "reasonMainCoreInUse")
                    }
                    Some("TAILSCALE_NORMAL_MAIN_REQUIRED") => ("ts", "reasonMainCoreInUse"),
                    Some("TAILSCALE_IDENTITY_RETIREMENT_REQUIRED") => {
                        ("ts", "reasonIdentityRetirement")
                    }
                    _ => ("ts", "loginStartFailed"),
                })
            }
            Completion::Logout(response) if response.success => {
                let account = self
                    .form
                    .as_ref()
                    .filter(|_| self.account_entry)
                    .map(|form| form.id.clone());
                self.clear_form(ui);
                let lang = i18n::runtime_lang(Some(state));
                if let Some(id) = account {
                    if !self.open_account(
                        ui,
                        state,
                        lang,
                        &id,
                        Some(state.config().saved_revision()),
                    ) {
                        ui.set_mesh_editor_open(false);
                    }
                }
                ui.invoke_show_toast(words(lang, "nodes", "meshTsLogoutOk").into());
                None
            }
            Completion::Logout(response) => Some(match response.code.as_deref() {
                Some("TAILSCALE_LOGOUT_MAIN_CORE") => {
                    self.logout_stop = self.form.as_ref().and_then(|form| {
                        mesh_native::capture_logout_stop(state, form.revision, &form.id)
                    });
                    if self.logout_stop.is_some() {
                        ("ts", "logoutStopMessage")
                    } else {
                        ("ts", "logoutStopChanged")
                    }
                }
                Some("TAILSCALE_LOGOUT_STOP_FAILED") => ("ts", "logoutStopFailed"),
                Some("TAILSCALE_LOGOUT_STOP_CHANGED") => ("ts", "logoutStopChanged"),
                Some("TAILSCALE_LOGOUT_STALE_LOGIN_CORE") => ("ts", "reasonStaleLoginCore"),
                _ => ("nodes", "meshTsLogoutFail"),
            }),
            Completion::Cancel(Ok(()), login) => {
                if login.draft
                    && state
                        .config()
                        .published_config()
                        .is_some_and(|(config, _)| mesh_native::find(&config, &login.id).is_ok())
                {
                    // The runtime can already own this profile. Display its real saved
                    // identity so that retry cannot accidentally create a second node.
                    self.open_form(
                        ui,
                        state,
                        i18n::runtime_lang(Some(state)),
                        &login.id,
                        Some(MeshProtocol::Tailscale),
                    );
                }
                None
            }
            Completion::Cancel(Err(_), login) => {
                if login.draft {
                    self.login = Some(login);
                }
                Some(("ts", "loginCancelFailed"))
            }
            Completion::WarpRegister(Ok((attempt, result))) => {
                if let Some(form) = self.form.as_mut() {
                    form.clear_warp_license();
                }
                self.update_fields(i18n::runtime_lang(Some(state)));
                self.warp_done = result.is_ok();
                self.registered_warp = result.is_err().then_some(attempt);
                if self.warp_done && ui.get_page() == ApplicationPage::Nodes {
                    super::nodes::reveal_added_scope(ui, "mesh".into(), None);
                }
                Some(match result {
                    Ok(()) => ("warp", "doneSub"),
                    Err(error) => warp_feedback(error),
                })
            }
            Completion::WarpRegister(Err(error)) => Some(warp_feedback(error)),
            Completion::WarpLicense(Ok(true)) => {
                if let Some(form) = self.form.as_mut() {
                    form.clear_warp_license();
                }
                let lang = i18n::runtime_lang(Some(state));
                self.update_fields(lang);
                ui.invoke_show_toast(words(lang, "warp", "licenseApplied").into());
                None
            }
            Completion::WarpLicense(Ok(false)) => Some(("warp", "errLicense")),
            Completion::WarpLicense(Err(error)) => Some(warp_feedback(error)),
        };
    }

    fn receipt(&self, state: &AppRuntime) -> Option<LoginProgressReceipt> {
        let login = self.login.as_ref()?;
        state
            .mesh()
            .tailscale_login_progress(&login.id, &login.attempt)
    }

    fn open_login_browser(&mut self, owner: &Owner, executor: &Handle, automatic: bool) {
        if self.browser.is_some() {
            return;
        }
        let Some(admission) = unlocked_ui_stamp() else {
            return;
        };
        let Some(login) = self.login.as_mut() else {
            return;
        };
        if !login.delivery.current() || automatic && login.admission != admission {
            return;
        }
        #[cfg(target_os = "ios")]
        let attachment = crate::slint_ios::active_attachment();
        #[cfg(target_os = "ios")]
        if attachment == 0 {
            return;
        }
        let state = runtime(owner);
        let Some(receipt) = state
            .mesh()
            .tailscale_login_progress(&login.id, &login.attempt)
        else {
            return;
        };
        let Some(url) = delivery_address(&receipt, automatic) else {
            return;
        };
        if automatic && login.browser_urls.contains(&url) {
            return;
        }
        if !browser_scope_current(&state, &receipt)
            || unlocked_ui_stamp() != Some(admission)
            || !login.claim_browser(&url, automatic)
        {
            return;
        }
        let id = login.id.clone();
        let attempt = login.attempt.clone();
        let delivery = Arc::clone(&login.delivery);
        let owner = owner.clone();
        #[cfg(desktop)]
        let notification_executor = executor.clone();
        let (send, result) = oneshot::channel();
        self.browser = Some(BrowserAttempt {
            id: id.clone(),
            attempt: attempt.clone(),
            url: url.clone(),
            admission,
            result,
        });
        executor.spawn(async move {
            let state = runtime(&owner);
            let current = state
                .mesh()
                .tailscale_login_progress(&id, &attempt)
                .is_some_and(|receipt| {
                    delivery_address(&receipt, automatic).as_deref() == Some(url.as_str())
                        && browser_scope_current(&state, &receipt)
                });
            if !current || !delivery.current() || unlocked_ui_stamp() != Some(admission) {
                let _ = send.send(None);
                return;
            }
            #[cfg(desktop)]
            let opened = open::that_detached(&url).is_ok();
            #[cfg(target_os = "android")]
            let opened = crate::android_ui::open_auth_url(&url).await.is_ok();
            #[cfg(target_os = "ios")]
            let opened = crate::slint_ios::open_browser_url(attachment, &url).await;
            if opened && delivery.claim_notification() {
                #[cfg(desktop)]
                super::notifications::notify_tailscale_login(&state, &notification_executor);
                #[cfg(target_os = "android")]
                crate::android_ui::notify_tailscale_login();
                #[cfg(target_os = "ios")]
                crate::slint_ios::notify_tailscale_login();
            }
            let _ = send.send(Some(opened));
        });
    }

    fn auth_url(&self, state: &AppRuntime) -> Option<String> {
        let receipt = self.receipt(state)?;
        browser_scope_current(state, &receipt)
            .then(|| browser_address(&receipt))
            .flatten()
    }

    fn login_active(&self, state: &AppRuntime) -> bool {
        self.login.is_some()
            && self
                .receipt(state)
                .is_none_or(|receipt| login_waiting(&receipt, self.pending.is_some()))
    }

    fn model(&self, state: &AppRuntime, lang: Lang) -> MeshModel {
        let tr = |section, key| SharedString::from(words(lang, section, key));
        let receipt = self.receipt(state);
        let phase = receipt.as_ref().map(|result| result.phase.as_str());
        let active_login = self.login_active(state);
        let provisional = self.login.as_ref().is_some_and(|login| login.draft);
        let busy = self.pending.is_some() || active_login || provisional;
        let removing = self.removal.is_some();
        let clean = self
            .form
            .as_ref()
            .filter(|form| !form.dirty() && !form.id.is_empty() && !form.subscription_managed());
        let saved_ts = clean.filter(|form| form.protocol == MeshProtocol::Tailscale);
        let credential_form = self.form.as_ref().filter(|form| {
            !self.quick_exit
                && form.protocol == MeshProtocol::Tailscale
                && !form.id.is_empty()
                && !form.subscription_managed()
        });
        let warp = self
            .form
            .as_ref()
            .filter(|form| form.protocol == MeshProtocol::Warp);
        let saved_warp = warp.filter(|form| !form.id.is_empty());
        let login_options = self.form.as_ref().filter(|form| {
            form.protocol == MeshProtocol::Tailscale
                && (form.id.is_empty() || form.may_authorize_profile())
                && !busy
                && !self.quick_exit
                && !removing
        });
        let label: Option<Label> = match phase {
            Some("authorized") => Some(("ts", "authorizationComplete")),
            Some("awaitingAuth") => Some(("ts", "browserHint")),
            Some("starting") => Some(("ts", "authorizing")),
            Some("preparingConnection") => Some(("ts", "startingConnection")),
            Some("waitingForReady") => Some(("ts", "startingConnection")),
            Some("failed") => Some(("ts", "loginAttemptFailed")),
            Some("timedOut") => Some(("ts", "reasonTimeout")),
            Some("mainCore" | "inMainCore") => Some(("ts", "loginMainCoreAwaiting")),
            _ => self
                .form
                .as_ref()
                .filter(|form| {
                    form.protocol == MeshProtocol::Tailscale && !form.subscription_managed()
                })
                .filter(|form| self.peer_options.managed_logged_in(&form.id))
                .map(|_| ("ts", "authorizationComplete")),
        };
        let fields = self
            .removal
            .as_ref()
            .map_or_else(|| self.fields.clone(), |removal| removal.fields.clone());
        MeshModel {
            rows: self.rows.clone(),
            fields,
            ts_exits: self.peer_options.model(
                lang,
                self.form
                    .as_ref()
                    .filter(|form| !form.subscription_managed()),
            ),
            quick_ts_exit: self.quick_exit,
            account_entry: self.account_entry,
            account_discard: self.account_discard,
            account_discard_title: tr("ts", "loginDiscardTitle"),
            account_discard_message: tr("ts", "loginDiscardMsg"),
            account_discard_label: tr("ts", "loginDiscard"),
            ts_credential_title: credential_form
                .map_or_else(SharedString::default, |_| tr("ts", "authKeyLabel")),
            ts_credential_status: credential_form.map_or_else(SharedString::default, |form| {
                tr("ts", form.credential_label())
            }),
            ts_credential_clear: tr("ts", "authKeyClear"),
            ts_credential_clear_again: tr("ts", "authKeyClearAgain"),
            ts_credential_clear_hint: tr("ts", "authKeyClearHint"),
            can_clear_ts_credential: !busy
                && !removing
                && credential_form.is_some_and(Form::can_clear_credential),
            tunnels: ModelRc::new(VecModel::from(
                [
                    ("openconnect", "OpenConnect"),
                    ("openvpn-client", "OpenVPN"),
                    ("masque-client", "MASQUE"),
                    ("ikev2-client", "IKEv2"),
                ]
                .into_iter()
                .map(|(id, name)| MeshRow {
                    id: id.into(),
                    name: name.into(),
                    protocol: "".into(),
                })
                .collect::<Vec<_>>(),
            )),
            form_open: self.form.is_some(),
            can_add_warp: !busy && self.warp_slot_free,
            warp_form: warp.is_some(),
            warp_locked: self.registered_warp.is_some(),
            warp_done: self.warp_done,
            warp_discard: self.warp_discard,
            can_apply_warp_license: !busy
                && !removing
                && !self.warp_discard
                && saved_warp.is_some_and(|form| form.warp_credentials),
            can_reregister_warp: !busy
                && !removing
                && !self.warp_discard
                && saved_warp.is_some_and(|form| !form.dirty()),
            warp_no_credentials: saved_warp.is_some_and(|form| !form.warp_credentials),
            warp: tr("warp", "addTitle"),
            warp_register_note: tr("warp", "note"),
            warp_done_heading: tr("warp", "doneTitle"),
            warp_apply_license: tr("warp", "applyLicenseAction"),
            warp_reregister: tr("meshJoin", "reregister"),
            warp_reregister_confirm: tr("nodes", "meshWarpReRegisterMsg"),
            warp_discard_message: tr(
                "warp",
                if self.registered_warp.is_some() {
                    "discardRegisteredMsg"
                } else {
                    "discardMsg"
                },
            ),
            warp_no_credentials_message: tr("warp", "errNoCreds"),
            can_paste_config: self.form.as_ref().is_some_and(|form| {
                form.protocol == MeshProtocol::WireGuard && !form.subscription_managed()
            }) && !busy
                && !removing,
            paste_format: tr("wg", "pasteLabel"),
            paste: tr("wg", "paste"),
            parse: tr("wg", "parse"),
            busy,
            can_delete: !busy
                && !removing
                && !self.quick_exit
                && !self.account_entry
                && !self.warp_discard
                && clean.is_some(),
            removal_open: removing,
            removal_ready: self
                .removal
                .as_ref()
                .is_some_and(|removal| !removal.fallback.is_empty()),
            can_login: login_options.is_some(),
            can_login_saved_key: login_options.is_some_and(|form| {
                form.new_tailscale_key_entered()
                    || form.tailscale_replacement_key().is_some()
                    || !form.dirty() && (form.key_available || form.reusable_key)
            }),
            can_logout: !busy
                && !removing
                && !self.quick_exit
                && saved_ts.is_some_and(|form| form.tailscale_replacement_key().is_none())
                && self.logout_stop.is_none(),
            can_stop_and_logout: !busy
                && self.logout_stop.is_some()
                && (saved_ts.is_some() || self.replace_after_stop.is_some()),
            stop_and_logout: tr(
                "ts",
                if self.replace_after_stop.is_some() {
                    "switchStopConfirm"
                } else {
                    "logoutStopConfirm"
                },
            ),
            can_cancel_login: active_login || provisional,
            can_open_auth_url: self.auth_url(state).is_some(),
            login_confirmation: login_options
                .map(|form| login_confirmation(state, form, lang, false))
                .unwrap_or_default(),
            key_login_confirmation: login_options
                .map(|form| login_confirmation(state, form, lang, true))
                .unwrap_or_default(),
            feedback: self
                .form
                .as_ref()
                .and_then(|form| form.feedback)
                .or(self.feedback)
                .map_or_else(SharedString::default, |(section, key)| tr(section, key)),
            progress: label.map_or_else(SharedString::default, |(section, key)| tr(section, key)),
            heading: super::locale_catalog(lang)["nodes"]["tab"]["mesh"]
                .as_str()
                .unwrap_or_default()
                .into(),
            edit_heading: self
                .form
                .as_ref()
                .map_or_else(SharedString::default, |form| {
                    match (form.protocol, form.id.is_empty()) {
                        (MeshProtocol::Tailscale, true) => tr("ts", "loginTitle"),
                        (MeshProtocol::Tailscale, false) if self.account_entry => {
                            format!("{} · {}", tr("ts", "accountActions"), form.name()).into()
                        }
                        (MeshProtocol::Tailscale, false) => tr("ts", "settingsTitle"),
                        (MeshProtocol::WireGuard, true) => tr("wg", "addTitle"),
                        (MeshProtocol::WireGuard, false) => tr("wg", "editTitle"),
                        (MeshProtocol::Warp, true) => tr("warp", "addTitle"),
                        (MeshProtocol::Warp, false) => tr("warp", "editTitle"),
                    }
                }),
            wire_guard: tr("wg", "addTitle"),
            tailscale: tr("ts", "loginTitle"),
            add_tunnel: tr("nodes", "meshAddAccess"),
            empty: tr("nodes", "meshEmpty")
                .split(". ")
                .next()
                .unwrap_or_default()
                .into(),
            edit: tr("common", "edit"),
            save: if self.warp_done {
                tr("common", "done")
            } else if self.registered_warp.is_some() {
                tr("common", "retry")
            } else if warp.is_some_and(|form| form.id.is_empty()) {
                tr("warp", "registerAndSave")
            } else {
                tr("common", "save")
            },
            close: tr("common", "close"),
            confirm: tr("common", "confirm"),
            discard: tr(
                "common",
                if self.account_entry && !self.account_discard {
                    "close"
                } else {
                    "cancel"
                },
            ),
            remove: if saved_warp.is_some() {
                tr("meshJoin", "deregister")
            } else {
                tr("common", "delete")
            },
            login: tr("ts", "browserLogin"),
            login_saved_key: if login_options.is_some_and(|form| {
                form.new_tailscale_key_entered() || form.tailscale_replacement_key().is_some()
            }) {
                tr("ts", "authKey")
            } else {
                tr("ts", "reuseSavedAuthKey")
            },
            cancel_login: tr("common", "cancel"),
            open_auth_url: tr("ts", "openUrl"),
            copy_auth_url: tr("common", "copy"),
            logout: tr("ts", "logout"),
            remove_confirm: if saved_warp.is_some() {
                tr("nodes", "meshWarpDeregisterMsg")
            } else {
                words(lang, "nodes", "deleteConfirmMobile")
                    .replace("{{name}}", self.form.as_ref().map_or("", Form::name))
                    .into()
            },
            logout_confirm: tr(
                "ts",
                if cfg!(target_os = "ios") {
                    "logoutStartsConnectionNote"
                } else {
                    "logout"
                },
            ),
        }
    }
}

fn warp_feedback(error: WarpFailure) -> Label {
    match error {
        WarpFailure::Changed => ("warp", "deviceChanged"),
        WarpFailure::SlotOccupied => ("meshJoin", "warpConfigured"),
        WarpFailure::Registration => ("common", "saveFailed"),
        WarpFailure::Save => ("warp", "registeredSaveFailed"),
        WarpFailure::Readback => ("warp", "registeredRefreshFailed"),
        WarpFailure::NoCredentials => ("warp", "errNoCreds"),
        WarpFailure::License => ("warp", "errLicense"),
        WarpFailure::Deregistration => ("warp", "deregisterQueueFailed"),
    }
}

fn login_waiting(receipt: &LoginProgressReceipt, pending: bool) -> bool {
    match receipt.phase.as_str() {
        "authorized" | "cancelled" | "failed" | "timedOut" | "inMainCore" => false,
        // A live main-core observer publishes this same phase before its
        // browser URL arrives. The completed handoff has no request or URL.
        "mainCore" => pending || receipt.url.is_some(),
        _ => true,
    }
}

fn browser_address(receipt: &LoginProgressReceipt) -> Option<String> {
    if !matches!(receipt.phase.as_str(), "awaitingAuth" | "mainCore") {
        return None;
    }
    let value = receipt
        .url
        .as_deref()
        .and_then(validated_tailscale_auth_url)?;
    let parsed = reqwest::Url::parse(&value).ok()?;
    (parsed.username().is_empty() && parsed.password().is_none()).then_some(value)
}

fn delivery_address(receipt: &LoginProgressReceipt, automatic: bool) -> Option<String> {
    if automatic && receipt.phase == "mainCore" && receipt.reason.is_some() {
        return None;
    }
    browser_address(receipt)
}

fn browser_scope_current(state: &AppRuntime, receipt: &LoginProgressReceipt) -> bool {
    receipt
        .main_generation
        .is_none_or(|generation| state.proxy().core_generation() == generation)
}

fn login_confirmation(_state: &AppRuntime, form: &Form, lang: Lang, key: bool) -> SharedString {
    let replacement = key && form.tailscale_replacement_key().is_some();
    let edited = replacement || !form.id.is_empty() && form.dirty();
    #[cfg(target_os = "android")]
    if !form.id.is_empty()
        && (key || form.credential_present || form.control_changed())
        && _state.proxy().core_running()
    {
        // The existing Android credential transaction may stop the owning
        // proxy. A cached session alone does not establish current ownership.
        let held = _state.mesh().main_owns_tailscale(&form.id, true);
        let notice = match (replacement || form.control_changed(), held) {
            (true, true) => "switchStopMessage",
            (true, false) => "switchStopUnsureMessage",
            (false, true) => "loginStopMessage",
            (false, false) => "loginStopUnsureMessage",
        };
        return words(lang, "ts", notice).into();
    }
    if cfg!(target_os = "ios") {
        if edited {
            return format!(
                "{} {}",
                credential_login_effects(lang),
                ios_login_effects(lang)
            )
            .into();
        }
        return ios_login_effects(lang).into();
    }
    if form.credential_present || edited {
        return credential_login_effects(lang).into();
    }
    SharedString::default()
}

fn ios_login_effects(lang: Lang) -> &'static str {
    match lang {
        Lang::ZhCN => "登录可能启动或重新连接 VPN，系统可能要求授权。",
        Lang::ZhTW => "登入可能啟動或重新連線 VPN，系統可能要求授權。",
        Lang::EnUS => "Signing in may start or reconnect the VPN. iOS may ask for permission.",
        Lang::Ru => "Вход может запустить или переподключить VPN. iOS может запросить разрешение.",
        Lang::Fa => {
            "ورود ممکن است وی‌پی‌ان را راه‌اندازی یا دوباره وصل کند. iOS ممکن است اجازه بخواهد."
        }
    }
}

fn credential_login_effects(lang: Lang) -> &'static str {
    match lang {
        Lang::ZhCN => "重新登录前，Polaris 可能会结束此节点当前的登录会话。",
        Lang::ZhTW => "重新登入前，Polaris 可能會結束此節點目前的登入工作階段。",
        Lang::EnUS => "Polaris may end this node’s current session before signing in again.",
        Lang::Ru => "Перед повторным входом Polaris может завершить текущий сеанс этого узла.",
        Lang::Fa => "پیش از ورود دوباره، Polaris ممکن است نشست فعلی این گره را پایان دهد.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mesh_refresh_preserves_tunnel_and_peer_rows_for_the_same_edit() {
        use polaris_slint_desktop_surface::{TsExitChoice, TsStatusRow};

        let projection = |context: &str, selected, peers: &str| {
            let mut model = MeshModel {
                tunnels: ModelRc::new(VecModel::from(vec![MeshRow {
                    id: "openconnect".into(),
                    ..Default::default()
                }])),
                ..Default::default()
            };
            model.ts_exits.context = context.into();
            model.ts_exits.rows = ModelRc::new(VecModel::from(vec![TsExitChoice {
                value: "100.64.0.4".into(),
                selected,
                ..Default::default()
            }]));
            model.ts_exits.status_rows = ModelRc::new(VecModel::from(vec![TsStatusRow {
                label: "Peers".into(),
                value: peers.into(),
            }]));
            model
        };

        let current = projection("1:mesh", false, "1/2");
        let mut next = projection("1:mesh", true, "2/2");
        retain_editor_models(&current, &mut next);
        assert_eq!(current.tunnels, next.tunnels);
        assert_eq!(current.ts_exits.rows, next.ts_exits.rows);
        assert_eq!(current.ts_exits.status_rows, next.ts_exits.status_rows);
        assert!(current.ts_exits.rows.row_data(0).unwrap().selected);
        assert_eq!(
            current.ts_exits.status_rows.row_data(0).unwrap().value,
            "2/2"
        );

        let mut other = projection("1:other", false, "1/2");
        retain_editor_models(&current, &mut other);
        assert_ne!(current.ts_exits.rows, other.ts_exits.rows);
        assert_ne!(current.ts_exits.status_rows, other.ts_exits.status_rows);
        assert!(current.ts_exits.rows.row_data(0).unwrap().selected);
    }

    fn login_attempt() -> Login {
        Login {
            id: "tailnet".into(),
            attempt: "request".into(),
            draft: false,
            profile_edit_mode: None,
            admission: LogPrivacyStamp::new(1, false),
            browser_urls: HashSet::new(),
            delivery: Arc::new(BrowserDelivery::default()),
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dashboard_and_taildrop_do_not_replace_a_backup_preview_or_a_node_draft() {
        use crate::slint_host::{taildrop::can_focus_taildrop, view::can_focus_tailnet};
        use polaris_slint_desktop_surface::{BackupModel, NodeEditorModel};

        i_slint_backend_testing::init_no_event_loop();
        let ui = Dashboard::new().unwrap();
        ui.set_page(ApplicationPage::Settings);
        ui.set_backup_enabled(true);
        ui.invoke_show_backup(true);
        assert!(can_focus_tailnet(&ui) && can_focus_taildrop(&ui));
        ui.set_backup_data(BackupModel {
            preview: true,
            ..Default::default()
        });
        assert!(!can_focus_tailnet(&ui) && !can_focus_taildrop(&ui));
        ui.set_backup_data(BackupModel::default());
        ui.invoke_show_backup(false);
        ui.set_page(ApplicationPage::Nodes);
        ui.set_node_editor_model(NodeEditorModel {
            open: true,
            ..Default::default()
        });
        assert!(!can_focus_tailnet(&ui) && !can_focus_taildrop(&ui));
        ui.set_node_editor_model(NodeEditorModel::default());
        ui.set_mesh_editor_open(true);
        assert!(can_focus_tailnet(&ui) && !can_focus_taildrop(&ui));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn replacing_the_mesh_editor_retires_only_the_previous_nodes_login() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = Dashboard::new().unwrap();
        let login = login_attempt();
        let delivery = login.delivery.clone();
        let mut view = MeshView {
            login: Some(login),
            ..Default::default()
        };
        let config = serde_json::json!({"servers": []});
        for id in ["tailnet", "other"] {
            let row = serde_json::json!({"id": id, "protocol": "tailscale"});
            let form = Form::new(1, MeshProtocol::Tailscale, Some(&row));
            view.install_form(&ui, &config, Lang::EnUS, form);
            assert_eq!(view.login.is_some(), id == "tailnet");
            assert_eq!(delivery.current(), id == "tailnet");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn closing_an_account_drops_its_reply_before_opening_the_next_node() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = Dashboard::new().unwrap();
        let (reply, receiver) = oneshot::channel();
        let mut view = MeshView {
            account_entry: true,
            pending: Some(receiver),
            ..Default::default()
        };
        view.clear_form(&ui);
        assert!(reply.is_closed());
        assert!(view.pending.is_none());
        assert!(!view.account_entry);
    }

    #[test]
    fn auto_delivery_and_notification_have_separate_attempt_claims() {
        let mut login = login_attempt();
        assert!(login.claim_browser("https://login.example.test/start", true));
        assert!(!login.claim_browser("https://login.example.test/start", true));
        assert!(login.claim_browser("https://login.example.test/start", false));
        assert!(login.claim_browser("https://login.example.test/next", true));
        assert!(!login.claim_browser("https://login.example.test/start", true));
        assert!(login.delivery.claim_notification());
        assert!(!login.delivery.claim_notification());

        let pending = Arc::new(BrowserDelivery::default());
        login.delivery = Arc::clone(&pending);
        drop(login);
        assert!(!pending.current());
        assert!(!pending.claim_notification());
    }

    #[test]
    fn browser_admission_requires_an_active_receipt_and_a_plain_web_url() {
        let mut receipt = LoginProgressReceipt {
            server_id: "tailnet".into(),
            attempt_id: "login".into(),
            phase: "awaitingAuth".into(),
            reason: None,
            url: Some("https://login.example.test/session".into()),
            main_generation: None,
            identity_epoch: None,
        };
        assert_eq!(browser_address(&receipt).as_deref(), receipt.url.as_deref());
        receipt.phase = "mainCore".into();
        assert!(login_waiting(&receipt, false));
        let url = receipt.url.take();
        assert!(login_waiting(&receipt, true));
        assert!(!login_waiting(&receipt, false));
        receipt.url = url;
        receipt.reason = Some("configurationPending".into());
        assert!(delivery_address(&receipt, true).is_none());
        assert!(delivery_address(&receipt, false).is_some());
        receipt.phase = "cancelled".into();
        assert!(browser_address(&receipt).is_none());
        receipt.phase = "mainCore".into();
        receipt.url = Some("https://fixture:opaque@login.example.test/session".into());
        assert!(browser_address(&receipt).is_none());
    }
}
