//! Translate actions on the shared Slint surface into the host's intents.
//! The host owns admission, confirmation, cancellation, and action receipts.

use crate::CoexReportAction;
use crate::PendingAction;
use crate::{
    ActivityOperation, AndroidUpdateAction, AppearanceTheme, ApplicationPage, BackupAction,
    ChromeBox, ConnectionAction, ConnectionActivityScope, ConnectionSubjectAction, Dashboard,
    DesktopSettingsAction, MeshAction, MeshDraft, MobileDock, MobileNavigation, NetworkListAction,
    NetworkSettingField, NodeEditorAction, NodeMeasurementRecoveryAction, RoutingConditionChoices,
    RoutingConditionDraft, RoutingEntityDraft, RoutingEntityField, RoutingEntityKind,
    RoutingFieldKind, RoutingPickerAction, RoutingRuleDraft, RoutingSection, SubscriptionAction,
    SubscriptionDraft,
};
use polaris_application_ui::mobile_chrome::{
    companion_dock, dock_targets, navigation, ChromeBacking, DockEdge, GeometryError,
    NavigationInput, NavigationPlan, Rect,
};
use slint::{ComponentHandle, Model, ModelExt, ModelRc, VecModel};

mod flow_interaction;
mod log_highlight;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoutingRuleIdentity {
    pub section: RoutingSection,
    pub id: String,
    pub saved_revision: u64,
    pub saved_version: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoutingRuleEdit {
    pub identity: RoutingRuleIdentity,
    pub staged_revision: Option<u64>,
    pub duplicate_staged_revision: Option<u64>,
    pub name: String,
    pub conditions: Vec<(String, String)>,
    pub match_all: bool,
    pub effect: String,
    pub dns_fallback: Option<String>,
    pub dns_records: DnsPredefinedDraft,
    pub profile: String,
    pub placement: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DnsPredefinedDraft {
    pub rcode: String,
    pub answers: String,
    pub authority: String,
    pub additional: String,
}

impl RoutingRuleIdentity {
    fn from_draft(draft: &RoutingRuleDraft) -> Option<Self> {
        Some(Self {
            section: draft.section,
            id: draft.id.to_string(),
            saved_revision: draft.saved_revision.parse().ok()?,
            saved_version: draft.saved_version.to_string(),
        })
    }
}

impl RoutingRuleEdit {
    pub fn open_editor(ui: &Dashboard, draft: RoutingRuleDraft) {
        let initial = Self::contents(&draft);
        ui.on_routing_rule_dirty(move |draft| Self::contents(&draft) != initial);
        ui.set_routing_rule_draft(draft);
    }

    fn contents(draft: &RoutingRuleDraft) -> Option<Self> {
        let mut edit = Self::from_draft(draft)?;
        // Revisions can advance when an inline network scene is saved.
        edit.identity = RoutingRuleIdentity::default();
        edit.staged_revision = None;
        edit.name = edit.name.trim().to_owned();
        for (_, values) in &mut edit.conditions {
            *values = values.trim().to_owned();
        }
        Some(edit)
    }

    fn from_draft(draft: &RoutingRuleDraft) -> Option<Self> {
        let identity = RoutingRuleIdentity::from_draft(draft)?;
        if !draft.duplicate_staged_revision.is_empty() {
            return Some(Self {
                identity,
                duplicate_staged_revision: Some(draft.duplicate_staged_revision.parse().ok()?),
                ..Self::default()
            });
        }
        let choice = |model: &ModelRc<slint::SharedString>, index: i32| {
            model
                .row_data(index.try_into().ok()?)
                .map(|id| id.to_string())
        };
        Some(Self {
            identity,
            staged_revision: if draft.staged_revision.is_empty() {
                None
            } else {
                Some(draft.staged_revision.parse().ok()?)
            },
            duplicate_staged_revision: None,
            name: draft.name.to_string(),
            conditions: draft
                .conditions
                .iter()
                .map(|condition| {
                    let kind = if condition.retained_type.is_empty() {
                        choice(&draft.condition_types.ids, condition.kind)?
                    } else {
                        condition.retained_type.to_string()
                    };
                    Some((kind, condition.values.to_string()))
                })
                .collect::<Option<_>>()?,
            match_all: draft.match_all,
            effect: choice(&draft.effects.ids, draft.target)?,
            dns_fallback: choice(&draft.fallbacks.ids, draft.fallback),
            dns_records: DnsPredefinedDraft {
                rcode: draft.rcode.to_string(),
                answers: draft.dns_answer.to_string(),
                authority: draft.dns_authority.to_string(),
                additional: draft.dns_additional.to_string(),
            },
            profile: choice(&draft.profiles.ids, draft.profile)?,
            placement: choice(&draft.positions.ids, draft.placement)?,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RoutingEntityIdentity {
    pub kind: RoutingEntityKind,
    pub id: String,
    pub saved_revision: u64,
    pub saved_version: String,
    pub row_stage_revision: Option<u64>,
    pub from_row: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RoutingEntityEdit {
    pub identity: RoutingEntityIdentity,
    pub fields: Vec<(String, String)>,
}

impl RoutingEntityIdentity {
    fn from_draft(draft: &RoutingEntityDraft) -> Option<Self> {
        Some(Self {
            kind: draft.kind,
            id: draft.id.to_string(),
            saved_revision: draft.saved_revision.parse().ok()?,
            saved_version: draft.saved_version.to_string(),
            row_stage_revision: if draft.row_stage_revision.is_empty() {
                None
            } else {
                Some(draft.row_stage_revision.parse().ok()?)
            },
            from_row: !draft.open,
        })
    }
}

impl RoutingEntityEdit {
    pub fn open_editor(ui: &Dashboard, draft: RoutingEntityDraft) {
        if matches!(
            draft.kind,
            RoutingEntityKind::Application | RoutingEntityKind::Resource
        ) {
            let contents = |draft: &RoutingEntityDraft| {
                Self::from_draft(draft).map(|mut edit| {
                    for (_, value) in &mut edit.fields {
                        *value = value.trim().to_owned();
                    }
                    edit.fields
                })
            };
            let initial = contents(&draft);
            ui.on_routing_entity_dirty(move |draft| contents(&draft) != initial);
        }
        ui.set_routing_entity_draft(draft);
    }

    fn from_draft(draft: &RoutingEntityDraft) -> Option<Self> {
        let mut fields = Vec::new();
        for field in draft
            .fields
            .iter()
            .filter(|field| field_applies(draft, field))
        {
            // A hidden alternative is kept editable but never submitted.
            let value = match field.kind {
                RoutingFieldKind::Text | RoutingFieldKind::Lines => field.text.to_string(),
                RoutingFieldKind::Toggle => field.checked.to_string(),
                RoutingFieldKind::Ordered => field
                    .members
                    .iter()
                    .map(|member| member.id.to_string())
                    .collect::<Vec<_>>()
                    .join("\n"),
                RoutingFieldKind::Choice => field
                    .choices
                    .ids
                    .row_data(usize::try_from(field.selected).unwrap_or(usize::MAX))?
                    .to_string(),
                RoutingFieldKind::WifiNames => {
                    fields.extend(
                        field
                            .wifi_names
                            .iter()
                            .map(|name| (field.id.to_string(), name.to_string())),
                    );
                    continue;
                }
            };
            fields.push((field.id.to_string(), value));
        }
        Some(Self {
            identity: RoutingEntityIdentity::from_draft(draft)?,
            fields,
        })
    }
}

fn field_matches(draft: &RoutingEntityDraft, field: &RoutingEntityField) -> bool {
    field.visibility_field < 0
        || draft
            .fields
            .row_data(field.visibility_field as usize)
            .is_some_and(|source| {
                (field.visibility_choice
                    ..=field.visibility_choice.max(field.visibility_last_choice))
                    .contains(&source.selected)
            })
}

fn field_applies(draft: &RoutingEntityDraft, field: &RoutingEntityField) -> bool {
    field_matches(draft, field)
        && (field.visibility_field < 0
            || draft
                .fields
                .row_data(field.visibility_field as usize)
                .is_some_and(|controller| field_matches(draft, &controller)))
}

#[derive(Clone, Debug, PartialEq)]
pub struct RoutingPickerIntent {
    pub action: RoutingPickerAction,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HomePickerIntent {
    Opened,
    Search(String),
    ToggleGroup(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PageIntent {
    Connect,
    Disconnect,
    CancelConnect,
    Pending(PendingIntent),
    ApplyPending,
    ResetPending,
    SelectNode(String),
    SelectHomeNode(String),
    HomePicker(HomePickerIntent),
    SelectAutoScope(ApplicationPage, String),
    MeasureNode(String),
    MeasureSelectedNodes(Vec<String>),
    MeasureCurrentNode(String),
    MeasureAllNodes,
    MeasureVisibleNodes(Vec<String>),
    RecoverMeasurement(NodeMeasurementRecoveryAction, String),
    MeasureNodeGroup(String),
    StopMeasurement(String),
    SearchNodes(String),
    LocateCurrentNode,
    ChangeNodeScope(String),
    ChangeNodeView(bool),
    ChangeNodeProtocol(String),
    ChangeNodeListSort(String),
    ChangeNodeSort(bool),
    CloseConnection(String),
    ChangeConnectionActivityScope(ConnectionActivityScope),
    SearchConnectionActivity(String),
    ToggleConnectionActivityPause,
    Activity(ActivityIntent),
    Backup(BackupIntent),
    Subscription(SubscriptionIntent),
    SubscriptionSettings(SubscriptionSettingsIntent),
    Mesh(MeshIntent),
    Taildrop(TaildropIntent),
    NodeEditor(NodeEditorIntent),
    CheckForUpdate,
    AndroidUpdate(AndroidUpdateAction, bool),
    CheckNetwork,
    FilterHomeRule(String),
    ChangeLanguage(i32),
    ChangeTheme(AppearanceTheme),
    DesktopSettings(DesktopSettingsIntent),
    NetworkSettings(NetworkSettingsIntent),
    CoexReport(CoexReportAction, i32, i32),
    OpenDashboard,
    CopyDashboardConnection,
    RefreshDashboardAssets,
    EditRoutingEntity {
        kind: RoutingEntityKind,
        id: String,
    },
    RoutingPicker(RoutingPickerIntent),
    SaveRoutingEntity(RoutingEntityEdit),
    DeleteRoutingEntity(RoutingEntityIdentity),
    EditRoutingRule {
        section: RoutingSection,
        id: String,
    },
    SaveRoutingRule(RoutingRuleEdit),
    DeleteRoutingRule(RoutingRuleIdentity, u64),
    MoveRoutingRule {
        identity: RoutingRuleIdentity,
        delta: i32,
        staged_revision: u64,
    },
    RefreshRuleResource {
        id: String,
        saved_revision: u64,
        saved_version: String,
    },
    ToggleRouting {
        section: RoutingSection,
        id: String,
        expected_enabled: bool,
        saved_revision: u64,
        saved_version: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct SubscriptionIntent {
    pub action: SubscriptionAction,
    pub id: String,
    pub draft: SubscriptionDraft,
    pub replacement: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubscriptionSettingsIntent {
    pub setting: crate::SubscriptionSetting,
    pub value: String,
}

#[derive(Clone, PartialEq)]
pub struct NodeEditorIntent {
    pub action: NodeEditorAction,
    pub key: String,
    pub value: String,
}

impl std::fmt::Debug for NodeEditorIntent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeEditorIntent")
            .field("action", &self.action)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq)]
pub struct TaildropIntent {
    pub action: crate::TaildropAction,
    pub id: String,
    pub detail: String,
}

impl std::fmt::Debug for TaildropIntent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaildropIntent")
            .field("action", &self.action)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq)]
pub struct MeshIntent {
    pub action: MeshAction,
    pub id: String,
    pub draft: MeshDraft,
}

impl std::fmt::Debug for MeshIntent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MeshIntent")
            .field("action", &self.action)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum BackupIntent {
    Action(BackupAction),
    Toggle(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct DesktopSettingsIntent {
    pub action: DesktopSettingsAction,
    pub enabled: bool,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NetworkSettingsIntent {
    pub field: NetworkSettingField,
    pub list: Option<(NetworkListAction, usize)>,
    pub entry_id: String,
    pub value: String,
    pub submit: bool,
    pub discard_draft: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ActivityIntent {
    TopLimit(i32),
    Sort(i32),
    ReverseSort,
    Page(i32),
    Inspect(String),
    RowSubject {
        id: String,
        stamp: String,
        kind: String,
        value: String,
        action: ConnectionSubjectAction,
    },
    CreateRule(String),
    SearchRule(String),
    CopySubject(String),
    DismissDetails,
    InspectHomeHost(String),
    ChooseHomeRule(String),
    DismissHomeRule,
    LogSearch(String),
    LogFilter(i32, i32),
    CaptureLogLevel(i32),
    Operation(ActivityOperation),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PendingIntent {
    pub action: PendingAction,
    pub ticket: String,
    pub row: i32,
}

pub fn bind_page_intents(ui: &Dashboard, dispatch: impl Fn(PageIntent) + 'static) {
    ui.global::<crate::PolicyKeys>()
        .on_step(crate::policy::step);
    ui.on_home_flow_highlight(flow_interaction::highlight);
    ui.on_log_text_highlight(log_highlight::highlight);
    ui.on_routing_app_initial(|name| {
        name.trim().chars().next().map_or_else(
            || "?".into(),
            |letter| letter.to_uppercase().to_string().into(),
        )
    });
    let dispatch = std::rc::Rc::new(dispatch);
    let send = dispatch.clone();
    ui.on_node_editor_requested(move |action, key, value| {
        send(PageIntent::NodeEditor(NodeEditorIntent {
            action,
            key: key.to_string(),
            value: value.to_string(),
        }));
    });
    let send = dispatch.clone();
    ui.on_taildrop_requested(move |action, id, detail| {
        send(PageIntent::Taildrop(TaildropIntent {
            action,
            id: id.to_string(),
            detail: detail.to_string(),
        }));
    });
    let send = dispatch.clone();
    ui.on_mesh_action(move |action, id, draft| {
        send(PageIntent::Mesh(MeshIntent {
            action,
            id: id.to_string(),
            draft,
        }));
    });
    let send = dispatch.clone();
    ui.on_subscription_action(move |action, id, draft, index| {
        send(PageIntent::Subscription(SubscriptionIntent {
            action,
            id: id.to_string(),
            draft,
            replacement: index.try_into().ok(),
        }));
    });
    let send = dispatch.clone();
    ui.on_connection_requested(move |action| {
        let intent = match action {
            ConnectionAction::Unavailable => return,
            ConnectionAction::Connect | ConnectionAction::Reconnect => PageIntent::Connect,
            ConnectionAction::Disconnect => PageIntent::Disconnect,
            ConnectionAction::CancelConnect => PageIntent::CancelConnect,
        };
        send(intent);
    });

    let send = dispatch.clone();
    ui.on_pending_requested(move |action, ticket, row| {
        send(PageIntent::Pending(PendingIntent {
            action,
            ticket: ticket.to_string(),
            row,
        }));
    });
    let send = dispatch.clone();
    ui.on_apply_requested(move || send(PageIntent::ApplyPending));
    let send = dispatch.clone();
    ui.on_reset_requested(move || send(PageIntent::ResetPending));
    let send = dispatch.clone();
    ui.on_node_select_requested(move |id| send(PageIntent::SelectNode(id.to_string())));
    let send = dispatch.clone();
    ui.on_home_node_select_requested(move |id| send(PageIntent::SelectHomeNode(id.to_string())));
    let send = dispatch.clone();
    ui.on_home_picker_opened(move || send(PageIntent::HomePicker(HomePickerIntent::Opened)));
    let send = dispatch.clone();
    ui.on_home_picker_search_edited(move |query| {
        send(PageIntent::HomePicker(HomePickerIntent::Search(
            query.to_string(),
        )))
    });
    let send = dispatch.clone();
    ui.on_home_picker_group_toggled(move |id| {
        send(PageIntent::HomePicker(HomePickerIntent::ToggleGroup(
            id.to_string(),
        )))
    });
    let send = dispatch.clone();
    ui.on_auto_scope_requested(move |page, id| {
        send(PageIntent::SelectAutoScope(page, id.to_string()))
    });
    let send = dispatch.clone();
    ui.on_node_measure_requested(move |id| send(PageIntent::MeasureNode(id.to_string())));
    let send = dispatch.clone();
    ui.on_measure_current_node_requested(move |id| {
        send(PageIntent::MeasureCurrentNode(id.to_string()))
    });
    let send = dispatch.clone();
    let view = ui.as_weak();
    ui.on_measure_all_nodes_requested(move || {
        let Some(ui) = view.upgrade() else { return };
        let run = ui.get_home_node_controls().stoppable_run;
        send(if run.is_empty() {
            PageIntent::MeasureAllNodes
        } else {
            PageIntent::StopMeasurement(run.to_string())
        });
    });
    let send = dispatch.clone();
    ui.on_measure_node_group_requested(move |scope| {
        send(PageIntent::MeasureNodeGroup(scope.to_string()))
    });
    let send = dispatch.clone();
    let view = ui.as_weak();
    ui.on_measure_visible_nodes_requested(move || {
        let Some(ui) = view.upgrade() else { return };
        let ids = ui
            .get_node_measurable_ids()
            .iter()
            .filter(|id| !id.is_empty())
            .map(|id| id.to_string())
            .collect();
        send(PageIntent::MeasureVisibleNodes(ids));
    });
    let send = dispatch.clone();
    ui.on_node_measurement_recovery_requested(move |action, run_id| {
        send(PageIntent::RecoverMeasurement(action, run_id.to_string()));
    });
    let send = dispatch.clone();
    ui.on_node_search_edited(move |search| send(PageIntent::SearchNodes(search.to_string())));
    let send = dispatch.clone();
    ui.on_node_locate_requested(move || send(PageIntent::LocateCurrentNode));
    let send = dispatch.clone();
    ui.on_node_scope_requested(move |id| send(PageIntent::ChangeNodeScope(id.to_string())));
    let send = dispatch.clone();
    ui.on_node_view_requested(move |list| send(PageIntent::ChangeNodeView(list)));
    let send = dispatch.clone();
    ui.on_node_protocol_requested(move |id| send(PageIntent::ChangeNodeProtocol(id.to_string())));
    let send = dispatch.clone();
    ui.on_node_list_sort_requested(move |id| send(PageIntent::ChangeNodeListSort(id.to_string())));
    let send = dispatch.clone();
    ui.on_node_sort_requested(move |by_latency| send(PageIntent::ChangeNodeSort(by_latency)));
    let send = dispatch.clone();
    ui.on_connection_close_requested(move |id| send(PageIntent::CloseConnection(id.to_string())));
    let send = dispatch.clone();
    ui.on_connection_activity_scope_requested(move |scope| {
        send(PageIntent::ChangeConnectionActivityScope(scope))
    });
    let send = dispatch.clone();
    ui.on_connection_activity_search_edited(move |search| {
        send(PageIntent::SearchConnectionActivity(search.to_string()))
    });
    let send = dispatch.clone();
    ui.on_connection_activity_pause_requested(move || {
        send(PageIntent::ToggleConnectionActivityPause)
    });
    let send = dispatch.clone();
    ui.on_activity_top_limit_requested(move |limit| {
        send(PageIntent::Activity(ActivityIntent::TopLimit(limit)));
    });
    let send = dispatch.clone();
    ui.on_activity_sort_requested(move |index| {
        send(PageIntent::Activity(ActivityIntent::Sort(index)))
    });
    let send = dispatch.clone();
    ui.on_activity_sort_direction_requested(move || {
        send(PageIntent::Activity(ActivityIntent::ReverseSort))
    });
    let send = dispatch.clone();
    ui.on_activity_page_requested(move |direction| {
        send(PageIntent::Activity(ActivityIntent::Page(direction)))
    });
    let send = dispatch.clone();
    ui.on_activity_inspect_requested(move |id| {
        send(PageIntent::Activity(ActivityIntent::Inspect(
            id.to_string(),
        )))
    });
    let send = dispatch.clone();
    ui.on_activity_row_action_requested(move |id, stamp, kind, value, action| {
        send(PageIntent::Activity(ActivityIntent::RowSubject {
            id: id.to_string(),
            stamp: stamp.to_string(),
            kind: kind.to_string(),
            value: value.to_string(),
            action,
        }))
    });
    let send = dispatch.clone();
    ui.on_activity_create_rule_requested(move |kind| {
        send(PageIntent::Activity(ActivityIntent::CreateRule(
            kind.to_string(),
        )))
    });
    let send = dispatch.clone();
    ui.on_activity_rule_search_edited(move |search| {
        send(PageIntent::Activity(ActivityIntent::SearchRule(
            search.to_string(),
        )))
    });
    let send = dispatch.clone();
    ui.on_activity_copy_subject_requested(move |id| {
        send(PageIntent::Activity(ActivityIntent::CopySubject(
            id.to_string(),
        )));
    });
    let send = dispatch.clone();
    ui.on_activity_dismiss_details_requested(move || {
        send(PageIntent::Activity(ActivityIntent::DismissDetails))
    });
    let send = dispatch.clone();
    ui.on_home_host_rule_requested(move |host| {
        send(PageIntent::Activity(ActivityIntent::InspectHomeHost(
            host.to_string(),
        )));
    });
    let send = dispatch.clone();
    ui.on_home_rule_choice_requested(move |id| {
        send(PageIntent::Activity(ActivityIntent::ChooseHomeRule(
            id.to_string(),
        )));
    });
    let send = dispatch.clone();
    ui.on_home_rule_dismissed(move || send(PageIntent::Activity(ActivityIntent::DismissHomeRule)));
    let send = dispatch.clone();
    ui.on_activity_log_search_edited(move |search| {
        send(PageIntent::Activity(ActivityIntent::LogSearch(
            search.to_string(),
        )))
    });
    let send = dispatch.clone();
    ui.on_activity_log_filter_requested(move |level, source| {
        send(PageIntent::Activity(ActivityIntent::LogFilter(
            level, source,
        )))
    });
    let send = dispatch.clone();
    ui.on_activity_log_capture_requested(move |level| {
        send(PageIntent::Activity(ActivityIntent::CaptureLogLevel(level)));
    });
    let send = dispatch.clone();
    ui.on_activity_operation_requested(move |operation| {
        send(PageIntent::Activity(ActivityIntent::Operation(operation)))
    });
    let send = dispatch.clone();
    ui.on_backup_requested(move |action| send(PageIntent::Backup(BackupIntent::Action(action))));
    let send = dispatch.clone();
    ui.on_backup_choice_toggled(move |id| {
        send(PageIntent::Backup(BackupIntent::Toggle(id.to_string())));
    });
    let send = dispatch.clone();
    ui.on_check_for_update(move || send(PageIntent::CheckForUpdate));
    let send = dispatch.clone();
    ui.on_android_update_requested(move |action, enabled| {
        send(PageIntent::AndroidUpdate(action, enabled))
    });
    let send = dispatch.clone();
    ui.on_network_check_requested(move || send(PageIntent::CheckNetwork));
    let send = dispatch.clone();
    let view = ui.as_weak();
    ui.on_home_rule_hit_requested(move |id| {
        if !id.is_empty()
            && view
                .upgrade()
                .is_some_and(|ui| ui.get_home_context_active() && ui.get_home_rule_filter_enabled())
        {
            send(PageIntent::FilterHomeRule(id.to_string()));
        }
    });
    let send = dispatch.clone();
    ui.on_language_requested(move |language| send(PageIntent::ChangeLanguage(language)));
    let send = dispatch.clone();
    ui.on_theme_requested(move |theme| send(PageIntent::ChangeTheme(theme)));
    let send = dispatch.clone();
    ui.on_desktop_settings_requested(move |action, enabled, text| {
        send(PageIntent::DesktopSettings(DesktopSettingsIntent {
            action,
            enabled,
            text: text.to_string(),
        }));
    });
    let send = dispatch.clone();
    ui.on_subscription_setting_requested(move |setting, value| {
        send(PageIntent::SubscriptionSettings(
            SubscriptionSettingsIntent {
                setting,
                value: value.to_string(),
            },
        ));
    });
    let send = dispatch.clone();
    ui.on_network_setting_requested(move |field, entry_id, value, submit, discard_draft| {
        send(PageIntent::NetworkSettings(NetworkSettingsIntent {
            field,
            list: None,
            entry_id: entry_id.to_string(),
            value: value.to_string(),
            submit,
            discard_draft,
        }));
    });
    let send = dispatch.clone();
    ui.on_network_list_requested(move |field, action, index, value| {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        send(PageIntent::NetworkSettings(NetworkSettingsIntent {
            field,
            list: Some((action, index)),
            entry_id: index.to_string(),
            value: value.to_string(),
            submit: matches!(action, NetworkListAction::Save | NetworkListAction::Remove),
            discard_draft: action == NetworkListAction::Cancel,
        }));
    });
    let send = dispatch.clone();
    ui.on_coex_report_requested(move |action, section, table| {
        send(PageIntent::CoexReport(action, section, table));
    });
    let send = dispatch.clone();
    ui.on_open_dashboard_requested(move || send(PageIntent::OpenDashboard));
    let send = dispatch.clone();
    ui.on_copy_dashboard_connection_requested(move || send(PageIntent::CopyDashboardConnection));
    let send = dispatch.clone();
    ui.on_refresh_dashboard_assets_requested(move || send(PageIntent::RefreshDashboardAssets));
    let view = ui.as_weak();
    ui.on_edit_dns_member(move |field, action, row| {
        if let Some(ui) = view.upgrade() {
            edit_dns_member(&ui, field, action, row);
        }
    });
    let send = dispatch.clone();
    ui.on_routing_picker_requested(move |action, value| {
        send(PageIntent::RoutingPicker(RoutingPickerIntent {
            action,
            value: value.to_string(),
        }))
    });
    let send = dispatch.clone();
    ui.on_open_routing_entity(move |kind, id| {
        send(PageIntent::EditRoutingEntity {
            kind,
            id: id.to_string(),
        })
    });
    let send = dispatch.clone();
    ui.on_save_routing_entity(move |draft| {
        if let Some(edit) = RoutingEntityEdit::from_draft(&draft) {
            send(PageIntent::SaveRoutingEntity(edit));
        }
    });
    let send = dispatch.clone();
    ui.on_delete_routing_entity(move |draft| {
        if let Some(identity) = RoutingEntityIdentity::from_draft(&draft) {
            send(PageIntent::DeleteRoutingEntity(identity));
        }
    });
    let send = dispatch.clone();
    ui.on_open_routing_rule(move |section, id| {
        send(PageIntent::EditRoutingRule {
            section,
            id: id.to_string(),
        })
    });
    ui.on_routing_placement_stale(|plane, placement| {
        plane.status == crate::PageStatus::Ready
            && placement.strip_prefix("before:").is_some_and(|anchor| {
                plane.rows.model_tracker().track_row_count_changes();
                !(0..plane.rows.row_count()).any(|index| {
                    plane
                        .rows
                        .row_data_tracked(index)
                        .is_some_and(|row| row.id == anchor)
                })
            })
    });
    let send = dispatch.clone();
    ui.on_save_routing_rule(move |draft| {
        if let Some(edit) = RoutingRuleEdit::from_draft(&draft) {
            send(PageIntent::SaveRoutingRule(edit));
        }
    });
    let send = dispatch.clone();
    ui.on_delete_routing_rule(move |draft| {
        if let (Some(identity), Ok(stage)) = (
            RoutingRuleIdentity::from_draft(&draft),
            draft.staged_revision.parse(),
        ) {
            send(PageIntent::DeleteRoutingRule(identity, stage));
        }
    });
    let send = dispatch.clone();
    ui.on_move_routing_rule(move |draft, delta, stage| {
        if let (Some(identity), Ok(staged_revision)) =
            (RoutingRuleIdentity::from_draft(&draft), stage.parse())
        {
            send(PageIntent::MoveRoutingRule {
                identity,
                delta,
                staged_revision,
            });
        }
    });
    ui.on_routing_condition_choices(|draft, row| condition_choices(&draft, row));
    let view = ui.as_weak();
    ui.on_add_routing_condition(move || {
        if let Some(ui) = view.upgrade() {
            update_conditions(&ui, |draft, conditions| {
                if let Some(kind) = condition_choices(draft, -1).indices.row_data(0) {
                    conditions.push(RoutingConditionDraft {
                        kind,
                        ..Default::default()
                    });
                }
            });
        }
    });
    let view = ui.as_weak();
    ui.on_remove_routing_condition(move |index| {
        if let Some(ui) = view.upgrade() {
            update_conditions(&ui, |_, conditions| {
                if conditions.len() > 1 && (0..conditions.len() as i32).contains(&index) {
                    conditions.remove(index as usize);
                }
            });
        }
    });
    let view = ui.as_weak();
    ui.on_change_routing_condition(move |row, kind| {
        if let Some(ui) = view.upgrade() {
            update_conditions(&ui, |draft, conditions| {
                let Some(condition) = usize::try_from(row)
                    .ok()
                    .and_then(|row| conditions.get_mut(row))
                else {
                    return;
                };
                if condition.kind != kind
                    && condition_choices(draft, row)
                        .indices
                        .iter()
                        .any(|x| x == kind)
                {
                    *condition = RoutingConditionDraft {
                        kind,
                        ..Default::default()
                    };
                }
            });
        }
    });
    let send = dispatch.clone();
    ui.on_routing_toggle_requested(move |section, id, expected_enabled, revision, version| {
        if let Ok(saved_revision) = revision.parse() {
            send(PageIntent::ToggleRouting {
                section,
                id: id.to_string(),
                expected_enabled,
                saved_revision,
                saved_version: version.to_string(),
            });
        }
    });
    ui.on_resource_refresh_requested(move |id, revision, version| {
        if let Ok(saved_revision) = revision.parse() {
            dispatch(PageIntent::RefreshRuleResource {
                id: id.to_string(),
                saved_revision,
                saved_version: version.to_string(),
            });
        }
    });
}

fn edit_dns_member(ui: &Dashboard, index: i32, action: crate::DnsMemberAction, row: i32) {
    let mut draft = ui.get_routing_entity_draft();
    if !draft.open || ui.get_routing_edit_busy() {
        return;
    }
    let (Ok(index), Ok(row)) = (usize::try_from(index), usize::try_from(row)) else {
        return;
    };
    let Some(mut field) = draft.fields.row_data(index) else {
        return;
    };
    if field.kind != RoutingFieldKind::Ordered || !change_member(&mut field, action, row) {
        return;
    }
    draft.fields.set_row_data(index, field);
    draft.dirty = true;
    ui.set_routing_entity_draft(draft);
}

fn change_member(
    field: &mut RoutingEntityField,
    action: crate::DnsMemberAction,
    row: usize,
) -> bool {
    use crate::DnsMemberAction::*;
    let mut members = field.members.iter().collect::<Vec<_>>();
    match action {
        Up if row > 0 && row < members.len() => members.swap(row, row - 1),
        Down if row + 1 < members.len() => members.swap(row, row + 1),
        Add | Remove => {
            // The first option is the prompt. Only unselected enabled servers can be added.
            let mut ids = field.choices.ids.iter().collect::<Vec<_>>();
            let mut labels = field.choices.labels.iter().collect::<Vec<_>>();
            if action == Add {
                if row == 0 || row >= ids.len() {
                    return false;
                }
                members.push(crate::DnsGroupMember {
                    id: ids.remove(row),
                    label: labels.remove(row),
                    available: true,
                });
            } else {
                if row >= members.len() {
                    return false;
                }
                let removed = members.remove(row);
                if removed.available {
                    ids.push(removed.id);
                    labels.push(removed.label);
                }
            }
            field.choices.ids = ModelRc::new(VecModel::from(ids));
            field.choices.labels = ModelRc::new(VecModel::from(labels));
            field.available_count = members.iter().filter(|m| m.available).count() as i32;
        }
        _ => return false,
    }
    field.members = ModelRc::new(VecModel::from(members));
    true
}

fn condition_choices(draft: &RoutingRuleDraft, row: i32) -> RoutingConditionChoices {
    let current = usize::try_from(row)
        .ok()
        .and_then(|row| draft.conditions.row_data(row))
        .map_or(-1, |condition| condition.kind);
    let mut labels = Vec::new();
    let mut indices = Vec::new();
    let mut selected = -1;
    for (index, (id, label)) in draft
        .condition_types
        .ids
        .iter()
        .zip(draft.condition_types.labels.iter())
        .enumerate()
    {
        let kind = index as i32;
        if current == kind {
            selected = indices.len() as i32;
        } else if draft
            .conditions
            .iter()
            .any(|condition| condition.kind == kind || condition.retained_type == id)
        {
            continue;
        }
        labels.push(label);
        indices.push(kind);
    }
    RoutingConditionChoices {
        labels: ModelRc::new(VecModel::from(labels)),
        indices: ModelRc::new(VecModel::from(indices)),
        selected,
    }
}

fn update_conditions(
    ui: &Dashboard,
    change: impl FnOnce(&RoutingRuleDraft, &mut Vec<RoutingConditionDraft>),
) {
    let mut draft = ui.get_routing_rule_draft();
    if draft.open && !ui.get_routing_edit_busy() {
        let mut conditions = draft.conditions.iter().collect::<Vec<_>>();
        change(&draft, &mut conditions);
        if draft.conditions.iter().ne(conditions.iter().cloned()) {
            draft.conditions = ModelRc::new(VecModel::from(conditions));
            draft.can_move_up = false;
            draft.can_move_down = false;
            ui.set_routing_rule_draft(draft);
        }
    }
}

#[cfg(test)]
mod routing_condition_tests {
    use super::*;

    #[test]
    fn dns_member_changes_submit_only_selected_ids_in_the_users_order() {
        use crate::DnsMemberAction::*;
        let mut field = RoutingEntityField {
            id: "members".into(),
            kind: RoutingFieldKind::Ordered,
            choices: crate::RoutingChoices {
                ids: VecModel::from_slice(&["".into(), "a".into(), "b".into()]),
                labels: VecModel::from_slice(&["Add".into(), "A".into(), "B".into()]),
            },
            visibility_field: -1,
            ..Default::default()
        };
        assert!(!change_member(&mut field, Add, 0));
        assert!(change_member(&mut field, Add, 2));
        assert!(change_member(&mut field, Add, 1));
        assert_eq!(field.available_count, 2);
        assert!(!change_member(&mut field, Down, 1));
        assert!(change_member(&mut field, Up, 1));
        assert!(change_member(&mut field, Remove, 0));
        assert_eq!(field.choices.ids.row_data(1).unwrap(), "a");
        assert_eq!(field.available_count, 1);
        assert!(change_member(&mut field, Add, 1));
        let draft = RoutingEntityDraft {
            kind: RoutingEntityKind::DnsGroup,
            fields: VecModel::from_slice(&[field]),
            saved_revision: "1".into(),
            ..Default::default()
        };
        assert_eq!(
            RoutingEntityEdit::from_draft(&draft).unwrap().fields,
            vec![("members".to_owned(), "b\na".to_owned())]
        );
    }

    #[test]
    fn rule_discard_comparison_uses_editable_values_and_owns_its_baseline() {
        let choices = |ids: &[&str]| crate::RoutingChoices {
            ids: ModelRc::new(VecModel::from(
                ids.iter().map(|id| (*id).into()).collect::<Vec<_>>(),
            )),
            ..Default::default()
        };
        let mut draft = RoutingRuleDraft {
            saved_revision: "12".into(),
            effects: choices(&["keep"]),
            profiles: choices(&[""]),
            positions: choices(&["default"]),
            condition_types: choices(&["domain"]),
            conditions: ModelRc::new(VecModel::from(vec![RoutingConditionDraft {
                kind: 0,
                values: "example.com".into(),
                ..Default::default()
            }])),
            ..Default::default()
        };
        let baseline = RoutingRuleEdit::contents(&draft).expect("valid original draft");
        draft.saved_revision = "13".into();
        draft.name = " ".into();
        let mut condition = draft.conditions.row_data(0).unwrap();
        condition.values = "changed.example.com".into();
        draft.conditions.set_row_data(0, condition.clone());
        assert_ne!(RoutingRuleEdit::contents(&draft).unwrap(), baseline);
        condition.values = "  example.com\n".into();
        draft.conditions.set_row_data(0, condition);
        assert_eq!(RoutingRuleEdit::contents(&draft).unwrap(), baseline);
    }

    #[test]
    fn type_choices_keep_the_existing_row_and_exclude_sibling_types() {
        let mut draft = RoutingRuleDraft {
            condition_types: crate::RoutingChoices {
                ids: ModelRc::new(VecModel::from(vec![
                    "domain".into(),
                    "geoip".into(),
                    "ruleSet".into(),
                ])),
                labels: ModelRc::new(VecModel::from(vec![
                    "Domain".into(),
                    "GeoIP".into(),
                    "Rule Set".into(),
                ])),
            },
            conditions: ModelRc::new(VecModel::from(vec![
                RoutingConditionDraft {
                    kind: 0,
                    ..Default::default()
                },
                RoutingConditionDraft {
                    kind: 0,
                    ..Default::default()
                },
                RoutingConditionDraft {
                    kind: 1,
                    ..Default::default()
                },
            ])),
            ..Default::default()
        };
        let existing = condition_choices(&draft, 0);
        assert_eq!(existing.indices.iter().collect::<Vec<_>>(), vec![0, 2]);
        assert_eq!(existing.selected, 0);
        assert_eq!(condition_choices(&draft, -1).indices.row_data(0), Some(2));
        draft.conditions = ModelRc::new(VecModel::from(vec![
            RoutingConditionDraft {
                kind: 0,
                ..Default::default()
            },
            RoutingConditionDraft {
                kind: 1,
                ..Default::default()
            },
            RoutingConditionDraft {
                kind: 2,
                ..Default::default()
            },
        ]));
        assert_eq!(condition_choices(&draft, -1).indices.row_count(), 0);
    }
}

pub use crate::binding::set_mobile_home_layout;
pub use polaris_application_ui::home_adaptive::MobileHomeGeometry;

/// Publish both tab layouts in semantic order and the measured top and bottom fade strips.
pub fn set_mobile_navigation(
    ui: &Dashboard,
    edge: DockEdge,
    bounds: Rect,
    dock: Rect,
    rtl: bool,
    backing: ChromeBacking,
    fades: [Option<Rect>; 2],
) -> Result<(), GeometryError> {
    let normal = match mobile_dock(edge, dock, rtl) {
        Ok(normal) => normal,
        Err(error) => {
            ui.set_mobile_navigation(MobileNavigation::default());
            return Err(error);
        }
    };
    let companion = companion_dock(edge, bounds, dock, rtl).and_then(|(dock, launcher)| {
        mobile_dock(edge, dock, rtl)
            .ok()
            .map(|compact| (compact, chrome_box(launcher)))
    });
    let (compact, launcher) = companion.unwrap_or_else(|| (normal.clone(), ChromeBox::default()));
    let [top_fade, bottom_fade] = fades.map(|fade| fade.map(chrome_box).unwrap_or_default());
    ui.set_mobile_navigation(MobileNavigation {
        mounted: true,
        backdrop: backing == ChromeBacking::RealBackdrop,
        top_fade,
        bottom_fade,
        normal,
        compact,
        // Keep the artwork proportional to the dock when the button is inset.
        launcher_glyph_size: if cfg!(target_os = "ios") {
            20.0
        } else {
            ((dock.width.min(dock.height) - 4.0) * 0.36).clamp(17.0, 22.0)
        },
        launcher,
        bounds: chrome_box(bounds),
    });
    Ok(())
}

fn mobile_dock(edge: DockEdge, dock: Rect, rtl: bool) -> Result<MobileDock, GeometryError> {
    let targets = dock_targets(edge, dock, rtl);
    let mut tab_boxes = Vec::with_capacity(targets.len());
    let mut markers = Vec::with_capacity(targets.len());
    let mut glyph = 0;
    for (active, target) in targets.iter().enumerate() {
        let target = target.ok_or(GeometryError::UnmappedTab)?;
        let NavigationPlan::AppOwned {
            marker, glyph_size, ..
        } = navigation(NavigationInput::AppOwned {
            edge,
            dock,
            tabs: targets,
            active: Some(active),
        })?
        else {
            return Err(GeometryError::UnmappedTab);
        };
        tab_boxes.push(chrome_box(target));
        markers.push(marker.map(chrome_box).unwrap_or_default());
        glyph = glyph_size.unwrap_or(0);
    }
    Ok(MobileDock {
        dock: chrome_box(dock),
        glyph_size: f32::from(glyph),
        targets: ModelRc::new(VecModel::from(tab_boxes)),
        markers: ModelRc::new(VecModel::from(markers)),
    })
}

fn chrome_box(rect: Rect) -> ChromeBox {
    ChromeBox {
        x: rect.x,
        y: rect.y,
        w: rect.width,
        h: rect.height,
    }
}
