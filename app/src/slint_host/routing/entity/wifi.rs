//! System Wi-Fi choices for the current scene editor.

use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};

use polaris_config_engine::user_config::network_profile::is_valid_wifi_ssid;
use polaris_slint_desktop_surface::{
    ApplicationPage, Dashboard, RoutingEntityKind, RoutingFieldKind, RoutingMemberChoice,
    RoutingWifiAction, RoutingWifiModel, RoutingWifiOptions,
};
use slint::{ComponentHandle, Model, ModelExt, ModelRc, SharedString, VecModel};
use tokio::runtime::Handle;

use super::Choices;
use crate::{
    commands::rules::{
        open_scene_wifi_settings, read_scene_wifi_choices, scene_wifi_permission,
        SceneWifiPermission, WifiChoices, WifiReadIssue,
    },
    i18n::{runtime_lang, Lang},
    slint_host::{locale_catalog, view::Owner, words},
};

enum Reply {
    Names {
        result: Result<WifiChoices, String>,
        permission: SceneWifiPermission,
    },
    Settings(Result<(), &'static str>),
}

pub(in crate::slint_host) fn attach(ui: &Dashboard, owner: Owner, executor: Handle) {
    ui.on_routing_wifi_options(visible_choices);
    let serial = Arc::new(AtomicU64::new(0));
    let refresh_after_reply = Arc::new(AtomicBool::new(false));
    let weak = ui.as_weak();
    let visibility_serial = Arc::clone(&serial);
    let visibility_refresh = Arc::clone(&refresh_after_reply);
    ui.on_routing_wifi_visibility_changed(move || {
        if let Some(ui) = weak.upgrade() {
            refresh_editor(&ui, &visibility_serial, &visibility_refresh);
        }
    });
    let weak = ui.as_weak();
    ui.on_routing_wifi_requested(move |action| {
        let Some(ui) = weak.upgrade().filter(is_editing) else {
            return;
        };
        let previous = ui.get_routing_wifi();
        if previous.busy
            || action == RoutingWifiAction::Permission && previous.permission_label.is_empty()
            || action == RoutingWifiAction::Settings && previous.settings_label.is_empty()
        {
            return;
        }
        let draft = ui.get_routing_entity_draft();
        let (id, version) = (draft.id.to_string(), draft.saved_version.to_string());
        let report_id = serial.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let lang = runtime_lang(Some(&owner));
        ui.set_routing_wifi(RoutingWifiModel {
            busy: true,
            // Only the first read needs a placeholder. Refreshing the same draft
            // must not collapse a multi-line permission hint under the user's hand.
            messages: if action == RoutingWifiAction::Settings || !previous.refresh_label.is_empty()
            {
                previous.messages.clone()
            } else {
                model([words(lang, "common", "loading")])
            },
            ..previous
        });
        let weak = weak.clone();
        let serial = serial.clone();
        let refresh_after_reply = refresh_after_reply.clone();
        executor.spawn(async move {
            let reply = if action == RoutingWifiAction::Settings {
                Reply::Settings(open_scene_wifi_settings().await)
            } else {
                read(action == RoutingWifiAction::Permission).await
            };
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if serial.load(Ordering::Relaxed) != report_id || !is_editing(&ui) {
                    return;
                }
                let current = ui.get_routing_entity_draft();
                if current.id.as_str() != id || current.saved_version.as_str() != version {
                    return;
                }
                // A permission request already reads Wi-Fi after the system returns.
                // Keep an explicit failure to open Settings visible for the user.
                let refresh = refresh_after_reply.swap(false, Ordering::Relaxed)
                    && action != RoutingWifiAction::Permission
                    && !matches!(&reply, Reply::Settings(Err(_)));
                match reply {
                    Reply::Names { result, permission } => {
                        ui.set_routing_wifi(project(result, permission, lang));
                    }
                    Reply::Settings(result) => {
                        let mut next = ui.get_routing_wifi();
                        next.busy = false;
                        if let Err(message) = result {
                            next.messages = model([label(lang, message)]);
                        }
                        ui.set_routing_wifi(next);
                    }
                }
                if refresh {
                    ui.invoke_routing_wifi_requested(RoutingWifiAction::Read);
                }
            });
        });
    });

    let weak = ui.as_weak();
    ui.on_routing_wifi_selected(move |name| {
        let Some(ui) = weak.upgrade().filter(is_editing) else {
            return;
        };
        let wifi = ui.get_routing_wifi();
        if ui.get_routing_edit_busy()
            || wifi.busy
            || !wifi
                .connected
                .iter()
                .chain(wifi.saved.iter())
                .any(|ssid| ssid == name)
        {
            return;
        }
        let Some(model) = draft_wifi_names(&ui) else {
            return;
        };
        let Some(rows) = model.as_any().downcast_ref::<VecModel<SharedString>>() else {
            return;
        };
        if is_valid_wifi_ssid(&name) && !rows.iter().any(|ssid| ssid == name) {
            rows.push(name);
            mark_draft_dirty(&ui);
        }
    });

    let weak = ui.as_weak();
    ui.on_routing_wifi_import(move |text| {
        let Some(ui) = weak
            .upgrade()
            .filter(|ui| editing_scene(ui) && !ui.get_routing_edit_busy())
        else {
            return;
        };
        let Some(model) = draft_wifi_names(&ui) else {
            return;
        };
        let Some(rows) = model.as_any().downcast_ref::<VecModel<SharedString>>() else {
            return;
        };
        rows.extend(
            text.lines()
                .filter(|name| !name.is_empty())
                .map(SharedString::from),
        );
        mark_draft_dirty(&ui);
    });
}

fn visible_choices(wifi: RoutingWifiModel, names: ModelRc<SharedString>) -> RoutingWifiOptions {
    names.model_tracker().track_row_count_changes();
    let added: Vec<_> = (0..names.row_count())
        .filter_map(|row| names.row_data_tracked(row))
        .collect();
    let connected = wifi.connected.iter().map(|name| {
        let checked = added.contains(&name);
        let label = if checked {
            format!("“{name}” {}", wifi.added_label)
        } else {
            format!("“{name}”")
        };
        RoutingMemberChoice {
            id: name,
            label: label.into(),
            checked,
        }
    });
    let mut saved = Choices::default();
    saved.push("", wifi.saved_label.as_str());
    for name in wifi.saved.iter().filter(|name| !added.contains(name)) {
        saved.push(name.as_str(), format!("“{name}”"));
    }
    RoutingWifiOptions {
        connected: ModelRc::new(VecModel::from(connected.collect::<Vec<_>>())),
        saved: saved.model(),
    }
}

fn draft_wifi_names(ui: &Dashboard) -> Option<ModelRc<SharedString>> {
    ui.get_routing_entity_draft()
        .fields
        .iter()
        .find(|field| field.kind == RoutingFieldKind::WifiNames)
        .map(|field| field.wifi_names)
}

fn mark_draft_dirty(ui: &Dashboard) {
    let mut draft = ui.get_routing_entity_draft();
    if !draft.dirty {
        draft.dirty = true;
        ui.set_routing_entity_draft(draft);
    }
}

fn refresh_editor(ui: &Dashboard, serial: &AtomicU64, refresh_after_reply: &AtomicBool) {
    if !is_editing(ui) {
        serial.fetch_add(1, Ordering::Relaxed);
        refresh_after_reply.store(false, Ordering::Relaxed);
        ui.set_routing_wifi(Default::default());
    } else if ui.get_routing_wifi().busy {
        refresh_after_reply.store(true, Ordering::Relaxed);
    } else {
        ui.invoke_routing_wifi_requested(RoutingWifiAction::Read);
    }
}

fn is_editing(ui: &Dashboard) -> bool {
    ui.get_routing_wifi_visible() && editing_scene(ui)
}

fn editing_scene(ui: &Dashboard) -> bool {
    let draft = ui.get_routing_entity_draft();
    ui.get_page() == ApplicationPage::Routing
        && !ui.get_privacy_covered()
        && draft.open
        && draft.kind == RoutingEntityKind::Network
}

async fn read(request: bool) -> Reply {
    let mut permission = SceneWifiPermission::default();
    if request || cfg!(target_os = "macos") {
        permission = scene_wifi_permission(&WifiChoices::default(), request).await;
    }
    let result = read_scene_wifi_choices().await;
    if !request && cfg!(target_os = "android") {
        if let Ok(choices) = &result {
            permission = scene_wifi_permission(choices, false).await;
        }
    }
    Reply::Names { result, permission }
}

fn project(
    result: Result<WifiChoices, String>,
    permission: SceneWifiPermission,
    lang: Lang,
) -> RoutingWifiModel {
    let failed = result.is_err();
    let choices = result.unwrap_or_default();

    let connected_label = label(lang, "wifiConnected");
    let saved_label = label(lang, "wifiSaved");
    let mut messages = Vec::new();
    if failed {
        messages.push(label(lang, "wifiReadFailed").into());
    }
    if !permission.message.is_empty() {
        messages.push(label(lang, permission.message).into());
    } else if let Some(issue) = choices.connected_issue {
        messages.push(format!("{connected_label} · {}", issue_label(lang, issue)).into());
    }
    if let Some(issue) = choices.saved_issue {
        messages.push(format!("{saved_label} · {}", issue_label(lang, issue)).into());
    }
    if !messages.is_empty() {
        messages.push(label(lang, "wifiManualEntry").into());
    } else if choices.connected.is_empty() && choices.saved.is_empty() {
        messages.push(label(lang, "wifiNoChoices").into());
    }
    let saved = choices
        .saved
        .iter()
        .filter(|name| !choices.connected.contains(name));
    RoutingWifiModel {
        connected: model(choices.connected.iter().map(String::as_str)),
        saved: model(saved.map(String::as_str)),
        connected_label: connected_label.into(),
        saved_label: saved_label.into(),
        added_label: label(lang, "wifiAlreadyAdded").into(),
        messages: ModelRc::new(VecModel::from(messages)),
        refresh_label: words(lang, "common", "refresh").into(),
        permission_label: if permission.may_request {
            label(lang, "wifiPermission")
        } else {
            Default::default()
        }
        .into(),
        settings_label: label(lang, permission.settings_label).into(),
        busy: false,
    }
}

fn issue_label(lang: Lang, issue: WifiReadIssue) -> &'static str {
    label(
        lang,
        match issue {
            WifiReadIssue::ReadFailed => "wifiReadFailed",
            WifiReadIssue::ServiceUnavailable => "wifiServiceUnavailable",
            WifiReadIssue::AccessDenied => "wifiAccessDenied",
            WifiReadIssue::LocationDisabled => "wifiLocationDisabled",
        },
    )
}

fn label(lang: Lang, key: &str) -> &'static str {
    locale_catalog(lang)["rules"]["networkProfile"][key]
        .as_str()
        .unwrap_or_default()
}

fn model<'a>(items: impl IntoIterator<Item = &'a str>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        items
            .into_iter()
            .map(SharedString::from)
            .collect::<Vec<_>>(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connected_networks_keep_their_identity_and_saved_choices_follow_the_draft() {
        let wifi = project(
            Ok(WifiChoices {
                connected: vec![" Lab ".into()],
                saved: vec![" Lab ".into(), "Lab".into(), "office".into()],
                ..Default::default()
            }),
            SceneWifiPermission::default(),
            Lang::EnUS,
        );
        let names = std::rc::Rc::new(VecModel::from(vec!["office".into()]));
        let options = || visible_choices(wifi.clone(), ModelRc::from(names.clone()));
        let initial = options();
        let current = initial.connected.row_data(0).unwrap();
        assert_eq!(current.id, " Lab ");
        assert!(!current.checked);
        assert_eq!(initial.saved.ids.row_count(), 2);
        assert_eq!(initial.saved.ids.row_data(1).unwrap(), "Lab");
        assert_eq!(initial.saved.labels.row_data(1).unwrap(), "“Lab”");

        names.push(current.id);
        let added = options().connected.row_data(0).unwrap();
        assert!(added.checked);
        assert!(added.label.contains(label(Lang::EnUS, "wifiAlreadyAdded")));
        names.set_row_data(1, "Lab".into());
        assert!(!options().connected.row_data(0).unwrap().checked);
        assert_eq!(options().saved.ids.row_count(), 1);
        names.remove(0);
        assert_eq!(options().saved.ids.row_data(1).unwrap(), "office");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn returning_to_an_open_editor_only_reads_wifi_and_keeps_the_draft() {
        use polaris_slint_desktop_surface::{RoutingEntityDraft, RoutingEntityField};
        use std::{cell::Cell, rc::Rc};

        i_slint_backend_testing::init_no_event_loop();
        let ui = Dashboard::new().unwrap();
        let advance = || i_slint_backend_testing::mock_elapsed_time(std::time::Duration::ZERO);
        let read_count = Rc::new(Cell::new(0));
        let reads = read_count.clone();
        ui.on_routing_wifi_requested(move |action| {
            assert_eq!(action, RoutingWifiAction::Read);
            reads.set(reads.get() + 1);
        });
        let weak = ui.as_weak();
        let refresh_after_reply = Rc::new(AtomicBool::new(false));
        let context_refresh = refresh_after_reply.clone();
        let serial = AtomicU64::new(0);
        ui.on_routing_wifi_visibility_changed(move || {
            if let Some(ui) = weak.upgrade() {
                refresh_editor(&ui, &serial, &context_refresh);
            }
        });

        ui.set_page(ApplicationPage::Routing);
        ui.set_routing_wifi_visible(true);
        ui.set_routing_scene_wifi_resume(1);
        advance();
        assert_eq!(read_count.get(), 0);

        ui.set_routing_entity_draft(RoutingEntityDraft {
            open: true,
            dirty: true,
            kind: RoutingEntityKind::Network,
            fields: ModelRc::new(VecModel::from(vec![RoutingEntityField {
                id: "ssids".into(),
                kind: RoutingFieldKind::WifiNames,
                wifi_names: VecModel::from_slice(&["Keep this network".into()]),
                ..Default::default()
            }])),
            ..Default::default()
        });
        ui.set_routing_scene_wifi_resume(2);
        advance();
        assert_eq!(read_count.get(), 1);

        ui.set_routing_scene_wifi_resume(3);
        advance();
        assert_eq!(read_count.get(), 2);
        let draft = ui.get_routing_entity_draft();
        assert!(draft.dirty);
        assert_eq!(
            draft
                .fields
                .row_data(0)
                .unwrap()
                .wifi_names
                .row_data(0)
                .unwrap(),
            "Keep this network"
        );

        ui.set_routing_wifi(RoutingWifiModel {
            busy: true,
            ..Default::default()
        });
        ui.set_routing_scene_wifi_resume(4);
        advance();
        assert_eq!(read_count.get(), 2);
        assert!(refresh_after_reply.load(Ordering::Relaxed));
        ui.set_page(ApplicationPage::Home);
        advance();
        assert!(!refresh_after_reply.load(Ordering::Relaxed));
    }
}
