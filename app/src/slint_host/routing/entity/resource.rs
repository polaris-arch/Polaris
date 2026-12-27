//! Resource edits, imports and repair call the registered resource owner.

use polaris_config_engine::user_config::{
    builtin_geo_rulesets::{builtin_geo_rulesets, find_builtin},
    rule_resource_refs::RuleResourceRef,
};

use super::*;
use crate::commands::rules::{
    cancel_rule_resource_refresh, import_resource_for_runtime, native_resource_choices,
    native_resource_references, prepare_registered_resource_delete, reset_builtin_rule_resources,
    reset_damaged_builtin_rule_resources, ResetBuiltinError,
};

pub(super) fn draft(config: &Value, id: &str, lang: Lang) -> Result<Draft, &'static str> {
    let labels = &locale_catalog(lang)["resources"];
    if let Some(tag) = id.strip_prefix("builtin:") {
        let title = text(&labels["resetBuiltinConfirm"]);
        let builtin = find_builtin(tag).ok_or(CONFLICT)?;
        return Ok(Draft {
            title: format!("{title} · {}", builtin.tag),
            fields: Vec::new(),
            delete_notice: reference_details(config, id, lang),
            delete_allowed: false,
        });
    }
    let before = existing(config, "ruleResources", "id", id)?;
    let mut categories = Choices::default();
    categories.push("custom", text(&labels["urlDlgCatCustom"]));
    categories.push("geosite", text(&labels["urlDlgCatGeosite"]));
    categories.push("geoip", text(&labels["urlDlgCatGeoip"]));
    let selected = before
        .and_then(|item| {
            let category = text(&item["category"]);
            categories.position(category).or_else(|| {
                categories.push(category, category);
                categories.position(category)
            })
        })
        .unwrap_or_default();
    let mut fields = vec![
        field(
            "name",
            text(&labels["urlDlgNameLabel"]),
            before.map_or("", |resource| text(&resource["name"])),
        ),
        field(
            "url",
            text(&labels["urlDlgUrlLabel"]),
            before.map_or("", |resource| text(&resource["sourceUrl"])),
        ),
        choice(
            "category",
            text(&labels["urlDlgCatLabel"]),
            categories,
            selected,
        ),
    ];
    if id.is_empty() {
        let mut source = Choices::default();
        source.push("", text(&labels["urlDownload"]));
        for (id, name) in native_resource_choices(config) {
            source.push(id, name);
        }
        // The three URL fields apply only to the existing URL download choice.
        for field in &mut fields {
            field.visibility_field = 0;
            field.visibility_choice = 0;
        }
        fields.insert(0, choice("catalog", text(&labels["srcFilter"]), source, 0));
    }
    Ok(Draft {
        title: before.map_or_else(
            || text(&labels["urlDlgTitle"]).into(),
            |item| text(&item["name"]).into(),
        ),
        fields,
        delete_notice: if id.is_empty() {
            String::new()
        } else {
            reference_details(config, id, lang)
        },
        delete_allowed: true,
    })
}

fn reference_details(config: &Value, id: &str, lang: Lang) -> String {
    let refs = native_resource_references(config, id);
    let names = refs
        .iter()
        .map(|reference| reference_label(reference, lang))
        .collect::<Vec<_>>()
        .join(" · ");
    if refs.is_empty() || id.starts_with("builtin:") {
        return names;
    }
    let warning =
        words(lang, "resources", "deleteConfirmRefd").replace("{{count}}", &refs.len().to_string());
    format!("{warning}\n{names}")
}

pub(in crate::slint_host::routing) fn reference_label(
    reference: &RuleResourceRef,
    lang: Lang,
) -> &str {
    if reference.app_builtin == Some(true) {
        let translated = catalog_label(locale_catalog(lang), &reference.label);
        if !translated.is_empty() {
            return translated;
        }
    }
    &reference.label
}

pub(in crate::slint_host::routing) async fn reset(
    owner: &AppRuntime,
    identity: &RoutingEntityIdentity,
    tag: &str,
) -> Result<bool, &'static str> {
    matching_snapshot(owner, identity)?;
    let tags = if tag == "all" {
        None
    } else {
        find_builtin(tag).ok_or(CONFLICT)?;
        Some([tag.to_owned()])
    };
    let receipt = Box::pin(reset_builtin_rule_resources(
        owner.config(),
        &owner.proxy,
        tag,
        tags.as_ref().map(|tags| tags.as_slice()),
    ))
    .await
    .map_err(repair_error)?;
    let expected = tags.map_or_else(
        || {
            builtin_geo_rulesets()
                .into_iter()
                .map(|builtin| builtin.tag)
                .collect()
        },
        |tags| tags.to_vec(),
    );
    read_repair(owner, &receipt, &expected, tag == "all")
}

pub(super) async fn save(
    owner: &AppRuntime,
    identity: RoutingEntityIdentity,
    values: &[(String, String)],
    progress: &(dyn Fn(Value) + Sync),
) -> RuleWriteResult {
    let config = matching_snapshot(owner, &identity)?;
    let config_owner = owner.config();
    let fields = FieldValues(values);
    let catalog = fields.get("catalog");
    let source = fields.get("url").trim();
    let name = fields.get("name").trim();
    let category = fields.get("category");
    let mut item = if !catalog.is_empty() {
        if !identity.id.is_empty()
            || !native_resource_choices(&config)
                .iter()
                .any(|(id, _)| id == catalog)
        {
            return Err(CONFLICT);
        }
        json!({ "catalogId": catalog })
    } else if source.is_empty() {
        return Err("RULE_RESOURCE_URL_REQUIRED");
    } else {
        json!({ "url": source, "name": name, "category": category })
    };

    if !identity.id.is_empty() {
        let previous = find(&config, "ruleResources", "id", &identity.id).ok_or(CONFLICT)?;
        if previous["sourceUrl"].as_str() == Some(source) {
            let mut updated = previous.clone();
            updated["name"] = if name.is_empty() {
                previous["name"].clone()
            } else {
                name.into()
            };
            updated["category"] = category.into();
            let (result, edit) = config_owner
                .prepare_config_edit(|candidate| {
                    if config_owner.has_staged_pending()
                        || config_owner.saved_revision() != identity.saved_revision
                        || config_version(candidate) != identity.saved_version
                    {
                        return Decision::Skip(Err(CONFLICT));
                    }
                    match replace(
                        candidate,
                        "ruleResources",
                        "id",
                        &identity.id,
                        Some(updated),
                    ) {
                        Ok(true) => Decision::Write(Ok(())),
                        Ok(false) => Decision::Skip(Ok(())),
                        Err(reason) => Decision::Skip(Err(reason)),
                    }
                })
                .map_err(|_| "CONFIG_WRITE_FAILED")?;
            result?;
            return match edit {
                Some(edit) => Box::pin(owner.proxy.apply_hot_config_edit_without_restart(&edit))
                    .await
                    .map(Some)
                    .map_err(|_| "CONFIG_WRITE_FAILED"),
                None => Ok(None),
            };
        }
        item["id"] = identity.id.as_str().into();
    }
    let receipt = Box::pin(import_resource_for_runtime(owner, &config, item, progress)).await?;
    if receipt["ok"] == true {
        return Ok(None);
    }
    Err(match receipt["errorCode"].as_str() {
        Some("RULE_RESOURCE_CANCELLED") => "RULE_RESOURCE_CANCELLED",
        Some("RULE_RESOURCE_BAD_ITEM") => "RULE_RESOURCE_BAD_ITEM",
        Some("RULE_RESOURCE_WRITE_FAILED") => "RULE_RESOURCE_WRITE_FAILED",
        _ => "RULE_RESOURCE_DOWNLOAD_FAILED",
    })
}

pub(in crate::slint_host::routing) async fn repair_damaged(
    owner: &AppRuntime,
    generation: u64,
    tags: &[String],
) -> Result<bool, &'static str> {
    let receipt = Box::pin(reset_damaged_builtin_rule_resources(
        owner.config(),
        &owner.proxy,
        tags,
        generation,
    ))
    .await
    .map_err(repair_error)?;
    read_repair(owner, &receipt, tags, true)
}

fn repair_error(error: ResetBuiltinError) -> &'static str {
    match error {
        ResetBuiltinError::LifecycleBusy => "RESOURCE_LIFECYCLE_BUSY",
        ResetBuiltinError::Changed => "RULE_CONFLICT",
        #[cfg(any(target_os = "android", target_os = "ios"))]
        ResetBuiltinError::SystemVpnActive => "BUILTIN_RULE_REPAIR_SYSTEM_VPN_ACTIVE",
        ResetBuiltinError::Failed => "RULE_RESOURCE_REPAIR_FAILED",
    }
}

fn read_repair(
    owner: &AppRuntime,
    receipt: &Value,
    expected: &[String],
    all_damaged: bool,
) -> Result<bool, &'static str> {
    let status = owner.proxy().status();
    let offline = !status.running && !status.starting && !status.lifecycle_busy;
    #[cfg(target_os = "ios")]
    let offline = offline && status.ios_system_vpn.is_none();
    #[cfg(target_os = "android")]
    let offline = offline && status.android_system_vpn.is_none();
    let active_generation = (status.running && !status.starting && !status.lifecycle_busy)
        .then_some(status.main_generation);
    if all_damaged && !status.builtin_rule_tags.is_empty()
        || !repair_acknowledged(receipt, expected, active_generation, offline)
    {
        return Err("RULE_RESOURCE_REPAIR_UNCONFIRMED");
    }
    Ok(active_generation.is_some())
}

fn repair_acknowledged(
    receipt: &Value,
    expected: &[String],
    active_generation: Option<u64>,
    offline: bool,
) -> bool {
    if receipt["ok"] != true
        || expected.is_empty()
        || receipt["repairedTags"].as_array().is_none_or(|tags| {
            tags.len() != expected.len()
                || expected
                    .iter()
                    .any(|name| !tags.iter().any(|tag| tag.as_str() == Some(name)))
        })
    {
        return false;
    }
    let apply = &receipt["runtimeApply"];
    if apply.is_null() {
        offline
    } else {
        active_generation.is_some()
            && apply["ok"] == true
            && apply["status"] == "hotApplied"
            && apply["configurationDurable"] == true
            && apply["runtimeGeneration"].as_u64() == active_generation
    }
}

pub(super) async fn delete(
    owner: &AppRuntime,
    identity: RoutingEntityIdentity,
) -> super::super::WriteResult {
    use super::super::{apply_editor_write, EditorStage, WriteReceipt};
    use crate::runtime::proxy::runtime_config::HotConfigEditOutcome;

    if identity.id.is_empty() || identity.id.starts_with("builtin:") {
        return Err(INVALID);
    }
    let Some(edit) = prepare_registered_resource_delete(
        owner.config(),
        &identity.id,
        (identity.saved_revision, &identity.saved_version),
    )?
    else {
        return Ok(WriteReceipt::Runtime(None));
    };
    let result =
        apply_editor_write(owner, &edit, EditorStage::ResourceRemoval(&identity.id)).await?;
    if matches!(
        result,
        WriteReceipt::Runtime(Some(HotConfigEditOutcome::Saved { .. }))
    ) {
        cancel_rule_resource_refresh(&identity.id);
    }
    Ok(result)
}

fn matching_snapshot(
    owner: &AppRuntime,
    identity: &RoutingEntityIdentity,
) -> Result<Value, &'static str> {
    let config = owner.config();
    if config.has_staged_pending() {
        return Err("CONFIG_WRITE_PENDING");
    }
    let (snapshot, revision) = config.published_config().ok_or(CONFLICT)?;
    if revision == identity.saved_revision && config_version(&snapshot) == identity.saved_version {
        Ok(snapshot)
    } else {
        Err(CONFLICT)
    }
}

#[cfg(test)]
mod repair_tests {
    use super::repair_acknowledged;
    use serde_json::json;

    #[test]
    fn reset_all_is_inline_and_only_announces_verified_live_changes() {
        use crate::slint_host::routing::repair_notice::feedback;
        for lang in crate::i18n::SUPPORTED {
            assert!(super::draft(&json!({}), "builtin:all", lang).is_err());
            for key in ["resetBuiltinConfirm", "resetBuiltinImpact"] {
                assert!(!super::words(lang, "resources", key).is_empty());
            }
            let done = feedback(lang, Ok(true));
            assert!(!done.is_empty());
            assert!(feedback(lang, Ok(false)).is_empty());
            let unconfirmed = feedback(lang, Err("RULE_RESOURCE_REPAIR_UNCONFIRMED"));
            assert!(!unconfirmed.is_empty());
            assert_ne!(unconfirmed, done);
        }
    }

    #[test]
    fn reset_acknowledges_every_requested_resource_and_the_current_core() {
        let expected = vec!["geosite-cn".into(), "geoip-cn".into()];
        let mut receipt = json!({
            "ok": true, "repairedTags": expected, "runtimeApply": null
        });
        assert!(repair_acknowledged(&receipt, &expected, None, true));
        assert!(!repair_acknowledged(&receipt, &expected, Some(12), false));
        receipt["runtimeApply"] = json!({
            "ok": true, "status": "hotApplied", "configurationDurable": true,
            "runtimeGeneration": 12
        });
        assert!(repair_acknowledged(&receipt, &expected, Some(12), false));
        assert!(!repair_acknowledged(&receipt, &expected, Some(13), false));
        receipt["repairedTags"] = json!(["geosite-cn"]);
        assert!(!repair_acknowledged(&receipt, &expected, Some(12), false));
    }
}
