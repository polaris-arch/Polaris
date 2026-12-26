//! UIKit presents actions from the live Dashboard and hands them back to its callbacks.
use crate::i18n::Lang;
use polaris_slint_desktop_surface::{
    ActivityPaging, ApplicationPage, ConnectionActivityScope, Dashboard, DnsWorkspace,
    NodeEditorAction, PageStatus, PendingAction, PendingModel, RoutingPickerAction, RoutingSection,
};
use serde::{Deserialize, Serialize};
use slint::Model;

const TRAFFIC_MODES: [&str; 3] = ["smart", "global", "direct"];

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ActivityList {
    Active,
    Ended,
    Logs,
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Action {
    SetTrafficMode {
        id: String,
        revision: String,
        version: String,
        stage: String,
    },
    AddRouting {
        id: String,
    },
    AddNode,
    SearchNodes,
    NodeTools,
    LocateNode,
    MeasureCurrent {
        id: String,
    },
    MeasureAll,
    ResourceLibrary,
    RefreshResource {
        id: String,
        revision: String,
        version: String,
    },
    Page {
        list: ActivityList,
        visit: i32,
        index: i32,
        direction: i32,
    },
    DismissDetails {
        visit: i32,
    },
    PendingClose {
        id: String,
    },
    NetworkSceneCancel {
        visit: i32,
    },
    NetworkSceneSave {
        visit: i32,
    },
}

#[derive(Serialize)]
struct Row {
    action: Action,
    title: String,
    detail: String,
    enabled: bool,
    selected: bool,
}

fn home_page(ui: &Dashboard) -> bool {
    let mode = ui.get_traffic_mode();
    !ui.get_home_picker_open() && mode.available && mode.labels.row_count() == TRAFFIC_MODES.len()
}

fn node_page(ui: &Dashboard) -> bool {
    !ui.get_node_identity_conflicted()
        && !ui.get_taildrop_open()
        && !ui.get_mesh_editor_open()
        && !ui.get_subscription_editor_open()
        && !ui.get_node_editor_model().open
}

fn resource_page(ui: &Dashboard) -> bool {
    ui.get_routing_section() == RoutingSection::Resources
        && ui.get_routing_resource_editor_enabled()
        && !ui.get_routing_edit_busy()
        && !ui.get_routing_rule_draft().open
        && !ui.get_routing_entity_draft().open
        && ui.get_routing_picker().ticket.is_empty()
}

fn can_refresh_resources(ui: &Dashboard) -> bool {
    let pages = ui.get_routing_pages();
    ui.get_resource_refresh_enabled()
        && !pages.saved_revision.is_empty()
        && !pages.saved_version.is_empty()
        && pages.resources.status == PageStatus::Ready
}

fn routing_add_target(section: RoutingSection, dns: DnsWorkspace) -> &'static str {
    match section {
        RoutingSection::Traffic => "traffic",
        RoutingSection::Dns => match dns {
            DnsWorkspace::Rules => "dns_rules",
            DnsWorkspace::Servers => "dns_servers",
            DnsWorkspace::Groups => "dns_groups",
        },
        RoutingSection::Networks => "networks",
        RoutingSection::Applications => "applications",
        RoutingSection::Resources => "resources",
    }
}

fn activity_list(ui: &Dashboard, paging: &ActivityPaging) -> Option<ActivityList> {
    if !ui.get_connection_activity_enabled()
        || paging.pages <= 1
        || !(1..=paging.pages).contains(&paging.page)
        || paging.confirmation
    {
        return None;
    }
    match ui.get_page() {
        ApplicationPage::Connections if !ui.get_connection_details_open() => {
            match ui.get_connection_activity_scope() {
                ConnectionActivityScope::Active => Some(ActivityList::Active),
                ConnectionActivityScope::Ended => Some(ActivityList::Ended),
                ConnectionActivityScope::Top => None,
            }
        }
        ApplicationPage::Logs if !paging.archive.available => Some(ActivityList::Logs),
        _ => None,
    }
}

fn connection_detail(ui: &Dashboard) -> bool {
    ui.get_connection_details_open()
        && !ui.get_activity_paging().confirmation
        && ui.get_connection_details().status == PageStatus::Ready
}

fn readonly_pending(ui: &Dashboard) -> Option<PendingModel> {
    let pending = ui.get_pending_model();
    (pending.open
        && pending.readonly_close
        && !pending.busy
        && !pending.ticket.is_empty()
        && !pending.cancel.is_empty()
        && !ui.get_privacy_covered()
        && ui.get_vpn_auth().ticket.is_empty())
    .then_some(pending)
}

pub(super) fn pending_close_is_current(ui: &Dashboard, ticket: &str) -> bool {
    readonly_pending(ui).is_some_and(|pending| pending.ticket.as_str() == ticket)
}

pub(super) fn available(ui: &Dashboard) -> bool {
    if ui.get_pending_model().open {
        return readonly_pending(ui).is_some();
    }
    if ui.get_privacy_covered() || !ui.get_vpn_auth().ticket.is_empty() {
        return false;
    }
    if ui.get_network_scene_card_command() {
        return true;
    }
    match ui.get_page() {
        ApplicationPage::Home => home_page(ui),
        ApplicationPage::Nodes if node_page(ui) => {
            let controls = ui.get_home_node_controls();
            ui.get_node_search_enabled()
                || ui.get_node_status() == PageStatus::Ready
                || !ui.get_node_add_label().is_empty()
                || (!controls.measurement_busy
                    && (controls.measure_all_enabled || !controls.current_measurable_id.is_empty()))
        }
        ApplicationPage::Routing if resource_page(ui) => {
            !ui.get_routing_add_label().is_empty()
                || !ui.get_routing_library_label().is_empty()
                || (can_refresh_resources(ui)
                    && ui
                        .get_routing_pages()
                        .resources
                        .rows
                        .iter()
                        .any(|row| !row.id.is_empty() && !row.action.is_empty()))
        }
        ApplicationPage::Routing => !ui.get_routing_add_label().is_empty(),
        ApplicationPage::Connections | ApplicationPage::Logs => {
            activity_list(ui, &ui.get_activity_paging()).is_some()
                || (ui.get_page() == ApplicationPage::Connections && connection_detail(ui))
        }
        _ => false,
    }
}

fn rows(ui: &Dashboard, lang: Lang) -> Vec<Row> {
    if let Some(pending) = readonly_pending(ui) {
        return vec![Row {
            action: Action::PendingClose {
                id: pending.ticket.to_string(),
            },
            title: pending.cancel.to_string(),
            detail: String::new(),
            enabled: true,
            selected: false,
        }];
    }
    if ui.get_network_scene_card_command() {
        let draft = ui.get_routing_entity_draft();
        let enabled = !ui.get_routing_edit_busy();
        return [
            (
                Action::NetworkSceneCancel { visit: draft.visit },
                ui.get_routing_rule_copy().cancel,
            ),
            (
                Action::NetworkSceneSave { visit: draft.visit },
                draft.confirm_label,
            ),
        ]
        .into_iter()
        .map(|(action, title)| Row {
            action,
            enabled: enabled && !title.is_empty(),
            title: title.to_string(),
            detail: String::new(),
            selected: false,
        })
        .collect();
    }
    if !available(ui) {
        return Vec::new();
    }
    if ui.get_page() == ApplicationPage::Home {
        let mode = ui.get_traffic_mode();
        let enabled = ui.get_traffic_mode_writes_enabled() && !ui.get_routing_edit_busy();
        return TRAFFIC_MODES
            .into_iter()
            .zip(mode.labels.iter())
            .map(|(id, title)| Row {
                action: Action::SetTrafficMode {
                    id: id.into(),
                    revision: mode.saved_revision.to_string(),
                    version: mode.saved_version.to_string(),
                    stage: mode.staged_revision.to_string(),
                },
                title: title.to_string(),
                detail: String::new(),
                enabled,
                selected: mode.mode.as_str() == id,
            })
            .collect();
    }
    let words = |key| crate::i18n::t(lang, key);
    let mut rows = Vec::new();
    let mut add = |action, title: String, detail, enabled| {
        rows.push(Row {
            action,
            title,
            detail,
            enabled,
            selected: false,
        });
    };
    match ui.get_page() {
        ApplicationPage::Nodes => {
            if ui.get_node_search_enabled() {
                add(
                    Action::SearchNodes,
                    crate::slint_host::words(lang, "common", "search").to_owned(),
                    String::new(),
                    true,
                );
            }
            if ui.get_node_status() == PageStatus::Ready {
                let labels = ui.get_node_list_labels();
                add(
                    Action::NodeTools,
                    format!("{} · {}", labels.protocol, labels.sort),
                    String::new(),
                    true,
                );
                add(
                    Action::LocateNode,
                    labels.locate_hint.to_string(),
                    String::new(),
                    !ui.get_node_locate_id().is_empty(),
                );
            }
            let add_label = ui.get_node_add_label();
            if !add_label.is_empty() {
                add(Action::AddNode, add_label.to_string(), String::new(), true);
            }
            let controls = ui.get_home_node_controls();
            if !controls.measurement_busy && !controls.current_measurable_id.is_empty() {
                add(
                    Action::MeasureCurrent {
                        id: controls.current_measurable_id.to_string(),
                    },
                    words("home.currentSpeedTest"),
                    String::new(),
                    true,
                );
            }
            if !controls.measurement_busy && controls.measure_all_enabled {
                add(
                    Action::MeasureAll,
                    words("nodes.testAll"),
                    String::new(),
                    true,
                );
            }
        }
        ApplicationPage::Routing => {
            let resources = resource_page(ui);
            let library_label = ui.get_routing_library_label();
            if resources && !library_label.is_empty() {
                add(
                    Action::ResourceLibrary,
                    library_label.to_string(),
                    String::new(),
                    true,
                );
            }
            let add_label = ui.get_routing_add_label();
            if !add_label.is_empty() {
                let target =
                    routing_add_target(ui.get_routing_section(), ui.get_routing_dns_workspace());
                add(
                    Action::AddRouting { id: target.into() },
                    if target == "resources" {
                        crate::slint_host::words(lang, "resources", "urlDownload").to_owned()
                    } else {
                        add_label.to_string()
                    },
                    String::new(),
                    !ui.get_routing_edit_busy(),
                );
            }
            if resources && can_refresh_resources(ui) {
                let pages = ui.get_routing_pages();
                for row in pages
                    .resources
                    .rows
                    .iter()
                    .filter(|row| !row.id.is_empty() && !row.action.is_empty())
                {
                    add(
                        Action::RefreshResource {
                            id: row.id.to_string(),
                            revision: pages.saved_revision.to_string(),
                            version: pages.saved_version.to_string(),
                        },
                        row.title.to_string(),
                        row.action.to_string(),
                        true,
                    );
                }
            }
        }
        ApplicationPage::Connections | ApplicationPage::Logs => {
            let paging = ui.get_activity_paging();
            if let Some(list) = activity_list(ui, &paging) {
                let position = crate::slint_host::locale_catalog(lang)["mobileConnections"]["logs"]
                    ["pagePosition"]
                    .as_str()
                    .unwrap_or("")
                    .replace("{{page}}", &paging.page.to_string())
                    .replace("{{total}}", &paging.pages.to_string());
                for (direction, label, enabled) in [
                    (-1, "previousPage", paging.page > 1),
                    (1, "nextPage", paging.page < paging.pages),
                ] {
                    add(
                        Action::Page {
                            list,
                            visit: paging.visit,
                            index: paging.page,
                            direction,
                        },
                        crate::slint_host::words(lang, "common", label).to_owned(),
                        position.clone(),
                        enabled,
                    );
                }
            } else if ui.get_page() == ApplicationPage::Connections && connection_detail(ui) {
                add(
                    Action::DismissDetails {
                        visit: paging.visit,
                    },
                    crate::slint_host::words(lang, "mobileRules", "back").to_owned(),
                    String::new(),
                    true,
                );
            }
        }
        _ => {}
    }
    rows
}

pub(super) fn snapshot(ui: &Dashboard, lang: Lang) -> Option<String> {
    let rows = rows(ui, lang);
    if rows.is_empty() {
        return None;
    }
    serde_json::to_string(&rows).ok()
}

pub(super) fn perform(ui: &Dashboard, encoded: &str) -> bool {
    let Ok(requested) = serde_json::from_str::<Action>(encoded) else {
        return false;
    };
    // A native card can outlive a tab, resource publication, or paging scope.
    // Admit only an action that the current view still exposes.
    if !rows(ui, Lang::EnUS)
        .iter()
        .any(|row| row.enabled && row.action == requested)
    {
        return false;
    }
    match requested {
        Action::SetTrafficMode { id, .. } => ui.invoke_select_traffic_mode(id.into()),
        Action::AddRouting { .. } => ui.invoke_add_routing_entry(),
        Action::AddNode => {
            ui.invoke_node_editor_requested(NodeEditorAction::Add, "".into(), "".into())
        }
        Action::MeasureCurrent { id } => ui.invoke_measure_current_node_requested(id.into()),
        Action::SearchNodes => return ui.invoke_open_node_search(),
        Action::NodeTools => return ui.invoke_open_node_tools(),
        Action::LocateNode => ui.invoke_node_locate_requested(),
        Action::MeasureAll => ui.invoke_measure_all_nodes_requested(),
        Action::ResourceLibrary => {
            ui.invoke_routing_picker_requested(RoutingPickerAction::OpenResources, "".into())
        }
        Action::RefreshResource {
            id,
            revision,
            version,
        } => ui.invoke_resource_refresh_requested(id.into(), revision.into(), version.into()),
        Action::Page { direction, .. } => ui.invoke_activity_page_requested(direction),
        Action::DismissDetails { .. } => ui.invoke_activity_dismiss_details_requested(),
        Action::PendingClose { id } => {
            if ui.get_external_pending_close_ticket().as_str() != id {
                return false;
            }
            ui.invoke_pending_requested(PendingAction::Cancel, id.into(), -1);
            return !ui.get_pending_model().open;
        }
        Action::NetworkSceneCancel { .. } => {
            return ui.get_external_network_card_actions()
                && ui.invoke_request_routing_entity_close();
        }
        Action::NetworkSceneSave { .. } => {
            if !ui.get_external_network_card_actions() {
                return false;
            }
            ui.invoke_save_routing_entity(ui.get_routing_entity_draft());
        }
    }
    true
}
