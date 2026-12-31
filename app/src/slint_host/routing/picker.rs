//! Window-local selection over the platform's existing application data.

use std::future::Future;

use polaris_slint_desktop_surface::{
    pages::RoutingPickerIntent, ApplicationPage, Dashboard, RoutingEntityKind, RoutingPickerAction,
    RoutingPickerData, RoutingPickerRow, RoutingPickerSource, RoutingSection,
};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use tokio::runtime::Handle;

use crate::{
    i18n::{runtime_lang, Lang},
    runtime::AppRuntime,
    slint_host::{view::Owner, words},
};

mod icons;
mod resources;
pub(crate) use icons::IconThumbnails;
pub(crate) use resources::{refresh_one, save_resource_with_progress};

const INVALID: &str = "ROUTING_ENTITY_INVALID";
const ENTITY_CHANGED: &str = "RULE_CONFLICT";

#[derive(Default)]
struct Entry {
    id: String,
    label: String,
    detail: String,
    source: RoutingPickerSource,
    missing: bool,
    thumbnail: bool,
}

pub(super) fn publish_copy(ui: &Dashboard, owner: &AppRuntime) {
    let lang = runtime_lang(Some(owner));
    #[cfg(desktop)]
    ui.set_routing_process_picker_label(words(lang, "procPick", "title").into());
    #[cfg(target_os = "android")]
    ui.set_routing_package_picker_label(words(lang, "mobileRules", "customAppPackages").into());
    ui.set_routing_sets_picker_label(words(lang, "appAdd", "tagSearchPh").into());
    ui.set_routing_icon_picker_label(words(lang, "appAdd", "icoOnline").into());
    ui.set_routing_icon_preview_label(words(lang, "appAdd", "icoPreview").into());
    ui.set_routing_library_label(words(lang, "resCatalog", "title").into());
    ui.set_routing_update_all_label(words(lang, "resources", "updateAll").into());
    let labels = &super::super::locale_catalog(lang)["resources"]["src"];
    ui.set_routing_resource_source_labels(ModelRc::new(VecModel::from(
        ["all", "builtin", "external"]
            .map(|key| labels[key].as_str().unwrap_or_default().into())
            .to_vec(),
    )));
    ui.set_routing_resource_loading(words(lang, "resources", "loading").into());
    ui.set_routing_resource_load_error(words(lang, "resources", "loadError").into());
    ui.set_routing_resource_source_label(words(lang, "resources", "srcFilter").into());
    ui.set_routing_resource_settings_label(words(lang, "resources", "autoUpdateSettings").into());
    ui.set_routing_resource_settings_short(words(lang, "resources", "updateSettingsShort").into());
    ui.set_routing_resource_download_label(words(lang, "resources", "download").into());
    ui.set_routing_resource_url_label(words(lang, "resources", "urlDownload").into());
    ui.set_routing_resource_reset_all_label(words(lang, "resources", "resetBuiltin").into());
    ui.set_routing_resource_reset_confirm(words(lang, "resources", "resetBuiltinConfirm").into());
    ui.set_routing_resource_reset_impact(words(lang, "resources", "resetBuiltinImpact").into());
    ui.set_routing_resource_auto_label(words(lang, "resources", "autoUpdateOnLabel").into());
    ui.set_routing_resource_manual_label(words(lang, "resources", "autoUpdateOffLabel").into());
    let columns = &super::super::locale_catalog(lang)["resources"]["col"];
    ui.set_routing_resource_columns(ModelRc::new(VecModel::from(
        ["name", "size", "updated"]
            .map(|key| columns[key].as_str().unwrap_or_default().into())
            .to_vec(),
    )));
    ui.set_routing_resource_reset_label(words(lang, "resources", "resetShort").into());
    ui.set_routing_resource_edit_label(words(lang, "common", "edit").into());
    ui.set_routing_resource_delete_label(words(lang, "common", "delete").into());
}

pub(crate) fn handle_picker(
    ui: &Dashboard,
    owner: &Owner,
    executor: &Handle,
    thumbnails: &IconThumbnails,
    intent: RoutingPickerIntent,
) -> Result<(), &'static str> {
    if ui.get_privacy_covered() || ui.get_page() != ApplicationPage::Routing {
        return Ok(());
    }
    use RoutingPickerAction::*;
    let mut picker = ui.get_routing_picker();
    if picker.inline_packages && matches!(intent.action, OpenSets | OpenIcons | PreviewIcon) {
        // A modal picker may replace the inline list. Package choices are already in the draft.
        picker = RoutingPickerData::default();
    }
    if matches!(intent.action, OpenResources | UpdateAll)
        || resources::owns(&picker) && !matches!(intent.action, Search | Toggle)
    {
        return resources::handle(ui, owner, executor, picker, intent.action);
    }
    if matches!(intent.action, OpenIcons | PreviewIcon)
        || icons::owns(&picker) && !matches!(intent.action, Search | Toggle)
    {
        return icons::handle(ui, owner, executor, thumbnails, picker, intent);
    }
    match intent.action {
        OpenProcesses | OpenPackages | OpenSets => {
            if ui.get_routing_edit_busy() || !picker.ticket.is_empty() {
                return Ok(());
            }
            open_application_picker(ui, owner, executor, intent.action, intent.value)?;
        }
        Search if !picker.ticket.is_empty() && !picker.busy => {
            if picker.thumbnail_gallery && picker.search != intent.value {
                thumbnails.cancel();
                picker.thumbnail_images = ModelRc::default();
                picker.thumbnail_first = 0;
            }
            picker.search = intent.value.into();
            publish_rows(ui, picker);
        }
        AllSources | Builtin | External if !picker.all_sources_label.is_empty() && !picker.busy => {
            picker.source = match intent.action {
                Builtin => RoutingPickerSource::Builtin,
                External => RoutingPickerSource::External,
                _ => RoutingPickerSource::All,
            };
            publish_rows(ui, picker);
        }
        SelectedOnly if !picker.selected_only_label.is_empty() && !picker.busy => {
            picker.selected_only = !picker.selected_only;
            publish_rows(ui, picker);
        }
        OpenResourcePage if picker.resources_page_link => {
            ui.invoke_open_routing_resources_from_picker();
        }
        Toggle if !picker.ticket.is_empty() && !picker.busy => {
            let id = intent.value;
            let visible = picker
                .visible_rows
                .iter()
                .any(|row| row.id == id && row.available);
            // The form can remove a selected package even while the search hides its row.
            let selected =
                picker.inline_packages && picker.rows.iter().any(|row| row.id == id && row.checked);
            if (!visible && !selected) || (picker.inline_packages && ui.get_routing_edit_busy()) {
                return Ok(());
            }
            picker.rows = ModelRc::new(VecModel::from(
                picker
                    .rows
                    .iter()
                    .map(|mut row| {
                        if row.id == id {
                            row.checked = !row.checked;
                        } else if picker.single_selection {
                            row.checked = false;
                        }
                        row
                    })
                    .collect::<Vec<_>>(),
            ));
            if picker.inline_packages {
                apply_selection(ui, &super::super::view::runtime(owner), &picker)?;
            }
            publish_rows(ui, picker);
        }
        Commit if !picker.ticket.is_empty() && !picker.busy => {
            apply_selection(ui, &super::super::view::runtime(owner), &picker)?;
            ui.set_routing_picker(Default::default());
        }
        Close if !picker.busy => ui.set_routing_picker(Default::default()),
        Refresh if !picker.ticket.is_empty() && !picker.busy => {
            let target = picker.target.to_string();
            let selection = picker
                .rows
                .iter()
                .filter(|row| row.checked)
                .map(|row| row.id.to_string())
                .collect();
            let lang = runtime_lang(Some(&super::super::view::runtime(owner)));
            load_application_picker(ui, owner, executor, lang, picker, &target, selection)?;
        }
        _ => {}
    }
    Ok(())
}

fn open_application_picker(
    ui: &Dashboard,
    owner: &Owner,
    executor: &Handle,
    action: RoutingPickerAction,
    target: String,
) -> Result<(), &'static str> {
    let android = is_package_target(ui, &target);
    let inline_packages = android && target == "packageNames";
    let rule_kind = rule_index(&target)
        .and_then(|index| rule_condition(ui, index))
        .map(|(kind, _)| kind)
        .unwrap_or_default();
    let rule_set = rule_resource_type(&rule_kind);
    let by_set = rule_set || matches!(target.as_str(), "geositeTags" | "geoipTags");
    if (action == RoutingPickerAction::OpenPackages) != android
        || (action == RoutingPickerAction::OpenSets) != by_set
    {
        return Err(INVALID);
    }
    let value = target_values(ui, &target).ok_or(ENTITY_CHANGED)?;
    let runtime = super::super::view::runtime(owner);
    let selected = picker_values(ui, &runtime, &rule_kind, &value)?;
    let lang = runtime_lang(Some(&runtime));
    let (title, section, placeholder, empty) = if rule_set {
        (
            super::super::locale_catalog(lang)["rules"]["types"][rule_kind.as_str()]["name"]
                .as_str()
                .unwrap_or_default(),
            "common",
            "search",
            words(lang, "common", "noResults"),
        )
    } else if by_set {
        (
            words(
                lang,
                "appAdd",
                if target == "geositeTags" {
                    "matchDomain"
                } else {
                    "matchIp"
                },
            ),
            "appAdd",
            "tagSearchPh",
            words(lang, "appAdd", "noMatchTag"),
        )
    } else if android {
        (
            words(lang, "mobileRules", "customAppPackages"),
            "common",
            "search",
            if inline_packages {
                words(lang, "common", "noResults")
            } else {
                words(lang, "mobileRules", "appNotInstalled")
            },
        )
    } else {
        (
            words(lang, "procPick", "title"),
            "procPick",
            "searchPh",
            words(lang, "procPick", "noMatch"),
        )
    };
    let mut picker = RoutingPickerData {
        ticket: super::entity::entity_id("", "picker").into(),
        target: target.as_str().into(),
        inline_packages,
        rule_condition_type: rule_kind,
        title: title.into(),
        placeholder: words(lang, section, placeholder).into(),
        no_match: empty.into(),
        close_label: words(lang, "common", "cancel").into(),
        commit_label: words(lang, "common", "done").into(),
        refresh_label: words(lang, "common", "refresh").into(),
        commit_empty: true,
        ..Default::default()
    };
    if rule_set {
        let labels = &super::super::locale_catalog(lang)["resources"]["src"];
        picker.all_sources_label = labels["all"].as_str().unwrap_or_default().into();
        picker.builtin_label = labels["builtin"].as_str().unwrap_or_default().into();
        picker.external_label = labels["external"].as_str().unwrap_or_default().into();
    }
    if !picker.rule_condition_type.is_empty() {
        picker.selected_only_format = words(lang, "rules", "candidateSelected").into();
    }
    if picker.rule_condition_type == "ruleSet" {
        if cfg!(desktop) {
            picker.resources_page_label = words(lang, "appAdd", "gotoResources").into();
            picker.resources_page_link = true;
        }
        picker.missing_references_format = words(lang, "rules", "ruleSetMissingHint").into();
    }
    load_application_picker(ui, owner, executor, lang, picker, &target, selected)
}

fn rule_condition(ui: &Dashboard, index: usize) -> Option<(slint::SharedString, String)> {
    let draft = ui.get_routing_rule_draft();
    let row = draft.open.then(|| draft.conditions.row_data(index))??;
    let kind = draft
        .condition_types
        .ids
        .row_data(row.kind.try_into().ok()?)?;
    Some((kind, row.values.to_string()))
}

fn is_package_target(ui: &Dashboard, target: &str) -> bool {
    cfg!(target_os = "android")
        && (target == "packageNames"
            || rule_index(target)
                .and_then(|index| rule_condition(ui, index))
                .is_some_and(|(kind, _)| kind == "processPath"))
}

fn target_values(ui: &Dashboard, target: &str) -> Option<String> {
    if let Some(index) = rule_index(target) {
        let (kind, values) = rule_condition(ui, index)?;
        return (kind == "processName" || kind == "processPath" || rule_resource_type(&kind))
            .then_some(values);
    }
    let draft = ui.get_routing_entity_draft();
    (ui.get_routing_section() == RoutingSection::Applications
        && draft.open
        && draft.kind == RoutingEntityKind::Application
        && matches!(
            target,
            "processNames" | "packageNames" | "geositeTags" | "geoipTags"
        ))
    .then_some(())?;
    draft
        .fields
        .iter()
        .find(|field| field.id == target)
        .map(|field| field.text.to_string())
}

fn rule_resource_type(kind: &str) -> bool {
    matches!(kind, "geosite" | "geoip" | "ruleSet")
}

fn rule_index(target: &str) -> Option<usize> {
    target.strip_prefix("rule:")?.parse().ok()
}

fn picker_values(
    ui: &Dashboard,
    owner: &AppRuntime,
    kind: &str,
    value: &str,
) -> Result<Vec<String>, &'static str> {
    if kind.is_empty() {
        return Ok(super::entity::split_lines(value)
            .into_iter()
            .map(str::to_owned)
            .collect());
    }
    let before = super::editor::displayed_rule_conditions(owner, &ui.get_routing_rule_draft())
        .ok_or(ENTITY_CHANGED)?;
    let (values, _) = super::editor::resolve_condition_values(&before, kind, value);
    Ok(values.into_iter().map(str::to_owned).collect())
}

fn apply_selection(
    ui: &Dashboard,
    owner: &AppRuntime,
    picker: &RoutingPickerData,
) -> Result<(), &'static str> {
    let target = picker.target.as_str();
    let old = target_values(ui, target).ok_or(ENTITY_CHANGED)?;
    if let Some(index) = rule_index(target) {
        if !rule_condition(ui, index).is_some_and(|(kind, _)| kind == picker.rule_condition_type) {
            return Err(ENTITY_CHANGED);
        }
    }
    let mut selected: Vec<_> = picker
        .rows
        .iter()
        .filter(|row| row.checked)
        .map(|row| row.id.to_string())
        .collect();
    // Keep the saved/text-entry order for choices that were never changed.
    let mut values = Vec::new();
    for current in picker_values(ui, owner, &picker.rule_condition_type, &old)? {
        if let Some(index) = selected.iter().position(|row| row == &current) {
            values.push(selected.remove(index));
        }
    }
    values.extend(selected);
    let value = values.join("\n");
    if let Some(index) = rule_index(target) {
        let mut draft = ui.get_routing_rule_draft();
        let mut row = draft.conditions.row_data(index).ok_or(ENTITY_CHANGED)?;
        row.values = value.as_str().into();
        draft.conditions.set_row_data(index, row);
        if value != old {
            draft.can_move_up = false;
            draft.can_move_down = false;
            ui.set_routing_rule_draft(draft);
            ui.set_routing_rule_test_result("".into());
            ui.set_routing_rule_test_serial(ui.get_routing_rule_test_serial().wrapping_add(1));
        }
    } else {
        let draft = ui.get_routing_entity_draft();
        let (index, mut field) = draft
            .fields
            .iter()
            .enumerate()
            .find(|(_, field)| field.id == target)
            .ok_or(ENTITY_CHANGED)?;
        field.text = value.into();
        draft.fields.set_row_data(index, field);
    }
    Ok(())
}

fn load_application_picker(
    ui: &Dashboard,
    owner: &Owner,
    executor: &Handle,
    lang: Lang,
    picker: RoutingPickerData,
    target: &str,
    selected: Vec<String>,
) -> Result<(), &'static str> {
    if rule_resource_type(&picker.rule_condition_type) {
        let owner = owner.clone();
        let kind = picker.rule_condition_type.to_string();
        load(
            ui,
            executor,
            lang,
            picker,
            selected,
            (
                words(lang, "rules", "candidatesFailed"),
                words(lang, "common", "noResults"),
            ),
            async move {
                tokio::task::spawn_blocking(move || {
                    read_rule_resources(&super::super::view::runtime(&owner), &kind, lang)
                })
                .await
                .map_err(|error| error.to_string())?
            },
        );
        return Ok(());
    }
    if matches!(target, "geositeTags" | "geoipTags") {
        let owner = owner.clone();
        let kind = if target == "geositeTags" {
            "geosite"
        } else {
            "geoip"
        };
        load(
            ui,
            executor,
            lang,
            picker,
            selected,
            (
                words(lang, "resCatalog", "loadFailed"),
                words(lang, "appAdd", "noMatchTag"),
            ),
            async move {
                tokio::task::spawn_blocking(move || {
                    read_sets(&super::super::view::runtime(&owner), kind, lang)
                })
                .await
                .map_err(|error| error.to_string())?
            },
        );
        return Ok(());
    }
    #[cfg(desktop)]
    if target != "packageNames" {
        let path_only = rule_index(target)
            .and_then(|index| rule_condition(ui, index))
            .is_some_and(|(kind, _)| kind == "processPath");
        load(
            ui,
            executor,
            lang,
            picker,
            selected,
            (
                words(lang, "procPick", "error"),
                words(lang, "procPick", "empty"),
            ),
            read_processes(path_only),
        );
        return Ok(());
    }
    #[cfg(target_os = "android")]
    if is_package_target(ui, target) {
        load(
            ui,
            executor,
            lang,
            picker,
            selected,
            (
                words(lang, "mobileRules", "customAppPackagesFailed"),
                words(lang, "mobileRules", "appNotInstalled"),
            ),
            read_packages(),
        );
        return Ok(());
    }
    let _ = (ui, executor, lang, picker, target, selected);
    Err(INVALID)
}

fn load(
    ui: &Dashboard,
    executor: &Handle,
    lang: Lang,
    mut picker: RoutingPickerData,
    selected: Vec<String>,
    (error, empty): (&'static str, &'static str),
    read: impl Future<Output = Result<Vec<Entry>, String>> + Send + 'static,
) {
    let ticket = picker.ticket.to_string();
    picker.busy = true;
    picker.status = words(lang, "common", "loading").into();
    ui.set_routing_picker(picker);
    let weak = ui.as_weak();
    executor.spawn(async move {
        let result = read.await;
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let Some(mut picker) = current(&ui, &ticket) else {
                return;
            };
            let selected = if picker.inline_packages {
                let Some(value) = target_values(&ui, picker.target.as_str()) else {
                    return;
                };
                super::entity::split_lines(&value)
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            } else {
                selected
            };
            let unavailable = result.is_err();
            let mut entries = result.unwrap_or_default();
            picker.status = if unavailable {
                error
            } else if entries.is_empty() && !picker.inline_packages {
                empty
            } else {
                ""
            }
            .into();
            for value in &selected {
                if !entries.iter().any(|row| row.id == *value) {
                    let missing = !unavailable
                        && picker.rule_condition_type == "ruleSet"
                        && matches_missing_rule_resource(value, &entries);
                    entries.push(Entry {
                        id: value.clone(),
                        label: value.clone(),
                        detail: if missing
                            || ((unavailable || picker.rule_condition_type != "ruleSet")
                                && rule_resource_type(&picker.rule_condition_type)
                                && !value.contains("://"))
                        {
                            words(
                                lang,
                                "rules",
                                if unavailable {
                                    "candidatesFailed"
                                } else {
                                    "candidateNotLocal"
                                },
                            )
                            .into()
                        } else {
                            String::new()
                        },
                        missing,
                        ..Default::default()
                    });
                }
            }
            if is_package_target(&ui, picker.target.as_str())
                || rule_resource_type(&picker.rule_condition_type)
            {
                entries.sort_by_key(|row| !selected.contains(&row.id));
            }
            let rows: Vec<_> = entries
                .into_iter()
                .map(|row| RoutingPickerRow {
                    checked: selected.contains(&row.id),
                    id: row.id.into(),
                    label: row.label.into(),
                    detail: row.detail.into(),
                    available: true,
                    source: row.source,
                    missing: row.missing,
                    thumbnail: row.thumbnail,
                })
                .collect();
            picker.rows = ModelRc::new(VecModel::from(rows));
            picker.busy = false;
            publish_rows(&ui, picker);
        });
    });
}

fn current(ui: &Dashboard, ticket: &str) -> Option<RoutingPickerData> {
    let picker = ui.get_routing_picker();
    (ui.get_page() == ApplicationPage::Routing
        && !ui.get_privacy_covered()
        && !ticket.is_empty()
        && picker.ticket == ticket)
        .then_some(picker)
}

fn matches_picker_search(row: &RoutingPickerRow, search: &str) -> bool {
    search.is_empty()
        || row.label.to_lowercase().contains(search)
        || row.detail.to_lowercase().contains(search)
        || row.id.to_lowercase().contains(search)
}

fn visible_picker_rows(picker: &RoutingPickerData, search: &str) -> Vec<RoutingPickerRow> {
    picker
        .rows
        .iter()
        .filter(|row| {
            (picker.source == RoutingPickerSource::All || picker.source == row.source)
                && (!picker.selected_only || row.checked)
                && matches_picker_search(row, search)
        })
        .collect()
}

fn publish_rows(ui: &Dashboard, mut picker: RoutingPickerData) {
    let search = picker.search.trim().to_lowercase();
    let rows = visible_picker_rows(&picker, &search);
    let choices = if resources::owns(&picker) {
        rows.iter()
            .filter(|row| row.available && row.checked)
            .count()
    } else {
        picker
            .rows
            .iter()
            .filter(|row| row.available && row.checked)
            .count()
    };
    picker.checked_count = choices.try_into().unwrap_or(i32::MAX);
    picker.selected_only_label = picker
        .selected_only_format
        .as_str()
        .replace("{{n}}", &choices.to_string())
        .into();
    if !picker.missing_references_format.is_empty() {
        let missing = picker
            .rows
            .iter()
            .filter(|row| row.checked && row.missing)
            .count();
        picker.missing_references = if missing == 0 {
            "".into()
        } else {
            picker
                .missing_references_format
                .as_str()
                .replace("{{n}}", &missing.to_string())
                .into()
        };
        picker.resources_page_link = !picker.resources_page_label.is_empty()
            && (missing != 0
                || !picker.rows.iter().any(|row| {
                    row.source != RoutingPickerSource::All && matches_picker_search(&row, &search)
                }));
    }
    let mut next = ModelRc::new(VecModel::from(rows));
    super::retain_identified_rows(&picker.visible_rows, &mut next, |row| &row.id);
    picker.visible_rows = next;
    ui.set_routing_picker(picker);
}

#[cfg(desktop)]
async fn read_processes(path_only: bool) -> Result<Vec<Entry>, String> {
    let processes = crate::commands::system::list_processes().await?;
    let mut seen = std::collections::BTreeSet::new();
    let mut rows = Vec::new();
    for process in processes {
        let paths = process.path.into_iter().chain(process.additional_paths);
        if path_only {
            for path in paths {
                if seen.insert(path.clone())
                    && polaris_config_engine::user_config::rule_validate::validate_rule_value(
                        "processPath",
                        &path,
                    )
                {
                    rows.push(Entry {
                        id: path.clone(),
                        label: process.name.clone(),
                        detail: path,
                        ..Default::default()
                    });
                }
            }
        } else if polaris_config_engine::user_config::rule_validate::validate_rule_value(
            "processName",
            &process.name,
        ) {
            rows.push(Entry {
                label: process.name.clone(),
                id: process.name,
                detail: paths.collect::<Vec<_>>().join(" · "),
                ..Default::default()
            });
        }
    }
    Ok(rows)
}

#[cfg(target_os = "android")]
async fn read_packages() -> Result<Vec<Entry>, String> {
    let mut apps = crate::runtime::proxy::android_bridge::installed_apps().await?;
    apps.sort_by_key(|app| app.system);
    Ok(apps
        .into_iter()
        .filter(|app| {
            polaris_config_engine::user_config::rule_validate::is_android_package_name(
                &app.package_name,
            )
        })
        .map(|app| Entry {
            id: app.package_name.clone(),
            label: app.label,
            detail: app.package_name,
            ..Default::default()
        })
        .collect())
}

fn rule_resource_value(kind: &str, id: &str) -> Option<String> {
    use polaris_config_engine::user_config::{geo_tag_of, rule_validate::validate_rule_value};

    let value = if kind == "ruleSet" {
        format!("res:{id}")
    } else {
        geo_tag_of(id)
            .strip_prefix(kind)?
            .strip_prefix('-')?
            .to_owned()
    };
    validate_rule_value(kind, &value).then_some(value)
}

fn matches_missing_rule_resource(value: &str, entries: &[Entry]) -> bool {
    use polaris_config_engine::user_config::geo_tag_of;

    let Some(id) = value.strip_prefix("res:") else {
        return false;
    };
    !entries.iter().any(|entry| {
        !entry.missing
            && entry
                .id
                .strip_prefix("res:")
                .is_some_and(|known| geo_tag_of(known) == geo_tag_of(id))
    })
}

fn read_rule_resources(state: &AppRuntime, kind: &str, lang: Lang) -> Result<Vec<Entry>, String> {
    use polaris_config_engine::user_config::geo_tag_of;
    use std::collections::BTreeSet;

    let (saved, _) = state.config().published_config().ok_or(ENTITY_CHANGED)?;
    let effective = super::effective_routing(state, &saved)?;
    let resources =
        crate::commands::rules::list_resources_for_config(state, effective.unwrap_or(saved))
            .ok_or(ENTITY_CHANGED)?;
    let available_tags: BTreeSet<_> = resources
        .iter()
        .filter(|row| row.file_exists)
        .map(|row| geo_tag_of(&row.resource.id).to_owned())
        .collect();
    let mut unique = std::collections::BTreeMap::<String, (bool, Entry)>::new();
    for row in resources {
        let source = if row.builtin {
            RoutingPickerSource::Builtin
        } else {
            RoutingPickerSource::External
        };
        let item = row.resource;
        let Some(id) = rule_resource_value(kind, &item.id) else {
            continue;
        };
        let status = if row.file_exists {
            words(
                lang,
                "resCatalog",
                if row.builtin { "bundled" } else { "downloaded" },
            )
        } else {
            words(lang, "rules", "candidateNotLocal")
        };
        let label = if kind == "ruleSet" {
            item.name
        } else {
            id.clone()
        };
        let detail = format!("{} · {status}", item.id);
        // Geosite / GeoIP can have a bundled and a downloaded file for the
        // same tag. Keep the choice available if either file is usable.
        let key = id.to_lowercase();
        if unique
            .get(&key)
            .is_none_or(|(exists, _)| !exists && row.file_exists)
        {
            unique.insert(
                key,
                (
                    row.file_exists,
                    Entry {
                        id,
                        label,
                        detail,
                        source,
                        missing: !available_tags.contains(geo_tag_of(&item.id)),
                        ..Default::default()
                    },
                ),
            );
        }
    }
    Ok(unique.into_values().map(|(_, entry)| entry).collect())
}

fn read_sets(state: &AppRuntime, kind: &str, lang: Lang) -> Result<Vec<Entry>, String> {
    use std::collections::BTreeSet;
    let (config, _) = state.config().published_config().ok_or(ENTITY_CHANGED)?;
    let resources =
        crate::commands::rules::list_resources_for_config(state, config).ok_or(ENTITY_CHANGED)?;
    let prefix = format!("{kind}-");
    let available: BTreeSet<String> = resources
        .into_iter()
        .filter(|row| row.file_exists)
        .filter_map(|row| {
            let id = row
                .resource
                .id
                .strip_prefix("builtin:")
                .unwrap_or(&row.resource.id);
            id.strip_prefix(&prefix).map(str::to_owned)
        })
        .collect();
    let mut names: BTreeSet<_> = polaris_config_engine::user_config::builtin_catalog_result()
        .items
        .into_iter()
        .filter(|item| item.category == kind)
        .map(|item| item.name)
        .collect();
    names.extend(available.iter().cloned());
    Ok(names
        .into_iter()
        .map(|id| Entry {
            detail: if available.contains(&id) {
                words(lang, "resCatalog", "downloaded").into()
            } else {
                words(lang, "appAdd", "missingHint").replace("{{n}}", "1")
            },
            label: id.clone(),
            id,
            ..Default::default()
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn available_bundled_rule_set_satisfies_an_unprefixed_alias() {
        let entries = [
            Entry {
                id: "res:builtin:geosite-cn".into(),
                ..Default::default()
            },
            Entry {
                id: "res:missing".into(),
                missing: true,
                ..Default::default()
            },
        ];
        assert!(!matches_missing_rule_resource("res:geosite-cn", &entries));
        assert!(!matches_missing_rule_resource(
            "https://example.invalid/rules.srs",
            &entries
        ));
        assert!(matches_missing_rule_resource("res:missing", &entries));
        assert!(matches_missing_rule_resource("res:not-present", &entries));
    }

    #[test]
    fn resource_picker_filters_without_discarding_selection() {
        let picker = RoutingPickerData {
            rows: ModelRc::new(VecModel::from(vec![
                RoutingPickerRow {
                    id: "res:builtin:geosite-cn".into(),
                    label: "China".into(),
                    source: RoutingPickerSource::Builtin,
                    checked: true,
                    ..Default::default()
                },
                RoutingPickerRow {
                    id: "res:outside".into(),
                    label: "External China".into(),
                    source: RoutingPickerSource::External,
                    ..Default::default()
                },
                RoutingPickerRow {
                    id: "res:missing".into(),
                    label: "Saved China".into(),
                    checked: true,
                    ..Default::default()
                },
            ])),
            search: " china ".into(),
            source: RoutingPickerSource::External,
            ..Default::default()
        };
        let visible = visible_picker_rows(&picker, "china");
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, "res:outside");

        let picker = RoutingPickerData {
            source: RoutingPickerSource::All,
            selected_only: true,
            ..picker
        };
        let ids = visible_picker_rows(&picker, "china")
            .into_iter()
            .map(|row| row.id.to_string())
            .collect::<Vec<_>>();
        assert_eq!(ids, vec!["res:builtin:geosite-cn", "res:missing"]);
    }

    #[test]
    fn editor_resource_choices_use_the_right_reference_for_each_condition() {
        assert_eq!(
            rule_resource_value("geosite", "builtin:geosite-cn").as_deref(),
            Some("cn")
        );
        assert_eq!(
            rule_resource_value("geoip", "geoip-us").as_deref(),
            Some("us")
        );
        assert_eq!(rule_resource_value("geoip", "geosite-us"), None);
        assert_eq!(rule_resource_value("geosite", "geosite-"), None);
        assert_eq!(
            rule_resource_value("ruleSet", "builtin:geosite-cn").as_deref(),
            Some("res:builtin:geosite-cn"),
        );
        assert_eq!(
            rule_resource_value("ruleSet", "local-custom").as_deref(),
            Some("res:local-custom")
        );
    }
}
