//! The network pane edits one saved publication through the existing runtime writer.
#[cfg(target_os = "macos")]
mod dns_takeover;
mod interfaces;
mod legacy_dns;
mod node_resolvers;
mod speed_preferences;
#[cfg(desktop)]
mod terminal_proxy;
#[cfg(desktop)]
mod tun_preview;
#[cfg(desktop)]
mod tunnel_conflicts;
mod utls_preferences;
use std::{
    cell::RefCell,
    collections::HashSet,
    net::IpAddr,
    time::{Duration, Instant},
};

use polaris_config_engine::{
    builder::{inbounds::emits_tun_strict_route, route::DEFAULT_BROWSER_DOH_SUFFIXES},
    node_dns::upstream::DEFAULT_SINGLE_ID,
    user_config::{
        effective_view::DEFAULT_FAKEIP_FILTER_LIST_VIEW_KEY,
        neighbor::{is_valid_mac_address, is_valid_neighbor_domain, normalize_neighbor_domain},
        proxy_ports::{local_proxy_port, PortConfig, DEFAULT_MIXED_PORT},
        rule_validate::{is_valid_ip_cidr, validate_rule_value},
        ProxyModeType,
    },
};
use polaris_helper_proto::Platform;
use polaris_slint_desktop_surface::{
    pages::NetworkSettingsIntent, ApplicationPage, Dashboard, DnsProtectionModel,
    DnsTakeoverDetails, NetworkListAction, NetworkListEntry, NetworkSettingField as Field,
    NetworkSettingGroup, NetworkSettingKind as Kind, NetworkSettingRow as Row,
    NetworkSettingsModel, NetworkSettingsSection as Section,
};
use serde_json::{json, Value};
use slint::{Model, ModelRc, VecModel};
use tokio::{runtime::Handle, sync::oneshot};

#[cfg(desktop)]
use super::actions::ConfirmedTakeover;
use super::{
    services::Services,
    view::{runtime, Owner},
};
use crate::{
    commands::config::{
        apply_frontend_view, config_version, overlay_runtime_staged_settings,
        patch_runtime_app_preference, read_runtime_staged_settings,
        set_runtime_mesh_login_fallback, stage_runtime_network_edit, MeshLoginFallbackWrite,
        StagedSettingsError, MESH_LOGIN_FALLBACK_KEY, TAKEOVER_EDIT_SERIAL,
    },
    i18n::{runtime_lang, Lang},
    runtime::{
        config::{Decision, PreparedConfigEdit},
        proxy::runtime_config::{HotConfigEditOutcome, StagedSaveOwner},
        AppRuntime,
    },
    slint_host::locale_catalog,
};

pub(super) struct NetworkSettingsView {
    owner: Owner,
    executor: Handle,
    services: Services,
    state: RefCell<State>,
}

#[derive(Clone, PartialEq, Eq)]
struct Stamp {
    revision: u64,
    version: String,
    generation: u64,
    staged_revision: u64,
}

struct Draft {
    field: Field,
    entry_id: String,
    value: String,
    stamp: Stamp,
}

#[derive(Default)]
struct State {
    surface: Surface,
    receipt_surface: Surface,
    painted: Option<(u64, u64, Lang, bool, u64)>,
    snapshot: Option<Stamp>,
    drafts: Vec<Draft>,
    add_after_save: Option<(Field, usize)>,
    pending: Option<Confirmation>,
    #[cfg(desktop)]
    confirmed_takeover: Option<ConfirmedTakeover>,
    in_flight: Option<oneshot::Receiver<Receipt>>,
    feedback: Option<Feedback>,
    revert_token: Option<String>,
    pending_checked: Option<Instant>,
    pending_apply: bool,
    has_staged_settings: bool,
    #[cfg(desktop)]
    saved_proxy_port: Option<u16>,
    #[cfg(desktop)]
    tunnel_conflicts: tunnel_conflicts::View,
    #[cfg(desktop)]
    tun_preview: tun_preview::View,
    #[cfg(target_os = "macos")]
    displaced_dns: dns_takeover::DnsTakeoverRead,
    interfaces: interfaces::View,
    utls: utls_preferences::View,
    #[cfg(desktop)]
    other_shells_open: bool,
    #[cfg(desktop)]
    system_proxy_clear_generation: Option<u64>,
    #[cfg(desktop)]
    system_proxy_cleared: Option<SystemProxyClearReceipt>,
    editing: Option<(Field, String)>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Surface {
    #[default]
    Hidden,
    #[cfg(desktop)]
    Home,
    #[cfg(desktop)]
    AppPolicy,
    #[cfg(desktop)]
    DnsProtection,
    Settings,
}

impl Surface {
    fn for_window(ui: &Dashboard) -> Self {
        if visible(ui) {
            return Self::Settings;
        }
        #[cfg(desktop)]
        if ui.get_desktop_dns_protection_visible() {
            return Self::DnsProtection;
        }
        #[cfg(desktop)]
        if ui.get_home_takeover_visible() {
            return Self::Home;
        }
        #[cfg(desktop)]
        if ui.get_application_takeover_visible() {
            return Self::AppPolicy;
        }
        Self::Hidden
    }

    fn admits(self, field: Field) -> bool {
        #[cfg(not(desktop))]
        let _ = field;
        match self {
            Self::Settings => true,
            #[cfg(desktop)]
            Self::Home | Self::AppPolicy => {
                matches!(field, Field::Takeover | Field::Confirm | Field::Cancel)
            }
            #[cfg(desktop)]
            Self::DnsProtection => matches!(
                field,
                Field::FakeIpFilter | Field::FakeIpExceptions | Field::Confirm | Field::Cancel
            ),
            Self::Hidden => false,
        }
    }
}

enum Confirmation {
    #[cfg(desktop)]
    Takeover {
        request: ConfirmedTakeover,
        pending_apply: bool,
    },
    #[cfg(desktop)]
    ClearSystemProxy(u64),
    FakeIp {
        intent: NetworkSettingsIntent,
        stamp: Stamp,
    },
    StagePending {
        edit: Box<PreparedConfigEdit>,
        owner: StagedSaveOwner,
        expected_stage: u64,
    },
    RotateSecret {
        edit: Box<PreparedConfigEdit>,
        owner: StagedSaveOwner,
    },
    Revert(String),
}

enum Receipt {
    Saved(Option<&'static str>),
    SavedWithFakeIpCorrection(Option<&'static str>),
    DraftChanged,
    Unchanged,
    AutoSelect(Option<AutoSelectFeedback>),
    #[cfg(desktop)]
    SystemProxyCleared(SystemProxyClearReceipt),
    Reverted,
    Confirm(Confirmation),
    Error(Feedback),
}

#[cfg(desktop)]
#[derive(Clone, Copy)]
enum SystemProxyClearReceipt {
    Cleared,
    Unconfirmed,
    Unavailable,
}

#[derive(Clone, Copy)]
enum Feedback {
    Saved,
    Reverted,
    SavedWithFakeIpCorrection(Option<&'static str>),
    SavedPending(&'static str),
    RuntimeUnconfirmed,
    Conflict,
    Blocked,
    Failed,
    #[cfg(desktop)]
    CopyFailed,
    Invalid(Field),
    ListEntry(Field, &'static str),
    ResolverQuota(Field),
    ResolverUnsupported,
    AutoSelect(AutoSelectFeedback),
}

#[derive(Clone, Copy)]
enum AutoSelectFeedback {
    Confirmed(&'static str),
    Waiting(&'static str),
    Rejected(&'static str),
}

impl AutoSelectFeedback {
    fn message(self, lang: Lang) -> String {
        match self {
            Self::Confirmed(key) => words(lang, &["autoSelect", key]).to_owned(),
            Self::Waiting(key) => words(lang, &["autoSelect", "receipt", key])
                .replace("{{name}}", words(lang, &["autoSelect", "auto"])),
            Self::Rejected(code) => words(lang, &["autoSelect", "error", code]).to_owned(),
        }
    }
}

impl NetworkSettingsView {
    pub(super) fn new(owner: Owner, executor: Handle, services: Services) -> Self {
        Self {
            owner,
            executor,
            services,
            state: RefCell::default(),
        }
    }

    fn refresh_surface(ui: &Dashboard, state: &mut State, window_visible: bool) -> bool {
        // Minimizing pauses reads. Only changing the owning page or locking
        // the UI should drop drafts and their original revision stamps.
        let surface = Surface::for_window(ui);
        #[cfg(desktop)]
        if surface == Surface::Hidden
            && state.surface == Surface::Settings
            && ui.get_settings_open()
            && !ui.get_privacy_covered()
        {
            // A sibling preference temporarily unmounts the same editor.
            state.painted = None;
            return false;
        }
        if state.surface != surface {
            let settings = surface == Surface::Settings;
            #[cfg(desktop)]
            if state.surface == Surface::DnsProtection {
                ui.set_dns_protection(Default::default());
            }
            state.surface = surface;
            // A late confirmation belongs to the visit that initiated the write.
            state.receipt_surface = Surface::Hidden;
            state.painted = None;
            state.snapshot = None;
            state.drafts.clear();
            state.add_after_save = None;
            state.pending = None;
            #[cfg(desktop)]
            {
                state.confirmed_takeover = None;
                state.system_proxy_cleared = None;
            }
            state.feedback = None;
            state.pending_checked = None;
            if !settings {
                state.pending_apply = false;
            }
            #[cfg(desktop)]
            if !settings {
                state.tunnel_conflicts = tunnel_conflicts::View::default();
                state.tun_preview.invalidate();
                state.other_shells_open = false;
            }
            #[cfg(target_os = "macos")]
            if !settings && surface != Surface::DnsProtection {
                state.displaced_dns.leave();
            }
            if !settings {
                state.interfaces.leave();
                #[cfg(mobile)]
                state.utls.leave();
            }
        }
        window_visible && surface != Surface::Hidden
    }

    pub(super) fn refresh(&self, ui: &Dashboard, window_visible: bool) {
        let mut state = self.state.borrow_mut();
        let should_read = Self::refresh_surface(ui, &mut state, window_visible);
        let surface = state.surface;
        let settings = surface == Surface::Settings;
        #[cfg(target_os = "macos")]
        let show_dns_report = settings || surface == Surface::DnsProtection;
        if let Some(receiver) = state.in_flight.as_mut() {
            let result = match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(oneshot::error::TryRecvError::Closed) => Some(Receipt::Error(Feedback::Failed)),
                Err(oneshot::error::TryRecvError::Empty) => None,
            };
            if let Some(receipt) = result {
                state.in_flight = None;
                state.painted = None;
                if !matches!(
                    receipt,
                    Receipt::Saved(_) | Receipt::DraftChanged | Receipt::Unchanged
                ) {
                    state.add_after_save = None;
                }
                if matches!(receipt, Receipt::Saved(_))
                    && state
                        .editing
                        .as_ref()
                        .is_some_and(|(field, _)| *field == Field::SpeedUrl)
                {
                    self.services.on_config_changed();
                }
                if surface != Surface::Hidden && state.receipt_surface == surface {
                    match receipt {
                        Receipt::Saved(pending) => {
                            clear_completed_draft(&mut state);
                            state.feedback =
                                Some(pending.map_or(Feedback::Saved, Feedback::SavedPending));
                        }
                        Receipt::SavedWithFakeIpCorrection(pending) => {
                            clear_completed_draft(&mut state);
                            state.feedback = Some(Feedback::SavedWithFakeIpCorrection(pending));
                        }
                        Receipt::DraftChanged | Receipt::Unchanged => {
                            clear_completed_draft(&mut state);
                            state.feedback = None;
                        }
                        Receipt::AutoSelect(feedback) => {
                            clear_completed_draft(&mut state);
                            state.feedback = feedback.map(Feedback::AutoSelect);
                        }
                        Receipt::Reverted => state.feedback = Some(Feedback::Reverted),
                        #[cfg(desktop)]
                        Receipt::SystemProxyCleared(receipt) => {
                            state.system_proxy_cleared = Some(receipt);
                        }
                        Receipt::Confirm(confirm) => state.pending = Some(confirm),
                        Receipt::Error(error) => state.feedback = Some(error),
                    }
                    state.pending_checked = None;
                }
            }
        }
        if !should_read {
            return;
        }
        let owner = runtime(&self.owner);
        let lang = runtime_lang(Some(&owner));
        // Deliver once when the original editor is visible again.
        let done = match state.feedback {
            Some(Feedback::Saved) => Some(words(lang, &["common", "saved"])),
            Some(Feedback::Reverted) => Some(words(lang, &["home", "pendingRevertedOne"])),
            _ => None,
        };
        if let Some(message) = done {
            state.feedback = None;
            ui.invoke_show_toast(message.into());
        }
        let revision = owner.config().saved_revision();
        let generation = owner.proxy().core_generation();
        #[cfg(desktop)]
        if settings {
            let clear_generation = owner.proxy().system_proxy_residual_clear_generation();
            if state.system_proxy_clear_generation != clear_generation {
                state.system_proxy_clear_generation = clear_generation;
                state.painted = None;
            }
        }
        #[cfg(desktop)]
        if settings && state.tunnel_conflicts.refresh(owner.proxy()) {
            state.painted = None;
        }
        #[cfg(desktop)]
        if settings && state.tun_preview.refresh(&self.owner, &self.executor) {
            state.painted = None;
        }
        if settings
            && state
                .interfaces
                .refresh(owner.proxy().network_epoch(), &self.executor)
        {
            state.painted = None;
        }
        #[cfg(mobile)]
        // DNS and TUN share the settings host but do not display TLS profiles.
        if settings
            && ui.get_show_network_settings()
            && state.utls.refresh(&self.owner, &self.executor)
        {
            state.painted = None;
        }
        if settings
            && (state.painted.is_none()
                || state
                    .pending_checked
                    .is_none_or(|instant| instant.elapsed() >= Duration::from_millis(500)))
        {
            state.pending_apply = owner.proxy().slint_pending_changes().pending_apply;
            state.pending_checked = Some(Instant::now());
        }
        #[cfg(target_os = "macos")]
        if show_dns_report && state.displaced_dns.refresh(&self.owner, &self.executor) {
            state.painted = None;
        }
        let Ok(staged) = read_runtime_staged_settings(&owner) else {
            return;
        };
        let key = (
            revision,
            generation,
            lang,
            state.pending_apply,
            staged.revision,
        );
        if state.painted == Some(key) {
            return;
        }
        let Ok(raw) = owner.config().current() else {
            state.snapshot = None;
            #[cfg(desktop)]
            if surface == Surface::DnsProtection {
                let mut data = dns_protection_copy(lang);
                data.settings.feedback = words(lang, &["common", "configLoadFail"]).into();
                ui.set_dns_protection(data);
                return;
            }
            ui.set_network_settings_data(NetworkSettingsModel {
                feedback: words(lang, &["common", "configLoadFail"]).into(),
                ..Default::default()
            });
            return;
        };
        if owner.config().saved_revision() != revision {
            return;
        }

        let version = config_version(&raw);
        #[cfg(desktop)]
        let saved_port = settings.then(|| saved_proxy_port(&raw));
        let mut view = raw;
        let Ok(overlay) = overlay_runtime_staged_settings(&owner, &mut view) else {
            return;
        };
        if overlay.revision != staged.revision || owner.config().saved_revision() != revision {
            return;
        }
        state.has_staged_settings = settings && !overlay.fields.is_empty();
        #[cfg(desktop)]
        {
            state.saved_proxy_port = saved_port;
        }
        state.painted = Some(key);
        let stamp = Stamp {
            revision,
            version,
            generation,
            staged_revision: staged.revision,
        };
        state.refresh_stamp(stamp);
        state.revert_token = if settings && state.pending_apply {
            owner.proxy().pending_changes().saved_settings_revert_token
        } else {
            None
        };
        #[cfg(desktop)]
        if matches!(surface, Surface::Home | Surface::AppPolicy) {
            let mut data = project_feedback(lang, platform(), &state, &[]);
            data.takeover = takeover_row(&view, lang, platform());
            data.takeover.title = words(lang, &["home", "takeoverMethod"]).into();
            ui.set_network_settings_data(data);
            return;
        }
        apply_frontend_view(&mut view);
        #[cfg(target_os = "macos")]
        let displaced_resolvers = state.displaced_dns.addresses();
        #[cfg(not(target_os = "macos"))]
        let displaced_resolvers = &[];
        #[cfg(desktop)]
        if surface == Surface::DnsProtection {
            let mut data =
                project_dns_protection(&view, lang, platform(), &state, displaced_resolvers);
            refresh_groups(&ui.get_dns_protection().settings, &mut data.settings);
            ui.set_dns_protection(data);
            return;
        }
        let mut next = project(&view, lang, platform(), &state, displaced_resolvers);
        refresh_groups(&ui.get_network_settings_data(), &mut next);
        ui.set_network_settings_data(next);
    }

    pub(super) fn intent(&self, ui: &Dashboard, mut intent: NetworkSettingsIntent) {
        let surface = Surface::for_window(ui);
        if !surface.admits(intent.field)
            || crate::commands::config::PRIVACY_MODE.load(std::sync::atomic::Ordering::Acquire)
        {
            return;
        }
        let mut state = self.state.borrow_mut();
        if state.surface != surface || state.in_flight.is_some() {
            return;
        }
        state.receipt_surface = surface;
        if intent.field == Field::Cancel {
            state.pending = None;
            state.feedback = None;
            state.painted = None;
            return;
        }
        if intent.field == Field::Confirm {
            if let Some(confirmation) = state.pending.take() {
                match confirmation {
                    #[cfg(desktop)]
                    Confirmation::Takeover { request, .. } => {
                        state.confirmed_takeover = Some(request);
                    }
                    other => {
                        state.in_flight = Some(self.enqueue(move |owner| confirm(owner, other)))
                    }
                }
                state.painted = None;
            }
            return;
        }
        if state.pending.is_some() {
            return;
        }
        if intent.field == Field::ClearSystemProxy {
            #[cfg(desktop)]
            if intent.submit && !intent.discard_draft {
                state.system_proxy_cleared = None;
                if let Some(generation) = runtime(&self.owner)
                    .proxy()
                    .system_proxy_residual_clear_generation()
                {
                    state.pending = Some(Confirmation::ClearSystemProxy(generation));
                } else {
                    state.system_proxy_cleared = Some(SystemProxyClearReceipt::Unavailable);
                }
                state.painted = None;
            }
            return;
        }
        if intent.field == Field::Revert {
            if let Some(token) = state.revert_token.clone() {
                state.pending = Some(Confirmation::Revert(token));
                state.painted = None;
            }
            return;
        }
        #[cfg(desktop)]
        if matches!(
            intent.field,
            Field::RefreshTunnelConflicts | Field::ToggleTunnelConflictReason
        ) {
            if intent.submit && !intent.discard_draft {
                if intent.field == Field::ToggleTunnelConflictReason {
                    state.tunnel_conflicts.toggle_reason();
                } else {
                    state.tunnel_conflicts.refresh(runtime(&self.owner).proxy());
                }
                state.painted = None;
            }
            return;
        }
        #[cfg(desktop)]
        if intent.field == Field::RefreshTunPreview {
            if intent.submit && !intent.discard_draft {
                state.tun_preview.invalidate();
                state.painted = None;
            }
            return;
        }
        #[cfg(desktop)]
        if intent.field == Field::ToggleTerminalShells {
            if intent.submit && !intent.discard_draft {
                state.other_shells_open = !state.other_shells_open;
                state.painted = None;
            }
            return;
        }
        #[cfg(desktop)]
        if intent.field == Field::CopyTerminalProxy {
            if intent.submit && !intent.discard_draft {
                let owner = runtime(&self.owner);
                let copied = state
                    .snapshot
                    .as_ref()
                    .is_some_and(|stamp| terminal_proxy::copy(&owner, stamp, &intent.entry_id));
                state.feedback = (!copied).then_some(Feedback::CopyFailed);
                state.painted = None;
                drop(state);
                if copied {
                    let lang = runtime_lang(Some(&owner));
                    ui.invoke_show_toast(words(lang, &["connections", "copied"]).into());
                }
            }
            return;
        }
        if intent.field == Field::CopyDashboardSecret {
            #[cfg(desktop)]
            if intent.submit && !intent.discard_draft {
                let owner = runtime(&self.owner);
                let copied = copy_dashboard_secret(&owner);
                state.feedback = (!copied).then_some(Feedback::CopyFailed);
                state.painted = None;
                drop(state);
                if copied {
                    let lang = runtime_lang(Some(&owner));
                    ui.invoke_show_toast(words(lang, &["connections", "copied"]).into());
                }
            }
            return;
        }
        let Some(stamp) = state.snapshot.clone() else {
            return;
        };
        if matches!(intent.field, Field::DirectInterface | Field::ProxyInterface) {
            let owner = runtime(&self.owner);
            let lang = runtime_lang(Some(&owner));
            let Some(name) =
                state
                    .interfaces
                    .resolve(owner.proxy().network_epoch(), lang, &intent.value)
            else {
                state.feedback = Some(Feedback::Conflict);
                state.painted = None;
                return;
            };
            intent.value = name;
        }
        if intent.field == Field::UtlsPolicy {
            let owner = runtime(&self.owner);
            let lang = runtime_lang(Some(&owner));
            let Some(policy) = state.utls.resolve(&owner, lang, &intent.value) else {
                state.feedback = Some(Feedback::Conflict);
                state.painted = None;
                return;
            };
            intent.value = policy;
        }
        let Some((intent, stamp)) = state.prepare_edit(intent, stamp) else {
            return;
        };
        let services = self.services.clone();
        state.in_flight = Some(self.enqueue(move |owner| async move {
            let field = intent.field;
            let patch = if field == Field::AutoSwitchNode {
                Some(
                    intent
                        .value
                        .parse::<bool>()
                        .ok()
                        .map(|enabled| ("autoSwitchNode", enabled.into())),
                )
            } else {
                speed_preferences::app_patch(&intent)
            };
            if let Some(patch) = patch {
                return match patch {
                    Some((key, value)) => {
                        save_app_preference(&runtime(&owner), &services, key, value).await
                    }
                    None => Receipt::Error(Feedback::Invalid(field)),
                };
            }
            write(owner, intent, stamp, false).await
        }));
    }

    #[cfg(desktop)]
    pub(super) fn take_confirmed_takeover(&self) -> Option<ConfirmedTakeover> {
        self.state.borrow_mut().confirmed_takeover.take()
    }

    fn enqueue<F, Task>(&self, operation: F) -> oneshot::Receiver<Receipt>
    where
        F: FnOnce(Owner) -> Task + Send + 'static,
        Task: std::future::Future<Output = Receipt> + Send + 'static,
    {
        let owner = self.owner.clone();
        let (send, receive) = oneshot::channel();
        self.executor.spawn(async move {
            let _ = send.send(operation(owner).await);
        });
        receive
    }
}

impl State {
    fn refresh_stamp(&mut self, stamp: Stamp) {
        if self.in_flight.is_none() {
            if let Some((field, index)) = self.add_after_save.take() {
                self.drafts.push(Draft {
                    field,
                    entry_id: index.to_string(),
                    value: String::new(),
                    stamp: stamp.clone(),
                });
            }
        }
        self.snapshot = Some(stamp);
    }

    fn prepare_edit(
        &mut self,
        mut intent: NetworkSettingsIntent,
        stamp: Stamp,
    ) -> Option<(NetworkSettingsIntent, Stamp)> {
        if intent.discard_draft {
            self.drafts
                .retain(|draft| draft.field != intent.field || draft.entry_id != intent.entry_id);
            self.feedback = None;
            self.painted = None;
            return None;
        }
        // Add commits an unfinished row through the same validator as Enter.
        // Wait for the saved revision before binding the next blank row to it.
        if let Some((NetworkListAction::Add, next)) = intent.list {
            let field = intent.field;
            let mut unfinished = self
                .drafts
                .iter()
                .filter(|draft| draft.field == field)
                .filter_map(|draft| draft.entry_id.parse::<usize>().ok().map(|i| (i, draft)));
            if let Some((index, draft)) = unfinished.next() {
                intent.list = Some((NetworkListAction::Save, index));
                intent.submit = true;
                intent.entry_id.clone_from(&draft.entry_id);
                intent.value.clone_from(&draft.value);
                // Saved custom resolvers move out of the add editor into their own rows.
                // The next draft in the empty add editor always starts at index zero.
                let next = if field == Field::NodeResolverAdd {
                    0
                } else {
                    next
                };
                self.add_after_save = unfinished.next().is_none().then_some((field, next));
            }
        }
        if !intent.submit {
            let adding = matches!(intent.list, Some((NetworkListAction::Add, _)));
            if adding {
                self.painted = None;
                self.feedback = None;
            }
            if let Some(draft) = self
                .drafts
                .iter_mut()
                .find(|draft| draft.field == intent.field && draft.entry_id == intent.entry_id)
            {
                if !adding {
                    draft.value = intent.value;
                }
            } else {
                self.drafts.push(Draft {
                    field: intent.field,
                    entry_id: intent.entry_id,
                    value: intent.value,
                    stamp,
                });
            }
            return None;
        }

        let target = match intent.field {
            Field::NodeResolverDelete => Field::NodeResolverEdit,
            field => field,
        };
        let stamp = self
            .drafts
            .iter()
            .find(|draft| draft.field == target && draft.entry_id == intent.entry_id)
            .map_or(stamp, |draft| draft.stamp.clone());
        self.feedback = None;
        self.painted = None;
        self.editing = Some((target, intent.entry_id.clone()));
        Some((intent, stamp))
    }
}

fn clear_completed_draft(state: &mut State) {
    if let Some((field, entry_id)) = state.editing.take() {
        state
            .drafts
            .retain(|draft| draft.field != field || draft.entry_id != entry_id);
    }
}

#[cfg(desktop)]
fn copy_dashboard_secret(owner: &AppRuntime) -> bool {
    let secret = crate::commands::config::project_unlocked_ui_view(|| {
        owner.config().with_current(|saved| {
            if saved["singboxDashboard"].as_bool() != Some(true) {
                return None;
            }
            saved["clashApiSecret"]
                .as_str()
                .filter(|secret| !secret.is_empty())
                .map(str::to_owned)
        })
    });
    matches!(secret, Ok(Some(secret)) if crate::slint_host::write_clipboard(&secret).is_ok())
}

pub(super) fn visible(ui: &Dashboard) -> bool {
    ui.get_page() == ApplicationPage::Settings
        && ui.get_network_settings_open()
        && !ui.get_backup_settings_open()
        && !ui.get_privacy_covered()
}

fn platform() -> Platform {
    Platform::parse(crate::runtime::proxy::platform_contracts::platform_tag())
}

async fn save_app_preference(
    owner: &AppRuntime,
    services: &Services,
    key: &'static str,
    value: Value,
) -> Receipt {
    let revision = owner.config().saved_revision();
    let result = patch_runtime_app_preference(owner, key, value).await;
    if result.success {
        if owner.config().saved_revision() == revision {
            Receipt::Unchanged
        } else {
            services.on_config_changed();
            Receipt::Saved(None)
        }
    } else if result.code.as_deref() == Some("CONFIG_WRITE_BLOCKED_BY_PENDING") {
        Receipt::Error(Feedback::Blocked)
    } else {
        Receipt::Error(Feedback::Failed)
    }
}

async fn write(
    owner: Owner,
    intent: NetworkSettingsIntent,
    stamp: Stamp,
    fake_ip_confirmed: bool,
) -> Receipt {
    let owner = runtime(&owner);
    if intent.field == Field::AutoSelect {
        let Ok(enabled) = intent.value.parse::<bool>() else {
            return Receipt::Error(Feedback::Invalid(Field::AutoSelect));
        };
        return set_auto_select(&owner, stamp, enabled).await;
    }
    if intent.field == Field::MeshLoginFallback {
        let Ok(enabled) = intent.value.parse::<bool>() else {
            return Receipt::Error(Feedback::Invalid(Field::MeshLoginFallback));
        };
        return match set_runtime_mesh_login_fallback(
            &owner,
            enabled,
            stamp.revision,
            &stamp.version,
            stamp.generation,
        )
        .await
        {
            Ok(MeshLoginFallbackWrite::Saved { changed: true }) => Receipt::Saved(None),
            Ok(MeshLoginFallbackWrite::Saved { changed: false }) => Receipt::Unchanged,
            Ok(MeshLoginFallbackWrite::RuntimeUnconfirmed) => {
                Receipt::Error(Feedback::RuntimeUnconfirmed)
            }
            Ok(MeshLoginFallbackWrite::Conflict) => Receipt::Error(Feedback::Conflict),
            Ok(MeshLoginFallbackWrite::Blocked) => Receipt::Error(Feedback::Blocked),
            Err(_) => Receipt::Error(Feedback::Failed),
        };
    }
    let _takeover = if intent.field == Field::Takeover {
        Some(TAKEOVER_EDIT_SERIAL.lock().await)
    } else {
        None
    };
    let config = owner.config();
    let Ok(staged) = read_runtime_staged_settings(&owner) else {
        return Receipt::Error(Feedback::Blocked);
    };
    if staged.revision != stamp.staged_revision {
        return Receipt::Error(Feedback::Conflict);
    }
    let draft = if staged.legacy_pending {
        return Receipt::Error(Feedback::Blocked);
    } else if staged.fields.is_empty() {
        None
    } else if matches!(intent.field, Field::Takeover | Field::RotateDashboardSecret) {
        return Receipt::Error(Feedback::Blocked);
    } else {
        let Ok(mut view) = config.current() else {
            return Receipt::Error(Feedback::Failed);
        };
        let Ok(overlay) = overlay_runtime_staged_settings(&owner, &mut view) else {
            return Receipt::Error(Feedback::Blocked);
        };
        if overlay.revision != stamp.staged_revision {
            return Receipt::Error(Feedback::Conflict);
        }
        Some(view)
    };
    let native_draft = draft.is_some();
    let ((changed, needs_confirmation), edit) = match config.prepare_config_edit(|candidate| {
        if !native_draft && config.has_staged_pending() {
            return Decision::Skip((Err(Feedback::Blocked), false));
        }
        if config.saved_revision() != stamp.revision
            || config_version(candidate) != stamp.version
            || owner.proxy().core_generation() != stamp.generation
        {
            return Decision::Skip((Err(Feedback::Conflict), false));
        }
        if let Some(draft) = draft {
            *candidate = draft;
        }
        if intent.field == Field::FakeIp
            && intent.value == "false"
            && !dns_v2(candidate)
            && !fake_ip_confirmed
            && effective_mode(candidate, platform()).is_tun()
            && fake_ip(candidate)
        {
            return Decision::Skip((Ok(false), true));
        }
        match change(candidate, &intent, platform()) {
            Ok(true) => Decision::Write((Ok(true), false)),
            result => Decision::Skip((result, false)),
        }
    }) {
        Ok(result) => result,
        Err(_) => return Receipt::Error(Feedback::Failed),
    };
    if let Err(error) = changed {
        return Receipt::Error(error);
    }
    if needs_confirmation {
        return Receipt::Confirm(Confirmation::FakeIp { intent, stamp });
    }
    let Some(edit) = edit else {
        return Receipt::Unchanged;
    };
    let proxy = &owner.proxy;
    let apply_owner = StagedSaveOwner::capture(proxy, edit.revision);
    if apply_owner.generation != stamp.generation {
        return Receipt::Error(Feedback::Conflict);
    }
    if native_draft {
        return stage_edit(&owner, &edit, apply_owner, stamp.staged_revision);
    }
    match proxy.apply_hot_config_edit_without_restart(&edit).await {
        Ok(HotConfigEditOutcome::Saved {
            runtime_apply,
            saved_offline,
            ..
        }) => {
            let pending = match runtime_apply.as_deref() {
                Some(receipt) if receipt.durability_pending() => {
                    Some("pendingHotDurabilityPending")
                }
                Some(receipt) if receipt.pending_apply || !receipt.ok => {
                    Some("pendingSavedStillNeedsApply")
                }
                None if !saved_offline && proxy.slint_pending_changes().pending_apply => {
                    Some("pendingSavedStillNeedsApply")
                }
                _ => None,
            };
            proxy.push_pending_changes();
            if intent.field == Field::Takeover
                && edit.previous["dnsConfig"]["enableFakeIp"].as_bool() == Some(false)
                && edit.candidate["dnsConfig"]["enableFakeIp"].as_bool() == Some(true)
            {
                Receipt::SavedWithFakeIpCorrection(pending)
            } else {
                Receipt::Saved(pending)
            }
        }
        #[cfg(desktop)]
        Ok(HotConfigEditOutcome::NeedsManual(_)) if intent.field == Field::Takeover => {
            let Some((expected, pending_apply)) = proxy.takeover_preview() else {
                return Receipt::Error(Feedback::Conflict);
            };
            if expected.saved_revision != stamp.revision
                || expected.generation != stamp.generation
                || expected.intent != apply_owner.intent
            {
                return Receipt::Error(Feedback::Conflict);
            }
            Receipt::Confirm(Confirmation::Takeover {
                request: ConfirmedTakeover {
                    mode: saved_mode(&edit.candidate),
                    expected,
                },
                pending_apply,
            })
        }
        Ok(HotConfigEditOutcome::NeedsManual(_))
            if intent.field == Field::RotateDashboardSecret =>
        {
            Receipt::Confirm(Confirmation::RotateSecret {
                edit: Box::new(edit),
                owner: apply_owner,
            })
        }
        Ok(HotConfigEditOutcome::NeedsManual(_)) => Receipt::Confirm(Confirmation::StagePending {
            edit: Box::new(edit),
            owner: apply_owner,
            expected_stage: stamp.staged_revision,
        }),
        Ok(HotConfigEditOutcome::BlockedByPending) => Receipt::Error(Feedback::Blocked),
        Ok(HotConfigEditOutcome::Rejected(reasons))
            if reasons.iter().any(|reason| {
                reason.code == crate::runtime::proxy::code::NODE_RESOLVER_UNSUPPORTED
            }) =>
        {
            Receipt::Error(Feedback::ResolverUnsupported)
        }
        Ok(HotConfigEditOutcome::Conflict | HotConfigEditOutcome::HostOwnershipChanged(_)) => {
            Receipt::Error(Feedback::Conflict)
        }
        _ => Receipt::Error(Feedback::Failed),
    }
}

async fn set_auto_select(owner: &AppRuntime, stamp: Stamp, enabled: bool) -> Receipt {
    if crate::commands::config::PRIVACY_MODE.load(std::sync::atomic::Ordering::Acquire) {
        return Receipt::Error(Feedback::Blocked);
    }
    let config = owner.config();
    if config.saved_revision() != stamp.revision
        || owner.proxy.core_generation() != stamp.generation
    {
        return Receipt::Error(Feedback::Conflict);
    }
    // Changing this preference can freeze active selector groups. The selection
    // owner must confirm those transitions before the saved switch can change.
    let outcome = owner.proxy.native_auto_set_enabled(enabled).await;
    let Ok(saved) = config.current() else {
        return Receipt::AutoSelect(Some(AutoSelectFeedback::Rejected(
            "AUTO_SELECT_READBACK_FAILED",
        )));
    };
    let feedback = match outcome {
        Ok(status) => match status.apply_outcome {
            Some("applied" | "saved") if auto_select_enabled(&saved) == enabled => {
                let key = if enabled {
                    "featureOn"
                } else if status.native_auto_groups.is_empty() {
                    "featureOff"
                } else {
                    "fixedCurrent"
                };
                Some(AutoSelectFeedback::Confirmed(key))
            }
            Some("applied" | "saved") => None,
            Some("deferred") => Some(AutoSelectFeedback::Waiting("deferred")),
            _ => Some(AutoSelectFeedback::Waiting("pending")),
        },
        Err(error) => {
            let code = match error.as_str() {
                "AUTO_SELECT_BUSY" => "AUTO_SELECT_BUSY",
                "AUTO_SELECT_INVALID_CONFIG" => "AUTO_SELECT_INVALID_CONFIG",
                "AUTO_SELECT_NO_ACTUAL_EXIT" => "AUTO_SELECT_NO_ACTUAL_EXIT",
                "AUTO_SELECT_REQUIRES_APPLY" => "AUTO_SELECT_REQUIRES_APPLY",
                "AUTO_SELECT_SCOPE_EMPTY" => "AUTO_SELECT_SCOPE_EMPTY",
                "AUTO_SELECT_SWITCHED_OFF" => "AUTO_SELECT_SWITCHED_OFF",
                _ => "AUTO_SELECT_SWITCH_FAILED",
            };
            Some(AutoSelectFeedback::Rejected(code))
        }
    };
    Receipt::AutoSelect(feedback)
}

fn auto_select_enabled(config: &Value) -> bool {
    config["autoSelectEnabled"].as_bool() == Some(true)
}

fn stage_edit(
    owner: &AppRuntime,
    edit: &PreparedConfigEdit,
    expected: StagedSaveOwner,
    expected_stage: u64,
) -> Receipt {
    match stage_runtime_network_edit(owner, edit, expected_stage, expected) {
        Ok(_) => Receipt::DraftChanged,
        Err(StagedSettingsError::Conflict) => Receipt::Error(Feedback::Conflict),
        Err(StagedSettingsError::Blocked) => Receipt::Error(Feedback::Blocked),
        Err(StagedSettingsError::Unsupported | StagedSettingsError::Failed) => {
            Receipt::Error(Feedback::Failed)
        }
    }
}

async fn confirm(owner: Owner, confirmation: Confirmation) -> Receipt {
    match confirmation {
        #[cfg(desktop)]
        Confirmation::Takeover { .. } => Receipt::Error(Feedback::Conflict),
        #[cfg(desktop)]
        Confirmation::ClearSystemProxy(generation) => {
            use SystemProxyClearReceipt::{Cleared, Unavailable, Unconfirmed};
            let owner = runtime(&owner);
            let receipt = if crate::commands::config::PRIVACY_MODE
                .load(std::sync::atomic::Ordering::Acquire)
            {
                Unavailable
            } else {
                match owner.proxy().clear_system_proxy_residual(generation).await {
                    Some(true) => Cleared,
                    Some(false) => Unconfirmed,
                    None => Unavailable,
                }
            };
            Receipt::SystemProxyCleared(receipt)
        }
        Confirmation::FakeIp { intent, stamp } => write(owner, intent, stamp, true).await,
        Confirmation::StagePending {
            edit,
            owner: apply_owner,
            expected_stage,
        } => stage_edit(&runtime(&owner), &edit, apply_owner, expected_stage),
        Confirmation::RotateSecret {
            edit,
            owner: apply_owner,
        } => {
            let owner = runtime(&owner);
            if owner.config().has_staged_pending()
                || crate::commands::config::PRIVACY_MODE.load(std::sync::atomic::Ordering::Acquire)
            {
                return Receipt::Error(Feedback::Blocked);
            }
            match owner
                .proxy()
                .commit_manual_resource_edit(&edit, apply_owner)
                .await
            {
                Ok(Some(_)) => {
                    owner.proxy().push_pending_changes();
                    Receipt::Saved(Some("pendingSavedStillNeedsApply"))
                }
                Ok(None) => Receipt::Error(Feedback::Conflict),
                Err(_) => Receipt::Error(Feedback::Failed),
            }
        }
        Confirmation::Revert(token) => {
            let owner = runtime(&owner);
            if owner
                .proxy()
                .revert_saved_proxy_settings(&token, crate::logging::set_level)
                .await
            {
                owner.proxy().push_pending_changes();
                Receipt::Reverted
            } else {
                Receipt::Error(Feedback::Conflict)
            }
        }
    }
}

pub(super) fn effective_mode(config: &Value, platform: Platform) -> ProxyModeType {
    saved_mode(config).effective_on(platform)
}

fn saved_mode(config: &Value) -> ProxyModeType {
    serde_json::from_value(config["proxyModeType"].clone()).unwrap_or_default()
}

fn dns_v2(config: &Value) -> bool {
    config["configSchemaVersion"]
        .as_u64()
        .is_some_and(|version| version >= 2)
}

fn fake_ip(config: &Value) -> bool {
    if dns_v2(config) {
        config["dnsDefaults"]["unmatchedAction"]["type"].as_str() == Some("fakeIp")
    } else {
        config["dnsConfig"]["enableFakeIp"].as_bool() != Some(false)
    }
}

const WEBRTC_OPTIONS: [&str; 3] = ["off", "proxy", "block"];

fn saved_proxy_port(config: &Value) -> u16 {
    struct SavedPorts {
        mixed: Option<u16>,
        http: Option<u16>,
    }

    impl PortConfig for SavedPorts {
        fn mixed_port(&self) -> Option<u16> {
            self.mixed
        }

        fn http_port(&self) -> Option<u16> {
            self.http
        }

        fn control_port(&self) -> Option<u16> {
            None
        }
    }

    let port = |name: &str| config[name].as_u64().and_then(|port| port.try_into().ok());
    local_proxy_port(&SavedPorts {
        mixed: port("mixedPort"),
        http: port("httpPort"),
    })
}

fn system_dns_supported(platform: Platform) -> bool {
    matches!(platform, Platform::Mac | Platform::Linux)
}

const TAKEOVER_MODES: [(ProxyModeType, &str); 3] = [
    (ProxyModeType::Tun, "takeoverTun"),
    (ProxyModeType::SystemProxy, "takeoverSystemProxy"),
    (ProxyModeType::Manual, "takeoverManual"),
];

fn takeover_options(lang: Lang, mode: ProxyModeType) -> ([&'static str; 3], i32) {
    let labels = TAKEOVER_MODES.map(|(_, key)| words(lang, &["home", key]));
    let selected = TAKEOVER_MODES
        .iter()
        .position(|(kind, _)| *kind == mode)
        .expect("every takeover mode has a label");
    (labels, selected as i32)
}

const DNS_CONNECTION_MODES: [&str; 2] = ["preserveDomain", "dnsRules"];
const MAC_FILTER_MODES: [Option<&str>; 3] = [None, Some("include"), Some("exclude")];

fn dns_connection_resolution_index(config: &Value) -> usize {
    let resolves_with_rules = match config["configSchemaVersion"].as_u64().unwrap_or(0) {
        4.. => config["dnsDefaults"]["connectionResolution"].as_str() == Some("dnsRules"),
        2..=3 => config["routeDefaults"]["destinationResolution"].as_str() == Some("dnsRules"),
        _ => config["resolveBeforeDial"].as_bool() == Some(true),
    };
    usize::from(resolves_with_rules)
}

fn mac_filter_mode_index(config: &Value) -> usize {
    let mode = config["tunConfig"]["macFilterMode"].as_str();
    MAC_FILTER_MODES
        .iter()
        .position(|value| *value == mode)
        .unwrap_or_default()
}

fn change(
    config: &mut Value,
    intent: &NetworkSettingsIntent,
    platform: Platform,
) -> Result<bool, Feedback> {
    let field = intent.field;
    let input = intent.value.as_str();
    let entry_id = intent.entry_id.as_str();
    let bad = Feedback::Invalid(field);
    let tun_active = effective_mode(config, platform).is_tun();
    let mobile = matches!(platform, Platform::Android | Platform::Ios);
    let bypass = config["bypassLAN"].as_bool() != Some(false);
    let filter = config["fakeIpFilter"].as_bool() != Some(false);
    let mut view = config.clone();
    polaris_config_engine::user_config::effective_view::ensure_effective_config(&mut view);
    let auto_route = view["tunConfig"]["autoRoute"].as_bool() == Some(true);
    let toggle = || input.parse::<bool>().map_err(|_| bad);
    let choice = || input.parse::<usize>().map_err(|_| bad);
    let update_list = |saved: Vec<String>| edit_list(saved, intent, mobile);

    let (path, value) = match field {
        Field::Takeover if !mobile => {
            let mode = if input == "tun" {
                ProxyModeType::Tun
            } else {
                TAKEOVER_MODES.get(choice()?).ok_or(bad)?.0
            };
            if saved_mode(config) == mode {
                return Ok(false);
            }
            config["proxyModeType"] = json!(mode);
            crate::tray::apply_fake_ip_tun_entry(config);
            return Ok(true);
        }
        Field::MixedPort if !mobile => {
            let input = input.trim();
            let port = if input.is_empty() {
                DEFAULT_MIXED_PORT
            } else {
                if !input.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(bad);
                }
                input
                    .parse::<u16>()
                    .ok()
                    .filter(|port| *port >= 1024)
                    .ok_or(bad)?
            };
            if saved_proxy_port(config) == port {
                return Ok(false);
            }
            (&["mixedPort"][..], Some(port.into()))
        }
        Field::DirectInterface | Field::ProxyInterface => {
            return interfaces::set_preference(config, field, input);
        }
        Field::UtlsPolicy => {
            if !matches!(input, "follow" | "default")
                && !polaris_config_engine::user_config::utls::SUPPORTED_PROFILES.contains(&input)
            {
                return Err(bad);
            }
            if config["utlsPolicy"].as_str().unwrap_or("follow") == input {
                return Ok(false);
            }
            (&["utlsPolicy"][..], Some(input.into()))
        }
        Field::BlockQuic => (&["blockQuic"][..], Some(toggle()?.into())),
        Field::TlsFragment => (&["tlsFragment"][..], Some(toggle()?.into())),
        Field::InterruptOnSwitch => (
            &["interruptConnectionsOnSwitch"][..],
            Some(toggle()?.into()),
        ),
        Field::SpeedUrl => {
            let url = input.trim();
            polaris_config_engine::user_config::auto_select::validate_test_url(Some(url))
                .map_err(|_| bad)?;
            (
                &["speedTestUrl"][..],
                (!url.is_empty()).then(|| Value::from(url)),
            )
        }
        Field::AllowLan if !mobile => {
            let enabled = toggle()?;
            if (config["allowLan"].as_bool() == Some(true)) == enabled {
                return Ok(false);
            }
            (&["allowLan"][..], Some(enabled.into()))
        }
        Field::Mtu => {
            let input = input.trim();
            let mtu = if input.is_empty() {
                None
            } else {
                if !input.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(bad);
                }
                Some(
                    input
                        .parse::<u16>()
                        .ok()
                        .filter(|mtu| *mtu >= 1280)
                        .ok_or(bad)?,
                )
            };
            (&["tunConfig", "mtu"][..], mtu.map(Value::from))
        }
        Field::AutoRoute => {
            let desired = toggle()?;
            if auto_route == desired {
                return Ok(false);
            }
            (&["tunConfig", "autoRoute"][..], Some(desired.into()))
        }
        Field::StrictRoute if emits_tun_strict_route(platform) => {
            let desired = toggle()?;
            if view["tunConfig"]["strictRoute"].as_bool() == Some(desired) {
                return Ok(false);
            }
            (&["tunConfig", "strictRoute"][..], Some(desired.into()))
        }
        Field::Nat => {
            let options = [
                None,
                Some("fullCone"),
                Some("restrictedCone"),
                Some("portRestrictedCone"),
            ];
            (
                &["tunConfig", "udpNatType"][..],
                options.get(choice()?).ok_or(bad)?.map(Value::from),
            )
        }
        Field::DnsConnectionResolution => {
            let index = choice()?;
            let resolution = DNS_CONNECTION_MODES.get(index).ok_or(bad)?;
            if index == dns_connection_resolution_index(config) {
                return Ok(false);
            }
            (
                &["dnsDefaults", "connectionResolution"][..],
                Some(Value::from(*resolution)),
            )
        }
        Field::NeighborDomains
            if tun_active && matches!(platform, Platform::Linux | Platform::Mac) =>
        {
            let Some(entries) = update_list(array_text(&view["tunConfig"]["neighborDomains"]))?
            else {
                return Ok(false);
            };
            (
                &["tunConfig", "neighborDomains"][..],
                (!entries.is_empty()).then(|| json!(entries)),
            )
        }
        Field::MacFilterMode if tun_active && platform == Platform::Linux && auto_route => {
            let index = choice()?;
            let mode = MAC_FILTER_MODES.get(index).ok_or(bad)?;
            if index == mac_filter_mode_index(config) {
                return Ok(false);
            }
            (&["tunConfig", "macFilterMode"][..], mode.map(Value::from))
        }
        Field::MacFilterList
            if tun_active && platform == Platform::Linux && mac_filter_mode_index(config) != 0 =>
        {
            let Some(entries) = update_list(array_text(&view["tunConfig"]["macFilterList"]))?
            else {
                return Ok(false);
            };
            (
                &["tunConfig", "macFilterList"][..],
                (!entries.is_empty()).then(|| json!(entries)),
            )
        }
        Field::Inbound => {
            let Some(entries) = update_list(array_text(&view["tunConfig"]["inboundExcludeCidrs"]))?
            else {
                return Ok(false);
            };
            (
                &["tunConfig", "inboundExcludeCidrs"][..],
                (!entries.is_empty()).then(|| json!(entries)),
            )
        }
        Field::Ipv6 => {
            let desired = toggle()?;
            if config["enableIPv6"].as_bool().unwrap_or_default() == desired {
                return Ok(false);
            }
            (&["enableIPv6"][..], Some(desired.into()))
        }
        Field::WebRtc if tun_active => {
            let selected = *WEBRTC_OPTIONS.get(choice()?).ok_or(bad)?;
            if config["webrtcLeakProtection"].as_str().unwrap_or("off") == selected {
                return Ok(false);
            }
            (&["webrtcLeakProtection"][..], Some(selected.into()))
        }
        Field::SystemDns if system_dns_supported(platform) => {
            let desired = toggle()?;
            if (config["dnsConfig"]["takeoverSystemDns"].as_bool() != Some(false)) == desired {
                return Ok(false);
            }
            (
                &["dnsConfig", "takeoverSystemDns"][..],
                Some(desired.into()),
            )
        }
        Field::DomesticDns | Field::ForeignDns => return legacy_dns::change(config, field, input),
        Field::OptimisticDnsCache => {
            let enabled = toggle()?;
            if enabled == (config["dnsConfig"]["optimisticCache"].as_bool() == Some(true)) {
                return Ok(false);
            }
            (&["dnsConfig", "optimisticCache"][..], Some(enabled.into()))
        }
        Field::DnsTimeout => {
            let input = input.trim();
            let timeout = if input.is_empty() {
                None
            } else {
                Some(
                    input
                        .parse::<f64>()
                        .ok()
                        .filter(|value| (1.0..=60_000.0).contains(value))
                        .ok_or(bad)?
                        .round() as u32,
                )
            };
            if config["dnsConfig"]["dnsTimeoutMs"].as_f64() == timeout.map(f64::from) {
                return Ok(false);
            }
            (&["dnsConfig", "dnsTimeoutMs"][..], timeout.map(Value::from))
        }
        Field::NodeResolverMode => {
            let selected = *[true, false].get(choice()?).ok_or(bad)?;
            if selected == node_resolver_race(config) {
                return Ok(false);
            }
            (
                &["dnsConfig", "resolveNodeDomainsAhead"][..],
                Some(selected.into()),
            )
        }
        Field::NodeResolverSingle if !node_resolver_race(config) => {
            let selected = *SINGLE_NODE_RESOLVERS.get(choice()?).ok_or(bad)?;
            if selected == SINGLE_NODE_RESOLVERS[single_resolver_index(config)] {
                return Ok(false);
            }
            (
                &["dnsConfig", "nodeResolverSingle"][..],
                Some(selected.into()),
            )
        }
        Field::NodeResolverPool
        | Field::NodeResolverAdd
        | Field::NodeResolverEdit
        | Field::NodeResolverDelete
            if node_resolver_race(config) =>
        {
            return node_resolvers::change(config, field, entry_id, input);
        }
        Field::BrowserDoh => {
            let enabled = toggle()?;
            if enabled == (config["blockBrowserDoh"].as_bool() == Some(true)) {
                return Ok(false);
            }
            (&["blockBrowserDoh"][..], Some(enabled.into()))
        }
        Field::BrowserDohList if config["blockBrowserDoh"].as_bool() == Some(true) => {
            let Some(entries) = update_list(browser_doh_list(config))? else {
                return Ok(false);
            };
            (&["browserDohList"][..], Some(json!(entries)))
        }
        Field::FakeIp if !dns_v2(config) => {
            let desired = toggle()?;
            if fake_ip(config) == desired {
                return Ok(false);
            }
            replace(config, &["dnsConfig", "enableFakeIp"], Some(desired.into()))?;
            replace(
                config,
                &["dnsConfig", "fakeIpTunAutoEnable"],
                Some(false.into()),
            )?;
            return Ok(true);
        }
        Field::FakeIpFilter => {
            let desired = toggle()?;
            if filter == desired {
                return Ok(false);
            }
            (&["fakeIpFilter"][..], Some(desired.into()))
        }
        Field::FakeIpExceptions if filter => {
            let Some(entries) = update_list(fake_ip_list(&view))? else {
                return Ok(false);
            };
            (&["fakeIpFilterList"][..], Some(json!(entries)))
        }
        Field::Bypass => {
            let desired = toggle()?;
            if bypass == desired {
                return Ok(false);
            }
            (&["bypassLAN"][..], Some(desired.into()))
        }
        Field::BypassList if bypass => {
            let Some(entries) = update_list(array_text(&view["bypassLANList"]))? else {
                return Ok(false);
            };
            (&["bypassLANList"][..], Some(json!(entries)))
        }
        Field::DashboardEnabled if !mobile => {
            let enabled = toggle()?;
            if enabled == (config["singboxDashboard"].as_bool() == Some(true)) {
                return Ok(false);
            }
            (&["singboxDashboard"][..], Some(enabled.into()))
        }
        Field::RotateDashboardSecret
            if !mobile
                && input.is_empty()
                && config["singboxDashboard"].as_bool() == Some(true) =>
        {
            let secret = crate::commands::config::generate_local_api_secret()
                .map_err(|_| Feedback::Failed)?;
            (&["clashApiSecret"][..], Some(secret.into()))
        }
        _ => return Err(bad),
    };
    replace(config, path, value)
}

fn replace(config: &mut Value, path: &[&str], value: Option<Value>) -> Result<bool, Feedback> {
    let (leaf, parent) = path.split_last().expect("known settings field");
    let mut object = config.as_object_mut().ok_or(Feedback::Failed)?;
    for key in parent {
        let nested = object.entry(*key).or_insert_with(|| json!({}));
        if matches!(*key, "tunConfig" | "dnsConfig") && nested.is_null() {
            *nested = json!({});
        }
        object = nested.as_object_mut().ok_or(Feedback::Failed)?;
    }
    if object.get(*leaf) == value.as_ref() {
        return Ok(false);
    }
    if let Some(value) = value {
        object.insert((*leaf).into(), value);
    } else {
        object.remove(*leaf);
    }
    Ok(true)
}

fn list_entry_key(field: Field, entry: &str, mobile: bool) -> Option<String> {
    let entry = entry.trim();
    match field {
        Field::FakeIpExceptions | Field::BrowserDohList => domain_key(entry),
        Field::Inbound => address_key(entry, false, Some(7), Some(8)),
        Field::NeighborDomains if is_valid_neighbor_domain(Some(entry)) => {
            normalize_neighbor_domain(Some(entry)).map(|domain| domain.to_ascii_lowercase())
        }
        Field::MacFilterList if is_valid_mac_address(Some(entry)) => {
            Some(entry.replace([':', '-', '.'], "").to_ascii_lowercase())
        }
        Field::BypassList if entry == "<local>" => Some(entry.to_owned()),
        Field::BypassList if entry.contains(['/', ':']) || dotted_number(entry) => {
            address_key(entry, true, mobile.then_some(1), mobile.then_some(1))
        }
        Field::BypassList => domain_key(&entry.replace('*', "x"))
            .map(|_| entry.trim_end_matches('.').to_ascii_lowercase()),
        _ => None,
    }
}

fn edit_list(
    mut saved: Vec<String>,
    intent: &NetworkSettingsIntent,
    mobile: bool,
) -> Result<Option<Vec<String>>, Feedback> {
    let field = intent.field;
    let key = |entry: &str| list_entry_key(field, entry, mobile);
    let invalid = Feedback::Invalid(field);
    let empty = Feedback::ListEntry(field, "listEntryRequired");
    let duplicate = Feedback::ListEntry(field, "listEntryDuplicate");
    if let Some((action, index)) = intent.list {
        if action == NetworkListAction::Remove && index < saved.len() {
            saved.remove(index);
        } else if action == NetworkListAction::Save && index <= saved.len() {
            let value = intent.value.trim();
            if value.is_empty() {
                return Err(empty);
            }
            let identity = key(value).ok_or(invalid)?;
            for (i, entry) in saved.iter().enumerate() {
                if key(entry).as_ref() == Some(&identity) {
                    return if i == index { Ok(None) } else { Err(duplicate) };
                }
            }
            if let Some(entry) = saved.get_mut(index) {
                *entry = value.to_owned();
            } else {
                saved.push(value.to_owned());
            }
        } else {
            return Err(invalid);
        }
    } else {
        // A bulk paste appends. Keep unrelated saved entries byte-for-byte.
        let mut seen: HashSet<_> = saved.iter().filter_map(|value| key(value)).collect();
        let before = saved.len();
        let mut repeated = false;
        for value in intent
            .value
            .split([',', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if seen.insert(key(value).ok_or(invalid)?) {
                saved.push(value.to_owned());
            } else {
                repeated = true;
            }
        }
        if saved.len() == before {
            return Err(if repeated { duplicate } else { empty });
        }
    }
    Ok(Some(saved))
}

fn dotted_number(entry: &str) -> bool {
    let parts = entry.split('.').collect::<Vec<_>>();
    parts.len() == 4
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn domain_key(entry: &str) -> Option<String> {
    let shape = entry.strip_prefix('.').unwrap_or(entry);
    let shape = shape.strip_suffix('.').unwrap_or(shape);
    (!shape.contains('*') && validate_rule_value("domainSuffix", shape))
        .then(|| entry.trim_end_matches('.').to_ascii_lowercase())
}

fn address_key(
    entry: &str,
    distinguish_host: bool,
    min_v6: Option<u8>,
    min_v4: Option<u8>,
) -> Option<String> {
    if !is_valid_ip_cidr(entry) {
        return None;
    }
    let (host, prefix) = entry
        .split_once('/')
        .map_or((entry, None), |(host, prefix)| {
            (host, prefix.parse::<u8>().ok())
        });
    let address = host.parse::<IpAddr>().ok()?;
    let prefix_explicit = prefix.is_some();
    let normalized = match address {
        IpAddr::V4(address) => {
            let prefix = prefix.unwrap_or(32);
            if prefix < min_v4.unwrap_or(0) {
                return None;
            }
            std::net::Ipv4Addr::from(if prefix == 0 {
                0
            } else {
                u32::from(address) & (u32::MAX << (32 - prefix))
            })
            .to_string()
                + "/"
                + &prefix.to_string()
        }
        IpAddr::V6(address) => {
            let prefix = prefix.unwrap_or(128);
            if prefix < min_v6.unwrap_or(0) {
                return None;
            }
            std::net::Ipv6Addr::from(if prefix == 0 {
                0
            } else {
                u128::from(address) & (u128::MAX << (128 - prefix))
            })
            .to_string()
                + "/"
                + &prefix.to_string()
        }
    };
    Some(if distinguish_host && !prefix_explicit {
        format!("host:{normalized}")
    } else {
        normalized
    })
}

fn words(lang: Lang, path: &[&str]) -> &'static str {
    path.iter()
        .fold(locale_catalog(lang), |value, key| &value[*key])
        .as_str()
        .unwrap_or_default()
}

fn array_text(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn fake_ip_list(view: &Value) -> Vec<String> {
    array_text(
        view.get("fakeIpFilterList")
            .unwrap_or(&view[DEFAULT_FAKEIP_FILTER_LIST_VIEW_KEY]),
    )
}

const SINGLE_NODE_RESOLVERS: [&str; 3] = [DEFAULT_SINGLE_ID, "dnspod", "system"];

fn node_resolver_race(config: &Value) -> bool {
    config["dnsConfig"]["resolveNodeDomainsAhead"].as_bool() != Some(false)
}

fn single_resolver_index(config: &Value) -> usize {
    let selected = config["dnsConfig"]["nodeResolverSingle"].as_str();
    SINGLE_NODE_RESOLVERS
        .iter()
        .position(|id| Some(*id) == selected)
        .unwrap_or_default()
}

fn browser_doh_list(config: &Value) -> Vec<String> {
    config.get("browserDohList").map_or_else(
        || {
            DEFAULT_BROWSER_DOH_SUFFIXES
                .iter()
                .map(|domain| (*domain).to_owned())
                .collect()
        },
        array_text,
    )
}

fn takeover_row(view: &Value, lang: Lang, platform: Platform) -> Row {
    let (labels, selection) = takeover_options(lang, effective_mode(view, platform));
    if matches!(platform, Platform::Android | Platform::Ios) {
        Row {
            field: Field::Takeover,
            kind: Kind::Summary,
            title: words(lang, &["settings", "tun", "currentIntercept"])
                .replace("{{mode}}", labels[selection as usize])
                .into(),
            ..Default::default()
        }
    } else {
        choice_row(
            Field::Takeover,
            words(lang, &["settings", "tun", "takeoverBlock"]),
            "",
            selection,
            &labels,
            true,
        )
    }
}

fn fake_ip_filter_rows(view: &Value, lang: Lang, state: &State) -> impl Iterator<Item = Row> {
    let filter = view["fakeIpFilter"].as_bool() != Some(false);
    let text = |path: &[&str]| words(lang, path);
    [
        Some(toggle_row(
            Field::FakeIpFilter,
            text(&["settings", "advanced", "fakeIpFilter"]),
            text(&["settings", "advanced", "fakeIpFilterDesc"]),
            filter,
            true,
        )),
        filter.then(|| {
            list_row(
                Field::FakeIpExceptions,
                text(&["settings", "dns", "fakeIpFilterFold"]),
                text(&["settings", "dns", "fakeIpFilterHint"]),
                fake_ip_list(view),
                true,
                state,
            )
        }),
    ]
    .into_iter()
    .flatten()
}

pub(super) fn dns_protection_copy(lang: Lang) -> DnsProtectionModel {
    let dns = |key| words(lang, &["rules", "dnsWorkspace", key]);
    let title = dns("systemRules");
    let custom_title = words(lang, &["rules", "chainCustom"]);
    let view_details = words(lang, &["common", "viewDetails"]);
    let arrow = if lang == Lang::Fa { " ← " } else { " → " };
    let priority_steps = [
        dns("systemStage"),
        custom_title,
        words(lang, &["rules", "chainDefault"]),
    ]
    .map(Into::into);
    let summary = dns("systemRuleSummary");
    let details = [
        ("systemRuleNodeTitle", "systemRuleNodeAction"),
        ("systemRuleBootstrapTitle", "systemRuleBootstrapAction"),
        ("systemRuleLocalTitle", "systemRuleLocalAction"),
    ]
    .map(|(scope, action)| {
        summary
            .replace("{{scope}}", dns(scope))
            .replace("{{action}}", dns(action))
            .into()
    });
    DnsProtectionModel {
        title: title.into(),
        priority: dns("priority").into(),
        priority_steps: ModelRc::new(VecModel::from(Vec::from(priority_steps))),
        custom_title: custom_title.into(),
        custom_help_label: view_details.replace("{{title}}", custom_title).into(),
        close_label: words(lang, &["common", "close"]).into(),
        custom_help: words(lang, &["rules", "priorityTip"]).into(),
        help_label: view_details.replace("{{title}}", title).into(),
        help_intro: format!(
            "{} · {}",
            words(lang, &["settings", "dns", "builtinTag"]),
            dns("systemRulesAlwaysFirst"),
        )
        .into(),
        help_rules: ModelRc::new(VecModel::from(Vec::from(details))),
        settings_link: format!("{}{arrow}DNS", words(lang, &["mobileNav", "settings"])).into(),
        ..Default::default()
    }
}

#[cfg(desktop)]
fn project_dns_protection(
    view: &Value,
    lang: Lang,
    platform: Platform,
    state: &State,
    displaced_resolvers: &[String],
) -> DnsProtectionModel {
    let mut data = dns_protection_copy(lang);
    let groups = vec![group_in(
        Section::Dns,
        "",
        fake_ip_filter_rows(view, lang, state).collect(),
    )];
    data.settings = project_feedback(lang, platform, state, &groups);
    data.settings.groups = ModelRc::new(VecModel::from(groups));
    data.takeover_details = dns_takeover_details(lang, displaced_resolvers);
    data
}

fn dns_takeover_details(lang: Lang, addresses: &[String]) -> DnsTakeoverDetails {
    if addresses.is_empty() {
        return DnsTakeoverDetails::default();
    }
    DnsTakeoverDetails {
        warning: words(lang, &["settings", "dns", "displacedResolversNote"]).into(),
        label: words(lang, &["settings", "dns", "resolverBlock"]).into(),
        max_chars: addresses
            .iter()
            .map(|address| address.chars().count())
            .max()
            .unwrap_or_default() as i32,
        resolvers: ModelRc::new(VecModel::from(
            addresses
                .iter()
                .map(|address| address.as_str().into())
                .collect::<Vec<_>>(),
        )),
    }
}

fn project(
    view: &Value,
    lang: Lang,
    platform: Platform,
    state: &State,
    displaced_resolvers: &[String],
) -> NetworkSettingsModel {
    let text = |path: &[&str]| words(lang, path);
    let mode = effective_mode(view, platform);
    let tun = mode.is_tun();
    let mobile = matches!(platform, Platform::Android | Platform::Ios);
    let dns_policy = dns_v2(view);
    let dns_rules_label = text(&["rules", "dnsWorkspace", "rulesTab"]);
    let auto = view["tunConfig"]["autoRoute"].as_bool() == Some(true);
    let bypass = view["bypassLAN"].as_bool() != Some(false);
    let requires_tun = if !tun {
        text(&["settings", "tun", "requiresTun"])
    } else {
        ""
    };
    let webrtc_title = text(&["settings", "network", "webrtcLeakProtection"]);
    let webrtc_description = text(&["settings", "network", "webrtcLeakDesc"]);
    let webrtc_labels = [
        text(&["settings", "network", "webrtcLeakOff"]),
        text(&["settings", "network", "webrtcLeakProxy"]),
        text(&["settings", "network", "webrtcLeakBlock"]),
    ];
    let saved_webrtc = view["webrtcLeakProtection"]
        .as_str()
        .and_then(|policy| WEBRTC_OPTIONS.iter().position(|value| *value == policy));
    let webrtc = if tun {
        choice_row(
            Field::WebRtc,
            webrtc_title,
            webrtc_description,
            saved_webrtc.unwrap_or_default() as i32,
            &webrtc_labels,
            true,
        )
    } else {
        let saved_display = saved_webrtc.map_or_else(
            || webrtc_labels[0].to_owned(),
            |index| text(&["common", "savedValue"]).replace("{{value}}", webrtc_labels[index]),
        );
        Row {
            field: Field::WebRtc,
            kind: Kind::Summary,
            title: webrtc_title.into(),
            notice: text(&["settings", "network", "webrtcTunOnlyNote"]).into(),
            value: saved_display.into(),
            ..Default::default()
        }
    };
    let mtu = view["tunConfig"]["mtu"]
        .as_u64()
        .map(|mtu| mtu.to_string())
        .unwrap_or_default();
    let nat = match view["tunConfig"]["udpNatType"].as_str() {
        Some("fullCone") => 1,
        Some("restrictedCone") => 2,
        Some("portRestrictedCone") => 3,
        _ => 0,
    };
    let nat_labels = [
        text(&["settings", "tun", "natTypeDefault"]),
        text(&["settings", "tun", "natTypeFullCone"]),
        text(&["settings", "tun", "natTypeRestricted"]),
        text(&["settings", "tun", "natTypePortRestricted"]),
    ];
    let ipv6 = view["enableIPv6"].as_bool() == Some(true);
    let warn_ipv6 = tun && ipv6 && !fake_ip(view);
    let mut mtu_row = input_row(
        Field::Mtu,
        Kind::Text,
        "MTU",
        text(&["settings", "tun", "mtuDesc"]),
        mtu,
        true,
        state,
    );
    mtu_row.placeholder = text(&["settings", "tun", "mtuAutoPlaceholder"]).into();
    let mut tun_rows = vec![
        Row {
            notice: requires_tun.into(),
            ..mtu_row
        },
        Row {
            notice: requires_tun.into(),
            ineffective: !tun,
            ..toggle_row(
                Field::AutoRoute,
                text(&["settings", "tun", "autoRoute"]),
                text(&["settings", "tun", "autoRouteDesc"]),
                auto,
                true,
            )
        },
        Row {
            notice: requires_tun.into(),
            ..choice_row(
                Field::Nat,
                text(&["settings", "tun", "natType"]),
                text(&["settings", "tun", "natTypeDesc"]),
                nat,
                &nat_labels,
                true,
            )
        },
        Row {
            notice: if warn_ipv6 {
                text(&["settings", "network", "ipv6NodeFakeIpHint"]).into()
            } else {
                Default::default()
            },
            ..toggle_row(
                Field::Ipv6,
                text(&["settings", "general", "enableIPv6"]),
                text(&["settings", "network", "enableIPv6Desc"]),
                ipv6,
                true,
            )
        },
    ];
    if emits_tun_strict_route(platform) {
        let strict = view["tunConfig"]["strictRoute"].as_bool() == Some(true);
        let notice = if !tun {
            requires_tun
        } else if !auto {
            text(&["settings", "tun", "requiresAutoRoute"])
        } else if platform == Platform::Win && strict {
            text(&["settings", "tun", "strictRouteWindowsRisk"])
        } else {
            ""
        };
        tun_rows.insert(
            2,
            Row {
                notice: notice.into(),
                ineffective: !tun || !auto,
                ..toggle_row(
                    Field::StrictRoute,
                    text(&["settings", "tun", "strictRoute"]),
                    text(&["settings", "tun", "strictRouteDesc"]),
                    strict,
                    true,
                )
            },
        );
    }
    if warn_ipv6 && !mobile {
        tun_rows.push(if dns_policy {
            Row {
                field: Field::OpenDnsRules,
                kind: Kind::Action,
                value: dns_rules_label.into(),
                enabled: true,
                ..Default::default()
            }
        } else {
            Row {
                field: Field::FakeIp,
                kind: Kind::Action,
                value: text(&["settings", "network", "enableFakeIpAction"]).into(),
                action_value: "true".into(),
                enabled: true,
                ..Default::default()
            }
        });
    }
    #[cfg(desktop)]
    let preview_explains_linux = state.tun_preview.explains_linux();
    #[cfg(not(desktop))]
    let preview_explains_linux = false;
    let linux_inbound_notice = platform == Platform::Linux && !preview_explains_linux;
    let inbound = Row {
        notice_box: linux_inbound_notice,
        notice: if linux_inbound_notice {
            text(&["settings", "tun", "inboundLinuxNote"])
        } else {
            requires_tun
        }
        .into(),
        ..list_row(
            Field::Inbound,
            text(&["settings", "tun", "inboundExcludeFold"]),
            text(&["settings", "tun", "inboundExcludeHint"]),
            array_text(&view["tunConfig"]["inboundExcludeCidrs"]),
            true,
            state,
        )
    };
    let tun_options_end = tun_rows.len();
    tun_rows.push(inbound);

    if tun && matches!(platform, Platform::Linux | Platform::Mac) {
        tun_rows.push(Row {
            kind: Kind::Summary,
            title: text(&["settings", "advanced", "lanGateway"]).into(),
            description: text(&[
                "settings",
                "advanced",
                if platform == Platform::Linux {
                    "lanGatewayPrerequisite"
                } else {
                    "lanShortNameHint"
                },
            ])
            .into(),
            ..Default::default()
        });
        tun_rows.push(list_row(
            Field::NeighborDomains,
            text(&["settings", "advanced", "neighborDomains"]),
            text(&["settings", "advanced", "neighborDomainsHint"]),
            array_text(&view["tunConfig"]["neighborDomains"]),
            true,
            state,
        ));
        if platform == Platform::Linux {
            let selection = mac_filter_mode_index(view);
            tun_rows.push(Row {
                notice: if auto {
                    Default::default()
                } else {
                    text(&["settings", "advanced", "macFilterHint"]).into()
                },
                ..choice_row(
                    Field::MacFilterMode,
                    text(&["settings", "advanced", "macFilter"]),
                    text(&["settings", "advanced", "macFilterDesc"]),
                    selection as i32,
                    &[
                        text(&["settings", "advanced", "macFilterOff"]),
                        text(&["settings", "advanced", "macFilterInclude"]),
                        text(&["settings", "advanced", "macFilterExclude"]),
                    ],
                    auto,
                )
            });
            if selection != 0 {
                tun_rows.push(list_row(
                    Field::MacFilterList,
                    text(&["settings", "advanced", "macFilter"]),
                    text(&["settings", "advanced", "macFilterHint"]),
                    array_text(&view["tunConfig"]["macFilterList"]),
                    true,
                    state,
                ));
            }
        }
    }

    let mut dns_rows = vec![choice_row(
        Field::DnsConnectionResolution,
        text(&["settings", "dns", "connectionResolution"]),
        text(&["settings", "dns", "connectionResolutionHint"]),
        dns_connection_resolution_index(view) as i32,
        &[
            text(&["settings", "dns", "connectionPreserve"]),
            text(&["settings", "dns", "connectionLocal"]),
        ],
        true,
    )];
    if !dns_policy {
        dns_rows.push(toggle_row(
            Field::FakeIp,
            "FakeIP",
            text(&["settings", "dns", "fakeIpDesc"]),
            fake_ip(view),
            true,
        ));
    } else if !mobile {
        dns_rows.push(Row {
            field: Field::OpenDnsRules,
            kind: Kind::Action,
            title: "FakeIP".into(),
            description: text(&["settings", "dns", "fakeIpPolicyLocation"]).into(),
            value: dns_rules_label.into(),
            enabled: true,
            ..Default::default()
        });
    }
    if system_dns_supported(platform) {
        let system_dns = Row {
            notice: requires_tun.into(),
            ineffective: !tun,
            takeover_details: dns_takeover_details(lang, displaced_resolvers),
            ..toggle_row(
                Field::SystemDns,
                text(&["settings", "advanced", "takeoverSystemDns"]),
                text(&["settings", "dns", "takeoverSystemDnsDesc"]),
                view["dnsConfig"]["takeoverSystemDns"].as_bool() != Some(false),
                true,
            )
        };
        if mobile {
            dns_rows.insert(0, system_dns);
        } else {
            dns_rows.push(system_dns);
        }
    }
    legacy_dns::append_rows(&mut dns_rows, view, lang, state, mobile);
    dns_rows.push(toggle_row(
        Field::OptimisticDnsCache,
        text(&["settings", "advanced", "optimisticCache"]),
        text(&["settings", "advanced", "optimisticCacheDesc"]),
        view["dnsConfig"]["optimisticCache"].as_bool() == Some(true),
        true,
    ));
    dns_rows.push(Row {
        placeholder: text(&["common", "default"]).into(),
        ..input_row(
            Field::DnsTimeout,
            Kind::Text,
            text(&["settings", "advanced", "dnsTimeout"]),
            text(&["settings", "advanced", "dnsTimeoutDesc"]),
            view["dnsConfig"]["dnsTimeoutMs"]
                .as_f64()
                .map_or_else(String::new, |timeout| timeout.to_string()),
            true,
            state,
        )
    });
    let race = node_resolver_race(view);
    let mut resolver_rows = vec![choice_row(
        Field::NodeResolverMode,
        text(&["settings", "dns", "raceStrategy"]),
        text(&["settings", "dns", "raceStrategyDesc"]),
        i32::from(!race),
        &[
            text(&["settings", "dns", "raceMode"]),
            text(&["settings", "dns", "singleMode"]),
        ],
        true,
    )];
    if !race {
        resolver_rows.push(choice_row(
            Field::NodeResolverSingle,
            text(&["settings", "advanced", "nodeResolverSingleLabel"]),
            text(&["settings", "advanced", "nodeResolverSingleHint"]),
            single_resolver_index(view).try_into().unwrap_or_default(),
            &[
                text(&["settings", "advanced", "nodeResolverAli"]),
                text(&["settings", "advanced", "nodeResolverDnspod"]),
                text(&["settings", "advanced", "nodeResolverSystem"]),
            ],
            true,
        ));
    }
    if race {
        resolver_rows.extend(node_resolvers::rows(view, lang, state, mobile));
    }
    let doh = view["blockBrowserDoh"].as_bool() == Some(true);
    let mut browser_rows = vec![toggle_row(
        Field::BrowserDoh,
        text(&["settings", "dns", "browserDohTitle"]),
        text(&["settings", "dns", "browserDohDesc"]),
        doh,
        true,
    )];
    if doh {
        browser_rows.push(list_row(
            Field::BrowserDohList,
            text(&["settings", "dns", "browserDohFold"]),
            text(&["settings", "dns", "browserDohHint"]),
            browser_doh_list(view),
            true,
            state,
        ));
    }

    let mut bypass_rows = vec![toggle_row(
        Field::Bypass,
        text(&["settings", "advanced", "bypassLAN"]),
        text(if mobile {
            &["settings", "tun", "bypassLanDesc"]
        } else {
            &["settings", "advanced", "bypassLANDesc"]
        }),
        bypass,
        true,
    )];
    if bypass {
        let description = if mobile {
            text(&["settings", "tun", "bypassLanListHint"]).to_owned()
        } else if platform == Platform::Win && tun {
            format!(
                "{} {}",
                text(&["settings", "network", "bypassHint"]),
                text(&["settings", "tun", "routeExcludeHint"]),
            )
        } else {
            text(&["settings", "network", "bypassHint"]).to_owned()
        };
        bypass_rows.push(list_row(
            Field::BypassList,
            text(&["settings", "network", "bypassFold"]),
            &description,
            array_text(&view["bypassLANList"]),
            true,
            state,
        ));
    }
    #[cfg(desktop)]
    if !mobile {
        let enabled = state.system_proxy_clear_generation.is_some();
        let proxy_text = |key| text(&["proxy", key]);
        let receipt = state.system_proxy_cleared;
        bypass_rows.push(Row {
            field: Field::ClearSystemProxy,
            kind: Kind::Action,
            title: proxy_text("clearSystemProxy").into(),
            description: text(&["settings", "network", "clearSystemProxyDesc"]).into(),
            notice: match receipt {
                Some(SystemProxyClearReceipt::Unconfirmed) => {
                    proxy_text("systemProxyClearUnconfirmed")
                }
                Some(SystemProxyClearReceipt::Unavailable) => {
                    proxy_text("systemProxyClearUnavailable")
                }
                _ if !enabled => proxy_text("systemProxyClearUnavailable"),
                _ => "",
            }
            .into(),
            success: if matches!(receipt, Some(SystemProxyClearReceipt::Cleared)) {
                proxy_text("systemProxyCleared")
            } else {
                ""
            }
            .into(),
            value: proxy_text("clear").into(),
            enabled,
            ..Default::default()
        });
    }
    let tun_details = (!mobile).then(|| tun_rows.split_off(tun_options_end));
    let tun_bypass = (!mobile).then(|| {
        let title = text(&["settings", "tun", "routeExcludeFold"]);
        let Some(row) = bypass_rows
            .iter()
            .find(|row| row.field == Field::BypassList)
        else {
            return Row {
                field: Field::BypassList,
                kind: Kind::Summary,
                title: title.into(),
                notice: text(&["settings", "advanced", "bypassLANOffNote"]).into(),
                notice_box: true,
                ..Default::default()
            };
        };
        let hint = if platform == Platform::Win {
            "routeExcludeHint"
        } else {
            "directRouteHint"
        };
        Row {
            title: title.into(),
            description: format!(
                "{} {}",
                text(&["settings", "tun", hint]),
                text(&["settings", "tun", "sharedListHint"]),
            )
            .into(),
            ..row.clone()
        }
    });
    let automatic = auto_select_enabled(view);
    let auto_select = toggle_row(
        Field::AutoSelect,
        text(&["autoSelect", "choose"]),
        text(&[
            "autoSelect",
            if automatic {
                "fixCurrentHint"
            } else {
                "chooseHint"
            },
        ]),
        automatic,
        true,
    );
    let [interfaces_group, advanced_group, tun_group, dns_group, node_resolver_group, browser_doh_group, bypass_group] = [
        state.interfaces.group(lang, view),
        group(
            text(&["settings", "network", "advancedTraffic"]),
            vec![
                toggle_row(
                    Field::BlockQuic,
                    text(&["settings", "advanced", "blockQuic"]),
                    text(&["settings", "network", "blockQuicDescFull"]),
                    view["blockQuic"].as_bool() == Some(true),
                    true,
                ),
                webrtc,
                state.utls.row(lang, view),
                toggle_row(
                    Field::TlsFragment,
                    text(&["settings", "advanced", "tlsFragment"]),
                    text(&["settings", "advanced", "tlsFragmentDesc"]),
                    view["tlsFragment"].as_bool() == Some(true),
                    true,
                ),
                toggle_row(
                    Field::AutoSwitchNode,
                    text(&["settings", "advanced", "autoSwitchNode"]),
                    text(&["settings", "advanced", "autoSwitchNodeDesc"]),
                    view["autoSwitchNode"].as_bool() == Some(true),
                    true,
                ),
                toggle_row(
                    Field::MeshLoginFallback,
                    text(if mobile {
                        &["mobileSettings", "general", "meshLoginFallback"]
                    } else {
                        &["settings", "network", "meshLoginFallback"]
                    }),
                    text(&["settings", "network", "meshLoginFallbackDesc"]),
                    view[MESH_LOGIN_FALLBACK_KEY].as_bool() != Some(false),
                    true,
                ),
                toggle_row(
                    Field::InterruptOnSwitch,
                    text(&["settings", "network", "interruptOnSwitch"]),
                    text(&["settings", "network", "interruptOnSwitchDesc"]),
                    view["interruptConnectionsOnSwitch"].as_bool() == Some(true),
                    true,
                ),
            ],
        ),
        NetworkSettingGroup {
            show_mesh_evidence: mobile,
            ..group_in(
                Section::Tun,
                text(&["settings", "tun", "takeoverBlock"]),
                tun_rows,
            )
        },
        group_in(
            Section::Dns,
            text(&["settings", "dns", "resolverBlock"]),
            dns_rows,
        ),
        group_in(
            Section::Dns,
            text(&["settings", "dns", "nodeResolverBlock"]),
            resolver_rows,
        ),
        group_in(
            Section::Dns,
            text(&["settings", "dns", "browserDohTitle"]),
            browser_rows,
        ),
        group_in(
            if mobile {
                Section::Tun
            } else {
                Section::Network
            },
            text(if mobile {
                &["settings", "tun", "bypassLanBlock"]
            } else {
                &["settings", "network", "systemProxyBlock"]
            }),
            bypass_rows,
        ),
    ];
    let mut groups = vec![interfaces_group];
    if !mobile {
        groups.push(group(
            text(&["settings", "advanced", "localPort"]),
            vec![
                input_row(
                    Field::MixedPort,
                    Kind::Text,
                    text(&["settings", "network", "mixedPort"]),
                    "",
                    saved_proxy_port(view).to_string(),
                    true,
                    state,
                ),
                toggle_row(
                    Field::AllowLan,
                    text(&["settings", "network", "allowLan"]),
                    "",
                    view["allowLan"].as_bool() == Some(true),
                    true,
                ),
            ],
        ));
    }
    groups.extend([tun_group, bypass_group]);
    if let Some(mut details) = tun_details {
        let advanced = details.split_off(1);
        details.extend(tun_bypass);
        groups.push(group_in(
            Section::Tun,
            text(&["settings", "tun", "routeExcludeBlock"]),
            details,
        ));
        groups.push(NetworkSettingGroup {
            show_mesh_evidence: true,
            ..group_in(Section::Tun, "", advanced)
        });
    }
    #[cfg(desktop)]
    if !mobile {
        groups.extend([
            NetworkSettingGroup {
                section: Section::Tun,
                ..state.tun_preview.group(lang)
            },
            NetworkSettingGroup {
                section: Section::Tun,
                ..state.tunnel_conflicts.group(lang)
            },
        ]);
    }
    let desktop_auto_select = if mobile {
        groups.push(group(
            text(&["settings", "nav", "network"]),
            vec![takeover_row(view, lang, platform), auto_select],
        ));
        None
    } else {
        Some(auto_select)
    };
    groups.extend([advanced_group, dns_group, node_resolver_group]);
    if mobile {
        groups.push(group_in(
            Section::Dns,
            text(&["settings", "advanced", "fakeIpFilter"]),
            fake_ip_filter_rows(view, lang, state).collect(),
        ));
    }
    groups.push(browser_doh_group);
    groups.push(speed_preferences::group(
        lang,
        view,
        platform,
        state,
        desktop_auto_select,
    ));
    let dashboard_enabled = !mobile && view["singboxDashboard"].as_bool() == Some(true);
    if !mobile {
        let mut dashboard_rows = vec![toggle_row(
            Field::DashboardEnabled,
            text(&["settings", "network", "mgmtEnable"]),
            text(&["settings", "network", "mgmtEnableDesc"]),
            dashboard_enabled,
            true,
        )];
        if dashboard_enabled {
            dashboard_rows.extend([
                Row {
                    kind: Kind::Action,
                    field: Field::CopyDashboardSecret,
                    title: text(&["settings", "network", "mgmtSecret"]).into(),
                    description: text(&["settings", "network", "mgmtSecretDesc"]).into(),
                    value: text(&["settings", "network", "copySecret"]).into(),
                    enabled: view["clashApiSecret"]
                        .as_str()
                        .is_some_and(|secret| !secret.is_empty()),
                    ..Default::default()
                },
                Row {
                    kind: Kind::Action,
                    field: Field::RotateDashboardSecret,
                    description: text(&["settings", "network", "secretRegenerateDetails"]).into(),
                    value: text(&["settings", "network", "secretRegenerateTip"]).into(),
                    enabled: true,
                    ..Default::default()
                },
            ]);
        }
        groups.push(group(
            text(&["settings", "network", "mgmtBlock"]),
            dashboard_rows,
        ));
    }
    #[cfg(desktop)]
    if let Some(port) = state.saved_proxy_port {
        groups.push(terminal_proxy::group(
            lang,
            platform,
            port,
            state.other_shells_open,
        ));
    }
    let mut data = project_feedback(lang, platform, state, &groups);
    if !mobile {
        let name = match mode {
            ProxyModeType::Tun => "TUN",
            ProxyModeType::SystemProxy => text(&["settings", "tun", "interceptSystemProxy"]),
            ProxyModeType::Manual => text(&["settings", "tun", "interceptManual"]),
        };
        data.takeover = Row {
            kind: Kind::Summary,
            title: text(&["settings", "tun", "currentIntercept"])
                .replace("{{mode}}", name)
                .into(),
            value: text(&["settings", "tun", "switchOnHome"]).into(),
            ..Default::default()
        };
    }
    data.groups = ModelRc::new(VecModel::from(groups));
    data.dashboard_enabled = dashboard_enabled;
    data.revert = state
        .revert_token
        .as_ref()
        .map_or("", |_| text(&["home", "pendingRevertSavedSettings"]))
        .into();
    data
}

fn project_feedback(
    lang: Lang,
    platform: Platform,
    state: &State,
    groups: &[NetworkSettingGroup],
) -> NetworkSettingsModel {
    let text = |path: &[&str]| words(lang, path);
    let confirmation = match &state.pending {
        #[cfg(desktop)]
        Some(Confirmation::Takeover { pending_apply, .. }) => {
            let mut body = text(&["settings", "proxyMode", "confirmDesc"]).to_owned();
            if *pending_apply {
                body.push('\n');
                body.push_str(text(&["settings", "proxyMode", "confirmPendingNote"]));
            }
            (
                text(&["settings", "proxyMode", "confirmTitle"]),
                body,
                text(&["settings", "proxyMode", "confirmBtn"]),
            )
        }
        #[cfg(desktop)]
        Some(Confirmation::ClearSystemProxy(_)) => (
            text(&["proxy", "clearSystemProxyConfirmTitle"]),
            text(&["proxy", "clearSystemProxyConfirmDesc"]).to_owned(),
            text(&["proxy", "clear"]),
        ),
        Some(Confirmation::FakeIp { .. }) => (
            text(&["settings", "advanced", "fakeIpTunOffConfirmTitle"]),
            text(&["settings", "advanced", "fakeIpTunOffConfirmDesc"]).to_owned(),
            text(&["settings", "advanced", "fakeIpTunOffConfirmOk"]),
        ),
        Some(Confirmation::StagePending { .. }) => (
            text(&["home", "stagedOnlyBadge"]),
            text(&["home", "stagedOnlyHint"]).to_owned(),
            text(&["common", "confirm"]),
        ),
        Some(Confirmation::RotateSecret { .. }) => (
            text(&["settings", "network", "secretRegenerateTip"]),
            text(&["settings", "network", "secretRegenerateDetails"]).to_owned(),
            text(&["common", "confirm"]),
        ),
        Some(Confirmation::Revert(_)) => (
            text(&["home", "pendingRevertSavedSettings"]),
            text(&["home", "pendingSavedStillNeedsApply"]).to_owned(),
            text(&["common", "confirm"]),
        ),
        None => ("", String::new(), ""),
    };
    let feedback = match state.feedback {
        None if state.has_staged_settings => text(&["home", "stagedOnlyHint"]).into(),
        None | Some(Feedback::Saved | Feedback::Reverted) => String::new(),
        Some(Feedback::SavedPending(key)) => text(&["home", key]).into(),
        Some(Feedback::RuntimeUnconfirmed) => {
            text(&["settings", "network", "meshLoginFallbackUnconfirmed"]).into()
        }
        Some(Feedback::SavedWithFakeIpCorrection(pending)) => {
            let corrected = text(&["settings", "proxyMode", "fakeIpAutoEnabled"]);
            if let Some(key) = pending {
                format!("{corrected}\n{}", text(&["home", key]))
            } else {
                corrected.into()
            }
        }
        Some(Feedback::Conflict) => text(&["home", "pendingHotConflict"]).into(),
        Some(Feedback::Blocked) => text(&["home", "pendingEditBlocked"]).into(),
        Some(Feedback::Failed) => text(&["common", "saveFailed"]).into(),
        Some(Feedback::AutoSelect(feedback)) => feedback.message(lang),
        Some(Feedback::ResolverUnsupported) => text(&["settings", "dns", "customDohIpOnly"]).into(),
        #[cfg(desktop)]
        Some(Feedback::CopyFailed) => text(&["common", "copyFail"]).into(),
        Some(
            Feedback::Invalid(field)
            | Feedback::ListEntry(field, _)
            | Feedback::ResolverQuota(field),
        ) => {
            let target = state
                .editing
                .as_ref()
                .map_or((field, ""), |(field, id)| (*field, id.as_str()));
            let problem = match state.feedback {
                Some(Feedback::ResolverQuota(_)) => {
                    text(&["settings", "dns", "raceQuotaReached"]).to_owned()
                }
                Some(Feedback::ListEntry(_, key)) => text(&["settings", key]).to_owned(),
                _ => field_error(field, lang, platform),
            };
            let mut shown = false;
            for group in groups {
                if let Some((index, mut row)) = group.rows.iter().enumerate().find(|(_, row)| {
                    (row.kind == Kind::Lines || row.entry_id.as_str() == target.1)
                        && (row.field == target.0
                            || (target.0 == Field::NodeResolverPool
                                && row.field == Field::NodeResolverEdit))
                }) {
                    if let Some((i, mut entry)) = target
                        .1
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| row.entries.row_data(i).map(|item| (i, item)))
                    {
                        entry.problem = problem.as_str().into();
                        row.entries.set_row_data(i, entry);
                    } else {
                        row.problem = problem.as_str().into();
                        group.rows.set_row_data(index, row);
                    }
                    shown = true;
                    break;
                }
            }
            if shown {
                String::new()
            } else {
                problem
            }
        }
    };
    NetworkSettingsModel {
        save: text(&["common", "save"]).into(),
        add: text(&["common", "add"]).into(),
        bulk_import: text(&["common", "bulkImport"]).into(),
        delete: text(&["common", "delete"]).into(),
        cancel: text(&["common", "cancel"]).into(),
        feedback: feedback.into(),
        feedback_ok: matches!(
            state.feedback,
            Some(
                Feedback::SavedWithFakeIpCorrection(None)
                    | Feedback::AutoSelect(AutoSelectFeedback::Confirmed(_))
            )
        ),
        confirmation_title: confirmation.0.into(),
        confirmation_body: confirmation.1.into(),
        confirmation_action: confirmation.2.into(),
        #[cfg(desktop)]
        confirmation_at_clear_proxy: matches!(
            state.pending,
            Some(Confirmation::ClearSystemProxy(_))
        ),
        #[cfg(not(desktop))]
        confirmation_at_clear_proxy: false,
        busy: state.in_flight.is_some() || state.pending.is_some(),
        ..Default::default()
    }
}

fn field_error(field: Field, lang: Lang, platform: Platform) -> String {
    let text = |path: &[&str]| words(lang, path);
    let path: &[&str] = match field {
        Field::MixedPort => &["settings", "advanced", "localPortRange"],
        Field::SpeedUrl => &["settings", "network", "speedTestUrlInvalid"],
        Field::SpeedConcurrency => return speed_preferences::concurrency_problem(lang, platform),
        Field::Mtu => {
            return text(&["settings", "tun", "mtuInvalid"])
                .replace("{{min}}", "1280")
                .replace("{{max}}", "65535");
        }
        Field::Inbound => &["settings", "tun", "inboundExcludeEntryInvalid"],
        Field::NeighborDomains => &["settings", "advanced", "neighborDomainInvalid"],
        Field::MacFilterList => &["settings", "advanced", "macInvalid"],
        Field::BypassList if matches!(platform, Platform::Android | Platform::Ios) => {
            &["settings", "tun", "bypassEntryInvalid"]
        }
        Field::BypassList => &["settings", "network", "bypassEntryInvalid"],
        Field::FakeIpExceptions | Field::BrowserDohList => &["settings", "listDomainInvalid"],
        Field::DomesticDns | Field::ForeignDns => &["settings", "advanced", "dnsInvalid"],
        Field::DnsTimeout => &["settings", "advanced", "dnsTimeoutRange"],
        Field::NodeResolverAdd | Field::NodeResolverEdit | Field::NodeResolverPool => {
            &["settings", "dns", "customDohIpOnly"]
        }
        _ => &["common", "saveFailed"],
    };
    text(path).into()
}

fn group(title: &str, rows: Vec<Row>) -> NetworkSettingGroup {
    group_in(Section::Network, title, rows)
}

fn group_in(section: Section, title: &str, rows: Vec<Row>) -> NetworkSettingGroup {
    NetworkSettingGroup {
        section,
        title: title.into(),
        rows: ModelRc::new(VecModel::from(rows)),
        ..Default::default()
    }
}

fn toggle_row(field: Field, title: &str, description: &str, checked: bool, enabled: bool) -> Row {
    Row {
        field,
        kind: Kind::Toggle,
        title: title.into(),
        description: description.into(),
        checked,
        enabled,
        ..Default::default()
    }
}

/// The stored value is known before the platform supplies valid choices.
#[cfg(mobile)]
fn pending_choice(field: Field, title: &str, description: &str, caption: &str) -> Row {
    Row {
        options_pending: true,
        ..choice_row(field, title, description, 0, &[caption], false)
    }
}

fn choice_row(
    field: Field,
    title: &str,
    description: &str,
    selection: i32,
    labels: &[&str],
    enabled: bool,
) -> Row {
    Row {
        field,
        kind: Kind::Choice,
        title: title.into(),
        description: description.into(),
        choices: ModelRc::new(VecModel::from(
            labels
                .iter()
                .map(|label| (*label).into())
                .collect::<Vec<_>>(),
        )),
        selection,
        enabled,
        ..Default::default()
    }
}

/// Retain the controls when a settings receipt updates values under an open editor.
/// Replacing the nested model closes disclosure rows and drops keyboard focus.
fn refresh_groups(current: &NetworkSettingsModel, next: &mut NetworkSettingsModel) {
    if current.groups.row_count() != next.groups.row_count() {
        return;
    }
    for (i, (group, mut update)) in current.groups.iter().zip(next.groups.iter()).enumerate() {
        if group.title == update.title && group.rows.row_count() == update.rows.row_count() {
            for (j, (row, mut item)) in group.rows.iter().zip(update.rows.iter()).enumerate() {
                if row.field == item.field && row.entries.row_count() == item.entries.row_count() {
                    for (k, (old, new)) in row.entries.iter().zip(item.entries.iter()).enumerate() {
                        if old != new {
                            row.entries.set_row_data(k, new);
                        }
                    }
                    item.entries = row.entries.clone();
                }
                if row.field == item.field && row.choices.iter().eq(item.choices.iter()) {
                    item.choices = row.choices.clone();
                }
                if row.field == item.field && row.preset_values.iter().eq(item.preset_values.iter())
                {
                    item.preset_values = row.preset_values.clone();
                }
                if row != item {
                    group.rows.set_row_data(j, item);
                }
            }
            update.rows = group.rows.clone();
        }
        if group != update {
            current.groups.set_row_data(i, update);
        }
    }
    next.groups = current.groups.clone();
}

fn list_row(
    field: Field,
    title: &str,
    description: &str,
    saved: Vec<String>,
    enabled: bool,
    state: &State,
) -> Row {
    let mut row = input_row(
        field,
        Kind::Lines,
        title,
        description,
        String::new(),
        enabled,
        state,
    );
    let mut entries: Vec<_> = saved
        .into_iter()
        .map(|value| NetworkListEntry {
            saved: value.as_str().into(),
            value: value.into(),
            ..Default::default()
        })
        .collect();
    for draft in state.drafts.iter().filter(|d| d.field == field) {
        let Ok(index) = draft.entry_id.parse::<usize>() else {
            continue;
        };
        if let Some(entry) = entries.get_mut(index) {
            entry.value = draft.value.as_str().into();
        } else if index == entries.len() {
            entries.push(NetworkListEntry {
                is_new: true,
                value: draft.value.as_str().into(),
                ..Default::default()
            });
        }
    }
    row.entries = ModelRc::new(VecModel::from(entries));
    row
}

fn input_row(
    field: Field,
    kind: Kind,
    title: &str,
    description: &str,
    value: String,
    enabled: bool,
    state: &State,
) -> Row {
    let saved_value = value.as_str().into();
    let value = state
        .drafts
        .iter()
        .find(|draft| draft.field == field && draft.entry_id.is_empty())
        .map_or(value, |draft| draft.value.clone());
    Row {
        field,
        kind,
        title: title.into(),
        description: description.into(),
        value: value.into(),
        saved_value,
        enabled,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(field: Field, input: &str) -> NetworkSettingsIntent {
        NetworkSettingsIntent {
            field,
            list: None,
            entry_id: String::new(),
            value: input.to_owned(),
            submit: true,
            discard_draft: false,
        }
    }

    #[cfg(desktop)]
    #[test]
    fn application_policy_uses_the_takeover_edit_and_confirmation_path() {
        for field in [Field::Takeover, Field::Confirm, Field::Cancel] {
            assert!(Surface::AppPolicy.admits(field));
        }
        assert!(!Surface::AppPolicy.admits(Field::ClearSystemProxy));
        for platform in [Platform::Linux, Platform::Win, Platform::Mac] {
            let mut from_policy = json!({"proxyModeType":"systemProxy"});
            let mut from_home = from_policy.clone();
            let (_, index) = takeover_options(Lang::EnUS, ProxyModeType::Tun);
            let intent = request(Field::Takeover, "tun");
            assert!(matches!(
                change(&mut from_policy, &intent, platform),
                Ok(true)
            ));
            assert!(matches!(
                change(
                    &mut from_home,
                    &request(Field::Takeover, &index.to_string()),
                    platform
                ),
                Ok(true)
            ));
            assert_eq!(from_policy, from_home);
            assert_eq!(from_policy["proxyModeType"], "tun");
            assert!(matches!(
                change(&mut from_policy, &intent, platform),
                Ok(false)
            ));
        }
    }

    fn row(model: &NetworkSettingsModel, field: Field) -> Option<Row> {
        model
            .groups
            .iter()
            .find_map(|group| group.rows.iter().find(|row| row.field == field))
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn minimizing_keeps_the_same_dns_draft_but_locking_the_window_drops_it() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = Dashboard::new().unwrap();
        ui.set_page(ApplicationPage::Routing);
        ui.set_routing_section(polaris_slint_desktop_surface::RoutingSection::Dns);
        ui.set_routing_dns_editor_enabled(true);
        let mut state = State::default();
        assert!(NetworkSettingsView::refresh_surface(&ui, &mut state, true));
        let stamp = Stamp {
            revision: 7,
            version: String::new(),
            generation: 3,
            staged_revision: 0,
        };
        let edit = NetworkSettingsIntent {
            submit: false,
            ..request(Field::FakeIpExceptions, "draft.example")
        };
        assert!(state.prepare_edit(edit, stamp).is_none());
        state.receipt_surface = state.surface;
        assert!(!NetworkSettingsView::refresh_surface(
            &ui, &mut state, false
        ));
        assert!(NetworkSettingsView::refresh_surface(&ui, &mut state, true));
        assert_eq!(state.drafts.len(), 1);
        assert_eq!(state.drafts[0].value, "draft.example");
        assert_eq!(state.drafts[0].stamp.revision, 7);
        assert!(state.receipt_surface == state.surface);
        ui.set_privacy_covered(true);
        assert!(!NetworkSettingsView::refresh_surface(
            &ui, &mut state, false
        ));
        assert!(state.drafts.is_empty());
        ui.set_privacy_covered(false);
        assert!(NetworkSettingsView::refresh_surface(&ui, &mut state, true));
        assert!(state.receipt_surface != state.surface);
    }

    #[cfg(desktop)]
    #[test]
    fn desktop_dns_protection_owns_fake_ip_exceptions_and_preserves_drafts() {
        let mut view = json!({"fakeIpFilterList": ["saved.example"]});
        let mut state = State::default();
        let stamp = Stamp {
            revision: 1,
            version: String::new(),
            generation: 0,
            staged_revision: 0,
        };
        let intent = NetworkSettingsIntent {
            list: Some((NetworkListAction::Edit, 0)),
            entry_id: "0".to_owned(),
            submit: false,
            ..request(Field::FakeIpExceptions, "draft.example")
        };
        assert!(state.prepare_edit(intent, stamp).is_none());

        let addresses = ["192.0.2.53".to_owned(), "2001:db8::53".to_owned()];
        let pane = project_dns_protection(&view, Lang::EnUS, Platform::Mac, &state, &addresses);
        assert!(row(&pane.settings, Field::FakeIpFilter).unwrap().checked);
        let entry = row(&pane.settings, Field::FakeIpExceptions)
            .unwrap()
            .entries
            .row_data(0)
            .unwrap();
        assert_eq!(entry.value.as_str(), "draft.example");
        assert_eq!(entry.saved.as_str(), "saved.example");
        assert!(row(&pane.settings, Field::SystemDns).is_none());

        let desktop = project(&view, Lang::EnUS, Platform::Mac, &state, &addresses);
        let mobile = project(&view, Lang::EnUS, Platform::Ios, &state, &[]);
        let takeover = row(&desktop, Field::SystemDns).unwrap().takeover_details;
        assert_eq!(pane.takeover_details.warning, takeover.warning);
        assert_eq!(
            pane.takeover_details.resolvers.iter().collect::<Vec<_>>(),
            takeover.resolvers.iter().collect::<Vec<_>>(),
        );
        assert_eq!(pane.takeover_details.resolvers.row_count(), addresses.len());
        for field in [Field::FakeIpFilter, Field::FakeIpExceptions] {
            assert!(row(&desktop, field).is_none());
            assert!(row(&mobile, field).is_some());
        }

        view["fakeIpFilter"] = json!(false);
        let pane = project_dns_protection(&view, Lang::EnUS, Platform::Mac, &state, &[]);
        assert!(!row(&pane.settings, Field::FakeIpFilter).unwrap().checked);
        assert!(row(&pane.settings, Field::FakeIpExceptions).is_none());
        assert_eq!(pane.takeover_details.resolvers.row_count(), 0);
        assert_eq!(view["fakeIpFilterList"], json!(["saved.example"]));
    }

    #[cfg(desktop)]
    #[test]
    fn system_proxy_clear_projects_desktop_consent_and_real_receipts() {
        let mut state = State {
            system_proxy_clear_generation: Some(4),
            pending: Some(Confirmation::ClearSystemProxy(4)),
            ..State::default()
        };
        let config = json!({});
        let desktop = project(&config, Lang::EnUS, Platform::Linux, &state, &[]);
        assert!(desktop.confirmation_at_clear_proxy);
        assert!(!desktop.confirmation_body.is_empty());
        assert!(row(&desktop, Field::ClearSystemProxy).unwrap().enabled);
        for platform in [Platform::Android, Platform::Ios] {
            let mobile = project(&config, Lang::EnUS, platform, &State::default(), &[]);
            assert!(row(&mobile, Field::ClearSystemProxy).is_none());
        }

        state.pending = None;
        state.system_proxy_cleared = Some(SystemProxyClearReceipt::Unconfirmed);
        let desktop = project(&config, Lang::EnUS, Platform::Linux, &state, &[]);
        let action = row(&desktop, Field::ClearSystemProxy).unwrap();
        assert!(action.success.is_empty());
        assert!(!action.notice.is_empty());
    }

    #[test]
    fn network_options_respect_platform_and_preserve_saved_preferences() {
        for platform in [
            Platform::Mac,
            Platform::Linux,
            Platform::Win,
            Platform::Android,
            Platform::Ios,
        ] {
            for mode in [
                ProxyModeType::Manual,
                ProxyModeType::SystemProxy,
                ProxyModeType::Tun,
            ] {
                let mut saved = json!({
                    "proxyModeType": mode,
                    "dnsConfig": {"takeoverSystemDns": true},
                    "webrtcLeakProtection": "block",
                    "autoSelectEnabled": true,
                });
                let tun = mode.effective_on(platform).is_tun();
                let dns_supported = matches!(platform, Platform::Mac | Platform::Linux);
                let model = project(&saved, Lang::EnUS, platform, &State::default(), &[]);

                if !matches!(platform, Platform::Android | Platform::Ios) {
                    assert!(row(&model, Field::Takeover).is_none());
                    assert!(model.takeover.kind == Kind::Summary);
                    assert_eq!(
                        model.takeover.value.as_str(),
                        words(Lang::EnUS, &["settings", "tun", "switchOnHome"])
                    );
                    let takeover = takeover_row(&saved, Lang::EnUS, platform);
                    assert!(takeover.enabled && takeover.kind == Kind::Choice);
                    let kinds = ["tun", "systemProxy", "manual"];
                    let index = takeover.selection as usize;
                    assert_eq!(saved["proxyModeType"], kinds[index]);
                    let next = (index + 1) % kinds.len();
                    let mut selected = saved.clone();
                    let result = change(
                        &mut selected,
                        &request(Field::Takeover, &next.to_string()),
                        platform,
                    );
                    assert!(matches!(result, Ok(true)));
                    assert_eq!(selected["proxyModeType"], kinds[next]);
                } else {
                    let takeover = row(&model, Field::Takeover).unwrap();
                    assert!(takeover.kind == Kind::Summary);
                    assert!(takeover.title.contains("TUN"));
                    let mut selected = saved.clone();
                    assert!(
                        change(&mut selected, &request(Field::Takeover, "1"), platform).is_err()
                    );
                    assert_eq!(selected, saved);
                }
                assert!(row(&model, Field::AutoSelect).unwrap().checked);
                assert_eq!(row(&model, Field::SystemDns).is_some(), dns_supported);
                if let Some(dns) = row(&model, Field::SystemDns) {
                    assert!(dns.checked && dns.enabled);
                    assert_eq!(dns.ineffective, !tun);
                    assert_eq!(dns.notice.is_empty(), tun);
                }
                let web_rtc = row(&model, Field::WebRtc).unwrap();
                assert!(web_rtc.kind == if tun { Kind::Choice } else { Kind::Summary });
                assert_eq!(web_rtc.notice.is_empty(), tun);

                assert_eq!(
                    change(&mut saved, &request(Field::SystemDns, "false"), platform).ok(),
                    dns_supported.then_some(true)
                );
                assert_eq!(
                    change(&mut saved, &request(Field::WebRtc, "1"), platform).ok(),
                    tun.then_some(true)
                );
                assert_eq!(
                    saved["webrtcLeakProtection"],
                    if tun { "proxy" } else { "block" }
                );
                assert!(
                    change(&mut saved, &request(Field::AutoSelect, "false"), platform).is_err()
                );
                assert!(auto_select_enabled(&saved));
            }
        }
    }

    #[test]
    fn dns_connection_resolution_uses_only_the_owner_for_each_schema() {
        let mut saved = json!({
            "configSchemaVersion": 4,
            "resolveBeforeDial": true,
            "routeDefaults": {"destinationResolution": "dnsRules"},
            "dnsDefaults": {
                "directServerId": "builtin-domestic",
                "unmatchedAction": {"type": "fakeIp"},
                "connectionResolution": "preserveDomain",
            },
        });
        for platform in [
            Platform::Linux,
            Platform::Mac,
            Platform::Win,
            Platform::Android,
            Platform::Ios,
        ] {
            let model = project(&saved, Lang::EnUS, platform, &State::default(), &[]);
            let choice = row(&model, Field::DnsConnectionResolution).unwrap();
            assert!(choice.enabled);
            assert_eq!(choice.selection, 0);
        }
        assert_eq!(
            dns_connection_resolution_index(&json!({"resolveBeforeDial": true})),
            1
        );
        let mut v3 = saved.clone();
        v3["configSchemaVersion"] = json!(3);
        assert_eq!(dns_connection_resolution_index(&v3), 1);
        v3["routeDefaults"]["destinationResolution"] = json!("preserveDomain");
        assert_eq!(dns_connection_resolution_index(&v3), 0);

        let field = Field::DnsConnectionResolution;
        let mut expected = saved.clone();
        assert!(change(&mut saved, &request(field, "2"), Platform::Ios).is_err());
        assert_eq!(saved, expected);
        expected["dnsDefaults"]["connectionResolution"] = json!("dnsRules");
        assert!(matches!(
            change(&mut saved, &request(field, "1"), Platform::Ios),
            Ok(true)
        ));
        assert_eq!(saved, expected);
    }

    #[test]
    fn dns_policy_navigation_preserves_saved_custom_defaults() {
        use crate::{runtime::config::ConfigManager, test_support::TestDir};

        let directory = TestDir::new("polaris-network-dns-policy-");
        let manager = ConfigManager::new(directory.path().to_path_buf());
        let mut config = manager.current().unwrap();
        config["proxyModeType"] = json!("tun");
        config["enableIPv6"] = json!(true);
        config["dnsConfig"]["enableFakeIp"] = json!(false);
        config["dnsServers"].as_array_mut().unwrap().extend([
            json!({"id": "custom", "name": "Custom", "type": "udp",
                "endpoint": {"host": "192.0.2.53", "port": 53}}),
            json!({"id": "hosts", "name": "Hosts", "type": "hosts",
                "predefined": {"example.test": ["192.0.2.1"]}}),
        ]);
        config["dnsServerGroups"] = json!([
            {"id": "custom-group", "name": "Custom group", "mode": "race", "members": ["custom"]}
        ]);
        for action in [
            json!({"type": "server", "serverId": "custom"}),
            json!({"type": "group", "groupId": "custom-group"}),
            json!({"type": "hostsFirst", "hostsServerId": "hosts",
                "fallback": {"type": "group", "groupId": "custom-group"}}),
        ] {
            config["dnsDefaults"]["unmatchedAction"] = action.clone();
            manager.save_full(&config).unwrap();
            let before = std::fs::read(directory.join("config.json")).unwrap();
            let saved = manager.current().unwrap();
            assert_eq!(saved["dnsDefaults"]["unmatchedAction"], action);

            for platform in [Platform::Linux, Platform::Ios] {
                let pane = project(&saved, Lang::EnUS, platform, &State::default(), &[]);
                assert!(row(&pane, Field::FakeIp).is_none());
                let shortcuts: Vec<_> =
                    pane.groups
                        .iter()
                        .filter(|group| {
                            group.rows.iter().any(|row| {
                                row.field == Field::OpenDnsRules && row.kind == Kind::Action
                            })
                        })
                        .map(|group| group.section)
                        .collect();
                if platform == Platform::Linux {
                    assert_eq!(shortcuts, [Section::Tun, Section::Dns]);
                } else {
                    assert!(shortcuts.is_empty());
                }
                let (result, edit) = manager
                    .prepare_config_edit(|candidate| {
                        match change(candidate, &request(Field::FakeIp, "true"), platform) {
                            Ok(true) => Decision::Write(Ok(true)),
                            other => Decision::Skip(other),
                        }
                    })
                    .unwrap();
                assert!(matches!(result, Err(Feedback::Invalid(Field::FakeIp))));
                assert!(edit.is_none());
            }
            assert_eq!(
                std::fs::read(directory.join("config.json")).unwrap(),
                before
            );
            let readback = ConfigManager::new(directory.path().to_path_buf())
                .current()
                .unwrap();
            assert_eq!(readback["dnsDefaults"]["unmatchedAction"], action);
        }
    }

    #[test]
    fn legacy_fake_ip_still_toggles_and_clears_the_tun_migration_flag() {
        let mut config = json!({
            "configSchemaVersion": 1,
            "dnsConfig": {"enableFakeIp": true, "fakeIpTunAutoEnable": true},
        });
        for enabled in [false, true] {
            assert!(matches!(
                change(
                    &mut config,
                    &request(Field::FakeIp, &enabled.to_string()),
                    Platform::Linux,
                ),
                Ok(true)
            ));
            let pane = project(&config, Lang::EnUS, Platform::Ios, &State::default(), &[]);
            let toggle = row(&pane, Field::FakeIp).unwrap();
            assert!(toggle.kind == Kind::Toggle && toggle.checked == enabled);
            assert_eq!(config["dnsConfig"]["enableFakeIp"], enabled);
            assert_eq!(config["dnsConfig"]["fakeIpTunAutoEnable"], false);
        }
    }

    #[test]
    fn legacy_dns_presets_and_bootstrap_follow_saved_endpoints() {
        let mut saved = json!({"dnsConfig": null});
        let project_dns =
            |saved: &Value| project(saved, Lang::EnUS, Platform::Win, &State::default(), &[]);
        let model = project_dns(&saved);
        assert!(row(&model, Field::DnsBootstrap)
            .unwrap()
            .value
            .starts_with("https://223.5.5.5"));
        for field in [Field::DomesticDns, Field::ForeignDns] {
            let upstream = row(&model, field).unwrap();
            assert!(upstream.saved_value.is_empty());
            assert_eq!(upstream.preset_values.row_count(), 4);
            assert_eq!(upstream.choices.row_count(), 5);
            assert_eq!(upstream.selection, 4);
            let preset = upstream.preset_values.row_data(0).unwrap();
            assert!(matches!(
                change(&mut saved, &request(field, preset.as_str()), Platform::Win),
                Ok(true)
            ));
        }
        let model = project_dns(&saved);
        assert_eq!(row(&model, Field::DomesticDns).unwrap().selection, 0);
        assert_eq!(row(&model, Field::ForeignDns).unwrap().selection, 0);
        let bootstrap = row(&model, Field::DnsBootstrap).unwrap();
        assert_eq!(
            bootstrap.description.as_str(),
            words(Lang::EnUS, &["settings", "dns", "bootstrapNone"])
        );
        assert!(bootstrap.value.is_empty());

        let domain = "https://dns.google/dns-query";
        let previous = saved.clone();
        assert!(change(
            &mut saved,
            &request(Field::ForeignDns, "__custom__"),
            Platform::Win
        )
        .is_err());
        assert_eq!(saved, previous);
        assert!(matches!(
            change(
                &mut saved,
                &request(Field::ForeignDns, domain),
                Platform::Win
            ),
            Ok(true)
        ));
        for (kind, expected) in [
            ("h3", "h3://[2001:db8::5]:8443/resolve"),
            ("quic", "quic://[2001:db8::5]:8443"),
        ] {
            let mut endpoint = json!({"host":"2001:db8::5","port":8443});
            if kind == "h3" {
                endpoint["path"] = "/resolve".into();
            }
            saved["dnsServers"] = json!([{"id":"builtin-bootstrap","type":kind,
                "enabled":true,"endpoint":endpoint,"outbound":{"type":"direct"}}]);
            assert_eq!(
                row(&project_dns(&saved), Field::DnsBootstrap)
                    .unwrap()
                    .value,
                expected
            );
        }
        saved["dnsServers"] = json!([{"id": "builtin-bootstrap", "type": "local"}]);
        let model = project_dns(&saved);
        assert_eq!(
            row(&model, Field::DnsBootstrap).unwrap().value.as_str(),
            words(Lang::EnUS, &["settings", "dns", "serverType_local"])
        );
        saved["dnsServers"] = json!([]);
        assert!(!row(&project_dns(&saved), Field::DnsBootstrap)
            .unwrap()
            .notice
            .is_empty());

        saved["configSchemaVersion"] = json!(2);
        let model = project_dns(&saved);
        assert!(row(&model, Field::ForeignDns).is_none());
        assert!(row(&model, Field::DnsBootstrap).is_none());
        assert!(change(
            &mut saved,
            &request(Field::ForeignDns, domain),
            Platform::Win
        )
        .is_err());
    }

    #[test]
    fn lan_gateway_settings_keep_platform_access_and_off_mode_saved_lists() {
        let mut saved = json!({
            "proxyModeType": "tun",
            "tunConfig": {
                "autoRoute": false,
                "macFilterMode": "include",
                "macFilterList": ["02:11:22:33:44:55"],
                "neighborDomains": [".home.arpa"],
            },
        });
        let domain = Field::NeighborDomains;
        let mode = Field::MacFilterMode;
        let list = Field::MacFilterList;
        let edit = |config: &mut Value, field, value: &str, platform| {
            change(config, &request(field, value), platform)
        };
        for platform in [
            Platform::Linux,
            Platform::Mac,
            Platform::Win,
            Platform::Android,
            Platform::Ios,
        ] {
            let model = project(&saved, Lang::EnUS, platform, &State::default(), &[]);
            assert_eq!(
                row(&model, domain).is_some(),
                matches!(platform, Platform::Linux | Platform::Mac)
            );
            assert_eq!(row(&model, list).is_some(), platform == Platform::Linux);
            if let Some(mac_mode) = row(&model, mode) {
                assert_eq!(platform, Platform::Linux);
                assert!(!mac_mode.enabled && !mac_mode.notice.is_empty());
            }
        }

        for (field, input, platform) in [
            (mode, "0", Platform::Linux),
            (list, "02-22-33-44-55-66", Platform::Mac),
            (domain, "lan", Platform::Win),
            (domain, "*.lan", Platform::Mac),
            (list, "02:11-22:33:44:55", Platform::Linux),
        ] {
            assert!(edit(&mut saved, field, input, platform).is_err());
        }
        assert!(matches!(
            edit(&mut saved, domain, ".LAN,lan,.", Platform::Mac),
            Ok(true)
        ));
        assert_eq!(
            saved["tunConfig"]["neighborDomains"],
            json!([".home.arpa", ".LAN", "."])
        );
        assert!(matches!(
            edit(
                &mut saved,
                list,
                "02-11-22-33-44-AA,0211.2233.44aa",
                Platform::Linux
            ),
            Ok(true)
        ));
        let saved_list = json!(["02:11:22:33:44:55", "02-11-22-33-44-AA"]);
        assert_eq!(saved["tunConfig"]["macFilterList"], saved_list);
        saved["tunConfig"]["autoRoute"] = json!(true);
        assert!(matches!(
            edit(&mut saved, mode, "0", Platform::Linux),
            Ok(true)
        ));
        assert!(saved["tunConfig"].get("macFilterMode").is_none());
        assert_eq!(saved["tunConfig"]["macFilterList"], saved_list);
        assert!(edit(&mut saved, list, "", Platform::Linux).is_err());

        saved["proxyModeType"] = json!("systemProxy");
        let desktop = project(&saved, Lang::EnUS, Platform::Linux, &State::default(), &[]);
        assert!(row(&desktop, domain).is_none());
        assert!(row(&desktop, mode).is_none());
        assert!(edit(&mut saved, domain, ".lan", Platform::Linux).is_err());
    }

    #[test]
    fn list_actions_reject_collisions_and_only_explicit_removal_can_clear_a_row() {
        let field = Field::FakeIpExceptions;
        let mut saved = json!({"fakeIpFilterList": ["First.example", "next.example"]});
        let before = saved.clone();
        let edit = |text: &str| NetworkSettingsIntent {
            list: Some((NetworkListAction::Save, 1)),
            ..request(field, text)
        };
        for text in [" ", "FIRST.example.", "invalid name"] {
            assert!(change(&mut saved, &edit(text), Platform::Android).is_err());
            assert_eq!(saved, before);
        }
        assert!(matches!(
            change(&mut saved, &edit(" New.example "), Platform::Win),
            Ok(true)
        ));
        assert_eq!(
            saved["fakeIpFilterList"],
            json!(["First.example", "New.example"])
        );
        let mut remove = request(field, "");
        remove.list = Some((NetworkListAction::Remove, 0));
        for _ in 0..2 {
            assert!(matches!(
                change(&mut saved, &remove, Platform::Mac),
                Ok(true)
            ));
        }
        assert_eq!(saved["fakeIpFilterList"], json!([]));
        let items = vec!["2001:db8::1".to_owned()];
        let incoming = request(Field::Inbound, "2001:0db8::1/128");
        assert!(matches!(
            edit_list(items.clone(), &incoming, false),
            Err(Feedback::ListEntry(_, "listEntryDuplicate"))
        ));
        let bypass = request(Field::BypassList, "2001:0db8::1/128,*.local\nlocalhost");
        assert_eq!(
            edit_list(items, &bypass, false)
                .ok()
                .flatten()
                .unwrap()
                .len(),
            4
        );
    }

    #[test]
    fn adding_the_next_custom_dns_upstream_keeps_one_visible_draft() {
        let mut saved = json!({});
        let mut state = State::default();
        let stamp = Stamp {
            revision: 1,
            version: String::new(),
            generation: 0,
            staged_revision: 0,
        };
        let intent = |action, index: usize, value| NetworkSettingsIntent {
            list: Some((action, index)),
            entry_id: index.to_string(),
            submit: false,
            ..request(Field::NodeResolverAdd, value)
        };

        assert!(state
            .prepare_edit(intent(NetworkListAction::Add, 0, ""), stamp.clone())
            .is_none());
        assert!(state
            .prepare_edit(
                intent(NetworkListAction::Edit, 0, "https://1.1.1.1/dns-query"),
                stamp.clone(),
            )
            .is_none());
        let (save, _) = state
            .prepare_edit(intent(NetworkListAction::Add, 1, ""), stamp.clone())
            .unwrap();
        assert!(matches!(change(&mut saved, &save, Platform::Ios), Ok(true)));

        clear_completed_draft(&mut state);
        state.refresh_stamp(Stamp {
            revision: 2,
            ..stamp
        });
        let rows = node_resolvers::rows(&saved, Lang::EnUS, &state, true);
        let add = rows.last().unwrap();
        assert_eq!(state.drafts.len(), 1);
        assert_eq!(add.entries.row_count(), 1);
        let draft = add.entries.row_data(0).unwrap();
        assert!(draft.is_new && draft.value.is_empty());
        let custom = rows
            .iter()
            .find(|row| row.field == Field::NodeResolverEdit)
            .unwrap();
        assert_eq!(custom.value, "https://1.1.1.1/dns-query");

        // An invalid edit must not change the target announced for deletion.
        let edit = NetworkSettingsIntent {
            entry_id: custom.entry_id.to_string(),
            submit: false,
            ..request(Field::NodeResolverEdit, "invalid")
        };
        let revision = state.snapshot.clone().unwrap();
        assert!(state.prepare_edit(edit, revision).is_none());
        for mobile in [false, true] {
            let edited = node_resolvers::rows(&saved, Lang::EnUS, &state, mobile)
                .into_iter()
                .find(|row| row.field == Field::NodeResolverEdit)
                .unwrap();
            assert_eq!(edited.value, "invalid");
            assert_eq!(edited.saved_value, custom.value);
        }
    }

    #[test]
    fn bypass_guidance_matches_the_supported_routes_and_validation() {
        let saved = json!({"proxyModeType": "tun", "bypassLANList": []});
        let lang = Lang::EnUS;
        let field = Field::BypassList;
        let catch_all = NetworkSettingsIntent {
            list: Some((NetworkListAction::Save, 0)),
            ..request(field, "0.0.0.0/0")
        };
        for platform in [Platform::Android, Platform::Ios] {
            let mut candidate = saved.clone();
            assert!(matches!(
                change(&mut candidate, &catch_all, platform),
                Err(Feedback::Invalid(Field::BypassList))
            ));
            assert_eq!(candidate, saved);
            let state = State {
                feedback: Some(Feedback::Invalid(field)),
                ..State::default()
            };
            let model = project(&saved, lang, platform, &state, &[]);
            let mut bypass_groups = model
                .groups
                .iter()
                .filter(|group| group.rows.iter().any(|row| row.field == Field::Bypass));
            let group = bypass_groups.next().unwrap();
            assert!(group.section == Section::Tun);
            assert!(group.rows.iter().any(|row| row.field == field));
            assert!(bypass_groups.next().is_none());
            let control = row(&model, field).unwrap();
            assert_eq!(
                control.description.as_str(),
                words(lang, &["settings", "tun", "bypassLanListHint"])
            );
            assert_eq!(
                control.problem.as_str(),
                words(lang, &["settings", "tun", "bypassEntryInvalid"])
            );
        }

        let state = State::default();
        let hint = words(lang, &["settings", "tun", "routeExcludeHint"]);
        let windows = project(&saved, lang, Platform::Win, &state, &[]);
        assert!(row(&windows, field).unwrap().description.contains(hint));
        for platform in [Platform::Mac, Platform::Linux] {
            let model = project(&saved, lang, platform, &state, &[]);
            assert!(!row(&model, field).unwrap().description.contains(hint));
        }
    }

    #[test]
    fn inbound_exclusions_are_editable_before_tun_and_save_on_linux() {
        let field = Field::Inbound;
        for mut saved in [
            json!({"proxyModeType": "systemProxy", "tunConfig": null}),
            json!({"proxyModeType": "tun"}),
        ] {
            let model = project(&saved, Lang::EnUS, Platform::Linux, &State::default(), &[]);
            let inbound = row(&model, field).unwrap();
            assert!(inbound.enabled);
            assert_eq!(
                inbound.notice.as_str(),
                words(Lang::EnUS, &["settings", "tun", "inboundLinuxNote"])
            );
            assert_eq!(
                inbound.description.as_str(),
                words(Lang::EnUS, &["settings", "tun", "inboundExcludeHint"])
            );

            let mut add = request(field, "2001:db8::1");
            add.list = Some((NetworkListAction::Save, 0));
            assert!(matches!(
                change(&mut saved, &add, Platform::Linux),
                Ok(true)
            ));
            assert_eq!(
                saved["tunConfig"]["inboundExcludeCidrs"],
                json!(["2001:db8::1"])
            );

            let mut remove = request(field, "");
            remove.list = Some((NetworkListAction::Remove, 0));
            assert!(matches!(
                change(&mut saved, &remove, Platform::Linux),
                Ok(true)
            ));
            assert!(saved["tunConfig"].get("inboundExcludeCidrs").is_none());
        }
    }

    #[test]
    fn tun_preferences_can_be_saved_before_takeover() {
        let mut saved = json!({
            "proxyModeType": "systemProxy",
            "tunConfig": {"autoRoute": false, "strictRoute": false},
        });
        let model = project(&saved, Lang::EnUS, Platform::Win, &State::default(), &[]);
        for (field, value) in [
            (Field::Mtu, "1500"),
            (Field::Nat, "1"),
            (Field::StrictRoute, "true"),
            (Field::AutoRoute, "true"),
        ] {
            let control = row(&model, field).unwrap();
            assert!(control.enabled);
            assert!(!control.notice.is_empty());
            if matches!(field, Field::StrictRoute | Field::AutoRoute) {
                assert!(control.ineffective);
            } else {
                assert_ne!(control.description, control.notice);
            }
            assert!(matches!(
                change(&mut saved, &request(field, value), Platform::Win),
                Ok(true)
            ));
        }
        assert_eq!(saved["proxyModeType"], "systemProxy");
        assert_eq!(
            saved["tunConfig"],
            json!({"mtu": 1500, "udpNatType": "fullCone", "autoRoute": true, "strictRoute": true})
        );
        assert!(change(
            &mut saved,
            &request(Field::StrictRoute, "false"),
            Platform::Mac
        )
        .is_err());
    }

    #[test]
    fn desktop_mixed_port_and_lan_use_the_saved_config_writer() {
        let mut saved = json!({"httpPort": 8877});
        assert_eq!(saved_proxy_port(&saved), 8877);
        for invalid in ["7", "+1024", "65536", "90.90"] {
            assert!(change(
                &mut saved,
                &request(Field::MixedPort, invalid),
                Platform::Win
            )
            .is_err());
            assert_eq!(saved_proxy_port(&saved), 8877);
        }
        assert_eq!(
            change(
                &mut saved,
                &request(Field::MixedPort, " 8877 "),
                Platform::Mac
            )
            .ok(),
            Some(false)
        );
        assert!(change(
            &mut saved,
            &request(Field::MixedPort, "65535"),
            Platform::Ios
        )
        .is_err());
        assert_eq!(
            change(
                &mut saved,
                &request(Field::MixedPort, "65535"),
                Platform::Linux
            )
            .ok(),
            Some(true)
        );
        assert_eq!(saved_proxy_port(&saved), 65535);
        assert_eq!(
            change(&mut saved, &request(Field::MixedPort, ""), Platform::Win).ok(),
            Some(true)
        );
        assert_eq!(saved_proxy_port(&saved), DEFAULT_MIXED_PORT);
        assert_eq!(
            change(&mut saved, &request(Field::AllowLan, "true"), Platform::Win).ok(),
            Some(true)
        );
        assert!(change(
            &mut saved,
            &request(Field::AllowLan, "false"),
            Platform::Android
        )
        .is_err());
        assert_eq!(saved["allowLan"], true);
    }

    #[test]
    fn mesh_login_fallback_is_available_and_defaults_to_enabled_on_every_host() {
        for platform in [
            Platform::Mac,
            Platform::Linux,
            Platform::Win,
            Platform::Android,
            Platform::Ios,
        ] {
            for value in [None, Some(false), Some(true)] {
                let mut saved = json!({});
                if let Some(enabled) = value {
                    saved[MESH_LOGIN_FALLBACK_KEY] = Value::Bool(enabled);
                }
                let model = project(&saved, Lang::EnUS, platform, &State::default(), &[]);
                let option = row(&model, Field::MeshLoginFallback).unwrap();
                assert!(option.enabled && option.kind == Kind::Toggle);
                assert_eq!(option.checked, value.unwrap_or(true));
                assert!(!option.title.is_empty() && !option.description.is_empty());
            }
        }
    }

    #[test]
    fn macos_dns_warning_projects_controller_addresses_verbatim() {
        let view = json!({"proxyModeType": "tun"});
        let addresses = [
            String::from("100.100.100.100"),
            String::from("fd11:db8:cafe::1"),
        ];
        let model = project(
            &view,
            Lang::EnUS,
            Platform::Mac,
            &State::default(),
            &addresses,
        );
        let row = row(&model, Field::SystemDns).unwrap();
        assert!(!row.takeover_details.warning.is_empty());
        assert!(row
            .takeover_details
            .resolvers
            .iter()
            .map(|value| value.to_string())
            .eq(addresses));
    }
}
