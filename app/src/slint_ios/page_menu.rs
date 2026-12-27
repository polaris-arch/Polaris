//! UIKit presents actions from the live Dashboard and hands them back to its callbacks.
use crate::i18n::Lang;
use polaris_slint_desktop_surface::{
    ActivityPaging, ApplicationPage, ConnectionActivityScope, Dashboard, DnsWorkspace, PageStatus,
    PendingAction, PendingModel, RoutingSection,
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
        ApplicationPage::Nodes => {
            ui.get_can_open_node_tools() && ui.get_node_status() == PageStatus::Ready
        }
        ApplicationPage::Routing if ui.get_routing_section() == RoutingSection::Resources => {
            ui.get_resource_actions()
        }
        ApplicationPage::Routing if ui.get_application_actions() => true,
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
        ApplicationPage::Routing if !ui.get_resource_actions() && !ui.get_application_actions() => {
            let label = ui.get_routing_add_label();
            if !label.is_empty() {
                let target =
                    routing_add_target(ui.get_routing_section(), ui.get_routing_dns_workspace());
                add(
                    Action::AddRouting { id: target.into() },
                    label.to_string(),
                    String::new(),
                    !ui.get_routing_edit_busy(),
                );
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
