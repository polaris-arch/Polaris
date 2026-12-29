//! Resource library presentation over the existing cache and download owner.

use std::collections::BTreeSet;

use polaris_config_engine::user_config::{builtin_catalog_result, RuleResourceCatalogResult};
use serde_json::{json, Value};

use super::{
    current, publish_rows, runtime_lang, words, AppRuntime, Dashboard, Handle, Lang, Owner,
    RoutingPickerAction, RoutingPickerData, RoutingPickerRow, RoutingSection, ENTITY_CHANGED,
};
use crate::{
    commands::rules::{
        import_resources_for_runtime, list_resources_for_config, read_cached_catalog,
        refresh_catalog, refresh_resources_for_runtime, rule_resources_cancel,
    },
    slint_host::{locale_catalog, view::runtime},
};
use polaris_slint_desktop_surface::{pages::RoutingEntityEdit, ApplicationPage, RoutingEntityKind};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

const CATALOG: &str = "resource-catalog";
const UPDATE: &str = "resource-update";

enum Transfer {
    Catalog(Vec<String>),
    All,
    One {
        id: String,
        revision: u64,
        version: String,
    },
}

pub(super) fn owns(picker: &RoutingPickerData) -> bool {
    picker.target == CATALOG || picker.target == UPDATE
}

pub(super) fn handle(
    ui: &Dashboard,
    owner: &Owner,
    executor: &Handle,
    mut picker: RoutingPickerData,
    action: RoutingPickerAction,
) -> Result<(), &'static str> {
    use RoutingPickerAction::*;
    if ui.get_routing_section() != RoutingSection::Resources
        || !ui.get_routing_resource_editor_enabled()
        || ui.get_routing_edit_busy()
    {
        return Ok(());
    }
    let lang = runtime_lang(Some(&runtime(owner)));
    match action {
        OpenResources if picker.ticket.is_empty() => {
            picker = base(lang, CATALOG, words(lang, "resCatalog", "title"));
            picker.placeholder = words(lang, "resCatalog", "searchPh").into();
            picker.no_match = words(lang, "resCatalog", "noMatch").into();
            picker.commit_label = words(lang, "resCatalog", "download").into();
            picker.builtin_label = words(lang, "resCatalog", "builtin").into();
            picker.external_label = words(lang, "resCatalog", "external").into();
            load_catalog(ui, owner, executor, picker, false, false, None);
        }
        UpdateAll if picker.ticket.is_empty() => {
            let mut picker = base(lang, UPDATE, words(lang, "resources", "updateAll"));
            picker.close_label = words(lang, "common", "done").into();
            transfer(ui, owner, executor, picker, Transfer::All)?;
        }
        Builtin | External if !picker.busy && picker.target == CATALOG => {
            let external = action == External;
            if picker.external == external {
                return Ok(());
            }
            picker.external = external;
            picker.refresh_label = if external {
                words(lang, "resCatalog", "refreshList").into()
            } else {
                "".into()
            };
            load_catalog(ui, owner, executor, picker, false, false, None);
        }
        Refresh if !picker.busy && picker.target == CATALOG && picker.external => {
            load_catalog(ui, owner, executor, picker, true, false, None);
        }
        Commit if !picker.busy && picker.target == CATALOG => {
            let ids = picker
                .visible_rows
                .iter()
                .filter(|row| row.available && row.checked)
                .map(|row| row.id.to_string())
                .collect::<Vec<_>>();
            if !ids.is_empty() {
                transfer(ui, owner, executor, picker, Transfer::Catalog(ids))?;
            }
        }
        Close if !picker.busy => ui.set_routing_picker(Default::default()),
        CancelDownload if picker.transfer && picker.can_cancel => {
            let receipt = rule_resources_cancel(picker.progress_id.to_string());
            let count = receipt.data.and_then(|value| value["cancelled"].as_u64());
            picker.can_cancel = false;
            if count == Some(0) {
                picker.status = words(lang, "resources", "cancelAlreadyDone").into();
            }
            ui.set_routing_picker(picker);
        }
        _ => {}
    }
    Ok(())
}

fn base(lang: Lang, target: &str, title: &str) -> RoutingPickerData {
    RoutingPickerData {
        ticket: super::super::entity::entity_id("", "picker").into(),
        target: target.into(),
        title: title.into(),
        close_label: words(lang, "common", "cancel").into(),
        cancel_label: words(lang, "resources", "cancel").into(),
        ..Default::default()
    }
}

fn load_catalog(
    ui: &Dashboard,
    owner: &Owner,
    executor: &Handle,
    mut picker: RoutingPickerData,
    refresh: bool,
    permit_builtin_fallback: bool,
    terminal_status: Option<String>,
) {
    let ticket = picker.ticket.to_string();
    let external = picker.external;
    let lang = runtime_lang(Some(&runtime(owner)));
    picker.busy = true;
    picker.status = words(lang, "resCatalog", "extFetching").into();
    ui.set_routing_picker(picker);
    let owner = owner.clone();
    let weak = ui.as_weak();
    executor.spawn(async move {
        let refreshed = if refresh {
            Some(refresh_catalog(&runtime(&owner)).await)
        } else {
            None
        };
        let result = tokio::task::spawn_blocking(move || {
            let state = runtime(&owner);
            let (catalog, source) = match refreshed {
                Some(catalog) => {
                    let source = match catalog.source.as_str() {
                        "remote" => "extRemote",
                        "cache" => "extCache",
                        _ => "extBuiltin",
                    };
                    (Some(catalog), source)
                }
                None if external => match read_cached_catalog(&state) {
                    Some(catalog) => (Some(catalog), "extPreloaded"),
                    None if permit_builtin_fallback => {
                        (Some(builtin_catalog_result()), "extBuiltin")
                    }
                    None => (None, "extNotFetched"),
                },
                None => (Some(builtin_catalog_result()), ""),
            };
            let rows = catalog_rows(&state, catalog)?;
            // Carry provenance without mistaking a cache read for a remote refresh.
            let status = terminal_status.unwrap_or_else(|| {
                if source.is_empty() {
                    String::new()
                } else {
                    words(lang, "resCatalog", source).to_owned()
                }
            });
            Ok::<_, &'static str>((rows, status))
        })
        .await;
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let Some(mut picker) = current(&ui, &ticket) else {
                return;
            };
            picker.busy = false;
            match result {
                Ok(Ok((rows, status))) => {
                    picker.rows = ModelRc::new(VecModel::from(rows));
                    picker.status = status.into();
                }
                _ => picker.status = words(lang, "resCatalog", "loadFailed").into(),
            }
            publish_rows(&ui, picker);
        });
    });
}

fn catalog_rows(
    state: &AppRuntime,
    catalog: Option<RuleResourceCatalogResult>,
) -> Result<Vec<RoutingPickerRow>, &'static str> {
    let (config, _) = state.config().published_config().ok_or(ENTITY_CHANGED)?;
    let saved = list_resources_for_config(state, config).ok_or(ENTITY_CHANGED)?;
    let downloaded: BTreeSet<_> = saved
        .into_iter()
        .filter(|row| row.file_exists)
        .map(|row| row.resource.id)
        .collect();
    let lang = runtime_lang(Some(state));
    let copies = locale_catalog(lang);
    let resource_labels = &copies["resources"]["urlDlgCatCustom"];
    let category = |key: &str| match key {
        "geosite" => "Geosite",
        "geoip" => "GeoIP",
        "geosite-lite" => "Geosite Lite",
        "geoip-lite" => "GeoIP Lite",
        _ => resource_labels.as_str().unwrap_or(""),
    };
    let mut items = catalog.map_or_else(Vec::new, |catalog| catalog.items);
    items.sort_by_cached_key(|item| {
        (
            item.category.clone(),
            item.name.to_lowercase(),
            item.id.clone(),
        )
    });
    let rows = items
        .into_iter()
        .map(|item| {
            let (checked, detail) = if item.bundled {
                (true, words(lang, "resCatalog", "bundled"))
            } else if downloaded.contains(&item.id) {
                (true, words(lang, "resCatalog", "downloaded"))
            } else {
                (false, category(&item.category))
            };
            RoutingPickerRow {
                id: item.id.into(),
                label: item.name.into(),
                detail: detail.into(),
                checked,
                available: !checked,
                ..Default::default()
            }
        })
        .collect::<Vec<_>>();
    Ok(rows)
}

fn transfer(
    ui: &Dashboard,
    owner: &Owner,
    executor: &Handle,
    mut picker: RoutingPickerData,
    operation: Transfer,
) -> Result<(), &'static str> {
    let state = runtime(owner);
    if state.config().has_staged_pending() {
        return Err("CONFIG_WRITE_PENDING");
    }
    let (config, _) = state.config().published_config().ok_or(ENTITY_CHANGED)?;
    let lang = runtime_lang(Some(&state));
    picker.busy = true;
    picker.transfer = true;
    picker.status = words(lang, "resources", "loading").into();
    let ticket = picker.ticket.to_string();
    ui.set_routing_picker(picker);
    let owner = owner.clone();
    let executor = executor.clone();
    let delivery_executor = executor.clone();
    let weak = ui.as_weak();
    executor.spawn(async move {
        let progress = progress(weak.clone(), lang, ticket.clone());
        let state = runtime(&owner);
        let result = match operation {
            Transfer::Catalog(ids) => {
                let items = ids
                    .into_iter()
                    .map(|id| json!({"catalogId": id}))
                    .collect::<Vec<_>>();
                import_resources_for_runtime(&state, &config, &items, true, &progress).await
            }
            Transfer::All => refresh_resources_for_runtime(&state, &config, &progress).await,
            Transfer::One {
                id,
                revision,
                version,
            } => {
                match super::super::refresh_resource(&state, id, revision, &version, &progress)
                    .await
                {
                    Ok(()) => vec![json!({"ok": true})],
                    Err(reason) => vec![json!({"ok": false, "errorCode": reason})],
                }
            }
        };
        drop(state);
        let feedback = feedback(lang, &result);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let mut picker = ui.get_routing_picker();
            if picker.ticket != ticket {
                return;
            }
            picker.busy = false;
            picker.can_cancel = false;
            picker.progress_id = "".into();
            picker.transfer = false;
            picker.status = feedback.as_str().into();
            if ui.get_privacy_covered() || ui.get_page() != ApplicationPage::Routing {
                ui.set_routing_picker(Default::default());
                return;
            }
            let state = runtime(&owner);
            super::super::publish(&ui, &state, &state.proxy().status(), false);
            if picker.target != CATALOG {
                ui.set_routing_picker(picker);
                return;
            }
            load_catalog(
                &ui,
                &owner,
                &delivery_executor,
                picker,
                false,
                true,
                Some(feedback),
            );
        });
    });
    Ok(())
}

fn running_core(status: &crate::runtime::proxy::ProxyStatus) -> Option<(u64, Option<u64>)> {
    status
        .running
        .then_some((status.main_generation, status.start_time))
}

pub(crate) fn save_resource_with_progress(
    ui: &Dashboard,
    owner: &Owner,
    executor: &Handle,
    edit: RoutingEntityEdit,
) -> Result<(), &'static str> {
    if ui.get_privacy_covered()
        || ui.get_page() != ApplicationPage::Routing
        || ui.get_routing_section() != RoutingSection::Resources
        || edit.identity.kind != RoutingEntityKind::Resource
        || !ui.get_routing_resource_editor_enabled()
        || ui.get_routing_edit_busy()
        || !ui.get_routing_picker().ticket.is_empty()
    {
        return Ok(());
    }
    let state = runtime(owner);
    if state.config().has_staged_pending() {
        return Err("CONFIG_WRITE_PENDING");
    }
    let lang = runtime_lang(Some(&state));
    let draft = ui.get_routing_entity_draft();
    let title = if edit.identity.from_row && edit.identity.id == "builtin:all" {
        // The inline confirmation carries the page revision into matching_snapshot.
        if draft.open {
            return Err(ENTITY_CHANGED);
        }
        words(lang, "resources", "resetBuiltin")
    } else {
        if !draft.open
            || draft.id != edit.identity.id
            || draft.saved_revision != edit.identity.saved_revision.to_string()
        {
            return Err(ENTITY_CHANGED);
        }
        draft.title.as_str()
    };
    let reset = edit.identity.id.strip_prefix("builtin:").map(|tag| {
        let status = state.proxy().status();
        (tag.to_owned(), running_core(&status))
    });
    let mut picker = base(lang, UPDATE, title);
    picker.busy = true;
    picker.transfer = true;
    picker.status = words(lang, "resources", "loading").into();
    let ticket = picker.ticket.to_string();
    ui.set_routing_picker(picker);
    let owner = owner.clone();
    let weak = ui.as_weak();
    executor.spawn(async move {
        let (saved, text, readback) = if let Some((tag, _)) = &reset {
            let result =
                super::super::entity::resource::reset(&runtime(&owner), &edit.identity, tag).await;
            let text = super::super::repair_notice::feedback(lang, result);
            let owner = owner.clone();
            let readback =
                tokio::task::spawn_blocking(move || super::super::read_resources(&runtime(&owner)))
                    .await
                    .ok()
                    .flatten();
            (result.is_ok(), text, readback)
        } else {
            let progress = progress(weak.clone(), lang, ticket.clone());
            let result =
                super::super::entity::save_resource(&runtime(&owner), edit, &progress).await;
            let saved = matches!(
                result,
                Ok(None
                    | Some(
                        crate::runtime::proxy::runtime_config::HotConfigEditOutcome::Saved { .. }
                    ))
            );
            (
                saved,
                super::super::super::view::edit_feedback(lang, result),
                None,
            )
        };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if ui.get_routing_picker().ticket != ticket {
                return;
            }
            ui.set_routing_picker(Default::default());
            if ui.get_privacy_covered()
                || ui.get_page() != ApplicationPage::Routing
                || ui.get_routing_section() != RoutingSection::Resources
            {
                return;
            }
            let mut announce = !text.is_empty();
            if saved {
                ui.set_routing_entity_draft(Default::default());
                let state = runtime(&owner);
                let status = state.proxy().status();
                if let Some((_, submitted)) = reset {
                    // A new Core may have come online while the resource files were replaced.
                    announce &= submitted == running_core(&status);
                }
                super::super::publish(&ui, &state, &status, false);
            }
            if let Some(readback) = readback {
                super::super::publish_resources(&ui, &runtime(&owner), readback);
            }
            if announce {
                super::super::super::view::action_result(&ui, saved && reset.is_some(), text);
            }
        });
    });
    Ok(())
}

pub(crate) fn refresh_one(
    ui: &Dashboard,
    owner: &Owner,
    executor: &Handle,
    id: String,
    revision: u64,
    version: String,
) -> Result<(), &'static str> {
    if !ui.get_routing_picker().ticket.is_empty()
        || ui.get_routing_edit_busy()
        || !ui.get_routing_resource_editor_enabled()
        || ui.get_privacy_covered()
        || ui.get_page() != ApplicationPage::Routing
        || ui.get_routing_section() != RoutingSection::Resources
    {
        return Ok(());
    }
    let lang = runtime_lang(Some(&runtime(owner)));
    let mut picker = base(lang, UPDATE, words(lang, "resources", "update"));
    picker.close_label = words(lang, "common", "done").into();
    transfer(
        ui,
        owner,
        executor,
        picker,
        Transfer::One {
            id,
            revision,
            version,
        },
    )
}

fn progress(
    weak: slint::Weak<Dashboard>,
    lang: Lang,
    ticket: String,
) -> impl Fn(Value) + Sync + Send + 'static {
    // Weak is sendable; lock only while cloning it for the event-loop delivery.
    let weak = std::sync::Mutex::new(weak);
    move |frame: Value| {
        let Some(id) = frame["id"].as_str().map(str::to_owned) else {
            return;
        };
        let name = frame["name"].as_str().unwrap_or(&id).to_owned();
        let phase = frame["status"].as_str().unwrap_or("").to_owned();
        let percent = frame["percent"]
            .as_f64()
            .map(|percent| format!(" · {percent:.0}%"))
            .unwrap_or_default();
        let ticket = ticket.clone();
        if let Ok(weak) = weak.lock() {
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let mut picker = ui.get_routing_picker();
                if picker.ticket != ticket || !picker.transfer {
                    return;
                }
                picker.progress_id = id.into();
                picker.can_cancel = phase == "downloading";
                let prefix = match phase.as_str() {
                    "error" => words(lang, "resources", "updateFailed"),
                    "cancelled" => words(lang, "resources", "cancelled"),
                    _ => words(lang, "resources", "download"),
                };
                picker.status = format!("{prefix} · {name}{percent}").into();
                ui.set_routing_picker(picker);
            });
        }
    }
}

fn feedback(lang: Lang, result: &[Value]) -> String {
    let succeeded = result.iter().filter(|item| item["ok"] == true).count();
    let cancelled = result
        .iter()
        .filter(|item| item["errorCode"] == "RULE_RESOURCE_CANCELLED")
        .count();
    let failed = result.len() - succeeded - cancelled;
    let key = if result.is_empty() {
        "empty"
    } else if succeeded == result.len() {
        "success"
    } else if failed == result.len() {
        "failed"
    } else if cancelled == result.len() {
        "cancelled"
    } else {
        "partial"
    };
    locale_catalog(lang)["resources"]["updateResult"][key]
        .as_str()
        .unwrap_or("")
        .replace("{{succeeded}}", &succeeded.to_string())
        .replace("{{failed}}", &failed.to_string())
        .replace("{{cancelled}}", &cancelled.to_string())
}
