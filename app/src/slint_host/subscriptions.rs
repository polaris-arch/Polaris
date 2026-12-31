mod summary;

use self::summary::SummaryReader;
use std::sync::{Arc, Mutex};

use polaris_slint_desktop_surface::{
    pages::SubscriptionIntent, ApplicationPage, Dashboard, SubscriptionAction, SubscriptionDraft,
    SubscriptionEntry, SubscriptionModel, SubscriptionRow,
};
use serde_json::{json, Map, Value};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use tokio::{runtime::Handle, sync::oneshot};

use super::words;
use super::{
    services::Services,
    view::{runtime, Owner},
};
use crate::{
    commands::{
        subscription::{
            self, NativeSubscriptionReceipt, SubscriptionEvents, SubscriptionUserAgentInfo,
        },
        system::{self, NetworkInterfaceInfo},
    },
    i18n::{self, Lang},
    runtime::{
        config::{ConfigPublicationCursor, ConfigPublicationRead},
        subscription_create::{
            SubscriptionCreateEventSink, SubscriptionCreatePhase, SubscriptionCreateSnapshot,
        },
        subscription_refresh::SubscriptionRefreshToken,
        subscription_scheduler::automatic_update_interval_hours,
        AppRuntime,
    },
};

const DIRECT: &str = polaris_config_engine::user_config::dns_constants::DIRECT_SERVER_ID;

#[derive(Default)]
pub(super) struct SubscriptionView {
    catalog: ConfigPublicationCursor,
    rows: ModelRc<SubscriptionRow>,
    catalog_revision: Option<u64>,
    proxy_override: Option<bool>,
    auto_update_interval: Option<u64>,
    periodic_enabled: bool,
    enabling_periodic: bool,
    confirm_discard: bool,
    summary: SummaryReader,
    form: Option<FormOrigin>,
    creating: Option<String>,
    request: Option<(SubscriptionAction, oneshot::Receiver<Completion>)>,
    refresh_progress: Option<Arc<RefreshEvents>>,
    preview: Option<Preview>,
    user_agent: Option<UserAgentObservation>,
    feedback: Option<(&'static str, &'static str)>,
}

struct Preview {
    draft: SubscriptionDraft,
    revision: u64,
    request: oneshot::Receiver<Value>,
    abort: tokio::task::AbortHandle,
    result: Option<Value>,
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

struct UserAgentObservation {
    value: SharedString,
    revision: Option<u64>,
    report: Option<SubscriptionUserAgentInfo>,
}

struct FormOrigin {
    saved: SubscriptionDraft,
    entry: SubscriptionEntry,
    replacements: Vec<(String, SharedString)>,
    replaces_exit: bool,
    linked_count: usize,
    replacement_labels: ModelRc<SharedString>,
    interfaces: InterfacePicker,
}

type InterfaceRead = Result<Vec<NetworkInterfaceInfo>, String>;

#[derive(Default)]
struct InterfacePicker {
    request: Option<oneshot::Receiver<InterfaceRead>>,
    entries: Vec<NetworkInterfaceInfo>,
    failed: bool,
    language: Option<Lang>,
    labels: ModelRc<SharedString>,
    values: ModelRc<SharedString>,
}

impl InterfacePicker {
    fn start(&mut self, executor: &Handle) {
        let (send, request) = oneshot::channel();
        self.request = Some(request);
        executor.spawn(async move {
            let _ = send.send(system::list_network_interfaces().await);
        });
    }

    fn refresh(&mut self, lang: Lang) {
        if let Some(request) = self.request.as_mut() {
            match request.try_recv() {
                Ok(result) => {
                    self.request = None;
                    self.failed = result.is_err();
                    self.entries = result.unwrap_or_default();
                    self.language = None;
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.request = None;
                    self.failed = true;
                }
            }
        }
        if self.language == Some(lang) {
            return;
        }
        self.language = Some(lang);
        let available = self
            .entries
            .iter()
            .filter(|entry| entry.is_up)
            .cloned()
            .collect::<Vec<_>>();
        let (values, labels) = super::node_editor::interface_options(
            &available,
            words(lang, "sub", "bindInterfaceInherit"),
        )
        .into_iter()
        .map(|(key, label)| (key.into(), label.into()))
        .unzip::<_, _, Vec<SharedString>, Vec<SharedString>>();
        self.values = ModelRc::new(VecModel::from(values));
        self.labels = ModelRc::new(VecModel::from(labels));
    }

    fn selection(&self, lang: Lang, saved: &str) -> (i32, SharedString) {
        let saved = saved.trim();
        if let Some(index) = self.values.iter().position(|entry| entry.as_str() == saved) {
            return (index as i32, SharedString::default());
        }
        if saved.is_empty() {
            return (-1, SharedString::default());
        }
        let message = if self.request.is_some() || self.failed {
            saved.to_owned()
        } else if let Some(entry) = self.entries.iter().find(|entry| entry.name == saved) {
            format!("{} · {}", entry.name, interface_text(lang, "interfaceDown"))
        } else {
            interface_text(lang, "interfaceUnavailable").replace("{{name}}", saved)
        };
        (-1, message.into())
    }
}

fn interface_text(lang: Lang, key: &str) -> &'static str {
    super::locale_catalog(lang)["settings"]["network"][key]
        .as_str()
        .unwrap_or_default()
}

enum Completion {
    Edit(Result<NativeSubscriptionReceipt, String>),
    Delete(Result<NativeSubscriptionReceipt, String>, usize),
    Refresh {
        result: Value,
        id: String,
        from_summary: bool,
    },
    EnablePeriodic(Result<Option<(u64, u64)>, ()>),
}

#[derive(Clone, Copy)]
enum RefreshProgress {
    Fetching,
    Providers { done: u64, total: u64 },
    Reconciling,
}

struct RefreshEvents {
    id: String,
    downstream: Arc<dyn SubscriptionEvents>,
    progress: Mutex<Option<RefreshProgress>>,
}

impl SubscriptionEvents for RefreshEvents {
    fn progress(&self, frame: Value, token: &SubscriptionRefreshToken) {
        let stage = match frame["phase"].as_str() {
            Some("fetching") => Some(RefreshProgress::Fetching),
            Some("providers") => frame["done"]
                .as_u64()
                .zip(frame["total"].as_u64())
                .map(|(done, total)| RefreshProgress::Providers { done, total }),
            Some("reconciling") => Some(RefreshProgress::Reconciling),
            _ => None,
        };
        if let Some(stage) = stage {
            if let Ok(mut progress) = self.progress.lock() {
                *progress = Some(stage);
            }
        }
        self.downstream.progress(frame, token);
    }

    fn automatic_update(&self, frame: Value) {
        self.downstream.automatic_update(frame);
    }

    fn config_changed(&self) {
        self.downstream.config_changed();
    }

    fn invalidate_unlock(&self, state: &AppRuntime, running: bool) {
        self.downstream.invalidate_unlock(state, running);
    }
}

struct CreationProgress(slint::Weak<Dashboard>);

impl SubscriptionCreateEventSink for CreationProgress {
    fn updated(&self, _snapshot: &SubscriptionCreateSnapshot) {
        // Wake only the live native window. Its existing View tick pulls the
        // operation from AppRuntime and identifies the current operation.
        let _ = self
            .0
            .upgrade_in_event_loop(|ui| ui.window().request_redraw());
    }
}

impl SubscriptionView {
    pub(super) fn refresh(&mut self, ui: &Dashboard, owner: &Owner, services: &Services) {
        ui.set_subscription_editor_available(true);
        if ui.get_privacy_covered() {
            if self.form.is_some() {
                self.reset_form(ui);
            }
            return;
        }
        if let Some((_, request)) = self.request.as_mut() {
            match request.try_recv() {
                Ok(result) => {
                    self.request = None;
                    let latest = self
                        .refresh_progress
                        .take()
                        .and_then(|events| services.subscription_generation(&events.id));
                    self.complete(ui, &runtime(owner), result, latest);
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.request = None;
                    self.refresh_progress = None;
                    self.enabling_periodic = false;
                    self.feedback = Some(("common", "saveFailed"));
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }
        if !ui.get_subscription_editor_open() {
            return;
        }
        let state = runtime(owner);
        let lang = i18n::runtime_lang(Some(&state));
        self.update_catalog(&state);
        let creation = self.creation(ui, &state);
        let draft = ui.get_subscription_draft();
        if let Some(form) = self.form.as_mut() {
            form.interfaces.refresh(lang);
        }
        self.refresh_preflight(&state, &draft);
        ui.set_subscription_model(self.model(lang, &draft, creation.as_ref()));
    }

    pub(super) fn refresh_node_summary(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        services: &Services,
        visible: bool,
        lang: Lang,
    ) {
        let scope = ui.get_node_scope();
        let selected = scope.strip_prefix("sub:").filter(|_| {
            visible
                && ui.get_page() == ApplicationPage::Nodes
                && !ui.get_subscription_editor_open()
                && !ui.get_node_identity_conflicted()
        });
        let Some(id) = selected else {
            self.summary.clear(ui);
            return;
        };
        let menu_blocked = self.summary_menu_blocked();
        let summary = crate::commands::config::project_unlocked_ui_view(|| {
            Ok::<_, ()>(Some(
                self.summary.refresh(
                    &runtime(owner),
                    services,
                    id,
                    lang,
                    self.refresh_progress
                        .as_ref()
                        .map(|events| events.id.as_str()),
                    menu_blocked,
                ),
            ))
        });
        if let Ok(Some(summary)) = summary {
            if ui.get_node_subscription_summary() != summary {
                ui.set_node_subscription_summary(summary);
            }
        } else {
            self.summary.clear(ui);
        }
    }

    fn summary_menu_blocked(&self) -> bool {
        self.creating.is_some()
            || self
                .request
                .as_ref()
                .is_some_and(|(action, _)| *action != SubscriptionAction::Refresh)
    }

    pub(super) fn intent(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        services: &Services,
        intent: SubscriptionIntent,
    ) {
        if intent.action == SubscriptionAction::Close {
            ui.set_subscription_editor_open(false);
            self.reset_form(ui);
            return;
        }
        if ui.get_privacy_covered() {
            return;
        }
        let state = runtime(owner);
        if intent.action == SubscriptionAction::Open {
            ui.set_subscription_editor_open(true);
            self.feedback = None;
            self.refresh(ui, owner, services);
            return;
        }
        if intent.action == SubscriptionAction::OpenAdd {
            if ui.get_page() != ApplicationPage::Nodes
                || ui.get_node_identity_conflicted()
                || !ui.get_subscription_editor_available()
                || ui.get_subscription_editor_open()
            {
                return;
            }
            if self.request.is_some() || self.creating.is_some() {
                let lang = i18n::runtime_lang(Some(&state));
                ui.invoke_show_toast(words(lang, "nodes", "subUpdating").into());
                return;
            }
            self.feedback = None;
            self.open_form(ui, &state, executor, &intent, None);
            if let Some((group, key)) = self.feedback.take() {
                let lang = i18n::runtime_lang(Some(&state));
                ui.invoke_show_error_toast(words(lang, group, key).into());
                return;
            }
            ui.set_subscription_editor_open(true);
            self.refresh(ui, owner, services);
            return;
        }
        let editor_open = ui.get_subscription_editor_open();
        let summary_copy = !editor_open && intent.action == SubscriptionAction::CopyUrl;
        let summary_revision = if editor_open {
            None
        } else {
            let scope = ui.get_node_scope();
            let summary = ui.get_node_subscription_summary();
            if ui.get_page() != ApplicationPage::Nodes
                || ui.get_node_identity_conflicted()
                || scope.strip_prefix("sub:") != Some(intent.id.as_str())
                || summary.id != intent.id
                || summary.revision != intent.draft.revision
                || (summary.busy && !summary_copy)
            {
                return;
            }
            if !matches!(
                intent.action,
                SubscriptionAction::Edit
                    | SubscriptionAction::EditName
                    | SubscriptionAction::EditUrl
                    | SubscriptionAction::PrepareRemoval
                    | SubscriptionAction::Refresh
                    | SubscriptionAction::CopyUrl
            ) {
                return;
            }
            let Ok(revision) = summary.revision.parse() else {
                return;
            };
            self.update_catalog(&state);
            // Copy rechecks the revision while reading the URL and reports a
            // stale record in the originating menu.
            if !summary_copy && state.config().saved_revision() != revision {
                let lang = i18n::runtime_lang(Some(&state));
                ui.invoke_show_error_toast(words(lang, "ts", "reasonConfigurationChanged").into());
                return;
            }
            Some(revision)
        };
        if intent.action == SubscriptionAction::CancelOperation {
            if let Some(id) = self.creating.as_deref() {
                cancel_create(owner, ui, id);
            }
            self.refresh(ui, owner, services);
            return;
        }
        if self.summary_menu_blocked() || (self.request.is_some() && !summary_copy) {
            return;
        }
        let events = services.subscription_events();
        match intent.action {
            SubscriptionAction::LeaveForm => {
                if self.confirm_discard {
                    self.confirm_discard = false;
                } else if self
                    .form
                    .as_ref()
                    .is_some_and(|form| draft_changed(&ui.get_subscription_draft(), &form.saved))
                {
                    self.confirm_discard = true;
                } else {
                    self.reset_form(ui);
                }
                self.refresh(ui, owner, services);
                return;
            }
            SubscriptionAction::KeepEditing | SubscriptionAction::Discard => {
                if self.confirm_discard && intent.action == SubscriptionAction::Discard {
                    self.reset_form(ui);
                }
                self.confirm_discard = false;
                self.refresh(ui, owner, services);
                return;
            }
            _ if self.confirm_discard => return,
            _ => {}
        }
        self.feedback = None;
        match intent.action {
            SubscriptionAction::Add => {
                self.open_form(ui, &state, executor, &intent, None);
            }
            SubscriptionAction::Edit
            | SubscriptionAction::EditName
            | SubscriptionAction::EditUrl
            | SubscriptionAction::PrepareRemoval
                if !intent.id.is_empty() =>
            {
                self.open_form(ui, &state, executor, &intent, summary_revision);
                ui.set_subscription_editor_open(true);
            }
            SubscriptionAction::Preview => self.start_preview(ui, owner, executor, intent.draft),
            SubscriptionAction::ReadUserAgent => {
                self.user_agent = None;
            }
            SubscriptionAction::CopyUrl if !intent.id.is_empty() => {
                let Some(revision) = summary_revision.or_else(|| {
                    let saved = &self.form.as_ref()?.saved;
                    (saved.id == intent.id && saved.revision == intent.draft.revision)
                        .then_some(())?;
                    saved.revision.parse().ok()
                }) else {
                    return;
                };
                let Some(privacy) = crate::commands::config::unlocked_ui_stamp() else {
                    return;
                };
                // The durable revision may advance before its cache snapshot is published.
                let projection = state.config().observe_published_projection(
                    &mut ConfigPublicationCursor::default(),
                    |config| {
                        rows(config, "subscriptions")
                            .find(|row| row["id"].as_str() == Some(intent.id.as_str()))
                            .and_then(|row| row["url"].as_str())
                            .map(str::to_owned)
                    },
                );
                let copied = match projection {
                    ConfigPublicationRead::Snapshot {
                        revision: published,
                        value: Some(url),
                    } if published == revision
                        && state.config().saved_revision() == revision
                        && !ui.get_privacy_covered()
                        && crate::commands::config::unlocked_ui_stamp() == Some(privacy) =>
                    {
                        super::write_clipboard(&url).is_ok()
                    }
                    _ => false,
                };
                let lang = i18n::runtime_lang(Some(&state));
                if copied {
                    if subscription_view_visible(ui) {
                        ui.invoke_show_toast(words(lang, "nodes", "subCopyUrlOk").into());
                    }
                } else if summary_copy && subscription_view_visible(ui) {
                    ui.invoke_show_error_toast(words(lang, "common", "copyFail").into());
                } else {
                    ui.set_action_feedback(words(lang, "common", "copyFail").into());
                }
            }
            SubscriptionAction::EnablePeriodic if !self.periodic_enabled => {
                let draft = ui.get_subscription_draft();
                let Some(revision) = self
                    .form
                    .as_ref()
                    .filter(|_| draft.periodic_speed_test)
                    .and_then(|form| form.saved.revision.parse().ok())
                else {
                    return;
                };
                let owner = owner.clone();
                let (send, receive) = oneshot::channel();
                self.enabling_periodic = true;
                self.request = Some((intent.action, receive));
                executor.spawn(async move {
                    let state = runtime(&owner);
                    let result = enable_global_periodic(&state, events.as_ref(), revision).await;
                    let _ = send.send(Completion::EnablePeriodic(result));
                });
            }
            SubscriptionAction::Save => {
                let Some(form) = self.form.as_ref() else {
                    return;
                };
                if (form.saved.id != intent.draft.id
                    || form.saved.revision != intent.draft.revision)
                    || !intent.draft.open
                {
                    return;
                }
                let mut draft = intent.draft;
                if self.proxy_override.is_some() {
                    draft.via_proxy = form.saved.via_proxy;
                }
                if draft.bind_interface != form.saved.bind_interface
                    && !form
                        .interfaces
                        .values
                        .iter()
                        .any(|available| available == draft.bind_interface)
                {
                    self.feedback = Some(("common", "saveFailed"));
                    self.refresh(ui, owner, services);
                    return;
                }
                let fields = match form_fields(&draft, &form.saved) {
                    Ok(fields) => fields,
                    Err(key) => {
                        self.feedback = Some(("sub", key));
                        self.refresh(ui, owner, services);
                        return;
                    }
                };
                if draft.id.is_empty() {
                    let operation_id = uuid::Uuid::new_v4().to_string();
                    let response = start_create(
                        owner,
                        ui,
                        executor,
                        events,
                        operation_id.clone(),
                        Value::Object(fields),
                    );
                    if response.success && response.data.is_some() {
                        self.creating = Some(operation_id);
                    } else {
                        self.feedback = Some(("sub", "createTaskFailed"));
                    }
                } else if let Ok(revision) = draft.revision.parse() {
                    if fields.is_empty() {
                        self.reset_form(ui);
                    } else {
                        let (send, receive) = oneshot::channel();
                        self.request = Some((intent.action, receive));
                        let events = self.track_refresh(draft.id.as_str(), events);
                        let owner = owner.clone();
                        executor.spawn(async move {
                            let state = runtime(&owner);
                            let result = subscription::edit_native_subscription(
                                &state, &draft.id, revision, fields, events,
                            )
                            .await;
                            let _ = send.send(Completion::Edit(result));
                        });
                    }
                }
            }
            SubscriptionAction::Refresh => {
                let Some(revision) = summary_revision.or(self.catalog_revision) else {
                    return;
                };
                let owner = owner.clone();
                let (send, receive) = oneshot::channel();
                self.request = Some((intent.action, receive));
                let events = self.track_refresh(&intent.id, events);
                executor.spawn(async move {
                    let state = runtime(&owner);
                    let result = subscription::refresh_native_subscription(
                        &state, &intent.id, revision, events,
                    )
                    .await;
                    let _ = send.send(Completion::Refresh {
                        result,
                        id: intent.id,
                        from_summary: summary_revision.is_some(),
                    });
                });
            }
            SubscriptionAction::Remove => {
                let Some(form) = self.form.as_ref() else {
                    return;
                };
                if form.saved.id.is_empty()
                    || form.saved.id != intent.id
                    || intent.draft.revision != form.saved.revision
                {
                    return;
                }
                let fallback = if form.replaces_exit {
                    let Some(fallback) = intent
                        .replacement
                        .and_then(|index| form.replacements.get(index))
                    else {
                        return;
                    };
                    Some(fallback.0.clone())
                } else {
                    None
                };
                let Ok(revision) = form.saved.revision.parse() else {
                    return;
                };
                let linked_count = form.linked_count;
                let owner = owner.clone();
                let (send, receive) = oneshot::channel();
                self.request = Some((intent.action, receive));
                executor.spawn(async move {
                    let state = runtime(&owner);
                    let result = subscription::delete_native_subscription(
                        &state,
                        &intent.id,
                        revision,
                        fallback.as_deref(),
                        events,
                    )
                    .await;
                    let _ = send.send(Completion::Delete(result, linked_count));
                });
            }
            _ => {}
        }
        self.refresh(ui, owner, services);
    }

    fn start_preview(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        draft: SubscriptionDraft,
    ) {
        let Some(revision) = self.catalog_revision else {
            return;
        };
        if !draft.open || !matches_preflight(&draft, &ui.get_subscription_draft()) {
            return;
        }
        if !valid_subscription_url(draft.url.trim()) {
            self.feedback = Some(("sub", "errUrl"));
            return;
        }
        let (send, request) = oneshot::channel();
        let owner = owner.clone();
        let submitted = draft.clone();
        let task = executor.spawn(async move {
            let state = runtime(&owner);
            let result = subscription::preview_native_subscription(
                &state,
                submitted.url.trim(),
                submitted.via_proxy,
                submitted.user_agent.trim(),
            )
            .await;
            let _ = send.send(result);
        });
        self.preview = Some(Preview {
            draft,
            revision,
            request,
            abort: task.abort_handle(),
            result: None,
        });
    }

    fn refresh_preflight(&mut self, state: &AppRuntime, draft: &SubscriptionDraft) {
        if !draft.open {
            self.preview = None;
            self.user_agent = None;
            return;
        }
        if self.preview.as_ref().is_some_and(|preview| {
            self.catalog_revision != Some(preview.revision)
                || !matches_preflight(&preview.draft, draft)
        }) {
            self.preview = None;
        }
        if let Some(preview) = &mut self.preview {
            if preview.result.is_none() {
                match preview.request.try_recv() {
                    Ok(result) => preview.result = Some(result),
                    Err(oneshot::error::TryRecvError::Closed) => preview.result = Some(Value::Null),
                    Err(oneshot::error::TryRecvError::Empty) => {}
                }
            }
        }
        if !self.user_agent.as_ref().is_some_and(|previous| {
            previous.revision == self.catalog_revision && previous.value == draft.user_agent
        }) {
            self.user_agent = Some(UserAgentObservation {
                value: draft.user_agent.clone(),
                revision: self.catalog_revision,
                report: subscription::native_subscription_user_agent_info(
                    state,
                    draft.user_agent.trim(),
                )
                .data,
            });
        }
    }

    fn track_refresh(
        &mut self,
        id: &str,
        events: Arc<dyn SubscriptionEvents>,
    ) -> Arc<dyn SubscriptionEvents> {
        let tracked = Arc::new(RefreshEvents {
            id: id.to_owned(),
            downstream: events,
            progress: Mutex::new(None),
        });
        self.refresh_progress = Some(tracked.clone());
        tracked
    }

    fn update_catalog(&mut self, state: &AppRuntime) {
        match state
            .config()
            .observe_published_projection(&mut self.catalog, |config| {
                let subscriptions = rows(config, "subscriptions")
                    .filter_map(|entry| {
                        Some(SubscriptionRow {
                            id: entry["id"].as_str()?.into(),
                            name: entry["name"].as_str()?.into(),
                        })
                    })
                    .collect::<Vec<_>>();
                let policy = config["subscriptionProxyPolicy"].as_str();
                let proxy_override = matches!(policy, Some("proxy" | "direct"))
                    .then(|| subscription::resolve_subscription_via_proxy(policy, None));
                (
                    subscriptions,
                    proxy_override,
                    automatic_update_interval_hours(config),
                    config["periodicSpeedTestEnabled"]
                        .as_bool()
                        .unwrap_or(polaris_store::PERIODIC_SPEED_TEST_ENABLED_DEFAULT),
                )
            }) {
            ConfigPublicationRead::Snapshot { revision, value } => {
                self.catalog_revision = Some(revision);
                self.rows = ModelRc::new(VecModel::from(value.0));
                self.proxy_override = value.1;
                self.auto_update_interval = value.2;
                self.periodic_enabled = value.3;
            }
            ConfigPublicationRead::Unavailable => {
                self.catalog_revision = None;
                self.rows = ModelRc::default();
                self.proxy_override = None;
                self.auto_update_interval = None;
                self.periodic_enabled = false;
            }
            ConfigPublicationRead::Unchanged => {}
        }
    }

    fn open_form(
        &mut self,
        ui: &Dashboard,
        state: &AppRuntime,
        executor: &Handle,
        intent: &SubscriptionIntent,
        expected_revision: Option<u64>,
    ) {
        let (id, entry) = match intent.action {
            SubscriptionAction::OpenAdd => ("", SubscriptionEntry::AddFromNodes),
            SubscriptionAction::Add => ("", SubscriptionEntry::Standard),
            SubscriptionAction::EditName => (intent.id.as_str(), SubscriptionEntry::Name),
            SubscriptionAction::EditUrl => (intent.id.as_str(), SubscriptionEntry::Url),
            SubscriptionAction::PrepareRemoval => (intent.id.as_str(), SubscriptionEntry::Removal),
            _ => (intent.id.as_str(), SubscriptionEntry::Standard),
        };
        let lang = i18n::runtime_lang(Some(state));
        let mut cursor = ConfigPublicationCursor::default();
        let projection = state
            .config()
            .observe_published_projection(&mut cursor, |config| {
                let row = rows(config, "subscriptions").find(|row| row["id"].as_str() == Some(id));
                let saved = if id.is_empty() {
                    SubscriptionDraft {
                        open: true,
                        periodic_speed_test:
                            polaris_store::PERIODIC_SPEED_TEST_SUBSCRIPTION_DEFAULT,
                        ..Default::default()
                    }
                } else {
                    let row = row?;
                    SubscriptionDraft {
                        open: true,
                        id: id.into(),
                        name: text(row, "name"),
                        url: text(row, "url"),
                        user_agent: text(row, "userAgent"),
                        bind_interface: text(row, "proxyBindInterface"),
                        auto_update: row["autoUpdate"].as_bool().unwrap_or(false),
                        via_proxy: row["updateViaProxy"].as_bool().unwrap_or(false),
                        periodic_speed_test: row["periodicSpeedTest"]
                            .as_bool()
                            .unwrap_or(polaris_store::PERIODIC_SPEED_TEST_SUBSCRIPTION_DEFAULT),
                        speed_test_interval: row["speedTestIntervalMinutes"]
                            .as_u64()
                            .map_or_else(SharedString::default, |n| n.to_string().into()),
                        ..Default::default()
                    }
                };
                let selected = config["selectedServerId"].as_str();
                let replaces_exit = !id.is_empty()
                    && rows(config, "servers").any(|server| {
                        server["subscriptionId"].as_str() == Some(id)
                            && server["id"]
                                .as_str()
                                .is_some_and(|node_id| Some(node_id) == selected)
                    });
                let mut replacements: Vec<(String, SharedString)> = Vec::new();
                if replaces_exit {
                    replacements.extend(rows(config, "servers").filter_map(|server| {
                        let server_id = server["id"].as_str()?;
                        let name = server["name"].as_str()?;
                        (server["subscriptionId"].as_str() != Some(id)
                            && subscription::is_viable_fallback_exit(server))
                        .then(|| (server_id.to_owned(), name.into()))
                    }));
                    replacements
                        .push((DIRECT.into(), words(lang, "home", "directExitAddr").into()));
                }
                let linked_count = rows(config, "servers")
                    .filter(|server| server["subscriptionId"].as_str() == Some(id))
                    .count();
                let replacement_labels = ModelRc::new(VecModel::from(
                    replacements
                        .iter()
                        .map(|(_, name)| name.clone())
                        .collect::<Vec<_>>(),
                ));
                Some(FormOrigin {
                    saved,
                    entry,
                    replacements,
                    replaces_exit,
                    linked_count,
                    replacement_labels,
                    interfaces: InterfacePicker::default(),
                })
            });
        if let ConfigPublicationRead::Snapshot {
            revision,
            value: Some(mut form),
        } = projection
        {
            if expected_revision.is_some_and(|expected| revision != expected) {
                self.feedback = Some(("common", "configLoadFail"));
                return;
            }
            form.saved.revision = revision.to_string().into();
            if entry != SubscriptionEntry::Removal {
                form.interfaces.start(executor);
            }
            let mut draft = form.saved.clone();
            if entry == SubscriptionEntry::AddFromNodes {
                // Keep pasted text editable and unsaved until the user submits.
                draft.url = intent.draft.url.clone();
            }
            ui.set_subscription_draft(draft);
            self.form = Some(form);
        } else {
            self.feedback = Some(("common", "configLoadFail"));
        }
    }

    fn reset_form(&mut self, ui: &Dashboard) {
        self.confirm_discard = false;
        self.form = None;
        self.preview = None;
        self.user_agent = None;
        ui.set_subscription_draft(SubscriptionDraft::default());
    }

    fn creation(
        &mut self,
        ui: &Dashboard,
        state: &AppRuntime,
    ) -> Option<SubscriptionCreateSnapshot> {
        let snapshot = if let Some(id) = &self.creating {
            state.subscription_create().snapshot(id)
        } else {
            state
                .subscription_create()
                .snapshots()
                .into_iter()
                .find(|task| !task.terminal)
        }?;
        if snapshot.terminal {
            self.creating = None;
            match snapshot.phase {
                SubscriptionCreatePhase::Succeeded => {
                    let origin_visible = subscription_view_visible(ui)
                        && self.form.as_ref().is_some_and(|form| {
                            form.saved.id.is_empty() && ui.get_subscription_draft().open
                        });
                    let added_scope = self
                        .form
                        .as_ref()
                        .filter(|form| {
                            form.saved.id.is_empty()
                                && form.entry == SubscriptionEntry::AddFromNodes
                        })
                        .and_then(|_| snapshot.result.as_ref()?.get("subscriptionId")?.as_str())
                        .filter(|id| {
                            *id == snapshot.operation_id
                                && self.rows.iter().any(|row| row.id.as_str() == *id)
                        })
                        .map(|id| format!("sub:{id}"));
                    let partial = snapshot
                        .result
                        .as_ref()
                        .and_then(|result| result["partial"].as_bool());
                    let notice = match partial {
                        Some(true) => Some(("sub", "addedPartial")),
                        Some(false) => None,
                        None => Some(("feedback", "followupIncomplete")),
                    };
                    let lang = i18n::runtime_lang(Some(state));
                    self.reset_form(ui);
                    self.feedback = notice;
                    if let Some(scope) = added_scope {
                        ui.set_subscription_editor_open(false);
                        super::nodes::reveal_added_scope(
                            ui,
                            scope,
                            notice.map(|(section, key)| words(lang, section, key).to_owned()),
                        );
                    }
                    if partial == Some(false) && origin_visible {
                        ui.invoke_show_toast(words(lang, "sub", "added").into());
                    }
                }
                SubscriptionCreatePhase::Failed => {
                    self.feedback = Some(("sub", "createTaskFailed"))
                }
                _ => {}
            }
            None
        } else {
            self.creating = Some(snapshot.operation_id.clone());
            Some(snapshot)
        }
    }

    fn complete(
        &mut self,
        ui: &Dashboard,
        state: &AppRuntime,
        result: Completion,
        latest: Option<u64>,
    ) {
        let outdated = |frame: &Value| {
            frame["generation"]
                .as_u64()
                .zip(latest)
                .is_some_and(|(received, current)| received < current)
        };
        let lang = i18n::runtime_lang(Some(state));
        let form_visible = subscription_view_visible(ui)
            && ui.get_subscription_editor_open()
            && self.form.is_some();
        self.feedback = Some(match result {
            Completion::Edit(Ok(receipt)) => {
                let refresh = receipt.refresh.as_ref();
                if refresh.is_some_and(|result| result["superseded"] == true)
                    || (refresh.is_none() && state.config().saved_revision() != receipt.revision)
                {
                    return;
                }
                self.reset_form(ui);
                // A later sync can replace the refresh result, not the saved edit.
                let refresh = refresh.filter(|frame| !outdated(frame));
                let apply = receipt.runtime_apply.as_ref();
                let apply_incomplete = apply.is_some_and(|result| {
                    !result.ok
                        && !matches!(
                            result.status,
                            "skipped" | "restartRequired" | "impactConfirmationRequired"
                        )
                });
                let durable_pending = apply.is_some_and(|result| result.durability_pending());
                let apply_pending = apply.is_some_and(|result| result.pending_apply);
                let refresh_notice = refresh.and_then(|result| {
                    refresh_feedback(lang, result, durable_pending, apply_pending)
                });
                let refresh_failed = refresh.filter(|result| result["success"] != true);
                if apply_incomplete || refresh_failed.is_some() {
                    let mut message = format!(
                        "{}\n{}",
                        words(lang, "feedback", "subscriptionSaved"),
                        words(lang, "feedback", "followupIncomplete"),
                    );
                    if let Some(result) = refresh_failed {
                        message.push('\n');
                        message.push_str(&failure_detail(lang, result));
                    } else if let Some(Err(detail)) = refresh_notice {
                        message.push('\n');
                        message.push_str(detail.as_str());
                    }
                    ui.set_action_feedback(message.into());
                    self.feedback = None;
                    return;
                }
                if refresh.is_some() {
                    show_refresh_feedback(ui, refresh_notice, form_visible);
                    self.feedback = None;
                    return;
                } else if durable_pending {
                    ("home", "pendingHotDurabilityPending")
                } else if apply_pending {
                    ("home", "pendingBarConfigOnly")
                } else {
                    if form_visible {
                        ui.invoke_show_toast(words(lang, "sub", "updated").into());
                    }
                    self.feedback = None;
                    return;
                }
            }
            Completion::Delete(Ok(receipt), linked_count) => {
                self.reset_form(ui);
                let apply = receipt.runtime_apply.as_ref();
                if apply.is_some_and(|result| result.durability_pending()) {
                    ("home", "pendingHotDurabilityPending")
                } else if apply.is_some_and(|result| result.pending_apply)
                    || (apply.is_none() && state.proxy().slint_pending_changes().pending_apply)
                {
                    ("home", "pendingBarConfigOnly")
                } else {
                    if form_visible {
                        let message = words(lang, "nodes", "subDeleteOk")
                            .replace("{{count}}", &linked_count.to_string());
                        ui.invoke_show_toast(message.into());
                    }
                    self.feedback = None;
                    return;
                }
            }
            Completion::Refresh {
                result,
                id,
                from_summary,
            } => {
                if outdated(&result) {
                    return;
                }
                let origin_visible = subscription_view_visible(ui)
                    && if from_summary {
                        !ui.get_subscription_editor_open()
                            && ui.get_node_scope().strip_prefix("sub:") == Some(id.as_str())
                    } else {
                        ui.get_subscription_editor_open() && !ui.get_subscription_draft().open
                    };
                let feedback = refresh_feedback(lang, &result, false, false);
                if feedback.is_some() {
                    self.feedback = None;
                    let mobile_summary = from_summary && ui.get_viewport().mobile;
                    // Owned failures already reach the matching summary via the terminal frame.
                    // Admission failures and incomplete successes have no failed frame.
                    let has_scoped_failure = mobile_summary
                        && result["success"] != true
                        && result["generation"].is_u64();
                    if !has_scoped_failure && (!mobile_summary || origin_visible) {
                        show_refresh_feedback(ui, feedback, origin_visible);
                    }
                }
                return;
            }
            Completion::EnablePeriodic(result) => {
                self.enabling_periodic = false;
                self.feedback = match result {
                    Ok(Some((previous, revision))) => {
                        let mut draft = ui.get_subscription_draft();
                        if let Some(form) = self.form.as_mut() {
                            if draft.revision.parse::<u64>().ok() == Some(previous) {
                                draft.revision = revision.to_string().into();
                                form.saved.revision.clone_from(&draft.revision);
                                ui.set_subscription_draft(draft);
                            }
                        }
                        None
                    }
                    Ok(None) => None,
                    Err(()) => Some(("common", "saveFailed")),
                };
                return;
            }
            Completion::Delete(Err(_), _) => ("nodes", "deleteFail"),
            Completion::Edit(Err(_)) => ("common", "saveFailed"),
        });
    }

    fn model(
        &self,
        lang: Lang,
        draft: &SubscriptionDraft,
        creation: Option<&SubscriptionCreateSnapshot>,
    ) -> SubscriptionModel {
        let copy = |section, key| -> SharedString { words(lang, section, key).into() };
        let progress = creation.map_or_else(
            || {
                let progress = self
                    .refresh_progress
                    .as_ref()
                    .and_then(|events| *events.progress.lock().ok()?);
                match progress {
                    Some(RefreshProgress::Fetching) => copy("nodes", "subUpdatingFetching"),
                    Some(RefreshProgress::Reconciling) => copy("nodes", "subUpdatingReconciling"),
                    Some(RefreshProgress::Providers { done, total }) => {
                        words(lang, "nodes", "subUpdatingProviders")
                            .replace("{{done}}", &done.to_string())
                            .replace("{{total}}", &total.to_string())
                            .into()
                    }
                    None if self.request.is_some() && !self.enabling_periodic => {
                        copy("nodes", "subUpdating")
                    }
                    None => SharedString::default(),
                }
            },
            |snapshot| {
                if let Some(providers) = &snapshot.providers {
                    if snapshot.phase != SubscriptionCreatePhase::Committing {
                        return words(lang, "sub", "createTaskProviders")
                            .replace("{{done}}", &providers.done.to_string())
                            .replace("{{total}}", &providers.total.to_string())
                            .into();
                    }
                }
                let key = match snapshot.phase {
                    SubscriptionCreatePhase::Queued => "createTaskPhaseQueued",
                    SubscriptionCreatePhase::Fetching => "createTaskPhaseFetching",
                    SubscriptionCreatePhase::Parsing => "createTaskPhaseParsing",
                    _ => "createTaskPhaseCommitting",
                };
                copy("sub", key)
            },
        );
        let replacement_labels = self
            .form
            .as_ref()
            .map_or_else(ModelRc::default, |form| form.replacement_labels.clone());
        let delete_confirm = self
            .form
            .as_ref()
            .map_or_else(SharedString::default, |form| {
                words(lang, "nodes", "subDeleteConfirm")
                    .replace("{{name}}", form.saved.name.as_str())
                    .replace("{{count}}", &form.linked_count.to_string())
                    .into()
            });
        let interfaces = self.form.as_ref().map(|form| &form.interfaces);
        let (interface_index, interface_unavailable) = interfaces.map_or_else(
            || (-1, SharedString::default()),
            |picker| picker.selection(lang, &draft.bind_interface),
        );
        SubscriptionModel {
            rows: self.rows.clone(),
            replacement_labels,
            busy: self.request.is_some() || creation.is_some(),
            can_cancel: creation.is_some_and(|snapshot| {
                matches!(
                    snapshot.phase,
                    SubscriptionCreatePhase::Queued
                        | SubscriptionCreatePhase::Fetching
                        | SubscriptionCreatePhase::Parsing
                )
            }),
            requires_replacement: self.form.as_ref().is_some_and(|form| form.replaces_exit),
            entry: self
                .form
                .as_ref()
                .map_or(SubscriptionEntry::Standard, |form| form.entry),
            progress,
            feedback: self
                .feedback
                .map_or_else(SharedString::default, |(section, key)| copy(section, key)),
            heading: copy("nodes", "subMenuHeader"),
            update_settings: copy("nodes", "subInterval"),
            add: copy("sub", "addTitle"),
            edit: copy("sub", "editTitle"),
            close: copy("common", "close"),
            confirm: copy("common", "confirm"),
            save: copy("common", "save"),
            refresh: copy("common", "refresh"),
            remove: copy("nodes", "subDeleteTitle"),
            cancel_operation: copy("sub", "cancelCreate"),
            empty: copy("nodes", "emptySub"),
            name: copy("sub", "name"),
            url: copy("sub", "url"),
            user_agent: copy("sub", "ua"),
            user_agent_input: self
                .user_agent
                .as_ref()
                .map_or_else(SharedString::default, |ua| ua.value.clone()),
            user_agent_result: self
                .user_agent
                .as_ref()
                .map_or_else(SharedString::default, |ua| {
                    user_agent_text(lang, ua.report.as_ref())
                }),
            user_agent_retry: copy("common", "retry"),
            user_agent_unavailable: self.user_agent.as_ref().is_some_and(|ua| {
                ua.report
                    .as_ref()
                    .is_none_or(|report| report.source.is_none())
            }),
            preview_label: copy("sub", "previewBtn"),
            loading: copy("common", "loading"),
            preview_busy: self
                .preview
                .as_ref()
                .is_some_and(|preview| preview.result.is_none()),
            preview_generation: self
                .preview
                .as_ref()
                .map_or(-1, |preview| preview.draft.preview_generation),
            preview_result: self
                .preview
                .as_ref()
                .and_then(|preview| preview.result.as_ref())
                .map_or_else(SharedString::default, |result| preflight_text(lang, result)),
            preview_failed: self
                .preview
                .as_ref()
                .and_then(|preview| preview.result.as_ref())
                .is_some_and(|result| result["ok"] != true),
            bind_interface: copy("sub", "bindInterface"),
            interface_labels: interfaces
                .map_or_else(ModelRc::default, |picker| picker.labels.clone()),
            interface_values: interfaces
                .map_or_else(ModelRc::default, |picker| picker.values.clone()),
            interface_index,
            interface_unavailable,
            interface_loading: interfaces.is_some_and(|picker| picker.request.is_some()),
            interface_failure: if interfaces.is_some_and(|picker| picker.failed) {
                interface_text(lang, "interfaceListFailed").into()
            } else {
                SharedString::default()
            },
            auto_update: copy("sub", "autoUpdate"),
            automatic_update_notice: if draft.auto_update && self.catalog_revision.is_some() {
                match self.auto_update_interval {
                    None => copy("sub", "autoUpdateNoticeMasterOff"),
                    Some(0) => copy("sub", "autoUpdateNoticeStartup"),
                    Some(hours) => words(lang, "sub", "autoUpdateNoticeScheduled")
                        .replace("{{h}}", &hours.to_string())
                        .into(),
                }
            } else {
                SharedString::default()
            },
            via_proxy: copy("sub", "viaProxy"),
            proxy_override: self.proxy_override.is_some(),
            effective_via_proxy: self.proxy_override.unwrap_or(draft.via_proxy),
            proxy_notice: match self.proxy_override {
                Some(true) => copy("sub", "viaProxyOverrideProxy"),
                Some(false) => copy("sub", "viaProxyOverrideDirect"),
                None => SharedString::default(),
            },
            periodic_speed_test: copy("sub", "periodicSpeedTest"),
            periodic_global_off: self.catalog_revision.is_some()
                && draft.periodic_speed_test
                && !self.periodic_enabled,
            periodic_global_notice: copy("sub", "periodicGlobalOff"),
            periodic_global_enable: copy("sub", "periodicGlobalOn"),
            speed_test_interval: copy("sub", "speedTestInterval"),
            speed_test_interval_hint: words(lang, "sub", "speedTestIntervalRange")
                .replace(
                    "{{default}}",
                    &polaris_store::SPEED_TEST_INTERVAL_MINUTES_DEFAULT.to_string(),
                )
                .replace(
                    "{{min}}",
                    &polaris_store::SPEED_TEST_INTERVAL_MINUTES
                        .start()
                        .to_string(),
                )
                .replace(
                    "{{max}}",
                    &polaris_store::SPEED_TEST_INTERVAL_MINUTES.end().to_string(),
                )
                .into(),
            show_url: copy("common", "showSecret"),
            hide_url: copy("common", "hideSecret"),
            copy_url: copy("nodes", "subCopyUrl"),
            delete_confirm,
            confirm_discard: self.confirm_discard,
            discard_title: copy("sub", "discardTitle"),
            discard_message: copy("sub", "discardMsg"),
            discard: copy("sub", "discard"),
            keep_editing: copy("common", "cancel"),
            replacement: copy("nodes", "currentExit"),
        }
    }
}

fn subscription_view_visible(ui: &Dashboard) -> bool {
    ui.get_page() == ApplicationPage::Nodes
        && !ui.get_privacy_covered()
        && !ui.get_taildrop_open()
        && !ui.get_mesh_editor_open()
        && !ui.get_node_editor_model().open
        && ui.window().is_visible()
        && !ui.window().is_minimized()
}

fn show_refresh_feedback(
    ui: &Dashboard,
    feedback: Option<Result<SharedString, SharedString>>,
    visible: bool,
) {
    match feedback {
        Some(Ok(message)) if visible => ui.invoke_show_toast(message),
        Some(Err(message)) => ui.set_action_feedback(message),
        _ => {}
    }
}

fn refresh_feedback(
    lang: Lang,
    result: &Value,
    durable_pending: bool,
    apply_pending: bool,
) -> Option<Result<SharedString, SharedString>> {
    if result["superseded"] == true {
        return None;
    }
    if result["success"] != true {
        return Some(Err(format!(
            "{}\n{}",
            words(lang, "nodes", "subRefreshFail"),
            failure_detail(lang, result),
        )
        .into()));
    }
    let pending = if durable_pending || result["durabilityPending"] == true {
        Some(words(lang, "home", "pendingHotDurabilityPending"))
    } else if apply_pending || result["pendingApply"] == true {
        Some(words(lang, "home", "pendingBarConfigOnly"))
    } else {
        None
    };
    let partial = match result["partial"].as_bool() {
        Some(true) => Some(words(lang, "nodes", "subRefreshPartial")),
        Some(false) => None,
        None if pending.is_none() => Some(words(lang, "feedback", "followupIncomplete")),
        None => None,
    };
    match (partial, pending) {
        (Some(partial), Some(pending)) => return Some(Err(format!("{partial}\n{pending}").into())),
        (Some(message), None) | (None, Some(message)) => return Some(Err(message.into())),
        (None, None) => {}
    }
    let (section, key) = if result["unchanged"] == true {
        ("nodes", "subRefreshUnchanged")
    } else {
        ("nodes", "subRefreshOk")
    };
    let changed = ["addedServers", "updatedServers", "deletedServers"]
        .into_iter()
        .map(|key| result[key].as_u64().unwrap_or_default())
        .fold(0_u64, u64::saturating_add);
    Some(Ok(words(lang, section, key)
        .replace("{{count}}", &changed.to_string())
        .into()))
}

fn matches_preflight(submitted: &SubscriptionDraft, open: &SubscriptionDraft) -> bool {
    submitted.id == open.id
        && submitted.revision == open.revision
        && submitted.url == open.url
        && submitted.user_agent == open.user_agent
        && submitted.via_proxy == open.via_proxy
        && submitted.preview_generation == open.preview_generation
}

fn draft_changed(draft: &SubscriptionDraft, saved: &SubscriptionDraft) -> bool {
    draft.name != saved.name
        || draft.url != saved.url
        || draft.user_agent != saved.user_agent
        || draft.bind_interface != saved.bind_interface
        || draft.auto_update != saved.auto_update
        || draft.via_proxy != saved.via_proxy
        || draft.periodic_speed_test != saved.periodic_speed_test
        || draft.speed_test_interval != saved.speed_test_interval
}

pub(super) fn valid_subscription_url(url: &str) -> bool {
    reqwest::Url::parse(url)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
}

fn user_agent_text(lang: Lang, report: Option<&SubscriptionUserAgentInfo>) -> SharedString {
    let Some(report) = report else {
        return words(lang, "sub", "uaReadFailed").into();
    };
    let version = words(lang, "sub", "uaVersions")
        .replace("{{app}}", &report.app_version)
        .replace("{{core}}", &report.core_version);
    let default = words(lang, "sub", "uaDefault");
    let effective = match (report.source, report.effective_user_agent.as_deref()) {
        (Some(source), Some(value)) => {
            let key = match source {
                "subscription" => "uaEffectiveCustom",
                "global" => "uaEffectiveGlobal",
                _ => "uaEffectiveDefault",
            };
            format!("{} \u{2066}{value}\u{2069}", words(lang, "sub", key))
        }
        _ => words(lang, "sub", "uaEffectiveReadFailed").to_string(),
    };
    format!(
        "{effective}\n{version}\n{default} \u{2066}{}\u{2069}",
        report.default_user_agent
    )
    .into()
}

fn preflight_text(lang: Lang, receipt: &Value) -> SharedString {
    if receipt["ok"] == true {
        return words(lang, "sub", "previewOk")
            .replace(
                "{{n}}",
                &receipt["nodeCount"]
                    .as_u64()
                    .unwrap_or_default()
                    .to_string(),
            )
            .into();
    }
    format!(
        "{}\n{}",
        words(lang, "sub", "previewFail"),
        failure_detail(lang, receipt)
    )
    .into()
}

pub(super) fn failure_detail(lang: Lang, receipt: &Value) -> String {
    if receipt["code"] == subscription::REFRESH_BLOCKED_BY_LOCAL_DETOUR {
        return format!(
            "{} · {}",
            words(lang, "ts", "detour"),
            words(lang, "rules", "targetMissing"),
        );
    }
    let detail = match receipt["errorKind"].as_str() {
        Some("dns") => "dnsDetail",
        Some("timeout") => "timeoutDetail",
        Some("refused") => "refusedDetail",
        Some("http") => "httpDetail",
        Some("ssrf") => "ssrfDetail",
        Some("scheme") => "schemeDetail",
        Some("toolarge") => "toolargeDetail",
        Some("parse") => "parseDetail",
        Some("empty") => "emptyDetail",
        Some("parse_busy") => "parseBusyDetail",
        Some("parse_limit") => "parseLimitDetail",
        Some("invalid_encoding") => "invalidEncodingDetail",
        Some("operation_timeout") => "operationTimeoutDetail",
        _ => "unknownDetail",
    };
    let detail = super::locale_catalog(lang)["sub"]["preview"][detail]
        .as_str()
        .unwrap_or_default();
    detail.replace(
        "{{status}}",
        &receipt["httpStatus"]
            .as_u64()
            .map(|status| status.to_string())
            .unwrap_or_default(),
    )
}

fn rows<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    value[key].as_array().into_iter().flatten()
}

fn text(value: &Value, key: &str) -> SharedString {
    value[key].as_str().unwrap_or_default().into()
}

fn form_fields(
    draft: &SubscriptionDraft,
    saved: &SubscriptionDraft,
) -> Result<Map<String, Value>, &'static str> {
    let name = draft.name.trim();
    let url = draft.url.trim();
    if name.is_empty() {
        return Err("errName");
    }
    if !valid_subscription_url(url) {
        return Err("errUrl");
    }
    let subscription_new = draft.id.is_empty();
    let mut fields = Map::new();
    for (key, value, changed) in [
        ("name", json!(name), draft.name != saved.name),
        ("url", json!(url), draft.url != saved.url),
        (
            "autoUpdate",
            json!(draft.auto_update),
            draft.auto_update != saved.auto_update,
        ),
        (
            "updateViaProxy",
            json!(draft.via_proxy),
            draft.via_proxy != saved.via_proxy,
        ),
    ] {
        if subscription_new || changed {
            fields.insert(key.into(), value);
        }
    }
    if draft.periodic_speed_test != saved.periodic_speed_test {
        fields.insert("periodicSpeedTest".into(), json!(draft.periodic_speed_test));
    }
    for (key, value, changed) in [
        (
            "userAgent",
            draft.user_agent.trim(),
            draft.user_agent != saved.user_agent,
        ),
        (
            "proxyBindInterface",
            draft.bind_interface.trim(),
            draft.bind_interface != saved.bind_interface,
        ),
    ] {
        if changed {
            fields.insert(
                key.into(),
                if value.is_empty() {
                    Value::Null
                } else {
                    json!(value)
                },
            );
        }
    }
    if draft.periodic_speed_test && draft.speed_test_interval != saved.speed_test_interval {
        let interval = draft.speed_test_interval.trim();
        let value = if interval.is_empty() {
            Value::Null
        } else {
            let interval = interval
                .parse::<u64>()
                .ok()
                .filter(|minutes| polaris_store::SPEED_TEST_INTERVAL_MINUTES.contains(minutes))
                .ok_or("speedTestIntervalInvalid")?;
            json!(interval)
        };
        fields.insert("speedTestIntervalMinutes".into(), value);
    }
    Ok(fields)
}

async fn enable_global_periodic(
    state: &AppRuntime,
    events: &dyn SubscriptionEvents,
    draft_revision: u64,
) -> Result<Option<(u64, u64)>, ()> {
    let config = state.config();
    let Some((mut expected, previous)) = config.published_config() else {
        return Err(());
    };
    let changed = crate::commands::config::patch_runtime_app_preference(
        state,
        "periodicSpeedTestEnabled",
        Value::Bool(true),
    )
    .await;
    if !changed.success {
        return Err(());
    }
    events.config_changed();
    // Rebase only when the explicit application preference is the sole difference.
    // Any unrelated edit must still be rejected by the normal saved-revision fence.
    expected["periodicSpeedTestEnabled"] = Value::Bool(true);
    Ok(config.published_config().and_then(|(current, revision)| {
        (previous == draft_revision && current == expected).then_some((previous, revision))
    }))
}

fn start_create(
    owner: &Owner,
    ui: &Dashboard,
    executor: &Handle,
    events: Arc<dyn SubscriptionEvents>,
    operation_id: String,
    request: Value,
) -> crate::response::ApiResponse<SubscriptionCreateSnapshot> {
    subscription::start_native_subscription_create(
        owner.clone(),
        executor,
        events,
        Arc::new(CreationProgress(ui.as_weak())),
        operation_id,
        request,
    )
}

fn cancel_create(owner: &Owner, ui: &Dashboard, id: &str) {
    let _ =
        subscription::cancel_native_subscription_create(owner, id, &CreationProgress(ui.as_weak()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_feedback_distinguishes_superseded_failed_and_saved_work() {
        let lang = Lang::EnUS;
        let feedback = |result| refresh_feedback(lang, &result, false, false);
        assert!(feedback(json!({"success": true, "superseded": true, "partial": false})).is_none());
        let failed = json!({"success": false, "errorKind": "http", "httpStatus": 503});
        assert!(feedback(failed).unwrap().unwrap_err().contains("503"));
        assert_eq!(
            feedback(json!({"success": true, "partial": false, "pendingApply": true}))
                .unwrap()
                .unwrap_err(),
            words(lang, "home", "pendingBarConfigOnly"),
        );
        assert_eq!(
            feedback(json!({"success": true, "partial": false, "unchanged": true}))
                .unwrap()
                .unwrap(),
            words(lang, "nodes", "subRefreshUnchanged"),
        );
        assert_eq!(
            feedback(json!({"success": true, "partial": true}))
                .unwrap()
                .unwrap_err(),
            words(lang, "nodes", "subRefreshPartial"),
        );
        let message =
            feedback(json!({"success": true, "partial": true, "durabilityPending": true}))
                .unwrap()
                .unwrap_err();
        assert!(message.contains(words(lang, "nodes", "subRefreshPartial")));
        assert!(message.contains(words(lang, "home", "pendingHotDurabilityPending")));
        assert!(feedback(json!({"success": true})).unwrap().is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mobile_summary_refresh_feedback_stays_in_the_origin() {
        use polaris_slint_desktop_surface::ApplicationViewport;

        i_slint_backend_testing::init_no_event_loop();
        let ui = Dashboard::new().unwrap();
        let dir = crate::test_support::TestDir::new("subscription-summary-feedback-");
        let state = AppRuntime::new(dir.to_path_buf()).unwrap();
        state.config().load_full().unwrap();
        ui.set_page(ApplicationPage::Nodes);
        ui.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        ui.show().unwrap();
        let mut view = SubscriptionView::default();
        let mut complete = |result, from_summary| {
            view.complete(
                &ui,
                &state,
                Completion::Refresh {
                    result,
                    id: "origin".to_owned(),
                    from_summary,
                },
                Some(7),
            );
        };
        let admission_failed = json!({"success": false});
        ui.set_node_scope("sub:other".into());
        complete(admission_failed.clone(), true);
        assert!(ui.get_action_feedback().is_empty());

        ui.set_node_scope("sub:origin".into());
        complete(
            json!({"success": true, "generation": 6, "partial": true}),
            true,
        );
        assert!(ui.get_action_feedback().is_empty());
        complete(json!({"success": false, "generation": 7}), true);
        assert!(ui.get_action_feedback().is_empty());
        complete(admission_failed.clone(), true);
        assert!(!ui.get_action_feedback().is_empty());
        ui.set_action_feedback("".into());
        complete(json!({"success": true, "partial": true}), true);
        assert!(!ui.get_action_feedback().is_empty());

        ui.set_action_feedback("".into());
        ui.set_subscription_editor_open(true);
        complete(admission_failed.clone(), false);
        assert!(!ui.get_action_feedback().is_empty());

        ui.set_action_feedback("".into());
        ui.set_subscription_editor_open(false);
        ui.set_node_scope("sub:other".into());
        ui.set_viewport(ApplicationViewport::default());
        complete(admission_failed, true);
        assert!(!ui.get_action_feedback().is_empty());

        ui.set_action_feedback("".into());
        let saved_edit = || {
            Completion::Edit(Ok(NativeSubscriptionReceipt {
                revision: state.config().saved_revision(),
                runtime_apply: None,
                refresh: Some(json!({"success": false, "generation": 6})),
            }))
        };
        view.complete(&ui, &state, saved_edit(), Some(7));
        assert!(ui.get_action_feedback().is_empty());
        view.complete(&ui, &state, saved_edit(), Some(6));
        assert!(!ui.get_action_feedback().is_empty());
    }

    #[test]
    fn old_preflight_stays_invalid_after_reverting_an_input() {
        let saved = SubscriptionDraft {
            open: true,
            id: "subscription".into(),
            revision: "7".into(),
            url: "https://example.invalid/feed".into(),
            ..Default::default()
        };
        let reverted = SubscriptionDraft {
            preview_generation: 2,
            ..saved.clone()
        };
        assert_eq!(saved.url, reverted.url);
        assert!(!draft_changed(&reverted, &saved));
        assert!(!matches_preflight(&saved, &reverted));
    }

    #[test]
    fn periodic_interval_requires_supported_bounds_and_preserves_disabled_input() {
        let mut draft = SubscriptionDraft {
            open: true,
            id: "subscription".into(),
            name: "Fixture".into(),
            url: "https://example.invalid/feed".into(),
            periodic_speed_test: true,
            ..Default::default()
        };
        let saved = draft.clone();
        draft.speed_test_interval = (polaris_store::SPEED_TEST_INTERVAL_MINUTES.end() + 1)
            .to_string()
            .into();
        assert_eq!(form_fields(&draft, &saved), Err("speedTestIntervalInvalid"));
        draft.periodic_speed_test = false;
        assert!(!form_fields(&draft, &saved)
            .unwrap()
            .contains_key("speedTestIntervalMinutes"));
        draft.periodic_speed_test = true;
        let minimum = *polaris_store::SPEED_TEST_INTERVAL_MINUTES.start();
        draft.speed_test_interval = minimum.to_string().into();
        assert_eq!(
            form_fields(&draft, &saved).unwrap()["speedTestIntervalMinutes"],
            json!(minimum)
        );
    }

    #[test]
    fn interface_picker_preserves_unavailable_binds_without_offering_them() {
        let old = |name: &str, is_up| NetworkInterfaceInfo {
            name: name.into(),
            display_name: name.into(),
            is_up,
            addresses: Vec::new(),
        };
        let mut picker = InterfacePicker {
            entries: vec![old("wired-up", true), old("wireless-down", false)],
            ..Default::default()
        };
        let lang = Lang::EnUS;
        picker.refresh(lang);

        assert_eq!(picker.selection(lang, "").0, 0);
        assert_eq!(picker.selection(lang, "wired-up").0, 1);
        for saved in ["wireless-down", "other-device"] {
            let (index, note) = picker.selection(lang, saved);
            assert_eq!(index, -1);
            assert!(note.contains(saved));
            assert!(!picker.values.iter().any(|value| value.as_str() == saved));
        }

        picker.entries.clear();
        picker.language = None;
        picker.failed = true;
        picker.refresh(lang);
        assert_eq!(picker.selection(lang, "saved").1.as_str(), "saved");
    }
}
