//! Projection and write admission for the existing routing entity collections.

use std::collections::BTreeSet;

use polaris_config_engine::user_config::{
    all_presets_dto, network_profile::is_valid_wifi_ssid, rule_validate::validate_rule_value,
    CustomAppPreset,
};
use polaris_helper_proto::Platform;
use polaris_slint_desktop_surface::{
    pages::{RoutingEntityEdit, RoutingEntityIdentity},
    Dashboard, RoutingApplicationForm, RoutingEntityDraft, RoutingEntityField, RoutingEntityKind,
    RoutingFieldKind,
};
use serde::Deserialize;
use serde_json::{json, Value};
use slint::{ModelExt, ModelRc, SharedString, VecModel};

use super::{
    application::{categories::Categories, has_local_match, sorted_ids},
    apply_editor_write,
    editor::{Choices, RuleWriteResult},
    effective_routing_snapshot, scene_stage_revision, staged_write_error, EditorStage,
    WriteReceipt, WriteResult,
};
use crate::{
    commands::{
        config::{config_version, overlay_runtime_staged_settings, stage_runtime_routing_edit},
        rules::configured_rules_in_order,
    },
    i18n::{runtime_lang, Lang},
    runtime::{
        config::{Decision, PreparedConfigEdit, RoutingPlacement, StagedRoutingScope},
        proxy::runtime_config::StagedSaveOwner,
        AppRuntime,
    },
    slint_host::{locale_catalog, words},
};

pub(super) mod app_icon;
mod dns;
mod dns_defaults;
pub(super) mod resource;
pub(super) mod wifi;
pub(super) use dns::{
    format_reference as dns_reference_label, protected_server as protected_dns_server,
    reference_index as dns_reference_index, server_name as dns_server_name,
};
pub(super) use dns_defaults::{
    publish as publish_dns_defaults, server_description as dns_server_description,
};

#[cfg(all(test, desktop))]
mod tests;

const INVALID: &str = "ROUTING_ENTITY_INVALID";
const CONFLICT: &str = "RULE_CONFLICT";

pub(super) fn publish_copy(ui: &Dashboard, owner: &AppRuntime) {
    let lang = runtime_lang(Some(owner));
    #[cfg(mobile)]
    ui.set_dns_protection(crate::slint_host::network_settings::dns_protection_copy(
        lang,
    ));
    let labels = locale_catalog(lang);
    let dns = &labels["settings"]["dns"];
    let workspaces = &labels["rules"]["dnsWorkspace"];
    ui.set_routing_dns_edit_label(words(lang, "common", "edit").into());
    let (rules, servers) = if cfg!(mobile) {
        let mobile = &labels["mobileRules"];
        (&mobile["dnsRulesTab"], &mobile["dnsServersTab"])
    } else {
        (&workspaces["rulesTab"], &workspaces["serversTab"])
    };
    ui.set_routing_dns_labels(ModelRc::new(VecModel::from(
        [rules, servers, &workspaces["groupsTab"]]
            .map(|label| SharedString::from(text(label)))
            .to_vec(),
    )));
    ui.set_routing_entity_add_labels(ModelRc::new(VecModel::from(vec![
        text(&labels["rules"]["networkProfile"]["add"]).into(),
        words(lang, "appPolicy", "addApp").into(),
        text(&labels["resources"]["urlDlgTitle"]).into(),
        text(&dns["addServer"]).into(),
        text(&dns["addGroup"]).into(),
    ])));
    ui.set_routing_reset_builtins_label(words(lang, "resources", "resetShort").into());
}

pub(crate) fn begin_entity_edit(
    ui: &Dashboard,
    owner: &AppRuntime,
    kind: RoutingEntityKind,
    id: &str,
) -> Result<(), &'static str> {
    let (config, revision) = owner.config().published_config().ok_or(CONFLICT)?;
    let saved_version = config_version(&config);
    let (effective, staged_revision) = effective_routing_snapshot(owner, &config)?;
    let display = effective.as_ref().unwrap_or(&config);
    let collection = match kind {
        RoutingEntityKind::DnsServer => Some("dnsServers"),
        RoutingEntityKind::DnsGroup => Some("dnsServerGroups"),
        RoutingEntityKind::Network => Some(super::NETWORK_PROFILES),
        _ => None,
    };
    if let Some(key) = collection {
        if effective.is_some()
            && find(&config, key, "id", id).is_none()
            && find(display, key, "id", id).is_some()
        {
            return Err("CONFIG_WRITE_PENDING");
        }
    }
    let pending_application = kind == RoutingEntityKind::Application
        && !id.is_empty()
        && APPLICATION_ROWS.iter().any(|&(collection, key)| {
            find(display, collection, key, id) != find(&config, collection, key, id)
        });
    let lang = runtime_lang(Some(owner));
    let details = match kind {
        RoutingEntityKind::Network => network_draft(display, id, lang)?,
        RoutingEntityKind::Application => app_draft(display, &config, id, lang)?,
        RoutingEntityKind::DnsServer | RoutingEntityKind::DnsGroup => {
            dns::draft(display, kind, id, lang)?
        }
        RoutingEntityKind::Resource => resource::draft(display, id, lang)?,
        RoutingEntityKind::DnsDefault
        | RoutingEntityKind::RegionRouting
        | RoutingEntityKind::TrafficMode => return Err(INVALID),
    };
    if owner.config().saved_revision() != revision {
        return Err(CONFLICT);
    }
    if kind == RoutingEntityKind::Network {
        super::scene_status::bind_editor_overlap(ui, display, lang);
    }
    if kind == RoutingEntityKind::Application {
        let icon =
            find(display, "customAppPresets", "id", id).map_or("", |app| text(&app["iconUrl"]));
        app_icon::show_saved(ui, owner, icon);
    }
    let common = &locale_catalog(lang)["common"];
    let (condition_fields, condition_tabs): (Vec<_>, Vec<SharedString>) = [
        (
            "processNames",
            text(&locale_catalog(lang)["appAdd"]["matchProcess"]),
        ),
        (
            "packageNames",
            text(&locale_catalog(lang)["mobileRules"]["seg"]["apps"]),
        ),
        (
            "geositeTags",
            text(&locale_catalog(lang)["appAdd"]["matchDomain"]),
        ),
        (
            "geoipTags",
            text(&locale_catalog(lang)["appAdd"]["matchIp"]),
        ),
    ]
    .into_iter()
    .filter_map(|(id, label)| {
        details
            .fields
            .iter()
            .position(|field| field.id == id)
            .map(|index| (index as i32, label.into()))
    })
    .unzip();
    let application_form = if kind == RoutingEntityKind::Application && id.is_empty() {
        new_application_form(&details.fields, lang)
    } else {
        RoutingApplicationForm::default()
    };
    if kind == RoutingEntityKind::DnsServer {
        let host = details.fields.iter().position(|field| field.id == "host");
        ui.on_routing_dns_needs_bootstrap(move |draft| {
            host.and_then(|index| draft.fields.row_data_tracked(index))
                .is_some_and(|field| dns::needs_bootstrap(&field.text))
        });
    }
    let visit = ui.get_routing_entity_visit().wrapping_add(1);
    ui.set_routing_entity_visit(visit);
    RoutingEntityEdit::open_editor(
        ui,
        RoutingEntityDraft {
            open: true,
            dirty: false,
            visit,
            kind,
            id: id.into(),
            saved_revision: revision.to_string().into(),
            saved_version: saved_version.into(),
            row_stage_revision: if pending_application {
                staged_revision.to_string().into()
            } else {
                SharedString::default()
            },
            title: details.title.into(),
            dns_group: if kind == RoutingEntityKind::DnsGroup {
                dns::group_copy(lang)
            } else {
                Default::default()
            },
            fields: ModelRc::new(VecModel::from(details.fields)),
            application_condition_fields: ModelRc::new(VecModel::from(condition_fields)),
            application_condition_tabs: ModelRc::new(VecModel::from(condition_tabs)),
            application_form,
            confirm_label: match (kind, id) {
                (RoutingEntityKind::Resource, "") => words(lang, "resources", "download"),
                (RoutingEntityKind::Resource, id) if id.starts_with("builtin:") => {
                    words(lang, "resources", "resetBuiltin")
                }
                (RoutingEntityKind::Application, "") => words(lang, "appAdd", "submit"),
                _ => text(&common["save"]),
            }
            .into(),
            delete_label: if id.is_empty() || !details.delete_allowed {
                "".into()
            } else {
                text(&common["delete"]).into()
            },
            delete_confirm_label: words(lang, "rules", "deleteConfirmAgain").into(),
            delete_notice: details.delete_notice.into(),
        },
    );
    Ok(())
}

pub(crate) async fn save_entity(owner: &AppRuntime, edit: RoutingEntityEdit) -> WriteResult {
    if edit.identity.kind == RoutingEntityKind::DnsDefault {
        return dns_defaults::save(owner, edit).await;
    }
    if matches!(
        edit.identity.kind,
        RoutingEntityKind::RegionRouting | RoutingEntityKind::TrafficMode
    ) {
        return super::region::save(owner, edit).await;
    }
    let identity = edit.identity;
    let fields = FieldValues(&edit.fields);
    if matches!(
        identity.kind,
        RoutingEntityKind::DnsServer | RoutingEntityKind::DnsGroup
    ) && identity.row_stage_revision.is_some()
    {
        return dns::toggle_row(owner, identity, fields.get("expectedEnabled")).await;
    }
    let custom = identity.kind == RoutingEntityKind::Application;
    let new_app_id = (custom && identity.id.is_empty() && fields.get("preset") == "custom")
        .then(|| entity_id("", "custom-app"));
    let icon = if custom && matches!(fields.get("iconMethod"), "url" | "online") {
        app_icon::source(&fields)?.map(|source| {
            (
                new_app_id.as_deref().unwrap_or(&identity.id).to_owned(),
                source.to_owned(),
            )
        })
    } else {
        None
    };
    let result = edit_entity(owner, identity, Some(edit.fields), new_app_id.as_deref()).await?;
    if let Some((app_id, source)) = icon.filter(|(app_id, _)| !app_id.is_empty()) {
        use crate::runtime::proxy::runtime_config::HotConfigEditOutcome::Saved;
        match &result {
            WriteReceipt::Runtime(None | Some(Saved { .. })) => {
                app_icon::promote(owner, &app_id, &source).await;
            }
            WriteReceipt::Staged => {
                // The user submitted this source. Keep any bytes in the shared
                // preview cache while the configuration still belongs to the draft.
                let _ = crate::icon_cache::preview_icon_bytes(owner, &source).await;
            }
            _ => {}
        }
    }
    Ok(result)
}

pub(super) async fn save_resource(
    owner: &AppRuntime,
    edit: RoutingEntityEdit,
    progress: &(dyn Fn(Value) + Sync),
) -> RuleWriteResult {
    resource::save(owner, edit.identity, &edit.fields, progress).await
}

pub(crate) async fn create_rule_scene(
    owner: &AppRuntime,
    edit: RoutingEntityEdit,
) -> (WriteResult, Option<(String, String)>) {
    let id = entity_id("", "netenv");
    let (stage, prepared) =
        match prepare_entity_edit(owner, edit.identity, Some(edit.fields), Some(&id)) {
            Ok((stage, Some(prepared))) => (stage, prepared),
            Ok((_, None)) => return (Err(CONFLICT), None),
            Err(code) => return (Err(code), None),
        };
    let version = config_version(&prepared.candidate);
    (
        apply_editor_write(owner, &prepared, stage).await,
        Some((id, version)),
    )
}

pub(crate) async fn delete_entity(
    owner: &AppRuntime,
    identity: RoutingEntityIdentity,
) -> WriteResult {
    if identity.id.is_empty() {
        return Err(INVALID);
    }
    if identity.kind == RoutingEntityKind::Resource {
        return resource::delete(owner, identity).await;
    }
    if identity.kind == RoutingEntityKind::Application
        && identity.from_row
        && is_builtin_app(&identity.id)
    {
        return Err(INVALID);
    }
    edit_entity(owner, identity, None, None).await
}

async fn edit_entity(
    owner: &AppRuntime,
    identity: RoutingEntityIdentity,
    fields: Option<Vec<(String, String)>>,
    new_id: Option<&str>,
) -> WriteResult {
    if identity.kind == RoutingEntityKind::Application && !identity.id.is_empty() {
        if let Some(receipt) = revise_pending_application(owner, &identity, fields.as_deref())? {
            return Ok(receipt);
        }
    }
    let (stage, edit) = prepare_entity_edit(owner, identity, fields, new_id)?;
    match edit {
        Some(edit) => apply_editor_write(owner, &edit, stage).await,
        None => Ok(WriteReceipt::Runtime(None)),
    }
}

const APPLICATION_ROWS: [(&str, &str); 2] = [("appRules", "appId"), ("customAppPresets", "id")];

fn pending_application_path(path: &str, id: &str) -> bool {
    path.split_once('/').is_some_and(|(collection, row)| {
        row == id && APPLICATION_ROWS.iter().any(|(name, _)| collection == *name)
    })
}

fn revise_pending_application(
    owner: &AppRuntime,
    identity: &RoutingEntityIdentity,
    fields: Option<&[(String, String)]>,
) -> Result<Option<WriteReceipt>, &'static str> {
    let config = owner.config();
    let (saved, revision) = config.published_config().ok_or(CONFLICT)?;
    if revision != identity.saved_revision || config_version(&saved) != identity.saved_version {
        return Err(CONFLICT);
    }
    let mut effective = saved.clone();
    let staged =
        overlay_runtime_staged_settings(owner, &mut effective).map_err(staged_write_error)?;
    if identity
        .row_stage_revision
        .is_some_and(|expected| expected != staged.revision)
    {
        return Err(CONFLICT);
    }
    let id = identity.id.as_str();
    if !staged
        .fields
        .iter()
        .any(|field| pending_application_path(field.path(), id))
    {
        return Ok(None);
    }
    if identity.row_stage_revision.is_none() {
        return Err(CONFLICT);
    }
    if !apply_application(
        &mut effective,
        Platform::current(),
        id,
        fields.map(FieldValues),
        None,
        Some(&saved),
    )? {
        return Ok(Some(WriteReceipt::Runtime(None)));
    }

    let (result, edit) = config
        .prepare_config_edit(|candidate| {
            if config.saved_revision() != revision
                || config_version(candidate) != identity.saved_version
            {
                return Decision::Skip(Err(CONFLICT));
            }
            for (collection, key) in APPLICATION_ROWS {
                let value = find(&effective, collection, key, id);
                if value != find(candidate, collection, key, id) {
                    if let Err(error) = replace(candidate, collection, key, id, value.cloned()) {
                        return Decision::Skip(Err(error));
                    }
                }
            }
            Decision::Write(Ok(()))
        })
        .map_err(|_| "CONFIG_WRITE_FAILED")?;
    result?;
    let edit = edit.ok_or(CONFLICT)?;
    let receipt = stage_runtime_routing_edit(
        owner,
        &edit,
        staged.revision,
        StagedSaveOwner::capture(owner.proxy(), revision),
        StagedRoutingScope::Application,
        RoutingPlacement::ReviseApplication(id),
    )
    .map_err(staged_write_error)?;
    Ok(Some(
        if receipt
            .fields
            .iter()
            .any(|field| pending_application_path(field.path(), id))
        {
            WriteReceipt::Staged
        } else {
            WriteReceipt::Reverted
        },
    ))
}

fn prepare_entity_edit(
    owner: &AppRuntime,
    identity: RoutingEntityIdentity,
    fields: Option<Vec<(String, String)>>,
    new_id: Option<&str>,
) -> Result<(EditorStage<'static>, Option<PreparedConfigEdit>), &'static str> {
    let stage = match identity.kind {
        RoutingEntityKind::Network => EditorStage::Scene(scene_stage_revision(owner)?),
        RoutingEntityKind::Application => EditorStage::Routing(StagedRoutingScope::Application),
        RoutingEntityKind::DnsServer => EditorStage::Routing(StagedRoutingScope::DnsServers),
        RoutingEntityKind::DnsGroup => EditorStage::Routing(StagedRoutingScope::DnsServerGroups),
        RoutingEntityKind::Resource
        | RoutingEntityKind::DnsDefault
        | RoutingEntityKind::RegionRouting
        | RoutingEntityKind::TrafficMode => return Err(INVALID),
    };
    let stage = match (stage, identity.row_stage_revision) {
        (EditorStage::Routing(scope), Some(revision)) => {
            EditorStage::RoutingFromSnapshot(scope, revision)
        }
        (EditorStage::Scene(current), Some(expected)) if current != expected => {
            return Err(CONFLICT)
        }
        (stage, _) => stage,
    };
    let cfg = owner.config();
    let (result, edit) = cfg
        .prepare_config_edit(|candidate| {
            if cfg.saved_revision() != identity.saved_revision
                || config_version(candidate) != identity.saved_version
            {
                return Decision::Skip(Err(CONFLICT));
            }
            let fields = fields.as_deref().map(FieldValues);
            let changed = match identity.kind {
                RoutingEntityKind::Network => {
                    apply_network(candidate, &identity.id, fields, new_id)
                }
                RoutingEntityKind::Application => apply_application(
                    candidate,
                    Platform::current(),
                    &identity.id,
                    fields,
                    new_id,
                    None,
                ),
                RoutingEntityKind::DnsServer | RoutingEntityKind::DnsGroup => {
                    dns::apply(candidate, identity.kind, &identity.id, fields)
                }
                _ => Err(INVALID),
            };
            match changed {
                Ok(true) => Decision::Write(Ok(())),
                Ok(false) => Decision::Skip(Ok(())),
                Err(code) => Decision::Skip(Err(code)),
            }
        })
        .map_err(|error| {
            if matches!(error, polaris_store::StoreError::DnsDependency(_)) {
                "DNS_RESOURCE_DEPENDENCY"
            } else {
                "CONFIG_WRITE_FAILED"
            }
        })?;
    result?;
    Ok((stage, edit))
}

struct Draft {
    title: String,
    fields: Vec<RoutingEntityField>,
    delete_notice: String,
    delete_allowed: bool,
}

fn network_draft(config: &Value, id: &str, lang: Lang) -> Result<Draft, &'static str> {
    let labels = &locale_catalog(lang)["rules"]["networkProfile"];
    let existing = existing(config, super::NETWORK_PROFILES, "id", id)?;
    let name = existing.map_or("", |profile| text(&profile["name"]));
    let enabled = existing.is_none_or(|profile| profile["enabled"].as_bool() != Some(false));
    let wifi_names = existing
        .and_then(|profile| profile["match"]["ssids"].as_array())
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(SharedString::from)
        .collect::<Vec<_>>();
    let references = ["route", "dns"]
        .into_iter()
        .filter_map(|plane| configured_rules_in_order(config, plane))
        .flatten()
        .filter(|rule| rule["networkProfileId"].as_str() == Some(id))
        .count();
    Ok(Draft {
        title: text(
            &labels[if id.is_empty() {
                "newTitle"
            } else {
                "editTitle"
            }],
        )
        .into(),
        fields: vec![
            field("name", text(&labels["name"]), name),
            RoutingEntityField {
                kind: RoutingFieldKind::WifiNames,
                wifi_names: ModelRc::new(VecModel::from(wifi_names)),
                ..field("ssids", text(&labels["ssids"]), "")
            },
            toggle("enabled", text(&labels["enabled"]), enabled),
        ],
        delete_allowed: true,
        delete_notice: if references > 0 {
            text(&labels["deleteRefsWarn"]).replace("{{count}}", &references.to_string())
        } else {
            String::new()
        },
    })
}

fn apply_network(
    config: &mut Value,
    id: &str,
    fields: Option<FieldValues<'_>>,
    new_id: Option<&str>,
) -> Result<bool, &'static str> {
    let before = existing(config, super::NETWORK_PROFILES, "id", id)?;
    let Some(fields) = fields else {
        return replace(config, super::NETWORK_PROFILES, "id", id, None);
    };
    let name = fields.get("name").trim();
    if name.is_empty() {
        return Err("ROUTING_NAME_REQUIRED");
    }
    let ssids: Vec<_> = fields
        .0
        .iter()
        .filter_map(|(key, value)| (key == "ssids" && !value.is_empty()).then_some(value.as_str()))
        .collect();
    if ssids.is_empty()
        || ssids.iter().any(|ssid| !is_valid_wifi_ssid(ssid))
        || ssids.iter().copied().collect::<BTreeSet<_>>().len() != ssids.len()
    {
        return Err("ROUTING_SSID_INVALID");
    }
    let id = match new_id {
        Some(id) => id.to_owned(),
        None => entity_id(id, "netenv"),
    };
    let mut entity = before.cloned().unwrap_or_else(|| json!({}));
    entity["id"] = id.as_str().into();
    entity["name"] = name.into();
    entity["enabled"] = fields.flag("enabled")?.into();
    entity["match"]["ssids"] = json!(ssids);
    replace(config, super::NETWORK_PROFILES, "id", &id, Some(entity))
}

fn app_draft(config: &Value, saved: &Value, id: &str, lang: Lang) -> Result<Draft, &'static str> {
    let catalog = locale_catalog(lang);
    let labels = &catalog["appAdd"];
    let app = find(config, "appRules", "appId", id);
    let builtin = is_builtin_app(id);
    let custom = (!builtin)
        .then(|| find(config, "customAppPresets", "id", id))
        .flatten();
    if !id.is_empty() && app.is_none() && custom.is_none() && !builtin {
        return Err(CONFLICT);
    }
    let mut fields = Vec::new();
    let mut custom_visibility = None;
    if id.is_empty() {
        let mut choices = Choices::default();
        choices.push("custom", text(&labels["title"]));
        for preset in all_presets_dto() {
            if find(config, "appRules", "appId", &preset.id).is_none() {
                let name = builtin_preset_label(catalog, &preset.label_key);
                choices.push(preset.id, name);
            }
        }
        for preset in config["customAppPresets"].as_array().into_iter().flatten() {
            let Some(id) = preset["id"].as_str() else {
                continue;
            };
            if find(config, "appRules", "appId", id).is_none() {
                choices.push(id, text(&preset["name"]));
            }
        }
        custom_visibility = Some(0);
        fields.push(choice(
            "preset",
            text(&catalog["mobileRules"]["seg"]["apps"]),
            choices,
            0,
        ));
    }
    if custom.is_some() || id.is_empty() {
        let initial = custom.cloned().unwrap_or_default();
        let mut inputs = vec![field("name", text(&labels["name"]), text(&initial["name"]))];
        #[cfg(desktop)]
        inputs.push(lines(
            "processNames",
            text(&labels["procNames"]),
            list_text(&initial["processNames"]),
        ));
        #[cfg(target_os = "android")]
        inputs.push(RoutingEntityField {
            read_only: true,
            ..lines(
                "packageNames",
                text(&catalog["mobileRules"]["seg"]["apps"]),
                list_text(&initial["packageNames"]),
            )
        });
        inputs.extend([
            lines(
                "geositeTags",
                text(&labels["matchDomain"]),
                list_text(&initial["geositeTags"]),
            ),
            lines(
                "geoipTags",
                text(&labels["matchIp"]),
                list_text(&initial["geoipTags"]),
            ),
        ]);
        if let Some(which) = custom_visibility {
            for input in &mut inputs {
                input.visibility_field = 0;
                input.visibility_choice = which;
            }
        }
        fields.extend(inputs);
        let stored = text(&initial["category"]);
        let preferences = Categories::read(saved);
        let known = sorted_ids(&preferences, lang);
        let mut categories = Choices::default();
        for key in &known {
            categories.push(key, preferences.label(lang, key));
        }
        let custom_at = known.len() as i32;
        categories.push("custom", text(&labels["catCustom"]));
        // A manual assignment is independent of the original preset category.
        // Editing the underlying preset must not overwrite the assignment.
        let base = if id.is_empty() {
            "video"
        } else {
            preferences.category("", stored)
        };
        let selected = categories.position(base).unwrap_or(custom_at);
        let caption = if preferences.category(id, stored) != base && !id.is_empty() {
            text(&catalog["appPolicy"]["categoryManager"]["originalCategory"])
        } else {
            text(&labels["category"])
        };
        let category_index = fields.len() as i32;
        let mut category = choice("category", caption, categories, selected);
        if let Some(which) = custom_visibility {
            category.visibility_field = 0;
            category.visibility_choice = which;
        }
        fields.push(category);
        let mut custom = field(
            "customCategory",
            text(&labels["catCustomPh"]),
            if selected != custom_at || stored == "custom" {
                ""
            } else {
                stored
            },
        );
        custom.visibility_field = category_index;
        custom.visibility_choice = custom_at;
        fields.push(custom);
        app_icon::append_fields(&mut fields, &initial, labels, custom_visibility);
    }
    let rules = &catalog["rules"];
    let mut effects = Choices::default();
    if let Some(app) = app {
        let current = super::application::policy_label(config, Some(app), lang);
        effects.push(
            "keep",
            words(lang, "common", "savedValue").replace("{{value}}", current.as_str()),
        );
    } else {
        effects.push("keep", words(lang, "appPolicy", "followGlobal"));
    }
    super::editor::extend_traffic_targets(&mut effects, saved, rules, lang);
    fields.push(choice("action", text(&rules["target"]), effects, 0));
    fields.push(toggle(
        "enabled",
        words(lang, "rules", "toggleEnabled"),
        app.is_none_or(|app| app["enabled"].as_bool() != Some(false)),
    ));
    let title = if id.is_empty() {
        text(&labels["title"]).into()
    } else if let Some(custom) = custom {
        text(&custom["name"]).into()
    } else {
        app_preset_label(id, lang).unwrap_or_else(|| id.to_owned())
    };
    Ok(Draft {
        title,
        fields,
        delete_notice: String::new(),
        delete_allowed: custom.is_some() || app.is_some(),
    })
}

fn new_application_form(fields: &[RoutingEntityField], lang: Lang) -> RoutingApplicationForm {
    let index = |id: &str| fields.iter().position(|field| field.id == id);
    let (Some(name), Some(category), Some(icon_method)) =
        (index("name"), index("category"), index("iconMethod"))
    else {
        return RoutingApplicationForm::default();
    };
    let catalog = locale_catalog(lang);
    let labels = &catalog["appAdd"];
    let matching = &catalog["mobileRules"];
    let ios = cfg!(target_os = "ios");
    RoutingApplicationForm {
        available: true,
        name: name as i32,
        category: category as i32,
        icon_method: icon_method as i32,
        icon_label: text(&labels["icon"]).into(),
        initial_hint: text(&labels["letterHint"]).into(),
        name_placeholder: text(&labels["namePh"]).into(),
        process_placeholder: text(&catalog["rules"]["typeHints"]["processName"]).into(),
        advanced_label: text(&catalog["common"]["advanced"]).into(),
        existing_title: text(&catalog["appPolicy"]["addApp"]).into(),
        mobile_help_label: text(&matching["matchDetailsLabel"]).into(),
        mobile_summary: if ios {
            text(&matching["matchTrafficOnlyShort"])
        } else {
            text(&catalog["mobileHelp"]["customAppMatch"])
        }
        .into(),
        mobile_detail: text(
            &matching[if ios {
                "customAppMatchIos"
            } else {
                "customAppMatch"
            }],
        )
        .into(),
    }
}

fn apply_application(
    config: &mut Value,
    platform: Platform,
    id: &str,
    fields: Option<FieldValues<'_>>,
    new_app_id: Option<&str>,
    saved_targets: Option<&Value>,
) -> Result<bool, &'static str> {
    let before = find(config, "appRules", "appId", id).cloned();
    let builtin = is_builtin_app(id);
    if !id.is_empty()
        && before.is_none()
        && !builtin
        && find(config, "customAppPresets", "id", id).is_none()
    {
        return Err(CONFLICT);
    }
    let Some(fields) = fields else {
        let rule_removed = before.is_some() && replace(config, "appRules", "appId", id, None)?;
        return if builtin {
            Ok(rule_removed)
        } else {
            replace(config, "customAppPresets", "id", id, None)
                .map(|removed| removed || rule_removed)
        };
    };
    let id = if id.is_empty() {
        let selected = fields.get("preset");
        if selected == "custom" {
            new_app_id.ok_or(INVALID)?.to_owned()
        } else {
            if selected.is_empty()
                || find(config, "appRules", "appId", selected).is_some()
                || (find(config, "customAppPresets", "id", selected).is_none()
                    && !all_presets_dto().iter().any(|preset| preset.id == selected))
            {
                return Err(INVALID);
            }
            selected.to_owned()
        }
    } else {
        id.to_owned()
    };

    let mut app = before.clone().unwrap_or_else(|| json!({ "appId": id }));
    let enabled = fields.flag("enabled")?;
    let explicit_policy = fields.has("policy");
    let action_field = fields.get(if explicit_policy { "policy" } else { "action" });
    let keep_default =
        !explicit_policy && before.is_none() && enabled && matches!(action_field, "keep" | "proxy");
    if action_field != "keep" || before.is_none() && !keep_default {
        let effect = if action_field == "keep" {
            "proxy"
        } else {
            action_field
        };
        // Both policy pickers offer the saved catalog, including during a pending edit.
        let targets = saved_targets.unwrap_or(config);
        let (action, node, auto) = match effect {
            "proxy" | "direct" | "block" => (effect, None, None),
            effect if effect.starts_with("auto:") => (
                "proxy",
                None,
                Some(super::editor::auto_target(targets, effect)?),
            ),
            _ => {
                let id = effect.strip_prefix("node:").ok_or(INVALID)?;
                find(targets, "servers", "id", id).ok_or(INVALID)?;
                ("proxy", Some(id), None)
            }
        };
        app["action"] = action.into();
        let raw = app.as_object_mut().ok_or(INVALID)?;
        raw.remove("targetAutoSelect");
        raw.remove("targetServerId");
        if let Some(node) = node {
            raw.insert("targetServerId".into(), node.into());
        }
        if let Some(auto) = auto {
            raw.insert(
                "targetAutoSelect".into(),
                serde_json::to_value(auto).map_err(|_| INVALID)?,
            );
        }
    }
    app["enabled"] = enabled.into();

    let before_preset = (!is_builtin_app(&id))
        .then(|| find(config, "customAppPresets", "id", &id))
        .flatten();
    let mut preset_changed = false;
    if fields.get("preset") == "custom" || before_preset.is_some() && fields.has("name") {
        let name = fields.get("name").trim();
        if name.is_empty() {
            return Err("ROUTING_NAME_REQUIRED");
        }
        let mut preset = before_preset
            .cloned()
            .unwrap_or_else(|| json!({ "id": id, "emoji": "" }));
        preset["name"] = name.into();
        app_icon::apply(&mut preset, &fields)?;
        if fields.has("category") {
            let category = match fields.get("category") {
                "custom" => match fields.get("customCategory").trim() {
                    "" if before_preset.is_some_and(|value| value["category"].is_null()) => "",
                    "" => "custom",
                    name => name,
                },
                known if Categories::read(saved_targets.unwrap_or(config)).contains(known) => known,
                _ => return Err(INVALID),
            };
            if !category.is_empty() {
                preset["category"] = category.into();
            }
        }
        let identity_field = match platform {
            Platform::Ios => None,
            Platform::Android => Some(("packageNames", "packageName")),
            _ => Some(("processNames", "processName")),
        };
        for (field, match_kind) in [("geositeTags", "geosite"), ("geoipTags", "geoip")]
            .into_iter()
            .chain(identity_field)
        {
            if fields.has(field) {
                let rows = split_lines(fields.get(field));
                if rows.iter().any(|row| {
                    if match_kind == "packageName" {
                        !polaris_config_engine::user_config::rule_validate::is_android_package_name(
                            row,
                        )
                    } else {
                        !validate_rule_value(match_kind, row)
                    }
                }) {
                    return Err(INVALID);
                }
                preset[field] = json!(rows);
            }
        }
        let conditions = CustomAppPreset::deserialize(&preset).map_err(|_| INVALID)?;
        if !has_local_match(platform, &conditions) {
            return Err("APP_CONDITIONS_REQUIRED");
        }
        preset_changed = replace(config, "customAppPresets", "id", &id, Some(preset))?;
    }
    if keep_default {
        return Ok(preset_changed);
    }
    replace(config, "appRules", "appId", &id, Some(app)).map(|changed| changed || preset_changed)
}

fn is_builtin_app(id: &str) -> bool {
    !id.is_empty() && all_presets_dto().iter().any(|preset| preset.id == id)
}

struct FieldValues<'a>(&'a [(String, String)]);

impl<'a> FieldValues<'a> {
    fn get(&self, key: &str) -> &'a str {
        self.0
            .iter()
            .find(|(field, _)| field == key)
            .map_or("", |(_, value)| value.as_str())
    }

    fn has(&self, key: &str) -> bool {
        self.0.iter().any(|(field, _)| field == key)
    }

    fn flag(&self, key: &str) -> Result<bool, &'static str> {
        self.get(key).parse().map_err(|_| INVALID)
    }
}

fn find<'a>(config: &'a Value, collection: &str, key: &str, id: &str) -> Option<&'a Value> {
    (!id.is_empty()).then_some(())?;
    config[collection]
        .as_array()?
        .iter()
        .find(|row| row[key].as_str() == Some(id))
}

fn existing<'a>(
    config: &'a Value,
    collection: &str,
    key: &str,
    id: &str,
) -> Result<Option<&'a Value>, &'static str> {
    if id.is_empty() {
        Ok(None)
    } else {
        find(config, collection, key, id).map(Some).ok_or(CONFLICT)
    }
}

fn replace(
    config: &mut Value,
    collection: &str,
    key: &str,
    id: &str,
    value: Option<Value>,
) -> Result<bool, &'static str> {
    let rows = config
        .as_object_mut()
        .ok_or(INVALID)?
        .entry(collection)
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or(INVALID)?;
    let index = rows.iter().position(|row| row[key].as_str() == Some(id));
    match (index, value) {
        (Some(index), Some(value)) if rows[index] == value => Ok(false),
        (Some(index), Some(value)) => {
            rows[index] = value;
            Ok(true)
        }
        (Some(index), None) => {
            rows.remove(index);
            Ok(true)
        }
        (None, Some(value)) => {
            rows.push(value);
            Ok(true)
        }
        (None, None) => Ok(false),
    }
}

pub(super) fn entity_id(id: &str, prefix: &str) -> String {
    if id.is_empty() {
        format!("{prefix}-{}", uuid::Uuid::new_v4())
    } else {
        id.into()
    }
}

pub(super) fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn catalog_label<'a>(catalog: &'a Value, key: &str) -> &'a str {
    text(key.split('.').fold(catalog, |current, part| &current[part]))
}

pub(super) fn builtin_preset_label<'a>(catalog: &'a Value, key: &'a str) -> &'a str {
    catalog["rules"]["apps"][key].as_str().unwrap_or(key)
}

pub(super) fn app_preset_label(id: &str, lang: Lang) -> Option<String> {
    let preset = all_presets_dto()
        .into_iter()
        .find(|preset| preset.id == id)?;
    Some(builtin_preset_label(locale_catalog(lang), &preset.label_key).into())
}

pub(super) fn split_lines(value: &str) -> Vec<&str> {
    let mut seen = BTreeSet::new();
    value
        .lines()
        .map(str::trim)
        .filter(|row| !row.is_empty() && seen.insert(*row))
        .collect()
}

fn list_text(value: &Value) -> String {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n")
}

fn field(id: &str, label: &str, text: impl Into<SharedString>) -> RoutingEntityField {
    RoutingEntityField {
        id: id.into(),
        label: label.into(),
        text: text.into(),
        kind: RoutingFieldKind::Text,
        visibility_field: -1,
        ..Default::default()
    }
}

fn lines(id: &str, label: &str, text: impl Into<SharedString>) -> RoutingEntityField {
    RoutingEntityField {
        kind: RoutingFieldKind::Lines,
        ..field(id, label, text)
    }
}

fn toggle(id: &str, label: &str, checked: bool) -> RoutingEntityField {
    RoutingEntityField {
        kind: RoutingFieldKind::Toggle,
        checked,
        ..field(id, label, "")
    }
}

fn choice(id: &str, label: &str, choices: Choices, selected: i32) -> RoutingEntityField {
    RoutingEntityField {
        kind: RoutingFieldKind::Choice,
        choices: choices.model(),
        selected,
        ..field(id, label, "")
    }
}
