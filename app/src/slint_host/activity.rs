//! Native Connections and Logs pages, backed by the same
//! runtime activity table and in-memory log ring as their current readers.

use std::time::{Duration, Instant};

mod close_state;
pub(crate) mod connection_display;
mod log_capture;
mod log_display;
mod rankings;
mod rule_targets;
#[cfg(desktop)]
use polaris_slint_desktop_surface::{
    ConnectionSubject, ConnectionSubjectAction, ConnectionSubjectCommand,
};
use rule_targets::{PickerSurface, RuleMutation, RulePicker, RuleTarget};

use polaris_config_engine::user_config::{rule::RuleType, rule_validate::validate_rule_value};
use polaris_slint_desktop_surface::{
    pages::ActivityIntent, ActivityOperation, ActivityPaging, ApplicationPage,
    ConnectionActivityScope, Dashboard, PageData, PageRow, PageStatus, RoutingConditionDraft,
    RoutingSection,
};
use polaris_stats_engine::{created_at_to_rfc3339, ConnectionEntry, StatsAggregator};
use slint::{Model, ModelRc, VecModel};

use crate::{
    commands::{
        config::{project_unlocked_ui_view, with_log_view_privacy},
        misc::ActivityLogExportKind,
    },
    i18n::{runtime_lang, Lang},
    logging::{ui_lease::LogPrivacyStamp, ui_read},
    runtime::{proxy::ProxyStatus, stats::relay::now_ms, AppRuntime},
    slint_host::words,
};

#[cfg(target_os = "android")]
use super::mobile_home::AndroidSystemObservation;
#[cfg(desktop)]
use crate::runtime::stats::DesktopActivityLease as ActivityLease;
#[cfg(mobile)]
use crate::runtime::stats::NativeMobileActivityLease as ActivityLease;

const ACTIVITY_INTERVAL: Duration = Duration::from_secs(1);
const PAGE_SIZE: usize = 20;
#[cfg(desktop)]
const LOG_PAGE_MAX: usize = 500;
const CONFIRM_WINDOW: Duration = Duration::from_millis(2600);

pub(crate) struct ActivityCopy<'a> {
    pub(crate) close: &'a str,
    pub(crate) no_connections: &'a str,
    pub(crate) no_closed: &'a str,
    pub(crate) no_match: &'a str,
    pub(crate) privacy_hidden: &'a str,
    pub(crate) no_logs: &'a str,
}

#[derive(Default)]
pub(crate) struct ActivityView {
    page: Option<ApplicationPage>,
    activity: Option<ActivityLease>,
    next_read: Option<Instant>,
    privacy: Option<LogPrivacyStamp>,
    visit: i32,
    core_generation: Option<u64>,
    #[cfg(target_os = "ios")]
    observed_epoch: Option<String>,
    scope: ConnectionActivityScope,
    scope_chosen: bool,
    top_limit: Option<usize>,
    query: String,
    paused: bool,
    frozen: Option<FrozenConnections>,
    rates: connection_display::ConnectionRates,
    close_generation: Option<u64>,
    closes: close_state::CloseState,
    close_ids: Vec<String>,
    listed_ids: Vec<String>,
    // A row menu also pins the original connection while its picker is open.
    details: Option<(String, Option<String>)>,
    detail_group: Option<ActivityRuleGroup>,
    detail_subjects: Vec<ActivityRuleSeed>,
    rule_picker: Option<RulePicker>,
    rule_query: String,
    home_rule_picker: Option<(u64, LogPrivacyStamp, RulePicker)>,
    exact_rule: Option<ActivityRuleGroup>,
    index: usize,
    pages: usize,
    sort: i32,
    descending: bool,
    capture: log_capture::LogCapture,
    log_query: String,
    log_level: Option<i32>,
    log_source: i32,
    #[cfg(desktop)]
    legacy_log: Option<crate::commands::misc::ActivityLegacyLog>,
    #[cfg(desktop)]
    legacy_log_job: Option<tokio::sync::oneshot::Receiver<()>>,
    log_display: log_display::LogDisplay,
    #[cfg(desktop)]
    log_page_size: usize,
    can_clear: bool,
    can_close_all: bool,
    confirmation: Option<(ActivityOperation, Instant)>,
}

pub(crate) enum ActivityWrite {
    ClearHistory(u64),
    ClearLogs,
    CaptureLevel {
        index: i32,
        stamp: crate::commands::config::CoreLogStamp,
    },
    #[cfg(desktop)]
    OpenLogDirectory,
    #[cfg(desktop)]
    LegacyLog {
        source: crate::commands::misc::ActivityLegacyLog,
        archive: bool,
        privacy: LogPrivacyStamp,
        finished: tokio::sync::oneshot::Sender<()>,
    },
    Export(ActivityLogExportKind),
    OpenRuleDraft(ActivityRuleSeed),
    ChangeRule(ConnectionRuleWrite),
    QuickRule(Box<HomeQuickRule>),
    Close {
        generation: u64,
        ids: Vec<String>,
        kind: CloseKind,
        complete: tokio::sync::oneshot::Sender<Vec<String>>,
    },
    CloseAll {
        generation: u64,
        privacy: LogPrivacyStamp,
        complete: tokio::sync::oneshot::Sender<()>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CloseKind {
    One,
    Filtered,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ActivityRuleGroup {
    Named(String),
    Direct,
    Blocked,
    ViaProxy,
    Unknown,
}

impl ActivityRuleGroup {
    pub(super) fn from_entry(entry: &ConnectionEntry) -> Self {
        if let Some(name) = entry
            .rule_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            return Self::Named(name.to_owned());
        }
        match entry
            .chains
            .first()
            .map(|tag| tag.trim().to_ascii_lowercase())
            .as_deref()
        {
            None | Some("") => Self::Unknown,
            Some("direct") => Self::Direct,
            Some("blocked" | "block" | "reject") => Self::Blocked,
            Some(_) => Self::ViaProxy,
        }
    }

    pub(super) fn key(&self) -> String {
        match self {
            Self::Named(name) => format!("named:{name}"),
            Self::Direct => "policy:direct".into(),
            Self::Blocked => "policy:blocked".into(),
            Self::ViaProxy => "policy:proxied".into(),
            Self::Unknown => "policy:unknown".into(),
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        match key {
            "policy:direct" => Some(Self::Direct),
            "policy:blocked" => Some(Self::Blocked),
            "policy:proxied" => Some(Self::ViaProxy),
            "policy:unknown" => Some(Self::Unknown),
            key => key
                .strip_prefix("named:")
                .filter(|name| !name.is_empty() && name.trim() == *name)
                .map(|name| Self::Named(name.into())),
        }
    }

    pub(super) fn label(&self, lang: Lang) -> String {
        match self {
            Self::Named(name) => name.clone(),
            Self::Direct => words(lang, "home", "ruleDirect").into(),
            Self::Blocked => words(lang, "home", "routingBlock").into(),
            Self::ViaProxy => words(lang, "home", "ruleProxy").into(),
            Self::Unknown => words(lang, "common", "unknown").into(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct ActivityRuleSeed {
    kind: RuleType,
    value: String,
    target: Option<RuleTarget>,
}

pub(crate) struct ConnectionRuleWrite {
    mutation: RuleMutation,
    generation: u64,
    privacy: LogPrivacyStamp,
}

impl ConnectionRuleWrite {
    pub(super) fn saved_message(&self, lang: Lang) -> &'static str {
        words(
            lang,
            "rules",
            if self.mutation.removal {
                "removeFromRuleDone"
            } else {
                "appendedBadge"
            },
        )
    }

    pub(super) async fn save(self, owner: &AppRuntime) -> super::routing::WriteResult {
        if owner.proxy().core_generation() != self.generation
            || !can_clear_history(owner)
            || with_log_view_privacy(|privacy| privacy) != Some(self.privacy)
        {
            return Err("RULE_CONFLICT");
        }
        super::routing::save_rule_conditions(
            owner,
            self.mutation.identity,
            self.mutation.staged_revision,
            self.mutation.value,
        )
        .await
    }
}

pub(crate) struct HomeQuickRule {
    pub(super) edit: polaris_slint_desktop_surface::pages::RoutingRuleEdit,
    generation: u64,
    privacy: LogPrivacyStamp,
}

impl HomeQuickRule {
    pub(super) fn is_current(&self, owner: &AppRuntime) -> bool {
        let status = owner.proxy().status();
        status.running
            && !status.starting
            && !status.lifecycle_busy
            && status.main_generation == self.generation
            && with_log_view_privacy(|privacy| privacy) == Some(self.privacy)
    }

    pub(super) fn saved_message(&self, lang: Lang) -> String {
        let action_key = if self.edit.effect == "direct" {
            "ruleDirect"
        } else {
            "ruleProxy"
        };
        let value = self
            .edit
            .conditions
            .first()
            .map_or("", |(_, value)| value.as_str());
        words(lang, "home", "ruleAdded")
            .replace("{{action}}", words(lang, "home", action_key))
            .replace("{{value}}", value)
    }

    pub(super) fn open_draft(
        &self,
        ui: &Dashboard,
        owner: &AppRuntime,
    ) -> Result<(), &'static str> {
        use crate::commands::config::config_version;
        let Some((config, revision)) = owner.config().published_config() else {
            return Err("RULE_CONFLICT");
        };
        if !self.is_current(owner)
            || !can_begin_rule(ui, owner)
            || revision != self.edit.identity.saved_revision
            || config_version(&config) != self.edit.identity.saved_version
        {
            return Err("RULE_CONFLICT");
        }
        super::routing::begin_rule_edit(ui, owner, RoutingSection::Traffic, "")?;
        let mut draft = ui.get_routing_rule_draft();
        let fill = || {
            let (kind, values) = self.edit.conditions.first()?;
            let kind = draft
                .condition_types
                .ids
                .iter()
                .position(|id| id == kind.as_str())?;
            let target = draft
                .effects
                .ids
                .iter()
                .position(|id| id == self.edit.effect.as_str())?;
            Some((kind as i32, values, target as i32))
        };
        let Some((kind, values, target)) = fill() else {
            ui.set_routing_rule_draft(Default::default());
            return Err("RULE_INVALID");
        };
        draft.name = self.edit.name.as_str().into();
        draft.target = target;
        draft.conditions = ModelRc::new(VecModel::from(vec![RoutingConditionDraft {
            kind,
            values: values.as_str().into(),
            retained_type: Default::default(),
        }]));
        ui.set_routing_rule_draft(draft);
        ui.set_routing_section(RoutingSection::Traffic);
        ui.set_page(ApplicationPage::Routing);
        Ok(())
    }
}

impl ActivityView {
    pub(crate) fn apply_intent(
        &mut self,
        ui: &Dashboard,
        owner: &AppRuntime,
        intent: ActivityIntent,
    ) -> Result<Option<ActivityWrite>, String> {
        if let ActivityIntent::SearchRule(search) = intent {
            if self.page == Some(ApplicationPage::Connections)
                && !ui.get_privacy_covered()
                && self.privacy.is_some()
                && with_log_view_privacy(|stamp| stamp) == self.privacy
            {
                if let Some(picker) = &self.rule_picker {
                    let query = search.trim().to_lowercase();
                    if query != self.rule_query {
                        self.rule_query = query;
                        let data = picker.page(runtime_lang(Some(owner)), &self.rule_query);
                        if let Some(data) = reconcile_page(ui.get_connection_details(), data) {
                            ui.set_connection_details(data);
                        }
                    }
                }
            }
            return Ok(None);
        }
        self.next_read = None;
        if !matches!(intent, ActivityIntent::Operation(_)) {
            self.confirmation = None;
        }
        match intent {
            ActivityIntent::Page(direction) => {
                let previous = self.index;
                let step = direction.clamp(-1, 1) as isize;
                // Desktop log snapshots store newest first, but the pager
                // follows reading order, with the newest records on the last page.
                let step = if self.desktop_log_pager() {
                    -step
                } else {
                    step
                };
                self.index = self
                    .index
                    .saturating_add_signed(step)
                    .min(self.pages.saturating_sub(1));
                if self.page == Some(ApplicationPage::Logs)
                    && previous != self.index
                    && self.log_display.paused_at().is_none()
                {
                    self.log_display.follow(false);
                }
                self.reset_details();
                self.invalidate_close();
            }
            ActivityIntent::TopLimit(limit)
                if self.page == Some(ApplicationPage::Connections)
                    && self.scope == ConnectionActivityScope::Top
                    && matches!(limit, 5 | 10 | 15) =>
            {
                self.top_limit = Some(limit as usize);
            }
            ActivityIntent::Sort(index) if (0..=10).contains(&index) => {
                self.sort = index;
                self.descending = false;
                self.rewind();
                ui.set_connection_activity_sort(index);
                ui.set_connection_activity_descending(false);
            }
            ActivityIntent::ReverseSort => {
                self.descending = !self.descending;
                self.rewind();
                ui.set_connection_activity_descending(self.descending);
            }
            ActivityIntent::Inspect(id)
                if self.page == Some(ApplicationPage::Connections)
                    && self.listed_ids.contains(&id) =>
            {
                self.reset_details();
                self.details = Some((id, None));
            }
            #[cfg(mobile)]
            ActivityIntent::RowSubject { .. } => return Ok(None),
            #[cfg(desktop)]
            ActivityIntent::RowSubject {
                id,
                stamp,
                kind,
                value,
                action,
            } => {
                let Some(subject) = self
                    .row_seeds(ui, owner, &id, &stamp)
                    .into_iter()
                    .find(|subject| subject.kind.as_id() == kind && subject.value == value)
                else {
                    return Ok(None);
                };
                match action {
                    ConnectionSubjectAction::Copy => {
                        if ui.get_activity_clipboard_enabled() {
                            self.copy_subject(ui, owner, &subject.value);
                        }
                    }
                    _ if !can_begin_rule(ui, owner) => return Ok(None),
                    ConnectionSubjectAction::Create => {
                        return Ok(Some(ActivityWrite::OpenRuleDraft(subject)));
                    }
                    ConnectionSubjectAction::Append | ConnectionSubjectAction::Remove => {
                        let surface = if action == ConnectionSubjectAction::Remove {
                            PickerSurface::Remove
                        } else {
                            PickerSurface::Append
                        };
                        let picker = RulePicker::open_activity(owner, subject, surface)
                            .ok_or_else(|| {
                                words(runtime_lang(Some(owner)), "rules", "editConflict").to_owned()
                            })?;
                        self.reset_details();
                        self.details = Some((id, Some(stamp)));
                        self.rule_picker = Some(picker);
                    }
                }
            }
            ActivityIntent::DismissDetails => {
                if self.rule_picker.is_some() && ui.get_routing_edit_busy() {
                    return Ok(None);
                }
                if self.rule_picker.take().is_none() || matches!(&self.details, Some((_, Some(_))))
                {
                    self.reset_details();
                }
                self.rule_query.clear();
            }
            ActivityIntent::CopySubject(kind)
                if self.page == Some(ApplicationPage::Connections)
                    && self.details.is_some()
                    && self.rule_picker.is_none()
                    && ui.get_activity_clipboard_enabled()
                    && ui.get_activity_paging().can_copy_subject =>
            {
                let copied = project_unlocked_ui_view(|| {
                    Ok::<_, String>(
                        self.detail_subjects
                            .iter()
                            .find(|subject| subject.kind.as_id() == kind)
                            .map(|subject| subject.value.clone()),
                    )
                })?;
                if let Some(value) = copied {
                    self.copy_subject(ui, owner, &value);
                }
            }
            ActivityIntent::CreateRule(selected)
                if self.page == Some(ApplicationPage::Connections)
                    && self.details.is_some()
                    && self.core_generation == Some(owner.proxy().core_generation())
                    && can_begin_rule(ui, owner)
                    && !ui.get_privacy_covered() =>
            {
                if let Some(picker) = &self.rule_picker {
                    if !picker.is_current(owner) || !picker.has_subject(&self.detail_subjects) {
                        return Err(
                            words(runtime_lang(Some(owner)), "rules", "editConflict").into()
                        );
                    }
                    let Some(seed) = picker.choose(&selected) else {
                        return Err(
                            words(runtime_lang(Some(owner)), "rules", "editConflict").into()
                        );
                    };
                    let mutation = picker.mutation(owner, &seed).map_err(|code| {
                        words(
                            runtime_lang(Some(owner)),
                            "rules",
                            if code == "RULE_CONFLICT" {
                                "editConflict"
                            } else {
                                "errInvalidRule"
                            },
                        )
                        .to_owned()
                    })?;
                    if let Some(mutation) = mutation {
                        let (Some(generation), Some(privacy)) =
                            (self.core_generation, self.privacy)
                        else {
                            return Ok(None);
                        };
                        return Ok(Some(ActivityWrite::ChangeRule(ConnectionRuleWrite {
                            mutation,
                            generation,
                            privacy,
                        })));
                    }
                    return Ok(Some(ActivityWrite::OpenRuleDraft(seed)));
                }
                if let Some(subject) = self
                    .detail_subjects
                    .iter()
                    .find(|subject| subject.kind.as_id() == selected)
                {
                    self.rule_query.clear();
                    self.rule_picker =
                        RulePicker::open_activity(owner, subject.clone(), PickerSurface::Activity);
                    if self.rule_picker.is_none() {
                        return Err(
                            words(runtime_lang(Some(owner)), "rules", "editConflict").into()
                        );
                    }
                }
            }
            ActivityIntent::Operation(ActivityOperation::FilterRule)
                if self.page == Some(ApplicationPage::Connections)
                    && self.scope == ConnectionActivityScope::Active
                    && self.details.is_some()
                    && !ui.get_privacy_covered() =>
            {
                if let Some(group) = self.detail_group.clone() {
                    self.set_exact_rule(Some(group));
                }
            }
            ActivityIntent::Operation(ActivityOperation::ClearRuleFilter)
                if self.page == Some(ApplicationPage::Connections) =>
            {
                self.set_exact_rule(None);
            }
            ActivityIntent::InspectHomeHost(host) => {
                self.home_rule_picker = None;
                ui.set_home_rule_plan(PageData::default());
                if let Some((generation, privacy)) = home_host_rule_context(ui, owner) {
                    if !has_observed_home_subject(ui, &host) {
                        return Ok(None);
                    }
                    if let Some(seed) = observed_host_rule_seed(&host) {
                        let picker = project_unlocked_ui_view(|| {
                            Ok::<_, String>(RulePicker::open(owner, seed))
                        })?;
                        if let Some(picker) = picker {
                            ui.set_home_rule_plan(picker.home_page(runtime_lang(Some(owner))));
                            self.home_rule_picker = Some((generation, privacy, picker));
                        }
                    }
                }
            }
            ActivityIntent::ChooseHomeRule(id) => {
                if let Some((generation, privacy, picker)) = self.home_rule_picker.as_ref() {
                    if home_host_rule_context(ui, owner) == Some((*generation, *privacy))
                        && ui
                            .get_home_rule_plan()
                            .rows
                            .iter()
                            .any(|row| row.id.as_str() == id)
                    {
                        if let Some(edit) = picker.quick_edit(&id, runtime_lang(Some(owner))) {
                            let write = HomeQuickRule {
                                edit,
                                generation: *generation,
                                privacy: *privacy,
                            };
                            if !write.is_current(owner) {
                                return Err(words(
                                    runtime_lang(Some(owner)),
                                    "home",
                                    "ruleAddFail",
                                )
                                .into());
                            }
                            return Ok(Some(ActivityWrite::QuickRule(Box::new(write))));
                        }
                        return Ok(picker.choose(&id).map(ActivityWrite::OpenRuleDraft));
                    }
                }
            }
            ActivityIntent::DismissHomeRule => {
                self.home_rule_picker = None;
                ui.set_home_rule_plan(PageData::default());
            }
            ActivityIntent::LogSearch(search) => self.set_log_search(&search),
            ActivityIntent::Operation(ActivityOperation::CancelLogClear) => self.cancel_log_clear(),
            ActivityIntent::Operation(ActivityOperation::CancelConnectionAction)
                if self.page == Some(ApplicationPage::Connections) =>
            {
                self.confirmation = None;
            }
            ActivityIntent::LogFilter(level, source)
                if (0..=4).contains(&level) && (0..=2).contains(&source) =>
            {
                // A source change carries the level from the last rendered snapshot.
                if source != self.log_source {
                    self.log_source = source;
                    self.log_display.criteria_changed();
                } else if !crate::logging::session_diagnostic_enabled()
                    && level != ui.get_activity_log_level()
                {
                    self.log_level = Some(level);
                    self.log_display.criteria_changed();
                    ui.set_activity_log_level(level);
                }
                self.rewind();
                ui.set_activity_log_source(source);
            }
            ActivityIntent::CaptureLogLevel(index)
                if self.page == Some(ApplicationPage::Logs)
                    && ui.get_activity_paging().capture.enabled
                    && log_capture::level(index).is_some()
                    && project_unlocked_ui_view(|| Ok::<_, ()>(Some(()))).ok()
                        == Some(Some(())) =>
            {
                return Ok(self
                    .capture
                    .settings_stamp()
                    .map(|stamp| ActivityWrite::CaptureLevel { index, stamp }));
            }
            ActivityIntent::Operation(ActivityOperation::ToggleLogRedaction)
                if self.page == Some(ApplicationPage::Logs)
                    && ui.get_activity_paging().log_controls_available
                    && !ui.get_privacy_covered() =>
            {
                let unlocked = project_unlocked_ui_view(|| {
                    Ok::<_, String>(with_log_view_privacy(|stamp| stamp))
                })?;
                if unlocked.is_some() && unlocked == self.privacy {
                    owner
                        .view_preferences
                        .set_redact_logs(!ui.get_activity_paging().log_redacted)?;
                    self.log_display.criteria_changed();
                    self.rewind();
                    ui.set_logs(PageData::default());
                }
            }
            ActivityIntent::Operation(ActivityOperation::ToggleDiagnostic)
                if self.page == Some(ApplicationPage::Logs)
                    && ui.get_activity_paging().log_controls_available =>
            {
                let lang = runtime_lang(Some(owner));
                if let Some(enabled) = project_unlocked_ui_view(|| {
                    Ok::<_, String>(Some(crate::logging::set_session_diagnostic(
                        !crate::logging::session_diagnostic_enabled(),
                    )))
                })? {
                    let key = if enabled {
                        "diagnosticEnabled"
                    } else {
                        "diagnosticDisabled"
                    };
                    ui.set_action_feedback(words(lang, "logs", key).into());
                }
            }
            #[cfg(desktop)]
            ActivityIntent::Operation(ActivityOperation::OpenLogDirectory)
                if self.page == Some(ApplicationPage::Logs)
                    && ui.get_activity_paging().log_controls_available =>
            {
                return Ok(Some(ActivityWrite::OpenLogDirectory));
            }
            #[cfg(desktop)]
            ActivityIntent::Operation(
                command
                @ (ActivityOperation::ArchiveLegacyLog | ActivityOperation::DeleteLegacyLog),
            ) if self.page == Some(ApplicationPage::Logs)
                && self.legacy_log_job.is_none()
                && ui.get_activity_paging().archive.available =>
            {
                let source = self.legacy_log.clone();
                let current = project_unlocked_ui_view(|| {
                    Ok::<_, String>(with_log_view_privacy(|stamp| {
                        (stamp, crate::commands::misc::ActivityLegacyLog::read(owner))
                    }))
                })?;
                if let (Some(source), Some((privacy, Some(current)))) = (source, current) {
                    let archive = command == ActivityOperation::ArchiveLegacyLog;
                    if source == current && (archive || self.confirms(command)) {
                        self.confirmation = None;
                        let (finished, pending) = tokio::sync::oneshot::channel();
                        self.legacy_log_job = Some(pending);
                        return Ok(Some(ActivityWrite::LegacyLog {
                            source,
                            archive,
                            privacy,
                            finished,
                        }));
                    }
                }
            }
            ActivityIntent::Operation(ActivityOperation::PauseLogFollow)
                if self.page == Some(ApplicationPage::Logs)
                    && self.log_display.paused_at().is_none() =>
            {
                self.log_display.follow(false);
            }
            ActivityIntent::Operation(ActivityOperation::ToggleLogFollow)
                if self.page == Some(ApplicationPage::Logs) =>
            {
                self.log_display
                    .follow(self.log_display.paused_at().is_some());
                if self.log_display.paused_at().is_none() {
                    self.rewind();
                }
            }
            ActivityIntent::Operation(ActivityOperation::RetryLogs)
                if self.page == Some(ApplicationPage::Logs) =>
            {
                // The dispatcher's next refresh retries the read with the same criteria.
            }
            ActivityIntent::Operation(
                kind @ (ActivityOperation::ExportLogs | ActivityOperation::ExportDiagnostic),
            ) if self.page == Some(ApplicationPage::Logs) && ui.get_activity_export_enabled() => {
                return Ok(Some(ActivityWrite::Export(match kind {
                    ActivityOperation::ExportLogs => ActivityLogExportKind::Logs,
                    _ => ActivityLogExportKind::Diagnostic,
                })));
            }
            ActivityIntent::Operation(ActivityOperation::CopyLogs)
                if self.page == Some(ApplicationPage::Logs) =>
            {
                if ui.get_activity_clipboard_enabled() {
                    let lang = runtime_lang(Some(owner));
                    match self.copy_logs(owner) {
                        Ok(true) => ui.invoke_show_toast(words(lang, "logs", "copyDone").into()),
                        Ok(false) => return Ok(None),
                        Err(_) => {
                            ui.set_action_feedback(words(lang, "connections", "copyFailed").into());
                        }
                    }
                }
            }
            ActivityIntent::Operation(
                command @ (ActivityOperation::CloseFiltered | ActivityOperation::CloseAll),
            ) => {
                if self.page == Some(ApplicationPage::Connections)
                    && self.scope == ConnectionActivityScope::Active
                    && self.close_generation.is_some()
                    && (command != ActivityOperation::CloseFiltered || self.has_filter())
                    && self.confirms(command)
                {
                    return self.batch_close(owner, command == ActivityOperation::CloseFiltered);
                }
            }
            ActivityIntent::Operation(command) => {
                let expected = match (self.page, self.scope, command) {
                    (Some(ApplicationPage::Logs), _, ActivityOperation::ClearLogs) => {
                        Some(ActivityWrite::ClearLogs)
                    }
                    (
                        Some(ApplicationPage::Connections),
                        ConnectionActivityScope::Ended,
                        ActivityOperation::ClearHistory,
                    ) if can_clear_history(owner) => {
                        Some(ActivityWrite::ClearHistory(owner.proxy().core_generation()))
                    }
                    _ => None,
                };
                if self.can_clear && expected.is_some() && self.confirms(command) {
                    self.rewind();
                    return Ok(expected);
                }
            }
            _ => {}
        }
        Ok(None)
    }

    fn confirms(&mut self, command: ActivityOperation) -> bool {
        let now = Instant::now();
        if self
            .confirmation
            .take()
            .is_some_and(|(previous, deadline)| previous == command && now < deadline)
        {
            return true;
        }
        self.confirmation = Some((command, now + CONFIRM_WINDOW));
        false
    }

    fn batch_close(
        &mut self,
        owner: &AppRuntime,
        filtered: bool,
    ) -> Result<Option<ActivityWrite>, String> {
        let generation = owner.proxy().core_generation();
        if self.close_generation != Some(generation)
            || connection_close_generation(owner, &owner.proxy().status()) != Some(generation)
        {
            return Ok(None);
        }
        if !filtered {
            let privacy =
                project_unlocked_ui_view(|| Ok::<_, String>(with_log_view_privacy(|stamp| stamp)))?;
            return Ok(privacy.and_then(|privacy| self.closes.begin_all(generation, privacy)));
        }
        let ids = project_unlocked_ui_view(|| {
            let matching =
                |entry: &ConnectionEntry| !entry.id.is_empty() && self.matches_filter(entry);
            if self.paused {
                return Ok(self.frozen.as_ref().and_then(|frozen| {
                    (frozen.close_generation == Some(generation)).then(|| {
                        frozen
                            .entries
                            .iter()
                            .filter(|entry| matching(entry))
                            .map(|entry| entry.id.clone())
                            .collect()
                    })
                }));
            }
            project_active(owner, generation, |table| {
                table
                    .active_entries()
                    .filter(|entry| matching(entry))
                    .map(|entry| entry.id.clone())
                    .collect()
            })
        })?;
        Ok(ids.and_then(|ids| self.closes.begin(generation, ids, CloseKind::Filtered)))
    }

    fn copy_subject(&self, ui: &Dashboard, owner: &AppRuntime, value: &str) {
        if self.privacy.is_none() || self.privacy != crate::commands::config::unlocked_ui_stamp() {
            return;
        }
        let lang = runtime_lang(Some(owner));
        if super::write_clipboard(value).is_ok() {
            ui.invoke_show_toast(words(lang, "connections", "copied").into());
        } else {
            ui.set_action_feedback(words(lang, "connections", "copyFailed").into());
        }
    }

    fn row_stamp(&self, entry: &ConnectionEntry, closed_at: Option<i64>) -> String {
        let Some(generation) = self.core_generation else {
            return String::new();
        };
        let visit = self.visit;
        // The row already carries the connection ID separately.
        let start = entry.start.as_deref().unwrap_or_default();
        match (closed_at, &self.frozen) {
            (Some(end), _) => format!("{visit}:{generation}:ended:{end}:{start}"),
            (None, Some(snapshot)) => format!(
                "{visit}:{generation}:paused:{}:{start}",
                snapshot.observed_ms
            ),
            (None, None) => format!("{visit}:{generation}:active:{start}"),
        }
    }

    // Resolve both menu opening and activation against the same source as the table.
    // The displayed host, endpoint and process label are not rule values.
    #[cfg(desktop)]
    fn row_seeds(
        &self,
        ui: &Dashboard,
        owner: &AppRuntime,
        id: &str,
        stamp: &str,
    ) -> Vec<ActivityRuleSeed> {
        let status = owner.proxy().status();
        if id.is_empty()
            || stamp.is_empty()
            || self.page != Some(ApplicationPage::Connections)
            || ui.get_page() != ApplicationPage::Connections
            || !ui.get_connection_activity_enabled()
            || ui.get_viewport().mobile
            || ui.get_connection_activity_scope() != self.scope
            || self.details.is_some()
            || ui.get_privacy_covered()
            || !ui
                .get_connection_table_rows()
                .iter()
                .any(|row| row.id.as_str() == id && row.stamp.as_str() == stamp)
            || !same_activity_generation(self.core_generation, self.privacy, &status)
        {
            return Vec::new();
        }
        let extract = |entry: &ConnectionEntry, end| {
            (entry.id == id && self.row_stamp(entry, end) == stamp && self.matches_filter(entry))
                .then(|| rule_subjects(entry, true))
        };
        let read = project_unlocked_ui_view(|| match self.scope {
            ConnectionActivityScope::Ended => owner.stats().project_desktop_closed(|history| {
                history
                    .iter()
                    .find_map(|row| extract(&row.entry, Some(row.closed_at)))
            }),
            ConnectionActivityScope::Active if !self.closes.excludes(id) => {
                if self.paused {
                    return Ok(self.frozen.as_ref().and_then(|snapshot| {
                        snapshot
                            .entries
                            .iter()
                            .find_map(|entry| extract(entry, None))
                    }));
                }
                project_active(owner, status.main_generation, |table| {
                    table.entry(id).and_then(|entry| extract(entry, None))
                })
                .map(Option::flatten)
            }
            _ => Ok(None),
        });
        if !same_activity_generation(self.core_generation, self.privacy, &owner.proxy().status()) {
            return Vec::new();
        }
        read.ok().flatten().unwrap_or_default()
    }

    #[cfg(desktop)]
    pub(super) fn row_subjects(
        &self,
        ui: &Dashboard,
        owner: &AppRuntime,
        id: &str,
        stamp: &str,
    ) -> ModelRc<ConnectionSubject> {
        let edit = can_begin_rule(ui, owner);
        let copy = ui.get_activity_clipboard_enabled();
        if !edit && !copy {
            return ModelRc::default();
        }
        let lang = runtime_lang(Some(owner));
        let labels = &super::locale_catalog(lang)["connections"]["ruleSubjects"];
        let subjects = self.row_seeds(ui, owner, id, stamp);
        let removable = if edit {
            rule_targets::removable_subjects(owner, &subjects)
        } else {
            Vec::new()
        };
        let rows = subjects
            .into_iter()
            .filter_map(|subject| {
                use ConnectionSubjectAction::{Append, Copy, Create, Remove};
                let label = match subject.kind {
                    RuleType::Domain => "domain",
                    RuleType::IpCidr => "ip",
                    RuleType::ProcessName => "process",
                    _ => return None,
                };
                let title = labels[label].as_str()?;
                let mut commands = Vec::new();
                if copy {
                    commands.push(ConnectionSubjectCommand {
                        label: words(lang, "connections", "copySubject")
                            .replace("{{type}}", title)
                            .into(),
                        action: Copy,
                    });
                }
                if edit {
                    let mut add = |action, key| {
                        commands.push(ConnectionSubjectCommand {
                            label: words(lang, "rules", key).into(),
                            action,
                        })
                    };
                    if removable.contains(&subject.kind) {
                        add(Append, "addExisting");
                        add(Create, "addNew");
                        add(Remove, "removeFromRule");
                    } else {
                        add(Create, "addNew");
                        add(Append, "addExisting");
                    }
                }
                Some(ConnectionSubject {
                    id: subject.kind.as_id().into(),
                    title: title.into(),
                    value: subject.value.into(),
                    commands: ModelRc::new(VecModel::from(commands)),
                })
            })
            .collect::<Vec<_>>();
        ModelRc::new(VecModel::from(rows))
    }

    fn reset_details(&mut self) {
        self.details = None;
        self.detail_group = None;
        self.detail_subjects.clear();
        self.rule_picker = None;
        self.rule_query.clear();
    }

    fn rewind(&mut self) {
        self.index = 0;
        self.reset_details();
        self.confirmation = None;
        self.next_read = None;
        self.invalidate_close();
    }

    fn set_exact_rule(&mut self, group: Option<ActivityRuleGroup>) {
        if self.exact_rule != group {
            self.exact_rule = group;
            self.rewind();
        }
    }

    pub(crate) fn filter_home_rule(&mut self, ui: &Dashboard, key: &str) -> bool {
        if !ui
            .get_home_details()
            .rule_hits
            .rows
            .iter()
            .any(|row| row.id.as_str() == key)
            || project_unlocked_ui_view(|| Ok::<_, ()>(Some(()))).ok() != Some(Some(()))
        {
            return false;
        }
        let Some(group) = ActivityRuleGroup::from_key(key) else {
            return false;
        };
        self.set_scope(ConnectionActivityScope::Active);
        ui.set_connection_activity_scope(ConnectionActivityScope::Active);
        self.set_exact_rule(Some(group));
        true
    }

    fn has_filter(&self) -> bool {
        !self.query.is_empty() || self.exact_rule.is_some()
    }

    fn matches_filter(&self, entry: &ConnectionEntry) -> bool {
        self.exact_rule
            .as_ref()
            .is_none_or(|group| group == &ActivityRuleGroup::from_entry(entry))
            && (self.query.is_empty() || connection_display::matches(entry, &self.query))
    }

    pub(crate) fn set_scope(&mut self, scope: ConnectionActivityScope) {
        self.scope_chosen = true;
        if self.scope != scope {
            self.scope = scope;
            self.exact_rule = None;
            // Speed is a delta for the live connection, not for a tab. Keep the
            // counters across tab switches, but never sample across a pause.
            if self.paused {
                self.rates = Default::default();
            }
            // Desktop keeps the user's pause choice, never the previous tab's rows.
            if cfg!(mobile) {
                self.paused = false;
            }
            self.frozen = None;
            self.listed_ids.clear();
            self.sort = 0;
            self.descending = false;
            self.rewind();
        }
    }

    fn cancel_log_clear(&mut self) {
        if matches!(self.confirmation, Some((ActivityOperation::ClearLogs, _))) {
            self.confirmation = None;
            self.next_read = None;
        }
    }

    pub(super) fn set_log_search(&mut self, search: &str) {
        self.cancel_log_clear();
        let query = search.trim().to_lowercase();
        if self.log_query != query {
            self.log_query = query;
            self.log_display.criteria_changed();
            if self.page == Some(ApplicationPage::Logs) {
                self.rewind();
            }
        }
    }

    pub(crate) fn set_search(&mut self, search: &str) {
        let query = search.trim().to_lowercase();
        if self.query != query {
            self.query = query;
            self.rewind();
        }
    }

    pub(crate) fn set_paused(&mut self, paused: bool, owner: &AppRuntime) -> bool {
        if self.paused == paused {
            return self.paused;
        }
        if !paused {
            self.paused = false;
            self.frozen = None;
            self.rates = Default::default();
            self.next_read = None;
            self.invalidate_close();
            return false;
        }
        if self.page != Some(ApplicationPage::Connections)
            || self.scope != ConnectionActivityScope::Active
        {
            return false;
        }
        let status = owner.proxy().status();
        if !same_activity_generation(self.core_generation, self.privacy, &status) {
            return false;
        }
        let read = project_unlocked_ui_view(|| {
            project_active(owner, status.main_generation, StatsAggregator::entries)
        });
        let Ok(Some(entries)) = read else {
            // Keep the lease and its Loading state until the owner confirms
            // an active table. A pause is not proof of a zero-row snapshot.
            return false;
        };
        let current = owner.proxy().status();
        if !same_activity_generation(self.core_generation, self.privacy, &current) {
            return false;
        }
        #[cfg(target_os = "ios")]
        if self.observed_epoch != observed_epoch(owner, current.main_generation) {
            return false;
        }
        self.frozen = Some(FrozenConnections {
            close_generation: connection_close_generation(owner, &current),
            entries,
            observed_ms: now_ms(),
        });
        self.paused = true;
        self.next_read = None;
        self.invalidate_close();
        self.activity.take();
        true
    }

    pub(super) fn park_reads(&mut self) {
        self.activity.take();
        // A pre-stop log-level query must neither publish nor delay a fresh read.
        self.capture = Default::default();
        self.next_read = None;
        self.confirmation = None;
        self.invalidate_close();
    }

    fn invalidate_close(&mut self) {
        self.can_close_all = false;
        self.close_generation = None;
        self.close_ids.clear();
    }

    fn invalidate_connection_session(&mut self) {
        self.next_read = None;
        self.closes = Default::default();
        self.paused = false;
        self.frozen = None;
        self.rates = Default::default();
        self.listed_ids.clear();
        self.confirmation = None;
        self.reset_details();
        self.invalidate_close();
    }

    /// Call from the existing primary-window tick and its visibility/page
    /// transitions. The window owns this view and revokes it on destruction.
    pub(crate) fn refresh(
        &mut self,
        ui: &Dashboard,
        host: &super::view::Owner,
        executor: &tokio::runtime::Handle,
        page: ApplicationPage,
        visible: bool,
        copy: ActivityCopy<'_>,
        #[cfg(target_os = "android")] android_system: Option<AndroidSystemObservation>,
    ) {
        let owner = &*super::view::runtime(host);
        let privacy = with_log_view_privacy(|stamp| stamp);
        let active_page = match page {
            ApplicationPage::Connections | ApplicationPage::Logs if visible => Some(page),
            _ => None,
        };
        if active_page != self.page {
            self.visit = self.visit.wrapping_add(1);
            self.closes = Default::default();
            match self.page.take() {
                Some(ApplicationPage::Connections) => {
                    ui.set_connections(PageData::default());
                    ui.set_connection_table_rows(ModelRc::default());
                    ui.set_activity_rankings(Default::default());
                    self.exact_rule = None;
                }
                Some(ApplicationPage::Logs) => ui.set_logs(PageData::default()),
                _ => {}
            }
            self.park_reads();
            self.privacy = None;
            self.core_generation = None;
            #[cfg(target_os = "ios")]
            {
                self.observed_epoch = None;
            }
            self.paused = false;
            self.frozen = None;
            self.rates = Default::default();
            self.log_display = Default::default();
            self.listed_ids.clear();
            self.rewind();
            ui.set_connection_details(PageData::default());
            ui.set_connection_details_open(false);
            ui.set_activity_rule_available(false);
            ui.set_activity_rule_filter("".into());
            ui.set_activity_paging(ActivityPaging {
                visit: self.visit,
                ..Default::default()
            });
            self.page = active_page;
        }
        let Some(page) = active_page else {
            return;
        };
        if privacy != self.privacy {
            self.visit = self.visit.wrapping_add(1);
            self.closes = Default::default();
            if self.privacy.is_some() {
                self.exact_rule = None;
            }
            self.next_read = None;
            self.privacy = privacy;
            self.paused = false;
            self.frozen = None;
            self.rates = Default::default();
            self.log_display = Default::default();
            self.capture = Default::default();
            self.rewind();
        }
        if page == ApplicationPage::Connections {
            if !self.scope_chosen {
                self.set_scope(ConnectionActivityScope::Top);
            }
            ui.set_connection_activity_scope(self.scope);
            ui.set_connection_activity_sort(self.sort);
            ui.set_connection_activity_descending(self.descending);
            let generation = owner.proxy().core_generation();
            if self.core_generation != Some(generation) {
                self.core_generation = Some(generation);
                self.invalidate_connection_session();
            }
            #[cfg(target_os = "ios")]
            {
                let epoch = observed_epoch(owner, generation);
                if self.observed_epoch != epoch {
                    self.observed_epoch = epoch;
                    self.invalidate_connection_session();
                }
            }
            ui.set_connection_activity_paused(
                self.paused && self.scope == ConnectionActivityScope::Active,
            );
        }
        let now = Instant::now();
        self.closes.drain(now);
        if self.next_read.is_some_and(|next| now < next) {
            return;
        }
        self.next_read = Some(now + ACTIVITY_INTERVAL);
        match page {
            ApplicationPage::Connections => {
                let status = owner.proxy().status();
                let observation = self.activity_observation(
                    &status,
                    #[cfg(target_os = "android")]
                    android_system,
                );
                if self.refresh_rankings(ui, owner, executor, &status, observation.1) {
                    return;
                }
                let data = self.connections(ui, owner, executor, copy, &status, observation);
                if let Some(data) = reconcile_page(ui.get_connections(), data) {
                    ui.set_connections(data);
                }
            }
            ApplicationPage::Logs => {
                let capture = self.capture.refresh(host, executor, privacy.is_some());
                self.logs(
                    ui,
                    owner,
                    privacy,
                    copy.no_logs,
                    words(runtime_lang(Some(owner)), "logs", "noMatches"),
                    capture,
                );
            }
            _ => {}
        }
    }

    fn refresh_rankings(
        &mut self,
        ui: &Dashboard,
        owner: &AppRuntime,
        executor: &tokio::runtime::Handle,
        status: &ProxyStatus,
        inactive_status: PageStatus,
    ) -> bool {
        let top = self.scope == ConnectionActivityScope::Top;
        let activity = if top {
            self.invalidate_close();
            self.clear_activity_data(ui);
            ui.set_connections(PageData::default());
            self.read_rankings(owner, executor, status, inactive_status)
        } else {
            super::home_details::ActivityRead::Unavailable
        };
        let current = ui.get_activity_rankings();
        let next = rankings::data(
            &current,
            activity,
            self.top_limit.unwrap_or(10),
            runtime_lang(Some(owner)),
            cfg!(mobile),
        );
        if current != next {
            ui.set_activity_rankings(next);
        }
        top
    }

    fn read_rankings(
        &mut self,
        owner: &AppRuntime,
        executor: &tokio::runtime::Handle,
        status: &ProxyStatus,
        inactive_status: PageStatus,
    ) -> super::home_details::ActivityRead<Option<polaris_stats_engine::ConnectionsAggregate>> {
        use super::home_details::ActivityRead;

        let privacy =
            project_unlocked_ui_view(|| Ok::<_, ()>(with_log_view_privacy(|stamp| stamp)));
        let Ok(Some(privacy)) = privacy else {
            self.activity.take();
            return ActivityRead::Unavailable;
        };
        if Some(privacy) != self.privacy {
            self.activity.take();
            return ActivityRead::Unavailable;
        }
        let Some(session) = ranking_session(owner, status) else {
            if status.starting || status.lifecycle_busy || inactive_status == PageStatus::Loading {
                return ActivityRead::Loading;
            }
            self.activity.take();
            return if inactive_status == PageStatus::Ready {
                ActivityRead::Ready(None)
            } else {
                ActivityRead::Unavailable
            };
        };
        let read = project_unlocked_ui_view(|| {
            self.attach_activity(owner, executor)?;
            project_active(owner, status.main_generation, |table| {
                table.aggregate(crate::runtime::stats::relay::now_ms())
            })
            .map(Some)
        });
        if with_log_view_privacy(|stamp| stamp) != Some(privacy) || matches!(read, Ok(None)) {
            self.activity.take();
            return ActivityRead::Unavailable;
        }
        if ranking_session(owner, &owner.proxy().status()) != Some(session) {
            return ActivityRead::Loading;
        }
        match read {
            Ok(Some(read)) => {
                ActivityRead::from_projection(Ok(read.map(Some)), owner, status.main_generation)
            }
            Ok(None) | Err(_) => ActivityRead::Unavailable,
        }
    }

    fn activity_observation(
        &self,
        status: &ProxyStatus,
        #[cfg(target_os = "android")] android_system: Option<AndroidSystemObservation>,
    ) -> (bool, PageStatus) {
        #[cfg(target_os = "ios")]
        {
            let observed = self.observed_epoch.is_some();
            let awaiting = !observed
                && (status.ios_system_vpn.is_some()
                    || polaris_ios_services::observed_running() == Some(true));
            let status = if awaiting {
                PageStatus::Loading
            } else {
                PageStatus::Ready
            };
            (observed, status)
        }
        #[cfg(target_os = "android")]
        {
            use crate::runtime::proxy::AndroidSystemVpnPhase;

            let phase = android_system.and_then(|observation| observation.phase_for(status));
            let status = match phase {
                Some(Some(AndroidSystemVpnPhase::Ready | AndroidSystemVpnPhase::Starting)) => {
                    PageStatus::Loading
                }
                Some(None) => PageStatus::Ready,
                Some(Some(AndroidSystemVpnPhase::Closing | AndroidSystemVpnPhase::Unavailable))
                | None => PageStatus::Unavailable,
            };
            (false, status)
        }
        #[cfg(desktop)]
        {
            let _ = status;
            (false, PageStatus::Ready)
        }
    }

    fn attach_activity(
        &mut self,
        owner: &AppRuntime,
        executor: &tokio::runtime::Handle,
    ) -> Result<(), String> {
        if self.activity.is_none() {
            #[cfg(desktop)]
            let lease = owner.stats.attach_desktop_activity(
                executor,
                owner.proxy.clone(),
                owner.config.clone(),
            );
            #[cfg(mobile)]
            let lease = owner.stats.attach_native_mobile_activity(
                executor,
                owner.proxy.clone(),
                owner.config.clone(),
            );
            self.activity = Some(lease?);
        }
        Ok(())
    }

    fn connections(
        &mut self,
        ui: &Dashboard,
        owner: &AppRuntime,
        executor: &tokio::runtime::Handle,
        copy: ActivityCopy<'_>,
        status: &ProxyStatus,
        (observed, inactive_status): (bool, PageStatus),
    ) -> PageData {
        self.invalidate_close();
        let close_generation = connection_close_generation(owner, status);
        let ended = self.scope == ConnectionActivityScope::Ended;
        let observed_ms = if self.paused {
            self.frozen
                .as_ref()
                .map_or_else(now_ms, |frozen| frozen.observed_ms)
        } else {
            now_ms()
        };
        let read = project_unlocked_ui_view(|| {
            if !ended && self.paused {
                self.activity.take();
                let rows = self.frozen.as_ref().map(|frozen| {
                    self.select_connections(
                        frozen.entries.iter().map(|entry| (entry, None)),
                        frozen
                            .close_generation
                            .filter(|generation| close_generation == Some(*generation)),
                        observed_ms,
                    )
                });
                return Ok(Some(rows));
            }
            self.attach_activity(owner, executor)?;
            if ended {
                let project = |entries: &[polaris_stats_engine::ClosedConnectionEntry]| {
                    self.select_connections(
                        entries
                            .iter()
                            .map(|ended| (&ended.entry, Some(ended.closed_at))),
                        None,
                        observed_ms,
                    )
                };
                #[cfg(desktop)]
                let history = owner.stats().project_desktop_closed(project).map(Some);
                #[cfg(mobile)]
                let history = owner
                    .stats()
                    .project_native_mobile_closed(owner.proxy(), project);
                history.map(Some)
            } else if status.running || observed {
                project_active(owner, status.main_generation, |table| {
                    self.rates.sample(Instant::now(), table.active_entries());
                    self.select_connections(
                        table.active_entries().map(|entry| (entry, None)),
                        close_generation,
                        observed_ms,
                    )
                })
                .map(Some)
            } else if status.starting
                || status.lifecycle_busy
                || inactive_status == PageStatus::Loading
            {
                Ok(Some(None))
            } else if inactive_status == PageStatus::Unavailable {
                Err("connection source unavailable".into())
            } else {
                Ok(Some(Some(ConnectionRows::default())))
            }
        });
        #[cfg(target_os = "ios")]
        if self.observed_epoch != observed_epoch(owner, status.main_generation) {
            self.frozen = None;
            self.rates = Default::default();
            self.next_read = None;
            self.clear_activity_data(ui);
            return PageData::default();
        }
        if !matches!(&read, Ok(Some(Some(_)))) {
            self.rates = Default::default();
            self.clear_activity_data(ui);
        }
        match read {
            Ok(Some(Some(rows))) => {
                if rows.details.is_none() && self.details.is_some() {
                    self.reset_details();
                }
                self.close_generation = rows.close_generation;
                self.can_close_all = rows.has_entries && rows.close_generation.is_some();
                self.listed_ids = rows
                    .entries
                    .iter()
                    .map(|(entry, _)| entry.id.clone())
                    .collect();
                self.publish_paging(
                    ui,
                    rows.total,
                    ended && rows.has_entries && can_clear_history(owner),
                    false,
                );
                let lang = runtime_lang(Some(owner));
                ui.set_activity_rule_filter(
                    self.exact_rule
                        .as_ref()
                        .map(|group| group.label(lang))
                        .unwrap_or_default()
                        .into(),
                );
                let can_edit_rule = can_offer_rule(ui, owner);
                self.detail_group = rows
                    .details
                    .as_ref()
                    .filter(|_| !ended)
                    .map(|(entry, _)| ActivityRuleGroup::from_entry(entry));
                let can_copy = ui.get_activity_clipboard_enabled();
                self.detail_subjects = rows
                    .details
                    .as_ref()
                    .filter(|_| can_edit_rule || can_copy)
                    .map(|(entry, _)| rule_subjects(entry, !cfg!(mobile)))
                    .unwrap_or_default();
                if let Some(picker) = &self.rule_picker {
                    if !can_edit_rule || !picker.has_subject(&self.detail_subjects) {
                        self.rule_picker = None;
                    } else if !ui.get_routing_edit_busy() && !picker.is_current(owner) {
                        self.rule_picker = picker.refreshed(owner);
                    }
                }
                ui.set_activity_rule_available(
                    self.detail_group.is_some() && self.rule_picker.is_none(),
                );
                let mut paging = ui.get_activity_paging();
                paging.can_pause = !ended && (status.running || observed);
                if rows.total == 0 {
                    let mobile = ui.get_viewport().mobile;
                    let searching = if mobile {
                        !self.query.trim().is_empty()
                    } else {
                        rows.has_entries
                    };
                    let hint = if searching {
                        "emptySearchHint"
                    } else if mobile && self.exact_rule.is_some() {
                        ""
                    } else if ended {
                        "emptyClosedHint"
                    } else {
                        "emptyActiveHint"
                    };
                    if !hint.is_empty() {
                        paging.empty_hint = words(lang, "connections", hint).into();
                        paging.empty_search = searching;
                    }
                }
                let search_empty = paging.empty_search;
                paging.can_copy_subject =
                    can_copy && self.rule_picker.is_none() && !self.detail_subjects.is_empty();
                if self.rule_picker.as_ref().is_some_and(|picker| {
                    !self.rule_query.is_empty() || picker.search_available(ui.get_viewport().mobile)
                }) {
                    paging.rule_search_hint = words(lang, "rules", "pickSearchPh").into();
                }
                ui.set_activity_paging(paging);
                ui.set_connection_details_open(rows.details.is_some());
                let details = rows.details.map_or_else(PageData::default, |entry| {
                    if let Some(picker) = &self.rule_picker {
                        picker.page(lang, &self.rule_query)
                    } else {
                        let rate = self.rates.directional_rate(&entry.0);
                        connection_details(
                            entry,
                            &self.detail_subjects,
                            lang,
                            rate,
                            can_edit_rule,
                            observed_ms,
                        )
                    }
                });
                if let Some(details) = reconcile_page(ui.get_connection_details(), details) {
                    ui.set_connection_details(details);
                }
                if self.close_generation.is_some() {
                    self.close_ids
                        .extend(rows.entries.iter().map(|(entry, _)| entry.id.clone()));
                }
                let empty = if rows.has_entries || search_empty {
                    copy.no_match
                } else if ended {
                    copy.no_closed
                } else {
                    copy.no_connections
                };
                let close = if rows.close_generation.is_some() {
                    copy.close
                } else {
                    ""
                };
                #[cfg(desktop)]
                {
                    let current = ui.get_connection_table_rows();
                    if !ui.get_viewport().mobile && ui.get_connection_activity_enabled() {
                        let table_rows = rows.entries.iter().map(|(entry, closed_at)| {
                            let rate = self.rates.directional_rate(entry);
                            connection_display::table_row(
                                entry,
                                self.row_stamp(entry, *closed_at).into(),
                                *closed_at,
                                close,
                                rate,
                                observed_ms,
                                lang,
                            )
                        });
                        if !reconcile_rows(
                            &current,
                            table_rows.clone(),
                            rows.entries.len(),
                            |row| &row.id,
                        ) {
                            ui.set_connection_table_rows(ModelRc::new(VecModel::from(
                                table_rows.collect::<Vec<_>>(),
                            )));
                        }
                        return PageData {
                            status: PageStatus::Ready,
                            empty: empty.into(),
                            ..Default::default()
                        };
                    }
                    if current.row_count() != 0 {
                        ui.set_connection_table_rows(ModelRc::default());
                    }
                }
                ready(
                    empty,
                    rows.entries.into_iter().map(|(entry, closed_at)| {
                        let rate = self.rates.directional_rate(&entry);
                        connection_display::row(entry, closed_at, close, rate, observed_ms)
                    }),
                )
            }
            #[cfg(desktop)]
            Ok(Some(None)) if !ended && self.paused => ready(
                words(runtime_lang(Some(owner)), "mobileConnections", "pausedNote"),
                std::iter::empty(),
            ),
            Ok(Some(None))
                if !ended
                    && owner
                        .stats()
                        .activity_snapshot_too_large(owner.proxy(), status.main_generation) =>
            {
                self.confirmation = None;
                ready(
                    words(runtime_lang(Some(owner)), "connections", "snapshotTooLarge"),
                    std::iter::empty(),
                )
            }
            Ok(Some(None)) => PageData {
                status: PageStatus::Loading,
                ..Default::default()
            },
            Ok(None) => {
                self.activity.take();
                self.frozen = None;
                ready(copy.privacy_hidden, std::iter::empty())
            }
            Err(_) => PageData {
                status: PageStatus::Unavailable,
                ..Default::default()
            },
        }
    }

    fn clear_activity_data(&mut self, ui: &Dashboard) {
        ui.set_connection_table_rows(ModelRc::default());
        self.listed_ids.clear();
        self.reset_details();
        self.publish_paging(ui, 0, false, false);
        ui.set_activity_rule_available(false);
        ui.set_connection_details_open(false);
        ui.set_connection_details(PageData::default());
    }

    fn publish_paging(&mut self, ui: &Dashboard, total: usize, can_clear: bool, can_copy: bool) {
        ui.set_activity_paging(self.paging(total, can_clear, can_copy));
    }

    fn desktop_log_pager(&self) -> bool {
        cfg!(desktop) && self.page == Some(ApplicationPage::Logs)
    }

    fn paging(&mut self, total: usize, can_clear: bool, can_copy: bool) -> ActivityPaging {
        self.paging_with_size(total, can_clear, can_copy, PAGE_SIZE)
    }

    fn paging_with_size(
        &mut self,
        total: usize,
        can_clear: bool,
        can_copy: bool,
        page_size: usize,
    ) -> ActivityPaging {
        self.pages = total.div_ceil(page_size);
        self.index = self.index.min(self.pages.saturating_sub(1));
        self.can_clear = can_clear;
        ActivityPaging {
            visit: self.visit,
            page: if self.desktop_log_pager() {
                self.pages - self.index
            } else {
                self.index + 1
            } as i32,
            pages: self.pages as i32,
            can_clear,
            can_copy,
            can_close_filtered: self.page == Some(ApplicationPage::Connections)
                && self.can_close_all
                && self.has_filter()
                && total > 0,
            can_close_all: self.page == Some(ApplicationPage::Connections) && self.can_close_all,
            log_paused: self.log_display.paused_at().is_some(),
            confirm_operation: self
                .confirmation
                .map_or(ActivityOperation::ClearHistory, |(operation, _)| operation),
            confirmation: self
                .confirmation
                .is_some_and(|(_, deadline)| Instant::now() < deadline),
            ..Default::default()
        }
    }

    fn select_connections<'a>(
        &self,
        entries: impl IntoIterator<Item = (&'a ConnectionEntry, Option<i64>)>,
        close_generation: Option<u64>,
        observed_ms: u64,
    ) -> ConnectionRows {
        let mut all = entries
            .into_iter()
            .filter(|(entry, ended)| ended.is_some() || !self.closes.excludes(&entry.id))
            .peekable();
        let has_entries = all.peek().is_some();
        let mut filtered: Vec<_> = all
            .filter(|(entry, _)| self.matches_filter(entry))
            .collect();
        if self.scope == ConnectionActivityScope::Active {
            // The stats table promotes each counter update for eviction. Display
            // connections in creation order, including ties in user-selected sorts.
            // Starts are fixed-width UTC timestamps from the stats engine.
            filtered.sort_unstable_by(|(a, _), (b, _)| {
                a.start.cmp(&b.start).then_with(|| a.id.cmp(&b.id))
            });
        }
        if self.sort == 7 {
            filtered.sort_by_cached_key(|(entry, ended)| {
                let age = connection_display::age_ms(entry, *ended, observed_ms).unwrap_or(0);
                if self.descending {
                    u64::MAX - age
                } else {
                    age
                }
            });
        } else if self.sort != 0 {
            filtered.sort_by(|a, b| {
                let order = connection_display::compare(*a, *b, self.sort, &self.rates);
                if self.descending {
                    order.reverse()
                } else {
                    order
                }
            });
        }
        let total = filtered.len();
        let details = self.details.as_ref().and_then(|(id, stamp)| {
            filtered
                .iter()
                .find(|(entry, at)| {
                    &entry.id == id
                        && stamp
                            .as_ref()
                            .is_none_or(|stamp| *stamp == self.row_stamp(entry, *at))
                })
                .map(|(entry, at)| ((*entry).clone(), *at))
        });
        let offset = self.index.min(total.div_ceil(PAGE_SIZE).saturating_sub(1)) * PAGE_SIZE;
        ConnectionRows {
            entries: filtered
                .into_iter()
                .skip(offset)
                .take(PAGE_SIZE)
                .map(|(entry, at)| (entry.clone(), at))
                .collect(),
            total,
            has_entries,
            close_generation,
            details,
        }
    }

    fn read_logs(&self, redacted: bool, level: i32) -> Result<ui_read::LogRead, &'static str> {
        let level = log_capture::level(level).unwrap_or("info");
        let source = ["all", crate::logging::SING_BOX_TARGET, "app"][self.log_source as usize];
        self.log_display
            .read(redacted, &self.log_query, level, source)
    }

    fn logs(
        &mut self,
        ui: &Dashboard,
        owner: &AppRuntime,
        privacy: Option<LogPrivacyStamp>,
        no_logs: &str,
        no_matches: &str,
        capture: polaris_slint_desktop_surface::ActivityLogCapture,
    ) {
        let lang = runtime_lang(Some(owner));
        let lines_unit = words(lang, "logs", "linesUnit");
        let redacted = owner.view_preferences.redact_logs();
        let level = self.log_display.set_read_criteria(
            self.log_level.unwrap_or(capture.level),
            capture.diagnostic,
            redacted,
        );
        let read = project_unlocked_ui_view(|| self.read_logs(redacted, level).map(Some));
        let Some(read) = read
            .transpose()
            .filter(|_| privacy.is_some() && with_log_view_privacy(|stamp| stamp) == privacy)
        else {
            self.log_display = Default::default();
            self.publish_paging(ui, 0, false, false);
            ui.set_logs(PageData::default());
            return;
        };
        ui.set_activity_log_level(level);
        self.log_display.update(read);
        self.log_display.apply_clear(ui_read::clear_boundary());
        let Some(shown) = self.log_display.snapshot() else {
            self.can_clear = false;
            ui.set_activity_paging(ActivityPaging {
                visit: self.visit,
                log_paused: self.log_display.paused_at().is_some(),
                log_lines_unit: lines_unit.into(),
                log_retry_label: words(lang, "common", "retry").into(),
                ..Default::default()
            });
            ui.set_logs(PageData {
                status: PageStatus::Unavailable,
                summary: words(lang, "logs", "streamFailed").into(),
                ..Default::default()
            });
            return;
        };
        let (total, has_rows, pending, redacted) = (
            shown.rows.len(),
            shown.has_rows,
            shown.pending,
            shown.redacted,
        );
        #[cfg(desktop)]
        let archive = self.legacy_log_data(owner);
        #[cfg(desktop)]
        let page_size = {
            if self.log_display.paused_at().is_none() {
                let capacity =
                    usize::try_from(ui.get_activity_log_viewport_capacity()).unwrap_or(0);
                self.log_page_size = capacity.clamp(PAGE_SIZE, LOG_PAGE_MAX);
            }
            self.log_page_size.max(PAGE_SIZE)
        };
        #[cfg(not(desktop))]
        let page_size = PAGE_SIZE;
        let mut paging = self.paging_with_size(
            total,
            has_rows,
            total != 0 && ui.get_activity_clipboard_enabled(),
            page_size,
        );
        let page_offset = self.index * page_size;
        #[cfg(desktop)]
        {
            paging.archive = archive;
            paging.log_follow_label = words(lang, "logs", "follow").into();
            let hint = if paging.log_paused {
                "followTipOff"
            } else {
                "followTipOn"
            };
            paging.log_follow_hint = words(lang, "logs", hint).into();
            paging.log_source_app = words(lang, "logs", "sourceApp").into();
            if paging.pages > 1 {
                let end = total - page_offset;
                let start = end.saturating_sub(page_size) + 1;
                paging.log_page_range = words(lang, "common", "pageStatus")
                    .replace("{{start}}", &start.to_string())
                    .replace("{{end}}", &end.to_string())
                    .replace("{{total}}", &total.to_string())
                    .into();
            }
        }
        paging.log_count = total as i32;
        paging.log_lines_unit = lines_unit.into();
        paging.log_live_label = words(lang, "logs", "liveStream").into();
        paging.log_scroll_label = words(lang, "logs", "scrollToBottom").into();
        paging.log_pending = pending as i32;
        paging.log_controls_available = true;
        paging.log_redacted = redacted;
        paging.log_redact_label = words(lang, "logs", "redact").into();
        paging.log_redact_hint = words(lang, "logs", "redactTip").into();
        paging.capture = capture;
        let searching = !self.log_query.trim().is_empty();
        let no_results = total == 0 && (has_rows || searching);
        if total == 0 {
            paging.empty_search = searching;
            paging.empty_hint = if no_results {
                words(lang, "logs", "noMatchesHint")
            } else if cfg!(mobile) {
                super::locale_catalog(lang)["mobileConnections"]["logs"]["emptyBody"]
                    .as_str()
                    .unwrap_or("")
            } else {
                words(lang, "logs", "emptyHint")
            }
            .into();
        }
        ui.set_activity_paging(paging);
        let data = ready(
            if no_results { no_matches } else { no_logs },
            self.log_display
                .snapshot()
                .into_iter()
                .flat_map(|snapshot| &snapshot.rows)
                .skip(page_offset)
                .take(page_size)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .map(|row| PageRow {
                    id: row.id.to_string().into(),
                    title: row.message.as_str().into(),
                    detail: log_display::local_time(&row.timestamp).into(),
                    value: row.level.to_uppercase().into(),
                    ..Default::default()
                }),
        );
        if let Some(data) = reconcile_page(ui.get_logs(), data) {
            ui.set_logs(data);
        }
    }

    #[cfg(desktop)]
    fn legacy_log_data(
        &mut self,
        owner: &AppRuntime,
    ) -> polaris_slint_desktop_surface::ActivityLogArchive {
        if self.legacy_log_job.as_mut().is_some_and(|pending| {
            !matches!(
                pending.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            )
        }) {
            self.legacy_log_job = None;
        }
        let current = project_unlocked_ui_view(|| {
            Ok::<_, ()>(crate::commands::misc::ActivityLegacyLog::read(owner))
        })
        .ok()
        .flatten();
        if current != self.legacy_log {
            if self
                .confirmation
                .is_some_and(|(operation, _)| operation == ActivityOperation::DeleteLegacyLog)
            {
                self.confirmation = None;
            }
            self.legacy_log = current;
        }
        let Some(source) = &self.legacy_log else {
            return Default::default();
        };
        let size = legacy_log_size(source.bytes);
        let lang = runtime_lang(Some(owner));
        let copy = |key| words(lang, "logs", key);
        polaris_slint_desktop_surface::ActivityLogArchive {
            available: true,
            busy: self.legacy_log_job.is_some(),
            title: copy("legacyTitle").into(),
            body: copy("legacyBody").replace("{{size}}", &size).into(),
            archive_label: copy("archiveLegacy").into(),
            delete_label: copy("deleteLegacy").into(),
            confirm_label: copy("legacyDeleteConfirm")
                .replace("{{size}}", &size)
                .into(),
        }
    }

    fn copy_logs(&self, owner: &AppRuntime) -> Result<bool, String> {
        let boundary = ui_read::clear_boundary();
        let Some(text) = project_unlocked_ui_view(|| {
            let current = with_log_view_privacy(|stamp| stamp);
            Ok::<_, String>(
                (current.is_some() && current == self.privacy)
                    .then(|| {
                        self.log_display
                            .copy_text(boundary, owner.view_preferences.redact_logs())
                    })
                    .flatten(),
            )
        })?
        else {
            return Ok(false);
        };
        if ui_read::clear_boundary() != boundary {
            return Ok(false);
        }
        super::write_clipboard(&text).map(|_| true)
    }

    pub(crate) fn begin_single_close(
        &mut self,
        owner: &AppRuntime,
        id: &str,
    ) -> Option<ActivityWrite> {
        let (generation, id) = self.connection_id_for_close(owner, id)?;
        self.next_read = None;
        self.closes.begin(generation, vec![id], CloseKind::One)
    }

    /// Resolve only a row actually published by this visit and Core generation.
    /// The action adapter still owns RPC admission and error reporting.
    fn connection_id_for_close(&self, owner: &AppRuntime, row_id: &str) -> Option<(u64, String)> {
        (self.page == Some(ApplicationPage::Connections)
            && self.close_ids.iter().any(|id| id == row_id))
        .then_some(())?;
        let generation = self.close_generation?;
        project_unlocked_ui_view(|| {
            let status = owner.proxy().status();
            Ok::<_, ()>(
                (connection_close_generation(owner, &status) == Some(generation))
                    .then(|| {
                        owner.proxy().with_idle_core_generation(generation, || {
                            (generation, row_id.to_owned())
                        })
                    })
                    .flatten(),
            )
        })
        .ok()
        .flatten()
    }
}

#[cfg(desktop)]
fn legacy_log_size(bytes: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
    let order = bytes.checked_ilog2().unwrap_or(0) as usize / 10;
    if order == 0 {
        return format!("{bytes} B");
    }
    format!(
        "{:.1} {}",
        bytes as f64 / (1u64 << (order * 10)) as f64,
        units[order]
    )
}

fn project_active<T>(
    owner: &AppRuntime,
    generation: u64,
    project: impl FnOnce(&StatsAggregator) -> T,
) -> Result<Option<T>, String> {
    #[cfg(desktop)]
    return owner
        .stats()
        .project_desktop_active(owner.proxy(), generation, project);
    #[cfg(mobile)]
    owner
        .stats()
        .project_native_mobile_active(owner.proxy(), generation, project)
}

#[cfg(target_os = "ios")]
fn observed_epoch(owner: &AppRuntime, generation: u64) -> Option<String> {
    owner
        .proxy()
        .ios_observed_read(generation)
        .map(|proof| proof.epoch().to_owned())
}

fn ranking_session(owner: &AppRuntime, status: &ProxyStatus) -> Option<rankings::Session> {
    #[cfg(target_os = "ios")]
    if let Some(epoch) = observed_epoch(owner, status.main_generation) {
        return Some(rankings::Session::Observed(epoch));
    }
    #[cfg(not(target_os = "ios"))]
    let _ = owner;
    status
        .running
        .then_some(rankings::Session::Managed(status.main_generation))
}

fn same_activity_generation(
    generation: Option<u64>,
    privacy: Option<LogPrivacyStamp>,
    status: &ProxyStatus,
) -> bool {
    generation == Some(status.main_generation)
        && !status.starting
        && !status.lifecycle_busy
        && privacy.is_some()
        && with_log_view_privacy(|stamp| stamp) == privacy
}

fn connection_close_generation(owner: &AppRuntime, status: &ProxyStatus) -> Option<u64> {
    if !status.running || status.starting || status.lifecycle_busy {
        return None;
    }
    #[cfg(target_os = "ios")]
    if observed_epoch(owner, status.main_generation).is_some() {
        return None;
    }
    #[cfg(mobile)]
    owner.proxy().management_endpoint()?;
    #[cfg(desktop)]
    let _ = owner;
    Some(status.main_generation)
}

struct FrozenConnections {
    close_generation: Option<u64>,
    entries: Vec<ConnectionEntry>,
    observed_ms: u64,
}

#[derive(Default)]
struct ConnectionRows {
    entries: Vec<(ConnectionEntry, Option<i64>)>,
    total: usize,
    has_entries: bool,
    close_generation: Option<u64>,
    details: Option<(ConnectionEntry, Option<i64>)>,
}

fn connection_details(
    (entry, closed_at): (ConnectionEntry, Option<i64>),
    subjects: &[ActivityRuleSeed],
    lang: Lang,
    rate: Option<connection_display::ConnectionRate>,
    can_edit_rule: bool,
    observed_ms: u64,
) -> PageData {
    use connection_display::{
        age_ms, destination, endpoint, format_age, format_rate, host, rule, traffic,
        transport_details,
    };

    let source = entry.metadata.as_ref().and_then(|meta| {
        meta.source_ip
            .as_deref()
            .map(|address| endpoint(address, meta.source_port.as_deref()))
    });
    let process = entry
        .metadata
        .as_ref()
        .and_then(|meta| meta.process_path.clone());
    let age = age_ms(&entry, closed_at, observed_ms).map(format_age);
    let ended = closed_at.and_then(created_at_to_rfc3339);
    let speed = rate.filter(|_| closed_at.is_none()).map(format_rate);
    let details = [
        (
            "connections",
            "colType",
            transport_details(&entry).into_owned(),
        ),
        ("mobileConnections", "sourceIP", source.unwrap_or_default()),
        ("connections", "colDest", destination(&entry)),
        ("connections", "colRule", rule(&entry).to_owned()),
        ("connections", "colChain", entry.chains.join(" → ")),
        ("connections", "colProcess", process.unwrap_or_default()),
        ("connections", "colTraffic", traffic(&entry)),
        ("connections", "colTime", age.unwrap_or_default()),
        ("connections", "colEnded", ended.unwrap_or_default()),
        ("connections", "colSpeed", speed.unwrap_or_default()),
    ]
    .into_iter()
    .filter(|(_, _, value)| !value.is_empty())
    .map(|(section, key, value)| PageRow {
        title: words(lang, section, key).into(),
        detail: value.into(),
        ..Default::default()
    });
    let start = entry
        .start
        .as_deref()
        .filter(|start| !start.is_empty())
        .map(|start| PageRow {
            title: start.into(),
            ..Default::default()
        });
    let host = host(&entry);
    let repeated = cfg!(desktop)
        && subjects.iter().any(|subject| {
            matches!(subject.kind, RuleType::Domain | RuleType::IpCidr) && subject.value == host
        });
    let summary = (!repeated).then(|| PageRow {
        title: if host.is_empty() { "—" } else { host }.into(),
        ..Default::default()
    });
    let subject_rows = subjects.iter().map(|subject| PageRow {
        id: subject.kind.as_id().into(),
        title: subject.value.as_str().into(),
        action: if can_edit_rule {
            words(lang, "mobileConnections", "actions").into()
        } else {
            "".into()
        },
        ..Default::default()
    });
    ready(
        "",
        summary
            .into_iter()
            .chain(details)
            .chain(start)
            .chain(subject_rows),
    )
}

fn rule_subjects(entry: &ConnectionEntry, include_process: bool) -> Vec<ActivityRuleSeed> {
    let Some(meta) = &entry.metadata else {
        return Vec::new();
    };
    let process = meta
        .process_path
        .as_deref()
        .map(str::trim)
        .and_then(|path| path.rsplit(['/', '\\']).next())
        .filter(|_| include_process);
    [
        (RuleType::Domain, meta.host.as_deref()),
        (RuleType::IpCidr, meta.destination_ip.as_deref()),
        (RuleType::ProcessName, process),
    ]
    .into_iter()
    .filter_map(|(kind, candidate)| {
        let value = candidate?.trim();
        validate_rule_value(kind.as_id(), value).then(|| ActivityRuleSeed {
            kind,
            value: value.to_owned(),
            target: None,
        })
    })
    .collect()
}

pub(super) fn observed_host_rule_seed(host: &str) -> Option<ActivityRuleSeed> {
    let value = host.trim();
    let kind = if value.parse::<std::net::IpAddr>().is_ok() {
        RuleType::IpCidr
    } else {
        RuleType::Domain
    };
    validate_rule_value(kind.as_id(), value).then(|| ActivityRuleSeed {
        kind,
        value: value.to_owned(),
        target: None,
    })
}

fn home_host_rule_context(ui: &Dashboard, owner: &AppRuntime) -> Option<(u64, LogPrivacyStamp)> {
    if !ui.get_home_context_active() || ui.get_privacy_covered() || !can_begin_rule(ui, owner) {
        return None;
    }
    let generation = if ui.get_viewport().mobile {
        ui.get_home_details().host_rule_generation
    } else {
        let flow = ui.get_home_flow();
        if flow.query != ui.get_home_flow_query() {
            return None;
        }
        flow.generation
    };
    let generation = generation.parse::<u64>().ok()?;
    let status = owner.proxy().status();
    if generation != status.main_generation || !status.running || status.lifecycle_busy {
        return None;
    }
    project_unlocked_ui_view(|| Ok::<_, ()>(with_log_view_privacy(|privacy| (generation, privacy))))
        .ok()
        .flatten()
}

fn has_observed_home_subject(ui: &Dashboard, subject: &str) -> bool {
    if subject.is_empty() {
        return false;
    }
    if ui.get_viewport().mobile {
        ui.get_home_details()
            .host_traffic
            .rows
            .iter()
            .any(|row| row.id == subject)
    } else {
        ui.get_home_flow()
            .nodes
            .iter()
            .any(|node| node.rule_subject == subject)
    }
}

fn can_begin_rule(ui: &Dashboard, owner: &AppRuntime) -> bool {
    can_offer_rule(ui, owner) && !ui.get_routing_edit_busy()
}

fn can_offer_rule(ui: &Dashboard, owner: &AppRuntime) -> bool {
    ui.get_routing_writes_enabled() && ui.get_routing_editor_enabled() && can_clear_history(owner)
}

pub(crate) fn open_rule_draft(
    ui: &Dashboard,
    owner: &AppRuntime,
    seed: ActivityRuleSeed,
) -> Result<(), String> {
    if !can_begin_rule(ui, owner)
        || !validate_rule_value(seed.kind.as_id(), &seed.value)
        || project_unlocked_ui_view(|| Ok::<_, ()>(Some(()))).ok() != Some(Some(()))
    {
        return Err("RULE_INVALID".into());
    }
    let id = seed.target.as_ref().map_or("", |target| target.id.as_str());
    super::routing::begin_rule_edit(ui, owner, RoutingSection::Traffic, id)
        .map_err(str::to_owned)?;
    let mut draft = ui.get_routing_rule_draft();
    if let Some(target) = &seed.target {
        if target.apply(&mut draft, &seed).is_none() {
            draft.open = false;
            ui.set_routing_rule_draft(draft);
            return Err("RULE_CONFLICT".into());
        }
        ui.set_routing_rule_draft(draft);
        ui.set_routing_section(RoutingSection::Traffic);
        ui.set_page(ApplicationPage::Routing);
        return Ok(());
    }
    let Some(kind) = draft
        .condition_types
        .ids
        .iter()
        .position(|id| id == seed.kind.as_id())
    else {
        draft.open = false;
        ui.set_routing_rule_draft(draft);
        return Err("RULE_INVALID".into());
    };
    draft.conditions = ModelRc::new(VecModel::from(vec![RoutingConditionDraft {
        kind: kind as i32,
        values: seed.value.into(),
        ..Default::default()
    }]));
    ui.set_routing_rule_draft(draft);
    ui.set_routing_section(RoutingSection::Traffic);
    ui.set_page(ApplicationPage::Routing);
    Ok(())
}

fn can_clear_history(owner: &AppRuntime) -> bool {
    #[cfg(target_os = "ios")]
    {
        let proxy = owner.proxy();
        if observed_epoch(owner, proxy.core_generation()).is_some()
            || (!proxy.core_running() && polaris_ios_services::observed_running() == Some(true))
        {
            return false;
        }
    }
    !owner.proxy().core_lifecycle_busy()
}

pub(super) enum ActivityExportOutcome {
    Cancelled,
    Saved,
    #[cfg(all(target_os = "android", debug_assertions))]
    Shared,
}

/// Only the native picker owns the destination. Cancellation leaves both
/// the filesystem and the list of exported files untouched.
pub(super) async fn export(
    owner: &super::view::Owner,
    kind: ActivityLogExportKind,
    #[cfg(target_os = "ios")] attachment: u64,
) -> Result<ActivityExportOutcome, String> {
    use crate::commands::{misc, picked_file};
    let document = misc::prepare_activity_log_export(&super::view::runtime(owner), kind).await?;

    #[cfg(all(target_os = "android", debug_assertions))]
    if kind == ActivityLogExportKind::Diagnostic {
        return document
            .share_debug_report()
            .await
            .map(|_| ActivityExportOutcome::Shared);
    }
    #[cfg(not(target_os = "ios"))]
    let write = {
        let target = picked_file::pick_native_file(
            Some(document.file_name.clone()),
            #[cfg(desktop)]
            rfd::FileDialog::new()
                .set_title(&document.title)
                .add_filter("Markdown", &["md"]),
            (),
        )
        .await?
        .map(|(file, _)| file);
        picked_file::with_native_picked_gateway_blocking(target, true, move |gateway, path| {
            misc::finish_activity_log_export(gateway, path, document)
        })
        .await
    };
    #[cfg(target_os = "ios")]
    let write = picked_file::export_ios_document(
        attachment,
        document.file_name.clone(),
        move |gateway, path| misc::finish_activity_log_export(gateway, path, document),
    )
    .await;
    #[cfg(not(target_os = "ios"))]
    let write = write.map_err(|_| "writeFailed")?;
    write.map(|file| {
        if file.is_some() {
            ActivityExportOutcome::Saved
        } else {
            ActivityExportOutcome::Cancelled
        }
    })
}

pub(crate) async fn execute(
    owner: &AppRuntime,
    operation: ActivityWrite,
    lang: Lang,
) -> (ApplicationPage, Result<String, String>) {
    let unlocked = || {
        project_unlocked_ui_view(|| Ok::<_, ()>(Some(())))
            .ok()
            .flatten()
            .is_some()
    };
    match operation {
        ActivityWrite::Export(_)
        | ActivityWrite::OpenRuleDraft(_)
        | ActivityWrite::ChangeRule(_)
        | ActivityWrite::QuickRule(_) => (ApplicationPage::Logs, Ok(String::new())),
        ActivityWrite::ClearHistory(generation) => {
            let result = unlocked()
                && owner
                    .stats()
                    .clear_closed_history_for_host(
                        || {
                            unlocked()
                                && owner.proxy().core_generation() == generation
                                && can_clear_history(owner)
                        },
                        |_| {},
                    )
                    .is_ok();
            let message = if result {
                Ok(words(lang, "connections", "closedCleared").into())
            } else {
                Err(words(lang, "connections", "clearClosedFailed").into())
            };
            (ApplicationPage::Connections, message)
        }
        ActivityWrite::ClearLogs => {
            let result = unlocked()
                && crate::commands::misc::clear_runtime_logs(owner)
                    .await
                    .is_ok();
            let message = if result {
                Ok(words(lang, "logs", "clearDone").into())
            } else {
                Err(words(lang, "logs", "clearFailed").into())
            };
            (ApplicationPage::Logs, message)
        }
        ActivityWrite::CaptureLevel { index, stamp } => {
            use crate::commands::config::{set_runtime_core_log_level, CoreLogSave};
            let message = if !unlocked() {
                Err(words(lang, "common", "saveFailed").into())
            } else {
                match set_runtime_core_log_level(owner, index as usize, stamp).await {
                    Ok(CoreLogSave::Saved | CoreLogSave::Unchanged) => {
                        Ok(words(lang, "home", "pendingSavedLogLevel").replace(
                            "{{level}}",
                            &log_capture::level(index).unwrap_or("").to_uppercase(),
                        ))
                    }
                    Err("CONFIG_WRITE_PENDING") => {
                        Err(words(lang, "home", "pendingBarConfigOnly").into())
                    }
                    Ok(CoreLogSave::DurabilityPending) => {
                        Err(words(lang, "home", "pendingHotDurabilityPending").into())
                    }
                    Ok(CoreLogSave::ApplyPending) => {
                        Err(words(lang, "home", "pendingSavedStillNeedsApply").into())
                    }
                    Ok(CoreLogSave::Staged) => Err(words(lang, "home", "stagedOnlyHint").into()),
                    Err(_) => Err(words(lang, "common", "saveFailed").into()),
                }
            };
            (ApplicationPage::Logs, message)
        }
        #[cfg(desktop)]
        ActivityWrite::OpenLogDirectory => {
            let result = unlocked() && crate::commands::misc::open_runtime_log_dir(owner).is_ok();
            let message = if result {
                Ok(words(lang, "logs", "openDirDone").into())
            } else {
                Err(words(lang, "logs", "openDirFailed").into())
            };
            (ApplicationPage::Logs, message)
        }
        #[cfg(desktop)]
        ActivityWrite::LegacyLog {
            source,
            archive,
            privacy,
            finished,
        } => {
            let result = crate::commands::misc::manage_activity_legacy_log(
                source,
                archive,
                lang,
                move || {
                    with_log_view_privacy(|current| current) == Some(privacy)
                        && project_unlocked_ui_view(|| Ok::<_, ()>(Some(()))).ok() == Some(Some(()))
                },
            )
            .await;
            let _ = finished.send(());
            let message = match (archive, result) {
                (_, Ok(false)) => Ok(String::new()),
                (true, Ok(true)) => Ok(words(lang, "logs", "archiveLegacyDone").into()),
                (false, Ok(true)) => Ok(words(lang, "logs", "deleteLegacyDone").into()),
                (true, Err(_)) => Err(words(lang, "logs", "archiveLegacyFailed").into()),
                (false, Err(_)) => Err(words(lang, "logs", "deleteLegacyFailed").into()),
            };
            (ApplicationPage::Logs, message)
        }
        ActivityWrite::CloseAll {
            generation,
            privacy,
            complete,
        } => {
            // The initial stamp was captured while unlocked. Keep the full
            // host projection out of the per-connection loop.
            let same_view = || with_log_view_privacy(|stamp| stamp) == Some(privacy);
            let writable = || {
                same_view()
                    && connection_close_generation(owner, &owner.proxy().status())
                        == Some(generation)
            };
            let success = writable()
                && crate::commands::proxy::close_all_observed_connections(
                    owner, generation, same_view,
                )
                .await
                .is_ok_and(|outcome| outcome.complete && outcome.failed == 0)
                && writable();
            let _ = complete.send(());
            let message = if success {
                Ok(words(lang, "connections", "closeAllDone").into())
            } else {
                Err(words(lang, "connections", "closeFailed").into())
            };
            (ApplicationPage::Connections, message)
        }
        ActivityWrite::Close {
            generation,
            ids,
            kind,
            complete,
        } => {
            use futures::{stream, StreamExt};
            let attempted = ids.len();
            let mut receipts = stream::iter(ids)
                .map(|id| async move {
                    if !unlocked()
                        || connection_close_generation(owner, &owner.proxy().status())
                            != Some(generation)
                    {
                        return None;
                    }
                    crate::commands::proxy::close_observed_connection(owner, id.clone(), generation)
                        .await
                        .ok()
                        .map(|()| id)
                })
                .buffer_unordered(8);
            let mut confirmed = Vec::new();
            while let Some(receipt) = receipts.next().await {
                confirmed.extend(receipt);
            }
            let count = confirmed.len();
            let _ = complete.send(confirmed);
            let failed = attempted - count;
            let closed = words(lang, "connections", "closeFilteredDone")
                .replace("{{n}}", &count.to_string());
            let failure = words(lang, "connections", "closeFailed");
            let message = match (kind, count, failed) {
                (CloseKind::One, _, 0) => Ok(String::new()),
                (_, _, 0) => Ok(closed),
                (_, 0, 1) => Err(failure.into()),
                (_, 0, _) => Err(format!("{failure} ({failed})")),
                _ => Err(format!("{closed} · {failure} ({failed})")),
            };
            (ApplicationPage::Connections, message)
        }
    }
}

/// Keep the visible model so a telemetry tick does not recreate every row.
fn reconcile_rows<T: Clone + PartialEq + 'static>(
    current: &ModelRc<T>,
    next: impl Iterator<Item = T>,
    count: usize,
    id: impl Fn(&T) -> &slint::SharedString,
) -> bool {
    let Some(rows) = current.as_any().downcast_ref::<VecModel<T>>() else {
        return false;
    };
    for (index, value) in next.enumerate() {
        if let Some(old) = rows.row_data(index).filter(|row| id(row) == id(&value)) {
            if old != value {
                rows.set_row_data(index, value);
            }
            continue;
        }
        if let Some(previous) = ((index + 1)..rows.row_count()).find(|&row| {
            rows.row_data(row)
                .is_some_and(|entry| id(&entry) == id(&value))
        }) {
            rows.remove(previous);
        }
        rows.insert(index, value);
    }
    while rows.row_count() > count {
        rows.remove(rows.row_count() - 1);
    }
    true
}

fn reconcile_page(current: PageData, mut next: PageData) -> Option<PageData> {
    if next.status == PageStatus::Ready
        && current.status == PageStatus::Ready
        && (current.rows == next.rows
            || reconcile_rows(
                &current.rows,
                next.rows.iter(),
                next.rows.row_count(),
                |row| &row.id,
            ))
    {
        if next.empty == current.empty && next.summary == current.summary {
            return None;
        }
        next.rows = current.rows;
    }
    Some(next)
}

fn ready(empty: &str, rows: impl IntoIterator<Item = PageRow>) -> PageData {
    PageData {
        status: PageStatus::Ready,
        empty: empty.into(),
        rows: ModelRc::new(VecModel::from(rows.into_iter().collect::<Vec<_>>())),
        ..Default::default()
    }
}

#[cfg(test)]
mod page_tests {
    use super::*;

    #[test]
    fn opening_a_log_filter_requires_a_fresh_clear_confirmation() {
        let mut view = ActivityView::default();
        assert!(!view.confirms(ActivityOperation::ClearLogs));
        view.cancel_log_clear();
        assert!(!view.confirms(ActivityOperation::ClearLogs));
        assert!(view.confirms(ActivityOperation::ClearLogs));
    }

    #[test]
    fn dismissing_log_search_releases_the_filter_and_clear_confirmation() {
        let mut view = ActivityView {
            page: Some(ApplicationPage::Logs),
            log_query: "previous".into(),
            index: 3,
            ..Default::default()
        };
        view.set_log_search("");
        assert!(view.log_query.is_empty());
        assert_eq!(view.index, 0);
        view.confirmation = Some((
            ActivityOperation::ClearLogs,
            Instant::now() + CONFIRM_WINDOW,
        ));
        view.next_read = Some(Instant::now() + ACTIVITY_INTERVAL);
        view.set_log_search("");
        assert!(view.confirmation.is_none() && view.next_read.is_none());
    }

    #[cfg(desktop)]
    #[test]
    fn connection_menu_tracks_original_incarnation_without_requiring_a_start() {
        let mut view = ActivityView {
            core_generation: Some(7),
            ..Default::default()
        };
        let mut entry = ConnectionEntry {
            id: "same".into(),
            ..Default::default()
        };
        let live = view.row_stamp(&entry, None);
        assert!(!live.is_empty());
        entry.download = Some(500);
        assert_eq!(live, view.row_stamp(&entry, None));
        view.frozen = Some(FrozenConnections {
            close_generation: Some(7),
            entries: vec![entry.clone()],
            observed_ms: 45,
        });
        assert_ne!(live, view.row_stamp(&entry, None));
        view.frozen = None;
        entry.start = Some("replacement".into());
        assert_ne!(live, view.row_stamp(&entry, None));
        let ended = view.row_stamp(&entry, Some(42));
        view.details = Some((entry.id.clone(), Some(ended.clone())));
        assert!(view
            .select_connections([(&entry, Some(42))], None, 0)
            .details
            .is_some());
        assert!(view
            .select_connections([(&entry, Some(43))], None, 0)
            .details
            .is_none());
        view.core_generation = Some(8);
        assert_ne!(ended, view.row_stamp(&entry, Some(42)));
    }

    #[cfg(desktop)]
    #[test]
    fn switching_connection_tabs_keeps_pause_without_reusing_the_previous_rows() {
        let mut view = ActivityView {
            scope: ConnectionActivityScope::Active,
            paused: true,
            frozen: Some(FrozenConnections {
                entries: vec![ConnectionEntry::default()],
                close_generation: Some(7),
                observed_ms: 42,
            }),
            listed_ids: vec!["old".into()],
            details: Some(("old".into(), None)),
            close_ids: vec!["old".into()],
            close_generation: Some(7),
            ..Default::default()
        };
        // Leaving the screen parks the reader but must not navigate away
        // from the paused connection or its open details.
        view.confirmation = Some((ActivityOperation::CloseAll, Instant::now() + CONFIRM_WINDOW));
        view.park_reads();
        assert!(view.confirmation.is_none());
        assert!(view.close_ids.is_empty() && view.close_generation.is_none());
        assert!(view.paused && view.frozen.is_some());
        assert_eq!(view.details.as_ref().unwrap().0, "old");
        assert_eq!(view.listed_ids, ["old"]);
        for scope in [
            ConnectionActivityScope::Ended,
            ConnectionActivityScope::Top,
            ConnectionActivityScope::Active,
        ] {
            view.set_scope(scope);
            assert!(view.paused);
            assert!(view.frozen.is_none());
            assert!(view.listed_ids.is_empty() && view.close_ids.is_empty());
            assert!(view.details.is_none() && view.close_generation.is_none());
        }
        view.invalidate_connection_session();
        assert!(!view.paused);
    }

    #[test]
    fn active_rows_ignore_counter_recency_even_when_sort_values_tie() {
        let entry = |id: &str, time: i64| ConnectionEntry {
            id: id.into(),
            start: created_at_to_rfc3339(time),
            ..Default::default()
        };
        let a = entry("a", 1_800_000_000);
        let b = entry("b", 1_800_000_000);
        let later = entry("0", 1_800_000_001);
        for sort in [0, 6] {
            let view = ActivityView {
                scope: ConnectionActivityScope::Active,
                sort,
                ..Default::default()
            };
            for input in [[&b, &a, &later], [&later, &a, &b]] {
                let rows = view.select_connections(input.map(|entry| (entry, None)), None, 0);
                let ids: Vec<_> = rows
                    .entries
                    .iter()
                    .map(|(entry, _)| entry.id.as_str())
                    .collect();
                assert_eq!(ids, ["a", "b", "0"]);
            }
        }
    }

    #[test]
    fn returning_to_active_keeps_rate_samples_only_for_the_same_live_session() {
        let mut view = ActivityView {
            scope: ConnectionActivityScope::Active,
            ..Default::default()
        };
        let mut entry = ConnectionEntry {
            id: "live".into(),
            start: Some("first".into()),
            download: Some(100),
            upload: Some(0),
            ..Default::default()
        };
        let start = Instant::now();
        view.rates.sample(start, std::iter::once(&entry));
        view.set_scope(ConnectionActivityScope::Ended);
        view.set_scope(ConnectionActivityScope::Active);
        entry.download = Some(500);
        view.rates
            .sample(start + Duration::from_secs(2), std::iter::once(&entry));
        assert_eq!(view.rates.rate(&entry), Some(200));
        view.invalidate_connection_session();
        assert_eq!(view.rates.rate(&entry), None);
    }

    #[test]
    fn replacement_session_requires_a_fresh_confirmation_and_row_selection() {
        let mut view = ActivityView {
            listed_ids: vec!["old".into()],
            details: Some(("old".into(), None)),
            close_generation: Some(7),
            close_ids: vec!["old".into()],
            ..Default::default()
        };
        assert!(!view.confirms(ActivityOperation::CloseAll));
        view.invalidate_connection_session();
        assert!(view.listed_ids.is_empty());
        assert!(view.details.is_none());
        assert!(view.close_ids.is_empty());
        assert_eq!(view.close_generation, None);
        assert!(!view.confirms(ActivityOperation::CloseAll));
        assert!(view.confirms(ActivityOperation::CloseAll));
    }

    #[test]
    fn history_duration_sort_uses_each_connection_end_time() {
        let entry = |id: &str, start: &str| ConnectionEntry {
            id: id.into(),
            start: Some(start.into()),
            ..Default::default()
        };
        let early = entry("early", "2026-12-23T10:00:00.000Z");
        let later = entry("later", "2026-12-23T10:01:00.000Z");
        let end = |entry: &ConnectionEntry, seconds: u64| {
            let start = crate::runtime::subscription_scheduler::rfc3339_to_epoch_ms(
                entry.start.as_deref().unwrap(),
            )
            .unwrap();
            Some((start + seconds * 1_000) as i64 * 1_000_000)
        };
        let entries = [(&early, end(&early, 30)), (&later, end(&later, 120))];
        let view = ActivityView {
            sort: 7,
            descending: true,
            ..Default::default()
        };
        let rows = view.select_connections(entries, None, 0);
        assert_eq!(rows.entries[0].0.id, "later");
        let view = ActivityView {
            descending: false,
            ..view
        };
        let rows = view.select_connections(entries, None, 0);
        assert_eq!(rows.entries[0].0.id, "early");
    }

    #[test]
    fn source_only_activity_keeps_the_observed_source_in_details() {
        let entry = ConnectionEntry {
            metadata: Some(polaris_stats_engine::ConnectionMetadata {
                source_ip: Some("2001:db8::5".into()),
                source_port: Some("3030".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let page = connection_details((entry, None), &[], Lang::EnUS, None, false, 0);
        assert_eq!(page.rows.row_count(), 2);
        let source = page.rows.row_data(1).unwrap();
        assert_eq!(source.title, "Source IP");
        assert_eq!(source.detail, "[2001:db8::5]:3030");
        assert!(source.id.is_empty() && source.action.is_empty());
    }

    #[test]
    fn activity_details_distinguish_live_speed_from_closed_time() {
        let mut entry = ConnectionEntry {
            id: "one".into(),
            metadata: Some(polaris_stats_engine::ConnectionMetadata {
                network: Some("udp".into()),
                host: Some("example.org".into()),
                inbound_type: Some("Tun".into()),
                ..Default::default()
            }),
            start: Some("2026-12-23T10:00:00.000Z".into()),
            upload: Some(1),
            download: Some(2),
            ..Default::default()
        };
        let started = crate::runtime::subscription_scheduler::rfc3339_to_epoch_ms(
            entry.start.as_deref().unwrap(),
        )
        .unwrap();
        let sampled = Instant::now();
        let mut rates = connection_display::ConnectionRates::default();
        rates.sample(sampled, std::iter::once(&entry));
        entry.download = Some(32_770);
        rates.sample(sampled + Duration::from_secs(1), std::iter::once(&entry));
        let rate = rates.directional_rate(&entry);
        assert!(rate.is_some());

        let details = |closed_at| -> Vec<_> {
            let data = connection_details(
                (entry.clone(), closed_at),
                &rule_subjects(&entry, false),
                Lang::EnUS,
                rate,
                false,
                started + 121_000,
            );
            data.rows.iter().collect()
        };
        let live = details(None);
        let (expected_traffic, expected_speed) = if cfg!(desktop) {
            ("32.0 KB", "↓ 32.0 KB/s · ↑ 0 B/s")
        } else {
            ("32771 B", "32768 B/s")
        };
        let host_rows: Vec<_> = live
            .iter()
            .filter(|row| row.title == "example.org")
            .collect();
        assert_eq!(host_rows.len(), if cfg!(desktop) { 1 } else { 2 });
        assert_eq!(host_rows.last().unwrap().id, "domain");
        let no_subjects =
            connection_details((entry.clone(), None), &[], Lang::EnUS, None, false, started);
        assert_eq!(no_subjects.rows.row_data(0).unwrap().title, "example.org");
        assert!(live
            .iter()
            .any(|row| row.title == "Type" && row.detail == "udp/Tun"));
        assert!(live
            .iter()
            .any(|row| row.title == "Duration" && row.detail == "2m"));
        assert!(live
            .iter()
            .any(|row| row.title == "Traffic" && row.detail == expected_traffic));
        assert!(live
            .iter()
            .any(|row| row.title == "Speed" && row.detail == expected_speed));
        assert!(!live.iter().any(|row| row.title == "Ended"));

        let ended = details(Some((started + 65_000) as i64));
        assert!(ended
            .iter()
            .any(|row| row.title == "Duration" && row.detail == "1m"));
        assert!(ended
            .iter()
            .any(|row| row.title == "Ended" && row.detail == "2026-12-23T10:01:05.000Z"));
        assert!(!ended.iter().any(|row| row.title == "Speed"));
    }

    #[test]
    fn reconciles_telemetry_rows_inside_the_published_page_model() {
        let row = |id: &str, value: &str| PageRow {
            id: id.into(),
            value: value.into(),
            ..Default::default()
        };
        let page = ready("", [row("only", "before"), row("previous", "same")]);
        let published = page.rows.clone();
        let reordered = ready("", [row("new", "new"), row("only", "after")]);
        assert!(
            reconcile_page(page, reordered).is_none(),
            "the owning page model is retained"
        );
        assert_eq!(published.row_count(), 2);
        assert_eq!(published.row_data(0).unwrap().id, "new");
        assert_eq!(published.row_data(1).unwrap().id, "only");
        assert_eq!(published.row_data(1).unwrap().value, "after");
    }
}
