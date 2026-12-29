//! Turn a view-local rule draft into a candidate for the existing rule owner.
//! Only display-safe identities cross the renderer boundary.

use polaris_config_engine::{
    builder::network_env::ProbeReason,
    user_config::{
        app_config::UserConfig,
        auto_select::{eligible_members, AutoSelectTarget},
        dns_policy::DnsPolicyAction,
        network_profile::BUILTIN_NETENV_DHCP_ID,
        rule::{Rule, RuleAction, RuleCondition, RuleType},
        rule_validate::{is_android_package_name, RULE_TYPE_IDS},
        rules::rule_conditions,
        supports_source_device_match,
    },
};
use polaris_helper_proto::Platform;
use polaris_slint_desktop_surface::{
    pages::{RoutingRuleEdit, RoutingRuleIdentity},
    ApplicationPage, Dashboard, RoutingChoices, RoutingConditionDraft, RoutingRuleCopy,
    RoutingRuleDraft, RoutingRuleGuide, RoutingSection,
};
use serde::Deserialize;
use serde_json::{json, Value};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::{
    commands::{
        config::{
            config_version, discard_runtime_staged_settings, overlay_runtime_staged_settings,
            revise_runtime_staged_rule, stage_runtime_routing_edit,
        },
        rules::{
            configured_rules_in_order, prepare_runtime_rule_edit, preview_rule_match,
            rule_toggle_state, NewRulePlacement, RuntimeRuleChange,
        },
    },
    i18n::{runtime_lang, Lang},
    runtime::{
        config::{RoutingPlacement, StagedSettingsDiscard},
        proxy::runtime_config::{HotConfigEditOutcome, StagedSaveOwner},
        AppRuntime,
    },
    slint_host::{locale_catalog, words},
};

use super::{
    apply_editor_write, effective_routing_snapshot, rule_scope, staged_write_error, EditorStage,
    WriteReceipt, WriteResult,
};

const INVALID: &str = "RULE_INVALID";
const CONFLICT: &str = "RULE_CONFLICT";
pub(crate) type RuleWriteResult = Result<Option<HotConfigEditOutcome>, &'static str>;

#[cfg(desktop)]
pub(super) fn refresh_process_note(ui: &Dashboard, process_limited: bool, lang: Lang) {
    let mut draft = ui.get_routing_rule_draft();
    let note = if process_limited {
        words(lang, "rules", "processScopeNote")
    } else {
        ""
    };
    if draft.open && draft.process_note.as_str() != note {
        draft.process_note = note.into();
        ui.set_routing_rule_draft(draft);
    }
}

pub(super) fn publish_copy(ui: &Dashboard, owner: &AppRuntime) {
    let lang = runtime_lang(Some(owner));
    let t = |key| SharedString::from(words(lang, "rules", key));
    let common = |key| SharedString::from(words(lang, "common", key));
    let labels = &locale_catalog(lang)["rules"];
    ui.set_routing_rule_copy(RoutingRuleCopy {
        inspect_traffic: format!("{} / {}", t("conditions"), t("routeEffect")).into(),
        inspect_dns: format!("{} / {}", t("conditions"), t("dnsEffect")).into(),
        add: t("add"),
        new_title: t("newTitle"),
        edit: t("editTitle"),
        save: common("save"),
        cancel: common("cancel"),
        discard_title: t("discardTitle"),
        discard_message: t("discardMsg"),
        discard: t("discard"),
        delete: t("deleteRule"),
        confirm_delete: t("deleteConfirmAgain"),
        duplicate: t("duplicate"),
        more_actions: words(lang, "mobileRules", "more").into(),
        move_up: t("moveUp"),
        move_down: t("moveDown"),
        move_top: t("moveTop"),
        move_bottom: t("moveBottom"),
        name: t("name"),
        match_type: t("matchType"),
        values: t("condValues"),
        add_condition: t("addCondition"),
        remove_condition: t("removeCondition"),
        match_any: t("combineOr"),
        match_all: t("combineAnd"),
        target: t("target"),
        dns_fallback: t("dnsHostsFallback"),
        dns_rcode: t("dnsPredefinedRcode"),
        dns_answer: t("dnsPredefinedAnswer"),
        dns_authority: t("dnsPredefinedNs"),
        dns_additional: t("dnsPredefinedExtra"),
        network: label(&labels["networkProfile"]["ruleField"]).into(),
        placement: label(&labels["placement"]["title"]).into(),
        placement_stale: label(&labels["placement"]["stale"]).into(),
        unavailable: t("conditionUnavailable"),
    });
}

pub(crate) fn begin_rule_edit(
    ui: &Dashboard,
    owner: &AppRuntime,
    section: RoutingSection,
    id: &str,
) -> Result<(), &'static str> {
    let plane = plane(section)?;
    let (config, saved_revision) = owner.config().published_config().ok_or(CONFLICT)?;
    let mut effective = config.clone();
    let staged_revision = overlay_runtime_staged_settings(owner, &mut effective)
        .map_err(staged_write_error)?
        .revision;
    let rules = configured_rules_in_order(&effective, plane).ok_or(INVALID)?;
    let existing = if id.is_empty() {
        None
    } else {
        Some(
            rules
                .iter()
                .position(|rule| rule["id"].as_str() == Some(id))
                .ok_or(CONFLICT)?,
        )
    };
    let base = existing
        .map(|index| serde_json::from_value::<Rule>(rules[index].clone()))
        .transpose()
        .map_err(|_| INVALID)?;
    if let Some(rule) = &base {
        rule_toggle_state(rule, plane).ok_or(INVALID)?;
    }
    let lang = runtime_lang(Some(owner));
    let labels = &locale_catalog(lang)["rules"];
    let platform = Platform::current();
    let types = condition_types(section, platform, labels, lang);
    let type_hints: Vec<SharedString> = types
        .0
        .iter()
        .map(|(kind, _)| label(&labels["typeHints"][kind.as_str()]).into())
        .collect();
    let type_placeholders: Vec<SharedString> = types
        .0
        .iter()
        .map(|(kind, _)| label(&labels["types"][kind.as_str()]["placeholder"]).into())
        .collect();
    let conditions = match &base {
        Some(rule) => rule_conditions(rule)
            .iter()
            .map(|condition| {
                let id = condition.type_field.as_id();
                let kind = types
                    .position(id)
                    .filter(|_| condition_supported(section, platform, id, &condition.values));
                RoutingConditionDraft {
                    kind: kind.unwrap_or(-1),
                    values: condition.values.join("\n").into(),
                    retained_type: if kind.is_some() { "" } else { id }.into(),
                }
            })
            .collect(),
        None => vec![RoutingConditionDraft::default()],
    };
    let (dhcp_available, dhcp_unavailable) =
        dhcp_availability(owner, &config, section, platform, lang);
    let effects = targets(
        &config,
        section,
        base.as_ref(),
        labels,
        lang,
        dhcp_available,
    );
    let (hosts_start, hosts_end) = effects.prefix_range("hosts:");
    let predefined_index = effects.position("predefined").unwrap_or(-1);
    let saved_action = existing
        .map(|index| &rules[index]["effects"]["dns"]["action"])
        .unwrap_or(&Value::Null);
    let fallbacks = dns_fallbacks(&config, labels, dhcp_available);
    let fallback_id = if saved_action["type"] == "hostsFirst" {
        dns_fallback_id(&saved_action["fallback"])
    } else {
        format!(
            "server:{}",
            config["dnsDefaults"]["directServerId"]
                .as_str()
                .unwrap_or("builtin-domestic")
        )
    };
    let fallback = fallbacks.position(&fallback_id).unwrap_or_default();
    let profile_id = base
        .as_ref()
        .and_then(|rule| rule.network_profile_id.as_deref());
    let network_labels = &labels["networkProfile"];
    let profiles = profiles(&config, profile_id, network_labels);
    let profile = profile_id
        .and_then(|id| profiles.position(id))
        .unwrap_or_default();
    let profile_menu = desktop_profile_menu(section, &profiles, network_labels);
    let positions = positions(&rules, &labels["placement"]);
    if owner.config().saved_revision() != saved_revision {
        return Err(CONFLICT);
    }
    publish_copy(ui, owner);
    let details = &locale_catalog(lang)["common"]["viewDetails"];
    let effect = if section == RoutingSection::Traffic {
        "routeEffect"
    } else {
        "dnsEffect"
    };
    ui.set_routing_rule_guide(RoutingRuleGuide {
        dhcp_unavailable: dhcp_unavailable.into(),
        saved_dhcp: uses_dhcp(saved_action) || uses_dhcp(&saved_action["fallback"]),
        type_hints: ModelRc::new(VecModel::from(type_hints)),
        type_placeholders: ModelRc::new(VecModel::from(type_placeholders)),
        name_placeholder: label(&labels["namePh"]).into(),
        conditions_title: label(&labels["conditions"]).into(),
        combine_label: label(&labels["combineMode"]).into(),
        conditions: label(&labels["conditionsHint"]).into(),
        effect_title: label(&labels[effect]).into(),
        effect: label(
            &labels[if section == RoutingSection::Traffic {
                "routeEffectHint"
            } else {
                "dnsEffectHint"
            }],
        )
        .into(),
        conditions_details: label(details)
            .replace("{{title}}", label(&labels["conditions"]))
            .into(),
        effect_details: label(details)
            .replace("{{title}}", label(&labels[effect]))
            .into(),
        test_label: label(&labels["testMatch"]).into(),
        test_placeholder: label(&labels["testPh"]).into(),
        network_hint: label(&network_labels["ruleFieldHint"]).into(),
        missing_profile: label(&network_labels["badgeMissingTip"]).into(),
        new_profile: label(&network_labels["newOption"]).into(),
    });
    ui.set_routing_rule_test_input("".into());
    ui.set_routing_rule_test_result("".into());
    ui.set_routing_rule_test_serial(ui.get_routing_rule_test_serial().wrapping_add(1));
    RoutingRuleEdit::open_editor(
        ui,
        RoutingRuleDraft {
            open: true,
            section,
            id: id.into(),
            saved_revision: saved_revision.to_string().into(),
            saved_version: config_version(&config).into(),
            staged_revision: staged_revision.to_string().into(),
            duplicate_staged_revision: SharedString::default(),
            placement_context: if id.is_empty() && !rules.is_empty() {
                placement_context(section, &config, &effective)
            } else {
                SharedString::default()
            },
            name: base
                .as_ref()
                .and_then(|rule| rule.remarks.as_deref())
                .unwrap_or_default()
                .into(),
            conditions: ModelRc::new(VecModel::from(conditions)),
            condition_types: types.model(),
            process_note: match platform {
                Platform::Android => words(lang, "mobileRules", "appVpnOnly"),
                Platform::Linux | Platform::Mac | Platform::Win
                    if super::application::process_scope_limited(
                        super::application::effective_takeover(
                            &owner.proxy().status(),
                            &config,
                            platform,
                        ),
                    ) =>
                {
                    words(lang, "rules", "processScopeNote")
                }
                _ => "",
            }
            .into(),
            match_all: base.as_ref().is_some_and(|rule| {
                rule.combine_mode.is_some_and(|mode| {
                    mode == polaris_config_engine::user_config::rule::CombineMode::And
                })
            }),
            target: 0,
            effects: effects.model(),
            hosts_start,
            hosts_end,
            predefined_index,
            fallback,
            fallbacks: fallbacks.model(),
            rcode: saved_action["rcode"].as_str().unwrap_or("NOERROR").into(),
            dns_answer: text_lines(&saved_action["answer"]).into(),
            dns_authority: text_lines(&saved_action["ns"]).into(),
            dns_additional: text_lines(&saved_action["extra"]).into(),
            profile,
            missing_profile_id: profile_id
                .filter(|id| !entity_exists(&config, "networkProfiles", id))
                .unwrap_or_default()
                .into(),
            profiles: profiles.model(),
            profile_menu,
            placement: 0,
            positions: positions.model(),
            can_move_up: existing.is_some_and(|index| index > 0),
            can_move_down: existing.is_some_and(|index| index + 1 < rules.len()),
        },
    );
    Ok(())
}

// Only a new rule with a vanished anchor may follow the user's new choice.
// Keep saved and pending dependencies separate: a draft can mask a disk edit.
fn placement_context(section: RoutingSection, saved: &Value, effective: &Value) -> SharedString {
    let version = |config: &Value| {
        let mut rest = config.clone();
        let keys: &[&str] = if section == RoutingSection::Traffic {
            &[
                "trafficRules",
                "policyRules",
                "customRules",
                "routeRuleOrder",
            ]
        } else {
            &["dnsRules", "dnsRuleOrder"]
        };
        if let Some(object) = rest.as_object_mut() {
            for key in keys {
                object.remove(*key);
            }
        }
        config_version(&rest)
    };
    let base = version(saved);
    let pending = if effective == saved {
        base.clone()
    } else {
        version(effective)
    };
    format!("{base}:{pending}").into()
}

pub(crate) fn reselect_placement(
    owner: &AppRuntime,
    mut draft: RoutingRuleDraft,
) -> Option<RoutingRuleDraft> {
    let old = draft
        .positions
        .ids
        .row_data(usize::try_from(draft.placement).ok()?)?;
    let anchor = old.strip_prefix("before:")?;
    let (saved, revision) = owner.config().published_config()?;
    let mut effective = saved.clone();
    let staged = overlay_runtime_staged_settings(owner, &mut effective).ok()?;
    if !draft.id.is_empty()
        || contains_rule(&effective, plane(draft.section).ok()?, anchor)
        || placement_context(draft.section, &saved, &effective) != draft.placement_context
    {
        return None;
    }
    draft.saved_version = config_version(&saved).into();
    draft.saved_revision = revision.to_string().into();
    draft.staged_revision = staged.revision.to_string().into();
    Some(draft)
}

pub(crate) fn select_new_rule_scene(
    ui: &Dashboard,
    owner: &AppRuntime,
    id: &str,
    revision: u64,
    expected_version: &str,
) -> Result<(), &'static str> {
    let (saved, current_revision) = owner.config().published_config().ok_or(CONFLICT)?;
    let version = config_version(&saved);
    if current_revision != revision
        || version != expected_version
        || !entity_exists(&saved, "networkProfiles", id)
    {
        return Err(CONFLICT);
    }
    let lang = runtime_lang(Some(owner));
    let labels = &locale_catalog(lang)["rules"]["networkProfile"];
    let choices = profiles(&saved, None, labels);
    let mut draft = ui.get_routing_rule_draft();
    draft.profile = choices.position(id).ok_or(CONFLICT)?;
    draft.profile_menu = desktop_profile_menu(draft.section, &choices, labels);
    draft.profiles = choices.model();
    draft.missing_profile_id = "".into();
    draft.saved_revision = revision.to_string().into();
    draft.saved_version = version.into();
    if !draft.placement_context.is_empty() {
        let mut effective = saved.clone();
        let stage =
            overlay_runtime_staged_settings(owner, &mut effective).map_err(staged_write_error)?;
        if draft.staged_revision.parse().ok() != Some(stage.revision) {
            return Err(CONFLICT);
        }
        draft.placement_context = placement_context(draft.section, &saved, &effective);
    }
    if owner.config().saved_revision() != revision {
        return Err(CONFLICT);
    }
    ui.set_routing_rule_draft(draft);
    Ok(())
}

pub(super) fn displayed_rule_conditions(
    owner: &AppRuntime,
    draft: &RoutingRuleDraft,
) -> Option<Vec<RuleCondition>> {
    if draft.id.is_empty() {
        return Some(Vec::new());
    }
    let (config, revision) = owner.config().published_config()?;
    if draft.saved_revision.parse().ok() != Some(revision)
        || draft.saved_version.as_str() != config_version(&config)
    {
        return None;
    }
    let (effective, staged_revision) = effective_routing_snapshot(owner, &config).ok()?;
    if draft.staged_revision.parse().ok() != Some(staged_revision) {
        return None;
    }
    let rule = configured_rules_in_order(
        effective.as_ref().unwrap_or(&config),
        plane(draft.section).ok()?,
    )?
    .into_iter()
    .find(|rule| rule["id"].as_str() == Some(draft.id.as_str()))?;
    let rule = serde_json::from_value::<Rule>(rule.clone()).ok()?;
    Some(rule_conditions(&rule))
}

pub(crate) fn preview_rule(
    ui: &Dashboard,
    owner: &AppRuntime,
    executor: &tokio::runtime::Handle,
    lang: Lang,
) {
    let draft = ui.get_routing_rule_draft();
    let raw = ui.get_routing_rule_test_input();
    if ui.get_page() != ApplicationPage::Routing
        || ui.get_privacy_covered()
        || ui.get_routing_edit_busy()
        || !draft.open
        || raw.trim().is_empty()
    {
        return;
    }
    let serial = ui.get_routing_rule_test_serial().wrapping_add(1);
    ui.set_routing_rule_test_serial(serial);
    ui.set_routing_rule_test_result(words(lang, "common", "loading").into());
    let conditions = displayed_rule_conditions(owner, &draft).and_then(|before| {
        draft
            .conditions
            .iter()
            .map(|row| {
                let kind = if row.retained_type.is_empty() {
                    draft
                        .condition_types
                        .ids
                        .row_data(usize::try_from(row.kind).ok()?)?
                } else {
                    row.retained_type
                };
                preview_condition(&before, &kind, &row.values)
            })
            .collect::<Option<Vec<_>>>()
    });
    let match_all = draft.match_all;
    let weak = ui.as_weak();
    let input = raw.to_string();
    executor.spawn(async move {
        let result = match conditions {
            Some(conditions) => preview_rule_match(conditions, match_all, input).await,
            None => None,
        };
        let key = match result {
            Some(true) => "testHit",
            Some(false) => "testMiss",
            None => "testUntestable",
        };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if ui.get_page() == ApplicationPage::Routing
                && ui.get_routing_rule_draft().open
                && !ui.get_privacy_covered()
                && ui.get_routing_rule_test_serial() == serial
            {
                ui.set_routing_rule_test_result(words(lang, "rules", key).into());
            }
        });
    });
}

pub(crate) async fn save_rule(owner: &AppRuntime, edit: RoutingRuleEdit) -> WriteResult {
    let identity = edit.identity.clone();
    let plane = plane(identity.section)?;
    let (config, revision) = owner.config().published_config().ok_or(CONFLICT)?;
    let mut effective = config.clone();
    let staged =
        overlay_runtime_staged_settings(owner, &mut effective).map_err(staged_write_error)?;
    let before_anchor = if identity.id.is_empty() {
        edit.placement.strip_prefix("before:")
    } else {
        None
    };
    if before_anchor.is_some_and(|anchor| !contains_rule(&effective, plane, anchor)) {
        return Err("RULE_PLACEMENT_STALE");
    }
    if revision != identity.saved_revision || config_version(&config) != identity.saved_version {
        return Err(CONFLICT);
    }
    if edit
        .staged_revision
        .is_some_and(|expected| expected != staged.revision)
    {
        return Err(CONFLICT);
    }
    if let Some(staged_revision) = edit.duplicate_staged_revision {
        if staged_revision != staged.revision || identity.id.is_empty() {
            return Err(CONFLICT);
        }
        let source = configured_rules_in_order(&effective, plane)
            .ok_or(INVALID)?
            .into_iter()
            .find(|rule| rule["id"].as_str() == Some(identity.id.as_str()))
            .ok_or(CONFLICT)?;
        let source_rule: Rule = serde_json::from_value(source.clone()).map_err(|_| INVALID)?;
        rule_toggle_state(&source_rule, plane).ok_or(INVALID)?;
        let suffix = words(runtime_lang(Some(owner)), "rules", "copySuffix");
        return write(
            owner,
            identity,
            RuntimeRuleChange::Save {
                existing_id: None,
                value: duplicate_rule_value(source, suffix)?,
                placement: None,
            },
            Some(staged_revision),
        )
        .await;
    }
    let original = if identity.id.is_empty() {
        None
    } else {
        Some(
            configured_rules_in_order(&effective, plane)
                .ok_or(INVALID)?
                .into_iter()
                .find(|rule| rule["id"].as_str() == Some(identity.id.as_str()))
                .ok_or(CONFLICT)?,
        )
    };
    let value = candidate(&config, original, &edit, Platform::current())?;
    if let Some(anchor) = before_anchor.filter(|anchor| !contains_rule(&config, plane, anchor)) {
        // There is no disk position for a pending anchor. Prepare the row
        // normally, then admit its position into the same reviewed draft.
        let expected = edit.staged_revision.ok_or(CONFLICT)?;
        let scope = rule_scope(identity.section).ok_or(INVALID)?;
        let apply_owner = StagedSaveOwner::capture(owner.proxy(), revision);
        let prepared = Box::pin(prepare_runtime_rule_edit(
            owner,
            plane,
            revision,
            &identity.saved_version,
            RuntimeRuleChange::Save {
                existing_id: None,
                value,
                placement: None,
            },
        ))
        .await?
        .ok_or(CONFLICT)?;
        stage_runtime_routing_edit(
            owner,
            &prepared,
            expected,
            apply_owner,
            scope,
            RoutingPlacement::BeforePending(anchor),
        )
        .map_err(staged_write_error)?;
        return Ok(WriteReceipt::Staged);
    }
    if let Some(shown) = original {
        let collection = if plane == "route" {
            "trafficRules"
        } else {
            "dnsRules"
        };
        let path = format!("{collection}/{}", identity.id);
        if staged.fields.iter().any(|field| field.path() == path) {
            let updated = revise_runtime_staged_rule(
                owner,
                plane,
                (&config, revision),
                staged.revision,
                shown,
                &value,
            )
            .await?;
            return Ok(if updated.fields.iter().any(|field| field.path() == path) {
                WriteReceipt::Staged
            } else {
                WriteReceipt::Reverted
            });
        }
    }
    let placement = match edit.placement.as_str() {
        "" if original.is_none() && !edit.profile.is_empty() => {
            Some(NewRulePlacement::DefaultFirst)
        }
        "" => None,
        "first" => Some(NewRulePlacement::First {}),
        "last" => Some(NewRulePlacement::Last {}),
        value if value.starts_with("before:") => Some(NewRulePlacement::Before {
            rule_id: value["before:".len()..].to_owned(),
        }),
        _ => return Err(INVALID),
    };
    write(
        owner,
        identity,
        RuntimeRuleChange::Save {
            existing_id: original
                .and_then(|rule| rule["id"].as_str())
                .map(str::to_owned),
            value,
            placement,
        },
        Some(staged.revision),
    )
    .await
}

fn duplicate_rule_value(source: &Value, suffix: &str) -> Result<Value, &'static str> {
    let mut copy = source.as_object().cloned().ok_or(INVALID)?;
    copy.remove("id");
    let name = match source["remarks"].as_str() {
        Some(name) if !name.is_empty() => format!("{name} ({suffix})"),
        _ => suffix.to_owned(),
    };
    copy.insert("remarks".into(), Value::String(name));
    Ok(Value::Object(copy))
}

pub(crate) async fn delete_rule(
    owner: &AppRuntime,
    identity: RoutingRuleIdentity,
    staged_revision: u64,
) -> WriteResult {
    let id = identity.id.clone();
    let plane = plane(identity.section)?;
    let (mut config, revision) = owner.config().published_config().ok_or(CONFLICT)?;
    if revision != identity.saved_revision || config_version(&config) != identity.saved_version {
        return Err(CONFLICT);
    }
    if !contains_rule(&config, plane, &id) {
        let staged =
            overlay_runtime_staged_settings(owner, &mut config).map_err(staged_write_error)?;
        if staged.revision != staged_revision || !contains_rule(&config, plane, &id) {
            return Err(CONFLICT);
        }
        let collection = if plane == "route" {
            "trafficRules"
        } else {
            "dnsRules"
        };
        let path = format!("{collection}/{id}");
        let field = staged
            .fields
            .into_iter()
            .find(|field| field.path() == path)
            .ok_or(CONFLICT)?;
        discard_runtime_staged_settings(
            owner,
            staged.revision,
            StagedSettingsDiscard::Field(field),
        )
        .map_err(staged_write_error)?;
        return Ok(WriteReceipt::Reverted);
    }
    write(
        owner,
        identity,
        RuntimeRuleChange::Delete { id },
        Some(staged_revision),
    )
    .await
}

fn contains_rule(config: &Value, plane: &str, id: &str) -> bool {
    configured_rules_in_order(config, plane)
        .is_some_and(|rules| rules.iter().any(|rule| rule["id"].as_str() == Some(id)))
}

pub(crate) async fn move_rule(
    owner: &AppRuntime,
    identity: RoutingRuleIdentity,
    delta: i32,
    staged_revision: u64,
) -> WriteResult {
    let id = identity.id.clone();
    let plane = plane(identity.section)?;
    let (saved, revision) = owner.config().published_config().ok_or(CONFLICT)?;
    if revision != identity.saved_revision || config_version(&saved) != identity.saved_version {
        return Err(CONFLICT);
    }
    let (effective, current_staged_revision) = effective_routing_snapshot(owner, &saved)?;
    if current_staged_revision != staged_revision {
        return Err(CONFLICT);
    }
    if let Some(effective) = effective {
        let persisted = configured_rules_in_order(&saved, plane).ok_or(INVALID)?;
        let visible = configured_rules_in_order(&effective, plane).ok_or(INVALID)?;
        if !persisted
            .iter()
            .map(|rule| rule["id"].as_str())
            .eq(visible.iter().map(|rule| rule["id"].as_str()))
        {
            return Err("CONFIG_WRITE_PENDING");
        }
    }
    write(
        owner,
        identity,
        RuntimeRuleChange::Move { id, delta },
        Some(staged_revision),
    )
    .await
}

pub(in crate::slint_host) async fn save_rule_conditions(
    owner: &AppRuntime,
    identity: RoutingRuleIdentity,
    staged_revision: u64,
    value: Value,
) -> WriteResult {
    let existing_id = Some(identity.id.clone());
    write(
        owner,
        identity,
        RuntimeRuleChange::Save {
            existing_id,
            value,
            placement: None,
        },
        Some(staged_revision),
    )
    .await
}

async fn write(
    owner: &AppRuntime,
    identity: RoutingRuleIdentity,
    change: RuntimeRuleChange,
    expected_staged_revision: Option<u64>,
) -> WriteResult {
    let scope = rule_scope(identity.section).ok_or(INVALID)?;
    let default_first = matches!(
        &change,
        RuntimeRuleChange::Save {
            existing_id: None,
            placement: Some(NewRulePlacement::DefaultFirst),
            ..
        }
    );
    let edit = Box::pin(prepare_runtime_rule_edit(
        owner,
        plane(identity.section)?,
        identity.saved_revision,
        &identity.saved_version,
        change,
    ))
    .await?;
    match edit {
        Some(edit) => {
            let stage = match expected_staged_revision {
                Some(revision) if default_first => {
                    EditorStage::RoutingDefaultFirst(scope, revision)
                }
                Some(revision) => EditorStage::RoutingFromSnapshot(scope, revision),
                None => EditorStage::Routing(scope),
            };
            apply_editor_write(owner, &edit, stage).await
        }
        None => Ok(WriteReceipt::Runtime(None)),
    }
}

fn legacy_rule_set_url(value: &str) -> bool {
    value.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    })
}

fn condition_values<'a>(kind: &str, text: &'a str, before: &[RuleCondition]) -> Vec<&'a str> {
    let one_per_line = matches!(kind, "domainRegex" | "processName" | "processPath");
    text.lines()
        .flat_map(|line| {
            let line = line.trim();
            let whole_resource = kind == "ruleSet"
                && (legacy_rule_set_url(line)
                    || before.iter().any(|old| {
                        old.type_field == RuleType::RuleSet
                            && old.values.iter().any(|value| value == line)
                    }));
            let split_commas = !one_per_line && !whole_resource;
            line.split(move |ch| split_commas && ch == ',')
        })
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .collect()
}

fn condition_unchanged(old: &RuleCondition, kind: &str, text: &str) -> bool {
    old.type_field.as_id() == kind && old.values.join("\n") == text
}

pub(super) fn resolve_condition_values<'a>(
    before: &'a [RuleCondition],
    kind: &str,
    text: &'a str,
) -> (Vec<&'a str>, bool) {
    match before
        .iter()
        .find(|old| condition_unchanged(old, kind, text))
    {
        Some(saved) => (saved.values.iter().map(String::as_str).collect(), true),
        None => (condition_values(kind, text, before), false),
    }
}

fn preview_condition(before: &[RuleCondition], kind: &str, text: &str) -> Option<RuleCondition> {
    let type_field = serde_json::from_value::<RuleType>(Value::from(kind)).ok()?;
    let (values, _) = resolve_condition_values(before, kind, text);
    Some(RuleCondition {
        type_field,
        values: values.into_iter().map(str::to_owned).collect(),
    })
}

fn candidate(
    config: &Value,
    original: Option<&Value>,
    edit: &RoutingRuleEdit,
    platform: Platform,
) -> Result<Value, &'static str> {
    let mut value = original
        .cloned()
        .unwrap_or_else(|| json!({ "enabled": true, "action": "proxy" }));
    let name = edit.name.trim();
    let existing_name = original
        .and_then(|rule| rule["remarks"].as_str())
        .unwrap_or_default();
    if name.is_empty() && (original.is_none() || !existing_name.is_empty()) {
        return Err("RULE_NAME_REQUIRED");
    }
    if edit.name != existing_name {
        value["remarks"] = name.into();
    }
    let unchanged_conditions = original
        .cloned()
        .and_then(|rule| serde_json::from_value::<Rule>(rule).ok())
        .is_some_and(|rule| {
            let before = rule_conditions(&rule);
            before.len() == edit.conditions.len()
                && (before.len() == 1
                    || edit.match_all
                        == matches!(
                            rule.combine_mode,
                            Some(polaris_config_engine::user_config::rule::CombineMode::And)
                        ))
                && before
                    .iter()
                    .zip(&edit.conditions)
                    .all(|(old, (kind, text))| condition_unchanged(old, kind, text))
        });
    if !unchanged_conditions {
        let retained = original
            .cloned()
            .and_then(|rule| serde_json::from_value::<Rule>(rule).ok());
        let before = retained.as_ref().map(rule_conditions).unwrap_or_default();
        let mut filled = Vec::new();
        for (kind, text) in &edit.conditions {
            let (values, unchanged) = resolve_condition_values(&before, kind, text);
            if !values.is_empty() {
                filled.push((kind, unchanged, values));
            } else if platform == Platform::Android
                && edit.identity.section == RoutingSection::Traffic
                && kind == "processPath"
            {
                return Err("RULE_APP_CONDITION_REQUIRED");
            }
        }
        if filled.is_empty() {
            return Err("RULE_CONDITIONS_REQUIRED");
        }
        if edit.match_all && filled.len() != edit.conditions.len() {
            return Err("RULE_INCOMPLETE_AND");
        }
        for (index, (kind, unchanged, values)) in filled.iter().enumerate() {
            let count = filled[..index]
                .iter()
                .filter(|(other, _, _)| other == kind)
                .count();
            if count > 0
                && count
                    >= before
                        .iter()
                        .filter(|old| old.type_field.as_id() == kind.as_str())
                        .count()
            {
                return Err(INVALID);
            }
            if kind.as_str() == "ruleSet"
                && !unchanged
                && values.iter().any(|value| {
                    legacy_rule_set_url(value)
                        && !before.iter().any(|old| {
                            old.type_field == RuleType::RuleSet
                                && old.values.iter().any(|saved| saved.trim() == *value)
                        })
                })
            {
                return Err("RULE_RESOURCE_REFERENCE_REQUIRED");
            }
        }
        let conditions = filled
            .into_iter()
            .map(|(kind, unchanged, values)| {
                if !unchanged
                    && !condition_supported(edit.identity.section, platform, kind, &values)
                {
                    return Err(INVALID);
                }
                Ok(json!({ "type": kind, "values": values }))
            })
            .collect::<Result<Vec<_>, &'static str>>()?;
        let first = &conditions[0];
        value["type"] = first["type"].clone();
        value["values"] = first["values"].clone();
        if conditions.len() > 1 {
            value["conditions"] = conditions.into();
            value["combineMode"] = if edit.match_all { "and" } else { "or" }.into();
        } else {
            let value = value.as_object_mut().ok_or(INVALID)?;
            value.remove("conditions");
            value.remove("combineMode");
        }
    }
    if edit.profile.is_empty() {
        value
            .as_object_mut()
            .ok_or(INVALID)?
            .remove("networkProfileId");
    } else {
        value["networkProfileId"] = edit.profile.as_str().into();
    }
    if edit.effect == "keep" && original.is_some() {
        return Ok(value);
    }
    match edit.identity.section {
        RoutingSection::Traffic => apply_route_target(config, &mut value, &edit.effect)?,
        RoutingSection::Dns => {
            if mobile(platform)
                && (is_dhcp_target(&edit.effect)
                    || edit.effect.starts_with("hosts:")
                        && edit.dns_fallback.as_deref().is_some_and(is_dhcp_target))
            {
                return Err("RULE_DHCP_UNAVAILABLE");
            }
            apply_dns_target(config, &mut value, edit)?;
        }
        _ => return Err(INVALID),
    }
    Ok(value)
}

fn apply_route_target(config: &Value, rule: &mut Value, target: &str) -> Result<(), &'static str> {
    let (action, node, automatic) = match target {
        "proxy" | "direct" | "block" => (target, None, None),
        target if target.starts_with("node:") => {
            let id = &target["node:".len()..];
            (
                "proxy",
                Some(
                    entity_exists(config, "servers", id)
                        .then_some(id)
                        .ok_or(INVALID)?,
                ),
                None,
            )
        }
        target if target.starts_with("auto:") => {
            ("proxy", None, Some(auto_target(config, target)?))
        }
        _ => return Err(INVALID),
    };
    let enabled = rule["effects"]["route"]["enabled"]
        .as_bool()
        .unwrap_or(true);
    let mut route = json!({ "action": action, "enabled": enabled });
    let raw = rule.as_object_mut().ok_or(INVALID)?;
    raw.remove("targetAutoSelect");
    raw.remove("targetServerId");
    if let Some(node) = node {
        raw.insert("targetServerId".into(), node.into());
        route["targetServerId"] = node.into();
    }
    if let Some(automatic) = automatic {
        let target = serde_json::to_value(automatic).map_err(|_| INVALID)?;
        raw.insert("targetAutoSelect".into(), target.clone());
        route["targetAutoSelect"] = target;
    }
    rule["action"] = action.into();
    rule["effects"] = json!({ "route": route });
    Ok(())
}

fn apply_dns_target(
    config: &Value,
    rule: &mut Value,
    edit: &RoutingRuleEdit,
) -> Result<(), &'static str> {
    let target = edit.effect.as_str();
    let action = if let Some(hosts) = target.strip_prefix("hosts:") {
        if !config["dnsServers"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|record| record["id"] == hosts && record["type"] == "hosts")
        {
            return Err(INVALID);
        }
        let fallback = edit
            .dns_fallback
            .as_deref()
            .filter(|id| *id != "followRouteDefault")
            .ok_or(INVALID)?;
        json!({ "type": "hostsFirst", "hostsServerId": hosts, "fallback": dns_target(config, fallback)? })
    } else if target == "predefined" {
        let records = &edit.dns_records;
        let rcode = records.rcode.trim().to_ascii_uppercase();
        if rcode.is_empty() {
            return Err(INVALID);
        }
        let lines = |value: &str| -> Vec<String> {
            value
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect()
        };
        json!({ "type": "predefined", "rcode": rcode, "answer": lines(&records.answers),
            "ns": lines(&records.authority), "extra": lines(&records.additional) })
    } else {
        dns_target(config, target)?
    };
    let enabled = rule["effects"]["dns"]["enabled"].as_bool().unwrap_or(true);
    rule["effects"] = json!({
        "dns": { "enabled": enabled, "action": action, "resolver": "inherit",
            "answerMode": if target == "fakeIp" { "fakeIp" } else { "real" } }
    });
    Ok(())
}

pub(super) fn dns_target(config: &Value, target: &str) -> Result<Value, &'static str> {
    Ok(match target {
        "followRouteDefault" | "fakeIp" | "reject" => json!({ "type": target }),
        "dhcp" => json!({ "type": "server", "serverId": BUILTIN_NETENV_DHCP_ID }),
        target if target.starts_with("server:") => {
            let id = &target["server:".len()..];
            if !entity_exists(config, "dnsServers", id) {
                return Err(INVALID);
            }
            json!({ "type": "server", "serverId": id })
        }
        target if target.starts_with("group:") => {
            let id = &target["group:".len()..];
            if !entity_exists(config, "dnsServerGroups", id) {
                return Err(INVALID);
            }
            json!({ "type": "group", "groupId": id })
        }
        _ => return Err(INVALID),
    })
}

pub(super) fn extend_traffic_targets(
    choices: &mut Choices,
    config: &Value,
    labels: &Value,
    lang: Lang,
) {
    choices.push("proxy", label(&labels["targetDefaultProxy"]));
    choices.push("direct", label(&labels["targetDirect"]));
    choices.push("block", label(&labels["targetBlock"]));
    if let Some(typed) = enabled_auto_config(config) {
        for (key, target) in [
            ("auto:global", AutoSelectTarget::Global),
            ("auto:manual", AutoSelectTarget::Manual),
            ("auto:mesh", AutoSelectTarget::Mesh),
        ] {
            if !eligible_members(&typed, &target).is_empty() {
                choices.push(key, auto_scope_label(config, &target, lang));
            }
        }
        for (id, name) in entities(config, "subscriptions") {
            let target = AutoSelectTarget::Subscription {
                subscription_id: id.into(),
            };
            if !eligible_members(&typed, &target).is_empty() {
                choices.push(
                    format!("auto:subscription:{id}"),
                    automatic_label(lang, name),
                );
            }
        }
    }
    for (id, name) in entities(config, "servers") {
        choices.push(format!("node:{id}"), name);
    }
}

fn automatic_label(lang: Lang, scope: &str) -> String {
    format!("{} · {scope}", words(lang, "autoSelect", "auto"))
}

pub(super) fn auto_scope_label(config: &Value, target: &AutoSelectTarget, lang: Lang) -> String {
    let labels = &locale_catalog(lang)["autoSelect"];
    let scope = match target {
        AutoSelectTarget::Global => label(&labels["scopeLabels"]["global"]),
        AutoSelectTarget::Manual => label(&labels["scopeLabels"]["manual"]),
        AutoSelectTarget::Mesh => label(&labels["scopeLabels"]["mesh"]),
        AutoSelectTarget::Subscription { subscription_id } => {
            super::name_by_id(config, "subscriptions", subscription_id)
                .unwrap_or_else(|| label(&labels["unavailable"]))
        }
    };
    automatic_label(lang, scope)
}

pub(super) fn dns_action_summary(config: &Value, action: &DnsPolicyAction, lang: Lang) -> String {
    let labels = &locale_catalog(lang)["rules"];
    let named = |name: Option<&str>, id: &str, found: &str, missing: &str| match name {
        Some(name) => label(&labels[found]).replace("{{name}}", name),
        None => label(&labels[missing]).replace("{{id}}", id),
    };
    match action {
        DnsPolicyAction::Server { server_id } => named(
            super::entity::dns_server_name(config, server_id, lang),
            server_id,
            "dnsActionServer",
            "dnsActionMissingServer",
        ),
        DnsPolicyAction::Group { group_id } => named(
            super::name_by_id(config, "dnsServerGroups", group_id),
            group_id,
            "dnsActionGroup",
            "dnsActionMissingGroup",
        ),
        DnsPolicyAction::HostsFirst {
            hosts_server_id,
            fallback,
        } => {
            let hosts = named(
                super::name_by_id(config, "dnsServers", hosts_server_id),
                hosts_server_id,
                "dnsActionHosts",
                "dnsActionMissingHosts",
            );
            let fallback = dns_action_summary(config, fallback, lang);
            format!(
                "{hosts}\n{} · {fallback}",
                label(&labels["dnsHostsFallback"])
            )
        }
        DnsPolicyAction::FakeIp => label(&labels["dnsActionFakeIp"]).into(),
        DnsPolicyAction::Reject { .. } => label(&labels["dnsActionReject"]).into(),
        DnsPolicyAction::Predefined { .. } => label(&labels["dnsActionPredefined"]).into(),
        DnsPolicyAction::FollowRouteDefault => label(&labels["dnsResolverInherit"]).into(),
    }
}

fn enabled_auto_config(config: &Value) -> Option<UserConfig> {
    if config["autoSelectEnabled"] != true {
        return None;
    }
    UserConfig::deserialize(config).ok()
}

pub(super) fn auto_target(config: &Value, key: &str) -> Result<AutoSelectTarget, &'static str> {
    let typed = enabled_auto_config(config).ok_or(INVALID)?;
    let target = match key {
        "auto:global" => AutoSelectTarget::Global,
        "auto:manual" => AutoSelectTarget::Manual,
        "auto:mesh" => AutoSelectTarget::Mesh,
        _ => {
            let subscription = key
                .strip_prefix("auto:subscription:")
                .filter(|id| entity_exists(config, "subscriptions", id))
                .ok_or(INVALID)?;
            AutoSelectTarget::Subscription {
                subscription_id: subscription.into(),
            }
        }
    };
    (!eligible_members(&typed, &target).is_empty())
        .then_some(target)
        .ok_or(INVALID)
}

fn dns_fallback_id(action: &Value) -> String {
    match action["type"].as_str() {
        Some("server") if action["serverId"] == BUILTIN_NETENV_DHCP_ID => "dhcp".into(),
        Some("server") => format!("server:{}", label(&action["serverId"])),
        Some("group") => format!("group:{}", label(&action["groupId"])),
        Some("fakeIp") => "fakeIp".into(),
        _ => "reject".into(),
    }
}

fn mobile(platform: Platform) -> bool {
    matches!(platform, Platform::Android | Platform::Ios)
}

fn uses_dhcp(action: &Value) -> bool {
    action["type"] == "server" && action["serverId"] == BUILTIN_NETENV_DHCP_ID
}

fn is_dhcp_target(target: &str) -> bool {
    target == "dhcp" || target.strip_prefix("server:") == Some(BUILTIN_NETENV_DHCP_ID)
}

fn dhcp_availability(
    owner: &AppRuntime,
    config: &Value,
    section: RoutingSection,
    platform: Platform,
    lang: Lang,
) -> (bool, String) {
    if section != RoutingSection::Dns {
        return (true, String::new());
    }
    let labels = locale_catalog(lang);
    if mobile(platform) {
        let hint = label(&labels["mobileRules"]["networkProfile"]["reasonDhcpNoPermission"]);
        return (false, hint.to_owned());
    }
    let status = owner.proxy().network_profile_builtin_dhcp_status(config);
    let Ok(status) = status else {
        return (true, String::new());
    };
    if status.available {
        return (true, String::new());
    }
    let key = match status.reason {
        Some(ProbeReason::DhcpNeedsPrivilege) => "reasonDhcpNeedsPrivilege",
        Some(ProbeReason::DhcpMonitorMissing) => "reasonDhcpMonitorMissing",
        Some(ProbeReason::ProfileInvalid) => "reasonProfileInvalid",
        None => "reasonUnknown",
    };
    let labels = &labels["rules"]["networkProfile"];
    (
        false,
        label(&labels["probeUnavailable"]).replace("{{reason}}", label(&labels[key])),
    )
}

fn dns_fallbacks(config: &Value, labels: &Value, dhcp_available: bool) -> Choices {
    let mut choices = Choices::default();
    for (id, name) in entities(config, "dnsServers") {
        if id != BUILTIN_NETENV_DHCP_ID && is_real_server(config, id) {
            choices.push(format!("server:{id}"), name);
        }
    }
    if dhcp_available {
        choices.push("dhcp", label(&labels["networkProfile"]["dnsNetenvName"]));
    }
    for (id, name) in entities(config, "dnsServerGroups") {
        choices.push(format!("group:{id}"), name);
    }
    choices.push("fakeIp", label(&labels["dnsActionFakeIp"]));
    choices.push("reject", label(&labels["dnsActionReject"]));
    choices
}

fn is_real_server(config: &Value, id: &str) -> bool {
    config["dnsServers"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|item| item["id"] == id && item["type"] != "hosts")
}

fn text_lines(value: &Value) -> String {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n")
}

fn plane(section: RoutingSection) -> Result<&'static str, &'static str> {
    match section {
        RoutingSection::Traffic => Ok("route"),
        RoutingSection::Dns => Ok("dns"),
        _ => Err(INVALID),
    }
}

#[derive(Default)]
pub(super) struct Choices(Vec<(String, String)>);

impl Choices {
    pub(super) fn push(&mut self, id: impl Into<String>, label: impl Into<String>) {
        self.0.push((id.into(), label.into()));
    }

    pub(super) fn position(&self, id: &str) -> Option<i32> {
        self.0
            .iter()
            .position(|(key, _)| key == id)?
            .try_into()
            .ok()
    }

    fn prefix_range(&self, prefix: &str) -> (i32, i32) {
        let mut matches = self
            .0
            .iter()
            .enumerate()
            .filter(|(_, (id, _))| id.starts_with(prefix));
        let Some((first, _)) = matches.next() else {
            return (-1, -1);
        };
        let last = matches.next_back().map_or(first, |(index, _)| index);
        (first as i32, last as i32)
    }

    pub(super) fn model(self) -> RoutingChoices {
        let (ids, labels): (Vec<_>, Vec<_>) = self
            .0
            .into_iter()
            .map(|(id, label)| (SharedString::from(id), SharedString::from(label)))
            .unzip();
        RoutingChoices {
            labels: ModelRc::new(VecModel::from(labels)),
            ids: ModelRc::new(VecModel::from(ids)),
        }
    }
}

fn label(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

pub(super) fn condition_title<'a>(
    platform: Platform,
    kind: &'a str,
    labels: &'a Value,
    lang: Lang,
) -> &'a str {
    if platform == Platform::Android && kind == "processPath" {
        label(&locale_catalog(lang)["mobileRules"]["seg"]["apps"])
    } else {
        labels["types"][kind]["name"].as_str().unwrap_or(kind)
    }
}

fn condition_types(
    section: RoutingSection,
    platform: Platform,
    labels: &Value,
    lang: Lang,
) -> Choices {
    let mut result = Choices::default();
    for &kind in RULE_TYPE_IDS {
        if condition_supported(section, platform, kind, &[] as &[&str]) {
            result.push(kind, condition_title(platform, kind, labels, lang));
        }
    }
    result
}

pub(super) fn condition_supported(
    section: RoutingSection,
    platform: Platform,
    kind: &str,
    values: &[impl AsRef<str>],
) -> bool {
    let Ok(kind) = serde_json::from_value::<RuleType>(Value::from(kind)) else {
        return false;
    };
    if section == RoutingSection::Dns {
        return kind.supports_dns_effect();
    }
    if section != RoutingSection::Traffic {
        return false;
    }
    match (platform, kind) {
        (Platform::Android, RuleType::ProcessPath) => values
            .iter()
            .all(|value| is_android_package_name(value.as_ref())),
        (_, RuleType::SourceMac | RuleType::SourceHostname) => {
            supports_source_device_match(platform)
        }
        (_, RuleType::ProcessName | RuleType::ProcessPath) => {
            matches!(platform, Platform::Linux | Platform::Mac | Platform::Win)
        }
        _ => true,
    }
}

fn entities<'a>(config: &'a Value, key: &str) -> impl Iterator<Item = (&'a str, &'a str)> {
    config[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let id = row["id"].as_str()?;
            Some((id, row["name"].as_str().unwrap_or(id)))
        })
}

fn entity_exists(config: &Value, key: &str, id: &str) -> bool {
    !id.is_empty() && entities(config, key).any(|(known, _)| known == id)
}

fn profiles(config: &Value, selected: Option<&str>, labels: &Value) -> Choices {
    let mut choices = Choices::default();
    choices.push("", label(&labels["anyNetwork"]));
    for row in config["networkProfiles"].as_array().into_iter().flatten() {
        let (Some(id), Some(name)) = (row["id"].as_str(), row["name"].as_str()) else {
            continue;
        };
        if row["enabled"] == false {
            choices.push(id, format!("{name} · {}", label(&labels["disabledBadge"])));
        } else {
            choices.push(id, name);
        }
    }
    if let Some(id) = selected.filter(|id| choices.position(id).is_none()) {
        choices.push(id, label(&labels["badgeMissing"]));
    }
    choices
}

fn desktop_profile_menu(
    section: RoutingSection,
    profiles: &Choices,
    labels: &Value,
) -> ModelRc<SharedString> {
    if !cfg!(desktop) || section != RoutingSection::Traffic {
        return ModelRc::default();
    }
    // "New Profile" is a menu action. The saved profile model contains only selectable IDs.
    let options: Vec<_> = profiles
        .0
        .iter()
        .map(|(_, name)| SharedString::from(name.as_str()))
        .chain(std::iter::once(label(&labels["newOption"]).into()))
        .collect();
    ModelRc::new(VecModel::from(options))
}

fn targets(
    config: &Value,
    section: RoutingSection,
    existing: Option<&Rule>,
    labels: &Value,
    lang: Lang,
    dhcp_available: bool,
) -> Choices {
    let mut choices = Choices::default();
    if let Some(rule) = existing {
        let chosen = if section == RoutingSection::Traffic {
            let route = rule
                .effects
                .as_ref()
                .and_then(|effects| effects.route.as_ref());
            let (policy, node, automatic) = route.map_or_else(
                || {
                    (
                        rule.action,
                        rule.target_server_id.as_deref(),
                        rule.target_auto_select.as_ref(),
                    )
                },
                |route| {
                    (
                        route.action,
                        route.target_server_id.as_deref(),
                        route.target_auto_select.as_ref(),
                    )
                },
            );
            match (policy, node, automatic) {
                (RuleAction::Proxy, _, Some(target)) => auto_scope_label(config, target, lang),
                (RuleAction::Proxy, Some(id), None) => super::name_by_id(config, "servers", id)
                    .unwrap_or(id)
                    .to_owned(),
                (RuleAction::Direct, _, _) => label(&labels["targetDirect"]).to_owned(),
                (RuleAction::Block, _, _) => label(&labels["targetBlock"]).to_owned(),
                _ => label(&labels["targetDefaultProxy"]).to_owned(),
            }
        } else {
            rule.effects
                .as_ref()
                .and_then(|effects| effects.dns.as_ref())
                .and_then(|effect| effect.action.as_ref())
                .map_or_else(
                    || label(&labels["dnsResolverInherit"]).to_owned(),
                    |action| {
                        dns_action_summary(config, action, lang)
                            .lines()
                            .next()
                            .unwrap_or_default()
                            .to_owned()
                    },
                )
        };
        choices.push(
            "keep",
            words(lang, "common", "savedValue").replace("{{value}}", &chosen),
        );
    }
    if section == RoutingSection::Traffic {
        extend_traffic_targets(&mut choices, config, labels, lang);
    } else {
        choices.push("followRouteDefault", label(&labels["dnsResolverInherit"]));
        choices.push("fakeIp", label(&labels["dnsActionFakeIp"]));
        choices.push("reject", label(&labels["dnsActionReject"]));
        if dhcp_available {
            choices.push("dhcp", label(&labels["networkProfile"]["dnsNetenvName"]));
        }
        for (id, name) in entities(config, "dnsServers") {
            if id != BUILTIN_NETENV_DHCP_ID && is_real_server(config, id) {
                choices.push(format!("server:{id}"), name);
            }
        }
        for (id, name) in entities(config, "dnsServers") {
            if !is_real_server(config, id) {
                choices.push(
                    format!("hosts:{id}"),
                    label(&labels["dnsActionHosts"]).replace("{{name}}", name),
                );
            }
        }
        choices.push("predefined", label(&labels["dnsActionPredefined"]));
        for (id, name) in entities(config, "dnsServerGroups") {
            choices.push(
                format!("group:{id}"),
                label(&labels["dnsActionGroup"]).replace("{{name}}", name),
            );
        }
    }
    choices
}

fn positions(rules: &[&Value], labels: &Value) -> Choices {
    let mut choices = Choices::default();
    choices.push("", label(&labels["default"]));
    choices.push("first", label(&labels["first"]));
    choices.push("last", label(&labels["last"]));
    for rule in rules {
        if let Some(id) = rule["id"].as_str() {
            let name = rule["remarks"].as_str().unwrap_or(id);
            choices.push(
                format!("before:{id}"),
                format!("{} · {name}", label(&labels["before"])),
            );
        }
    }
    choices
}

#[cfg(test)]
mod tests {
    use super::*;
    use polaris_slint_desktop_surface::pages::DnsPredefinedDraft;

    fn edit(section: RoutingSection, target: &str) -> RoutingRuleEdit {
        RoutingRuleEdit {
            staged_revision: None,
            duplicate_staged_revision: None,
            identity: RoutingRuleIdentity {
                section,
                id: "saved".into(),
                saved_revision: 2,
                saved_version: "fixture".into(),
            },
            name: "Keep name".into(),
            conditions: vec![("domainRegex".into(), " ^example[.]org ".into())],
            match_all: false,
            effect: target.into(),
            dns_fallback: None,
            dns_records: DnsPredefinedDraft::default(),
            profile: "office".into(),
            placement: String::new(),
        }
    }

    #[tokio::test]
    async fn inserts_before_pending_anchor_without_publishing_early() {
        use crate::commands::config::{
            save_runtime_staged_settings, StagedSettingsSave, StagedSettingsSaveReceipt,
        };
        use crate::test_support::TestDir;

        for (section, effect, collection, order) in [
            (
                RoutingSection::Traffic,
                "proxy",
                "trafficRules",
                "routeRuleOrder",
            ),
            (
                RoutingSection::Dns,
                "followRouteDefault",
                "dnsRules",
                "dnsRuleOrder",
            ),
        ] {
            let directory = TestDir::new("rule-before-pending-");
            let owner = AppRuntime::new(directory.to_path_buf()).unwrap();
            let config = owner.config();
            let initial = config.load_full().unwrap();
            let plane = plane(section).unwrap();
            let scope = rule_scope(section).unwrap();
            let mut form = edit(section, effect);
            form.identity.id.clear();
            form.name = "Tail".into();
            form.profile.clear();
            form.conditions = vec![("domain".into(), "example.com".into())];
            let tail = prepare_runtime_rule_edit(
                &owner,
                plane,
                config.saved_revision(),
                &config_version(&initial),
                RuntimeRuleChange::Save {
                    existing_id: None,
                    value: candidate(&initial, None, &form, Platform::current()).unwrap(),
                    placement: None,
                },
            )
            .await
            .unwrap()
            .unwrap();
            let tail_id = tail.candidate[collection][0]["id"].as_str().unwrap();
            let saved_revision = config
                .commit_prepared_config_edit(&tail, || true, |_| {})
                .unwrap()
                .unwrap();
            let saved = config.current().unwrap();
            let saved_version = config_version(&saved);
            let config_path = directory.join("config.json");
            let saved_bytes = std::fs::read(&config_path).unwrap();

            form.name = "Anchor".into();
            let anchor = prepare_runtime_rule_edit(
                &owner,
                plane,
                saved_revision,
                &saved_version,
                RuntimeRuleChange::Save {
                    existing_id: None,
                    value: candidate(&saved, None, &form, Platform::current()).unwrap(),
                    placement: Some(if section == RoutingSection::Traffic {
                        NewRulePlacement::DefaultFirst
                    } else {
                        NewRulePlacement::First {}
                    }),
                },
            )
            .await
            .unwrap()
            .unwrap();
            let anchor_id = anchor.candidate[collection][1]["id"].as_str().unwrap();
            let staged = stage_runtime_routing_edit(
                &owner,
                &anchor,
                0,
                StagedSaveOwner::capture(owner.proxy(), saved_revision),
                scope,
                if section == RoutingSection::Traffic {
                    RoutingPlacement::DefaultFirst
                } else {
                    RoutingPlacement::Prepared
                },
            )
            .unwrap();

            form.identity.saved_revision = saved_revision;
            form.identity.saved_version = saved_version;
            form.staged_revision = Some(staged.revision);
            form.name = "New".into();
            form.placement = format!("before:{anchor_id}");
            let result = save_rule(&owner, form.clone()).await;
            assert_eq!(result.as_ref().err(), None);
            assert!(matches!(result, Ok(WriteReceipt::Staged)));
            assert_eq!(config.saved_revision(), saved_revision);
            assert_eq!(std::fs::read(&config_path).unwrap(), saved_bytes);

            let mut effective = saved.clone();
            let staged = config.overlay_staged_settings(&mut effective).unwrap();
            let new_id = effective[collection][2]["id"].as_str().unwrap().to_owned();
            assert_eq!(effective[order], json!([new_id, anchor_id, tail_id]));
            assert!(matches!(
                save_rule(&owner, form.clone()).await,
                Err(CONFLICT)
            ));
            form.staged_revision = Some(staged.revision);
            form.placement = "before:missing".into();
            assert!(matches!(
                save_rule(&owner, form.clone()).await,
                Err("RULE_PLACEMENT_STALE")
            ));

            // Discarding the anchor later removes only that row. Remaining
            // rows keep the order accepted with the draft.
            if section == RoutingSection::Dns {
                let choices = positions(&[&anchor.candidate[collection][1]], &Value::Null);
                let draft = RoutingRuleDraft {
                    section,
                    placement_context: placement_context(section, &saved, &effective),
                    placement: choices.position(&format!("before:{anchor_id}")).unwrap(),
                    positions: choices.model(),
                    ..Default::default()
                };
                assert!(reselect_placement(&owner, draft.clone()).is_none());
                let anchor = RoutingRuleIdentity {
                    section,
                    id: anchor_id.into(),
                    saved_revision,
                    saved_version: config_version(&saved),
                };
                assert!(matches!(
                    delete_rule(&owner, anchor.clone(), staged.revision.wrapping_add(1)).await,
                    Err(CONFLICT)
                ));
                assert!(matches!(
                    delete_rule(&owner, anchor, staged.revision).await,
                    Ok(WriteReceipt::Reverted)
                ));
                effective = saved.clone();
                let remaining = config.overlay_staged_settings(&mut effective).unwrap();
                assert_eq!(effective[order], json!([new_id, tail_id]));

                let mut changed = effective.clone();
                changed["servers"] = json!([{"id":"changed"}]);
                let mut stale = draft.clone();
                stale.placement_context = placement_context(section, &saved, &changed);
                assert!(reselect_placement(&owner, stale).is_none());
                let refreshed = reselect_placement(&owner, draft).unwrap();
                form.staged_revision = refreshed.staged_revision.parse().ok();
                assert_eq!(form.staged_revision, Some(remaining.revision));
                form.identity.saved_revision = refreshed.saved_revision.parse().unwrap();
                form.identity.saved_version = refreshed.saved_version.into();
            }

            // Saving an independent append must preserve the pending rows.
            form.name = "Separate".into();
            form.placement = "last".into();
            assert!(matches!(
                save_rule(&owner, form).await,
                Ok(WriteReceipt::Runtime(_))
            ));
            let mut expected = effective[order].clone();
            effective = config.current().unwrap();
            expected
                .as_array_mut()
                .unwrap()
                .push(effective[collection][1]["id"].clone());
            let remaining = config.overlay_staged_settings(&mut effective).unwrap();
            assert_eq!(effective[order], expected);
            let applied = save_runtime_staged_settings(
                &owner,
                remaining.revision,
                StagedSettingsSave::SaveOnly,
                None,
            )
            .await
            .unwrap();
            assert!(matches!(
                applied,
                StagedSettingsSaveReceipt::Saved {
                    runtime_apply: None,
                    ..
                }
            ));
            assert_eq!(config.current().unwrap()[order], effective[order]);
            assert!(!config.has_staged_pending());
        }
    }

    #[test]
    fn reversing_a_staged_switch_does_not_discard_rule_content() {
        let saved = json!({
            "trafficRules": [{
                "id": "office", "type": "domain", "values": ["internal.example"],
                "action": "direct", "enabled": true,
                "effects": {"route": {"action":"direct","enabled":true}}
            }],
            "routeRuleOrder": ["office"]
        });
        let mut effective = saved.clone();
        let toggle = super::super::toggle_rule_in_candidate;
        let can_revert = super::super::is_staged_rule_toggle;
        toggle(&mut effective, "route", "office", true).unwrap();
        assert!(can_revert(&saved, &effective, "route", "office", false));
        effective["trafficRules"][0]["remarks"] = "Pending name".into();
        assert!(!can_revert(&saved, &effective, "route", "office", false));
        assert!(!can_revert(&saved, &effective, "route", "another", false));
    }

    #[test]
    fn rule_copy_preserves_effects_conditions_and_scene_without_reusing_identity() {
        let original = json!({
            "id": "office-rule", "remarks": "Office",
            "enabled": false, "networkProfileId": "office",
            "conditions": [{ "type": "domain", "values": ["internal.example"] }],
            "effects": {
                "dns": { "enabled": false, "action": { "type": "server", "serverId": "office-dns" } }
            }
        });
        let copy = duplicate_rule_value(&original, "copy").unwrap();
        let mut expected = original.clone();
        expected.as_object_mut().unwrap().remove("id");
        expected["remarks"] = json!("Office (copy)");
        assert_eq!(copy, expected);
        assert_eq!(original["id"], "office-rule");
        assert_eq!(
            duplicate_rule_value(&json!({ "id": "unnamed" }), "copy").unwrap(),
            json!({ "remarks": "copy" })
        );
    }

    #[test]
    fn unchanged_draft_preserves_effect_and_literal_condition() {
        let existing = json!({
            "id":"saved", "type":"domainRegex", "values":[" ^example[.]org "],
            "action":"proxy", "enabled":true, "remarks":"Keep name", "networkProfileId":"office",
            "effects":{"dns":{"action":{"type":"predefined","rcode":"NXDOMAIN"}}}
        });
        let request = edit(RoutingSection::Dns, "keep");
        assert_eq!(
            candidate(&json!({}), Some(&existing), &request, Platform::Linux),
            Ok(existing)
        );
    }

    #[test]
    fn new_automatic_traffic_targets_require_eligible_members() {
        let config = json!({
            "autoSelectEnabled": true,
            "subscriptions": [{"id":"empty", "name":"Empty"}],
            "servers": [
                {"id":"local", "name":"Local only", "protocol":"tailscale"},
                {"id":"manual", "name":"Manual exit", "protocol":"shadowsocks"}
            ]
        });
        let labels = &locale_catalog(Lang::EnUS)["rules"];
        let choices = targets(
            &config,
            RoutingSection::Traffic,
            None,
            labels,
            Lang::EnUS,
            false,
        );
        for key in ["auto:global", "auto:manual", "node:local"] {
            assert!(choices.position(key).is_some(), "{key}");
        }
        for key in ["auto:mesh", "auto:subscription:empty"] {
            assert!(choices.position(key).is_none(), "{key}");
            assert_eq!(auto_target(&config, key), Err(INVALID));
        }
    }

    #[test]
    fn retained_automatic_rule_shows_its_saved_scope_when_unavailable() {
        let config =
            json!({"autoSelectEnabled": false, "subscriptions": [{"id":"feed", "name":"Office"}]});
        let labels = &locale_catalog(Lang::EnUS)["rules"];
        let mut rule = json!({
            "id":"saved", "type":"domain", "values":["example.org"], "action":"proxy",
            "enabled": true, "targetAutoSelect":{"scope":"global"}
        });
        let choose = |value| {
            let parsed: Rule = serde_json::from_value(value).unwrap();
            targets(
                &config,
                RoutingSection::Traffic,
                Some(&parsed),
                labels,
                Lang::EnUS,
                false,
            )
        };
        let saved =
            |value: &str| words(Lang::EnUS, "common", "savedValue").replace("{{value}}", value);
        assert_eq!(
            choose(rule.clone()).0[0],
            (
                "keep".into(),
                saved(&auto_scope_label(
                    &config,
                    &AutoSelectTarget::Global,
                    Lang::EnUS
                ))
            )
        );
        rule["effects"]["route"] = json!({
            "enabled": false, "action":"proxy", "targetAutoSelect":{"scope":"subscription","subscriptionId":"feed"}
        });
        assert_eq!(
            choose(rule).0[0],
            ("keep".into(), saved(&automatic_label(Lang::EnUS, "Office")))
        );
    }

    #[test]
    fn mobile_refuses_new_dhcp_targets_without_rewriting_a_saved_rule() {
        let config = json!({"dnsServers":[{"id":"static","type":"hosts"}]});
        let existing = json!({
            "id":"saved", "type":"domainSuffix", "values":["example.org"],
            "action":"proxy", "enabled":true, "remarks":"Keep name",
            "effects":{"dns":{"action":{"type":"server","serverId":BUILTIN_NETENV_DHCP_ID}}}
        });
        let mut edit = edit(RoutingSection::Dns, "dhcp");
        edit.conditions = vec![("domainSuffix".into(), "example.org".into())];
        edit.profile.clear();
        for platform in [Platform::Android, Platform::Ios] {
            assert_eq!(
                candidate(&config, None, &edit, platform),
                Err("RULE_DHCP_UNAVAILABLE")
            );
        }
        edit.effect = "hosts:static".into();
        edit.dns_fallback = Some("dhcp".into());
        assert_eq!(
            candidate(&config, None, &edit, Platform::Android),
            Err("RULE_DHCP_UNAVAILABLE")
        );
        assert!(candidate(&config, None, &edit, Platform::Linux).is_ok());
        edit.effect = "keep".into();
        assert_eq!(
            candidate(&config, Some(&existing), &edit, Platform::Ios),
            Ok(existing)
        );
    }

    #[test]
    fn android_only_new_traffic_application_conditions_round_trip_as_process_paths() {
        let config = json!({});
        let mut request = edit(RoutingSection::Traffic, "direct");
        request.conditions = vec![("processPath".into(), "com.example.app\nandroid".into())];
        let saved = candidate(&config, None, &request, Platform::Android).unwrap();
        assert_eq!(saved["type"], "processPath");
        assert_eq!(saved["values"], json!(["com.example.app", "android"]));
        assert!(candidate(&config, None, &request, Platform::Ios).is_err());
        request.identity.section = RoutingSection::Dns;
        assert!(candidate(&config, None, &request, Platform::Android).is_err());
        request.identity.section = RoutingSection::Traffic;
        request.conditions[0].1 = "/usr/bin/sh".into();
        assert!(candidate(&config, None, &request, Platform::Android).is_err());
        assert!(candidate(&config, None, &request, Platform::Linux).is_ok());
    }

    #[test]
    fn source_device_conditions_follow_runtime_support_and_preserve_saved_values() {
        let config = json!({});
        for (kind, match_value) in [
            ("sourceMac", "aa:bb:cc:dd:ee:ff"),
            ("sourceHostname", "workstation"),
        ] {
            let mut request = edit(RoutingSection::Traffic, "direct");
            request.conditions = vec![(kind.into(), match_value.into())];
            request.profile.clear();
            let mut saved = candidate(&config, None, &request, Platform::Linux).unwrap();
            // The rule store assigns the ID between creation and editing.
            saved["id"] = request.identity.id.as_str().into();
            for &platform in Platform::ALL {
                let visible =
                    condition_types(RoutingSection::Traffic, platform, &config, Lang::EnUS)
                        .position(kind)
                        .is_some();
                let supported = matches!(platform, Platform::Linux | Platform::Mac);
                assert_eq!(visible, supported);
                assert_eq!(
                    candidate(&config, None, &request, platform).is_ok(),
                    supported
                );
                assert!(
                    condition_types(RoutingSection::Dns, platform, &config, Lang::EnUS)
                        .position(kind)
                        .is_none()
                );
                request.name = "Changed only the title".into();
                let updated = candidate(&config, Some(&saved), &request, platform).unwrap();
                assert_eq!(updated["values"], saved["values"]);
            }
        }
    }

    #[test]
    fn blank_optional_or_rows_never_expand_an_and_rule_or_remove_the_app_requirement() {
        let mut request = edit(RoutingSection::Traffic, "direct");
        request.conditions = vec![
            ("domain".into(), "example.org".into()),
            ("geoip".into(), " \n".into()),
        ];
        let config = json!({});
        let single = candidate(&config, None, &request, Platform::Linux).unwrap();
        assert_eq!(single["type"], "domain");
        assert!(single.get("conditions").is_none());
        request.match_all = true;
        assert_eq!(
            candidate(&config, None, &request, Platform::Linux),
            Err("RULE_INCOMPLETE_AND")
        );
        request.match_all = false;
        request.conditions[1].0 = "processPath".into();
        assert_eq!(
            candidate(&config, None, &request, Platform::Android),
            Err("RULE_APP_CONDITION_REQUIRED"),
        );
    }

    #[tokio::test]
    async fn condition_values_use_commas_except_for_saved_literals_and_legacy_urls() {
        assert_eq!(
            condition_values("domainKeyword", " alpha,, beta\r\n gamma ", &[]),
            ["alpha", "beta", "gamma"]
        );
        assert_eq!(
            condition_values("domainRegex", "^x{1,2}$\n^y$", &[]),
            ["^x{1,2}$", "^y$"]
        );
        assert_eq!(
            condition_values("processName", " app,worker ", &[]),
            ["app,worker"]
        );
        assert_eq!(
            condition_values("processPath", "/a,b/c\r\n /other ", &[]),
            ["/a,b/c", "/other"]
        );
        assert_eq!(
            condition_values(
                "ruleSet",
                "res:a, res:b\n HTTPS://resources.example/a,b.srs ",
                &[]
            ),
            ["res:a", "res:b", "HTTPS://resources.example/a,b.srs"]
        );

        let before = [RuleCondition {
            type_field: RuleType::DomainKeyword,
            values: vec!["alpha,beta".into()],
        }];
        let retained = preview_condition(&before, "domainKeyword", "alpha,beta").unwrap();
        assert_eq!(retained.values, ["alpha,beta"]);
        assert_eq!(
            preview_rule_match(vec![retained], false, "alpha.example".into()).await,
            Some(false)
        );
        let edited = preview_condition(&before, "domainKeyword", "alpha, beta").unwrap();
        assert_eq!(edited.values, ["alpha", "beta"]);
        assert_eq!(
            preview_rule_match(vec![edited], false, "alpha.example".into()).await,
            Some(true)
        );

        let before = [RuleCondition {
            type_field: RuleType::RuleSet,
            values: vec!["res:saved,reference".into()],
        }];
        assert_eq!(
            resolve_condition_values(&before, "ruleSet", "res:saved,reference\nres:a, res:b").0,
            ["res:saved,reference", "res:a", "res:b"]
        );
    }

    #[test]
    fn rule_sets_accept_local_references_and_keep_only_previously_saved_urls() {
        let mut request = edit(RoutingSection::Dns, "keep");
        request.profile.clear();
        let url = "https://resources.example/one,two.srs";
        request.conditions = vec![("ruleSet".into(), url.into())];
        let config = json!({});
        assert_eq!(
            candidate(&config, None, &request, Platform::Linux),
            Err("RULE_RESOURCE_REFERENCE_REQUIRED"),
        );

        let old = json!({
            "id": "saved", "remarks": "Previous title",
            "type": "ruleSet", "values": [url], "action": "proxy", "enabled": true,
            "effects": {"dns": {"action": {"type": "followRouteDefault"}}}
        });
        request
            .conditions
            .push(("domain".into(), "example.org".into()));
        let saved = candidate(&config, Some(&old), &request, Platform::Linux).unwrap();
        assert_eq!(saved["conditions"][0]["values"][0], url);
        request.conditions[0].1 = "res:builtin:geosite-cn, res:other".into();
        let saved = candidate(&config, Some(&old), &request, Platform::Linux).unwrap();
        assert_eq!(
            saved["conditions"][0]["values"],
            json!(["res:builtin:geosite-cn", "res:other"])
        );
    }

    #[test]
    fn preserves_saved_repeated_types_but_rejects_new_repetitions() {
        let mut request = edit(RoutingSection::Traffic, "direct");
        request.conditions = vec![
            ("domain".into(), "first.example".into()),
            ("domain".into(), "second.example".into()),
        ];
        assert_eq!(
            candidate(&json!({}), None, &request, Platform::Linux),
            Err(INVALID)
        );

        let original = json!({
            "id": "saved", "action": "direct", "remarks": "Saved", "enabled": true,
            "type": "domain", "values": ["first.example"], "combineMode": "or",
            "conditions": [
                {"type": "domain", "values": ["first.example"]},
                {"type": "domain", "values": ["before.example"]}
            ]
        });
        let revised = candidate(&json!({}), Some(&original), &request, Platform::Linux).unwrap();
        assert_eq!(
            revised["conditions"][1]["values"],
            json!(["second.example"])
        );
        request
            .conditions
            .push(("domain".into(), "third.example".into()));
        assert_eq!(
            candidate(&json!({}), Some(&original), &request, Platform::Linux),
            Err(INVALID)
        );
    }

    #[test]
    fn unsupported_saved_condition_can_survive_changes_without_becoming_editable() {
        let existing = json!({
            "id":"saved", "type":"processName", "values":["app-worker"],
            "action":"proxy", "enabled":true, "remarks":"Keep name"
        });
        let mut request = edit(RoutingSection::Traffic, "keep");
        request
            .conditions
            .insert(0, ("processName".into(), "app-worker".into()));
        request.match_all = true;
        let saved = candidate(&json!({}), Some(&existing), &request, Platform::Ios).unwrap();
        assert_eq!(saved["combineMode"], "and");
        assert_eq!(
            saved["conditions"][0],
            json!({"type":"processName", "values":["app-worker"]})
        );
        request.conditions[0].1 = "different-worker".into();
        assert!(candidate(&json!({}), Some(&existing), &request, Platform::Ios).is_err());
    }

    #[test]
    fn hosts_rule_requires_an_explicit_available_fallback() {
        let config = json!({"dnsServers":[
            {"id":"records","type":"hosts"}, {"id":"query","type":"udp"}
        ]});
        let mut request = edit(RoutingSection::Dns, "hosts:records");
        assert_eq!(
            candidate(&config, None, &request, Platform::Linux),
            Err(INVALID)
        );
        request.dns_fallback = Some("server:query".into());
        assert_eq!(
            candidate(&config, None, &request, Platform::Linux).unwrap()["effects"]["dns"]
                ["action"],
            json!({"type":"hostsFirst","hostsServerId":"records","fallback":{"type":"server","serverId":"query"}})
        );
    }
}
